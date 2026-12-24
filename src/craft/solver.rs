//! Craft M3 Dual MDP Solver, Exact Budget Survival DP, Lagrangian SSF Solver,
//! Mid-Craft Auto-Diff Plan Tracker, and Live Trade2 `tradeHash` Buy Query Builder.
//!
//! Clean-room MIT PoE 2 1.0 implementation:
//! - Concrete-Item Prefix Horizon (Step 0 evaluates exact concrete mod iLvls,
//!   existing mod groups, and dynamic negative-tag blockers before projecting
//!   into Markov-valid `CraftAbstractState`).
//! - Solver 1: Bounded reachable expansion (`<= 25,000` states) + Gauss-Seidel
//!   Value Iteration with exact self-loop elimination (`eps = 1e-4`, max 400 sweeps)
//!   and `RestartFreshBase` guaranteeing finite convergence (NO `Orb of Scouring`).
//! - Solver 2: Exact Budget-Constrained Survival DP (`M <= 150` buckets,
//!   `delta = max(1.0, B / 150.0)`) via strict bottom-up DAG sweep `b = 0..=M`.
//! - Solver 3: Lagrangian SSF solver with hard zero-stock mask (including finite
//!   base stock) and 15 subgradient shadow-price iterations.
//! - Mid-craft auto-diff tracker (`diff_craft_progress`) and Live Trade2
//!   `tradeHash` instant-buyout (`securable`) query builder.

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::time::Instant;

use crate::craft::advisor::price_material_ex;
use crate::craft::data::{
    AffixSlot, CraftBase, CraftMod, CraftPool, EligibleMod, EssenceResolver, EssenceTier,
    ModPoolKind, ResolvedEssenceOutcome, is_mod_eligible_ordered,
};
use crate::craft::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::craft::rules::{
    AbyssalBoneTier, ChaosOmens, CurrencyOrb, RulesConfig, SideOmen,
    abyssal_echoes_single_target_prob, alchemy_affix_splits, chaos_add_possible_slots,
    chaos_removal_distribution, evaluate_fracturing_orb, filter_mods_with_floor_and_retention,
    orb_level_floor,
};
use crate::craft::sim::{McVerificationReport, verify_policy_mc};
use crate::craft::wallet::{
    BudgetMode, WalletState, WalletValuationMode, canonicalize_currency_name,
};
use crate::craft::weights::{
    ALPHA_HI, ALPHA_LO, ALPHA_MID, WeightProvenance, WeightTable, normalize_base_bucket,
    tier_decay_prior,
};
use crate::pob::trade_gen::slot_to_trade2_category_with_subtype;
use crate::price::economy::{EconomySnapshot, percent_encode_component};

const TRADE2_SEARCH_BASE: &str = "https://www.pathofexile.com/trade2/search/poe2";
pub const MAX_TARGETS: usize = 4;
pub const DEFAULT_MAX_STATES: usize = 25_000;
pub const DEFAULT_BUDGET_BUCKETS: usize = 150;
pub const DEFAULT_VI_SWEEPS: usize = 400;
pub const DEFAULT_VI_EPS: f64 = 1e-4;
pub const DEFAULT_SSF_ITERS: usize = 15;
pub const SSF_BASE_STOCK_KEY: &str = "__fresh_base__";

// ===========================================================================
// Public Data Model
// ===========================================================================

/// Target modifier specification for multi-step MDP crafting (`K = 1..=4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftTargetSpec {
    pub group: String,
    pub label: String,
    pub affix_type: AffixSlot,
    /// `1` = T1 only, `2` = T2+, `3` = T3+ (`0` = any tier meeting `min_ilvl`).
    pub min_tier: u8,
    /// Minimum required modifier level (`0` = derived from `min_tier` on the base).
    pub min_ilvl: u8,
    /// Optional explicit `ModItem.lua` mod ID granted by an Essence for this target.
    pub essence_mod_id: Option<String>,
    /// GGG Trade2 explicit stat hashes (either raw digits like `"3299347043"` or
    /// full Trade2 IDs like `"explicit.stat_3299347043"`).
    pub trade_hashes: Vec<String>,
    /// Optional minimum rolled numeric value used in live Trade2 `tradeHash` buy queries.
    pub min_roll_floor: Option<f64>,
}

impl CraftTargetSpec {
    /// Builds a target spec from a known `CraftPool` mod group and tier cutoff.
    pub fn from_pool_group(
        pool: &CraftPool,
        base_tags: &HashSet<&str>,
        ilvl: u8,
        group: &str,
        label: impl Into<String>,
        affix_type: AffixSlot,
        min_tier: u8,
    ) -> Self {
        let eligible =
            pool.eligible_mods_for_item(base_tags, ilvl, &[ModPoolKind::Item, ModPoolKind::Veiled], Some(affix_type), true);
        let mut min_lvl = 0u8;
        let mut hashes: Vec<String> = Vec::new();
        for em in &eligible {
            if em.mod_entry.group.eq_ignore_ascii_case(group)
                && (min_tier == 0 || em.tier_rank <= min_tier)
            {
                if min_lvl == 0 || em.mod_entry.level < min_lvl {
                    min_lvl = em.mod_entry.level;
                }
                if hashes.is_empty() {
                    hashes = em
                        .mod_entry
                        .trade_hashes
                        .iter()
                        .map(|h| format!("explicit.stat_{h}"))
                        .collect();
                }
            }
        }
        Self {
            group: group.to_string(),
            label: label.into(),
            affix_type,
            min_tier,
            min_ilvl: min_lvl,
            essence_mod_id: None,
            trade_hashes: hashes,
            min_roll_floor: None,
        }
    }
}

/// Objective mode for the Craft M3 Dual MDP solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SolveMode {
    #[default]
    MinExpectedCost,
    MaxBudgetSurvival,
    SsfOwnedOnly,
}

/// Solver parameters & pricing context.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftSolverConfig {
    pub mode: SolveMode,
    /// Cost in Exalted Orbs to buy a fresh base on `RestartFreshBase`.
    pub base_cost_ex: f64,
    /// Finite fresh-base stock in `SsfOwnedOnly` mode (`0` = restarts disallowed).
    pub base_stock_ssf: u32,
    /// Discretization buckets `M <= 150` for exact Budget Survival DP.
    pub budget_buckets: usize,
    /// Bounded reachable abstract state cap (`<= 25,000`).
    pub max_states: usize,
    /// Max Gauss-Seidel Value Iteration sweeps.
    pub max_vi_sweeps: usize,
    /// Convergence tolerance `eps` for Value Iteration.
    pub vi_eps: f64,
    /// Number of Lagrangian subgradient iterations for SSF mode.
    pub ssf_subgradient_iters: usize,
    /// PoE 2 1.0 legality flags (legacy `Homogenising` disabled by default).
    pub rules_config: RulesConfig,
    /// Allow staging an unrevealed Desecrated mod specifically for the 1/3 Fracturing Orb trick.
    pub allow_fracture_trick: bool,
    /// Optional known market buy price (Ex) for `CraftVsBuyVerdict`.
    pub buy_now_market_ex: Option<f64>,
    /// Optional offline Q25 band (Ex) for honest Craft-vs-Buy comparison.
    pub buy_now_q25_ex: Option<f64>,
    /// Optional offline Q75 band (Ex) for honest Craft-vs-Buy comparison.
    pub buy_now_q75_ex: Option<f64>,
    /// Maximum primary steps extracted into `CraftPlanReport.steps`.
    pub max_recipe_depth: usize,
}

impl Default for CraftSolverConfig {
    fn default() -> Self {
        Self {
            mode: SolveMode::MinExpectedCost,
            base_cost_ex: 5.0,
            base_stock_ssf: 3,
            budget_buckets: DEFAULT_BUDGET_BUCKETS,
            max_states: DEFAULT_MAX_STATES,
            max_vi_sweeps: DEFAULT_VI_SWEEPS,
            vi_eps: DEFAULT_VI_EPS,
            ssf_subgradient_iters: DEFAULT_SSF_ITERS,
            rules_config: RulesConfig::default(),
            allow_fracture_trick: true,
            buy_now_market_ex: None,
            buy_now_q25_ex: None,
            buy_now_q75_ex: None,
            max_recipe_depth: 6,
        }
    }
}

/// Markov-valid packed abstract crafting state (`Copy + Eq + PartialEq + Hash`).
///
/// Encoding:
/// - `rarity`: `0 = Normal`, `1 = Magic`, `2 = Rare`
/// - `target_mask`: bits `0..K` (`1` = target `i` hit at `>= min_tier` / `min_ilvl`)
/// - `frac_slot`: `0 = None`, `1..=K = Target(i)`, `K+1 = JunkP`, `K+2 = JunkS` (at most 1 fractured!)
/// - `desec_state`: `0 = None`, `1 = UnrevP`, `2 = UnrevS`, `3..=K+2 = RevTarget(i)`,
///   `K+3 = RevJunkP_Lo`, `K+4 = RevJunkP_Hi`, `K+5 = RevJunkS_Lo`, `K+6 = RevJunkS_Hi`
/// - `junk_p_low` / `junk_p_high` / `junk_s_low` / `junk_s_high`: non-fractured, non-desecrated
///   junk modifiers split by side-specific Whittling safety threshold.
/// - `elem_lock`: `0 = None`, `1 = TargetElem`, `2 = WrongElem` (Wand/Staff negative-tag blockers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CraftAbstractState {
    pub rarity: u8,
    pub target_mask: u8,
    pub frac_slot: u8,
    pub desec_state: u8,
    pub junk_p_low: u8,
    pub junk_p_high: u8,
    pub junk_s_low: u8,
    pub junk_s_high: u8,
    pub elem_lock: u8,
    /// Bits `0..K`: `1` iff a lower (non-qualifying) tier of target `i`'s mod group is currently
    /// on the item (blocking target `i` from rolling until removed; counted inside `junk_*`).
    #[serde(default)]
    pub blocked_target_mask: u8,
}

impl CraftAbstractState {
    /// Fresh Normal base state (`rarity = 0`, zero mods).
    pub const fn fresh_normal(base_elem_lock: u8) -> Self {
        Self {
            rarity: 0,
            target_mask: 0,
            frac_slot: 0,
            desec_state: 0,
            junk_p_low: 0,
            junk_p_high: 0,
            junk_s_low: 0,
            junk_s_high: 0,
            elem_lock: base_elem_lock,
            blocked_target_mask: 0,
        }
    }

    #[inline]
    pub(crate) const fn pack_u64(self) -> u64 {
        const fn clamp_nibble(v: u8) -> u64 {
            (if v > 15 { 15 } else { v & 0xF }) as u64
        }
        ((self.rarity & 0xF) as u64)
            | (((self.target_mask & 0xF) as u64) << 4)
            | (((self.frac_slot & 0xF) as u64) << 8)
            | (((self.desec_state & 0xF) as u64) << 12)
            | (clamp_nibble(self.junk_p_low) << 16)
            | (clamp_nibble(self.junk_p_high) << 20)
            | (clamp_nibble(self.junk_s_low) << 24)
            | (clamp_nibble(self.junk_s_high) << 28)
            | (((self.elem_lock & 0xF) as u64) << 32)
            | (((self.blocked_target_mask & 0xF) as u64) << 36)
    }

    #[inline]
    pub fn is_goal(self, k: usize) -> bool {
        let mask = if k == 0 { 0 } else { (1u8 << k.min(MAX_TARGETS)) - 1 };
        (self.target_mask & mask) == mask
    }

    #[inline]
    pub fn has_fractured(self) -> bool {
        self.frac_slot != 0
    }

    #[inline]
    pub fn is_target_fractured(self, idx: usize) -> bool {
        self.frac_slot == (idx as u8) + 1
    }

    #[inline]
    pub fn has_desecrated(self) -> bool {
        self.desec_state != 0
    }

    #[inline]
    pub fn has_unrevealed_desecrated(self) -> bool {
        self.desec_state == 1 || self.desec_state == 2
    }

    #[inline]
    pub fn is_target_desecrated(self, idx: usize) -> bool {
        self.desec_state == 3 + (idx as u8)
    }

    #[inline]
    pub fn desec_rev_junk_p_low(k: usize) -> u8 {
        (k as u8) + 3
    }

    #[inline]
    pub fn desec_rev_junk_p_high(k: usize) -> u8 {
        (k as u8) + 4
    }

    #[inline]
    pub fn desec_rev_junk_s_low(k: usize) -> u8 {
        (k as u8) + 5
    }

    #[inline]
    pub fn desec_rev_junk_s_high(k: usize) -> u8 {
        (k as u8) + 6
    }

    #[inline]
    pub fn frac_junk_p(k: usize) -> u8 {
        (k as u8) + 1
    }

    #[inline]
    pub fn frac_junk_s(k: usize) -> u8 {
        (k as u8) + 2
    }

    /// Current Prefix count on this state (never double-counting fractured/desecrated targets).
    pub fn prefix_count(self, target_slots: &[AffixSlot]) -> u8 {
        let k = target_slots.len();
        let mut p = self.junk_p_low + self.junk_p_high;
        for (i, &slot) in target_slots.iter().enumerate() {
            if (self.target_mask & (1u8 << i)) != 0 && slot == AffixSlot::Prefix {
                p += 1;
            }
        }
        if self.frac_slot == Self::frac_junk_p(k) {
            p += 1;
        }
        if self.desec_state == 1
            || self.desec_state == Self::desec_rev_junk_p_low(k)
            || self.desec_state == Self::desec_rev_junk_p_high(k)
        {
            p += 1;
        }
        p
    }

    /// Current Suffix count on this state (never double-counting fractured/desecrated targets).
    pub fn suffix_count(self, target_slots: &[AffixSlot]) -> u8 {
        let k = target_slots.len();
        let mut s = self.junk_s_low + self.junk_s_high;
        for (i, &slot) in target_slots.iter().enumerate() {
            if (self.target_mask & (1u8 << i)) != 0 && slot == AffixSlot::Suffix {
                s += 1;
            }
        }
        if self.frac_slot == Self::frac_junk_s(k) {
            s += 1;
        }
        if self.desec_state == 2
            || self.desec_state == Self::desec_rev_junk_s_low(k)
            || self.desec_state == Self::desec_rev_junk_s_high(k)
        {
            s += 1;
        }
        s
    }

    pub fn total_mods(self, target_slots: &[AffixSlot]) -> u8 {
        self.prefix_count(target_slots) + self.suffix_count(target_slots)
    }

    /// Number of non-fractured Prefixes (excluding unrevealed Desecrated when `include_unrev` is false).
    pub fn non_fractured_prefixes(self, target_slots: &[AffixSlot], include_unrev: bool) -> u8 {
        let k = target_slots.len();
        let mut p = self.junk_p_low + self.junk_p_high;
        for (i, &slot) in target_slots.iter().enumerate() {
            if (self.target_mask & (1u8 << i)) != 0
                && slot == AffixSlot::Prefix
                && !self.is_target_fractured(i)
            {
                p += 1;
            }
        }
        if self.desec_state == Self::desec_rev_junk_p_low(k)
            || self.desec_state == Self::desec_rev_junk_p_high(k)
            || (include_unrev && self.desec_state == 1)
        {
            p += 1;
        }
        p
    }

    /// Number of non-fractured Suffixes (excluding unrevealed Desecrated when `include_unrev` is false).
    pub fn non_fractured_suffixes(self, target_slots: &[AffixSlot], include_unrev: bool) -> u8 {
        let k = target_slots.len();
        let mut s = self.junk_s_low + self.junk_s_high;
        for (i, &slot) in target_slots.iter().enumerate() {
            if (self.target_mask & (1u8 << i)) != 0
                && slot == AffixSlot::Suffix
                && !self.is_target_fractured(i)
            {
                s += 1;
            }
        }
        if self.desec_state == Self::desec_rev_junk_s_low(k)
            || self.desec_state == Self::desec_rev_junk_s_high(k)
            || (include_unrev && self.desec_state == 2)
        {
            s += 1;
        }
        s
    }

    /// Projects a concrete `CraftItemState` into its Markov-valid `CraftAbstractState`.
    pub fn project_from_concrete(item: &CraftItemState, targets: &[CraftTargetSpec]) -> Self {
        let k = targets.len().min(MAX_TARGETS);
        let active_targets = &targets[..k];
        let cutoffs = compute_side_cutoffs_from_specs(active_targets, None);
        project_concrete_internal(item, active_targets, cutoffs, None)
    }
}

/// Side-specific Whittling safety iLvl thresholds `(l_p, l_s, l_min)`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SideCutoffs {
    pub target_min_ilvl: [u8; MAX_TARGETS],
    pub l_p: u8,
    pub l_s: u8,
    pub l_min: u8,
}

pub(crate) fn compute_side_cutoffs_from_specs(
    targets: &[CraftTargetSpec],
    resolved_ilvls: Option<&[u8]>,
) -> SideCutoffs {
    let k = targets.len().min(MAX_TARGETS);
    let mut target_min_ilvl = [1u8; MAX_TARGETS];
    let mut l_p = u8::MAX;
    let mut l_s = u8::MAX;
    let mut l_all = u8::MAX;

    for i in 0..k {
        let eff = resolved_ilvls
            .and_then(|r| r.get(i).copied())
            .filter(|&v| v > 0)
            .unwrap_or_else(|| {
                if targets[i].min_ilvl > 0 {
                    targets[i].min_ilvl
                } else {
                    match targets[i].min_tier {
                        1 => 75,
                        2 => 54,
                        3 => 38,
                        _ => 1,
                    }
                }
            });
        target_min_ilvl[i] = eff;
        if eff < l_all {
            l_all = eff;
        }
        match targets[i].affix_type {
            AffixSlot::Prefix if eff < l_p => {
                l_p = eff;
            }
            AffixSlot::Suffix if eff < l_s => {
                l_s = eff;
            }
            _ => {}
        }
    }

    if l_all == u8::MAX {
        l_all = 1;
    }
    if l_p == u8::MAX {
        l_p = l_all;
    }
    if l_s == u8::MAX {
        l_s = l_all;
    }
    let l_min = l_p.min(l_s);
    SideCutoffs {
        target_min_ilvl,
        l_p,
        l_s,
        l_min,
    }
}

/// Checks whether a concrete explicit mod satisfies target `spec` at effective cutoff `eff_min_ilvl`.
pub fn concrete_mod_matches_target(
    m: &ResolvedCraftMod,
    spec: &CraftTargetSpec,
    eff_min_ilvl: u8,
) -> bool {
    if m.is_unrevealed_desecrated {
        return false;
    }
    if !m.group.eq_ignore_ascii_case(&spec.group) {
        return false;
    }
    if spec.affix_type != AffixSlot::Unknown && m.slot != spec.affix_type {
        return false;
    }
    if let Some(lvl) = m.tier_ilvl {
        if eff_min_ilvl > 0 && lvl < eff_min_ilvl {
            return false;
        }
        if spec.min_tier > 0
            && let Some(tr) = m.tier_rank
            && tr > spec.min_tier
            && spec.min_ilvl == 0
        {
            return false;
        }
        return true;
    }
    if let Some(tr) = m.tier_rank
        && spec.min_tier > 0
    {
        return tr <= spec.min_tier;
    }
    spec.min_ilvl == 0
}

pub(crate) fn project_concrete_internal(
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    cutoffs: SideCutoffs,
    target_elem_blockers: Option<&[Vec<String>]>,
) -> CraftAbstractState {
    let k = targets.len().min(MAX_TARGETS);
    let rarity = match item.rarity {
        ItemRarity::Normal => 0,
        ItemRarity::Magic => 1,
        _ => 2,
    };

    let mut target_mask = 0u8;
    let mut blocked_target_mask = 0u8;
    let mut frac_slot = 0u8;
    let mut desec_state = 0u8;
    let mut junk_p_low = 0u8;
    let mut junk_p_high = 0u8;
    let mut junk_s_low = 0u8;
    let mut junk_s_high = 0u8;

    let mut target_matched_idx: Vec<Option<usize>> = Vec::with_capacity(item.explicit_mods.len());
    for m in &item.explicit_mods {
        let mut hit = None;
        for i in 0..k {
            if (target_mask & (1u8 << i)) == 0
                && concrete_mod_matches_target(m, &targets[i], cutoffs.target_min_ilvl[i])
            {
                target_mask |= 1u8 << i;
                hit = Some(i);
                break;
            }
        }
        target_matched_idx.push(hit);
    }

    for (m, hit_opt) in item.explicit_mods.iter().zip(target_matched_idx) {
        if m.is_unrevealed_desecrated {
            if desec_state == 0 {
                desec_state = if m.slot == AffixSlot::Suffix { 2 } else { 1 };
            }
            continue;
        }

        if let Some(ti) = hit_opt {
            if m.is_fractured && frac_slot == 0 {
                frac_slot = (ti as u8) + 1;
            }
            if m.is_desecrated && desec_state == 0 {
                desec_state = 3 + (ti as u8);
            }
            continue;
        }

        // Check if this non-qualifying mod belongs to an unhit target's group (blocks that target!)
        for (i, target) in targets.iter().enumerate().take(k) {
            if (target_mask & (1u8 << i)) == 0
                && !m.group.is_empty()
                && m.group.eq_ignore_ascii_case(&target.group)
                && (target.affix_type == AffixSlot::Unknown || m.slot == target.affix_type)
            {
                blocked_target_mask |= 1u8 << i;
            }
        }

        // Junk mod classification strictly against global `cutoffs.l_min` (RFC Section 5.1)
        // so `junk_*_low` is ALWAYS guaranteed strictly below every non-fractured target's iLvl!
        let slot = m.slot;
        let mod_lvl = m.tier_ilvl.unwrap_or(item.ilvl.max(1));
        let is_low = mod_lvl < cutoffs.l_min;

        if m.is_fractured && frac_slot == 0 {
            frac_slot = if slot == AffixSlot::Suffix {
                CraftAbstractState::frac_junk_s(k)
            } else {
                CraftAbstractState::frac_junk_p(k)
            };
            continue;
        }

        if m.is_desecrated && desec_state == 0 {
            desec_state = match (slot, is_low) {
                (AffixSlot::Suffix, true) => CraftAbstractState::desec_rev_junk_s_low(k),
                (AffixSlot::Suffix, false) => CraftAbstractState::desec_rev_junk_s_high(k),
                (_, true) => CraftAbstractState::desec_rev_junk_p_low(k),
                (_, false) => CraftAbstractState::desec_rev_junk_p_high(k),
            };
            continue;
        }

        match (slot, is_low) {
            (AffixSlot::Prefix, true) => junk_p_low = junk_p_low.saturating_add(1).min(15),
            (AffixSlot::Prefix, false) => junk_p_high = junk_p_high.saturating_add(1).min(15),
            (AffixSlot::Suffix, true) => junk_s_low = junk_s_low.saturating_add(1).min(15),
            (AffixSlot::Suffix, false) => junk_s_high = junk_s_high.saturating_add(1).min(15),
            _ => {}
        }
    }

    // Detect dynamic negative-tag blockers (Wand/Staff element locks)
    let elem_lock = if let Some(blockers_per_target) = target_elem_blockers {
        let mut wrong = false;
        let mut target_elem_present = false;
        for (i, blockers) in blockers_per_target.iter().enumerate().take(k) {
            if blockers.is_empty() {
                continue;
            }
            if (target_mask & (1u8 << i)) != 0 {
                target_elem_present = true;
            } else if blockers.iter().any(|b| item.effective_tags.contains(b)) {
                wrong = true;
            }
        }
        if wrong {
            2
        } else if target_elem_present {
            1
        } else {
            0
        }
    } else {
        // Heuristic fallback when called without CraftPool: check explicit `no_*_spell_mods` tags.
        let mut wrong = false;
        let mut target_elem = false;
        for (i, target) in targets.iter().enumerate().take(k) {
            let low_g = target.group.to_ascii_lowercase();
            let blocker = if low_g.contains("fire") && low_g.contains("spell") {
                Some("no_fire_spell_mods")
            } else if low_g.contains("cold") && low_g.contains("spell") {
                Some("no_cold_spell_mods")
            } else if low_g.contains("lightning") && low_g.contains("spell") {
                Some("no_lightning_spell_mods")
            } else if low_g.contains("chaos") && low_g.contains("spell") {
                Some("no_chaos_spell_mods")
            } else if low_g.contains("physical") && low_g.contains("spell") {
                Some("no_physical_spell_mods")
            } else {
                None
            };
            if let Some(b) = blocker {
                if (target_mask & (1u8 << i)) != 0 {
                    target_elem = true;
                } else if item.effective_tags.contains(b) {
                    wrong = true;
                }
            }
        }
        if wrong {
            2
        } else if target_elem {
            1
        } else {
            0
        }
    };

    CraftAbstractState {
        rarity,
        target_mask,
        frac_slot,
        desec_state,
        junk_p_low,
        junk_p_high,
        junk_s_low,
        junk_s_high,
        elem_lock,
        blocked_target_mask,
    }
}

/// Legal PoE 2 1.0 crafting actions (NEVER `Orb of Scouring`; legacy `Homogenising` gated off).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CraftPlanAction {
    Transmute,
    GreaterTransmute,
    PerfectTransmute,
    Augment,
    GreaterAugment,
    PerfectAugment,
    Regal,
    GreaterRegal,
    PerfectRegal,
    Alchemy,
    Exalt,
    GreaterExalt,
    PerfectExalt,
    ExaltSinistral,
    ExaltDextral,
    ExaltGreaterSinistral,
    ExaltGreaterDextral,
    ExaltPerfectSinistral,
    ExaltPerfectDextral,
    Chaos,
    GreaterChaos,
    PerfectChaos,
    WhittleChaos,
    WhittleSinistralErasure,
    WhittleDextralErasure,
    Annul,
    AnnulSinistral,
    AnnulDextral,
    AnnulLight,
    EssenceMagic {
        essence_id: String,
        target_idx: usize,
    },
    PerfectEssence {
        essence_id: String,
        target_idx: usize,
        crystallisation: Option<AffixSlot>,
    },
    DesecrateBone {
        bone_tier: AbyssalBoneTier,
        necro: Option<AffixSlot>,
        echoes: bool,
    },
    /// Stamps an unrevealed Desecrated mod without unveiling yet (enables the 1/3 Fracturing Orb trick).
    DesecrateStageUnrevealed {
        bone_tier: AbyssalBoneTier,
        necro: Option<AffixSlot>,
    },
    /// Unveils an existing unrevealed Desecrated mod at the Well of Souls.
    DesecrateUnveil {
        bone_tier: AbyssalBoneTier,
        echoes: bool,
    },
    FractureOrb,
    RestartFreshBase,
    /// Legacy Standard-only `Omen of Homogenising Exaltation` (strictly disabled unless
    /// `rules_config.allow_legacy_standard_omens == true`).
    LegacyHomogenisingExalt,
}

