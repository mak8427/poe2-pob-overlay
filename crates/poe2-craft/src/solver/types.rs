use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::advisor::price_material_ex;
use crate::data::{AffixSlot, CraftPool, ModPoolKind};
use crate::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::rules::{AbyssalBoneTier, RulesConfig};
use crate::sim::McVerificationReport;
use crate::wallet::{WalletState, WalletValuationMode, canonicalize_currency_name};
use crate::weights::WeightProvenance;
use poe2_price::economy::EconomySnapshot;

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
        let is_jewel = base_tags.iter().any(|t| t.eq_ignore_ascii_case("jewel"));
        let is_flask = base_tags.iter().any(|t| {
            let l = t.to_ascii_lowercase();
            l == "flask" || l.ends_with("_flask")
        });
        let is_charm = base_tags.iter().any(|t| {
            let l = t.to_ascii_lowercase();
            l == "charm" || l.ends_with("_charm")
        });
        let query_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel, ModPoolKind::Veiled]
        } else if is_flask {
            &[ModPoolKind::Flask]
        } else if is_charm {
            &[ModPoolKind::Charm]
        } else {
            &[
                ModPoolKind::Item,
                ModPoolKind::Veiled,
                ModPoolKind::Bloodmarked,
            ]
        };
        let slot_filter = (affix_type != AffixSlot::Unknown).then_some(affix_type);
        let eligible = pool.eligible_mods_for_item(
            base_tags,
            ilvl,
            query_pools,
            slot_filter,
            !is_jewel && !is_flask && !is_charm,
        );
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
///   `K+3 = RevJunkP_Lo`, `K+4 = RevJunkP_Hi`, `K+5 = RevJunkS_Lo`, `K+6 = RevJunkS_Hi`,
///   `K+7 = FracRevJunk` (fractured revealed desecrated junk — keeps `has_desecrated() == true`
///   without double-counting affix slots or allowing `AnnulLight`)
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
    pub(crate) const fn unpack_u64(v: u64) -> Self {
        Self {
            rarity: (v & 0xF) as u8,
            target_mask: ((v >> 4) & 0xF) as u8,
            frac_slot: ((v >> 8) & 0xF) as u8,
            desec_state: ((v >> 12) & 0xF) as u8,
            junk_p_low: ((v >> 16) & 0xF) as u8,
            junk_p_high: ((v >> 20) & 0xF) as u8,
            junk_s_low: ((v >> 24) & 0xF) as u8,
            junk_s_high: ((v >> 28) & 0xF) as u8,
            elem_lock: ((v >> 32) & 0xF) as u8,
            blocked_target_mask: ((v >> 36) & 0xF) as u8,
        }
    }

    #[inline]
    pub fn is_goal(self, k: usize) -> bool {
        let mask = if k == 0 {
            0
        } else {
            (1u8 << k.min(MAX_TARGETS)) - 1
        };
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

    /// Sentinel code (`k + 7 <= 11`, fits in 4 bits) for a fractured revealed desecrated junk mod.
    /// Keeps `has_desecrated() == true` (blocking a 2nd Abyssal Bone) without double-counting
    /// affix slots (already counted via `frac_slot`) or allowing `AnnulLight`.
    #[inline]
    pub fn desec_frac_junk(k: usize) -> u8 {
        (k as u8) + 7
    }

    #[inline]
    pub fn is_desec_fractured_junk(self, k: usize) -> bool {
        self.desec_state == Self::desec_frac_junk(k)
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

/// Whittling safety iLvl thresholds (`target_min_ilvl` per target and global `l_min`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct SideCutoffs {
    pub target_min_ilvl: [u8; MAX_TARGETS],
    pub l_min: u8,
}

pub(crate) fn compute_side_cutoffs_from_specs(
    targets: &[CraftTargetSpec],
    resolved_ilvls: Option<&[u8]>,
) -> SideCutoffs {
    let k = targets.len().min(MAX_TARGETS);
    let mut target_min_ilvl = [1u8; MAX_TARGETS];
    let mut l_min = u8::MAX;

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
        if eff < l_min {
            l_min = eff;
        }
    }

    if l_min == u8::MAX {
        l_min = 1;
    }
    SideCutoffs {
        target_min_ilvl,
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
    if let (Some(want_id), Some(have_id)) = (spec.essence_mod_id.as_deref(), m.mod_id.as_deref())
        && have_id.eq_ignore_ascii_case(want_id)
    {
        return true;
    }
    if !m.group.eq_ignore_ascii_case(&spec.group) {
        return false;
    }
    if spec.affix_type != AffixSlot::Unknown && m.slot != spec.affix_type {
        return false;
    }
    // When `spec.min_ilvl == 0 && spec.min_tier > 0` and concrete `tier_rank` is known, trust
    // `tier_rank <= spec.min_tier` directly so T1 mods with ilvl < 75 (Bloodmarked/Veiled/Mana/Attrs)
    // are never falsely rejected by the fallback `75` heuristic!
    if spec.min_ilvl == 0
        && spec.min_tier > 0
        && let Some(tr) = m.tier_rank
    {
        return tr <= spec.min_tier;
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
            if m.is_desecrated && desec_state == 0 {
                desec_state = CraftAbstractState::desec_frac_junk(k);
            }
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
            Self::GreaterRegal
            | Self::GreaterExalt
            | Self::GreaterChaos
            | Self::ExaltGreaterSinistral
            | Self::ExaltGreaterDextral => {
                "Enforces iLv 35+ floor (retains top tier for groups capped below 35)."
            }
            Self::PerfectRegal
            | Self::PerfectExalt
            | Self::PerfectChaos
            | Self::ExaltPerfectSinistral
            | Self::ExaltPerfectDextral => {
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
            } => {
                "Sinistral Crystallisation forces removal onto a Prefix before adding the Essence mod."
            }
            Self::PerfectEssence {
                crystallisation: Some(AffixSlot::Suffix),
                ..
            } => {
                "Dextral Crystallisation forces removal onto a Suffix before adding the Essence mod."
            }
            Self::PerfectEssence { .. } => {
                "Rare-only Perfect Essence removes 1 random non-fractured mod (or from the target side if full)."
            }
            Self::DesecrateBone {
                bone_tier: AbyssalBoneTier::Ancient,
                echoes: true,
                ..
            } => {
                "Ancient Bone enforces iLv 40+ floor; Abyssal Echoes gives 1 commit-or-discard reroll."
            }
            Self::DesecrateBone {
                bone_tier: AbyssalBoneTier::Ancient,
                echoes: false,
                ..
            } => {
                "Ancient Bone enforces iLv 40+ floor and unveils 3 distinct mod groups without replacement."
            }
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
                "PoE 2 has no Orb of Scouring. Starting fresh uses a new Normal base."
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
pub fn solver_price_material_ex(
    display_name: &str,
    economy: Option<&EconomySnapshot>,
) -> (f64, bool) {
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