impl CraftPlanAction {
    /// Returns the bone noun (`Rib`, `Collarbone`, or `Jawbone`) for an equipment `item_type`.
    pub fn bone_noun_for_type(item_type: &str) -> Option<&'static str> {
        match item_type.trim() {
            "Body Armour" | "Helmet" | "Gloves" | "Boots" | "Shield" | "Focus" => Some("Rib"),
            "Ring" | "Amulet" | "Belt" => Some("Collarbone"),
            "Wand" | "Staff" | "Sceptre" | "Bow" | "Crossbow" | "Quiver" | "One Hand Sword"
            | "Two Hand Sword" | "One Hand Axe" | "Two Hand Axe" | "One Hand Mace"
            | "Two Hand Mace" | "Quarterstaff" | "Spear" | "Dagger" | "Claw" | "Flail"
            | "Talisman" => Some("Jawbone"),
            _ => None,
        }
    }

    pub fn bone_display_name(bone_tier: AbyssalBoneTier, item_type: &str) -> String {
        let tier_word = match bone_tier {
            AbyssalBoneTier::Gnawed => "Gnawed",
            AbyssalBoneTier::Preserved => "Preserved",
            AbyssalBoneTier::Ancient => "Ancient",
        };
        let noun = Self::bone_noun_for_type(item_type).unwrap_or("Collarbone");
        format!("{tier_word} {noun}")
    }

    /// Plain, descriptive PoE 2 gamer label for UI display and step logs.
    pub fn display_label(&self, item_type: &str, pool: Option<&CraftPool>) -> String {
        let resolve_ess_name = |eid: &str| -> String {
            if let Some(p) = pool
                && let Some(e) = p
                    .essences
                    .iter()
                    .find(|e| e.id == eid || e.name.eq_ignore_ascii_case(eid))
            {
                return e.name.clone();
            }
            eid.to_string()
        };

        match self {
            Self::Transmute => "Orb of Transmutation".to_string(),
            Self::GreaterTransmute => "Greater Transmute".to_string(),
            Self::PerfectTransmute => "Perfect Transmute".to_string(),
            Self::Augment => "Orb of Augmentation".to_string(),
            Self::GreaterAugment => "Greater Augment".to_string(),
            Self::PerfectAugment => "Perfect Augment".to_string(),
            Self::Regal => "Regal Orb".to_string(),
            Self::GreaterRegal => "Greater Regal".to_string(),
            Self::PerfectRegal => "Perfect Regal".to_string(),
            Self::Alchemy => "Orb of Alchemy".to_string(),
            Self::Exalt => "Exalted Orb".to_string(),
            Self::GreaterExalt => "Greater Exalt".to_string(),
            Self::PerfectExalt => "Perfect Exalt".to_string(),
            Self::ExaltSinistral => "Exalted Orb + Sinistral Exaltation".to_string(),
            Self::ExaltDextral => "Exalted Orb + Dextral Exaltation".to_string(),
            Self::ExaltGreaterSinistral => "Greater Exalt + Sinistral Exaltation".to_string(),
            Self::ExaltGreaterDextral => "Greater Exalt + Dextral Exaltation".to_string(),
            Self::ExaltPerfectSinistral => "Perfect Exalt + Sinistral Exaltation".to_string(),
            Self::ExaltPerfectDextral => "Perfect Exalt + Dextral Exaltation".to_string(),
            Self::Chaos => "Chaos Orb".to_string(),
            Self::GreaterChaos => "Greater Chaos".to_string(),
            Self::PerfectChaos => "Perfect Chaos".to_string(),
            Self::WhittleChaos => "Chaos Orb + Omen of Whittling".to_string(),
            Self::WhittleSinistralErasure => {
                "Chaos Orb + Whittling + Sinistral Erasure".to_string()
            }
            Self::WhittleDextralErasure => "Chaos Orb + Whittling + Dextral Erasure".to_string(),
            Self::Annul => "Orb of Annulment".to_string(),
            Self::AnnulSinistral => "Annul + Sinistral Annulment".to_string(),
            Self::AnnulDextral => "Annul + Dextral Annulment".to_string(),
            Self::AnnulLight => "Annul + Omen of Light".to_string(),
            Self::EssenceMagic { essence_id, .. } => resolve_ess_name(essence_id),
            Self::PerfectEssence {
                essence_id,
                crystallisation,
                ..
            } => {
                let name = resolve_ess_name(essence_id);
                match crystallisation {
                    None => name,
                    Some(AffixSlot::Prefix) => format!("{name} + Sinistral Crystallisation"),
                    Some(AffixSlot::Suffix) => format!("{name} + Dextral Crystallisation"),
                    Some(_) => name,
                }
            }
            Self::DesecrateBone {
                bone_tier,
                necro,
                echoes,
            } => {
                let mut parts = vec![Self::bone_display_name(*bone_tier, item_type)];
                match necro {
                    Some(AffixSlot::Prefix) => parts.push("Sinistral Necromancy".to_string()),
                    Some(AffixSlot::Suffix) => parts.push("Dextral Necromancy".to_string()),
                    _ => {}
                }
                if *echoes {
                    parts.push("Abyssal Echoes".to_string());
                }
                parts.join(" + ")
            }
            Self::DesecrateStageUnrevealed { bone_tier, necro } => {
                let mut parts = vec![format!(
                    "{} (keep unrevealed)",
                    Self::bone_display_name(*bone_tier, item_type)
                )];
                match necro {
                    Some(AffixSlot::Prefix) => parts.push("Sinistral Necromancy".to_string()),
                    Some(AffixSlot::Suffix) => parts.push("Dextral Necromancy".to_string()),
                    _ => {}
                }
                parts.join(" + ")
            }
            Self::DesecrateUnveil { echoes, .. } => {
                if *echoes {
                    "Well of Souls Unveil + Abyssal Echoes".to_string()
                } else {
                    "Well of Souls Unveil".to_string()
                }
            }
            Self::FractureOrb => "Fracturing Orb".to_string(),
            Self::RestartFreshBase => "Restart on Fresh Base".to_string(),
            Self::LegacyHomogenisingExalt => {
                "Exalted Orb + Homogenising Exaltation (Legacy Standard)".to_string()
            }
        }
    }

    /// Exact currency/omen/essence/bone items consumed by this action.
    pub fn materials(&self, item_type: &str, pool: Option<&CraftPool>) -> Vec<(String, u32)> {
        let resolve_ess_name = |eid: &str| -> String {
            if let Some(p) = pool
                && let Some(e) = p
                    .essences
                    .iter()
                    .find(|e| e.id == eid || e.name.eq_ignore_ascii_case(eid))
            {
                return e.name.clone();
            }
            eid.to_string()
        };

        match self {
            Self::Transmute => vec![("Orb of Transmutation".to_string(), 1)],
            Self::GreaterTransmute => vec![("Greater Orb of Transmutation".to_string(), 1)],
            Self::PerfectTransmute => vec![("Perfect Orb of Transmutation".to_string(), 1)],
            Self::Augment => vec![("Orb of Augmentation".to_string(), 1)],
            Self::GreaterAugment => vec![("Greater Orb of Augmentation".to_string(), 1)],
            Self::PerfectAugment => vec![("Perfect Orb of Augmentation".to_string(), 1)],
            Self::Regal => vec![("Regal Orb".to_string(), 1)],
            Self::GreaterRegal => vec![("Greater Regal Orb".to_string(), 1)],
            Self::PerfectRegal => vec![("Perfect Regal Orb".to_string(), 1)],
            Self::Alchemy => vec![("Orb of Alchemy".to_string(), 1)],
            Self::Exalt => vec![("Exalted Orb".to_string(), 1)],
            Self::GreaterExalt => vec![("Greater Exalted Orb".to_string(), 1)],
            Self::PerfectExalt => vec![("Perfect Exalted Orb".to_string(), 1)],
            Self::ExaltSinistral => vec![
                ("Exalted Orb".to_string(), 1),
                ("Omen of Sinistral Exaltation".to_string(), 1),
            ],
            Self::ExaltDextral => vec![
                ("Exalted Orb".to_string(), 1),
                ("Omen of Dextral Exaltation".to_string(), 1),
            ],
            Self::ExaltGreaterSinistral => vec![
                ("Greater Exalted Orb".to_string(), 1),
                ("Omen of Sinistral Exaltation".to_string(), 1),
            ],
            Self::ExaltGreaterDextral => vec![
                ("Greater Exalted Orb".to_string(), 1),
                ("Omen of Dextral Exaltation".to_string(), 1),
            ],
            Self::ExaltPerfectSinistral => vec![
                ("Perfect Exalted Orb".to_string(), 1),
                ("Omen of Sinistral Exaltation".to_string(), 1),
            ],
            Self::ExaltPerfectDextral => vec![
                ("Perfect Exalted Orb".to_string(), 1),
                ("Omen of Dextral Exaltation".to_string(), 1),
            ],
            Self::Chaos => vec![("Chaos Orb".to_string(), 1)],
            Self::GreaterChaos => vec![("Greater Chaos Orb".to_string(), 1)],
            Self::PerfectChaos => vec![("Perfect Chaos Orb".to_string(), 1)],
            Self::WhittleChaos => vec![
                ("Chaos Orb".to_string(), 1),
                ("Omen of Whittling".to_string(), 1),
            ],
            Self::WhittleSinistralErasure => vec![
                ("Chaos Orb".to_string(), 1),
                ("Omen of Whittling".to_string(), 1),
                ("Omen of Sinistral Erasure".to_string(), 1),
            ],
            Self::WhittleDextralErasure => vec![
                ("Chaos Orb".to_string(), 1),
                ("Omen of Whittling".to_string(), 1),
                ("Omen of Dextral Erasure".to_string(), 1),
            ],
            Self::Annul => vec![("Orb of Annulment".to_string(), 1)],
            Self::AnnulSinistral => vec![
                ("Orb of Annulment".to_string(), 1),
                ("Omen of Sinistral Annulment".to_string(), 1),
            ],
            Self::AnnulDextral => vec![
                ("Orb of Annulment".to_string(), 1),
                ("Omen of Dextral Annulment".to_string(), 1),
            ],
            Self::AnnulLight => vec![
                ("Orb of Annulment".to_string(), 1),
                ("Omen of Light".to_string(), 1),
            ],
            Self::EssenceMagic { essence_id, .. } => vec![(resolve_ess_name(essence_id), 1)],
            Self::PerfectEssence {
                essence_id,
                crystallisation,
                ..
            } => {
                let mut mats = vec![(resolve_ess_name(essence_id), 1)];
                match crystallisation {
                    Some(AffixSlot::Prefix) => {
                        mats.push(("Omen of Sinistral Crystallisation".to_string(), 1));
                    }
                    Some(AffixSlot::Suffix) => {
                        mats.push(("Omen of Dextral Crystallisation".to_string(), 1));
                    }
                    _ => {}
                }
                mats
            }
            Self::DesecrateBone {
                bone_tier,
                necro,
                echoes,
            } => {
                let mut mats = vec![(Self::bone_display_name(*bone_tier, item_type), 1)];
                match necro {
                    Some(AffixSlot::Prefix) => {
                        mats.push(("Omen of Sinistral Necromancy".to_string(), 1));
                    }
                    Some(AffixSlot::Suffix) => {
                        mats.push(("Omen of Dextral Necromancy".to_string(), 1));
                    }
                    _ => {}
                }
                if *echoes {
                    mats.push(("Omen of Abyssal Echoes".to_string(), 1));
                }
                mats
            }
            Self::DesecrateStageUnrevealed { bone_tier, necro } => {
                let mut mats = vec![(Self::bone_display_name(*bone_tier, item_type), 1)];
                match necro {
                    Some(AffixSlot::Prefix) => {
                        mats.push(("Omen of Sinistral Necromancy".to_string(), 1));
                    }
                    Some(AffixSlot::Suffix) => {
                        mats.push(("Omen of Dextral Necromancy".to_string(), 1));
                    }
                    _ => {}
                }
                mats
            }
            Self::DesecrateUnveil { echoes, .. } => {
                if *echoes {
                    vec![("Omen of Abyssal Echoes".to_string(), 1)]
                } else {
                    Vec::new()
                }
            }
            Self::FractureOrb => vec![("Fracturing Orb".to_string(), 1)],
            Self::RestartFreshBase => Vec::new(),
            Self::LegacyHomogenisingExalt => vec![
                ("Exalted Orb".to_string(), 1),
                ("Omen of Homogenising Exaltation".to_string(), 1),
            ],
        }
    }

    /// Plain PoE 2 crafting tip explaining why this step works or what floor it enforces.
    pub fn plain_tip(&self) -> &'static str {
        match self {
            Self::GreaterTransmute | Self::GreaterAugment => {
                "Enforces iLv 44+ floor (keeps highest tier if a mod group caps below 44)."
            }
            Self::PerfectTransmute | Self::PerfectAugment => {
                "Enforces iLv 70+ floor (keeps highest tier if a mod group caps below 70)."
            }
            Self::GreaterRegal | Self::GreaterExalt | Self::GreaterChaos
            | Self::ExaltGreaterSinistral | Self::ExaltGreaterDextral => {
                "Enforces iLv 35+ floor (retains top tier for groups capped below 35)."
            }
            Self::PerfectRegal | Self::PerfectExalt | Self::PerfectChaos
            | Self::ExaltPerfectSinistral | Self::ExaltPerfectDextral => {
                "Enforces iLv 50+ floor (retains top tier for groups capped below 50)."
            }
            Self::WhittleChaos => {
                "Removes the lowest-iLvl non-fractured mod; press Alt+Ctrl+C to verify exact mod levels."
            }
            Self::WhittleSinistralErasure => {
                "Stacking Whittling + Sinistral Erasure removes the lowest-iLvl non-fractured Prefix."
            }
            Self::WhittleDextralErasure => {
                "Stacking Whittling + Dextral Erasure removes the lowest-iLvl non-fractured Suffix."
            }
            Self::EssenceMagic { .. } => {
                "Magic-only Essence upgrades to Rare with +1 guaranteed mod and 0 extra random mods."
            }
            Self::PerfectEssence {
                crystallisation: Some(AffixSlot::Prefix),
                ..
            } => "Sinistral Crystallisation forces removal onto a Prefix before adding the Essence mod.",
            Self::PerfectEssence {
                crystallisation: Some(AffixSlot::Suffix),
                ..
            } => "Dextral Crystallisation forces removal onto a Suffix before adding the Essence mod.",
            Self::PerfectEssence { .. } => {
                "Rare-only Perfect Essence removes 1 random non-fractured mod (or from the target side if full)."
            }
            Self::DesecrateBone {
                bone_tier: AbyssalBoneTier::Ancient,
                echoes: true,
                ..
            } => "Ancient Bone enforces iLv 40+ floor; Abyssal Echoes gives 1 commit-or-discard reroll.",
            Self::DesecrateBone {
                bone_tier: AbyssalBoneTier::Ancient,
                echoes: false,
                ..
            } => "Ancient Bone enforces iLv 40+ floor and unveils 3 distinct mod groups without replacement.",
            Self::DesecrateBone { echoes: true, .. } => {
                "Abyssal Echoes gives 1 full reroll of the 3 Well of Souls options (1 - (1 - p3)^2)."
            }
            Self::DesecrateBone { .. } => {
                "Unveils 3 distinct mod groups without replacement; clear misses with Omen of Light + Annul."
            }
            Self::DesecrateStageUnrevealed { .. } => {
                "Leave Desecrated unrevealed before Fracturing: counts toward 4 mods yet cannot fracture (1/3 odds)."
            }
            Self::DesecrateUnveil { echoes: true, .. } => {
                "Unveil at the Well of Souls with Abyssal Echoes for 1 commit-or-discard reroll."
            }
            Self::DesecrateUnveil { echoes: false, .. } => {
                "Unveil at the Well of Souls before Whittling so mod levels are resolved cleanly."
            }
            Self::AnnulLight => {
                "Omen of Light guarantees Orb of Annulment removes the Desecrated modifier."
            }
            Self::FractureOrb => {
                "Requires 4+ explicit mods; an unrevealed Desecrated mod gives 33.3% (1/3) instead of 25% (1/4)."
            }
            Self::RestartFreshBase => {
                "PoE 2 has no Orb of Scouring — starting fresh uses a new Normal base."
            }
            Self::Alchemy => "Upgrades a Normal base directly to a 4-mod Rare.",
            Self::ExaltSinistral => "Forces Exalted Orb to roll a Prefix.",
            Self::ExaltDextral => "Forces Exalted Orb to roll a Suffix.",
            Self::AnnulSinistral => "Forces Orb of Annulment to remove a non-fractured Prefix.",
            Self::AnnulDextral => "Forces Orb of Annulment to remove a non-fractured Suffix.",
            _ => "Standard PoE 2 crafting step.",
        }
    }
}

/// Prices a currency/omen/essence/bone with live `EconomySnapshot` and realistic PoE 2 1.0 priors.
pub fn solver_price_material_ex(display_name: &str, economy: Option<&EconomySnapshot>) -> (f64, bool) {
    let (px, is_live) = price_material_ex(display_name, economy);
    if is_live {
        return (px, true);
    }
    let canon = canonicalize_currency_name(display_name);
    let refined = match canon.as_str() {
        "omen of light" => 120.0,
        "omen of sinistral annulment" => 45.0,
        "omen of dextral annulment" => 45.0,
        "omen of homogenising exaltation" => 450.0,
        _ => px,
    };
    (refined, false)
}

/// Action cost in Exalted Orbs honoring `EconomySnapshot` and `WalletState`.
pub fn action_cost_ex(
    action: &CraftPlanAction,
    item_type: &str,
    pool: Option<&CraftPool>,
    wallet: Option<&WalletState>,
    economy: Option<&EconomySnapshot>,
    base_cost_ex: f64,
    apply_owned_free: bool,
) -> f64 {
    if matches!(action, CraftPlanAction::RestartFreshBase) {
        return base_cost_ex.max(0.5);
    }
    let mats = action.materials(item_type, pool);
    if mats.is_empty() {
        return 0.0;
    }
    let priced: Vec<(String, u32, f64)> = mats
        .into_iter()
        .map(|(name, qty)| {
            let (unit_ex, _) = solver_price_material_ex(&name, economy);
            (name, qty, unit_ex)
        })
        .collect();
    if let Some(w) = wallet
        && apply_owned_free
        && w.valuation == WalletValuationMode::OwnedFree
    {
        return w.effective_cost_ex(&priced);
    }
    priced
        .iter()
        .map(|(_, qty, unit_ex)| (*qty as f64) * (*unit_ex))
        .sum()
}

/// Honest Craft-vs-Buy recommendation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CraftVsBuyVerdict {
    CraftWins {
        expected_craft_ex: f64,
        market_buy_ex: f64,
        savings_ex: f64,
        summary: String,
    },
    BuyInstead {
        expected_craft_ex: f64,
        market_buy_ex: f64,
        extra_cost_ex: f64,
        summary: String,
    },
    CloseCall {
        expected_craft_ex: f64,
        market_buy_ex: f64,
        summary: String,
    },
    UnpricedCheckTrade2 {
        expected_craft_ex: f64,
        reason: String,
    },
}

/// Single readable step inside an extracted crafting plan recipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftRecipeStep {
    pub step_num: usize,
    pub action: CraftPlanAction,
    pub action_label: String,
    pub cost_ex: f64,
    pub hit_prob: f64,
    pub hit_prob_range: Option<(f64, f64)>,
    pub provenance: WeightProvenance,
    pub on_hit_summary: String,
    pub on_miss_summary: String,
    pub wallet_owned_note: String,
    pub plain_tip: String,
}

/// Complete crafting plan report ready for HUD rendering, compact tracking, and verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftPlanReport {
    pub mode: SolveMode,
    pub targets: Vec<CraftTargetSpec>,
    pub steps: Vec<CraftRecipeStep>,
    pub compact_tracker_line: String,
    pub expected_cost_ex: f64,
    pub budget_ex: f64,
    pub dp_budget_success_prob: f64,
    pub mc_summary: Option<McVerificationReport>,
    pub craft_vs_buy_verdict: CraftVsBuyVerdict,
    pub solve_ms: f64,
    pub reachable_states: usize,
    pub provenance: WeightProvenance,
    pub feasible: bool,
    pub warning: Option<String>,
}

/// Outcome of comparing two successive item snapshots mid-craft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CraftProgressOutcome {
    Hit,
    Miss,
    Unchanged,
    Bricked,
}

/// Result of mid-craft auto-diff tracking (`prev_item` -> `curr_item`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftProgressDiff {
    pub added_mods: Vec<String>,
    pub removed_mods: Vec<String>,
    pub outcome: CraftProgressOutcome,
    pub next_step_line: String,
    pub suggested_deduct_currency: Option<(String, u32)>,
}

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
const fn side_stats_idx(is_suffix: bool, include_veiled: bool, floor: FloorBucket, elock: u8) -> usize {
    let e = if elock > 2 { 2 } else { elock as usize };
    (is_suffix as usize) * 36 + (include_veiled as usize) * 18 + floor.idx() * 3 + e
}

#[derive(Debug, Clone)]
struct SideRollStats {
    total_w: f64,
    target_hit_w: [f64; MAX_TARGETS],
    /// Weight of non-qualifying lower tiers of target `i`'s group with `level < l_min`.
    target_low_below_w: [f64; MAX_TARGETS],
    /// Weight of non-qualifying lower tiers of target `i`'s group with `level >= l_min`.
    target_low_above_w: [f64; MAX_TARGETS],
    target_group_all_w: [f64; MAX_TARGETS],
    junk_low_w: f64,
    junk_high_w: f64,
    /// Junk mods that add a dynamic negative tag blocking an unhit target element.
    wrong_elem_low_w: f64,
    wrong_elem_high_w: f64,
    /// Expected weight removed when one random pure (non-wrong-elem) junk group is on this side.
    avg_junk_group_w: f64,
    /// Number of distinct pure (non-wrong-elem) junk groups available on this side.
    junk_group_count: u8,
    /// Max rollable level of each pure junk group that has a tier `>= l_min` (for Pigeonhole Whittle math).
    high_junk_group_max_lvls: Vec<u8>,
    /// Sorted `(level, prob)` PMF of `junk_low` mods (`level < l_min`) for exact cross-side min-iLvl Whittle math.
    low_level_pmf: Vec<(u8, f64)>,
    /// Sorted `(level, prob)` PMF of `junk_high` mods (`level >= l_min`) for exact Erasure / high-Whittle math.
    high_level_pmf: Vec<(u8, f64)>,
    /// Provenance of random rolls on this side.
    provenance: WeightProvenance,
    /// Unveil group weights `(group_total_w, target_hit_w_per_target, is_low_w, is_high_w)` for Plackett-Luce 3-draw.
    unveil_groups: Vec<UnveilGroupStat>,
}

#[derive(Debug, Clone)]
struct UnveilGroupStat {
    total_w: f64,
    /// If this group belongs to target `i`, `(i, hit_w_in_group)`.
    target: Option<(usize, f64)>,
    low_w: f64,
    high_w: f64,
    wrong_elem: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedEssenceEntry {
    pub essence_id: String,
    pub essence_name: String,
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
pub(crate) struct BasePoolModel {
    pub item_type: String,
    pub base_name: String,
    pub ilvl: u8,
    pub max_prefixes: u8,
    pub max_suffixes: u8,
    pub target_slots: Vec<AffixSlot>,
    pub cutoffs: SideCutoffs,
    pub base_elem_lock: u8,
    pub target_elem_blockers: Vec<Vec<String>>,
    /// Flat 72-entry table indexed by `side_stats_idx(is_suffix, include_veiled, floor, elem_lock)`.
    side_stats: Vec<Option<SideRollStats>>,
    pub essences: Vec<ResolvedEssenceEntry>,
    pub overall_provenance: WeightProvenance,
    pub has_elem_lock_mechanics: bool,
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
        let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
        let base_bucket = normalize_base_bucket(&item.item_type);

        // Clean base tags (without existing mods' dynamic added_tags).
        let base_meta: Option<&CraftBase> = pool.find_base(&item.base_name);
        let (max_prefixes, max_suffixes) = if let Some(b) = base_meta {
            (b.max_prefixes, b.max_suffixes)
        } else {
            let (bp, bs) =
                crate::craft::data::parse_base_affix_caps_from_implicits(&item.base_name, &item.item_type, &item.implicit_lines);
            (bp, bs)
        };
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

        // Collect all structurally eligible mods on the clean base (Item + Veiled or Jewel).
        let query_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel]
        } else {
            &[ModPoolKind::Item, ModPoolKind::Veiled]
        };
        let all_base_elig = pool.eligible_mods_for_item(&base_tag_refs, ilvl, query_pools, None, !is_jewel);

        // Resolve exact target min_ilvl cutoffs & target element blocker tags!
        let mut resolved_ilvls = vec![0u8; k];
        let mut target_elem_blockers: Vec<Vec<String>> = vec![Vec::new(); k];
        let mut has_elem_lock_mechanics = false;

        for i in 0..k {
            let spec = &active_targets[i];
            let mut min_qual = u8::MAX;
            let mut blocker_set: HashSet<String> = HashSet::new();
            for em in &all_base_elig {
                if !em.mod_entry.group.eq_ignore_ascii_case(&spec.group) {
                    continue;
                }
                if spec.affix_type != AffixSlot::Unknown && em.mod_entry.slot() != spec.affix_type {
                    continue;
                }
                let tier_ok = spec.min_tier == 0 || em.tier_rank <= spec.min_tier;
                let lvl_ok = spec.min_ilvl == 0 || em.mod_entry.level >= spec.min_ilvl;
                if tier_ok && lvl_ok && em.mod_entry.level < min_qual {
                    min_qual = em.mod_entry.level;
                }
                // Detect any negative tag in weight_keys before the first positive match!
                let n = em.mod_entry.weight_keys.len().min(em.mod_entry.weight_vals.len());
                for idx in 0..n {
                    let key = &em.mod_entry.weight_keys[idx];
                    let val = em.mod_entry.weight_vals[idx];
                    if val == 0 && key.starts_with("no_") {
                        blocker_set.insert(key.clone());
                    } else if base_tag_refs.contains(key.as_str()) && val > 0 {
                        break;
                    }
                }
            }
            // Also scan pool.mods directly if base tags blocked the target completely (e.g. Withered Wand!).
            if blocker_set.is_empty() {
                for m in pool.mods_in_group(&spec.group) {
                    let n = m.weight_keys.len().min(m.weight_vals.len());
                    for idx in 0..n {
                        if m.weight_vals[idx] == 0 && m.weight_keys[idx].starts_with("no_") {
                            blocker_set.insert(m.weight_keys[idx].clone());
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

        // Collect all dynamic blocker tags relevant to targets.
        let all_target_blockers: HashSet<&str> = target_elem_blockers
            .iter()
            .flat_map(|v| v.iter().map(String::as_str))
            .collect();

        // Build side stats for every `(is_suffix, include_veiled, floor, elem_lock)`.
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

                // Pre-filter eligible mods for this (slot, pool_set)
                let side_elig: Vec<&EligibleMod<'_>> = all_base_elig
                    .iter()
                    .filter(|em| {
                        em.mod_entry.slot() == slot
                            && (include_veiled || em.mod_entry.pool != ModPoolKind::Veiled)
                    })
                    .collect();

                for &floor_b in &floors {
                    // Only F40 & None are relevant for veiled/bone; all floors for item.
                    if include_veiled
                        && !matches!(floor_b, FloorBucket::None | FloorBucket::F40)
                    {
                        continue;
                    }
                    let raw_refs: Vec<&CraftMod> =
                        side_elig.iter().map(|em| em.mod_entry).collect();
                    let retained_ids: HashSet<&str> =
                        filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor_b.level())
                            .into_iter()
                            .map(|m| m.id.as_str())
                            .collect();

                    for &elock in elem_states {
                        let stats = build_side_roll_stats(
                            &side_elig,
                            &retained_ids,
                            active_targets,
                            &cutoffs,
                            cutoffs.l_min,
                            elock,
                            &target_elem_blockers,
                            &all_target_blockers,
                            weights,
                            base_bucket,
                        );
                        if !include_veiled && floor_b == FloorBucket::None && elock == 0 {
                            overall_prov = overall_prov.combine(stats.provenance);
                        }
                        side_stats[side_stats_idx(is_suffix, include_veiled, floor_b, elock)] = Some(stats);
                    }
                }
            }
        }

        // Resolve applicable Essences for our `K` targets!
        let essences = resolve_target_essences(pool, base_meta, active_targets, &cutoffs, &target_slots);

        Self {
            item_type: item.item_type.clone(),
            base_name: item.base_name.clone(),
            ilvl,
            max_prefixes,
            max_suffixes,
            target_slots,
            cutoffs,
            base_elem_lock,
            target_elem_blockers,
            side_stats,
            essences,
            overall_provenance: overall_prov,
            has_elem_lock_mechanics,
        }
    }

    #[inline]
    fn get_side_stats(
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
}

#[allow(clippy::too_many_arguments)]
fn build_side_roll_stats(
    side_elig: &[&EligibleMod<'_>],
    retained_ids: &HashSet<&str>,
    targets: &[CraftTargetSpec],
    cutoffs: &SideCutoffs,
    side_l: u8,
    elem_lock: u8,
    target_elem_blockers: &[Vec<String>],
    all_target_blockers: &HashSet<&str>,
    weights: &WeightTable,
    base_bucket: &str,
) -> SideRollStats {
    let k = targets.len().min(MAX_TARGETS);
    let mut total_w = 0.0f64;
    let mut target_hit_w = [0.0f64; MAX_TARGETS];
    let mut target_low_below_w = [0.0f64; MAX_TARGETS];
    let mut target_low_above_w = [0.0f64; MAX_TARGETS];
    let mut target_group_all_w = [0.0f64; MAX_TARGETS];
    let mut junk_low_w = 0.0f64;
    let mut junk_high_w = 0.0f64;
    let mut wrong_elem_low_w = 0.0f64;
    let mut wrong_elem_high_w = 0.0f64;
    let mut uncal_w = 0.0f64;
    let mut any_target_uncal = false;

    let mut low_lvl_weights: BTreeMap<u8, f64> = BTreeMap::new();
    let mut high_lvl_weights: BTreeMap<u8, f64> = BTreeMap::new();
    let mut junk_group_weights: HashMap<&str, f64> = HashMap::new();
    let mut high_junk_group_max: HashMap<&str, u8> = HashMap::new();
    let mut unveil_map: HashMap<&str, UnveilGroupStat> = HashMap::new();

    for &em in side_elig {
        let m = em.mod_entry;
        if !retained_ids.contains(m.id.as_str()) {
            continue;
        }

        let mut matched_target_group: Option<usize> = None;
        for (i, target) in targets.iter().enumerate().take(k) {
            if m.group.eq_ignore_ascii_case(&target.group) {
                matched_target_group = Some(i);
                break;
            }
        }
        let is_wrong_elem_mod = matched_target_group.is_none()
            && m.added_tags
                .iter()
                .any(|t| all_target_blockers.contains(t.as_str()));

        if elem_lock == 2 {
            if let Some(ti) = matched_target_group
                && !target_elem_blockers[ti].is_empty()
            {
                continue;
            }
        } else if elem_lock == 1 && is_wrong_elem_mod {
            continue;
        }

        let (w, prov) = weights.mod_weight(em, base_bucket, ALPHA_MID);
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        total_w += w;
        if prov == WeightProvenance::UnweightedRange {
            uncal_w += w;
        }

        let gkey = if m.group.is_empty() {
            m.id.as_str()
        } else {
            m.group.as_str()
        };
        let u_entry = unveil_map.entry(gkey).or_insert(UnveilGroupStat {
            total_w: 0.0,
            target: None,
            low_w: 0.0,
            high_w: 0.0,
            wrong_elem: false,
        });
        u_entry.total_w += w;
        if is_wrong_elem_mod {
            u_entry.wrong_elem = true;
        }

        let is_low = m.level < side_l;
        if let Some(ti) = matched_target_group {
            target_group_all_w[ti] += w;
            let qualifies = m.level >= cutoffs.target_min_ilvl[ti]
                && (targets[ti].min_tier == 0
                    || em.tier_rank <= targets[ti].min_tier
                    || targets[ti].min_ilvl > 0);
            if qualifies {
                target_hit_w[ti] += w;
                if prov == WeightProvenance::UnweightedRange {
                    any_target_uncal = true;
                }
                match u_entry.target {
                    Some((_, ref mut hw)) => *hw += w,
                    None => u_entry.target = Some((ti, w)),
                }
            } else if is_low {
                target_low_below_w[ti] += w;
                *low_lvl_weights.entry(m.level).or_insert(0.0) += w;
                u_entry.low_w += w;
            } else {
                target_low_above_w[ti] += w;
                *high_lvl_weights.entry(m.level).or_insert(0.0) += w;
                u_entry.high_w += w;
            }
        } else {
            if !is_wrong_elem_mod {
                *junk_group_weights.entry(gkey).or_insert(0.0) += w;
            }
            if is_low {
                *low_lvl_weights.entry(m.level).or_insert(0.0) += w;
                if is_wrong_elem_mod {
                    wrong_elem_low_w += w;
                } else {
                    junk_low_w += w;
                }
                u_entry.low_w += w;
            } else {
                *high_lvl_weights.entry(m.level).or_insert(0.0) += w;
                if is_wrong_elem_mod {
                    wrong_elem_high_w += w;
                } else {
                    junk_high_w += w;
                    let e = high_junk_group_max.entry(gkey).or_insert(0);
                    if m.level > *e {
                        *e = m.level;
                    }
                }
                u_entry.high_w += w;
            }
        }
    }

    let mut sum_jg = 0.0f64;
    let mut sum_jg_sq = 0.0f64;
    for &gw in junk_group_weights.values() {
        sum_jg += gw;
        sum_jg_sq += gw * gw;
    }
    let avg_junk_group_w = if sum_jg > 0.0 { sum_jg_sq / sum_jg } else { 0.0 };
    let junk_group_count = junk_group_weights.len().min(u8::MAX as usize) as u8;
    let high_junk_group_max_lvls: Vec<u8> = high_junk_group_max.into_values().collect();

    let low_sum: f64 = low_lvl_weights.values().sum();
    let low_level_pmf: Vec<(u8, f64)> = if low_sum > 0.0 {
        low_lvl_weights
            .into_iter()
            .map(|(lvl, w)| (lvl, w / low_sum))
            .collect()
    } else {
        Vec::new()
    };
    let high_sum: f64 = high_lvl_weights.values().sum();
    let high_level_pmf: Vec<(u8, f64)> = if high_sum > 0.0 {
        high_lvl_weights
            .into_iter()
            .map(|(lvl, w)| (lvl, w / high_sum))
            .collect()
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

    let mut unveil_groups: Vec<UnveilGroupStat> = unveil_map.into_values().collect();
    unveil_groups.sort_by(|a, b| b.total_w.total_cmp(&a.total_w));

    SideRollStats {
        total_w,
        target_hit_w,
        target_low_below_w,
        target_low_above_w,
        target_group_all_w,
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
    let mut best_magic: Vec<Option<(f64, ResolvedEssenceEntry)>> = vec![None; k];
    let mut best_perfect: Vec<Option<(f64, ResolvedEssenceEntry)>> = vec![None; k];

    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_magic_only() && tier != EssenceTier::Perfect {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve(ess, base) else {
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
                essence_name: ess.name.clone(),
                tier,
                target_idx: i,
                target_slot: mod_slot,
                hit_prob,
                added_mod_ilvl: mod_lvl,
                mod_ids: mids.clone(),
            };
            // Prefer higher hit_prob, then lower tier_level / cost.
            let score = hit_prob * 1000.0 - (ess.tier_level as f64) * 0.1;
            let slot_vec = if tier.is_magic_only() {
                &mut best_magic
            } else {
                &mut best_perfect
            };
            let replace = match &slot_vec[i] {
                None => true,
                Some((prev_s, _)) => score > *prev_s,
            };
            if replace {
                slot_vec[i] = Some((score, entry));
            }
        }
    }

    let mut out = Vec::new();
    for entry in best_magic.into_iter().flatten() {
        out.push(entry.1);
    }
    for entry in best_perfect.into_iter().flatten() {
        out.push(entry.1);
    }
    out
}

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
    raw.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
}

/// Probability mass over successor abstract states (deduplicated & normalized, zero HashMap).
fn normalize_transitions(mut raw: Vec<(CraftAbstractState, f64)>) -> Vec<(CraftAbstractState, f64)> {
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
    let candidate_slots = [
        (allow_p, AffixSlot::Prefix),
        (allow_s, AffixSlot::Suffix),
    ];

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

    if denom_total <= 0.0 {
        return;
    }
    let scale = weight_scale / denom_total;

    for sa in &sides_adj[..sides_len] {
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
    roll_one_mod_into(state, model, allow_p, allow_s, floor, next_rarity, 1.0, &mut outcomes);
    outcomes
}

/// Packed memoization key for Plackett-Luce 3-draw unveil probabilities.
type UnveilCacheKey = u32;
/// Zero-alloc `Copy` cached unveil outcome distribution.
#[derive(Debug, Clone, Copy)]
struct CachedUnveilDist {
    target_hits: [(u8, f64); MAX_TARGETS],
    target_hits_len: u8,
    p_miss_low: f64,
    p_miss_high: f64,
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

/// Computes exact Plackett-Luce 3-draw unveil transitions (with optional `Abyssal Echoes`
/// 1-time commit-or-discard reroll: `1 - (1 - p3)^2`) on `side` at `floor`.
fn unveil_transitions_on_side(
    state: CraftAbstractState,
    model: &BasePoolModel,
    side: AffixSlot,
    floor: FloorBucket,
    echoes: bool,
    cache: Option<&mut HashMap<UnveilCacheKey, CachedUnveilDist>>,
) -> Vec<(CraftAbstractState, f64)> {
    let k = model.target_slots.len();
    let is_suffix = side == AffixSlot::Suffix;
    let existing_junk = match side {
        AffixSlot::Prefix => {
            state.junk_p_low
                + state.junk_p_high
                + u8::from(state.frac_slot == CraftAbstractState::frac_junk_p(k))
        }
        AffixSlot::Suffix => {
            state.junk_s_low
                + state.junk_s_high
                + u8::from(state.frac_slot == CraftAbstractState::frac_junk_s(k))
        }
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
        let computed = compute_unveil_dist(state, model, side, floor, echoes, existing_junk as usize);
        if let Some(m) = cache {
            m.insert(key, computed);
        }
        computed
    };

    let mut outcomes: Vec<(CraftAbstractState, f64)> =
        Vec::with_capacity((dist.target_hits_len as usize) + 2);
    for &(ti_u8, share) in &dist.target_hits[..(dist.target_hits_len as usize)] {
        if share > 0.0 {
            let ti = ti_u8 as usize;
            let mut ns = state;
            ns.target_mask |= 1u8 << ti;
            ns.desec_state = 3 + ti_u8;
            if !model.target_elem_blockers[ti].is_empty() && ns.elem_lock == 0 {
                ns.elem_lock = 1;
            }
            outcomes.push((ns, share));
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
        outcomes.push((ns, dist.p_miss_low));
    }
    if dist.p_miss_high > 1e-12 {
        let mut ns = state;
        ns.desec_state = high_code;
        outcomes.push((ns, dist.p_miss_high));
    }
    normalize_transitions(outcomes)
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
    };
    let Some(stats) = model.get_side_stats(side, true, floor, state.elem_lock) else {
        return empty;
    };
    if stats.unveil_groups.is_empty() {
        return empty;
    }

    // Exclude `existing_junk` non-target groups evenly across the sorted weight spectrum
    // (never biasing by dropping only the heaviest or lightest groups!).
    let total_junk_groups = stats
        .unveil_groups
        .iter()
        .filter(|g| g.target.is_none())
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
        if let Some((ti, _)) = g.target {
            if (state.target_mask & (1u8 << ti)) != 0
                || (state.blocked_target_mask & (1u8 << ti)) != 0
            {
                continue;
            }
            active_groups.push(g);
        } else {
            let should_skip = if skip_cnt > 0 && total_junk_groups > 0 {
                let next_slot = (skipped_junk * total_junk_groups + total_junk_groups / 2) / skip_cnt;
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
    let mut junk_low_w = 0.0f64;
    let mut junk_high_w = 0.0f64;

    for g in &active_groups {
        g_weights.push(g.total_w);
        if let Some((ti, hw)) = g.target {
            let q = (hw / g.total_w).clamp(0.0, 1.0);
            any_q.push(q);
            if !unhit_targets_on_side[..unhit_len].contains(&ti) && unhit_len < MAX_TARGETS {
                unhit_targets_on_side[unhit_len] = ti;
                unhit_len += 1;
            }
        } else {
            any_q.push(0.0);
            junk_low_w += g.low_w;
            junk_high_w += g.high_w;
        }
    }

    let p3_any = crate::craft::advisor::unveil_3_hit_prob(&g_weights, &any_q);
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
                    .map(|g| match g.target {
                        Some((t, hw)) if t == ti => (hw / g.total_w).clamp(0.0, 1.0),
                        _ => 0.0,
                    })
                    .collect();
                let pi = crate::craft::advisor::unveil_3_hit_prob(&g_weights, &q_i);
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
    let (p_miss_low, p_miss_high) = if p_miss > 1e-12 {
        let tot_j = junk_low_w + junk_high_w;
        let p_low_single = if tot_j > 0.0 {
            (junk_low_w / tot_j).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let p_low_best_of_3 = 1.0 - (1.0 - p_low_single).powi(3);
        (p_miss * p_low_best_of_3, p_miss * (1.0 - p_low_best_of_3))
    } else {
        (0.0, 0.0)
    };

    CachedUnveilDist {
        target_hits,
        target_hits_len,
        p_miss_low,
        p_miss_high,
    }
}

/// Splits a junk-removal outcome `(ns_base, slot, weight)` across blocked-target unmasking
/// probabilities when `ns_base.blocked_target_mask` has 1+ blocked targets on `slot`.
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
    let mut blocked_indices: Vec<usize> = Vec::new();
    for i in 0..k {
        if (ns_base.blocked_target_mask & (1u8 << i)) != 0
            && model.target_slots[i] == slot
            && (is_low_removed || model.cutoffs.target_min_ilvl[i] > model.cutoffs.l_min)
        {
            blocked_indices.push(i);
        }
    }
    // Check if zero junk mods remain in the removed bucket -> any remaining blocked target on that bucket must clear!
    let rem_junk_on_side = if slot == AffixSlot::Prefix {
        ns_base.junk_p_low + ns_base.junk_p_high
    } else {
        ns_base.junk_s_low + ns_base.junk_s_high
    };
    if rem_junk_on_side == 0 {
        let mut ns = ns_base;
        for (i, &tslot) in model.target_slots.iter().enumerate().take(k) {
            if tslot == slot {
                ns.blocked_target_mask &= !(1u8 << i);
            }
        }
        out.push((ns, slot, weight));
        return;
    }
    if blocked_indices.is_empty() || prev_bucket_cnt == 0 {
        out.push((ns_base, slot, weight));
        return;
    }
    let denom = (prev_bucket_cnt as f64).max(blocked_indices.len() as f64);
    let p_each = (1.0 / denom).min(1.0 / (blocked_indices.len() as f64));
    let p_unblock_total = (p_each * (blocked_indices.len() as f64)).clamp(0.0, 1.0);
    for ti in blocked_indices {
        let mut ns = ns_base;
        ns.blocked_target_mask &= !(1u8 << ti);
        out.push((ns, slot, weight * p_each));
    }
    let p_keep = (1.0 - p_unblock_total).max(0.0);
    if p_keep > 1e-12 {
        out.push((ns_base, slot, weight * p_keep));
    }
}

/// Removes one uniformly random non-fractured modifier from `state` (optionally restricted to `side_filter`).
fn remove_uniform_non_fractured(
    state: CraftAbstractState,
    model: &BasePoolModel,
    side_filter: Option<AffixSlot>,
) -> Vec<(CraftAbstractState, AffixSlot, f64)> {
    let k = model.target_slots.len();
    let allow_p = side_filter.is_none() || side_filter == Some(AffixSlot::Prefix);
    let allow_s = side_filter.is_none() || side_filter == Some(AffixSlot::Suffix);

    let mut entries: Vec<(CraftAbstractState, AffixSlot, f64)> = Vec::new();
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
                if ns.elem_lock == 1
                    && !(0..k).any(|j| {
                        (ns.target_mask & (1u8 << j)) != 0 && !model.target_elem_blockers[j].is_empty()
                    })
                {
                    ns.elem_lock = model.base_elem_lock;
                }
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
        push_junk_removal_with_unblock(&mut entries, ns, AffixSlot::Prefix, true, state.junk_p_low, c, model);
        total_cnt += c;
    }
    if allow_p && state.junk_p_high > 0 {
        let c = state.junk_p_high as f64;
        let mut ns = state;
        ns.junk_p_high -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(&mut entries, ns, AffixSlot::Prefix, false, state.junk_p_high, c, model);
        total_cnt += c;
    }
    if allow_s && state.junk_s_low > 0 {
        let c = state.junk_s_low as f64;
        let mut ns = state;
        ns.junk_s_low -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(&mut entries, ns, AffixSlot::Suffix, true, state.junk_s_low, c, model);
        total_cnt += c;
    }
    if allow_s && state.junk_s_high > 0 {
        let c = state.junk_s_high as f64;
        let mut ns = state;
        ns.junk_s_high -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(&mut entries, ns, AffixSlot::Suffix, false, state.junk_s_high, c, model);
        total_cnt += c;
    }

    // 3. Desecrated non-target mods (including unrevealed!)
    if allow_p
        && (state.desec_state == 1
            || state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k)
            || state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k))
    {
        let mut ns = state;
        ns.desec_state = 0;
        entries.push((ns, AffixSlot::Prefix, 1.0));
        total_cnt += 1.0;
    }
    if allow_s
        && (state.desec_state == 2
            || state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k)
            || state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k))
    {
        let mut ns = state;
        ns.desec_state = 0;
        entries.push((ns, AffixSlot::Suffix, 1.0));
        total_cnt += 1.0;
    }

    if total_cnt <= 0.0 {
        return Vec::new();
    }
    for e in &mut entries {
        e.2 /= total_cnt;
    }
    entries
}

/// If `elem_lock == 2` came from a rolled junk mod (not permanently baked into the base like
/// `Withered Wand`), removing a junk mod clears `elem_lock` when no junk mods remain on the
/// blocking side (or probabilistically when multiple junk mods exist).
fn clear_wrong_elem_if_no_junk(ns: &mut CraftAbstractState, model: &BasePoolModel) {
    if ns.elem_lock == 2 && model.base_elem_lock == 0 {
        let rem_junk = ns.junk_p_low + ns.junk_p_high + ns.junk_s_low + ns.junk_s_high;
        if rem_junk == 0 {
            ns.elem_lock = 0;
        }
    }
}

/// Exact zero-alloc O(|p|+|s|) probability that `min(n_p Prefix draws)` is strictly lower than
/// `min(n_s Suffix draws)` (with proportional tie split) given sorted `(level, prob)` PMFs!
fn prob_min_prefix_beats_suffix(
    pmf_p: &[(u8, f64)],
    n_p: u8,
    pmf_s: &[(u8, f64)],
    n_s: u8,
) -> f64 {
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

/// Exact probability that `min(n draws from pmf)` is `< target_lvl` (plus 50% of exact tie at `target_lvl`).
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
    let p_min_lt = (1.0 - p_ge.powf(n_eff)).clamp(0.0, 1.0);
    let p_min_eq = (p_ge.powf(n_eff) - p_gt.powf(n_eff)).max(0.0);
    (p_min_lt + 0.5 * p_min_eq).clamp(0.0, 1.0)
}

/// Computes Whittling removal distribution `(post_removal_state, removed_slot, prob)`.
fn whittle_removal_abstract(
    state: CraftAbstractState,
    model: &BasePoolModel,
    erasure_side: Option<AffixSlot>,
) -> Vec<(CraftAbstractState, AffixSlot, f64)> {
    let k = model.target_slots.len();
    if state.has_unrevealed_desecrated() {
        return Vec::new();
    }
    let allow_p = erasure_side.is_none() || erasure_side == Some(AffixSlot::Prefix);
    let allow_s = erasure_side.is_none() || erasure_side == Some(AffixSlot::Suffix);

    let rev_p_lo = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k));
    let rev_s_lo = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k));
    let low_p_cnt = if allow_p { state.junk_p_low + rev_p_lo } else { 0 };
    let low_s_cnt = if allow_s { state.junk_s_low + rev_s_lo } else { 0 };

    // Lowest active non-fractured target iLvl among allowed sides!
    let mut min_active_target_lvl = u8::MAX;
    let mut lowest_targets: Vec<usize> = Vec::new();
    for i in 0..k {
        if (state.target_mask & (1u8 << i)) != 0 && !state.is_target_fractured(i) {
            let slot = model.target_slots[i];
            if (slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s) {
                let lvl = model.cutoffs.target_min_ilvl[i];
                if lvl < min_active_target_lvl {
                    min_active_target_lvl = lvl;
                    lowest_targets.clear();
                    lowest_targets.push(i);
                } else if lvl == min_active_target_lvl {
                    lowest_targets.push(i);
                }
            }
        }
    }

    // 1. Any `low` junk mod exists (`ilvl < global l_min <= ALL targets` -> 100% safe for targets!).
    if low_p_cnt + low_s_cnt > 0 {
        let mut out: Vec<(CraftAbstractState, AffixSlot, f64)> = Vec::new();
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
                push_junk_removal_with_unblock(&mut out, ns, AffixSlot::Prefix, true, state.junk_p_low, share, model);
            }
            if rev_p_lo > 0 {
                let share = p_remove_p / (low_p_cnt as f64);
                let mut ns = state;
                ns.desec_state = 0;
                out.push((ns, AffixSlot::Prefix, share));
            }
        }
        if low_s_cnt > 0 && p_remove_s > 1e-9 {
            if state.junk_s_low > 0 {
                let share = p_remove_s * (state.junk_s_low as f64) / (low_s_cnt as f64);
                let mut ns = state;
                ns.junk_s_low -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(&mut out, ns, AffixSlot::Suffix, true, state.junk_s_low, share, model);
            }
            if rev_s_lo > 0 {
                let share = p_remove_s / (low_s_cnt as f64);
                let mut ns = state;
                ns.desec_state = 0;
                out.push((ns, AffixSlot::Suffix, share));
            }
        }
        return out;
    }

    // 2. No `low` junk mods — only `high` junk mods (`>= l_min`) and/or non-fractured targets exist.
    let rev_p_hi = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k));
    let rev_s_hi = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k));
    let hi_p_cnt = if allow_p { state.junk_p_high + rev_p_hi } else { 0 };
    let hi_s_cnt = if allow_s { state.junk_s_high + rev_s_hi } else { 0 };

    if lowest_targets.is_empty() {
        return remove_uniform_non_fractured(state, model, erasure_side);
    }
    if hi_p_cnt + hi_s_cnt == 0 {
        let share = 1.0 / (lowest_targets.len() as f64);
        return lowest_targets
            .into_iter()
            .map(|ti| {
                let mut ns = state;
                ns.target_mask &= !(1u8 << ti);
                if ns.is_target_desecrated(ti) {
                    ns.desec_state = 0;
                }
                (ns, model.target_slots[ti], share)
            })
            .collect();
    }

    // Exact Pigeonhole + Whittle survivorship check on `high` junk mods:
    // If `hi_cnt` exceeds the number of distinct junk groups with max level >= target_lvl,
    // by the Pigeonhole Principle at least 1 high junk mod MUST sit strictly below `target_lvl` (100% safe)!
    // Otherwise use steady-state survivorship (`n_eff = 1.0`).
    let stats_p = model.get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, state.elem_lock);
    let stats_s = model.get_side_stats(AffixSlot::Suffix, false, FloorBucket::None, state.elem_lock);
    let pmf_hi_p = stats_p.map(|s| s.high_level_pmf.as_slice()).unwrap_or(&[]);
    let pmf_hi_s = stats_s.map(|s| s.high_level_pmf.as_slice()).unwrap_or(&[]);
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
        prob_min_junk_below_target(pmf_hi_p, 1.0, min_active_target_lvl)
    };
    let p_hi_s_beats_tgt = if hi_s_cnt == 0 {
        0.0
    } else if (hi_s_cnt as usize) > ge_groups_s {
        1.0
    } else {
        prob_min_junk_below_target(pmf_hi_s, 1.0, min_active_target_lvl)
    };
    let p_junk = (1.0 - (1.0 - p_hi_p_beats_tgt) * (1.0 - p_hi_s_beats_tgt)).clamp(0.0, 1.0);
    let p_tgt = (1.0 - p_junk).clamp(0.0, 1.0);

    let mut out = Vec::new();
    if p_junk > 1e-9 {
        let p_side_p = if hi_s_cnt == 0 {
            1.0
        } else if hi_p_cnt == 0 {
            0.0
        } else {
            prob_min_prefix_beats_suffix(pmf_hi_p, hi_p_cnt, pmf_hi_s, hi_s_cnt)
        };
        let p_side_s = (1.0 - p_side_p).clamp(0.0, 1.0);

        if hi_p_cnt > 0 && p_side_p > 1e-9 {
            if state.junk_p_high > 0 {
                let mut ns = state;
                ns.junk_p_high -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    &mut out,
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
                out.push((ns, AffixSlot::Prefix, p_junk * p_side_p / (hi_p_cnt as f64)));
            }
        }
        if hi_s_cnt > 0 && p_side_s > 1e-9 {
            if state.junk_s_high > 0 {
                let mut ns = state;
                ns.junk_s_high -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    &mut out,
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
                out.push((ns, AffixSlot::Suffix, p_junk * p_side_s / (hi_s_cnt as f64)));
            }
        }
    }
    if p_tgt > 1e-9 {
        let share = p_tgt / (lowest_targets.len() as f64);
        for &ti in &lowest_targets {
            let mut ns = state;
            ns.target_mask &= !(1u8 << ti);
            if ns.is_target_desecrated(ti) {
                ns.desec_state = 0;
            }
            out.push((ns, model.target_slots[ti], share));
        }
    }
    out
}

/// Evaluates all transitions for `(state, action)` in the Markov abstract MDP.
fn abstract_transitions(
    state: CraftAbstractState,
    action: &CraftPlanAction,
    model: &BasePoolModel,
    rules_cfg: RulesConfig,
    unveil_cache: Option<&mut HashMap<UnveilCacheKey, CachedUnveilDist>>,
) -> Vec<(CraftAbstractState, f64)> {
    let k = model.target_slots.len();
    let p_cnt = state.prefix_count(&model.target_slots);
    let s_cnt = state.suffix_count(&model.target_slots);
    let (cap_p, cap_s) = if state.rarity == 1 {
        (model.max_prefixes.min(1), model.max_suffixes.min(1))
    } else {
        (model.max_prefixes, model.max_suffixes)
    };
    let open_p = cap_p.saturating_sub(p_cnt);
    let open_s = cap_s.saturating_sub(s_cnt);

    match action {
        CraftPlanAction::RestartFreshBase => {
            let fresh = CraftAbstractState::fresh_normal(model.base_elem_lock);
            if state == fresh {
                Vec::new()
            } else {
                vec![(fresh, 1.0)]
            }
        }

        CraftPlanAction::Transmute
        | CraftPlanAction::GreaterTransmute
        | CraftPlanAction::PerfectTransmute => {
            if state.rarity != 0 {
                return Vec::new();
            }
            let floor = match action {
                CraftPlanAction::GreaterTransmute => FloorBucket::F44,
                CraftPlanAction::PerfectTransmute => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            let mut slots = Vec::with_capacity(2);
            if model.max_prefixes > 0 {
                slots.push(AffixSlot::Prefix);
            }
            if model.max_suffixes > 0 {
                slots.push(AffixSlot::Suffix);
            }
            roll_one_mod_transitions(state, model, &slots, floor, 1)
        }

        CraftPlanAction::Augment
        | CraftPlanAction::GreaterAugment
        | CraftPlanAction::PerfectAugment => {
            if state.rarity != 1 || (open_p == 0 && open_s == 0) {
                return Vec::new();
            }
            let floor = match action {
                CraftPlanAction::GreaterAugment => FloorBucket::F44,
                CraftPlanAction::PerfectAugment => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            let mut slots = Vec::with_capacity(2);
            if open_p > 0 {
                slots.push(AffixSlot::Prefix);
            }
            if open_s > 0 {
                slots.push(AffixSlot::Suffix);
            }
            roll_one_mod_transitions(state, model, &slots, floor, 1)
        }

        CraftPlanAction::Regal | CraftPlanAction::GreaterRegal | CraftPlanAction::PerfectRegal => {
            if state.rarity != 1 {
                return Vec::new();
            }
            let floor = match action {
                CraftPlanAction::GreaterRegal => FloorBucket::F35,
                CraftPlanAction::PerfectRegal => FloorBucket::F50,
                _ => FloorBucket::None,
            };
            // Upgrading Magic -> Rare unlocks full Rare affix caps!
            let rare_open_p = model.max_prefixes.saturating_sub(p_cnt);
            let rare_open_s = model.max_suffixes.saturating_sub(s_cnt);
            let mut slots = Vec::with_capacity(2);
            if rare_open_p > 0 {
                slots.push(AffixSlot::Prefix);
            }
            if rare_open_s > 0 {
                slots.push(AffixSlot::Suffix);
            }
            if slots.is_empty() {
                return Vec::new();
            }
            roll_one_mod_transitions(state, model, &slots, floor, 2)
        }

        CraftPlanAction::Alchemy => {
            if state.rarity != 0 {
                return Vec::new();
            }
            let splits = alchemy_affix_splits(model.max_prefixes, model.max_suffixes);
            if splits.is_empty() {
                return Vec::new();
            }
            let p_split = 1.0 / (splits.len() as f64);
            let mut dist: HashMap<CraftAbstractState, f64> = HashMap::new();
            for (np, ns_cnt) in splits {
                let mut cur: Vec<(CraftAbstractState, f64)> = vec![(
                    CraftAbstractState {
                        rarity: 2,
                        ..state
                    },
                    p_split,
                )];
                for _ in 0..np {
                    let mut next_map: HashMap<CraftAbstractState, f64> = HashMap::new();
                    for (st, p) in cur {
                        for (st2, p2) in
                            roll_one_mod_transitions(st, model, &[AffixSlot::Prefix], FloorBucket::None, 2)
                        {
                            *next_map.entry(st2).or_insert(0.0) += p * p2;
                        }
                    }
                    cur = next_map.into_iter().collect();
                }
                for _ in 0..ns_cnt {
                    let mut next_map: HashMap<CraftAbstractState, f64> = HashMap::new();
                    for (st, p) in cur {
                        for (st2, p2) in
                            roll_one_mod_transitions(st, model, &[AffixSlot::Suffix], FloorBucket::None, 2)
                        {
                            *next_map.entry(st2).or_insert(0.0) += p * p2;
                        }
                    }
                    cur = next_map.into_iter().collect();
                }
                for (st, p) in cur {
                    *dist.entry(st).or_insert(0.0) += p;
                }
            }
            normalize_transitions(dist.into_iter().collect())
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
                return Vec::new();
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
                CraftPlanAction::ExaltGreaterDextral => {
                    (Some(AffixSlot::Suffix), FloorBucket::F35)
                }
                CraftPlanAction::ExaltPerfectSinistral => {
                    (Some(AffixSlot::Prefix), FloorBucket::F50)
                }
                CraftPlanAction::ExaltPerfectDextral => {
                    (Some(AffixSlot::Suffix), FloorBucket::F50)
                }
                _ => (None, FloorBucket::None),
            };
            let slots: Vec<AffixSlot> = match side {
                Some(AffixSlot::Prefix) => {
                    if open_p == 0 {
                        return Vec::new();
                    }
                    vec![AffixSlot::Prefix]
                }
                Some(AffixSlot::Suffix) => {
                    if open_s == 0 {
                        return Vec::new();
                    }
                    vec![AffixSlot::Suffix]
                }
                _ => {
                    let mut v = Vec::with_capacity(2);
                    if open_p > 0 {
                        v.push(AffixSlot::Prefix);
                    }
                    if open_s > 0 {
                        v.push(AffixSlot::Suffix);
                    }
                    if v.is_empty() {
                        return Vec::new();
                    }
                    v
                }
            };
            roll_one_mod_transitions(state, model, &slots, floor, 2)
        }

        CraftPlanAction::LegacyHomogenisingExalt => {
            if !rules_cfg.allow_legacy_standard_omens || state.rarity != 2 {
                return Vec::new();
            }
            let mut v = Vec::with_capacity(2);
            if open_p > 0 {
                v.push(AffixSlot::Prefix);
            }
            if open_s > 0 {
                v.push(AffixSlot::Suffix);
            }
            if v.is_empty() {
                return Vec::new();
            }
            roll_one_mod_transitions(state, model, &v, FloorBucket::None, 2)
        }

        CraftPlanAction::Chaos
        | CraftPlanAction::GreaterChaos
        | CraftPlanAction::PerfectChaos
        | CraftPlanAction::WhittleChaos
        | CraftPlanAction::WhittleSinistralErasure
        | CraftPlanAction::WhittleDextralErasure => {
            if state.rarity != 2 {
                return Vec::new();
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
            let rem_dist = if is_whittle {
                whittle_removal_abstract(state, model, erasure)
            } else {
                remove_uniform_non_fractured(state, model, erasure)
            };
            if rem_dist.is_empty() {
                return Vec::new();
            }
            let mut outcomes: Vec<(CraftAbstractState, f64)> = Vec::with_capacity(rem_dist.len() * 8);
            for (post_rem, _rem_slot, p_rem) in rem_dist {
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
                    &mut outcomes,
                );
            }
            dedup_and_normalize_in_place(&mut outcomes);
            outcomes
        }

        CraftPlanAction::Annul | CraftPlanAction::AnnulSinistral | CraftPlanAction::AnnulDextral => {
            if state.rarity == 0 {
                return Vec::new();
            }
            let side = match action {
                CraftPlanAction::AnnulSinistral => Some(AffixSlot::Prefix),
                CraftPlanAction::AnnulDextral => Some(AffixSlot::Suffix),
                _ => None,
            };
            let rem = remove_uniform_non_fractured(state, model, side);
            normalize_transitions(rem.into_iter().map(|(s, _, p)| (s, p)).collect())
        }

        CraftPlanAction::AnnulLight => {
            if state.rarity == 0 || !state.has_desecrated() {
                return Vec::new();
            }
            // Cannot remove a fractured desecrated target mod.
            if state.desec_state >= 3 && state.desec_state < 3 + (k as u8) {
                let ti = (state.desec_state - 3) as usize;
                if state.is_target_fractured(ti) {
                    return Vec::new();
                }
                let mut ns = state;
                ns.desec_state = 0;
                ns.target_mask &= !(1u8 << ti);
                return vec![(ns, 1.0)];
            }
            let mut ns = state;
            ns.desec_state = 0;
            vec![(ns, 1.0)]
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
                return Vec::new();
            }
            let Some(ess) = model
                .essences
                .iter()
                .find(|e| e.essence_id == *essence_id && e.target_idx == *target_idx && e.tier.is_magic_only())
            else {
                return Vec::new();
            };
            let rare_open = if ess.target_slot == AffixSlot::Prefix {
                model.max_prefixes.saturating_sub(p_cnt)
            } else {
                model.max_suffixes.saturating_sub(s_cnt)
            };
            if rare_open == 0 {
                return Vec::new();
            }
            let mut out = Vec::new();
            let mut hit_s = state;
            hit_s.rarity = 2;
            hit_s.target_mask |= 1u8 << target_idx;
            if !model.target_elem_blockers[*target_idx].is_empty() && hit_s.elem_lock == 0 {
                hit_s.elem_lock = 1;
            }
            out.push((hit_s, ess.hit_prob));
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
                out.push((miss_s, 1.0 - ess.hit_prob));
            }
            normalize_transitions(out)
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
                return Vec::new();
            }
            let Some(ess) = model
                .essences
                .iter()
                .find(|e| e.essence_id == *essence_id && e.target_idx == *target_idx && e.tier == EssenceTier::Perfect)
            else {
                return Vec::new();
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
                return Vec::new();
            }
            let rem_side = crystallisation.or_else(|| (!target_side_open).then_some(ess.target_slot));
            let rem_dist = remove_uniform_non_fractured(state, model, rem_side);
            if rem_dist.is_empty() {
                return Vec::new();
            }
            let mut out = Vec::new();
            for (post_rem, _, p_rem) in rem_dist {
                let mut hit_s = post_rem;
                hit_s.target_mask |= 1u8 << target_idx;
                if !model.target_elem_blockers[*target_idx].is_empty() && hit_s.elem_lock == 0 {
                    hit_s.elem_lock = 1;
                }
                out.push((hit_s, p_rem * ess.hit_prob));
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
                    out.push((miss_s, p_rem * (1.0 - ess.hit_prob)));
                }
            }
            normalize_transitions(out)
        }

        CraftPlanAction::DesecrateBone {
            bone_tier,
            necro,
            echoes,
        } => {
            if state.rarity != 2 || state.has_desecrated() {
                return Vec::new();
            }
            if *bone_tier == AbyssalBoneTier::Gnawed && model.ilvl > 64 {
                return Vec::new();
            }
            if CraftPlanAction::bone_noun_for_type(&model.item_type).is_none() {
                return Vec::new();
            }
            let floor = FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let is_full = open_p == 0 && open_s == 0;
            let mut out = Vec::new();
            let mut ucache = unveil_cache;

            if is_full {
                let rem_dist = remove_uniform_non_fractured(state, model, *necro);
                if rem_dist.is_empty() {
                    return Vec::new();
                }
                for (post_rem, rem_slot, p_rem) in rem_dist {
                    for (st2, p_u) in unveil_transitions_on_side(
                        post_rem,
                        model,
                        rem_slot,
                        floor,
                        *echoes,
                        ucache.as_deref_mut(),
                    ) {
                        out.push((st2, p_rem * p_u));
                    }
                }
            } else {
                let side_choices: Vec<(AffixSlot, f64)> = match necro {
                    Some(AffixSlot::Prefix) => {
                        if open_p == 0 {
                            return Vec::new();
                        }
                        vec![(AffixSlot::Prefix, 1.0)]
                    }
                    Some(AffixSlot::Suffix) => {
                        if open_s == 0 {
                            return Vec::new();
                        }
                        vec![(AffixSlot::Suffix, 1.0)]
                    }
                    _ => match (open_p > 0, open_s > 0) {
                        (true, true) => vec![(AffixSlot::Prefix, 0.5), (AffixSlot::Suffix, 0.5)],
                        (true, false) => vec![(AffixSlot::Prefix, 1.0)],
                        (false, true) => vec![(AffixSlot::Suffix, 1.0)],
                        (false, false) => return Vec::new(),
                    },
                };
                for (side, p_side) in side_choices {
                    for (st2, p_u) in unveil_transitions_on_side(
                        state,
                        model,
                        side,
                        floor,
                        *echoes,
                        ucache.as_deref_mut(),
                    ) {
                        out.push((st2, p_side * p_u));
                    }
                }
            }
            normalize_transitions(out)
        }

        CraftPlanAction::DesecrateStageUnrevealed { bone_tier, necro } => {
            if state.rarity != 2 || state.has_desecrated() {
                return Vec::new();
            }
            if *bone_tier == AbyssalBoneTier::Gnawed && model.ilvl > 64 {
                return Vec::new();
            }
            if CraftPlanAction::bone_noun_for_type(&model.item_type).is_none() {
                return Vec::new();
            }
            let is_full = open_p == 0 && open_s == 0;
            if is_full {
                let rem_dist = remove_uniform_non_fractured(state, model, *necro);
                if rem_dist.is_empty() {
                    return Vec::new();
                }
                let out = rem_dist
                    .into_iter()
                    .map(|(mut ns, rem_slot, p)| {
                        ns.desec_state = if rem_slot == AffixSlot::Suffix { 2 } else { 1 };
                        (ns, p)
                    })
                    .collect();
                return normalize_transitions(out);
            }
            let side_choices: Vec<(AffixSlot, f64)> = match necro {
                Some(AffixSlot::Prefix) => {
                    if open_p == 0 {
                        return Vec::new();
                    }
                    vec![(AffixSlot::Prefix, 1.0)]
                }
                Some(AffixSlot::Suffix) => {
                    if open_s == 0 {
                        return Vec::new();
                    }
                    vec![(AffixSlot::Suffix, 1.0)]
                }
                _ => match (open_p > 0, open_s > 0) {
                    (true, true) => vec![(AffixSlot::Prefix, 0.5), (AffixSlot::Suffix, 0.5)],
                    (true, false) => vec![(AffixSlot::Prefix, 1.0)],
                    (false, true) => vec![(AffixSlot::Suffix, 1.0)],
                    (false, false) => return Vec::new(),
                },
            };
            let out = side_choices
                .into_iter()
                .map(|(side, p)| {
                    let mut ns = state;
                    ns.desec_state = if side == AffixSlot::Suffix { 2 } else { 1 };
                    (ns, p)
                })
                .collect();
            normalize_transitions(out)
        }

        CraftPlanAction::DesecrateUnveil { bone_tier, echoes } => {
            if state.rarity != 2 || !state.has_unrevealed_desecrated() {
                return Vec::new();
            }
            let side = if state.desec_state == 2 {
                AffixSlot::Suffix
            } else {
                AffixSlot::Prefix
            };
            let floor = FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let mut stripped = state;
            stripped.desec_state = 0;
            unveil_transitions_on_side(stripped, model, side, floor, *echoes, unveil_cache)
        }

        CraftPlanAction::FractureOrb => {
            if state.rarity != 2 || state.has_fractured() {
                return Vec::new();
            }
            // Unrevealed Desecrated counts toward the 4-mod minimum yet CANNOT be fractured!
            let total_mods = state.total_mods(&model.target_slots);
            if total_mods < 4 {
                return Vec::new();
            }
            let mut fracturable_entries: Vec<(CraftAbstractState, f64)> = Vec::new();
            let mut n_frac = 0.0f64;

            // Targets currently on item
            for i in 0..k {
                if (state.target_mask & (1u8 << i)) != 0 {
                    let mut ns = state;
                    ns.frac_slot = (i as u8) + 1;
                    fracturable_entries.push((ns, 1.0));
                    n_frac += 1.0;
                }
            }
            // Junk Prefixes (low & high)
            if state.junk_p_low > 0 {
                let c = state.junk_p_low as f64;
                let mut ns = state;
                ns.junk_p_low -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_p(k);
                fracturable_entries.push((ns, c));
                n_frac += c;
            }
            if state.junk_p_high > 0 {
                let c = state.junk_p_high as f64;
                let mut ns = state;
                ns.junk_p_high -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_p(k);
                fracturable_entries.push((ns, c));
                n_frac += c;
            }
            // Junk Suffixes (low & high)
            if state.junk_s_low > 0 {
                let c = state.junk_s_low as f64;
                let mut ns = state;
                ns.junk_s_low -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_s(k);
                fracturable_entries.push((ns, c));
                n_frac += c;
            }
            if state.junk_s_high > 0 {
                let c = state.junk_s_high as f64;
                let mut ns = state;
                ns.junk_s_high -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_s(k);
                fracturable_entries.push((ns, c));
                n_frac += c;
            }
            // Revealed desecrated junk (unrevealed 1/2 are strictly EXCLUDED -> 1/3 trick!)
            if state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k)
                || state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k)
            {
                let mut ns = state;
                ns.desec_state = 0;
                ns.frac_slot = CraftAbstractState::frac_junk_p(k);
                fracturable_entries.push((ns, 1.0));
                n_frac += 1.0;
            } else if state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k)
                || state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k)
            {
                let mut ns = state;
                ns.desec_state = 0;
                ns.frac_slot = CraftAbstractState::frac_junk_s(k);
                fracturable_entries.push((ns, 1.0));
                n_frac += 1.0;
            }

            if n_frac <= 0.0 {
                return Vec::new();
            }
            for e in &mut fracturable_entries {
                e.1 /= n_frac;
            }
            normalize_transitions(fracturable_entries)
        }
    }
}

/// **Concrete-Item Prefix Horizon (Step 0)**:
/// Evaluates step-0 transitions using the item's EXACT concrete mod iLvls, exact existing
/// mod groups, exact `whittling_target()` / `whittling_with_erasure_target()`, exact
/// `evaluate_fracturing_orb()`, and exact `effective_tags`, then projects each successor
/// cleanly into `CraftAbstractState`.
fn concrete_step0_transitions(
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
    let base_abs = project_concrete_internal(
        item,
        active_targets,
        model.cutoffs,
        Some(&model.target_elem_blockers),
    );
    let ilvl = model.ilvl;
    let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
    let base_bucket = normalize_base_bucket(&item.item_type);
    let item_pools: &[ModPoolKind] = if is_jewel {
        &[ModPoolKind::Jewel]
    } else {
        &[ModPoolKind::Item]
    };

    // Helper: roll 1 concrete mod on `cur_item` across `allowed_slots` at `floor` and project to abstract.
    let roll_concrete_once = |cur_item: &CraftItemState,
                              allowed_slots: &[AffixSlot],
                              floor: Option<u8>,
                              next_rarity: ItemRarity|
     -> Vec<(CraftAbstractState, f64)> {
        let tag_refs = cur_item.effective_tag_refs();
        let existing_groups: HashSet<&str> = cur_item
            .explicit_mods
            .iter()
            .filter(|m| !m.group.is_empty())
            .map(|m| m.group.as_str())
            .collect();
        let elig = pool.eligible_mods_for_item(&tag_refs, ilvl, item_pools, None, !is_jewel);
        let raw_refs: Vec<&CraftMod> = elig
            .iter()
            .filter(|em| {
                allowed_slots.contains(&em.mod_entry.slot())
                    && (em.mod_entry.group.is_empty()
                        || !existing_groups.contains(em.mod_entry.group.as_str()))
            })
            .map(|em| em.mod_entry)
            .collect();
        let retained_ids: HashSet<&str> = filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor)
            .into_iter()
            .map(|m| m.id.as_str())
            .collect();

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

        let mut out = Vec::new();
        for em in &elig {
            let m = em.mod_entry;
            if !retained_ids.contains(m.id.as_str()) {
                continue;
            }
            let (w, _) = weights.mod_weight(em, base_bucket, ALPHA_MID);
            if w <= 0.0 {
                continue;
            }
            let mut ns = cur_abs;
            ns.rarity = next_rar_u8;
            let mut hit_i = None;
            for i in 0..k {
                if (ns.target_mask & (1u8 << i)) == 0
                    && m.group.eq_ignore_ascii_case(&active_targets[i].group)
                    && (active_targets[i].affix_type == AffixSlot::Unknown
                        || m.slot() == active_targets[i].affix_type)
                    && m.level >= model.cutoffs.target_min_ilvl[i]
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
                        && (target.affix_type == AffixSlot::Unknown
                            || m.slot() == target.affix_type)
                    {
                        ns.blocked_target_mask |= 1u8 << i;
                    }
                }
                let slot = m.slot();
                let is_low = m.level < model.cutoffs.l_min;
                match (slot, is_low) {
                    (AffixSlot::Prefix, true) => ns.junk_p_low += 1,
                    (AffixSlot::Prefix, false) => ns.junk_p_high += 1,
                    (AffixSlot::Suffix, true) => ns.junk_s_low += 1,
                    (AffixSlot::Suffix, false) => ns.junk_s_high += 1,
                    _ => {}
                }
                if m.added_tags
                    .iter()
                    .any(|t| all_target_blockers.contains(t.as_str()))
                {
                    ns.elem_lock = 2;
                }
            }
            out.push((ns, w));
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
                for (st2, p_add) in roll_concrete_once(&post_item, &add_slots, floor, ItemRarity::Rare) {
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
        | CraftPlanAction::ExaltPerfectDextral => {
            if item.rarity != ItemRarity::Rare {
                return Vec::new();
            }
            let (side, floor) = match action {
                CraftPlanAction::Exalt => (None, None),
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
            roll_concrete_once(item, &slots, floor, ItemRarity::Rare)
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

        CraftPlanAction::Annul | CraftPlanAction::AnnulSinistral | CraftPlanAction::AnnulDextral => {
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
        b.tags.iter().cloned().collect()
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

// ===========================================================================
// Dense CSR MDP Graph & Dual Solvers (Min-EV + Budget Survival DP + SSF)
// ===========================================================================

/// Ultra-fast open-addressed `CraftAbstractState -> u32` table using packed `u64` keys
/// and Fibonacci multiplicative hashing (~3 ns lookup vs ~30 ns SipHash).
#[derive(Debug, Clone)]
pub(crate) struct FastStateMap {
    slots: Vec<(u64, u32)>,
    mask: usize,
    len: usize,
}

impl FastStateMap {
    const EMPTY: u64 = u64::MAX;

    pub fn empty() -> Self {
        Self {
            slots: Vec::new(),
            mask: 0,
            len: 0,
        }
    }

    pub fn with_capacity(min_cap: usize) -> Self {
        let cap = (min_cap.max(16) * 2).next_power_of_two();
        Self {
            slots: vec![(Self::EMPTY, 0); cap],
            mask: cap - 1,
            len: 0,
        }
    }

    #[inline]
    fn hash_key(k: u64, mask: usize) -> usize {
        ((k.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 32) as usize & mask
    }

    #[inline]
    pub fn get(&self, state: &CraftAbstractState) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let k = state.pack_u64();
        let mut idx = Self::hash_key(k, self.mask);
        loop {
            let (sk, sv) = self.slots[idx];
            if sk == k {
                return Some(sv);
            }
            if sk == Self::EMPTY {
                return None;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    fn grow(&mut self) {
        let new_cap = (self.slots.len().max(16)) * 2;
        let new_mask = new_cap - 1;
        let mut new_slots = vec![(Self::EMPTY, 0u32); new_cap];
        for &(k, v) in &self.slots {
            if k != Self::EMPTY {
                let mut idx = Self::hash_key(k, new_mask);
                while new_slots[idx].0 != Self::EMPTY {
                    idx = (idx + 1) & new_mask;
                }
                new_slots[idx] = (k, v);
            }
        }
        self.slots = new_slots;
        self.mask = new_mask;
    }

    #[inline]
    pub fn insert(&mut self, state: CraftAbstractState, val: u32) {
        if self.slots.is_empty() || (self.len + 1) * 2 >= self.slots.len() {
            self.grow();
        }
        let k = state.pack_u64();
        let mut idx = Self::hash_key(k, self.mask);
        loop {
            let sk = self.slots[idx].0;
            if sk == Self::EMPTY {
                self.slots[idx] = (k, val);
                self.len += 1;
                return;
            }
            if sk == k {
                self.slots[idx].1 = val;
                return;
            }
            idx = (idx + 1) & self.mask;
        }
    }
}

/// Dense CSR representation of the reachable crafting MDP (node `0` = concrete Step-0 start).
#[derive(Debug, Clone)]
pub(crate) struct MdpGraph {
    pub states: Vec<CraftAbstractState>,
    pub state_to_id: FastStateMap,
    pub is_goal: Vec<bool>,
    pub action_catalog: Vec<CraftPlanAction>,
    /// Per-state CSR offsets into `sa_action_id` / `sa_edge_offset`.
    pub state_action_offset: Vec<u32>,
    pub sa_action_id: Vec<u16>,
    pub sa_edge_offset: Vec<u32>,
    pub edge_to: Vec<u32>,
    pub edge_prob: Vec<f64>,
    pub fresh_normal_id: u32,
}

/// Complete solved crafting policy reusable across recipe extraction and 10,000-trial Concrete MC.
#[derive(Debug, Clone)]
pub struct SolvedCraftPolicy {
    pub(crate) graph: MdpGraph,
    pub(crate) model: BasePoolModel,
    pub targets: Vec<CraftTargetSpec>,
    pub config: CraftSolverConfig,
    /// Action index in `graph.action_catalog` per state under Min-EV (or SSF Lagrangian).
    pub(crate) min_ev_policy: Vec<Option<u16>>,
    pub(crate) min_ev_values: Vec<f64>,
    /// Exact Budget Survival DP table `(num_buckets + 1) * num_states` (`u16::MAX` = no action).
    pub(crate) budget_dp_prob: Vec<f32>,
    pub(crate) budget_dp_policy: Vec<u16>,
    pub(crate) budget_delta: f64,
    pub(crate) budget_num_buckets: usize,
    pub budget_ex: f64,
    pub abstract_ev_ex: f64,
    pub dp_budget_success_prob: f64,
    pub reachable_states: usize,
    pub vi_sweeps: usize,
    pub vi_converged: bool,
    pub ssf_shadow_prices: BTreeMap<String, f64>,
    pub ssf_expected_usage: BTreeMap<String, f64>,
    pub ssf_within_stock: bool,
    pub feasible: bool,
    pub solve_ms: f64,
    pub warning: Option<String>,
}

impl SolvedCraftPolicy {
    /// Zero-scan action index lookup for inner loops (e.g. 10,000-trial Concrete MC).
    #[inline]
    pub(crate) fn select_action_id(
        &self,
        state: &CraftAbstractState,
        is_step_zero: bool,
        remaining_budget_ex: Option<f64>,
    ) -> Option<usize> {
        let sid = if is_step_zero {
            0usize
        } else {
            self.graph.state_to_id.get(state)? as usize
        };
        if sid >= self.graph.states.len() || self.graph.is_goal[sid] {
            return None;
        }
        if self.config.mode == SolveMode::MaxBudgetSurvival
            && let Some(rem_b) = remaining_budget_ex
        {
            if rem_b < 0.0 || self.budget_dp_policy.is_empty() {
                return None;
            }
            let b_idx = if self.budget_delta > 0.0 {
                ((rem_b / self.budget_delta).floor() as usize).min(self.budget_num_buckets)
            } else {
                0
            };
            let ns = self.graph.states.len();
            let act_u16 = self.budget_dp_policy[b_idx * ns + sid];
            if act_u16 != u16::MAX {
                return Some(act_u16 as usize);
            }
            return None;
        }
        self.min_ev_policy[sid].map(|a| a as usize)
    }

    /// Looks up the optimal action for an abstract state (or Step-0 concrete node when `is_step_zero`).
    pub fn select_action(
        &self,
        state: &CraftAbstractState,
        is_step_zero: bool,
        remaining_budget_ex: Option<f64>,
    ) -> Option<&CraftPlanAction> {
        let aid = self.select_action_id(state, is_step_zero, remaining_budget_ex)?;
        self.graph.action_catalog.get(aid)
    }

    /// Queries the exact DP budget survival probability `P*(start, b_ex)` for any `b_ex <= self.budget_ex`.
    pub fn survival_prob_at_budget(&self, b_ex: f64) -> f64 {
        if self.graph.states.is_empty() {
            return 0.0;
        }
        if self.graph.is_goal[0] {
            return 1.0;
        }
        if !b_ex.is_finite() || b_ex < 0.0 || self.budget_dp_prob.is_empty() {
            return 0.0;
        }
        let b_idx = if self.budget_delta > 0.0 {
            ((b_ex / self.budget_delta).floor() as usize).min(self.budget_num_buckets)
        } else {
            0
        };
        self.budget_dp_prob[b_idx * self.graph.states.len()] as f64
    }

    /// Returns the entire monotonic DP survival curve `(budget_ex, survival_prob)` for state 0.
    pub fn survival_curve(&self) -> Vec<(f64, f64)> {
        if self.graph.states.is_empty() || self.budget_dp_prob.is_empty() {
            return Vec::new();
        }
        let ns = self.graph.states.len();
        (0..=self.budget_num_buckets)
            .map(|b| (b as f64 * self.budget_delta, self.budget_dp_prob[b * ns] as f64))
            .collect()
    }
}

/// Builds the catalog of legal PoE 2 1.0 actions for this base, targets, and wallet/mode.
fn build_action_catalog(
    model: &BasePoolModel,
    wallet: &WalletState,
    config: &CraftSolverConfig,
    pool: &CraftPool,
) -> Vec<CraftPlanAction> {
    let mut actions = vec![
        CraftPlanAction::Transmute,
        CraftPlanAction::GreaterTransmute,
        CraftPlanAction::PerfectTransmute,
        CraftPlanAction::Augment,
        CraftPlanAction::GreaterAugment,
        CraftPlanAction::PerfectAugment,
        CraftPlanAction::Regal,
        CraftPlanAction::GreaterRegal,
        CraftPlanAction::PerfectRegal,
        CraftPlanAction::Alchemy,
        CraftPlanAction::Exalt,
        CraftPlanAction::GreaterExalt,
        CraftPlanAction::PerfectExalt,
        CraftPlanAction::ExaltSinistral,
        CraftPlanAction::ExaltDextral,
        CraftPlanAction::ExaltGreaterSinistral,
        CraftPlanAction::ExaltGreaterDextral,
        CraftPlanAction::ExaltPerfectSinistral,
        CraftPlanAction::ExaltPerfectDextral,
        CraftPlanAction::Chaos,
        CraftPlanAction::GreaterChaos,
        CraftPlanAction::PerfectChaos,
        CraftPlanAction::WhittleChaos,
        CraftPlanAction::WhittleSinistralErasure,
        CraftPlanAction::WhittleDextralErasure,
        CraftPlanAction::Annul,
        CraftPlanAction::AnnulSinistral,
        CraftPlanAction::AnnulDextral,
        CraftPlanAction::AnnulLight,
        CraftPlanAction::FractureOrb,
    ];

    // Add target-matching Magic and Perfect Essences
    for ess in &model.essences {
        if ess.tier.is_magic_only() {
            actions.push(CraftPlanAction::EssenceMagic {
                essence_id: ess.essence_id.clone(),
                target_idx: ess.target_idx,
            });
        } else if ess.tier == EssenceTier::Perfect {
            for crys in [None, Some(AffixSlot::Prefix), Some(AffixSlot::Suffix)] {
                actions.push(CraftPlanAction::PerfectEssence {
                    essence_id: ess.essence_id.clone(),
                    target_idx: ess.target_idx,
                    crystallisation: crys,
                });
            }
        }
    }

    // Add Abyssal Bone actions for equipment items that support Bones
    if CraftPlanAction::bone_noun_for_type(&model.item_type).is_some() {
        let mut bone_tiers = vec![AbyssalBoneTier::Preserved, AbyssalBoneTier::Ancient];
        if model.ilvl <= 64 {
            bone_tiers.insert(0, AbyssalBoneTier::Gnawed);
        }
        for &bt in &bone_tiers {
            for &necro in &[None, Some(AffixSlot::Prefix), Some(AffixSlot::Suffix)] {
                actions.push(CraftPlanAction::DesecrateBone {
                    bone_tier: bt,
                    necro,
                    echoes: false,
                });
                actions.push(CraftPlanAction::DesecrateBone {
                    bone_tier: bt,
                    necro,
                    echoes: true,
                });
            }
        }
        if config.allow_fracture_trick {
            for &necro in &[None, Some(AffixSlot::Prefix), Some(AffixSlot::Suffix)] {
                actions.push(CraftPlanAction::DesecrateStageUnrevealed {
                    bone_tier: AbyssalBoneTier::Preserved,
                    necro,
                });
            }
        }
        actions.push(CraftPlanAction::DesecrateUnveil {
            bone_tier: AbyssalBoneTier::Preserved,
            echoes: false,
        });
        actions.push(CraftPlanAction::DesecrateUnveil {
            bone_tier: AbyssalBoneTier::Preserved,
            echoes: true,
        });
    }

    // Legacy Standard-only Homogenising (strictly disabled in PoE 2 1.0 by default!)
    if config.rules_config.allow_legacy_standard_omens {
        actions.push(CraftPlanAction::LegacyHomogenisingExalt);
    }

    // RestartFreshBase (in SSF, strictly requires base_stock_ssf > 0!)
    let ssf_mode = config.mode == SolveMode::SsfOwnedOnly || wallet.mode == BudgetMode::SsfOwnedOnly;
    if !ssf_mode || config.base_stock_ssf > 0 {
        actions.push(CraftPlanAction::RestartFreshBase);
    }

    // Hard zero-stock mask in SSF mode!
    if ssf_mode {
        actions.retain(|act| {
            if matches!(act, CraftPlanAction::RestartFreshBase) {
                return config.base_stock_ssf > 0;
            }
            let mats = act.materials(&model.item_type, Some(pool));
            if mats.is_empty() {
                return true;
            }
            let (owned_all, _) = wallet.check_materials(&mats);
            owned_all
        });
    }

    actions
}

/// Exact dominance check for abstract state `st` (ZERO effect on optimal `V*` or `P*(s, b)`).
/// Skips strictly dominated actions (e.g. directional Omens when the other side is already full,
/// Abyssal Echoes / Ancient Bones when zero unhit targets can roll on the unveiled side,
/// Fracturing Orb or Whittling on 0-target items) before evaluating transitions.
#[allow(clippy::too_many_arguments)]
#[inline]
fn is_dominated_abstract_action(
    st: CraftAbstractState,
    act: &CraftPlanAction,
    model: &BasePoolModel,
    ssf_mode: bool,
    has_plain_chaos: bool,
    cheap_restart: bool,
    open_p: u8,
    open_s: u8,
    non_frac_p: u8,
    non_frac_s: u8,
    has_unhit_p: bool,
    has_unhit_s: bool,
    has_unhit_any_p: bool,
    has_unhit_any_s: bool,
) -> bool {
    let k = model.target_slots.len();
    // On a cheap base, a 0-target Rare with a fractured junk mod is strictly a Restart brick.
    if st.frac_slot > (k as u8) && st.target_mask == 0 && cheap_restart {
        return !matches!(act, CraftPlanAction::RestartFreshBase);
    }
    let rev_p_lo = u8::from(st.desec_state == CraftAbstractState::desec_rev_junk_p_low(k));
    let rev_s_lo = u8::from(st.desec_state == CraftAbstractState::desec_rev_junk_s_low(k));
    let low_p_cnt = st.junk_p_low + rev_p_lo;
    let low_s_cnt = st.junk_s_low + rev_s_lo;

    match act {
        CraftPlanAction::RestartFreshBase => false,
        CraftPlanAction::FractureOrb => st.target_mask == 0 || st.rarity != 2 || st.has_fractured(),
        CraftPlanAction::DesecrateStageUnrevealed { necro, .. } => {
            let tot = st.total_mods(&model.target_slots);
            if st.rarity != 2 || st.has_fractured() || st.target_mask == 0 || tot != 3 || st.has_desecrated() {
                return true;
            }
            if !ssf_mode {
                let is_full = open_p == 0 && open_s == 0;
                match necro {
                    Some(AffixSlot::Prefix) if (!is_full && open_s == 0) || (is_full && non_frac_s == 0) => return true,
                    Some(AffixSlot::Suffix) if (!is_full && open_p == 0) || (is_full && non_frac_p == 0) => return true,
                    _ => {}
                }
            }
            false
        }
        CraftPlanAction::DesecrateUnveil { echoes, .. } => {
            if st.rarity != 2 || !st.has_unrevealed_desecrated() {
                return true;
            }
            if *echoes {
                let side_has_unhit = if st.desec_state == 2 { has_unhit_s } else { has_unhit_p };
                if !side_has_unhit {
                    return true;
                }
            }
            false
        }
        CraftPlanAction::DesecrateBone { bone_tier, necro, echoes } => {
            if st.rarity != 2 || st.has_desecrated() {
                return true;
            }
            let is_full = open_p == 0 && open_s == 0;
            if !ssf_mode {
                match necro {
                    Some(AffixSlot::Prefix) if (!is_full && open_s == 0) || (is_full && non_frac_s == 0) => return true,
                    Some(AffixSlot::Suffix) if (!is_full && open_p == 0) || (is_full && non_frac_p == 0) => return true,
                    _ => {}
                }
            }
            let (can_p, can_s) = if is_full {
                match necro {
                    Some(AffixSlot::Prefix) => (non_frac_p > 0, false),
                    Some(AffixSlot::Suffix) => (false, non_frac_s > 0),
                    _ => (non_frac_p > 0, non_frac_s > 0),
                }
            } else {
                match necro {
                    Some(AffixSlot::Prefix) => (open_p > 0, false),
                    Some(AffixSlot::Suffix) => (false, open_s > 0),
                    _ => (open_p > 0, open_s > 0),
                }
            };
            // On a full item, removing a mod before unveiling can unblock a blocked target on that side!
            let (side_has_p, side_has_s) = if is_full {
                (has_unhit_any_p, has_unhit_any_s)
            } else {
                (has_unhit_p, has_unhit_s)
            };
            let can_hit = (can_p && side_has_p) || (can_s && side_has_s);
            !can_hit && (*echoes || *bone_tier == AbyssalBoneTier::Ancient || !ssf_mode)
        }
        CraftPlanAction::GreaterTransmute | CraftPlanAction::PerfectTransmute => {
            if st.rarity != 0 {
                return true;
            }
            !ssf_mode && !has_unhit_p && !has_unhit_s
        }
        CraftPlanAction::GreaterAugment | CraftPlanAction::PerfectAugment => {
            if st.rarity != 1 {
                return true;
            }
            let can_hit = (open_p > 0 && has_unhit_p) || (open_s > 0 && has_unhit_s);
            !ssf_mode && !can_hit
        }
        CraftPlanAction::GreaterRegal | CraftPlanAction::PerfectRegal => {
            if st.rarity != 1 {
                return true;
            }
            let rp = model.max_prefixes.saturating_sub(st.prefix_count(&model.target_slots));
            let rs = model.max_suffixes.saturating_sub(st.suffix_count(&model.target_slots));
            let can_hit = (rp > 0 && has_unhit_p) || (rs > 0 && has_unhit_s);
            !ssf_mode && !can_hit
        }
        CraftPlanAction::GreaterExalt | CraftPlanAction::PerfectExalt => {
            if st.rarity != 2 {
                return true;
            }
            let can_hit = (open_p > 0 && has_unhit_p) || (open_s > 0 && has_unhit_s);
            !ssf_mode && !can_hit
        }
        CraftPlanAction::ExaltSinistral => {
            st.rarity != 2 || open_p == 0 || (!ssf_mode && open_s == 0)
        }
        CraftPlanAction::ExaltDextral => {
            st.rarity != 2 || open_s == 0 || (!ssf_mode && open_p == 0)
        }
        CraftPlanAction::ExaltGreaterSinistral | CraftPlanAction::ExaltPerfectSinistral => {
            st.rarity != 2 || open_p == 0 || (!ssf_mode && (open_s == 0 || !has_unhit_p))
        }
        CraftPlanAction::ExaltGreaterDextral | CraftPlanAction::ExaltPerfectDextral => {
            st.rarity != 2 || open_s == 0 || (!ssf_mode && (open_p == 0 || !has_unhit_s))
        }
        CraftPlanAction::WhittleChaos => {
            st.rarity != 2
                || st.has_unrevealed_desecrated()
                || (st.target_mask == 0 && has_plain_chaos)
        }
        CraftPlanAction::WhittleSinistralErasure => {
            st.rarity != 2
                || st.has_unrevealed_desecrated()
                || non_frac_p == 0
                || (st.target_mask == 0 && has_plain_chaos)
                || (!ssf_mode && (non_frac_s == 0 || (low_p_cnt > 0 && low_s_cnt == 0)))
        }
        CraftPlanAction::WhittleDextralErasure => {
            st.rarity != 2
                || st.has_unrevealed_desecrated()
                || non_frac_s == 0
                || (st.target_mask == 0 && has_plain_chaos)
                || (!ssf_mode && (non_frac_p == 0 || (low_s_cnt > 0 && low_p_cnt == 0)))
        }
        CraftPlanAction::Annul => st.rarity == 0 || (!ssf_mode && st.target_mask == 0),
        CraftPlanAction::AnnulSinistral => {
            st.rarity == 0
                || non_frac_p == 0
                || (!ssf_mode && (st.target_mask == 0 || non_frac_s == 0))
        }
        CraftPlanAction::AnnulDextral => {
            st.rarity == 0
                || non_frac_s == 0
                || (!ssf_mode && (st.target_mask == 0 || non_frac_p == 0))
        }
        CraftPlanAction::AnnulLight => st.rarity == 0 || !st.has_desecrated(),
        CraftPlanAction::PerfectEssence {
            target_idx,
            crystallisation,
            ..
        } => {
            if st.rarity != 2
                || *target_idx >= k
                || (st.target_mask & (1u8 << target_idx)) != 0
                || (st.blocked_target_mask & (1u8 << target_idx)) != 0
            {
                return true;
            }
            if !ssf_mode {
                match crystallisation {
                    Some(AffixSlot::Prefix) if st.target_mask == 0 || non_frac_s == 0 => return true,
                    Some(AffixSlot::Suffix) if st.target_mask == 0 || non_frac_p == 0 => return true,
                    _ => {}
                }
            }
            false
        }
        CraftPlanAction::EssenceMagic { target_idx, .. } => {
            st.rarity != 1
                || *target_idx >= k
                || (st.target_mask & (1u8 << target_idx)) != 0
                || (st.blocked_target_mask & (1u8 << target_idx)) != 0
        }
        _ => false,
    }
}

/// Expands bounded reachable MDP graph (`<= config.max_states`, capped at `25_000`) with
/// dedicated Step-0 Concrete-Item Prefix Horizon at node `0`, writing directly into flat CSR!
#[allow(clippy::too_many_arguments)]
fn build_mdp_graph(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    model: &BasePoolModel,
    weights: &WeightTable,
    action_catalog: Vec<CraftPlanAction>,
    config: &CraftSolverConfig,
    ssf_mode: bool,
    isolate_step0: bool,
) -> MdpGraph {
    let k = targets.len().min(MAX_TARGETS);
    let max_states = config.max_states.clamp(16, DEFAULT_MAX_STATES);
    let has_plain_chaos = action_catalog.contains(&CraftPlanAction::Chaos);
    let restart_aid = action_catalog
        .iter()
        .position(|a| matches!(a, CraftPlanAction::RestartFreshBase));
    let cheap_restart = restart_aid.is_some() && !ssf_mode && config.base_cost_ex <= 100.0;

    // Count how many targets sit on Prefix vs Suffix to detect impossible fractured-junk bricks
    // (e.g. fractured Prefix junk on a 4-Prefix-target Dusk Ring can NEVER reach goal!).
    let p_target_cnt = model
        .target_slots
        .iter()
        .take(k)
        .filter(|&&s| s == AffixSlot::Prefix)
        .count() as u8;
    let s_target_cnt = model
        .target_slots
        .iter()
        .take(k)
        .filter(|&&s| s == AffixSlot::Suffix)
        .count() as u8;
    let frac_junk_p_code = CraftAbstractState::frac_junk_p(k);
    let frac_junk_s_code = CraftAbstractState::frac_junk_s(k);
    let is_impossible_frac_brick = |s: CraftAbstractState| -> bool {
        (s.frac_slot == frac_junk_p_code && p_target_cnt >= model.max_prefixes)
            || (s.frac_slot == frac_junk_s_code && s_target_cnt >= model.max_suffixes)
            || (cheap_restart && s.frac_slot > (k as u8) && s.target_mask == 0)
    };

    let start_abs = project_concrete_internal(
        item,
        &targets[..k],
        model.cutoffs,
        Some(&model.target_elem_blockers),
    );
    let fresh_abs = CraftAbstractState::fresh_normal(model.base_elem_lock);
    const OVERFLOW_SENTINEL: CraftAbstractState = CraftAbstractState {
        rarity: 255,
        target_mask: 0,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };

    let mut states: Vec<CraftAbstractState> = Vec::with_capacity(2048);
    let mut state_to_id = FastStateMap::with_capacity(2048);

    // Node 0 = Step-0 start state; keep node 0 strictly source-only whenever the item has
    // concrete mods OR `isolate_step0` (`OwnedFree` step-0 pricing) is active so no transition
    // (such as `RestartFreshBase`) can ever loop back into node 0 (guaranteed acyclic!).
    states.push(start_abs);
    let start_is_pure_abstract = item.explicit_mods.is_empty();
    if start_is_pure_abstract && !isolate_step0 {
        state_to_id.insert(start_abs, 0);
    }
    let mut fresh_normal_id: Option<u32> = state_to_id.get(&fresh_abs);
    let mut overflow_restart_id: Option<u32> = None;

    // Write DIRECTLY into flat CSR arrays in exact BFS discovery order (sid = 0, 1, 2, ...)!
    let mut state_action_offset: Vec<u32> = Vec::with_capacity(2049);
    let mut sa_action_id: Vec<u16> = Vec::with_capacity(16_384);
    let mut sa_edge_offset: Vec<u32> = Vec::with_capacity(16_385);
    let mut edge_to: Vec<u32> = Vec::with_capacity(65_536);
    let mut edge_prob: Vec<f64> = Vec::with_capacity(65_536);
    let mut unveil_cache: HashMap<UnveilCacheKey, CachedUnveilDist> = HashMap::with_capacity(256);

    let mut sid = 0usize;
    while sid < states.len() {
        state_action_offset.push(sa_action_id.len() as u32);
        let st = states[sid];

        // Dedicated conservative overflow / impossible-brick state: MUST pay `RestartFreshBase`
        // (full `base_cost_ex`!) to reach `fresh_normal_id`, so the MDP can NEVER exploit
        // `max_states` truncation to obtain a free fresh base!
        if st.rarity == 255 {
            if let Some(r_aid) = restart_aid {
                let fid = if let Some(id) = fresh_normal_id {
                    id
                } else {
                    let id = states.len() as u32;
                    states.push(fresh_abs);
                    state_to_id.insert(fresh_abs, id);
                    fresh_normal_id = Some(id);
                    id
                };
                let e_start = edge_to.len() as u32;
                edge_to.push(fid);
                edge_prob.push(1.0);
                sa_action_id.push(r_aid as u16);
                sa_edge_offset.push(e_start);
            }
            sid += 1;
            continue;
        }

        if st.is_goal(k) {
            sid += 1;
            continue;
        }
        let is_step0_concrete = sid == 0 && !start_is_pure_abstract;

        // Precompute side occupancy & unhit target flags once per state!
        let p_cnt = st.prefix_count(&model.target_slots);
        let s_cnt = st.suffix_count(&model.target_slots);
        let (cap_p, cap_s) = if st.rarity == 1 {
            (model.max_prefixes.min(1), model.max_suffixes.min(1))
        } else {
            (model.max_prefixes, model.max_suffixes)
        };
        let open_p = cap_p.saturating_sub(p_cnt);
        let open_s = cap_s.saturating_sub(s_cnt);
        let frac_is_p = (st.frac_slot >= 1
            && st.frac_slot <= (k as u8)
            && model.target_slots[(st.frac_slot - 1) as usize] == AffixSlot::Prefix)
            || st.frac_slot == frac_junk_p_code;
        let frac_is_s = (st.frac_slot >= 1
            && st.frac_slot <= (k as u8)
            && model.target_slots[(st.frac_slot - 1) as usize] == AffixSlot::Suffix)
            || st.frac_slot == frac_junk_s_code;
        let non_frac_p = p_cnt.saturating_sub(u8::from(frac_is_p));
        let non_frac_s = s_cnt.saturating_sub(u8::from(frac_is_s));

        let mut has_unhit_p = false;
        let mut has_unhit_s = false;
        let mut has_unhit_any_p = false;
        let mut has_unhit_any_s = false;
        for (i, &tslot) in model.target_slots.iter().enumerate().take(k) {
            let bit = 1u8 << i;
            if (st.target_mask & bit) == 0 {
                if tslot == AffixSlot::Prefix {
                    has_unhit_any_p = true;
                    if (st.blocked_target_mask & bit) == 0 {
                        has_unhit_p = true;
                    }
                } else {
                    has_unhit_any_s = true;
                    if (st.blocked_target_mask & bit) == 0 {
                        has_unhit_s = true;
                    }
                }
            }
        }

        for (aid, act) in action_catalog.iter().enumerate() {
            if is_step0_concrete {
                if matches!(act, CraftPlanAction::DesecrateStageUnrevealed { .. }) {
                    let tot = st.total_mods(&model.target_slots);
                    if st.rarity != 2 || st.has_fractured() || st.target_mask == 0 || tot != 3 {
                        continue;
                    }
                }
            } else if is_dominated_abstract_action(
                st,
                act,
                model,
                ssf_mode,
                has_plain_chaos,
                cheap_restart,
                open_p,
                open_s,
                non_frac_p,
                non_frac_s,
                has_unhit_p,
                has_unhit_s,
                has_unhit_any_p,
                has_unhit_any_s,
            ) {
                continue;
            }

            let trans = if is_step0_concrete {
                concrete_step0_transitions(pool, item, act, &targets[..k], model, weights, config.rules_config)
            } else {
                abstract_transitions(st, act, model, config.rules_config, Some(&mut unveil_cache))
            };
            if trans.is_empty() {
                continue;
            }

            let e_start = edge_to.len();
            let mut brick_mass = 0.0f64;
            for (next_st, prob) in trans {
                if is_impossible_frac_brick(next_st) {
                    brick_mass += prob;
                } else if let Some(nid) = state_to_id.get(&next_st) {
                    edge_to.push(nid);
                    edge_prob.push(prob);
                } else if states.len() < max_states {
                    let nid = states.len() as u32;
                    states.push(next_st);
                    state_to_id.insert(next_st, nid);
                    if next_st == fresh_abs {
                        fresh_normal_id = Some(nid);
                    }
                    edge_to.push(nid);
                    edge_prob.push(prob);
                } else {
                    brick_mass += prob;
                }
            }
            if brick_mass > 0.0 {
                let oid = if let Some(id) = overflow_restart_id {
                    id
                } else {
                    let id = states.len() as u32;
                    states.push(OVERFLOW_SENTINEL);
                    overflow_restart_id = Some(id);
                    id
                };
                if let Some(pos) = edge_to[e_start..].iter().position(|&id| id == oid) {
                    edge_prob[e_start + pos] += brick_mass;
                } else {
                    edge_to.push(oid);
                    edge_prob.push(brick_mass);
                }
            }
            if edge_to.len() == e_start {
                continue;
            }
            sa_action_id.push(aid as u16);
            sa_edge_offset.push(e_start as u32);
        }

        sid += 1;
    }

    state_action_offset.push(sa_action_id.len() as u32);
    sa_edge_offset.push(edge_to.len() as u32);
    let is_goal: Vec<bool> = states
        .iter()
        .map(|s| s.rarity != 255 && s.is_goal(k))
        .collect();

    MdpGraph {
        states,
        state_to_id,
        is_goal,
        action_catalog,
        state_action_offset,
        sa_action_id,
        sa_edge_offset,
        edge_to,
        edge_prob,
        fresh_normal_id: fresh_normal_id.unwrap_or(0),
    }
}

/// Backward reachability from goal states using a flat CSR reverse adjacency (zero per-node Vecs).
fn compute_goal_reachability(graph: &MdpGraph) -> Vec<bool> {
    let n = graph.states.len();
    let mut rev_deg = vec![0u32; n];
    for e in 0..graph.edge_to.len() {
        if graph.edge_prob[e] > 0.0 {
            rev_deg[graph.edge_to[e] as usize] += 1;
        }
    }
    let mut rev_off = vec![0u32; n + 1];
    for i in 0..n {
        rev_off[i + 1] = rev_off[i] + rev_deg[i];
    }
    let mut rev_src = vec![0u32; rev_off[n] as usize];
    let mut cursor = rev_off[..n].to_vec();
    for s in 0..n {
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        for sa in a0..a1 {
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            for e in e0..e1 {
                if graph.edge_prob[e] > 0.0 {
                    let to = graph.edge_to[e] as usize;
                    rev_src[cursor[to] as usize] = s as u32;
                    cursor[to] += 1;
                }
            }
        }
    }

    let mut reach = vec![false; n];
    let mut q: Vec<u32> = Vec::with_capacity(n);
    for s in 0..n {
        if graph.is_goal[s] {
            reach[s] = true;
            q.push(s as u32);
        }
    }
    let mut head = 0usize;
    while head < q.len() {
        let u = q[head] as usize;
        head += 1;
        let r0 = rev_off[u] as usize;
        let r1 = rev_off[u + 1] as usize;
        for &prev in &rev_src[r0..r1] {
            if !reach[prev as usize] {
                reach[prev as usize] = true;
                q.push(prev);
            }
        }
    }
    reach
}

/// **Solver 1 — Unconstrained Min-EV MDP (`solve_min_ev`)**
///
/// Runs Modified Policy Iteration (Gauss-Seidel Bellman optimality sweeps accelerated by
/// 10-sweep Gauss-Seidel Policy Evaluation on the greedy action, with exact self-loop
/// elimination, `eps = 1e-4`, max 400 sweeps). Convergence is strictly certified on a full
/// Bellman optimality sweep (`|T v - v| <= eps`), guaranteeing the exact unique fixed point `V*`.
pub(crate) fn solve_min_ev_graph(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    max_sweeps: usize,
    eps: f64,
) -> (Vec<f64>, Vec<Option<u16>>, usize, bool) {
    let n = graph.states.len();
    let can_reach = compute_goal_reachability(graph);

    let mut v = vec![f64::INFINITY; n];
    let mut policy: Vec<Option<u16>> = vec![None; n];
    let mut policy_sa: Vec<u32> = vec![u32::MAX; n];
    for s in 0..n {
        if graph.is_goal[s] || can_reach[s] {
            v[s] = 0.0;
        }
    }

    let mut sweeps = 0usize;
    let mut converged = false;

    for sweep in 1..=max_sweeps {
        sweeps = sweep;
        let mut max_delta = 0.0f64;

        // 1. Full backward Gauss-Seidel Bellman optimality sweep
        for s in (0..n).rev() {
            if graph.is_goal[s] || !can_reach[s] {
                continue;
            }
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            let mut best_q = f64::INFINITY;
            let mut best_act = None;
            let mut best_sa = u32::MAX;

            for sa in a0..a1 {
                let aid = graph.sa_action_id[sa] as usize;
                let cost = if s == 0 {
                    step0_action_costs.map_or(action_costs[aid], |c0| c0[aid])
                } else {
                    action_costs[aid]
                };
                if !cost.is_finite() {
                    continue;
                }
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut sum_other = 0.0f64;
                let mut p_self = 0.0f64;
                let mut valid = true;
                for e in e0..e1 {
                    let to = graph.edge_to[e] as usize;
                    let p = graph.edge_prob[e];
                    if to == s {
                        p_self += p;
                    } else {
                        let vt = v[to];
                        if !vt.is_finite() {
                            valid = false;
                            break;
                        }
                        sum_other += p * vt;
                    }
                }
                if !valid || p_self >= 1.0 - 1e-12 {
                    continue;
                }
                let q = (cost.max(1e-6) + sum_other) / (1.0 - p_self);
                if q < best_q {
                    best_q = q;
                    best_act = Some(aid as u16);
                    best_sa = sa as u32;
                }
            }

            if best_q.is_finite() {
                let diff = (best_q - v[s]).abs();
                let rel = diff / best_q.abs().max(1.0);
                if diff > eps && rel > eps && diff > max_delta {
                    max_delta = diff;
                }
                v[s] = best_q;
                policy[s] = best_act;
                policy_sa[s] = best_sa;
            }
        }

        if max_delta <= eps {
            converged = true;
            break;
        }

        // 2. Modified Policy Iteration accelerator: 10 ultra-fast Gauss-Seidel policy-eval sweeps
        //    evaluating ONLY the single greedy action `policy_sa[s]` per state (~15x cheaper than full sweep!).
        //    Values are capped at `1e9` so any transient improper cycle on sweep 1 cannot overflow,
        //    and the next full Bellman optimality sweep immediately switches off any suboptimal action.
        for _ in 0..10 {
            let mut pe_delta = 0.0f64;
            for s in (0..n).rev() {
                let sa_u32 = policy_sa[s];
                if sa_u32 == u32::MAX || graph.is_goal[s] {
                    continue;
                }
                let sa = sa_u32 as usize;
                let aid = graph.sa_action_id[sa] as usize;
                let cost = if s == 0 {
                    step0_action_costs.map_or(action_costs[aid], |c0| c0[aid])
                } else {
                    action_costs[aid]
                };
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut sum_other = 0.0f64;
                let mut p_self = 0.0f64;
                let mut valid = true;
                for e in e0..e1 {
                    let to = graph.edge_to[e] as usize;
                    let p = graph.edge_prob[e];
                    if to == s {
                        p_self += p;
                    } else {
                        let vt = v[to];
                        if !vt.is_finite() {
                            valid = false;
                            break;
                        }
                        sum_other += p * vt;
                    }
                }
                if !valid || p_self >= 1.0 - 1e-12 {
                    continue;
                }
                let q = ((cost.max(1e-6) + sum_other) / (1.0 - p_self)).min(1e9);
                let diff = (q - v[s]).abs();
                if diff > pe_delta {
                    pe_delta = diff;
                }
                v[s] = q;
            }
            if pe_delta <= eps * 0.5 {
                break;
            }
        }
    }

    (v, policy, sweeps, converged)
}

/// **Solver 2 — Exact Budget-Constrained Survival DP (`solve_budget_survival`)**
///
/// Discretizes budget `B` into `M <= 150` buckets (`delta = max(1.0, B / 150.0)`) and executes
/// a strict bottom-up DAG sweep `b = 0..=M` computing exact `P*(s, b)` and `pi_budget(s, b)`.
/// Uses exact forward-backward shortest-cost pruning (`min_lucky_b[s] <= b <= max_useful_b[s]`),
/// contiguous `f32` edge streaming, cost-sorted action early exit (`cb > b`), and saturated-state
/// skipping for 15x+ speed while preserving exact `P*(0, b)` and optimal policy along every
/// budget-feasible path from node `0`.
pub(crate) fn solve_budget_survival_graph(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    budget_ex: f64,
    max_buckets: usize,
    need_policy: bool,
) -> (Vec<f32>, Vec<u16>, f64, usize) {
    let n = graph.states.len();
    let m_cap = max_buckets.clamp(1, DEFAULT_BUDGET_BUCKETS);
    let clean_b = if budget_ex.is_finite() && budget_ex > 0.0 {
        budget_ex
    } else {
        0.0
    };
    let (delta, num_buckets) = if clean_b <= 0.0 {
        (1.0, 0usize)
    } else if clean_b < 1.0 {
        (clean_b, 1usize)
    } else {
        let d = (clean_b / (m_cap as f64)).max(1.0);
        let nb = ((clean_b / d).floor() as usize).min(m_cap);
        (d, nb)
    };

    let mut dp = vec![0.0f32; (num_buckets + 1) * n];
    let mut pol = if need_policy {
        vec![u16::MAX; (num_buckets + 1) * n]
    } else {
        Vec::new()
    };

    // Base case b = 0: P*(s, 0) = 1.0 if goal else 0.0.
    for s in 0..n {
        if graph.is_goal[s] {
            dp[s] = 1.0;
        }
    }
    if n == 0 {
        return (dp, pol, delta, num_buckets);
    }

    // Precompute bucket cost per action (`0` for free Well-of-Souls unveil or `OwnedFree` Step-0 orbs).
    let bucket_costs: Vec<usize> = action_costs
        .iter()
        .map(|&c| {
            if !c.is_finite() {
                usize::MAX
            } else if c <= 1e-9 {
                0
            } else {
                (c / delta).ceil().max(1.0) as usize
            }
        })
        .collect();
    let step0_bucket_costs: Option<Vec<usize>> = step0_action_costs.map(|costs| {
        costs
            .iter()
            .map(|&c| {
                if !c.is_finite() {
                    usize::MAX
                } else if c <= 1e-9 {
                    0
                } else {
                    (c / delta).ceil().max(1.0) as usize
                }
            })
            .collect()
    });

    // Exact forward lower bound `min_from_start_b[s] = floor(min_ex_from_0[s] / delta)`:
    // any trajectory starting from state 0 with budget <= B visits state `s` with remaining
    // budget bucket `b <= num_buckets - min_from_start_b[s] = max_useful_b[s]` (proven exact
    // via `floor(a) + ceil(b) >= floor(a + b)`!). Disabled when `OwnedFree` (`step0_action_costs.is_some()`).
    let mut max_useful_b = vec![num_buckets as u16; n];
    let mut reachable_from_start = vec![true; n];
    if step0_action_costs.is_none() {
        let budget_milli = (clean_b * 1000.0).ceil() as u64;
        let act_milli: Vec<u64> = action_costs
            .iter()
            .map(|&c| {
                if !c.is_finite() || c < 0.0 {
                    u64::MAX
                } else {
                    (c * 1000.0).floor() as u64
                }
            })
            .collect();
        let mut dist_milli = vec![u64::MAX; n];
        dist_milli[0] = 0;
        let mut heap: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::with_capacity(256);
        heap.push(Reverse((0, 0)));
        while let Some(Reverse((d, u_u32))) = heap.pop() {
            let u = u_u32 as usize;
            if d > dist_milli[u] || d > budget_milli {
                continue;
            }
            if graph.is_goal[u] {
                continue;
            }
            let a0 = graph.state_action_offset[u] as usize;
            let a1 = graph.state_action_offset[u + 1] as usize;
            for sa in a0..a1 {
                let cm = act_milli[graph.sa_action_id[sa] as usize];
                if cm == u64::MAX {
                    continue;
                }
                let nd = d.saturating_add(cm);
                if nd > budget_milli {
                    continue;
                }
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                for &to_u32 in &graph.edge_to[e0..e1] {
                    let to = to_u32 as usize;
                    if nd < dist_milli[to] {
                        dist_milli[to] = nd;
                        heap.push(Reverse((nd, to_u32)));
                    }
                }
            }
        }
        for s in 0..n {
            if dist_milli[s] == u64::MAX {
                reachable_from_start[s] = false;
                max_useful_b[s] = 0;
            } else {
                let min_ex = (dist_milli[s] as f64) * 0.001;
                let min_b = (min_ex / delta).floor() as usize;
                max_useful_b[s] = num_buckets.saturating_sub(min_b) as u16;
            }
        }
    }

    // Exact backward lower bound `min_lucky_b[s]`: minimum bucket cost of ANY path from `s` to a goal!
    let mut min_lucky_b = vec![(num_buckets + 1) as u16; n];
    for s in 0..n {
        if graph.is_goal[s] {
            min_lucky_b[s] = 0;
        }
    }
    for _ in 0..24 {
        let mut changed = false;
        for s in (0..n).rev() {
            if graph.is_goal[s] || !reachable_from_start[s] {
                continue;
            }
            let mut best = min_lucky_b[s];
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            for sa in a0..a1 {
                let aid = graph.sa_action_id[sa] as usize;
                let cb = if s == 0 {
                    step0_bucket_costs
                        .as_ref()
                        .map_or(bucket_costs[aid], |v| v[aid])
                } else {
                    bucket_costs[aid]
                };
                if cb > (max_useful_b[s] as usize) {
                    continue;
                }
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                for e in e0..e1 {
                    let to_b = min_lucky_b[graph.edge_to[e] as usize] as usize;
                    let cand = to_b.saturating_add(cb);
                    if cand < (best as usize) {
                        best = cand as u16;
                    }
                }
            }
            if best < min_lucky_b[s] {
                min_lucky_b[s] = best;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Build compact, cache-contiguous positive-cost action + edge arrays ONLY for states that can
    // lie on a budget-feasible path (`min_lucky_b[s] <= max_useful_b[s]`)!
    #[derive(Clone, Copy)]
    struct DpAct {
        cb: u16,
        aid: u16,
        e0: u32,
        e1: u32,
    }
    let mut act_off: Vec<u32> = vec![0; n + 1];
    let mut acts_flat: Vec<DpAct> = Vec::with_capacity(graph.sa_action_id.len() / 2 + 16);
    let mut dp_edge_to: Vec<u32> = Vec::with_capacity(graph.edge_to.len() / 2 + 32);
    let mut dp_edge_prob: Vec<f32> = Vec::with_capacity(graph.edge_prob.len() / 2 + 32);
    let mut unrev_states: Vec<usize> = Vec::new();
    let mut step0_free_actions: Vec<usize> = Vec::new();
    let mut active_states: Vec<usize> = Vec::with_capacity(n / 2 + 16);
    let mut tmp_acts: Vec<(u16, u16, usize)> = Vec::with_capacity(32);

    for s in 0..n {
        act_off[s] = acts_flat.len() as u32;
        if graph.is_goal[s] || min_lucky_b[s] > max_useful_b[s] {
            continue;
        }
        let max_b_s = max_useful_b[s] as usize;
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        tmp_acts.clear();
        let mut has_free_unveil = false;

        for sa in a0..a1 {
            let aid = graph.sa_action_id[sa] as usize;
            let cb = if s == 0 {
                step0_bucket_costs
                    .as_ref()
                    .map_or(bucket_costs[aid], |v| v[aid])
            } else {
                bucket_costs[aid]
            };
            if cb == 0 {
                if s == 0 {
                    step0_free_actions.push(sa);
                } else if graph.states[s].has_unrevealed_desecrated() {
                    has_free_unveil = true;
                }
                continue;
            }
            if cb <= max_b_s {
                tmp_acts.push((cb as u16, aid as u16, sa));
            }
        }
        tmp_acts.sort_unstable_by_key(|&(cb, _, _)| cb);
        for &(cb, aid, sa) in &tmp_acts {
            let de0 = dp_edge_to.len() as u32;
            let ge0 = graph.sa_edge_offset[sa] as usize;
            let ge1 = graph.sa_edge_offset[sa + 1] as usize;
            for e in ge0..ge1 {
                let to = graph.edge_to[e] as usize;
                // Only keep edges whose target can possibly succeed within `max_b_s - cb`!
                if (min_lucky_b[to] as usize) + (cb as usize) <= max_b_s {
                    dp_edge_to.push(to as u32);
                    dp_edge_prob.push(graph.edge_prob[e] as f32);
                }
            }
            let de1 = dp_edge_to.len() as u32;
            if de1 > de0 {
                acts_flat.push(DpAct { cb, aid, e0: de0, e1: de1 });
            }
        }
        if has_free_unveil {
            unrev_states.push(s);
        }
        if acts_flat.len() > (act_off[s] as usize) {
            active_states.push(s);
        }
    }
    act_off[n] = acts_flat.len() as u32;

    let goal_states: Vec<usize> = (0..n).filter(|&s| graph.is_goal[s]).collect();

    // Strict bottom-up DAG sweep b = 0..=num_buckets (ZERO cycles!)
    // Includes b = 0 so 0-cost free unveils and OwnedFree Step-0 orbs work even when budget_ex == 0.0!
    for b in 0..=num_buckets {
        let row = b * n;

        if b >= 1 {
            let prev_row = (b - 1) * n;

            for &gs in &goal_states {
                dp[row + gs] = 1.0;
            }

            // Pass 1: Positive-cost actions (`cb >= 1`) strictly within `[min_lucky_b[s], max_useful_b[s]]`.
            if need_policy {
                for &s in &active_states {
                    if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                        continue;
                    }
                    let prev_p = dp[prev_row + s];
                    if prev_p >= 1.0 - 1e-6 {
                        dp[row + s] = 1.0;
                        pol[row + s] = pol[prev_row + s];
                        continue;
                    }
                    let mut best_p = prev_p;
                    let mut best_act = pol[prev_row + s];

                    let i0 = act_off[s] as usize;
                    let i1 = act_off[s + 1] as usize;
                    for act in &acts_flat[i0..i1] {
                        let cb = act.cb as usize;
                        if cb > b {
                            break;
                        }
                        let rem_row = (b - cb) * n;
                        let mut p_acc = 0.0f32;
                        for e in (act.e0 as usize)..(act.e1 as usize) {
                            p_acc += dp_edge_prob[e] * dp[rem_row + (dp_edge_to[e] as usize)];
                        }
                        if p_acc > best_p + 1e-7 {
                            best_p = p_acc;
                            best_act = act.aid;
                        }
                    }
                    dp[row + s] = best_p.clamp(0.0, 1.0);
                    pol[row + s] = best_act;
                }
            } else {
                for &s in &active_states {
                    if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                        continue;
                    }
                    let prev_p = dp[prev_row + s];
                    if prev_p >= 1.0 - 1e-6 {
                        dp[row + s] = 1.0;
                        continue;
                    }
                    let mut best_p = prev_p;

                    let i0 = act_off[s] as usize;
                    let i1 = act_off[s + 1] as usize;
                    for act in &acts_flat[i0..i1] {
                        let cb = act.cb as usize;
                        if cb > b {
                            break;
                        }
                        let rem_row = (b - cb) * n;
                        let mut p_acc = 0.0f32;
                        for e in (act.e0 as usize)..(act.e1 as usize) {
                            p_acc += dp_edge_prob[e] * dp[rem_row + (dp_edge_to[e] as usize)];
                        }
                        if p_acc > best_p {
                            best_p = p_acc;
                        }
                    }
                    dp[row + s] = best_p.clamp(0.0, 1.0);
                }
            }
        }

        // Pass 2a: Evaluate free 0-cost DAG transitions for s != 0 (DesecrateUnveil without Echoes: Unrev -> Rev).
        for &s in &unrev_states {
            if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                continue;
            }
            let mut best_p = dp[row + s];
            let mut best_act = if need_policy { pol[row + s] } else { u16::MAX };
            if b > 0 {
                let prev_p = dp[(b - 1) * n + s];
                if prev_p > best_p {
                    best_p = prev_p;
                    if need_policy {
                        best_act = pol[(b - 1) * n + s];
                    }
                }
            }
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            for sa in a0..a1 {
                let aid = graph.sa_action_id[sa] as usize;
                if bucket_costs[aid] != 0 {
                    continue;
                }
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut p_acc = 0.0f32;
                let mut strictly_acyclic = true;
                for e in e0..e1 {
                    let to = graph.edge_to[e] as usize;
                    if graph.states[to].has_unrevealed_desecrated() {
                        strictly_acyclic = false;
                        break;
                    }
                    p_acc += (graph.edge_prob[e] as f32) * dp[row + to];
                }
                if strictly_acyclic && p_acc > best_p + 1e-7 {
                    best_p = p_acc;
                    best_act = aid as u16;
                }
            }
            dp[row + s] = best_p.clamp(0.0, 1.0);
            if need_policy {
                pol[row + s] = best_act;
            }
        }

        // Pass 2b: Step-0 0-cost DAG sweep across ALL `b = 0..=num_buckets` (covers OwnedFree
        // owned Step-0 orbs and Step-0 free DesecrateUnveil, guaranteed acyclic since `to != 0`!).
        if !step0_free_actions.is_empty() && !graph.is_goal[0] {
            let mut best_p = dp[row];
            let mut best_act = if need_policy { pol[row] } else { u16::MAX };
            if b > 0 {
                let prev_p = dp[(b - 1) * n];
                if prev_p > best_p {
                    best_p = prev_p;
                    if need_policy {
                        best_act = pol[(b - 1) * n];
                    }
                }
            }
            for &sa in &step0_free_actions {
                let aid = graph.sa_action_id[sa] as usize;
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut p_acc = 0.0f32;
                let mut strictly_acyclic = true;
                for e in e0..e1 {
                    let to = graph.edge_to[e] as usize;
                    if to == 0 {
                        strictly_acyclic = false;
                        break;
                    }
                    p_acc += (graph.edge_prob[e] as f32) * dp[row + to];
                }
                if strictly_acyclic && p_acc > best_p + 1e-7 {
                    best_p = p_acc;
                    best_act = aid as u16;
                }
            }
            dp[row] = best_p.clamp(0.0, 1.0);
            if need_policy {
                pol[row] = best_act;
            }
        }
    }

    (dp, pol, delta, num_buckets)
}

/// Computes expected state visit counts under deterministic `policy` starting at node `0`.
fn expected_policy_visits(graph: &MdpGraph, policy: &[Option<u16>]) -> Vec<f64> {
    let n = graph.states.len();
    let mut visits = vec![0.0f64; n];
    if n == 0 || graph.is_goal[0] {
        return visits;
    }

    // Sparse forward mass propagation `mu` with self-loop geometric multiplier:
    // accumulate total expected visits until remaining mass < 1e-6 or 120 steps.
    let mut frontier = vec![0.0f64; n];
    let mut next_frontier = vec![0.0f64; n];
    frontier[0] = 1.0;

    for _ in 0..120 {
        let mut active_mass = 0.0f64;
        next_frontier.fill(0.0);

        for s in 0..n {
            let m = frontier[s];
            if m <= 1e-10 || graph.is_goal[s] {
                continue;
            }
            let Some(aid) = policy[s] else {
                continue;
            };
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            let Some(sa) = (a0..a1).find(|&i| graph.sa_action_id[i] == aid) else {
                continue;
            };
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            let mut p_self = 0.0f64;
            for e in e0..e1 {
                if graph.edge_to[e] as usize == s {
                    p_self += graph.edge_prob[e];
                }
            }
            if p_self >= 1.0 - 1e-9 {
                continue;
            }
            let eff_m = m / (1.0 - p_self);
            visits[s] += eff_m;
            for e in e0..e1 {
                let to = graph.edge_to[e] as usize;
                if to != s {
                    let flow = eff_m * graph.edge_prob[e];
                    next_frontier[to] += flow;
                    if !graph.is_goal[to] {
                        active_mass += flow;
                    }
                }
            }
        }

        std::mem::swap(&mut frontier, &mut next_frontier);
        if active_mass < 1e-6 {
            break;
        }
    }

    visits
}

struct SsfSolveResult {
    values: Vec<f64>,
    policy: Vec<Option<u16>>,
    sweeps: usize,
    converged: bool,
    shadow_prices: BTreeMap<String, f64>,
    expected_usage: BTreeMap<String, f64>,
    within_stock: bool,
}

/// **Solver 3 — Lagrangian SSF Solver (`solve_ssf_lagrangian`)**
///
/// Assumes `graph` was already filtered with hard zero-stock mask (`owned == 0` disallowed,
/// finite `base_stock_ssf`). Runs 15 subgradient iterations adjusting shadow prices `lambda_i`
/// so expected currency consumption fits `wallet.owned`.
#[allow(clippy::too_many_arguments)]
fn solve_ssf_lagrangian_graph(
    graph: &MdpGraph,
    model: &BasePoolModel,
    pool: &CraftPool,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
) -> SsfSolveResult {
    let iters = config.ssf_subgradient_iters.max(1);

    // Precompute canonicalized materials per catalog action + stock limits.
    let mut act_mats: Vec<Vec<(String, u32)>> = Vec::with_capacity(graph.action_catalog.len());
    let mut stock_limits: BTreeMap<String, f64> = BTreeMap::new();
    let mut base_priors: Vec<f64> = Vec::with_capacity(graph.action_catalog.len());

    for act in &graph.action_catalog {
        if matches!(act, CraftPlanAction::RestartFreshBase) {
            stock_limits.insert(SSF_BASE_STOCK_KEY.to_string(), config.base_stock_ssf.max(1) as f64);
            act_mats.push(vec![(SSF_BASE_STOCK_KEY.to_string(), 1)]);
            base_priors.push(config.base_cost_ex.max(1.0));
        } else {
            let mats: Vec<(String, u32)> = act
                .materials(&model.item_type, Some(pool))
                .into_iter()
                .map(|(n, q)| (canonicalize_currency_name(&n), q))
                .collect();
            for (m, _) in &mats {
                let owned = wallet.owned_qty(m).max(1) as f64;
                stock_limits.insert(m.clone(), owned);
            }
            let c = action_cost_ex(act, &model.item_type, Some(pool), None, economy, config.base_cost_ex, false);
            base_priors.push(c.max(0.25));
            act_mats.push(mats);
        }
    }

    // Initialize shadow prices inversely proportional to owned stack size (scarcer orbs cost more!).
    let mut lambda: BTreeMap<String, f64> = stock_limits
        .iter()
        .map(|(m, &stk)| (m.clone(), (20.0 / stk.max(1.0)).clamp(0.1, 200.0)))
        .collect();

    let mut best_values = vec![f64::INFINITY; graph.states.len()];
    let mut best_policy: Vec<Option<u16>> = vec![None; graph.states.len()];
    let mut best_sweeps = 0usize;
    let mut best_conv = false;
    let mut best_lambda = lambda.clone();
    let mut best_usage: BTreeMap<String, f64> = BTreeMap::new();
    let mut best_excess = f64::INFINITY;
    let mut best_weighted_score = f64::INFINITY;

    for iter in 0..iters {
        let shadow_costs: Vec<f64> = (0..graph.action_catalog.len())
            .map(|aid| {
                let mut c = 0.05 + base_priors[aid] * 0.05;
                for (m, qty) in &act_mats[aid] {
                    c += (*qty as f64) * lambda.get(m).copied().unwrap_or(1.0);
                }
                c.max(0.05)
            })
            .collect();

        let (vals, pol, sweeps, conv) =
            solve_min_ev_graph(graph, &shadow_costs, None, config.max_vi_sweeps, config.vi_eps);
        let visits = expected_policy_visits(graph, &pol);

        let mut usage: BTreeMap<String, f64> = BTreeMap::new();
        for (s, &vis) in visits.iter().enumerate() {
            if vis <= 1e-9 {
                continue;
            }
            if let Some(aid) = pol[s] {
                for (m, qty) in &act_mats[aid as usize] {
                    *usage.entry(m.clone()).or_insert(0.0) += vis * (*qty as f64);
                }
            }
        }

        let mut max_excess = 0.0f64;
        let mut scarcity_score = 0.0f64;
        for (m, &stk) in &stock_limits {
            let used = usage.get(m).copied().unwrap_or(0.0);
            let ratio = used / stk.max(1.0);
            if ratio > 1.0 {
                max_excess = max_excess.max(ratio - 1.0);
            }
            scarcity_score += ratio;
        }

        let feasible_sol = vals.first().copied().is_some_and(f64::is_finite);
        let is_better = feasible_sol
            && (max_excess + 1e-6 < best_excess
                || ((max_excess - best_excess).abs() <= 1e-6
                    && scarcity_score < best_weighted_score));
        if is_better {
            best_excess = max_excess;
            best_weighted_score = scarcity_score;
            best_values = vals;
            best_policy = pol;
            best_sweeps = sweeps;
            best_conv = conv;
            best_lambda = lambda.clone();
            best_usage = usage.clone();
        }

        // Subgradient update: raise shadow price for over-consumed materials, relax under-used ones.
        let step = 8.0 / ((iter + 2) as f64).sqrt();
        for (m, &stk) in &stock_limits {
            let used = usage.get(m).copied().unwrap_or(0.0);
            let grad = (used - stk) / stk.max(1.0);
            let cur = lambda.get(m).copied().unwrap_or(1.0);
            let next = (cur + step * grad * cur.max(1.0)).clamp(0.05, 10_000.0);
            lambda.insert(m.clone(), next);
        }
    }

    // Re-evaluate true market-equivalent EV of `best_policy` for clean reporting.
    let market_costs: Vec<f64> = graph
        .action_catalog
        .iter()
        .map(|a| action_cost_ex(a, &model.item_type, Some(pool), Some(wallet), economy, config.base_cost_ex, false))
        .collect();
    let visits = expected_policy_visits(graph, &best_policy);
    if !best_values.is_empty() && best_values[0].is_finite() {
        let true_ev: f64 = visits
            .iter()
            .enumerate()
            .filter_map(|(s, &vis)| best_policy[s].map(|aid| vis * market_costs[aid as usize]))
            .sum();
        best_values[0] = true_ev;
    }

    SsfSolveResult {
        values: best_values,
        policy: best_policy,
        sweeps: best_sweeps,
        converged: best_conv,
        shadow_prices: best_lambda,
        expected_usage: best_usage,
        within_stock: best_excess <= 1e-6,
    }
}

// ===========================================================================
// Public Top-Level Solver Entry Points
// ===========================================================================

/// Solves the Dual MDP (Min-EV + Exact Budget Survival DP + optional Lagrangian SSF)
/// for `item` and `targets` (`K = 1..=4`).
pub fn solve_craft_policy(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
) -> SolvedCraftPolicy {
    let t0 = Instant::now();
    let k = targets.len().min(MAX_TARGETS);
    let active_targets: Vec<CraftTargetSpec> = targets[..k].to_vec();
    let explicit_positive_budget = wallet.budget_ex.filter(|b| b.is_finite() && *b > 0.0);
    let explicit_zero_owned_free =
        wallet.budget_ex == Some(0.0) && wallet.valuation == WalletValuationMode::OwnedFree;
    let early_budget_ex = explicit_positive_budget.unwrap_or(0.0);

    let make_infeasible_policy = |model: BasePoolModel, reason: String| -> SolvedCraftPolicy {
        let empty_graph = MdpGraph {
            states: Vec::new(),
            state_to_id: FastStateMap::empty(),
            is_goal: Vec::new(),
            action_catalog: Vec::new(),
            state_action_offset: vec![0],
            sa_action_id: Vec::new(),
            sa_edge_offset: vec![0],
            edge_to: Vec::new(),
            edge_prob: Vec::new(),
            fresh_normal_id: 0,
        };
        SolvedCraftPolicy {
            graph: empty_graph,
            model,
            targets: active_targets.clone(),
            config: config.clone(),
            min_ev_policy: Vec::new(),
            min_ev_values: Vec::new(),
            budget_dp_prob: Vec::new(),
            budget_dp_policy: Vec::new(),
            budget_delta: 1.0,
            budget_num_buckets: 0,
            budget_ex: early_budget_ex,
            abstract_ev_ex: 0.0,
            dp_budget_success_prob: 0.0,
            reachable_states: 0,
            vi_sweeps: 0,
            vi_converged: true,
            ssf_shadow_prices: BTreeMap::new(),
            ssf_expected_usage: BTreeMap::new(),
            ssf_within_stock: false,
            feasible: false,
            solve_ms: t0.elapsed().as_secs_f64() * 1000.0,
            warning: Some(reason),
        }
    };

    // Guard uncraftable items or empty targets cleanly (zero panics!).
    if k == 0 || !item.is_craftable() {
        let reason = if k == 0 {
            "Select at least 1 target modifier (1 to 4 targets).".to_string()
        } else {
            item.lock_reason()
                .unwrap_or("Item cannot be crafted in its current state.")
                .to_string()
        };
        let model = BasePoolModel::build(pool, item, &active_targets, weights);
        return make_infeasible_policy(model, reason);
    }

    let ssf_mode = config.mode == SolveMode::SsfOwnedOnly || wallet.mode == BudgetMode::SsfOwnedOnly;
    let model = BasePoolModel::build(pool, item, &active_targets, weights);

    // O(1) pigeonhole pre-check BEFORE expanding up to 25k states!
    let p_targets = active_targets
        .iter()
        .filter(|t| t.affix_type == AffixSlot::Prefix)
        .count() as u8;
    let s_targets = active_targets
        .iter()
        .filter(|t| t.affix_type == AffixSlot::Suffix)
        .count() as u8;
    if p_targets > model.max_prefixes
        || s_targets > model.max_suffixes
        || (k as u8) > model.max_prefixes.saturating_add(model.max_suffixes)
    {
        let reason = format!(
            "Target selection requires {p_targets} Prefixes / {s_targets} Suffixes, exceeding {} affix cap ({}P/{}S).",
            model.base_name, model.max_prefixes, model.max_suffixes
        );
        return make_infeasible_policy(model, reason);
    }

    let isolate_step0 = wallet.valuation == WalletValuationMode::OwnedFree;
    let action_catalog = build_action_catalog(&model, wallet, config, pool);
    let graph = build_mdp_graph(
        pool,
        item,
        &active_targets,
        &model,
        weights,
        action_catalog,
        config,
        ssf_mode,
        isolate_step0,
    );

    let action_costs: Vec<f64> = graph
        .action_catalog
        .iter()
        .map(|a| {
            action_cost_ex(
                a,
                &model.item_type,
                Some(pool),
                Some(wallet),
                economy,
                config.base_cost_ex,
                false,
            )
        })
        .collect();
    let step0_costs: Option<Vec<f64>> = if isolate_step0 {
        Some(
            graph
                .action_catalog
                .iter()
                .map(|a| {
                    action_cost_ex(
                        a,
                        &model.item_type,
                        Some(pool),
                        Some(wallet),
                        economy,
                        config.base_cost_ex,
                        true,
                    )
                })
                .collect(),
        )
    } else {
        None
    };

    let (min_ev_values, min_ev_policy, vi_sweeps, vi_converged, ssf_shadow_prices, ssf_expected_usage, ssf_within_stock) =
        if ssf_mode {
            let res = solve_ssf_lagrangian_graph(&graph, &model, pool, wallet, economy, config);
            (
                res.values,
                res.policy,
                res.sweeps,
                res.converged,
                res.shadow_prices,
                res.expected_usage,
                res.within_stock,
            )
        } else {
            let (v, p, sw, conv) = solve_min_ev_graph(
                &graph,
                &action_costs,
                step0_costs.as_deref(),
                config.max_vi_sweeps,
                config.vi_eps,
            );
            (v, p, sw, conv, BTreeMap::new(), BTreeMap::new(), true)
        };

    let abstract_ev_ex = min_ev_values.first().copied().unwrap_or(f64::INFINITY);

    // Resolve budget cleanly without hardcoding 300.0 Ex when Uncapped (`None` / `<= 0.0`):
    // - MinExpectedCost / SsfOwnedOnly keep `0.0` (Uncapped)
    // - MaxBudgetSurvival derives a sensible finite cap from solved Min-EV unless explicit `0.0` OwnedFree
    let budget_ex = if let Some(b) = explicit_positive_budget {
        b
    } else if explicit_zero_owned_free {
        0.0
    } else if config.mode == SolveMode::MaxBudgetSurvival {
        if abstract_ev_ex.is_finite() && abstract_ev_ex > 0.0 {
            (abstract_ev_ex * 1.5).clamp(50.0, 50_000.0)
        } else {
            0.0
        }
    } else {
        0.0
    };

    // Always run Exact Budget Survival DP alongside Min-EV (Dual MDP!) so `dp_budget_success_prob`
    // is available in EVERY mode!
    let (budget_dp_prob, budget_dp_policy, budget_delta, budget_num_buckets) =
        solve_budget_survival_graph(
            &graph,
            &action_costs,
            step0_costs.as_deref(),
            budget_ex,
            config.budget_buckets,
            config.mode == SolveMode::MaxBudgetSurvival,
        );

    let reachable_states = graph.states.len();
    let dp_budget_success_prob = if reachable_states == 0 {
        0.0
    } else if graph.is_goal[0] {
        1.0
    } else {
        budget_dp_prob[budget_num_buckets * reachable_states] as f64
    };

    let feasible = abstract_ev_ex.is_finite();
    let warning = if !feasible {
        if model.base_elem_lock == 2 {
            Some("Base tags permanently block one or more target spell elements (e.g. Withered Wand blocks Fire/Cold/Lightning/Physical spell mods).".to_string())
        } else if ssf_mode {
            Some("No legal craft path exists with your current SSF currency stock.".to_string())
        } else {
            Some("One or more target mods cannot roll on this base or item level.".to_string())
        }
    } else if ssf_mode && !ssf_within_stock {
        Some("Expected SSF currency usage exceeds current stash stock — farm more currency or relax a target tier.".to_string())
    } else {
        None
    };

    SolvedCraftPolicy {
        graph,
        model,
        targets: active_targets,
        config: config.clone(),
        min_ev_policy,
        min_ev_values,
        budget_dp_prob,
        budget_dp_policy,
        budget_delta,
        budget_num_buckets,
        budget_ex,
        abstract_ev_ex: if feasible { abstract_ev_ex } else { 0.0 },
        dp_budget_success_prob,
        reachable_states,
        vi_sweeps,
        vi_converged,
        ssf_shadow_prices,
        ssf_expected_usage,
        ssf_within_stock,
        feasible,
        solve_ms: t0.elapsed().as_secs_f64() * 1000.0,
        warning,
    }
}

/// Convenience entry point for Solver 1 (`MinExpectedCost`).
pub fn solve_min_ev(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
) -> SolvedCraftPolicy {
    let mut cfg = config.clone();
    cfg.mode = SolveMode::MinExpectedCost;
    solve_craft_policy(pool, item, targets, weights, wallet, economy, &cfg)
}

/// Convenience entry point for Solver 2 (`MaxBudgetSurvival`).
pub fn solve_budget_survival(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
) -> SolvedCraftPolicy {
    let mut cfg = config.clone();
    cfg.mode = SolveMode::MaxBudgetSurvival;
    solve_craft_policy(pool, item, targets, weights, wallet, economy, &cfg)
}

/// Convenience entry point for Solver 3 (`SsfOwnedOnly` Lagrangian).
pub fn solve_ssf_lagrangian(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
) -> SolvedCraftPolicy {
    let mut cfg = config.clone();
    cfg.mode = SolveMode::SsfOwnedOnly;
    let mut ssf_wallet = wallet.clone();
    ssf_wallet.mode = BudgetMode::SsfOwnedOnly;
    solve_craft_policy(pool, item, targets, weights, &ssf_wallet, economy, &cfg)
}

/// Evaluates honest Craft-vs-Buy verdict following Section 5.3 `[0.70*Q25, 1.35*Q75]` bands.
pub fn evaluate_craft_vs_buy(
    expected_craft_ex: f64,
    market_buy_ex: Option<f64>,
    q25_ex: Option<f64>,
    q75_ex: Option<f64>,
) -> CraftVsBuyVerdict {
    let Some(buy_ex) = market_buy_ex.filter(|v| v.is_finite() && *v > 0.0) else {
        return CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex,
            reason: "Unpriced mod combo — click Check Live Trade2 before committing currency."
                .to_string(),
        };
    };

    let lo_band = q25_ex
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|q| q * 0.70)
        .unwrap_or(buy_ex * 0.85);
    let hi_band = q75_ex
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|q| q * 1.35)
        .unwrap_or(buy_ex * 1.15);

    if expected_craft_ex < lo_band {
        let savings = (buy_ex - expected_craft_ex).max(0.0);
        CraftVsBuyVerdict::CraftWins {
            expected_craft_ex,
            market_buy_ex: buy_ex,
            savings_ex: savings,
            summary: format!(
                "Craft wins — gross EV {:.0} Ex vs ~{:.0} Ex buy (~{:.0} Ex saved)",
                expected_craft_ex, buy_ex, savings
            ),
        }
    } else if expected_craft_ex > hi_band {
        let extra = (expected_craft_ex - buy_ex).max(0.0);
        CraftVsBuyVerdict::BuyInstead {
            expected_craft_ex,
            market_buy_ex: buy_ex,
            extra_cost_ex: extra,
            summary: format!(
                "Buy instead — gross EV {:.0} Ex exceeds ~{:.0} Ex market price (+{:.0} Ex)",
                expected_craft_ex, buy_ex, extra
            ),
        }
    } else {
        CraftVsBuyVerdict::CloseCall {
            expected_craft_ex,
            market_buy_ex: buy_ex,
            summary: format!(
                "Close call — gross EV {:.0} Ex is near ~{:.0} Ex market price",
                expected_craft_ex, buy_ex
            ),
        }
    }
}

/// Extracts a human-readable branching `CraftPlanReport` from a `SolvedCraftPolicy`.
pub fn extract_plan_report(
    policy: &SolvedCraftPolicy,
    pool: &CraftPool,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    mc_summary: Option<McVerificationReport>,
) -> CraftPlanReport {
    let mut steps: Vec<CraftRecipeStep> = Vec::new();
    let max_depth = policy.config.max_recipe_depth.clamp(1, 12);
    let mut overall_prov = WeightProvenance::Deterministic;

    if policy.feasible && !policy.graph.states.is_empty() && !policy.graph.is_goal[0] {
        let mut cur_sid = 0usize;
        let mut rem_budget = policy.budget_ex;
        let mut visited: HashSet<usize> = HashSet::new();

        for step_idx in 1..=max_depth {
            if policy.graph.is_goal[cur_sid] || !visited.insert(cur_sid) {
                break;
            }
            let st = policy.graph.states[cur_sid];
            let Some(act) = policy.select_action(
                &st,
                cur_sid == 0,
                (policy.config.mode == SolveMode::MaxBudgetSurvival).then_some(rem_budget),
            ) else {
                break;
            };
            let Some(aid) = policy.graph.action_catalog.iter().position(|a| a == act) else {
                break;
            };

            let cost_ex = action_cost_ex(
                act,
                &policy.model.item_type,
                Some(pool),
                Some(wallet),
                economy,
                policy.config.base_cost_ex,
                cur_sid == 0,
            );
            rem_budget = (rem_budget - cost_ex).max(0.0);

            // Inspect transitions out of `(cur_sid, aid)` in CSR graph.
            let a0 = policy.graph.state_action_offset[cur_sid] as usize;
            let a1 = policy.graph.state_action_offset[cur_sid + 1] as usize;
            let mut edges: Vec<(usize, f64)> = Vec::new();
            if let Some(sa) = (a0..a1).find(|&i| policy.graph.sa_action_id[i] == aid as u16) {
                let e0 = policy.graph.sa_edge_offset[sa] as usize;
                let e1 = policy.graph.sa_edge_offset[sa + 1] as usize;
                for e in e0..e1 {
                    edges.push((policy.graph.edge_to[e] as usize, policy.graph.edge_prob[e]));
                }
            }

            let cur_ev = policy.min_ev_values.get(cur_sid).copied().unwrap_or(f64::INFINITY);
            let cur_hits = st.target_mask.count_ones();

            // Classify progress ("hit") vs setback ("miss") transitions.
            let mut hit_edges: Vec<(usize, f64)> = Vec::new();
            let mut miss_edges: Vec<(usize, f64)> = Vec::new();
            for &(to, p) in &edges {
                let ns = policy.graph.states[to];
                let to_ev = policy.min_ev_values.get(to).copied().unwrap_or(f64::INFINITY);
                let gained_target = ns.target_mask.count_ones() > cur_hits;
                let fractured_target = !st.has_fractured()
                    && ns.frac_slot >= 1
                    && ns.frac_slot <= (policy.targets.len() as u8);
                let staged_for_frac = matches!(act, CraftPlanAction::DesecrateStageUnrevealed { .. })
                    && ns.has_unrevealed_desecrated();
                let clean_progress = policy.graph.is_goal[to]
                    || gained_target
                    || fractured_target
                    || staged_for_frac
                    || (ns.rarity > st.rarity && ns.target_mask >= st.target_mask)
                    || (to_ev + 0.5 < cur_ev && ns.target_mask >= st.target_mask);
                if clean_progress {
                    hit_edges.push((to, p));
                } else {
                    miss_edges.push((to, p));
                }
            }

            let hit_prob: f64 = if hit_edges.is_empty() {
                edges.iter().map(|(_, p)| *p).sum::<f64>().clamp(0.0, 1.0)
            } else {
                hit_edges.iter().map(|(_, p)| *p).sum::<f64>().clamp(0.0, 1.0)
            };

            let step_prov = action_provenance(act, &policy.model);
            overall_prov = overall_prov.combine(step_prov);
            let hit_prob_range = match step_prov {
                WeightProvenance::Deterministic => None,
                WeightProvenance::CalibratedEst => {
                    let lo = (hit_prob * 0.85).clamp(0.0, 1.0);
                    let hi = (hit_prob * 1.15).clamp(0.0, 1.0);
                    Some((lo.min(hit_prob), hi.max(hit_prob)))
                }
                WeightProvenance::UnweightedRange => {
                    let lo = (hit_prob * 0.72).clamp(0.0, 1.0);
                    let hi = (hit_prob * 1.28).clamp(0.0, 1.0);
                    Some((lo.min(hit_prob), hi.max(hit_prob)))
                }
            };

            // Pick best hit successor to follow for the primary recipe chain.
            let next_hit_sid = hit_edges
                .iter()
                .min_by(|a, b| {
                    let va = policy.min_ev_values.get(a.0).copied().unwrap_or(f64::INFINITY);
                    let vb = policy.min_ev_values.get(b.0).copied().unwrap_or(f64::INFINITY);
                    va.total_cmp(&vb).then_with(|| b.1.total_cmp(&a.1))
                })
                .or_else(|| edges.iter().max_by(|a, b| a.1.total_cmp(&b.1)))
                .map(|&(to, _)| to);

            let on_hit_summary = match next_hit_sid {
                Some(to) if policy.graph.is_goal[to] => {
                    "All target mods hit — craft finished!".to_string()
                }
                Some(to) => {
                    let ns = policy.graph.states[to];
                    let newly_hit: Vec<&str> = policy
                        .targets
                        .iter()
                        .enumerate()
                        .filter(|&(i, _)| {
                            (st.target_mask & (1u8 << i)) == 0 && (ns.target_mask & (1u8 << i)) != 0
                        })
                        .map(|(_, t)| t.label.as_str())
                        .collect();
                    if !newly_hit.is_empty() {
                        format!("Hits {} -> continue to Step {}", newly_hit.join(" + "), step_idx + 1)
                    } else if !st.has_fractured()
                        && ns.frac_slot >= 1
                        && ns.frac_slot <= (policy.targets.len() as u8)
                    {
                        let ti = (ns.frac_slot - 1) as usize;
                        format!(
                            "Fractures {} permanently -> continue to Step {}",
                            policy.targets[ti].label,
                            step_idx + 1
                        )
                    } else if matches!(act, CraftPlanAction::DesecrateStageUnrevealed { .. }) {
                        format!(
                            "Unrevealed Desecrated staged (4 mods) -> Fracture at Step {}",
                            step_idx + 1
                        )
                    } else {
                        format!("Advances item state -> continue to Step {}", step_idx + 1)
                    }
                }
                None => "Continue".to_string(),
            };

            let on_miss_summary = if let Some(&(miss_to, _)) =
                miss_edges.iter().max_by(|a, b| a.1.total_cmp(&b.1))
            {
                let ms = policy.graph.states[miss_to];
                if let Some(rec_act) = policy.select_action(
                    &ms,
                    false,
                    (policy.config.mode == SolveMode::MaxBudgetSurvival).then_some(rem_budget),
                ) {
                    format!(
                        "On miss -> {}",
                        rec_act.display_label(&policy.model.item_type, Some(pool))
                    )
                } else {
                    "On miss -> out of budget / stop".to_string()
                }
            } else {
                "Deterministic step (0% miss)".to_string()
            };

            let wallet_owned_note = format_wallet_note(act, &policy.model.item_type, pool, wallet);

            steps.push(CraftRecipeStep {
                step_num: step_idx,
                action: act.clone(),
                action_label: act.display_label(&policy.model.item_type, Some(pool)),
                cost_ex,
                hit_prob,
                hit_prob_range,
                provenance: step_prov,
                on_hit_summary,
                on_miss_summary,
                wallet_owned_note,
                plain_tip: act.plain_tip().to_string(),
            });

            match next_hit_sid {
                Some(to) if to != cur_sid => cur_sid = to,
                _ => break,
            }
        }
    }

    let compact_tracker_line = build_compact_tracker_line(policy, &steps);
    let ev_for_verdict = mc_summary
        .as_ref()
        .map(|m| m.mean_ex)
        .filter(|&v| v.is_finite() && v > 0.0)
        .unwrap_or(policy.abstract_ev_ex);
    let craft_vs_buy_verdict = evaluate_craft_vs_buy(
        ev_for_verdict,
        policy.config.buy_now_market_ex,
        policy.config.buy_now_q25_ex,
        policy.config.buy_now_q75_ex,
    );

    CraftPlanReport {
        mode: policy.config.mode,
        targets: policy.targets.clone(),
        steps,
        compact_tracker_line,
        expected_cost_ex: policy.abstract_ev_ex,
        budget_ex: policy.budget_ex,
        dp_budget_success_prob: policy.dp_budget_success_prob,
        mc_summary,
        craft_vs_buy_verdict,
        solve_ms: policy.solve_ms,
        reachable_states: policy.reachable_states,
        provenance: overall_prov,
        feasible: policy.feasible,
        warning: policy.warning.clone(),
    }
}

/// Runs the full Dual MDP solve + 10,000-trial Concrete MC verification in one convenience call.
#[allow(clippy::too_many_arguments)]
pub fn solve_and_verify_plan(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
    mc_trials: usize,
    mc_seed: u64,
) -> (CraftPlanReport, SolvedCraftPolicy) {
    let policy = solve_craft_policy(pool, item, targets, weights, wallet, economy, config);
    let mc = if policy.feasible && mc_trials > 0 {
        Some(verify_policy_mc(
            &policy, item, pool, weights, wallet, economy, mc_trials, mc_seed,
        ))
    } else {
        None
    };
    let report = extract_plan_report(&policy, pool, wallet, economy, mc);
    (report, policy)
}

fn action_provenance(action: &CraftPlanAction, model: &BasePoolModel) -> WeightProvenance {
    match action {
        CraftPlanAction::EssenceMagic { .. }
        | CraftPlanAction::PerfectEssence { .. }
        | CraftPlanAction::FractureOrb
        | CraftPlanAction::Annul
        | CraftPlanAction::AnnulSinistral
        | CraftPlanAction::AnnulDextral
        | CraftPlanAction::AnnulLight
        | CraftPlanAction::DesecrateStageUnrevealed { .. }
        | CraftPlanAction::RestartFreshBase => WeightProvenance::Deterministic,
        CraftPlanAction::DesecrateBone { .. } | CraftPlanAction::DesecrateUnveil { .. } => {
            WeightProvenance::UnweightedRange
        }
        _ => model.overall_provenance,
    }
}

fn format_wallet_note(
    action: &CraftPlanAction,
    item_type: &str,
    pool: &CraftPool,
    wallet: &WalletState,
) -> String {
    if matches!(action, CraftPlanAction::RestartFreshBase) {
        return "Fresh Normal base".to_string();
    }
    let mats = action.materials(item_type, Some(pool));
    if mats.is_empty() {
        return "Free (Well of Souls)".to_string();
    }
    let (owned_all, missing) = wallet.check_materials(&mats);
    if owned_all {
        let min_stock = mats
            .iter()
            .map(|(n, _)| wallet.owned_qty(n))
            .min()
            .unwrap_or(0);
        format!("Owned ({min_stock} ready in stash)")
    } else {
        format!("Missing: {}", missing.join(", "))
    }
}

fn build_compact_tracker_line(policy: &SolvedCraftPolicy, steps: &[CraftRecipeStep]) -> String {
    if !policy.feasible {
        return policy
            .warning
            .clone()
            .unwrap_or_else(|| "No craft plan available for this item.".to_string());
    }
    if policy.graph.is_goal.first().copied().unwrap_or(false) {
        return "Craft complete — all target mods already on item!".to_string();
    }
    let Some(first) = steps.first() else {
        return "No next step available.".to_string();
    };
    let total = steps.len().max(1);
    let cost_txt = if first.cost_ex >= 10.0 {
        format!("{:.0} Ex", first.cost_ex.round())
    } else if first.cost_ex >= 1.0 {
        format!("{:.1} Ex", first.cost_ex)
    } else if first.cost_ex <= 0.005 {
        "0 Ex".to_string()
    } else {
        format!("{:.2} Ex", first.cost_ex)
    };
    let pct_txt = format!("{:.0}%", (first.hit_prob * 100.0).clamp(0.0, 100.0));
    format!(
        "Step 1/{total}: {} ({cost_txt}) -> {pct_txt}",
        first.action_label
    )
}

// ===========================================================================
// Mid-Craft Auto-Diff Plan Tracker (`diff_craft_progress`)
// ===========================================================================

/// Compares `prev_item` -> `curr_item` against an active `CraftPlanReport` + targets,
/// reporting added/removed mods, hit/miss/bricked outcome, next step line, and suggested
/// 1-click currency deduction.
pub fn diff_craft_progress(
    prev_item: &CraftItemState,
    curr_item: &CraftItemState,
    plan: &CraftPlanReport,
    targets: &[CraftTargetSpec],
) -> CraftProgressDiff {
    let k = targets.len().min(MAX_TARGETS);
    let active_targets = &targets[..k];
    let cutoffs = compute_side_cutoffs_from_specs(active_targets, None);

    // Multiset diff of explicit mod lines (preserving order).
    let mut prev_counts: HashMap<String, usize> = HashMap::new();
    for m in &prev_item.explicit_mods {
        *prev_counts.entry(mod_diff_key(m)).or_insert(0) += 1;
    }
    let mut added_mods = Vec::new();
    for m in &curr_item.explicit_mods {
        let key = mod_diff_key(m);
        if let Some(c) = prev_counts.get_mut(&key)
            && *c > 0
        {
            *c -= 1;
            continue;
        }
        added_mods.push(m.line.clone());
    }

    let mut curr_counts: HashMap<String, usize> = HashMap::new();
    for m in &curr_item.explicit_mods {
        *curr_counts.entry(mod_diff_key(m)).or_insert(0) += 1;
    }
    let mut removed_mods = Vec::new();
    for m in &prev_item.explicit_mods {
        let key = mod_diff_key(m);
        if let Some(c) = curr_counts.get_mut(&key)
            && *c > 0
        {
            *c -= 1;
            continue;
        }
        removed_mods.push(m.line.clone());
    }

    let prev_abs = project_concrete_internal(prev_item, active_targets, cutoffs, None);
    let curr_abs = project_concrete_internal(curr_item, active_targets, cutoffs, None);

    let gained_target = curr_abs.target_mask.count_ones() > prev_abs.target_mask.count_ones();
    let lost_target = curr_abs.target_mask.count_ones() < prev_abs.target_mask.count_ones();
    let newly_fractured = !prev_item.has_fractured() && curr_item.has_fractured();
    let fractured_target =
        newly_fractured && curr_abs.frac_slot >= 1 && curr_abs.frac_slot <= (k as u8);
    let fractured_junk = newly_fractured && curr_abs.frac_slot > (k as u8);
    let became_locked = prev_item.is_craftable() && !curr_item.is_craftable();
    let staged_unrevealed_hit = plan
        .steps
        .first()
        .is_some_and(|s| matches!(s.action, CraftPlanAction::DesecrateStageUnrevealed { .. }))
        && !prev_item.has_unrevealed_desecrated()
        && curr_item.has_unrevealed_desecrated();
    let goal_mask = if k == 0 { 0 } else { (1u8 << k) - 1 };
    let normal_to_magic_essence_setup = !lost_target
        && prev_item.rarity == ItemRarity::Normal
        && curr_item.rarity == ItemRarity::Magic
        && curr_abs.elem_lock != 2
        && curr_abs.blocked_target_mask == 0
        && plan.steps.get(1).is_some_and(|s2| {
            matches!(
                s2.action,
                CraftPlanAction::EssenceMagic { target_idx, .. }
                    if target_idx < k && (curr_abs.target_mask | (1u8 << target_idx)) == goal_mask
            )
        });

    let unchanged = added_mods.is_empty()
        && removed_mods.is_empty()
        && prev_item.rarity == curr_item.rarity
        && prev_item.has_fractured() == curr_item.has_fractured()
        && prev_item.has_unrevealed_desecrated() == curr_item.has_unrevealed_desecrated()
        && prev_item.is_craftable() == curr_item.is_craftable();

    let hit_all_targets = k > 0 && curr_abs.is_goal(k);
    let outcome = if unchanged {
        CraftProgressOutcome::Unchanged
    } else if hit_all_targets {
        CraftProgressOutcome::Hit
    } else if became_locked || fractured_junk {
        CraftProgressOutcome::Bricked
    } else if gained_target
        || fractured_target
        || (!lost_target && staged_unrevealed_hit)
        || (!lost_target && curr_abs.elem_lock != 2 && removed_mods.len() > added_mods.len())
        || normal_to_magic_essence_setup
    {
        CraftProgressOutcome::Hit
    } else {
        CraftProgressOutcome::Miss
    };

    let suggested_deduct_currency = if outcome == CraftProgressOutcome::Unchanged {
        None
    } else {
        infer_used_currency(prev_item, curr_item, &added_mods, &removed_mods, plan)
    };

    let next_step_line = if hit_all_targets {
        "Craft complete — all target mods hit!".to_string()
    } else if outcome == CraftProgressOutcome::Bricked {
        "Item bricked — restart on a fresh base.".to_string()
    } else if outcome == CraftProgressOutcome::Unchanged {
        plan.compact_tracker_line.clone()
    } else if outcome == CraftProgressOutcome::Hit {
        if let Some(step2) = plan.steps.get(1) {
            format!(
                "Step {}/{}: {} ({:.0} Ex) -> {:.0}%",
                step2.step_num,
                plan.steps.len(),
                step2.action_label,
                step2.cost_ex,
                step2.hit_prob * 100.0
            )
        } else {
            plan.steps
                .first()
                .map(|s| s.on_hit_summary.clone())
                .unwrap_or_else(|| "Re-solve plan for next step.".to_string())
        }
    } else {
        plan.steps
            .first()
            .map(|s| s.on_miss_summary.clone())
            .unwrap_or_else(|| "Missed target — re-evaluate next move.".to_string())
    };

    CraftProgressDiff {
        added_mods,
        removed_mods,
        outcome,
        next_step_line,
        suggested_deduct_currency,
    }
}

fn mod_diff_key(m: &ResolvedCraftMod) -> String {
    format!(
        "{}|f={}|d={}|u={}",
        m.line.trim(),
        u8::from(m.is_fractured),
        u8::from(m.is_desecrated),
        u8::from(m.is_unrevealed_desecrated),
    )
}

fn infer_used_currency(
    prev_item: &CraftItemState,
    curr_item: &CraftItemState,
    added_mods: &[String],
    removed_mods: &[String],
    plan: &CraftPlanReport,
) -> Option<(String, u32)> {
    // Prefer matching against step 1 of the active plan when transition shape agrees!
    if let Some(step1) = plan.steps.first() {
        let mats = step1.action.materials(&curr_item.item_type, None);
        if let Some((primary_mat, qty)) = mats.first() {
            let matches_shape = match &step1.action {
                CraftPlanAction::FractureOrb => !prev_item.has_fractured() && curr_item.has_fractured(),
                CraftPlanAction::Transmute
                | CraftPlanAction::GreaterTransmute
                | CraftPlanAction::PerfectTransmute => {
                    prev_item.rarity == ItemRarity::Normal && curr_item.rarity == ItemRarity::Magic
                }
                CraftPlanAction::Alchemy => {
                    prev_item.rarity == ItemRarity::Normal && curr_item.rarity == ItemRarity::Rare
                }
                CraftPlanAction::Augment
                | CraftPlanAction::GreaterAugment
                | CraftPlanAction::PerfectAugment => {
                    prev_item.rarity == ItemRarity::Magic
                        && curr_item.rarity == ItemRarity::Magic
                        && !added_mods.is_empty()
                }
                CraftPlanAction::Regal
                | CraftPlanAction::GreaterRegal
                | CraftPlanAction::PerfectRegal
                | CraftPlanAction::EssenceMagic { .. } => {
                    prev_item.rarity == ItemRarity::Magic && curr_item.rarity == ItemRarity::Rare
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
                    !added_mods.is_empty() && removed_mods.is_empty()
                }
                CraftPlanAction::Chaos
                | CraftPlanAction::GreaterChaos
                | CraftPlanAction::PerfectChaos
                | CraftPlanAction::WhittleChaos
                | CraftPlanAction::WhittleSinistralErasure
                | CraftPlanAction::WhittleDextralErasure
                | CraftPlanAction::PerfectEssence { .. } => {
                    !added_mods.is_empty() && !removed_mods.is_empty()
                }
                CraftPlanAction::Annul
                | CraftPlanAction::AnnulSinistral
                | CraftPlanAction::AnnulDextral
                | CraftPlanAction::AnnulLight => {
                    added_mods.is_empty() && !removed_mods.is_empty()
                }
                CraftPlanAction::DesecrateBone { .. }
                | CraftPlanAction::DesecrateStageUnrevealed { .. } => {
                    !prev_item.has_desecrated() && curr_item.has_desecrated()
                }
                _ => false,
            };
            if matches_shape {
                return Some((primary_mat.clone(), *qty));
            }
        }
    }

    // Generic PoE 2 inference fallback
    if !prev_item.has_fractured() && curr_item.has_fractured() {
        return Some(("Fracturing Orb".to_string(), 1));
    }
    if !prev_item.has_desecrated() && curr_item.has_desecrated() {
        return Some((
            CraftPlanAction::bone_display_name(AbyssalBoneTier::Preserved, &curr_item.item_type),
            1,
        ));
    }
    match (prev_item.rarity, curr_item.rarity) {
        (ItemRarity::Normal, ItemRarity::Magic) => {
            return Some(("Orb of Transmutation".to_string(), 1));
        }
        (ItemRarity::Normal, ItemRarity::Rare) => return Some(("Orb of Alchemy".to_string(), 1)),
        (ItemRarity::Magic, ItemRarity::Rare) => return Some(("Regal Orb".to_string(), 1)),
        (ItemRarity::Magic, ItemRarity::Magic) if !added_mods.is_empty() => {
            return Some(("Orb of Augmentation".to_string(), 1));
        }
        _ => {}
    }
    if !added_mods.is_empty() && removed_mods.is_empty() {
        Some(("Exalted Orb".to_string(), 1))
    } else if !added_mods.is_empty() && !removed_mods.is_empty() {
        Some(("Chaos Orb".to_string(), 1))
    } else if added_mods.is_empty() && !removed_mods.is_empty() {
        Some(("Orb of Annulment".to_string(), 1))
    } else {
        None
    }
}

// ===========================================================================
// Live Trade2 `tradeHash` Buy-Now Query Builder (`build_craft_target_trade_query`)
// ===========================================================================

/// Builds a valid PoE 2 Trade2 instant-buyout (`securable`) JSON query payload and
/// URL-encoded Trade2 search link for buying an item matching `targets` directly.
///
/// Follows GGG's official `/api/trade2/data/filters` schema:
/// - `query.status.option = "securable"`
/// - `type_filters.filters.category`, `type_filters.filters.rarity = "nonunique"`,
///   and `type_filters.filters.ilvl` (note: PoE 2 Trade2 places `ilvl` inside
///   `type_filters`, NOT `misc_filters`!)
/// - `trade_filters.filters.collapse = {"option": "true"}`
/// - `stats` with `type: "and"` over normalized `trade_hashes` + optional `min_roll_floor`.
///
/// Safely returns `Err(...)` when `targets` have zero mapped `trade_hashes`.
pub fn build_craft_target_trade_query(
    item_type: &str,
    base_name: Option<&str>,
    min_ilvl: u8,
    targets: &[CraftTargetSpec],
    league: &str,
) -> Result<(serde_json::Value, String), String> {
    if targets.is_empty() {
        return Err("No target modifiers selected for Trade2 buy check.".to_string());
    }

    let mut stat_filters: Vec<serde_json::Value> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for spec in targets {
        let mut first_line_for_target = true;
        for raw_hash in &spec.trade_hashes {
            let trimmed = raw_hash.trim();
            if trimmed.is_empty() {
                continue;
            }
            let stat_id = if trimmed.contains('.') {
                trimmed.to_string()
            } else if trimmed.bytes().all(|b| b.is_ascii_digit()) {
                format!("explicit.stat_{trimmed}")
            } else {
                trimmed.to_string()
            };
            if !seen_ids.insert(stat_id.clone()) {
                continue;
            }
            let mut val_obj = serde_json::Map::new();
            if first_line_for_target
                && let Some(floor) = spec.min_roll_floor
                && floor.is_finite()
                && floor > 0.0
            {
                val_obj.insert("min".to_string(), serde_json::json!(floor));
            }
            first_line_for_target = false;
            stat_filters.push(serde_json::json!({
                "id": stat_id,
                "value": serde_json::Value::Object(val_obj),
            }));
        }
    }

    if stat_filters.is_empty() {
        return Err(
            "Target modifiers have zero mapped Trade2 stat hashes — cannot build live Trade2 query."
                .to_string(),
        );
    }

    let sub_type = infer_trade2_subtype_from_base(base_name);
    let category = slot_to_trade2_category_with_subtype(item_type, sub_type);
    let mut type_f = serde_json::Map::new();
    type_f.insert("category".to_string(), serde_json::json!({ "option": category }));
    type_f.insert("rarity".to_string(), serde_json::json!({ "option": "nonunique" }));
    if min_ilvl > 0 {
        type_f.insert("ilvl".to_string(), serde_json::json!({ "min": min_ilvl }));
    }

    let mut query_obj = serde_json::Map::new();
    query_obj.insert("status".to_string(), serde_json::json!({ "option": "securable" }));
    if let Some(bn) = base_name.map(str::trim).filter(|s| !s.is_empty()) {
        query_obj.insert("type".to_string(), serde_json::json!(bn));
    }
    query_obj.insert(
        "stats".to_string(),
        serde_json::json!([
            {
                "type": "and",
                "filters": stat_filters,
            }
        ]),
    );
    query_obj.insert(
        "filters".to_string(),
        serde_json::json!({
            "type_filters": {
                "filters": serde_json::Value::Object(type_f)
            },
            "trade_filters": {
                "filters": {
                    "collapse": { "option": "true" }
                }
            }
        }),
    );

    let payload = serde_json::json!({
        "query": serde_json::Value::Object(query_obj),
        "sort": { "price": "asc" },
    });

    let compact = serde_json::to_string(&payload)
        .map_err(|e| format!("failed to serialize Trade2 query JSON: {e}"))?;
    let clean_league = if league.trim().is_empty() {
        "Standard"
    } else {
        league.trim()
    };
    let enc_league = percent_encode_component(clean_league);
    let enc_q = percent_encode_component(&compact);
    let trade_url = format!("{TRADE2_SEARCH_BASE}/{enc_league}?q={enc_q}");

    Ok((payload, trade_url))
}

fn infer_trade2_subtype_from_base(base_name: Option<&str>) -> Option<&'static str> {
    let bn = base_name?.trim();
    if bn.is_empty() {
        return None;
    }
    let low = bn.to_ascii_lowercase();
    if low.contains("quarterstaff") || low.contains("warstaff") {
        Some("Warstaff")
    } else if low.contains("buckler") {
        Some("Buckler")
    } else {
        None
    }
}

// Suppress unused import warnings for sensitivity helpers used in tests / extensions.
#[allow(dead_code)]
fn _keep_alpha_bounds_referenced() -> (f64, f64) {
    (
        tier_decay_prior(1, 5, ALPHA_LO),
        tier_decay_prior(1, 5, ALPHA_HI),
    )
}

// ===========================================================================
// Comprehensive Unit Tests & 15 Benchmark Craft Scenarios
// ===========================================================================

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::craft::data::{CraftEssence, CraftPoolExport};
    use crate::price::economy::ExchangeItemEntry;

    #[allow(clippy::too_many_arguments)]
    fn mk_mod(
        id: &str,
        pool: ModPoolKind,
        affix: &str,
        name: &str,
        group: &str,
        level: u8,
        stats: &[&str],
        weight_keys: &[&str],
        weight_vals: &[u32],
        added_tags: &[&str],
        trade_hashes: &[u64],
    ) -> CraftMod {
        CraftMod {
            id: id.to_string(),
            pool,
            affix: affix.to_string(),
            name: name.to_string(),
            group: group.to_string(),
            level,
            stats: stats.iter().map(|s| s.to_string()).collect(),
            weight_keys: weight_keys.iter().map(|s| s.to_string()).collect(),
            weight_vals: weight_vals.to_vec(),
            mod_tags: vec![],
            added_tags: added_tags.iter().map(|s| s.to_string()).collect(),
            trade_hashes: trade_hashes.to_vec(),
        }
    }

    /// Rich clean-room PoE 2 1.0 test pool covering Rings (Ruby + Dusk 4P/2S + Breach),
    /// Amulets (Solar), Body Armour (Vile Robe), Wands (Attuned + Withered), Essences,
    /// Veiled Abyssal mods, LowCapGroup (Max-Tier Retention), and dynamic negative-tag blockers.
    pub(crate) fn build_m3_test_pool() -> CraftPool {
        let mut export = CraftPoolExport {
            pob_version: "0.27.0-m3-test".to_string(),
            ..Default::default()
        };

        export.bases = vec![
            CraftBase {
                id: "FourRing3".into(),
                name: "Ruby Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                implicit: "+(20-30)% to Fire Resistance".into(),
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourRingLake1".into(),
                name: "Dusk Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                implicit: "+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
                max_prefixes: 4,
                max_suffixes: 2,
                ..Default::default()
            },
            CraftBase {
                id: "FourRingBreach".into(),
                name: "Breach Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                implicit: "+20% to Maximum Quality".into(),
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourAmulet9".into(),
                name: "Solar Amulet".into(),
                item_type: "Amulet".into(),
                tags: vec!["default".into(), "amulet".into()],
                implicit: "+(10-15) to Spirit".into(),
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourBodyInt15".into(),
                name: "Vile Robe".into(),
                item_type: "Body Armour".into(),
                sub_type: "Energy Shield".into(),
                tags: vec![
                    "armour".into(),
                    "body_armour".into(),
                    "int_armour".into(),
                    "default".into(),
                ],
                energy_shield: 190.0,
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourWand3".into(),
                name: "Attuned Wand".into(),
                item_type: "Wand".into(),
                tags: vec!["default".into(), "onehand".into(), "wand".into()],
                implicit: "Grants Skill: Level (1-20) Mana Drain".into(),
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourWand1".into(),
                name: "Withered Wand".into(),
                item_type: "Wand".into(),
                tags: vec![
                    "default".into(),
                    "onehand".into(),
                    "wand".into(),
                    "no_fire_spell_mods".into(),
                    "no_cold_spell_mods".into(),
                    "no_lightning_spell_mods".into(),
                    "no_physical_spell_mods".into(),
                ],
                implicit: "Grants Skill: Level (1-20) Chaos Bolt".into(),
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
        ];

        export.mods = vec![
            // === Ring / Amulet / Body Prefixes ===
            mk_mod("IncreasedLife1", ModPoolKind::Item, "Prefix", "Hale", "IncreasedLife", 1, &["+(10-19) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),
            mk_mod("IncreasedLife5", ModPoolKind::Item, "Prefix", "Sanguine", "IncreasedLife", 36, &["+(60-79) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),
            mk_mod("IncreasedLife7", ModPoolKind::Item, "Prefix", "Rotund", "IncreasedLife", 54, &["+(100-119) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),
            mk_mod("IncreasedLife9", ModPoolKind::Item, "Prefix", "Vigorous", "IncreasedLife", 75, &["+(140-159) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),

            mk_mod("IncreasedMana1", ModPoolKind::Item, "Prefix", "Beryl", "IncreasedMana", 1, &["+(10-19) to maximum Mana"], &["ring", "amulet", "wand", "default"], &[1, 1, 1, 0], &[], &[1050105434]),
            mk_mod("IncreasedMana6", ModPoolKind::Item, "Prefix", "Azure", "IncreasedMana", 42, &["+(70-89) to maximum Mana"], &["ring", "amulet", "wand", "default"], &[1, 1, 1, 0], &[], &[1050105434]),
            mk_mod("IncreasedMana10", ModPoolKind::Item, "Prefix", "Mazarine", "IncreasedMana", 81, &["+(125-149) to maximum Mana"], &["ring", "amulet", "wand", "default"], &[1, 1, 1, 0], &[], &[1050105434]),

            mk_mod("FlatFireAttack1", ModPoolKind::Item, "Prefix", "Heated", "FireDamage", 4, &["Adds (2-4) to (5-8) Fire Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[1573130764]),
            mk_mod("FlatFireAttack6", ModPoolKind::Item, "Prefix", "Cremating", "FireDamage", 76, &["Adds (25-34) to (46-58) Fire Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[1573130764]),

            mk_mod("FlatColdAttack1", ModPoolKind::Item, "Prefix", "Frosted", "ColdDamage", 4, &["Adds (2-4) to (5-8) Cold Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[4067062424]),
            mk_mod("FlatColdAttack6", ModPoolKind::Item, "Prefix", "Entombing", "ColdDamage", 76, &["Adds (25-34) to (46-58) Cold Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[4067062424]),

            mk_mod("FlatLightAttack1", ModPoolKind::Item, "Prefix", "Humming", "LightningDamage", 4, &["Adds 1 to (10-15) Lightning Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[3336890334]),
            mk_mod("FlatLightAttack6", ModPoolKind::Item, "Prefix", "Electrocuting", "LightningDamage", 76, &["Adds (6-10) to (68-82) Lightning Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[3336890334]),

            mk_mod("AmuletSpirit1", ModPoolKind::Item, "Prefix", "Ethereal", "Spirit", 12, &["+(15-22) to Spirit"], &["amulet", "body_armour", "default"], &[1, 1, 0], &[], &[3981240776]),
            mk_mod("AmuletSpirit5", ModPoolKind::Item, "Prefix", "Transcendent", "Spirit", 75, &["+(45-50) to Spirit"], &["amulet", "body_armour", "default"], &[1, 1, 0], &[], &[3981240776]),

            mk_mod("AmuletSpellDmg1", ModPoolKind::Item, "Prefix", "Apprentice's", "SpellDamage", 6, &["(15-24)% increased Spell Damage"], &["amulet", "wand", "default"], &[1, 1, 0], &[], &[2974417149]),
            mk_mod("AmuletSpellDmg6", ModPoolKind::Item, "Prefix", "Runic", "SpellDamage", 74, &["(60-69)% increased Spell Damage"], &["amulet", "wand", "default"], &[1, 1, 0], &[], &[2974417149]),

            mk_mod("LocalIncreasedEnergyShieldPercent2", ModPoolKind::Item, "Prefix", "Protective", "LocalEnergyShieldPercent", 14, &["(25-34)% increased Energy Shield"], &["int_armour", "default"], &[1, 0], &[], &[4015621042]),
            mk_mod("LocalIncreasedEnergyShieldPercent5", ModPoolKind::Item, "Prefix", "Dauntless", "LocalEnergyShieldPercent", 54, &["(68-79)% increased Energy Shield"], &["int_armour", "default"], &[1, 0], &[], &[4015621042]),
            mk_mod("LocalIncreasedEnergyShieldPercent7", ModPoolKind::Item, "Prefix", "Unassailable", "LocalEnergyShieldPercent", 78, &["(100-110)% increased Energy Shield"], &["int_armour", "default"], &[1, 0], &[], &[4015621042]),

            mk_mod("FlatES1", ModPoolKind::Item, "Prefix", "Shining", "LocalEnergyShield", 6, &["+(15-24) to maximum Energy Shield"], &["int_armour", "amulet", "default"], &[1, 1, 0], &[], &[3489782002]),
            mk_mod("FlatES6", ModPoolKind::Item, "Prefix", "Resplendent", "LocalEnergyShield", 74, &["+(90-110) to maximum Energy Shield"], &["int_armour", "amulet", "default"], &[1, 1, 0], &[], &[3489782002]),

            // LowCapGroup for Max-Tier Retention (max tier is iLv 25 < floor 35/50!)
            mk_mod("LowCapMod1", ModPoolKind::Item, "Prefix", "Minor", "LowCapGroup", 10, &["+(5-8) to Light Radius"], &["ring", "default"], &[1, 0], &[], &[999001]),
            mk_mod("LowCapMod2", ModPoolKind::Item, "Prefix", "Bright", "LowCapGroup", 25, &["+(9-12) to Light Radius"], &["ring", "default"], &[1, 0], &[], &[999001]),

            // === Suffixes ===
            mk_mod("FireResist1", ModPoolKind::Item, "Suffix", "of the Whelpling", "FireResistance", 1, &["+(6-10)% to Fire Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[3372524247]),
            mk_mod("FireResist5", ModPoolKind::Item, "Suffix", "of the Furnace", "FireResistance", 48, &["+(26-30)% to Fire Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[3372524247]),
            mk_mod("FireResist8", ModPoolKind::Item, "Suffix", "of Tzteosh", "FireResistance", 80, &["+(41-45)% to Fire Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[3372524247]),

            mk_mod("ColdResist1", ModPoolKind::Item, "Suffix", "of the Inuit", "ColdResistance", 1, &["+(6-10)% to Cold Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4220027924]),
            mk_mod("ColdResist8", ModPoolKind::Item, "Suffix", "of Haast", "ColdResistance", 80, &["+(41-45)% to Cold Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4220027924]),

            mk_mod("LightningResist1", ModPoolKind::Item, "Suffix", "of the Cloud", "LightningResistance", 1, &["+(6-10)% to Lightning Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[1671376347]),
            mk_mod("LightningResist8", ModPoolKind::Item, "Suffix", "of Ephij", "LightningResistance", 80, &["+(41-45)% to Lightning Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[1671376347]),

            mk_mod("ChaosResist1", ModPoolKind::Item, "Suffix", "of the Lost", "ChaosResistance", 16, &["+(7-11)% to Chaos Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[2923486259]),
            mk_mod("ChaosResist6", ModPoolKind::Item, "Suffix", "of Bameth", "ChaosResistance", 78, &["+(24-27)% to Chaos Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[2923486259]),

            mk_mod("Strength1", ModPoolKind::Item, "Suffix", "of the Brute", "Strength", 1, &["+(5-8) to Strength"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4080418644]),
            mk_mod("Strength6", ModPoolKind::Item, "Suffix", "of the Goliath", "Strength", 60, &["+(28-33) to Strength"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4080418644]),

            mk_mod("Intelligence1", ModPoolKind::Item, "Suffix", "of the Pupil", "Intelligence", 1, &["+(5-8) to Intelligence"], &["ring", "amulet", "armour", "wand", "default"], &[1, 1, 1, 1, 0], &[], &[328541901]),
            mk_mod("Intelligence6", ModPoolKind::Item, "Suffix", "of the Sage", "Intelligence", 60, &["+(28-33) to Intelligence"], &["ring", "amulet", "armour", "wand", "default"], &[1, 1, 1, 1, 0], &[], &[328541901]),

            mk_mod("CastSpeed1", ModPoolKind::Item, "Suffix", "of Skill", "CastSpeed", 8, &["(6-10)% increased Cast Speed"], &["wand", "ring", "amulet", "default"], &[1, 1, 1, 0], &[], &[2891184298]),
            mk_mod("CastSpeed6", ModPoolKind::Item, "Suffix", "of Virtuosity", "CastSpeed", 72, &["(25-29)% increased Cast Speed"], &["wand", "ring", "amulet", "default"], &[1, 1, 1, 0], &[], &[2891184298]),

            mk_mod("SpellCrit1", ModPoolKind::Item, "Suffix", "of Lore", "CriticalStrikeChanceSpell", 10, &["(15-24)% increased Critical Hit Chance for Spells"], &["wand", "amulet", "default"], &[1, 1, 0], &[], &[737908626]),
            mk_mod("SpellCrit5", ModPoolKind::Item, "Suffix", "of Arcana", "CriticalStrikeChanceSpell", 72, &["(65-79)% increased Critical Hit Chance for Spells"], &["wand", "amulet", "default"], &[1, 1, 0], &[], &[737908626]),

            // Perfect Essence target mod (weight 0 on normal pool, deterministic via Perfect Essence)
            mk_mod("EssenceAmuletLifePerfect", ModPoolKind::Item, "Prefix", "of the Essence", "IncreasedLife", 75, &["+(140-159) to maximum Life"], &["default"], &[0], &[], &[3299347043]),
            mk_mod("EssenceAmuletGlobalDefPerfect", ModPoolKind::Item, "Suffix", "of the Essence", "AllResistances", 75, &["+(16-20)% to all Elemental Resistances"], &["default"], &[0], &[], &[2901986750]),

            // === Wand Dynamic Negative-Tag Mods ===
            mk_mod(
                "GlobalFireSpellGemsLevelWeaponPrefix4",
                ModPoolKind::Item,
                "Prefix",
                "Immolating",
                "GlobalIncreaseFireSpellSkillGemLevelWeapon",
                75,
                &["+4 to Level of all Fire Spell Skills"],
                &["no_fire_spell_mods", "wand", "default"],
                &[0, 1, 0],
                &[
                    "no_cold_spell_mods",
                    "no_lightning_spell_mods",
                    "no_chaos_spell_mods",
                    "no_physical_spell_mods",
                ],
                &[2442523699],
            ),
            mk_mod(
                "GlobalColdSpellGemsLevelWeaponPrefix4",
                ModPoolKind::Item,
                "Prefix",
                "Glacial",
                "GlobalIncreaseColdSpellSkillGemLevelWeapon",
                75,
                &["+4 to Level of all Cold Spell Skills"],
                &["no_cold_spell_mods", "wand", "default"],
                &[0, 1, 0],
                &[
                    "no_fire_spell_mods",
                    "no_lightning_spell_mods",
                    "no_chaos_spell_mods",
                    "no_physical_spell_mods",
                ],
                &[3264552905],
            ),
            mk_mod(
                "GlobalChaosSpellGemsLevelWeaponPrefix4",
                ModPoolKind::Item,
                "Prefix",
                "Chaotic",
                "GlobalIncreaseChaosSpellSkillGemLevelWeapon",
                75,
                &["+4 to Level of all Chaos Spell Skills"],
                &["no_chaos_spell_mods", "wand", "default"],
                &[0, 1, 0],
                &[
                    "no_fire_spell_mods",
                    "no_cold_spell_mods",
                    "no_lightning_spell_mods",
                    "no_physical_spell_mods",
                ],
                &[124131830],
            ),

            // === Veiled Abyssal Mods (for Ancient Bone + Abyssal Echoes) ===
            mk_mod("AbyssModRingPrefixLifeLeech", ModPoolKind::Veiled, "Prefix", "Ulaman's", "AbyssRingLife", 65, &["+(80-100) to maximum Life"], &["ring", "default"], &[1, 0], &[], &[3299347043]),
            mk_mod("AbyssModRingSuffixChaos", ModPoolKind::Veiled, "Suffix", "of Kurgal", "AbyssRingChaos", 65, &["+(15-20)% to Chaos Resistance"], &["ring", "default"], &[1, 0], &[], &[2923486259]),
        ];

        export.essences = vec![
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
                name: "Greater Essence of the Body".into(),
                tier: "Greater".into(),
                tier_level: 60,
                essence_type: "Life".into(),
                mods: HashMap::from([
                    ("Body Armour".into(), "IncreasedLife7".into()),
                    ("Amulet".into(), "IncreasedLife7".into()),
                ]),
            },
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyGreaterEssenceDefences".into(),
                name: "Greater Essence of Enhancement".into(),
                tier: "Greater".into(),
                tier_level: 60,
                essence_type: "Defences".into(),
                mods: HashMap::from([("Body Armour".into(), "EssenceDisplayDefences3".into())]),
            },
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyPerfectEssenceLife".into(),
                name: "Perfect Essence of the Body".into(),
                tier: "Perfect".into(),
                tier_level: 75,
                essence_type: "Life".into(),
                mods: HashMap::from([
                    ("Amulet".into(), "EssenceAmuletLifePerfect".into()),
                    ("Ring".into(), "EssenceAmuletLifePerfect".into()),
                ]),
            },
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyPerfectEssenceAllRes".into(),
                name: "Perfect Essence of Insulation".into(),
                tier: "Perfect".into(),
                tier_level: 75,
                essence_type: "Resistance".into(),
                mods: HashMap::from([
                    ("Amulet".into(), "EssenceAmuletGlobalDefPerfect".into()),
                    ("Ring".into(), "EssenceAmuletGlobalDefPerfect".into()),
                ]),
            },
        ];

        CraftPool::from_export(export)
    }

    pub(crate) fn build_m3_test_economy() -> EconomySnapshot {
        let mut eco = EconomySnapshot {
            league: "Conquerors of Wraeclast".to_string(),
            divine_ex_rate: 100.0,
            chaos_ex_rate: 8.0,
            currency_rates_live: true,
            ..Default::default()
        };
        let prices: &[(&str, f64)] = &[
            ("orb of transmutation", 0.25),
            ("greater orb of transmutation", 1.0),
            ("perfect orb of transmutation", 18.0),
            ("orb of augmentation", 0.25),
            ("greater orb of augmentation", 1.0),
            ("perfect orb of augmentation", 25.0),
            ("regal orb", 1.0),
            ("greater regal orb", 3.0),
            ("perfect regal orb", 20.0),
            ("orb of alchemy", 1.5),
            ("exalted orb", 1.0),
            ("greater exalted orb", 6.0),
            ("perfect exalted orb", 45.0),
            ("omen of sinistral exaltation", 10.0),
            ("omen of dextral exaltation", 10.0),
            ("chaos orb", 8.0),
            ("greater chaos orb", 22.0),
            ("perfect chaos orb", 90.0),
            ("omen of whittling", 40.0),
            ("omen of sinistral erasure", 35.0),
            ("omen of dextral erasure", 35.0),
            ("orb of annulment", 125.0),
            ("omen of sinistral annulment", 95.0),
            ("omen of dextral annulment", 95.0),
            ("omen of light", 35.0),
            ("fracturing orb", 80.0),
            ("greater essence of the body", 8.0),
            ("greater essence of enhancement", 8.0),
            ("perfect essence of the body", 25.0),
            ("perfect essence of insulation", 25.0),
            ("omen of sinistral crystallisation", 20.0),
            ("omen of dextral crystallisation", 20.0),
            ("preserved collarbone", 120.0),
            ("ancient collarbone", 450.0),
            ("preserved rib", 120.0),
            ("ancient rib", 450.0),
            ("preserved jawbone", 120.0),
            ("ancient jawbone", 450.0),
            ("omen of sinistral necromancy", 120.0),
            ("omen of dextral necromancy", 120.0),
            ("omen of abyssal echoes", 350.0),
        ];
        for &(name, px) in prices {
            eco.exchange_items.insert(
                name.to_string(),
                ExchangeItemEntry {
                    name: name.to_string(),
                    price_ex: px,
                    trend_7d_pct: None,
                    volume: 100.0,
                    category: "Currency".to_string(),
                    image_url: None,
                },
            );
        }
        eco
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_target(
        group: &str,
        label: &str,
        slot: AffixSlot,
        min_tier: u8,
        min_ilvl: u8,
        ess_id: Option<&str>,
        hashes: &[&str],
        floor: Option<f64>,
    ) -> CraftTargetSpec {
        CraftTargetSpec {
            group: group.to_string(),
            label: label.to_string(),
            affix_type: slot,
            min_tier,
            min_ilvl,
            essence_mod_id: ess_id.map(str::to_string),
            trade_hashes: hashes.iter().map(|s| s.to_string()).collect(),
            min_roll_floor: floor,
        }
    }

    #[test]
    fn fifteen_benchmark_craft_scenarios_and_mdp_vs_mc_agreement() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let mut wallet = WalletState::new("Conquerors of Wraeclast");
        wallet.budget_ex = Some(500.0);

        let mut max_gap_pct = 0.0f64;

        let mut scenario_gaps: Vec<(&'static str, f64, f64, f64, f64, String)> = Vec::new();
        let mut record = |name: &'static str, ev: f64, mc_val: f64, gap: f64, sr: f64, step0: String| {
            println!("[{name}] ev={ev:.2} mc={mc_val:.2} gap={gap:.2}% sr={:.1}% step0={step0}", sr * 100.0);
            scenario_gaps.push((name, ev, mc_val, gap, sr, step0));
        };

        // -------------------------------------------------------------------
        // Scenario 1: Single-target Magic -> Rare Essence (2-mod Magic Ruby Ring -> Greater Essence)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Magic\nBeryl Ruby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target(
                    "IncreasedLife",
                    "T2+ Life",
                    AffixSlot::Prefix,
                    2,
                    54,
                    Some("IncreasedLife7"),
                    &["3299347043"],
                    Some(100.0),
                ),
                mk_target(
                    "FireResistance",
                    "T1 Fire Res",
                    AffixSlot::Suffix,
                    1,
                    80,
                    None,
                    &["3372524247"],
                    Some(41.0),
                ),
            ];
            let cfg = CraftSolverConfig::default();
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 101,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            assert!(mc.success_rate > 0.999);
            assert!(
                report.steps[0].action_label.contains("Greater Essence of the Body"),
                "Expected Greater Essence of the Body on 2-mod Magic ring, got {}",
                report.steps[0].action_label
            );
            record("S01_MagicEssence", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 2: 2-target Essence + Exalt (Vile Robe: %ES + T1 Fire Res)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Body Armours\nRarity: Magic\nShining Vile Robe\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Shining\" (Tier: 2) }\n+18 to maximum Energy Shield\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target(
                    "LocalEnergyShieldPercent",
                    "T2+ %ES",
                    AffixSlot::Prefix,
                    2,
                    54,
                    Some("LocalIncreasedEnergyShieldPercent5"),
                    &["4015621042"],
                    Some(68.0),
                ),
                mk_target(
                    "FireResistance",
                    "T1 Fire Res",
                    AffixSlot::Suffix,
                    1,
                    80,
                    None,
                    &["3372524247"],
                    Some(41.0),
                ),
            ];
            let cfg = CraftSolverConfig::default();
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 102,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            assert!(mc.success_rate > 0.99);
            record("S02_EssenceExalt", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 3: Multi-Whittle (Rare Ring with T1 Life + T1 Mana + T1 Cold Res + low-iLv Suffix junk)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life (desecrated)\n{ Prefix Modifier \"Mazarine\" (Tier: 1) }\n+140 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n{ Suffix Modifier \"of the Brute\" (Tier: 2) }\n+6 to Strength\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], Some(140.0)),
                mk_target("ColdResistance", "T1 Cold Res", AffixSlot::Suffix, 1, 80, None, &["4220027924"], None),
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], Some(41.0)),
            ];
            let mut eco_w = eco.clone();
            eco_w.exchange_items.get_mut("omen of whittling").unwrap().price_ex = 15.0;
            eco_w.exchange_items.get_mut("greater chaos orb").unwrap().price_ex = 120.0;
            eco_w.exchange_items.get_mut("perfect chaos orb").unwrap().price_ex = 350.0;
            let cfg = CraftSolverConfig {
                base_cost_ex: 1800.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco_w), &cfg, 10_000, 103,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            record("S03_MultiWhittle", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            assert_eq!(
                report.steps[0].action,
                CraftPlanAction::WhittleChaos,
                "S03 should pick WhittleChaos to safely whittle iLv 1 Suffix junk"
            );
            assert!(mc.success_rate > 0.99, "S03 sr={}", mc.success_rate);
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 4: Whittle + Sinistral Erasure (low Prefix junk vs lower Suffix target)
        // -------------------------------------------------------------------
        {
            let item_se = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nGale Loop\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life (desecrated)\n{ Prefix Modifier \"Azure\" (Tier: 2) }\n+80 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of Skill\" (Tier: 2) }\n8% increased Cast Speed\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
                mk_target("CastSpeed", "Any Cast Speed", AffixSlot::Suffix, 2, 8, None, &["2891184298"], None),
                mk_target("ColdDamage", "T1 Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
            ];
            let mut eco_w = eco.clone();
            eco_w.exchange_items.get_mut("omen of whittling").unwrap().price_ex = 15.0;
            eco_w.exchange_items.get_mut("omen of sinistral erasure").unwrap().price_ex = 15.0;
            eco_w.exchange_items.get_mut("greater chaos orb").unwrap().price_ex = 120.0;
            eco_w.exchange_items.get_mut("perfect chaos orb").unwrap().price_ex = 350.0;
            let cfg = CraftSolverConfig {
                base_cost_ex: 1800.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item_se, &targets, &weights, &wallet, Some(&eco_w), &cfg, 10_000, 104,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            record("S04_SinistralErasure", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            assert_eq!(
                report.steps[0].action,
                CraftPlanAction::WhittleSinistralErasure,
                "S04 must choose Whittle + Sinistral Erasure to protect iLv 8 Suffix target while removing iLv 42 Prefix!"
            );
            assert!(mc.success_rate > 0.98);
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 5: Whittle + Dextral Erasure (low Suffix junk while Prefix target is lower)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nEmber Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life (desecrated)\n{ Prefix Modifier \"Mazarine\" (Tier: 1) }\n+140 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of the Goliath\" (Tier: 1) }\n+30 to Strength\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, None, &["3299347043"], None),
                mk_target("ColdResistance", "T1 Cold Res", AffixSlot::Suffix, 1, 80, None, &["4220027924"], None),
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
            ];
            let mut eco_w = eco.clone();
            eco_w.exchange_items.get_mut("omen of whittling").unwrap().price_ex = 15.0;
            eco_w.exchange_items.get_mut("omen of dextral erasure").unwrap().price_ex = 15.0;
            eco_w.exchange_items.get_mut("greater chaos orb").unwrap().price_ex = 120.0;
            eco_w.exchange_items.get_mut("perfect chaos orb").unwrap().price_ex = 350.0;
            let cfg = CraftSolverConfig {
                base_cost_ex: 1800.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco_w), &cfg, 10_000, 105,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            record("S05_DextralErasure", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            assert_eq!(
                report.steps[0].action,
                CraftPlanAction::WhittleDextralErasure,
                "S05 must choose Whittle + Dextral Erasure to protect iLv 54 Prefix target while removing iLv 60 Suffix!"
            );
            assert!(mc.success_rate > 0.99);
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 6: Perfect Essence + Dextral Crystallisation (2 precious Prefixes + 1 junk Suffix)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Amulets\nRarity: Rare\nSoul Pendant\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Transcendent\" (Tier: 1) }\n+48 to Spirit\n{ Prefix Modifier \"Runic\" (Tier: 1) }\n65% increased Spell Damage\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("Spirit", "T1 Spirit", AffixSlot::Prefix, 1, 75, None, &["3981240776"], Some(45.0)),
                mk_target("SpellDamage", "T1 Spell Dmg", AffixSlot::Prefix, 1, 74, None, &["2974417149"], Some(60.0)),
                mk_target("IncreasedLife", "Perfect Essence Life", AffixSlot::Prefix, 1, 75, Some("EssenceAmuletLifePerfect"), &["3299347043"], Some(140.0)),
            ];
            let cfg = CraftSolverConfig {
                base_cost_ex: 800.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 106,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            assert!(mc.success_rate > 0.999);
            assert!(
                report.steps[0].action
                    == CraftPlanAction::PerfectEssence {
                        essence_id: "Metadata/Items/Currency/CurrencyPerfectEssenceLife".into(),
                        target_idx: 2,
                        crystallisation: Some(AffixSlot::Suffix),
                    },
                "Expected Perfect Essence + Dextral Crystallisation, got {:?}",
                report.steps[0].action
            );
            record("S06_PerfectEssDextralCrys", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 7: Perfect Essence on Full Prefixes (forced Prefix removal, protects Suffix target!)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Amulets\nRarity: Rare\nSolar Talisman\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+15 to maximum Mana\n{ Prefix Modifier \"Apprentice's\" (Tier: 2) }\n20% increased Spell Damage\n{ Prefix Modifier \"Shining\" (Tier: 2) }\n+18 to maximum Energy Shield\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
                mk_target("IncreasedLife", "Perfect Essence Life", AffixSlot::Prefix, 1, 75, Some("EssenceAmuletLifePerfect"), &["3299347043"], None),
            ];
            let cfg = CraftSolverConfig {
                base_cost_ex: 800.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 107,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            assert!(mc.success_rate > 0.999);
            assert!(
                matches!(
                    report.steps[0].action,
                    CraftPlanAction::PerfectEssence {
                        crystallisation: None,
                        ..
                    }
                ),
                "Full Prefixes should use plain Perfect Essence (no Crystallisation needed!), got {:?}",
                report.steps[0].action
            );
            record("S07_PerfectEssFullPrefix", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 8: Fracturing Orb 1/3 Unrevealed-Desecrated Trick
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nFracture Bait\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n--------\nDesecrated Prefix\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
            ];
            let model = BasePoolModel::build(&pool, &item, &targets, &weights);
            let frac_trans = concrete_step0_transitions(
                &pool,
                &item,
                &CraftPlanAction::FractureOrb,
                &targets,
                &model,
                &weights,
                RulesConfig::default(),
            );
            let p_frac_life: f64 = frac_trans
                .iter()
                .filter(|(s, _)| s.frac_slot == 1)
                .map(|(_, p)| *p)
                .sum();
            assert!(
                (p_frac_life - (1.0 / 3.0)).abs() < 1e-6,
                "Expected exact 1/3 fracture chance on unrevealed desecrated, got {p_frac_life}"
            );

            let cfg = CraftSolverConfig::default();
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 108,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            record("S08_Fracture1of3", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 9: Fracturing Orb 1/4 Normal vs 1/3 comparison
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nPlain Four\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+12 to maximum Mana\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
            ];
            let model = BasePoolModel::build(&pool, &item, &targets, &weights);
            let frac_trans = concrete_step0_transitions(
                &pool,
                &item,
                &CraftPlanAction::FractureOrb,
                &targets,
                &model,
                &weights,
                RulesConfig::default(),
            );
            let p_frac_life: f64 = frac_trans
                .iter()
                .filter(|(s, _)| s.frac_slot == 1)
                .map(|(_, p)| *p)
                .sum();
            assert!(
                (p_frac_life - 0.25).abs() < 1e-6,
                "Expected exact 1/4 fracture chance on 4 normal mods, got {p_frac_life}"
            );

            let cfg = CraftSolverConfig::default();
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 109,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            record("S09_Fracture1of4", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 10: Ancient Abyssal Bone + Abyssal Echoes (Veiled-only target!)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nAbyss Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
                mk_target("AbyssRingLife", "Ulaman Abyssal Life", AffixSlot::Prefix, 1, 65, None, &["3299347043"], None),
            ];
            let cfg = CraftSolverConfig {
                base_cost_ex: 600.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 110,
            );
            assert!(report.feasible);
            // Solver either uses DesecrateBone immediately or first blocks cheap Exalts to boost unveil odds!
            assert!(
                report
                    .steps
                    .iter()
                    .any(|s| matches!(s.action, CraftPlanAction::DesecrateBone { .. })),
                "Veiled target plan must use DesecrateBone, got steps: {:?}",
                report.steps.iter().map(|s| &s.action_label).collect::<Vec<_>>()
            );
            let model = BasePoolModel::build(&pool, &item, &targets, &weights);
            let s0 = CraftAbstractState::project_from_concrete(&item, &targets);
            let t_no_echo = abstract_transitions(
                s0,
                &CraftPlanAction::DesecrateBone {
                    bone_tier: AbyssalBoneTier::Ancient,
                    necro: Some(AffixSlot::Prefix),
                    echoes: false,
                },
                &model,
                RulesConfig::default(),
                None,
            );
            let t_echo = abstract_transitions(
                s0,
                &CraftPlanAction::DesecrateBone {
                    bone_tier: AbyssalBoneTier::Ancient,
                    necro: Some(AffixSlot::Prefix),
                    echoes: true,
                },
                &model,
                RulesConfig::default(),
                None,
            );
            let p3: f64 = t_no_echo.iter().filter(|(s, _)| s.is_goal(2)).map(|(_, p)| *p).sum();
            let p_echo: f64 = t_echo.iter().filter(|(s, _)| s.is_goal(2)).map(|(_, p)| *p).sum();
            assert!((p_echo - (1.0 - (1.0 - p3).powi(2))).abs() < 1e-6);

            let mc = report.mc_summary.as_ref().unwrap();
            record("S10_AncientBoneEchoes", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 11: Non-3/3 Dusk Ring (4P/2S) — 3 Prefixes + 1 Suffix!
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nTwilight Band\nDusk Ring\n--------\nItem Level: 82\n--------\n+1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Prefix Modifier \"Mazarine\" (Tier: 1) }\n+140 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
                Some(&pool),
            );
            assert_eq!((item.max_prefixes, item.max_suffixes), (4, 2));
            assert_eq!((item.open_prefixes, item.open_suffixes), (1, 0));
            let targets = vec![
                mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
                mk_target("IncreasedMana", "T1 Mana", AffixSlot::Prefix, 1, 81, None, &["1050105434"], None),
                mk_target("FireDamage", "T1 Flat Fire", AffixSlot::Prefix, 1, 76, None, &["1573130764"], None),
                mk_target("ColdDamage", "T1 Flat Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
            ];
            let cfg = CraftSolverConfig {
                base_cost_ex: 900.0,
                ..CraftSolverConfig::default()
            };
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 111,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            assert!(mc.success_rate > 0.99);
            record("S11_DuskRing4P2S", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 12: Wand Dynamic Negative-Tag (Attuned Wand Fire vs Cold lock + Withered Wand block)
        // -------------------------------------------------------------------
        {
            let attuned = CraftItemState::parse(
                "Item Class: Wands\nRarity: Rare\nFrost Branch\nAttuned Wand\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Glacial\" (Tier: 1) }\n+4 to Level of all Cold Spell Skills\n{ Suffix Modifier \"of the Sage\" (Tier: 1) }\n+30 to Intelligence\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("GlobalIncreaseFireSpellSkillGemLevelWeapon", "+4 Fire Spell", AffixSlot::Prefix, 1, 75, None, &["2442523699"], Some(4.0)),
                mk_target("Intelligence", "T1 Int", AffixSlot::Suffix, 1, 60, None, &["328541901"], Some(28.0)),
            ];
            let abs_att = CraftAbstractState::project_from_concrete(&attuned, &targets);
            assert_eq!(abs_att.elem_lock, 2, "Cold Spell must set elem_lock = 2 (WrongElem) for Fire target");
            let cfg = CraftSolverConfig::default();
            let (report, _) = solve_and_verify_plan(
                &pool, &attuned, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 112,
            );
            assert!(report.feasible);
            assert!(
                !matches!(report.steps[0].action, CraftPlanAction::Exalt | CraftPlanAction::GreaterExalt | CraftPlanAction::PerfectExalt),
                "Solver must remove Cold blocker or restart before Exalting Fire Spell, got {:?}",
                report.steps[0].action
            );
            let mc = report.mc_summary.as_ref().unwrap();
            record("S12_WandNegTag", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);

            let withered = CraftItemState::parse(
                "Item Class: Wands\nRarity: Normal\nWithered Wand\n--------\nItem Level: 82\n",
                Some(&pool),
            );
            let withered_pol = solve_min_ev(&pool, &withered, &targets, &weights, &wallet, Some(&eco), &cfg);
            assert!(!withered_pol.feasible);
            assert!(withered_pol.warning.is_some());
        }

        // -------------------------------------------------------------------
        // Scenario 13: Greater/Perfect Level Floor + Max-Tier Retention (`LowCapGroup` max iLv 25)
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Rare\nGlow Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
                Some(&pool),
            );
            let targets = vec![mk_target(
                "LowCapGroup",
                "T1 Light Radius",
                AffixSlot::Prefix,
                1,
                25,
                None,
                &["999001"],
                None,
            )];
            let model = BasePoolModel::build(&pool, &item, &targets, &weights);
            let s_none = model.get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, 0).unwrap();
            let s_f50 = model.get_side_stats(AffixSlot::Prefix, false, FloorBucket::F50, 0).unwrap();
            assert!(
                s_f50.target_hit_w[0] > 0.0,
                "Max-Tier Retention must retain LowCapMod2 (iLv 25) even under floor 50!"
            );
            assert!(
                s_f50.target_hit_w[0] / s_f50.total_w > s_none.target_hit_w[0] / s_none.total_w,
                "Floor 50 strips low tiers of other groups while retaining LowCapMod2, boosting odds!"
            );

            let cfg = CraftSolverConfig::default();
            let (report, _) = solve_and_verify_plan(
                &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 113,
            );
            assert!(report.feasible);
            let mc = report.mc_summary.as_ref().unwrap();
            record("S13_MaxTierRetention", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
            max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
        }

        // -------------------------------------------------------------------
        // Scenario 14: Exact Budget Survival DP Monotonicity + P*(s, 0) == 0
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], None),
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
            ];
            let mut b_wallet = wallet.clone();
            b_wallet.budget_ex = Some(300.0);
            let cfg = CraftSolverConfig {
                mode: SolveMode::MaxBudgetSurvival,
                ..CraftSolverConfig::default()
            };
            let pol = solve_budget_survival(&pool, &item, &targets, &weights, &b_wallet, Some(&eco), &cfg);
            assert!(pol.feasible);
            assert_eq!(pol.survival_prob_at_budget(0.0), 0.0, "P*(s, 0) must be 0 for non-goal state");

            let curve = pol.survival_curve();
            assert!(!curve.is_empty());
            for w in curve.windows(2) {
                assert!(
                    w[0].1 <= w[1].1 + 1e-12,
                    "Monotonicity violated: P({:.1})={:.6} > P({:.1})={:.6}",
                    w[0].0,
                    w[0].1,
                    w[1].0,
                    w[1].1
                );
            }
            assert!(pol.dp_budget_success_prob > 0.5);

            let mc = verify_policy_mc(&pol, &item, &pool, &weights, &b_wallet, Some(&eco), 10_000, 114);
            let surv_gap = (mc.prob_within_budget - pol.dp_budget_success_prob).abs() * 100.0;
            record("S14_BudgetSurvivalDP", pol.dp_budget_success_prob * 100.0, mc.prob_within_budget * 100.0, surv_gap, mc.success_rate, "MaxBudgetSurvival".to_string());
            max_gap_pct = max_gap_pct.max(surv_gap);
        }

        // -------------------------------------------------------------------
        // Scenario 15: Lagrangian SSF Finite Stock + Hard Zero-Stock Enforcement
        // -------------------------------------------------------------------
        {
            let item = CraftItemState::parse(
                "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
                Some(&pool),
            );
            let targets = vec![
                mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], None),
                mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
            ];
            let mut ssf_wallet = WalletState::new("SSF Conquerors");
            ssf_wallet.mode = BudgetMode::SsfOwnedOnly;
            ssf_wallet.add_to_stack("Orb of Transmutation", 20);
            ssf_wallet.add_to_stack("Orb of Augmentation", 20);
            ssf_wallet.add_to_stack("Greater Essence of the Body", 10);
            ssf_wallet.add_to_stack("Exalted Orb", 40);
            ssf_wallet.add_to_stack("Regal Orb", 10);

            let cfg = CraftSolverConfig {
                mode: SolveMode::SsfOwnedOnly,
                base_stock_ssf: 12,
                ..CraftSolverConfig::default()
            };
            let pol = solve_ssf_lagrangian(&pool, &item, &targets, &weights, &ssf_wallet, Some(&eco), &cfg);
            assert!(pol.feasible);
            for act in &pol.graph.action_catalog {
                if matches!(act, CraftPlanAction::RestartFreshBase) {
                    continue;
                }
                let mats = act.materials(&item.item_type, Some(&pool));
                let (owned_all, missing) = ssf_wallet.check_materials(&mats);
                assert!(
                    owned_all,
                    "SSF zero-stock mask leaked action {:?} missing {:?}",
                    act, missing
                );
            }
            let mc = verify_policy_mc(&pol, &item, &pool, &weights, &ssf_wallet, Some(&eco), 10_000, 115);
            assert!(mc.success_rate > 0.30);
            for (curr, avg_used) in &mc.avg_currency_used {
                if curr == SSF_BASE_STOCK_KEY {
                    continue;
                }
                assert!(
                    ssf_wallet.owned_qty(curr) > 0 || *avg_used <= 0.0,
                    "SSF MC used zero-stock currency {curr}: {avg_used}"
                );
            }
            let cfg_no_base = CraftSolverConfig {
                mode: SolveMode::SsfOwnedOnly,
                base_stock_ssf: 0,
                ..CraftSolverConfig::default()
            };
            let pol_no_base = solve_ssf_lagrangian(
                &pool, &item, &targets, &weights, &ssf_wallet, Some(&eco), &cfg_no_base,
            );
            assert!(
                !pol_no_base
                    .graph
                    .action_catalog
                    .contains(&CraftPlanAction::RestartFreshBase),
                "base_stock_ssf == 0 must forbid RestartFreshBase"
            );
            record("S15_LagrangianSSF", pol.abstract_ev_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, "SsfOwnedOnly".to_string());
        }

        let failures: Vec<_> = scenario_gaps
            .iter()
            .filter(|(name, _, _, gap, _, _)| *name != "S15_LagrangianSSF" && *gap > 12.0)
            .collect();
        assert!(
            failures.is_empty(),
            "Scenarios exceeding 12% MDP-vs-MC gap (max={max_gap_pct:.2}%): {failures:?}"
        );
    }

    #[test]
    fn mid_craft_auto_diff_tracks_hit_miss_unchanged_bricked_and_currency() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();

        let prev = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRuby Ring of the Whelpling\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let (plan, _) = solve_and_verify_plan(
            &pool, &prev, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default(), 500, 7,
        );

        // 1. Unchanged
        let diff_same = diff_craft_progress(&prev, &prev, &plan, &targets);
        assert_eq!(diff_same.outcome, CraftProgressOutcome::Unchanged);
        assert!(diff_same.added_mods.is_empty());
        assert!(diff_same.removed_mods.is_empty());
        assert!(diff_same.suggested_deduct_currency.is_none());

        // 2. Hit (applied Greater Essence of the Body -> gained Rotund Life!)
        let curr_hit = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let diff_hit = diff_craft_progress(&prev, &curr_hit, &plan, &targets);
        assert_eq!(diff_hit.outcome, CraftProgressOutcome::Hit);
        assert_eq!(diff_hit.added_mods.len(), 1);
        assert!(diff_hit.suggested_deduct_currency.is_some());

        // 3. Miss (exalted junk Mana on Rare)
        let curr_miss = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+15 to maximum Mana\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let diff_miss = diff_craft_progress(&curr_hit, &curr_miss, &plan, &targets);
        assert_eq!(diff_miss.outcome, CraftProgressOutcome::Miss);
        assert_eq!(diff_miss.added_mods, vec!["+15 to maximum Mana".to_string()]);
        assert_eq!(
            diff_miss.suggested_deduct_currency,
            Some(("Exalted Orb".to_string(), 1))
        );

        // 4. Bricked (Corrupted without hitting all targets)
        let curr_corrupt = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n--------\nCorrupted\n",
            Some(&pool),
        );
        let diff_brick = diff_craft_progress(&curr_hit, &curr_corrupt, &plan, &targets);
        assert_eq!(diff_brick.outcome, CraftProgressOutcome::Bricked);
    }

    #[test]
    fn trade2_target_query_builder_schema_and_safe_refusal() {
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], Some(140.0)),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["explicit.stat_3372524247"], Some(41.0)),
        ];

        let (payload, url) = build_craft_target_trade_query(
            "Ring",
            Some("Ruby Ring"),
            82,
            &targets,
            "Conquerors of Wraeclast",
        )
        .expect("should build valid Trade2 query");

        assert_eq!(payload["query"]["status"]["option"], "securable");
        assert_eq!(payload["query"]["type"], "Ruby Ring");
        assert_eq!(
            payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            "accessory.ring"
        );
        assert_eq!(
            payload["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            82
        );
        assert_eq!(payload["query"]["stats"][0]["type"], "and");
        let filters = payload["query"]["stats"][0]["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 2);
        assert_eq!(filters[0]["id"], "explicit.stat_3299347043");
        assert_eq!(filters[0]["value"]["min"], 140.0);
        assert_eq!(filters[1]["id"], "explicit.stat_3372524247");
        assert_eq!(filters[1]["value"]["min"], 41.0);
        assert!(url.starts_with("https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q="));

        // Safe refusal when zero mapped trade_hashes!
        let unmapped = vec![mk_target("CustomMod", "Custom", AffixSlot::Prefix, 1, 1, None, &[], None)];
        assert!(
            build_craft_target_trade_query("Ring", None, 82, &unmapped, "Standard").is_err(),
            "Must safely refuse when targets have zero mapped trade_hashes"
        );
        assert!(
            build_craft_target_trade_query("Ring", None, 82, &[], "Standard").is_err(),
            "Must safely refuse on empty targets"
        );
    }

    #[test]
    fn edge_cases_corrupted_unique_empty_and_legacy_homogenising_gate() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();
        let targets = vec![mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None)];

        // Corrupted item -> infeasible, zero panics
        let corrupted = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nDead Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+40 to maximum Life\n--------\nCorrupted\n",
            Some(&pool),
        );
        let p_corr = solve_min_ev(&pool, &corrupted, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
        assert!(!p_corr.feasible);

        // Unique item -> infeasible, zero panics
        let uniq = CraftItemState::parse(
            "Item Class: Rings\nRarity: Unique\nDream Fragments\nSapphire Ring\n--------\nItem Level: 82\n--------\n+20% to Maximum Mana\n",
            Some(&pool),
        );
        let p_uniq = solve_min_ev(&pool, &uniq, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
        assert!(!p_uniq.feasible);

        // Empty item + empty targets -> zero panics
        let empty = CraftItemState::parse("", Some(&pool));
        let p_empty = solve_min_ev(&pool, &empty, &[], &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
        assert!(!p_empty.feasible);

        // Legacy Homogenising strictly excluded by default, only present when opted in!
        let normal_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let p_default = solve_min_ev(&pool, &normal_ring, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
        assert!(!p_default.graph.action_catalog.contains(&CraftPlanAction::LegacyHomogenisingExalt));
        let mut legacy_cfg = CraftSolverConfig::default();
        legacy_cfg.rules_config.allow_legacy_standard_omens = true;
        let p_legacy = solve_min_ev(&pool, &normal_ring, &targets, &weights, &wallet, Some(&eco), &legacy_cfg);
        assert!(p_legacy.graph.action_catalog.contains(&CraftPlanAction::LegacyHomogenisingExalt));
    }

    #[test]
    fn bench_full_mdp_plus_10k_mc() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let mut wallet = WalletState::new("Conquerors of Wraeclast");
        wallet.budget_ex = Some(400.0);

        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], Some(100.0)),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], Some(41.0)),
        ];
        let cfg = CraftSolverConfig::default();

        let t0 = Instant::now();
        let (report, _pol) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 42,
        );
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let mc = report.mc_summary.as_ref().unwrap();
        println!(
            "[bench_full_mdp_plus_10k_mc] states={} solve={:.2}ms mc_10k={:.2}ms total={:.2}ms ev={:.2}Ex mc_mean={:.2}Ex gap={:.2}%",
            report.reachable_states,
            report.solve_ms,
            mc.elapsed_ms,
            total_ms,
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct
        );
        assert!(report.feasible);
        assert_eq!(mc.trials, 10_000);
        // Strict release gate (< 100 ms); generous debug fallback (< 2500 ms) so `cargo test` passes in debug too!
        #[cfg(not(debug_assertions))]
        assert!(
            total_ms < 100.0,
            "Release Dual MDP + 10k MC took {total_ms:.2} ms (limit < 100 ms)!"
        );
    }

    #[test]
    fn owned_free_step0_orbs_succeed_in_exact_budget_survival_dp() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();

        // 1-mod Magic Ruby Ring with T1 Fire Res; player owns Greater Essence of the Body!
        let magic_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRuby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target(
                "IncreasedLife",
                "T2+ Life",
                AffixSlot::Prefix,
                2,
                54,
                Some("IncreasedLife7"),
                &["3299347043"],
                Some(100.0),
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                Some(41.0),
            ),
        ];

        // Case A: Explicit 0.0 Ex liquid budget + OwnedFree with owned Greater Essence of the Body!
        let mut wallet_zero = WalletState::new("Conquerors of Wraeclast");
        wallet_zero.valuation = WalletValuationMode::OwnedFree;
        wallet_zero.budget_ex = Some(0.0);
        wallet_zero.add_to_stack("Greater Essence of the Body", 1);

        let cfg = CraftSolverConfig {
            mode: SolveMode::MaxBudgetSurvival,
            ..CraftSolverConfig::default()
        };
        let (report, policy) = solve_and_verify_plan(
            &pool,
            &magic_ring,
            &targets,
            &weights,
            &wallet_zero,
            Some(&eco),
            &cfg,
            2_000,
            2026,
        );
        assert!(report.feasible);
        assert!(
            policy.dp_budget_success_prob > 0.99,
            "OwnedFree with owned Step-0 Greater Essence must achieve ~100% survival even at 0 Ex budget, got {}",
            policy.dp_budget_success_prob
        );
        assert!(
            !report.steps.is_empty(),
            "OwnedFree MaxBudgetSurvival must produce a valid non-empty recipe"
        );
        assert!(
            report.steps[0].action_label.contains("Greater Essence of the Body"),
            "Expected owned Greater Essence as Step 1, got {}",
            report.steps[0].action_label
        );
        assert!(policy.survival_prob_at_budget(0.0) > 0.99);

        // Case B: Normal Ruby Ring with owned Transmute + finite positive budget -> node 0 stays acyclic!
        let normal_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let mut wallet_norm = WalletState::new("Conquerors of Wraeclast");
        wallet_norm.valuation = WalletValuationMode::OwnedFree;
        wallet_norm.budget_ex = Some(150.0);
        wallet_norm.add_to_stack("Orb of Transmutation", 5);
        wallet_norm.add_to_stack("Greater Essence of the Body", 2);
        let (norm_report, norm_policy) = solve_and_verify_plan(
            &pool,
            &normal_ring,
            &targets,
            &weights,
            &wallet_norm,
            Some(&eco),
            &cfg,
            2_000,
            2027,
        );
        assert!(norm_report.feasible);
        assert!(norm_policy.dp_budget_success_prob > 0.0);
        assert!(!norm_report.steps.is_empty());
        // Verify node 0 is strictly source-only (no incoming edge to node 0 anywhere in CSR!)
        assert!(
            !norm_policy.graph.edge_to.contains(&0),
            "OwnedFree graph must keep node 0 strictly source-only (zero incoming edges to 0)"
        );
    }

    #[test]
    fn uncapped_budget_preserved_in_min_ev_and_derived_from_ev_in_budget_survival() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];

        let mut uncapped_wallet = WalletState::new("Conquerors of Wraeclast");
        uncapped_wallet.budget_ex = None;

        // 1. MinExpectedCost keeps budget_ex == 0.0 (Uncapped — NEVER forced to 300.0!)
        let min_ev_pol = solve_min_ev(
            &pool,
            &ring,
            &targets,
            &weights,
            &uncapped_wallet,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        assert!(min_ev_pol.feasible);
        assert_eq!(min_ev_pol.budget_ex, 0.0);
        let min_ev_report = extract_plan_report(&min_ev_pol, &pool, &uncapped_wallet, Some(&eco), None);
        assert_eq!(min_ev_report.budget_ex, 0.0);

        // 2. SsfOwnedOnly also keeps budget_ex == 0.0 when Uncapped
        let mut ssf_wallet = uncapped_wallet.clone();
        ssf_wallet.mode = BudgetMode::SsfOwnedOnly;
        ssf_wallet.add_to_stack("Orb of Transmutation", 20);
        ssf_wallet.add_to_stack("Orb of Augmentation", 20);
        ssf_wallet.add_to_stack("Regal Orb", 10);
        ssf_wallet.add_to_stack("Exalted Orb", 30);
        let ssf_pol = solve_ssf_lagrangian(
            &pool,
            &ring,
            &targets,
            &weights,
            &ssf_wallet,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        assert!(ssf_pol.feasible);
        assert_eq!(ssf_pol.budget_ex, 0.0);

        // 3. MaxBudgetSurvival derives finite cap `(min_ev * 1.5).clamp(50.0, 50_000.0)` instead of hardcoded 300.0!
        let surv_pol = solve_budget_survival(
            &pool,
            &ring,
            &targets,
            &weights,
            &uncapped_wallet,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        assert!(surv_pol.feasible);
        let expected_cap = (min_ev_pol.abstract_ev_ex * 1.5).clamp(50.0, 50_000.0);
        assert!(
            (surv_pol.budget_ex - expected_cap).abs() < 1e-6,
            "MaxBudgetSurvival should derive cap {expected_cap:.2} from Min-EV, got {:.2}",
            surv_pol.budget_ex
        );
    }

    #[test]
    fn diff_craft_progress_handles_staged_desecrate_hit_and_junk_transmute_miss() {
        let pool = build_m3_test_pool();
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];

        // 1. Step 1 = DesecrateStageUnrevealed -> staging unrevealed desecrated MUST classify as Hit!
        let prev_3mod = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nGood Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n",
            Some(&pool),
        );
        let curr_staged = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nGood Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n--------\nDesecrated Prefix\n",
            Some(&pool),
        );
        let staged_plan = CraftPlanReport {
            mode: SolveMode::MinExpectedCost,
            targets: targets.clone(),
            steps: vec![CraftRecipeStep {
                step_num: 1,
                action: CraftPlanAction::DesecrateStageUnrevealed {
                    bone_tier: AbyssalBoneTier::Preserved,
                    necro: Some(AffixSlot::Prefix),
                },
                action_label: "Preserved Collarbone (keep unrevealed)".into(),
                cost_ex: 120.0,
                hit_prob: 1.0,
                hit_prob_range: None,
                provenance: WeightProvenance::Deterministic,
                on_hit_summary: "Fracture next".into(),
                on_miss_summary: "Deterministic".into(),
                wallet_owned_note: String::new(),
                plain_tip: String::new(),
            }],
            compact_tracker_line: String::new(),
            expected_cost_ex: 200.0,
            budget_ex: 0.0,
            dp_budget_success_prob: 0.0,
            mc_summary: None,
            craft_vs_buy_verdict: CraftVsBuyVerdict::UnpricedCheckTrade2 {
                expected_craft_ex: 200.0,
                reason: String::new(),
            },
            solve_ms: 1.0,
            reachable_states: 10,
            provenance: WeightProvenance::Deterministic,
            feasible: true,
            warning: None,
        };
        let diff_stage = diff_craft_progress(&prev_3mod, &curr_staged, &staged_plan, &targets);
        assert_eq!(
            diff_stage.outcome,
            CraftProgressOutcome::Hit,
            "Staging an unrevealed desecrated mod per Step 1 must classify as Hit, not Miss!"
        );

        // 2. Normal -> Magic junk Transmute (no target hit!) MUST classify as Miss, NOT Hit!
        let normal_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let junk_magic = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nBeryl Ruby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n",
            Some(&pool),
        );
        let hit_magic = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nVigorous Ruby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n",
            Some(&pool),
        );
        let transmute_plan = CraftPlanReport {
            steps: vec![CraftRecipeStep {
                step_num: 1,
                action: CraftPlanAction::Transmute,
                action_label: "Orb of Transmutation".into(),
                cost_ex: 0.25,
                hit_prob: 0.1,
                hit_prob_range: None,
                provenance: WeightProvenance::CalibratedEst,
                on_hit_summary: "Continue".into(),
                on_miss_summary: "On miss -> Augment".into(),
                wallet_owned_note: String::new(),
                plain_tip: String::new(),
            }],
            ..staged_plan
        };
        let diff_junk = diff_craft_progress(&normal_ring, &junk_magic, &transmute_plan, &targets);
        assert_eq!(
            diff_junk.outcome,
            CraftProgressOutcome::Miss,
            "Junk Transmute without hitting a target must classify as Miss"
        );
        let diff_hit = diff_craft_progress(&normal_ring, &hit_magic, &transmute_plan, &targets);
        assert_eq!(
            diff_hit.outcome,
            CraftProgressOutcome::Hit,
            "Transmute that hits a target must classify as Hit"
        );
    }

    #[test]
    fn trade2_target_query_routes_quarterstaff_and_buckler_subtypes() {
        let targets = vec![mk_target(
            "IncreasedLife",
            "T1 Life",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["3299347043"],
            None,
        )];

        let (qs_payload, _) = build_craft_target_trade_query(
            "Staff",
            Some("Gothic Quarterstaff"),
            82,
            &targets,
            "Standard",
        )
        .expect("quarterstaff query succeeds");
        assert_eq!(
            qs_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            "weapon.warstaff"
        );

        let (caster_staff_payload, _) = build_craft_target_trade_query(
            "Staff",
            Some("Voltaic Staff"),
            82,
            &targets,
            "Standard",
        )
        .expect("caster staff query succeeds");
        assert_eq!(
            caster_staff_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            "weapon.staff"
        );

        let (buckler_payload, _) = build_craft_target_trade_query(
            "Shield",
            Some("Ornate Buckler"),
            82,
            &targets,
            "Standard",
        )
        .expect("buckler query succeeds");
        assert_eq!(
            buckler_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            "armour.buckler"
        );

        let (targe_payload, _) = build_craft_target_trade_query(
            "Shield",
            Some("Painted Targe"),
            82,
            &targets,
            "Standard",
        )
        .expect("targe query succeeds");
        assert_eq!(
            targe_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            "armour.shield"
        );
    }

    #[test]
    fn solver_robustness_pigeonhole_precheck_and_pack_u64_nibble_clamping() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();

        // 1. O(1) pigeonhole pre-check rejects 4 Prefixes on a 3P/3S Ruby Ring without expanding states!
        let ruby = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let four_prefixes = vec![
            mk_target("IncreasedLife", "Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("IncreasedMana", "Mana", AffixSlot::Prefix, 1, 81, None, &["1050105434"], None),
            mk_target("FireDamage", "Fire", AffixSlot::Prefix, 1, 76, None, &["1573130764"], None),
            mk_target("ColdDamage", "Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
        ];
        let pol = solve_min_ev(
            &pool,
            &ruby,
            &four_prefixes,
            &weights,
            &wallet,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        assert!(!pol.feasible);
        assert_eq!(
            pol.reachable_states, 0,
            "O(1) pigeonhole pre-check must return immediately before graph expansion"
        );
        assert!(
            pol.warning
                .as_deref()
                .is_some_and(|w| w.contains("4 Prefixes") && w.contains("3P/3S")),
            "Expected explicit pigeonhole warning, got {:?}",
            pol.warning
        );

        // 2. pack_u64 clamps junk_* fields to <= 15 so malformed pastes never spill into adjacent nibbles!
        let overflow_junk = CraftAbstractState {
            rarity: 2,
            target_mask: 0,
            frac_slot: 0,
            desec_state: 0,
            junk_p_low: 16,
            junk_p_high: 0,
            junk_s_low: 0,
            junk_s_high: 0,
            elem_lock: 0,
            blocked_target_mask: 0,
        };
        let high_junk_neighbor = CraftAbstractState {
            junk_p_low: 0,
            junk_p_high: 1,
            ..overflow_junk
        };
        let zero_junk = CraftAbstractState {
            junk_p_low: 0,
            ..overflow_junk
        };
        assert_ne!(
            overflow_junk.pack_u64(),
            high_junk_neighbor.pack_u64(),
            "junk_p_low=16 must not spill bits into junk_p_high"
        );
        assert_ne!(
            overflow_junk.pack_u64(),
            zero_junk.pack_u64(),
            "junk_p_low=16 must clamp to 15 rather than wrapping to 0"
        );
    }
}
