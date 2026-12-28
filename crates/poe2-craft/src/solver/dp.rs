use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::data::{AffixSlot, CraftPool};
use crate::item_state::CraftItemState;
use crate::rules::AbyssalBoneTier;
use crate::wallet::{BudgetMode, WalletState, canonicalize_currency_name};
use crate::weights::WeightTable;
use poe2_price::economy::EconomySnapshot;

use super::pool_model::BasePoolModel;
use super::transitions::{
    GraphBuildScratch, abstract_transitions_into, concrete_step0_transitions,
};
use super::types::{
    CraftAbstractState, CraftPlanAction, CraftSolverConfig, CraftTargetSpec,
    DEFAULT_BUDGET_BUCKETS, DEFAULT_MAX_STATES, MAX_TARGETS, SSF_BASE_STOCK_KEY, SolveMode,
    action_cost_ex, project_concrete_internal,
};

// ===========================================================================
// Dense CSR MDP Graph & Dual Solvers (Min-EV + Budget Survival DP + SSF)
// ===========================================================================

/// Ultra-fast 8-byte open-addressed `CraftAbstractState -> u32` table packing
/// `(packed_state_40bit << 24) | (state_id & 0xFF_FFFF)` into a single `u64` slot
/// (halves footprint from 16 B -> 8 B/slot and doubles cache-line density!).
#[derive(Debug, Clone)]
pub(crate) struct FastStateMap {
    slots: Vec<u64>,
    mask: usize,
    shift: u32,
    len: usize,
}

impl FastStateMap {
    const EMPTY: u64 = u64::MAX;
    const VAL_MASK: u64 = 0x00FF_FFFF;

    pub fn empty() -> Self {
        Self {
            slots: Vec::new(),
            mask: 0,
            shift: 63,
            len: 0,
        }
    }

    pub fn with_capacity(min_cap: usize) -> Self {
        let cap = (min_cap.max(16) * 2).next_power_of_two();
        Self {
            slots: vec![Self::EMPTY; cap],
            mask: cap - 1,
            shift: 64 - cap.trailing_zeros(),
            len: 0,
        }
    }

    #[inline]
    fn hash_key(k: u64, shift: u32) -> usize {
        (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> shift) as usize
    }

    #[inline]
    pub fn get_packed(&self, k: u64) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let mut idx = Self::hash_key(k, self.shift);
        loop {
            let entry = self.slots[idx];
            if entry == Self::EMPTY {
                return None;
            }
            if (entry >> 24) == k {
                return Some((entry & Self::VAL_MASK) as u32);
            }
            idx = (idx + 1) & self.mask;
        }
    }

    #[inline]
    pub fn get(&self, state: &CraftAbstractState) -> Option<u32> {
        self.get_packed(state.pack_u64())
    }

    fn grow(&mut self) {
        let new_cap = (self.slots.len().max(16)) * 2;
        let new_mask = new_cap - 1;
        let new_shift = 64 - new_cap.trailing_zeros();
        let mut new_slots = vec![Self::EMPTY; new_cap];
        for &entry in &self.slots {
            if entry != Self::EMPTY {
                let k = entry >> 24;
                let mut idx = Self::hash_key(k, new_shift);
                while new_slots[idx] != Self::EMPTY {
                    idx = (idx + 1) & new_mask;
                }
                new_slots[idx] = entry;
            }
        }
        self.slots = new_slots;
        self.mask = new_mask;
        self.shift = new_shift;
    }

    #[inline]
    pub fn insert(&mut self, state: CraftAbstractState, val: u32) {
        let k = state.pack_u64();
        if self.slots.is_empty() || (self.len + 1) * 2 >= self.slots.len() {
            self.grow();
        }
        let packed = (k << 24) | ((val as u64) & Self::VAL_MASK);
        let mut idx = Self::hash_key(k, self.shift);
        loop {
            let entry = self.slots[idx];
            if entry == Self::EMPTY {
                self.slots[idx] = packed;
                self.len += 1;
                return;
            }
            if (entry >> 24) == k {
                self.slots[idx] = packed;
                return;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    /// Single-probe lookup-or-insert for packed 40-bit state keys.
    /// Returns `(id, was_inserted)`.
    #[inline]
    pub fn get_or_insert_packed(&mut self, k: u64, next_id: u32) -> (u32, bool) {
        if self.slots.is_empty() || (self.len + 1) * 2 >= self.slots.len() {
            self.grow();
        }
        let mut idx = Self::hash_key(k, self.shift);
        loop {
            let entry = self.slots[idx];
            if entry == Self::EMPTY {
                self.slots[idx] = (k << 24) | ((next_id as u64) & Self::VAL_MASK);
                self.len += 1;
                return (next_id, true);
            }
            if (entry >> 24) == k {
                return ((entry & Self::VAL_MASK) as u32, false);
            }
            idx = (idx + 1) & self.mask;
        }
    }
}

/// Dense compact CSR representation of the reachable crafting MDP (node `0` = concrete Step-0 start).
/// Uses `u16` destination IDs (`<= 25_001 < u16::MAX`), `f32` edge probabilities, and `u8` action IDs
/// (`6 B/edge` instead of `12 B/edge`, saving `-31.4 MB` at 25k states!).
#[derive(Debug, Clone)]
pub struct MdpGraph {
    pub states: Vec<CraftAbstractState>,
    pub(crate) state_to_id: FastStateMap,
    pub is_goal: Vec<bool>,
    pub action_catalog: Vec<CraftPlanAction>,
    /// Per-state CSR offsets into `sa_action_id` / `sa_edge_offset`.
    pub state_action_offset: Vec<u32>,
    pub sa_action_id: Vec<u8>,
    pub sa_edge_offset: Vec<u32>,
    pub edge_to: Vec<u16>,
    pub edge_prob: Vec<f32>,
    pub fresh_normal_id: u32,
    /// Dedicated conservative overflow / impossible-brick state ID (`rarity == 255`), if created.
    pub overflow_restart_id: Option<u32>,
}

/// Complete solved crafting policy reusable across recipe extraction and 10,000-trial Concrete MC.
#[derive(Debug, Clone)]
pub struct SolvedCraftPolicy {
    pub graph: MdpGraph,
    pub(crate) model: BasePoolModel,
    pub targets: Vec<CraftTargetSpec>,
    pub config: CraftSolverConfig,
    /// Action index in `graph.action_catalog` per state under Min-EV (or SSF Lagrangian), `u8::MAX` = none.
    pub(crate) min_ev_policy: Vec<u8>,
    pub(crate) min_ev_values: Vec<f64>,
    /// Start-state (`s = 0`) Budget Survival DP curve (`num_buckets + 1` floats = `~604 B`,
    /// replacing the `14.4 MB` full `(num_buckets + 1) * n` DP probability matrix!).
    pub(crate) budget_start_curve: Vec<f32>,
    /// Exact Budget Survival DP policy `(num_buckets + 1) * num_states` (`u8::MAX` = no action).
    pub(crate) budget_dp_policy: Vec<u8>,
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
    /// Handles `OVERFLOW_SENTINEL` (`rarity == 255`) and impossible-brick fallback via
    /// `graph.overflow_restart_id` cleanly!
    #[inline]
    pub(crate) fn select_action_id(
        &self,
        state: &CraftAbstractState,
        is_step_zero: bool,
        remaining_budget_ex: Option<f64>,
    ) -> Option<usize> {
        if !is_step_zero && state.rarity != 255 && state.is_goal(self.targets.len()) {
            return None;
        }
        let sid = if is_step_zero {
            0usize
        } else if state.rarity == 255 {
            self.graph.overflow_restart_id? as usize
        } else if let Some(id) = self.graph.state_to_id.get(state) {
            id as usize
        } else if state.blocked_target_mask != 0
            && state.desec_state != 0
            && let Some(id) = {
                let mut relaxed = *state;
                relaxed.blocked_target_mask = 0;
                self.graph.state_to_id.get(&relaxed)
            }
        {
            id as usize
        } else {
            self.graph.overflow_restart_id? as usize
        };
        if sid >= self.graph.states.len() || self.graph.is_goal[sid] {
            return None;
        }
        if self.config.mode == SolveMode::MaxBudgetSurvival
            && let Some(rem_b) = remaining_budget_ex
        {
            if !rem_b.is_finite() || rem_b < 0.0 || self.budget_dp_policy.is_empty() {
                return None;
            }
            let b_idx = if self.budget_delta > 0.0 {
                ((rem_b / self.budget_delta).floor() as usize).min(self.budget_num_buckets)
            } else {
                0
            };
            let stride = self.budget_num_buckets + 1;
            let act_u8 = self.budget_dp_policy[sid * stride + b_idx];
            if act_u8 != u8::MAX {
                return Some(act_u8 as usize);
            }
            return None;
        }
        let act_u8 = self.min_ev_policy[sid];
        (act_u8 != u8::MAX).then_some(act_u8 as usize)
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
        if !b_ex.is_finite() || b_ex < 0.0 || self.budget_start_curve.is_empty() {
            return 0.0;
        }
        let b_idx = if self.budget_delta > 0.0 {
            ((b_ex / self.budget_delta).floor() as usize).min(self.budget_num_buckets)
        } else {
            0
        };
        self.budget_start_curve.get(b_idx).copied().unwrap_or(0.0) as f64
    }

    /// Returns the entire monotonic DP survival curve `(budget_ex, survival_prob)` for state 0.
    pub fn survival_curve(&self) -> Vec<(f64, f64)> {
        if self.graph.states.is_empty() || self.budget_start_curve.is_empty() {
            return Vec::new();
        }
        self.budget_start_curve
            .iter()
            .enumerate()
            .map(|(b, &p)| (b as f64 * self.budget_delta, p as f64))
            .collect()
    }
}

/// Builds the catalog of legal PoE 2 1.0 actions for this base, targets, and wallet/mode.
pub(super) fn build_action_catalog(
    model: &BasePoolModel,
    wallet: &WalletState,
    config: &CraftSolverConfig,
    pool: &CraftPool,
) -> Vec<CraftPlanAction> {
    let mut actions = if model.is_flask_or_charm {
        // Flasks & Charms can NEVER become Rare in PoE 2 1.0: restrict strictly to Magic orbs + Annul.
        vec![
            CraftPlanAction::Transmute,
            CraftPlanAction::GreaterTransmute,
            CraftPlanAction::PerfectTransmute,
            CraftPlanAction::Augment,
            CraftPlanAction::GreaterAugment,
            CraftPlanAction::PerfectAugment,
            CraftPlanAction::Annul,
            CraftPlanAction::AnnulSinistral,
            CraftPlanAction::AnnulDextral,
        ]
    } else {
        vec![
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
        ]
    };

    if !model.is_flask_or_charm {
        // Add all qualifying Magic and Rare-only (Perfect + Corrupted) Essences
        for ess in &model.essences {
            if ess.tier.is_magic_only() {
                actions.push(CraftPlanAction::EssenceMagic {
                    essence_id: ess.essence_id.clone(),
                    target_idx: ess.target_idx,
                });
            } else if ess.tier.is_rare_only() {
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
    }

    // RestartFreshBase (in SSF, strictly requires base_stock_ssf > 0!)
    let ssf_mode =
        config.mode == SolveMode::SsfOwnedOnly || wallet.mode == BudgetMode::SsfOwnedOnly;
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
pub(super) fn is_dominated_abstract_action(
    st: CraftAbstractState,
    act: &CraftPlanAction,
    model: &BasePoolModel,
    ssf_mode: bool,
    has_plain_chaos: bool,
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
    let rev_p_lo = u8::from(st.desec_state == CraftAbstractState::desec_rev_junk_p_low(k));
    let rev_s_lo = u8::from(st.desec_state == CraftAbstractState::desec_rev_junk_s_low(k));
    let low_p_cnt = st.junk_p_low + rev_p_lo;
    let low_s_cnt = st.junk_s_low + rev_s_lo;

    match act {
        CraftPlanAction::RestartFreshBase => false,
        CraftPlanAction::FractureOrb => st.target_mask == 0 || st.rarity != 2 || st.has_fractured(),
        CraftPlanAction::DesecrateStageUnrevealed { necro, .. } => {
            let tot = st.total_mods(&model.target_slots);
            if st.rarity != 2
                || st.has_fractured()
                || st.target_mask == 0
                || tot != 3
                || st.has_desecrated()
            {
                return true;
            }
            if !ssf_mode {
                let is_full = open_p == 0 && open_s == 0;
                match necro {
                    Some(AffixSlot::Prefix)
                        if (!is_full && open_s == 0) || (is_full && non_frac_s == 0) =>
                    {
                        return true;
                    }
                    Some(AffixSlot::Suffix)
                        if (!is_full && open_p == 0) || (is_full && non_frac_p == 0) =>
                    {
                        return true;
                    }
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
                let side_has_unhit = if st.desec_state == 2 {
                    has_unhit_s
                } else {
                    has_unhit_p
                };
                if !side_has_unhit {
                    return true;
                }
            }
            false
        }
        CraftPlanAction::DesecrateBone {
            bone_tier,
            necro,
            echoes,
        } => {
            if st.rarity != 2 || st.has_desecrated() {
                return true;
            }
            let is_full = open_p == 0 && open_s == 0;
            if !ssf_mode {
                match necro {
                    Some(AffixSlot::Prefix)
                        if (!is_full && open_s == 0) || (is_full && non_frac_s == 0) =>
                    {
                        return true;
                    }
                    Some(AffixSlot::Suffix)
                        if (!is_full && open_p == 0) || (is_full && non_frac_p == 0) =>
                    {
                        return true;
                    }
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
            let rp = model
                .max_prefixes
                .saturating_sub(st.prefix_count(&model.target_slots));
            let rs = model
                .max_suffixes
                .saturating_sub(st.suffix_count(&model.target_slots));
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
        CraftPlanAction::Annul => {
            st.rarity == 0
                || (!ssf_mode
                    && st.rarity != 1
                    && st.target_mask == 0
                    && st.elem_lock != 2
                    && st.blocked_target_mask == 0
                    && !model.is_flask_or_charm)
        }
        CraftPlanAction::AnnulSinistral => {
            st.rarity == 0
                || non_frac_p == 0
                || (!ssf_mode
                    && ((st.rarity != 1
                        && st.target_mask == 0
                        && st.elem_lock != 2
                        && st.blocked_target_mask == 0
                        && !model.is_flask_or_charm)
                        || non_frac_s == 0))
        }
        CraftPlanAction::AnnulDextral => {
            st.rarity == 0
                || non_frac_s == 0
                || (!ssf_mode
                    && ((st.rarity != 1
                        && st.target_mask == 0
                        && st.elem_lock != 2
                        && st.blocked_target_mask == 0
                        && !model.is_flask_or_charm)
                        || non_frac_p == 0))
        }
        CraftPlanAction::AnnulLight => {
            st.rarity == 0
                || !st.has_desecrated()
                || st.is_desec_fractured_junk(k)
                || (st.desec_state >= 3
                    && st.desec_state < 3 + (k as u8)
                    && st.is_target_fractured((st.desec_state - 3) as usize))
        }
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
                    Some(AffixSlot::Prefix) if st.target_mask == 0 || non_frac_s == 0 => {
                        return true;
                    }
                    Some(AffixSlot::Suffix) if st.target_mask == 0 || non_frac_p == 0 => {
                        return true;
                    }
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
        CraftPlanAction::LegacyHomogenisingExalt => true,
        _ => false,
    }
}

/// Expands bounded reachable MDP graph (`<= config.max_states`, capped at `25_000`) with
/// dedicated Step-0 Concrete-Item Prefix Horizon at node `0`, writing directly into compact CSR!
#[allow(clippy::too_many_arguments)]
pub(super) fn build_mdp_graph(
    pool: &CraftPool,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    model: &BasePoolModel,
    weights: &WeightTable,
    mut action_catalog: Vec<CraftPlanAction>,
    config: &CraftSolverConfig,
    _wallet_budget_ex: Option<f64>,
    ssf_mode: bool,
    isolate_step0: bool,
) -> MdpGraph {
    let k = targets.len().min(MAX_TARGETS);
    // `edge_to` uses `u16` (`<= 65_534`, with +1 for overflow sentinel); `sa_action_id` uses `u8` (`< 255`).
    let max_states = config
        .max_states
        .clamp(16, DEFAULT_MAX_STATES.min((u16::MAX as usize) - 2));
    if action_catalog.len() >= (u8::MAX as usize) {
        action_catalog.truncate((u8::MAX as usize) - 1);
    }
    let has_plain_chaos = action_catalog.contains(&CraftPlanAction::Chaos);
    let restart_aid = action_catalog
        .iter()
        .position(|a| matches!(a, CraftPlanAction::RestartFreshBase));

    // Pre-index `action_essence_idx` and rarity/desec-partitioned abstract action lists
    // so the BFS loop skips illegal rarity/desec combinations without per-state checks!
    let mut action_essence_idx: Vec<u16> = vec![u16::MAX; action_catalog.len()];
    let mut acts_normal: Vec<usize> = Vec::with_capacity(8);
    let mut acts_magic: Vec<usize> = Vec::with_capacity(16);
    let mut acts_rare_no_desec: Vec<usize> = Vec::with_capacity(action_catalog.len());
    let mut acts_rare_unrev: Vec<usize> = Vec::with_capacity(action_catalog.len());
    let mut acts_rare_rev: Vec<usize> = Vec::with_capacity(action_catalog.len());

    for (aid, act) in action_catalog.iter().enumerate() {
        match act {
            CraftPlanAction::RestartFreshBase => {
                acts_normal.push(aid);
                acts_magic.push(aid);
                acts_rare_no_desec.push(aid);
                acts_rare_unrev.push(aid);
                acts_rare_rev.push(aid);
            }
            CraftPlanAction::Transmute
            | CraftPlanAction::GreaterTransmute
            | CraftPlanAction::PerfectTransmute
            | CraftPlanAction::Alchemy => {
                acts_normal.push(aid);
            }
            CraftPlanAction::Augment
            | CraftPlanAction::GreaterAugment
            | CraftPlanAction::PerfectAugment
            | CraftPlanAction::Regal
            | CraftPlanAction::GreaterRegal
            | CraftPlanAction::PerfectRegal => {
                acts_magic.push(aid);
            }
            CraftPlanAction::EssenceMagic {
                essence_id,
                target_idx,
            } => {
                if let Some(eidx) = model.essences.iter().position(|e| {
                    e.essence_id == *essence_id
                        && e.target_idx == *target_idx
                        && e.tier.is_magic_only()
                }) {
                    action_essence_idx[aid] = eidx as u16;
                }
                acts_magic.push(aid);
            }
            CraftPlanAction::Annul
            | CraftPlanAction::AnnulSinistral
            | CraftPlanAction::AnnulDextral => {
                acts_magic.push(aid);
                acts_rare_no_desec.push(aid);
                acts_rare_unrev.push(aid);
                acts_rare_rev.push(aid);
            }
            CraftPlanAction::AnnulLight => {
                acts_rare_unrev.push(aid);
                acts_rare_rev.push(aid);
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
            | CraftPlanAction::Chaos
            | CraftPlanAction::GreaterChaos
            | CraftPlanAction::PerfectChaos
            | CraftPlanAction::FractureOrb => {
                acts_rare_no_desec.push(aid);
                acts_rare_unrev.push(aid);
                acts_rare_rev.push(aid);
            }
            CraftPlanAction::WhittleChaos
            | CraftPlanAction::WhittleSinistralErasure
            | CraftPlanAction::WhittleDextralErasure => {
                acts_rare_no_desec.push(aid);
                acts_rare_rev.push(aid);
            }
            CraftPlanAction::PerfectEssence {
                essence_id,
                target_idx,
                ..
            } => {
                if let Some(eidx) = model.essences.iter().position(|e| {
                    e.essence_id == *essence_id
                        && e.target_idx == *target_idx
                        && e.tier.is_rare_only()
                }) {
                    action_essence_idx[aid] = eidx as u16;
                }
                acts_rare_no_desec.push(aid);
                acts_rare_unrev.push(aid);
                acts_rare_rev.push(aid);
            }
            CraftPlanAction::DesecrateBone { .. }
            | CraftPlanAction::DesecrateStageUnrevealed { .. } => {
                acts_rare_no_desec.push(aid);
            }
            CraftPlanAction::DesecrateUnveil { .. } => {
                acts_rare_unrev.push(aid);
            }
            CraftPlanAction::LegacyHomogenisingExalt => {
                // Step-0 concrete only (R7-8): excluded from abstract state partitions.
            }
        }
    }

    // Count how many targets sit on Prefix vs Suffix to detect mathematically impossible
    // fractured-junk bricks (e.g. fractured Prefix junk on a 4-Prefix-target Dusk Ring can
    // NEVER reach goal!). Never force a Restart brick when targets can still fit on the base.
    let p_target_cnt = model.target_prefix_mask.count_ones() as u8;
    let s_target_cnt = model.target_suffix_mask.count_ones() as u8;
    let frac_junk_p_code = CraftAbstractState::frac_junk_p(k);
    let frac_junk_s_code = CraftAbstractState::frac_junk_s(k);
    let frac_p_impossible = p_target_cnt >= model.max_prefixes;
    let frac_s_impossible = s_target_cnt >= model.max_suffixes;
    let is_impossible_frac_brick_packed = |packed_k: u64| -> bool {
        let fslot = ((packed_k >> 8) & 0xF) as u8;
        (frac_p_impossible && fslot == frac_junk_p_code)
            || (frac_s_impossible && fslot == frac_junk_s_code)
    };

    let start_abs = project_concrete_internal(
        item,
        &targets[..k],
        model.cutoffs,
        Some(&model.target_elem_blockers),
    );
    let fresh_abs = CraftAbstractState::fresh_normal(model.base_elem_lock);
    let fresh_packed = fresh_abs.pack_u64();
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

    // Write DIRECTLY into compact flat CSR arrays in exact BFS discovery order (sid = 0, 1, 2, ...)!
    let mut state_action_offset: Vec<u32> = Vec::with_capacity(2049);
    let mut sa_action_id: Vec<u8> = Vec::with_capacity(16_384);
    let mut sa_edge_offset: Vec<u32> = Vec::with_capacity(16_385);
    let mut edge_to: Vec<u16> = Vec::with_capacity(65_536);
    let mut edge_prob: Vec<f32> = Vec::with_capacity(65_536);
    let mut scratch = GraphBuildScratch::new();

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
                edge_to.push(fid as u16);
                edge_prob.push(1.0f32);
                sa_action_id.push(r_aid as u8);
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
        scratch.rem_none_valid = false;

        // Precompute side occupancy & unhit target flags in O(1) bit ops!
        let p_cnt = st.prefix_count(&model.target_slots);
        let s_cnt = st.suffix_count(&model.target_slots);
        let (cap_p, cap_s) = if st.rarity == 1 {
            (model.magic_max_prefixes, model.magic_max_suffixes)
        } else {
            (model.max_prefixes, model.max_suffixes)
        };
        let open_p = cap_p.saturating_sub(p_cnt);
        let open_s = cap_s.saturating_sub(s_cnt);
        let frac_bit = if st.frac_slot >= 1 && st.frac_slot <= (k as u8) {
            1u8 << (st.frac_slot - 1)
        } else {
            0u8
        };
        let frac_is_p =
            (frac_bit & model.target_prefix_mask) != 0 || st.frac_slot == frac_junk_p_code;
        let frac_is_s =
            (frac_bit & model.target_suffix_mask) != 0 || st.frac_slot == frac_junk_s_code;
        let non_frac_p = p_cnt.saturating_sub(u8::from(frac_is_p));
        let non_frac_s = s_cnt.saturating_sub(u8::from(frac_is_s));

        let unhit_any = !st.target_mask;
        let unhit_unblocked = unhit_any & !st.blocked_target_mask;
        let has_unhit_any_p = (unhit_any & model.target_prefix_mask) != 0;
        let has_unhit_any_s = (unhit_any & model.target_suffix_mask) != 0;
        let has_unhit_p = (unhit_unblocked & model.target_prefix_mask) != 0;
        let has_unhit_s = (unhit_unblocked & model.target_suffix_mask) != 0;

        let push_edges = |scratch_trans: &[(u64, f64)],
                          aid: usize,
                          states: &mut Vec<CraftAbstractState>,
                          state_to_id: &mut FastStateMap,
                          fresh_normal_id: &mut Option<u32>,
                          overflow_restart_id: &mut Option<u32>,
                          sa_action_id: &mut Vec<u8>,
                          sa_edge_offset: &mut Vec<u32>,
                          edge_to: &mut Vec<u16>,
                          edge_prob: &mut Vec<f32>| {
            let e_start = edge_to.len();
            let mut brick_mass = 0.0f64;
            for &(packed_k, prob) in scratch_trans {
                if is_impossible_frac_brick_packed(packed_k) {
                    brick_mass += prob;
                } else if states.len() < max_states {
                    let next_id = states.len() as u32;
                    let (nid, inserted) = state_to_id.get_or_insert_packed(packed_k, next_id);
                    if inserted {
                        states.push(CraftAbstractState::unpack_u64(packed_k));
                        if packed_k == fresh_packed {
                            *fresh_normal_id = Some(nid);
                        }
                    }
                    edge_to.push(nid as u16);
                    edge_prob.push(prob as f32);
                } else if let Some(nid) = state_to_id.get_packed(packed_k) {
                    edge_to.push(nid as u16);
                    edge_prob.push(prob as f32);
                } else {
                    brick_mass += prob;
                }
            }
            if brick_mass > 0.0 {
                let oid = if let Some(id) = *overflow_restart_id {
                    id
                } else {
                    let id = states.len() as u32;
                    states.push(OVERFLOW_SENTINEL);
                    *overflow_restart_id = Some(id);
                    id
                };
                let oid_u16 = oid as u16;
                if let Some(pos) = edge_to[e_start..].iter().position(|&id| id == oid_u16) {
                    edge_prob[e_start + pos] += brick_mass as f32;
                } else {
                    edge_to.push(oid_u16);
                    edge_prob.push(brick_mass as f32);
                }
            }
            if edge_to.len() != e_start {
                sa_action_id.push(aid as u8);
                sa_edge_offset.push(e_start as u32);
            }
        };

        if is_step0_concrete {
            for (aid, act) in action_catalog.iter().enumerate() {
                if matches!(act, CraftPlanAction::DesecrateStageUnrevealed { .. }) {
                    let tot = st.total_mods(&model.target_slots);
                    if st.rarity != 2 || st.has_fractured() || st.target_mask == 0 || tot != 3 {
                        continue;
                    }
                }
                let concrete = concrete_step0_transitions(
                    pool,
                    item,
                    act,
                    &targets[..k],
                    model,
                    weights,
                    config.rules_config,
                );
                if concrete.is_empty() {
                    continue;
                }
                scratch.trans.clear();
                scratch
                    .trans
                    .extend(concrete.into_iter().map(|(ns, p)| (ns.pack_u64(), p)));
                push_edges(
                    &scratch.trans,
                    aid,
                    &mut states,
                    &mut state_to_id,
                    &mut fresh_normal_id,
                    &mut overflow_restart_id,
                    &mut sa_action_id,
                    &mut sa_edge_offset,
                    &mut edge_to,
                    &mut edge_prob,
                );
            }
        } else {
            let part_aids: &[usize] = match st.rarity {
                0 => &acts_normal,
                1 => &acts_magic,
                _ if st.desec_state == 0 => &acts_rare_no_desec,
                _ if st.has_unrevealed_desecrated() => &acts_rare_unrev,
                _ => &acts_rare_rev,
            };
            for &aid in part_aids {
                let act = &action_catalog[aid];
                if is_dominated_abstract_action(
                    st,
                    act,
                    model,
                    ssf_mode,
                    has_plain_chaos,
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
                abstract_transitions_into(
                    st,
                    act,
                    action_essence_idx[aid],
                    model,
                    config.rules_config,
                    &mut scratch,
                );
                if scratch.trans.is_empty() {
                    continue;
                }
                push_edges(
                    &scratch.trans,
                    aid,
                    &mut states,
                    &mut state_to_id,
                    &mut fresh_normal_id,
                    &mut overflow_restart_id,
                    &mut sa_action_id,
                    &mut sa_edge_offset,
                    &mut edge_to,
                    &mut edge_prob,
                );
            }
        }

        sid += 1;
    }

    state_action_offset.push(sa_action_id.len() as u32);
    sa_edge_offset.push(edge_to.len() as u32);
    states.shrink_to_fit();
    state_action_offset.shrink_to_fit();
    sa_action_id.shrink_to_fit();
    sa_edge_offset.shrink_to_fit();
    edge_to.shrink_to_fit();
    edge_prob.shrink_to_fit();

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
        overflow_restart_id,
    }
}

/// Exact almost-sure backward reachability from goal states using a deduplicated `u16` flat CSR
/// reverse adjacency (~6-7x smaller transient peak RAM than storing duplicate `u32` edges per
/// action!). When dead-ends exist, iterates the qualitative MDP attractor fixed point so states
/// whose only goal paths leak into dead-ends (or 0%-goal infinite cycles) are eliminated cleanly.
fn compute_goal_reachability(graph: &MdpGraph) -> Vec<bool> {
    let n = graph.states.len();
    if n == 0 {
        return Vec::new();
    }
    if !graph.is_goal.iter().any(|&g| g) {
        return vec![false; n];
    }

    // P5-9: O(V) `RestartFreshBase` fast path!
    // If every non-goal state `s != fresh_normal_id` has a deterministic `RestartFreshBase` edge
    // to `fresh_normal_id`, and `fresh_normal_id` has ANY positive-probability path to a goal,
    // then zero dead-ends exist and EVERY state can reach a goal almost surely (`vec![true; n]`).
    if let Some(r_aid) = graph
        .action_catalog
        .iter()
        .position(|a| matches!(a, CraftPlanAction::RestartFreshBase))
    {
        let r_aid_u8 = r_aid as u8;
        let fid = graph.fresh_normal_id as usize;
        if fid < n {
            let mut all_have_restart = true;
            for s in 0..n {
                if graph.is_goal[s] || s == fid {
                    continue;
                }
                let a0 = graph.state_action_offset[s] as usize;
                let a1 = graph.state_action_offset[s + 1] as usize;
                let mut has_r = false;
                // RestartFreshBase is appended last in `action_catalog`, so check `a1 - 1` first!
                if a1 > a0 && graph.sa_action_id[a1 - 1] == r_aid_u8 {
                    let e0 = graph.sa_edge_offset[a1 - 1] as usize;
                    let e1 = graph.sa_edge_offset[a1] as usize;
                    if e1 == e0 + 1
                        && graph.edge_to[e0] as usize == fid
                        && graph.edge_prob[e0] > 0.0
                    {
                        has_r = true;
                    }
                } else {
                    for sa in a0..a1 {
                        if graph.sa_action_id[sa] == r_aid_u8 {
                            let e0 = graph.sa_edge_offset[sa] as usize;
                            let e1 = graph.sa_edge_offset[sa + 1] as usize;
                            if e1 == e0 + 1
                                && graph.edge_to[e0] as usize == fid
                                && graph.edge_prob[e0] > 0.0
                            {
                                has_r = true;
                                break;
                            }
                        }
                    }
                }
                if !has_r {
                    all_have_restart = false;
                    break;
                }
            }
            if all_have_restart {
                if graph.is_goal[fid] {
                    return vec![true; n];
                }
                let mut seen = vec![false; n];
                let mut fq: Vec<u16> = Vec::with_capacity(256);
                seen[fid] = true;
                fq.push(fid as u16);
                let mut fhead = 0usize;
                while fhead < fq.len() {
                    let u = fq[fhead] as usize;
                    fhead += 1;
                    let a0 = graph.state_action_offset[u] as usize;
                    let a1 = graph.state_action_offset[u + 1] as usize;
                    for sa in a0..a1 {
                        let e0 = graph.sa_edge_offset[sa] as usize;
                        let e1 = graph.sa_edge_offset[sa + 1] as usize;
                        for e in e0..e1 {
                            if graph.edge_prob[e] > 0.0 {
                                let to = graph.edge_to[e] as usize;
                                if graph.is_goal[to] {
                                    return vec![true; n];
                                }
                                if !seen[to] {
                                    seen[to] = true;
                                    fq.push(to as u16);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut rev_deg = vec![0u32; n];
    let mut seen_stamp = vec![0u32; n];

    // Pass 1: count deduplicated reverse edges `(s -> to)` per source `s`.
    for s in 0..n {
        let stamp = (s as u32) + 1;
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        for sa in a0..a1 {
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            for e in e0..e1 {
                if graph.edge_prob[e] > 0.0 {
                    let to = graph.edge_to[e] as usize;
                    if seen_stamp[to] != stamp {
                        seen_stamp[to] = stamp;
                        rev_deg[to] += 1;
                    }
                }
            }
        }
    }

    let mut rev_off = vec![0u32; n + 1];
    for i in 0..n {
        rev_off[i + 1] = rev_off[i] + rev_deg[i];
    }
    let mut rev_src = vec![0u16; rev_off[n] as usize];
    let mut cursor = rev_off[..n].to_vec();
    seen_stamp.fill(0);

    // Pass 2: fill deduplicated `u16` reverse CSR.
    for s in 0..n {
        let stamp = (s as u32) + 1;
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        for sa in a0..a1 {
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            for e in e0..e1 {
                if graph.edge_prob[e] > 0.0 {
                    let to = graph.edge_to[e] as usize;
                    if seen_stamp[to] != stamp {
                        seen_stamp[to] = stamp;
                        rev_src[cursor[to] as usize] = s as u16;
                        cursor[to] += 1;
                    }
                }
            }
        }
    }

    let mut reach = vec![false; n];
    let mut q: Vec<u16> = Vec::with_capacity(n);
    for s in 0..n {
        if graph.is_goal[s] {
            reach[s] = true;
            q.push(s as u16);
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

    // Fast path: when every state can reach a goal, every non-self-loop action stays inside `reach`!
    if q.len() == n {
        return reach;
    }

    // Qualitative almost-sure reachability fixed point: drop any action whose positive-prob edges
    // leak outside `reach`, then re-run backward BFS from goals using only remaining safe actions.
    let mut next_reach = vec![false; n];
    loop {
        rev_deg.fill(0);
        seen_stamp.fill(0);
        for s in 0..n {
            if !reach[s] || graph.is_goal[s] {
                continue;
            }
            let stamp = (s as u32) + 1;
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            for sa in a0..a1 {
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut safe = true;
                let mut p_self = 0.0f64;
                for e in e0..e1 {
                    let p = graph.edge_prob[e] as f64;
                    if p <= 0.0 {
                        continue;
                    }
                    let to = graph.edge_to[e] as usize;
                    if !reach[to] {
                        safe = false;
                        break;
                    }
                    if to == s {
                        p_self += p;
                    }
                }
                if !safe || p_self >= 1.0 - 1e-12 {
                    continue;
                }
                for e in e0..e1 {
                    if graph.edge_prob[e] > 0.0 {
                        let to = graph.edge_to[e] as usize;
                        if seen_stamp[to] != stamp {
                            seen_stamp[to] = stamp;
                            rev_deg[to] += 1;
                        }
                    }
                }
            }
        }

        rev_off[0] = 0;
        for i in 0..n {
            rev_off[i + 1] = rev_off[i] + rev_deg[i];
        }
        let total_rev = rev_off[n] as usize;
        if rev_src.len() < total_rev {
            rev_src.resize(total_rev, 0);
        }
        cursor.copy_from_slice(&rev_off[..n]);
        seen_stamp.fill(0);

        for s in 0..n {
            if !reach[s] || graph.is_goal[s] {
                continue;
            }
            let stamp = (s as u32) + 1;
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            for sa in a0..a1 {
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut safe = true;
                let mut p_self = 0.0f64;
                for e in e0..e1 {
                    let p = graph.edge_prob[e] as f64;
                    if p <= 0.0 {
                        continue;
                    }
                    let to = graph.edge_to[e] as usize;
                    if !reach[to] {
                        safe = false;
                        break;
                    }
                    if to == s {
                        p_self += p;
                    }
                }
                if !safe || p_self >= 1.0 - 1e-12 {
                    continue;
                }
                for e in e0..e1 {
                    if graph.edge_prob[e] > 0.0 {
                        let to = graph.edge_to[e] as usize;
                        if seen_stamp[to] != stamp {
                            seen_stamp[to] = stamp;
                            rev_src[cursor[to] as usize] = s as u16;
                            cursor[to] += 1;
                        }
                    }
                }
            }
        }

        next_reach.fill(false);
        q.clear();
        for s in 0..n {
            if graph.is_goal[s] {
                next_reach[s] = true;
                q.push(s as u16);
            }
        }
        head = 0;
        while head < q.len() {
            let u = q[head] as usize;
            head += 1;
            let r0 = rev_off[u] as usize;
            let r1 = rev_off[u + 1] as usize;
            for &prev in &rev_src[r0..r1] {
                if !next_reach[prev as usize] {
                    next_reach[prev as usize] = true;
                    q.push(prev);
                }
            }
        }

        if next_reach == reach {
            break;
        }
        std::mem::swap(&mut reach, &mut next_reach);
    }

    reach
}

/// Checks proper-policy goal reachability on a fixed deterministic policy `policy_sa`:
/// returns `proper[s] == true` iff starting from `s` under `policy_sa`, the Markov chain
/// reaches a goal state with probability 1 (i.e., `s` can reach a goal AND cannot reach any
/// dead-end or 0%-goal infinite loop under `policy_sa`).
fn compute_proper_policy_states(graph: &MdpGraph, policy_sa: &[u32]) -> Vec<bool> {
    let n = graph.states.len();
    if n == 0 {
        return Vec::new();
    }
    let mut rev_deg = vec![0u32; n];
    for s in 0..n {
        if graph.is_goal[s] || policy_sa[s] == u32::MAX {
            continue;
        }
        let sa = policy_sa[s] as usize;
        let e0 = graph.sa_edge_offset[sa] as usize;
        let e1 = graph.sa_edge_offset[sa + 1] as usize;
        let mut p_self = 0.0f64;
        for e in e0..e1 {
            if graph.edge_to[e] as usize == s {
                p_self += graph.edge_prob[e] as f64;
            }
        }
        if p_self >= 1.0 - 1e-12 {
            continue;
        }
        for e in e0..e1 {
            if graph.edge_prob[e] > 0.0 {
                let to = graph.edge_to[e] as usize;
                if to != s {
                    rev_deg[to] += 1;
                }
            }
        }
    }

    let mut rev_off = vec![0u32; n + 1];
    for i in 0..n {
        rev_off[i + 1] = rev_off[i] + rev_deg[i];
    }
    let mut rev_src = vec![0u16; rev_off[n] as usize];
    let mut cursor = rev_off[..n].to_vec();
    for s in 0..n {
        if graph.is_goal[s] || policy_sa[s] == u32::MAX {
            continue;
        }
        let sa = policy_sa[s] as usize;
        let e0 = graph.sa_edge_offset[sa] as usize;
        let e1 = graph.sa_edge_offset[sa + 1] as usize;
        let mut p_self = 0.0f64;
        for e in e0..e1 {
            if graph.edge_to[e] as usize == s {
                p_self += graph.edge_prob[e] as f64;
            }
        }
        if p_self >= 1.0 - 1e-12 {
            continue;
        }
        for e in e0..e1 {
            if graph.edge_prob[e] > 0.0 {
                let to = graph.edge_to[e] as usize;
                if to != s {
                    rev_src[cursor[to] as usize] = s as u16;
                    cursor[to] += 1;
                }
            }
        }
    }

    // Pass 1: states with a directed path to Goal under `policy_sa`.
    let mut reaches_goal = vec![false; n];
    let mut q: Vec<u16> = Vec::with_capacity(n);
    for s in 0..n {
        if graph.is_goal[s] {
            reaches_goal[s] = true;
            q.push(s as u16);
        }
    }
    let mut head = 0usize;
    while head < q.len() {
        let u = q[head] as usize;
        head += 1;
        let r0 = rev_off[u] as usize;
        let r1 = rev_off[u + 1] as usize;
        for &prev in &rev_src[r0..r1] {
            if !reaches_goal[prev as usize] {
                reaches_goal[prev as usize] = true;
                q.push(prev);
            }
        }
    }
    if q.len() == n {
        return reaches_goal;
    }

    // Pass 2: states that can reach any `!reaches_goal` trap/loop/dead-end under `policy_sa`.
    let mut can_hit_bad = vec![false; n];
    q.clear();
    for s in 0..n {
        if !reaches_goal[s] {
            can_hit_bad[s] = true;
            q.push(s as u16);
        }
    }
    head = 0;
    while head < q.len() {
        let u = q[head] as usize;
        head += 1;
        let r0 = rev_off[u] as usize;
        let r1 = rev_off[u + 1] as usize;
        for &prev in &rev_src[r0..r1] {
            if !can_hit_bad[prev as usize] {
                can_hit_bad[prev as usize] = true;
                q.push(prev);
            }
        }
    }

    can_hit_bad.into_iter().map(|bad| !bad).collect()
}

/// Conservative MacQueen-Porteus / Collatz-Wielandt extrapolation for fixed-policy Gauss-Seidel PE:
/// accelerates slow-absorbing high-EV 3-4 target crafts from ~50,000 sweeps down to ~50 sweeps
/// while NEVER overshooting `V*` and NEVER triggering on improper (`rho >= 1`) cycles!
fn try_macqueen_porteus_extrapolate(
    v: &mut [f64],
    prev_d: &[f64],
    cur_d: &[f64],
    active: &[bool],
) -> bool {
    let mut max_abs = 0.0f64;
    let mut sign = 0.0f64;
    for (s, &d) in cur_d.iter().enumerate() {
        if !active[s] || !v[s].is_finite() {
            continue;
        }
        let a = d.abs();
        if a > max_abs {
            max_abs = a;
            sign = d.signum();
        }
    }
    if max_abs <= 1e-13 || sign == 0.0 {
        return false;
    }
    let mut r_min = f64::INFINITY;
    let mut r_max = 0.0f64;
    let mut saw_ratio = false;
    for s in 0..v.len() {
        if !active[s] || !v[s].is_finite() {
            continue;
        }
        let dp = prev_d[s] * sign;
        let dc = cur_d[s] * sign;
        if dp < -1e-14 || dc < -1e-14 {
            return false;
        }
        if dp > 1e-14 {
            let r = dc / dp;
            if !r.is_finite() || r < 0.0 {
                return false;
            }
            if r < r_min {
                r_min = r;
            }
            if r > r_max {
                r_max = r;
            }
            saw_ratio = true;
        } else if dc > 1e-13 {
            return false;
        }
    }
    if !saw_ratio || r_min <= 0.5 || r_max >= 1.0 - 1e-11 || r_min > r_max {
        return false;
    }
    let alpha = (r_min / (1.0 - r_min)).min(1e9);
    for s in 0..v.len() {
        if active[s] && v[s].is_finite() && cur_d[s] != 0.0 {
            v[s] = (v[s] + alpha * cur_d[s]).max(0.0);
        }
    }
    true
}

/// **Solver 1 — Unconstrained Min-EV MDP (`solve_min_ev`)**
///
/// Runs Modified Policy Iteration (Gauss-Seidel Bellman optimality sweeps accelerated by
/// Gauss-Seidel Policy Evaluation + conservative MacQueen-Porteus extrapolation on the greedy
/// action, with exact self-loop elimination, `eps = 1e-4`, max 400 sweeps). Convergence is
/// strictly certified on a full Bellman optimality sweep (`|T v - v| <= eps` with NO `rel <= eps`
/// bypass and NO `1e12` clamp) AND a proper-policy goal-reachability check on `policy_sa`.
pub(crate) fn solve_min_ev_graph(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    max_sweeps: usize,
    eps: f64,
) -> (Vec<f64>, Vec<u8>, usize, bool) {
    let can_reach = compute_goal_reachability(graph);
    let (v, policy, _policy_sa, sweeps, converged) = solve_min_ev_graph_with_reach(
        graph,
        action_costs,
        step0_action_costs,
        &can_reach,
        None,
        max_sweeps,
        eps,
    );
    (v, policy, sweeps, converged)
}

#[derive(Clone, Copy)]
struct PeNode {
    s: u32,
    e0: u32,
    e1: u32,
    scaled_cost: f64,
    inv_non_self: f64,
    has_self: bool,
}

pub(crate) fn solve_min_ev_graph_with_reach(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    can_reach: &[bool],
    warm_v: Option<&[f64]>,
    max_sweeps: usize,
    eps: f64,
) -> (Vec<f64>, Vec<u8>, Vec<u32>, usize, bool) {
    let n = graph.states.len();
    let max_sweeps = max_sweeps.max(1);

    let eff_costs: Vec<f64> = action_costs
        .iter()
        .map(|&c| {
            if c.is_finite() {
                c.max(1e-6)
            } else {
                f64::INFINITY
            }
        })
        .collect();
    let step0_eff_costs: Option<Vec<f64>> = step0_action_costs.map(|cs| {
        cs.iter()
            .map(|&c| {
                if c.is_finite() {
                    c.max(1e-6)
                } else {
                    f64::INFINITY
                }
            })
            .collect()
    });

    let mut v = vec![f64::INFINITY; n];
    let mut policy: Vec<u8> = vec![u8::MAX; n];
    let mut policy_sa: Vec<u32> = vec![u32::MAX; n];
    for s in 0..n {
        if graph.is_goal[s] {
            v[s] = 0.0;
        } else if can_reach[s] {
            v[s] = warm_v
                .and_then(|wv| wv.get(s).copied())
                .filter(|x| x.is_finite() && *x >= 0.0)
                .unwrap_or(0.0);
        }
    }

    let edge_to = &graph.edge_to;
    let edge_prob = &graph.edge_prob;
    let sa_action_id = &graph.sa_action_id;
    let sa_edge_offset = &graph.sa_edge_offset;
    let state_action_offset = &graph.state_action_offset;

    let mut sweeps = 0usize;
    let mut converged = false;
    let mut prev_d = vec![0.0f64; n];
    let mut cur_d = vec![0.0f64; n];
    let mut pe_active = vec![false; n];
    let mut pe_nodes: Vec<PeNode> = Vec::with_capacity(n);

    for sweep in 1..=max_sweeps {
        sweeps = sweep;
        let mut max_delta = 0.0f64;

        // 1. Full backward Gauss-Seidel Bellman optimality sweep with policy-seeded
        //    `cost >= best_q` pruning, single post-loop `sum_other.is_finite()`, and
        //    `p_self == 0.0` division-free fast path.
        for s in (0..n).rev() {
            if graph.is_goal[s] || !can_reach[s] {
                continue;
            }
            let a0 = state_action_offset[s] as usize;
            let a1 = state_action_offset[s + 1] as usize;
            let costs_s: &[f64] = if s == 0 {
                step0_eff_costs.as_deref().unwrap_or(&eff_costs)
            } else {
                &eff_costs
            };
            let mut best_q = f64::INFINITY;
            let mut best_act = u8::MAX;
            let mut best_sa = u32::MAX;

            // Seed `best_q` from the previous sweep's greedy action so expensive actions
            // (`cost >= best_q`) are pruned in O(1) without touching their edges!
            let seeded_sa = policy_sa[s];
            if seeded_sa != u32::MAX {
                let sa = seeded_sa as usize;
                let aid = sa_action_id[sa] as usize;
                let cost = costs_s[aid];
                if cost.is_finite() {
                    let e0 = sa_edge_offset[sa] as usize;
                    let e1 = sa_edge_offset[sa + 1] as usize;
                    let mut sum_other = 0.0f64;
                    let mut p_self = 0.0f64;
                    for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                        let to = to_u16 as usize;
                        let p = ep as f64;
                        if to == s {
                            p_self += p;
                        } else {
                            sum_other += p * v[to];
                        }
                    }
                    if sum_other.is_finite() {
                        let q = if p_self == 0.0 {
                            cost + sum_other
                        } else if p_self < 1.0 - 1e-12 {
                            (cost + sum_other) / (1.0 - p_self)
                        } else {
                            f64::INFINITY
                        };
                        if q < best_q {
                            best_q = q;
                            best_act = aid as u8;
                            best_sa = seeded_sa;
                        }
                    }
                }
            }

            for sa in a0..a1 {
                if sa as u32 == seeded_sa {
                    continue;
                }
                let aid = sa_action_id[sa] as usize;
                let cost = costs_s[aid];
                if cost >= best_q {
                    continue;
                }
                let e0 = sa_edge_offset[sa] as usize;
                let e1 = sa_edge_offset[sa + 1] as usize;
                let mut sum_other = 0.0f64;
                let mut p_self = 0.0f64;
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    let to = to_u16 as usize;
                    let p = ep as f64;
                    if to == s {
                        p_self += p;
                    } else {
                        sum_other += p * v[to];
                    }
                }
                if !sum_other.is_finite() {
                    continue;
                }
                let q = if p_self == 0.0 {
                    cost + sum_other
                } else if p_self < 1.0 - 1e-12 {
                    (cost + sum_other) / (1.0 - p_self)
                } else {
                    continue;
                };
                if q < best_q {
                    best_q = q;
                    best_act = aid as u8;
                    best_sa = sa as u32;
                }
            }

            if best_q.is_finite() {
                let diff = (best_q - v[s]).abs();
                if diff > max_delta {
                    max_delta = diff;
                }
                v[s] = best_q;
                policy[s] = best_act;
                policy_sa[s] = best_sa;
            } else if v[s].is_finite() {
                // Dead-end-tainted state: every action transitions with positive mass into an
                // unreachable state (`v[to] == INFINITY`), so reset `v[s] = INFINITY` and force
                // another sweep to propagate infeasibility backward!
                v[s] = f64::INFINITY;
                policy[s] = u8::MAX;
                policy_sa[s] = u32::MAX;
                max_delta = f64::INFINITY;
            }
        }

        if max_delta <= eps {
            // Strictly certify proper-policy goal reachability before declaring convergence!
            let proper = compute_proper_policy_states(graph, &policy_sa);
            let mut any_improper = false;
            for s in 0..n {
                if !graph.is_goal[s] && v[s].is_finite() && !proper[s] {
                    any_improper = true;
                    v[s] = (v[s] * 4.0).max(1e4);
                }
            }
            if !any_improper {
                converged = true;
                break;
            }
        } else if sweep % 16 == 0 {
            // Periodically kick any state trapped in a cheap improper cycle below an expensive exit.
            let proper = compute_proper_policy_states(graph, &policy_sa);
            for s in 0..n {
                if !graph.is_goal[s] && v[s].is_finite() && !proper[s] {
                    v[s] = (v[s] * 4.0).max(1e4);
                }
            }
        }

        // 2. Modified Policy Iteration accelerator: build compact `PeNode` list once per outer
        //    sweep (zero divisions, zero `to == s` checks when `!has_self`) + conservative
        //    MacQueen-Porteus extrapolation (NO `.min(1e12)` clamp!).
        let mpi_k = match sweep {
            1..=2 => 8,
            3..=6 => 16,
            7..=12 => 32,
            _ => 64,
        };
        pe_nodes.clear();
        for s in (0..n).rev() {
            let sa_u32 = policy_sa[s];
            if sa_u32 == u32::MAX || graph.is_goal[s] || !v[s].is_finite() {
                pe_active[s] = false;
                cur_d[s] = 0.0;
                continue;
            }
            let sa = sa_u32 as usize;
            let aid = sa_action_id[sa] as usize;
            let cost = if s == 0 {
                step0_eff_costs.as_deref().unwrap_or(&eff_costs)[aid]
            } else {
                eff_costs[aid]
            };
            let e0 = sa_edge_offset[sa] as usize;
            let e1 = sa_edge_offset[sa + 1] as usize;
            let mut p_self = 0.0f64;
            let mut has_self = false;
            for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                if to_u16 as usize == s {
                    p_self += ep as f64;
                    has_self = true;
                }
            }
            if !cost.is_finite() || p_self >= 1.0 - 1e-12 {
                pe_active[s] = false;
                cur_d[s] = 0.0;
                continue;
            }
            let inv_non_self = if has_self { 1.0 / (1.0 - p_self) } else { 1.0 };
            pe_active[s] = true;
            pe_nodes.push(PeNode {
                s: s as u32,
                e0: e0 as u32,
                e1: e1 as u32,
                scaled_cost: cost * inv_non_self,
                inv_non_self,
                has_self,
            });
        }
        let mut prev_d_valid = false;
        let mut since_jump = 0usize;
        for _inner in 0..mpi_k {
            let mut pe_delta = 0.0f64;
            for node in &pe_nodes {
                let s = node.s as usize;
                let e0 = node.e0 as usize;
                let e1 = node.e1 as usize;
                let q = if !node.has_self {
                    let mut acc = node.scaled_cost;
                    for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                        acc += (ep as f64) * v[to_u16 as usize];
                    }
                    acc
                } else {
                    let mut sum_other = 0.0f64;
                    for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                        let to = to_u16 as usize;
                        if to != s {
                            sum_other += (ep as f64) * v[to];
                        }
                    }
                    node.scaled_cost + sum_other * node.inv_non_self
                };
                if !q.is_finite() {
                    cur_d[s] = 0.0;
                    continue;
                }
                let delta_s = q - v[s];
                cur_d[s] = delta_s;
                let abs_d = delta_s.abs();
                if abs_d > pe_delta {
                    pe_delta = abs_d;
                }
                v[s] = q;
            }
            if pe_delta <= eps * 0.5 {
                break;
            }
            since_jump += 1;
            if prev_d_valid && since_jump >= 16 {
                if try_macqueen_porteus_extrapolate(&mut v, &prev_d, &cur_d, &pe_active) {
                    prev_d_valid = false;
                    since_jump = 0;
                    continue;
                }
                since_jump = 8;
            }
            std::mem::swap(&mut prev_d, &mut cur_d);
            prev_d_valid = true;
        }
    }

    // Final proper-policy certification (skipped when `converged` already certified properness!).
    if !converged {
        let proper = compute_proper_policy_states(graph, &policy_sa);
        for s in 0..n {
            if !graph.is_goal[s] && !proper[s] {
                v[s] = f64::INFINITY;
                policy[s] = u8::MAX;
                policy_sa[s] = u32::MAX;
            }
        }
    }

    (v, policy, policy_sa, sweeps, converged)
}

#[inline]
fn is_strictly_better_prob(p_acc: f32, best_p: f32) -> bool {
    if best_p <= 0.0 {
        p_acc > 0.0
    } else {
        p_acc > best_p + best_p * 1e-6
    }
}

/// Partitions state IDs along 16-state (64-byte cache-line) boundaries balanced by action
/// count so NO two threads ever false-share a cache line in `dp_ref`, rounding UP so
/// `state_cuts[1] >= 16.min(n) >= 1` (for `n >= 1`) and thread 0 always owns state 0.
pub(super) fn compute_parallel_state_cuts(
    n: usize,
    active_states: &[usize],
    paid_off: &[u32],
    sub_off: &[u32],
    num_threads: usize,
) -> Vec<usize> {
    if num_threads <= 1 {
        return vec![0, n];
    }
    let total_work: usize = active_states
        .iter()
        .map(|&s| {
            (paid_off[s + 1] - paid_off[s]) as usize + (sub_off[s + 1] - sub_off[s]) as usize + 1
        })
        .sum();
    let target_per_t = (total_work / num_threads).max(1);
    let mut state_cuts: Vec<usize> = Vec::with_capacity(num_threads + 1);
    state_cuts.push(0);
    let mut cur_a = 0usize;
    for _ in 0..(num_threads - 1) {
        let mut acc = 0usize;
        while cur_a < active_states.len() && acc < target_per_t {
            let s = active_states[cur_a];
            acc += (paid_off[s + 1] - paid_off[s]) as usize
                + (sub_off[s + 1] - sub_off[s]) as usize
                + 1;
            cur_a += 1;
        }
        let cut = if cur_a < active_states.len() {
            ((active_states[cur_a] + 15) & !15usize).min(n)
        } else {
            n
        };
        let prev_cut = *state_cuts.last().unwrap();
        state_cuts.push(cut.max(prev_cut));
    }
    state_cuts.push(n);
    state_cuts
}

/// **Solver 2 — Exact Budget-Constrained Survival DP (`solve_budget_survival`)**
///
/// Discretizes budget `B` into `M <= 150` buckets (`delta = max(1.0, B / 150.0)`) and executes
/// a bottom-up sweep `b = 0..=M` computing `P*(s, b)` and `pi_budget(s, b)` with exact
/// fractional/linear interpolation for both `c >= delta` and sub-`delta` (`0 < c < delta`)
/// cheap actions (`Transmute`, `Augment`, `Regal`, `Exalt` are never overcharged to 1 full bucket!).
/// Uses a rolling ring buffer `(max_cb.min(num_buckets) + 1) * n` for `dp`, zero-copy
/// `AtomicU8::from_mut_slice(&mut pol)`, `OwnedFree`-aware forward Dijkstra, pre-indexed 0-cost
/// unveil actions, and forward-fills policy above `max_useful_b[s]` (zero `u8::MAX` holes!).
pub(crate) fn solve_budget_survival_graph(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    budget_ex: f64,
    max_buckets: usize,
    need_policy: bool,
) -> (Vec<f32>, Vec<u8>, f64, usize) {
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
    } else if clean_b >= (m_cap as f64) {
        (clean_b / (m_cap as f64), m_cap)
    } else {
        let nb = (clean_b.ceil() as usize).clamp(1, m_cap);
        (clean_b / (nb as f64), nb)
    };

    if n == 0 {
        return (Vec::new(), Vec::new(), delta, num_buckets);
    }

    #[derive(Clone, Copy)]
    struct FracCost {
        /// `u16::MAX` = infeasible / unaffordable within `num_buckets`.
        cb_lo: u16,
        cb_hi: u16,
        /// Interpolation weight on row `b - cb_hi` (`0.0` for exact integer, `(0, 1)` for fractional).
        frac: f32,
    }
    impl FracCost {
        const INFEASIBLE: Self = Self {
            cb_lo: u16::MAX,
            cb_hi: u16::MAX,
            frac: 0.0,
        };
        #[inline]
        fn from_cost(c: f64, delta: f64, num_buckets: usize) -> Self {
            if !c.is_finite() || c < 0.0 {
                return Self::INFEASIBLE;
            }
            if c <= 1e-9 {
                return Self {
                    cb_lo: 0,
                    cb_hi: 0,
                    frac: 0.0,
                };
            }
            if num_buckets == 0 {
                return Self::INFEASIBLE;
            }
            let f = c / delta;
            if f < 1.0 - 1e-6 {
                return Self {
                    cb_lo: 0,
                    cb_hi: 1,
                    frac: f.clamp(1e-6, 1.0 - 1e-6) as f32,
                };
            }
            let lo_f = f.floor();
            let rem = f - lo_f;
            let (cb_lo, cb_hi, frac) = if rem <= 1e-6 {
                let k = (lo_f as usize).max(1);
                (k, k, 0.0f32)
            } else if rem >= 1.0 - 1e-6 {
                let k = (lo_f as usize) + 1;
                (k, k, 0.0f32)
            } else {
                let lo = lo_f as usize;
                (lo, lo + 1, rem as f32)
            };
            if cb_hi > num_buckets || cb_hi >= (u16::MAX as usize) {
                return Self::INFEASIBLE;
            }
            Self {
                cb_lo: cb_lo as u16,
                cb_hi: cb_hi as u16,
                frac,
            }
        }
        #[inline]
        const fn is_infeasible(self) -> bool {
            self.cb_lo == u16::MAX
        }
        #[inline]
        const fn is_free(self) -> bool {
            self.cb_hi == 0
        }
        #[inline]
        const fn is_sub_delta(self) -> bool {
            self.cb_lo == 0 && self.cb_hi == 1
        }
    }

    let frac_costs: Vec<FracCost> = action_costs
        .iter()
        .map(|&c| FracCost::from_cost(c, delta, num_buckets))
        .collect();
    let step0_frac_costs: Option<Vec<FracCost>> = step0_action_costs.map(|costs| {
        costs
            .iter()
            .map(|&c| FracCost::from_cost(c, delta, num_buckets))
            .collect()
    });
    let cost_of = |s: usize, aid: usize| -> FracCost {
        if s == 0 {
            step0_frac_costs
                .as_ref()
                .map_or(frac_costs[aid], |v| v[aid])
        } else {
            frac_costs[aid]
        }
    };

    // P5-10: Exact DP-dependency forward Dial's bucket queue (O(V + E + M) instead of BinaryHeap!).
    // Edge weight = `cb_lo` (highest row of `to` read from row `b` of `u` is `b - cb_lo`).
    // Also seed `overflow_restart_id` at distance 0 so fallback queries and its downstream
    // `RestartFreshBase -> fresh_normal_id` edges are solved across the full `0..=num_buckets`
    // range with zero stale ring-buffer reads or `u8::MAX` holes!
    let mut dist_b = vec![u32::MAX; n];
    let mut dial_buckets: Vec<Vec<u32>> = vec![Vec::new(); num_buckets + 1];
    dist_b[0] = 0;
    dial_buckets[0].push(0);
    if let Some(oid) = graph.overflow_restart_id {
        let o = oid as usize;
        if o < n && o != 0 {
            dist_b[o] = 0;
            dial_buckets[0].push(oid);
        }
    }
    for d in 0..=num_buckets {
        let d_u32 = d as u32;
        while let Some(u_u32) = dial_buckets[d].pop() {
            let u = u_u32 as usize;
            if d_u32 > dist_b[u] || graph.is_goal[u] {
                continue;
            }
            let a0 = graph.state_action_offset[u] as usize;
            let a1 = graph.state_action_offset[u + 1] as usize;
            for sa in a0..a1 {
                let fc = cost_of(u, graph.sa_action_id[sa] as usize);
                if fc.is_infeasible() {
                    continue;
                }
                // Action at `u` requires remaining budget `num_buckets - d >= cb_hi`.
                if d.saturating_add(fc.cb_hi as usize) > num_buckets {
                    continue;
                }
                let nd = d.saturating_add(fc.cb_lo as usize);
                if nd > num_buckets {
                    continue;
                }
                let nd_u32 = nd as u32;
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                for &to_u16 in &graph.edge_to[e0..e1] {
                    let to = to_u16 as usize;
                    if nd_u32 < dist_b[to] {
                        dist_b[to] = nd_u32;
                        dial_buckets[nd].push(to_u16 as u32);
                    }
                }
            }
        }
    }

    let mut max_useful_b = vec![0u16; n];
    let mut reachable_from_start = vec![false; n];
    for s in 0..n {
        if dist_b[s] != u32::MAX {
            reachable_from_start[s] = true;
            max_useful_b[s] = num_buckets.saturating_sub(dist_b[s] as usize) as u16;
        }
    }

    // Exact backward lower bound `min_lucky_b[s]`: minimum bucket `b` where `dp[b][s] > 0`!
    let mut min_lucky_b = vec![(num_buckets + 1) as u16; n];
    for s in 0..n {
        if graph.is_goal[s] {
            min_lucky_b[s] = 0;
        }
    }
    for _ in 0..128 {
        let mut changed = false;
        for s in (0..n).rev() {
            if graph.is_goal[s] || !reachable_from_start[s] {
                continue;
            }
            let max_b_s = max_useful_b[s] as usize;
            let mut best = min_lucky_b[s] as usize;
            let a0 = graph.state_action_offset[s] as usize;
            let a1 = graph.state_action_offset[s + 1] as usize;
            for sa in a0..a1 {
                let fc = cost_of(s, graph.sa_action_id[sa] as usize);
                if fc.is_infeasible()
                    || (fc.cb_hi as usize) > max_b_s
                    || (fc.cb_hi as usize) >= best
                {
                    continue;
                }
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                for &to_u16 in &graph.edge_to[e0..e1] {
                    let to_b = min_lucky_b[to_u16 as usize] as usize;
                    let cand = if fc.is_free() {
                        to_b
                    } else if fc.is_sub_delta() {
                        to_b.max(1)
                    } else {
                        (fc.cb_hi as usize).max((fc.cb_lo as usize).saturating_add(to_b))
                    };
                    if cand < best {
                        best = cand;
                    }
                }
            }
            if best < (min_lucky_b[s] as usize) {
                min_lucky_b[s] = best as u16;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Zero-edge-copy `DpAct` and division-free `SubDpAct`: stream directly over `graph.edge_to/prob`.
    #[derive(Clone, Copy)]
    struct DpAct {
        min_b: u16,
        cb_lo: u16,
        cb_hi: u16,
        frac: f32,
        aid: u8,
        e0: u32,
        e1: u32,
    }
    #[derive(Clone, Copy)]
    struct SubDpAct {
        min_b: u16,
        aid: u8,
        has_self: bool,
        c_cur: f32,
        c_prev: f32,
        e0: u32,
        e1: u32,
    }
    #[derive(Clone, Copy)]
    struct FreeAct {
        aid: u8,
        e0: u32,
        e1: u32,
    }

    let mut paid_off: Vec<u32> = vec![0; n + 1];
    let mut paid_acts: Vec<DpAct> = Vec::with_capacity(graph.sa_action_id.len() / 2 + 16);
    let mut sub_off: Vec<u32> = vec![0; n + 1];
    let mut sub_acts: Vec<SubDpAct> = Vec::with_capacity(graph.sa_action_id.len() / 4 + 16);
    let mut unrev_states: Vec<usize> = Vec::new();
    let mut unrev_act_off: Vec<u32> = Vec::new();
    let mut unrev_acts: Vec<FreeAct> = Vec::new();
    let mut step0_free_acts: Vec<FreeAct> = Vec::new();
    let mut active_states: Vec<usize> = Vec::with_capacity(n / 2 + 16);
    let mut sub_active_states: Vec<usize> = Vec::with_capacity(n / 4 + 16);
    let mut tmp_paid: Vec<DpAct> = Vec::with_capacity(32);
    let mut tmp_sub: Vec<SubDpAct> = Vec::with_capacity(16);
    let mut tmp_unrev: Vec<FreeAct> = Vec::with_capacity(4);

    let edge_to = &graph.edge_to;
    let edge_prob = &graph.edge_prob;

    for s in 0..n {
        paid_off[s] = paid_acts.len() as u32;
        sub_off[s] = sub_acts.len() as u32;
        if graph.is_goal[s] || min_lucky_b[s] > max_useful_b[s] {
            continue;
        }
        let max_b_s = max_useful_b[s] as usize;
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        tmp_paid.clear();
        tmp_sub.clear();
        tmp_unrev.clear();

        for sa in a0..a1 {
            let aid = graph.sa_action_id[sa] as usize;
            let fc = cost_of(s, aid);
            if fc.is_infeasible() || (fc.cb_hi as usize) > max_b_s {
                continue;
            }
            let ge0 = graph.sa_edge_offset[sa] as usize;
            let ge1 = graph.sa_edge_offset[sa + 1] as usize;
            if fc.is_free() {
                if s == 0 {
                    if !edge_to[ge0..ge1].contains(&0u16) {
                        step0_free_acts.push(FreeAct {
                            aid: aid as u8,
                            e0: ge0 as u32,
                            e1: ge1 as u32,
                        });
                    }
                } else if graph.states[s].has_unrevealed_desecrated()
                    && edge_to[ge0..ge1]
                        .iter()
                        .all(|&to| !graph.states[to as usize].has_unrevealed_desecrated())
                {
                    tmp_unrev.push(FreeAct {
                        aid: aid as u8,
                        e0: ge0 as u32,
                        e1: ge1 as u32,
                    });
                }
                continue;
            }
            let mut min_to_b = (num_buckets + 1) as u16;
            for &to_u16 in &edge_to[ge0..ge1] {
                let tb = min_lucky_b[to_u16 as usize];
                if tb < min_to_b {
                    min_to_b = tb;
                }
            }
            let act_min_b = if fc.is_sub_delta() {
                (min_to_b as usize).max(1)
            } else {
                (fc.cb_hi as usize).max((fc.cb_lo as usize).saturating_add(min_to_b as usize))
            };
            if act_min_b <= max_b_s {
                if fc.is_sub_delta() {
                    let mut p_self = 0.0f32;
                    let mut has_self = false;
                    for (&to_u16, &ep) in edge_to[ge0..ge1].iter().zip(&edge_prob[ge0..ge1]) {
                        if to_u16 as usize == s {
                            p_self += ep;
                            has_self = true;
                        }
                    }
                    let one_m_f = 1.0 - fc.frac;
                    let inv_denom = 1.0 / (1.0 - one_m_f * p_self).max(1e-7);
                    tmp_sub.push(SubDpAct {
                        min_b: act_min_b as u16,
                        aid: aid as u8,
                        has_self,
                        c_cur: one_m_f * inv_denom,
                        c_prev: fc.frac * inv_denom,
                        e0: ge0 as u32,
                        e1: ge1 as u32,
                    });
                } else {
                    tmp_paid.push(DpAct {
                        min_b: act_min_b as u16,
                        cb_lo: fc.cb_lo,
                        cb_hi: fc.cb_hi,
                        frac: fc.frac,
                        aid: aid as u8,
                        e0: ge0 as u32,
                        e1: ge1 as u32,
                    });
                }
            }
        }

        tmp_paid.sort_unstable_by_key(|a| (a.min_b, a.cb_hi));
        tmp_sub.sort_unstable_by_key(|a| a.min_b);
        paid_acts.extend_from_slice(&tmp_paid);
        sub_acts.extend_from_slice(&tmp_sub);

        let has_any_unrev = !tmp_unrev.is_empty();
        if has_any_unrev {
            unrev_states.push(s);
            unrev_act_off.push(unrev_acts.len() as u32);
            unrev_acts.extend_from_slice(&tmp_unrev);
        }
        let has_paid = paid_acts.len() > (paid_off[s] as usize);
        let has_sub = sub_acts.len() > (sub_off[s] as usize);
        if has_sub {
            sub_active_states.push(s);
        }
        if has_paid || has_sub || has_any_unrev || (s == 0 && !step0_free_acts.is_empty()) {
            active_states.push(s);
        }
    }
    paid_off[n] = paid_acts.len() as u32;
    sub_off[n] = sub_acts.len() as u32;
    unrev_act_off.push(unrev_acts.len() as u32);

    let goal_states: Vec<usize> = (0..n).filter(|&s| graph.is_goal[s]).collect();
    let max_cb = paid_acts
        .iter()
        .map(|a| a.cb_hi as usize)
        .max()
        .unwrap_or(1)
        .max(1);
    let ring_rows = if num_buckets == 0 {
        1
    } else {
        max_cb.min(num_buckets) + 1
    };

    let avail_par = std::thread::available_parallelism().map_or(1, |p| p.get());
    let num_threads =
        if num_buckets >= 4 && active_states.len() >= 8_192 && graph.edge_to.len() >= 800_000 {
            avail_par.min(4)
        } else if num_buckets >= 16 && active_states.len() >= 2_048 {
            avail_par.min(2)
        } else {
            1
        };

    let pol_stride = num_buckets + 1;
    let mut pol: Vec<u8> = if need_policy {
        vec![u8::MAX; n * pol_stride]
    } else {
        Vec::new()
    };
    let mut start_curve = vec![0.0f32; num_buckets + 1];

    if num_threads >= 2 {
        // Safe lock-free parallel sweep over rolling ring buffer `dp_atomic` (`ring_rows * n`)
        // and disjoint state-major `&mut [u8]` slices of `pol` (ZERO duplicate 3.78 MB copy,
        // ZERO `unsafe`, MSRV 1.93 compliant, and adjacent `(s, b-1)/(s, b)` cache lines!).
        let dp_atomic: Vec<AtomicU32> = (0..(ring_rows * n)).map(|_| AtomicU32::new(0)).collect();
        let dp_ref: &[AtomicU32] = &dp_atomic;
        let start_curve_atomic: Vec<AtomicU32> =
            (0..=num_buckets).map(|_| AtomicU32::new(0)).collect();
        let start_curve_ref: &[AtomicU32] = &start_curve_atomic;

        // Base case b = 0 on main thread
        let one_bits = 1.0f32.to_bits();
        for &gs in &goal_states {
            dp_ref[gs].store(one_bits, Ordering::Relaxed);
        }
        for (ui, &s) in unrev_states.iter().enumerate() {
            if min_lucky_b[s] > 0 {
                continue;
            }
            let mut best_p = f32::from_bits(dp_ref[s].load(Ordering::Relaxed));
            let mut best_act = if need_policy {
                pol[s * pol_stride]
            } else {
                u8::MAX
            };
            let u0 = unrev_act_off[ui] as usize;
            let u1 = unrev_act_off[ui + 1] as usize;
            for act in &unrev_acts[u0..u1] {
                let mut p_acc = 0.0f32;
                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                    .iter()
                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                {
                    p_acc += ep * f32::from_bits(dp_ref[to_u16 as usize].load(Ordering::Relaxed));
                }
                if is_strictly_better_prob(p_acc, best_p) {
                    best_p = p_acc;
                    best_act = act.aid;
                }
            }
            dp_ref[s].store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            if need_policy {
                pol[s * pol_stride] = best_act;
            }
        }
        if !step0_free_acts.is_empty() && !graph.is_goal[0] {
            let mut best_p = f32::from_bits(dp_ref[0].load(Ordering::Relaxed));
            let mut best_act = if need_policy { pol[0] } else { u8::MAX };
            for act in &step0_free_acts {
                let mut p_acc = 0.0f32;
                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                    .iter()
                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                {
                    p_acc += ep * f32::from_bits(dp_ref[to_u16 as usize].load(Ordering::Relaxed));
                }
                if is_strictly_better_prob(p_acc, best_p) {
                    best_p = p_acc;
                    best_act = act.aid;
                }
            }
            dp_ref[0].store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            if need_policy {
                pol[0] = best_act;
            }
        }
        start_curve_ref[0].store(dp_ref[0].load(Ordering::Relaxed), Ordering::Relaxed);

        #[repr(align(64))]
        struct CacheLineUsize(AtomicUsize);

        struct SpinBarrier {
            n: usize,
            arrived: CacheLineUsize,
            generation: CacheLineUsize,
        }
        impl SpinBarrier {
            fn new(n: usize) -> Self {
                Self {
                    n,
                    arrived: CacheLineUsize(AtomicUsize::new(0)),
                    generation: CacheLineUsize(AtomicUsize::new(0)),
                }
            }
            #[inline]
            fn wait(&self) {
                let cur_gen = self.generation.0.load(Ordering::Acquire);
                if self.arrived.0.fetch_add(1, Ordering::AcqRel) + 1 == self.n {
                    self.arrived.0.store(0, Ordering::Relaxed);
                    self.generation
                        .0
                        .store(cur_gen.wrapping_add(1), Ordering::Release);
                } else {
                    let mut spins = 0u32;
                    while self.generation.0.load(Ordering::Acquire) == cur_gen {
                        if spins < 8192 {
                            std::hint::spin_loop();
                            spins += 1;
                        } else {
                            std::thread::yield_now();
                        }
                    }
                }
            }
        }

        // Partition state IDs along 16-state (64-byte cache-line) boundaries balanced by action
        // count so NO two threads ever false-share a cache line in `dp_ref`, rounding UP so
        // `state_cuts[1] >= 16.min(n) >= 1` and thread 0 always owns state 0.
        let state_cuts =
            compute_parallel_state_cuts(n, &active_states, &paid_off, &sub_off, num_threads);

        let has_unrev = !unrev_states.is_empty();
        let has_sub = !sub_active_states.is_empty();
        let has_step0_free = !step0_free_acts.is_empty() && !graph.is_goal[0];
        let barrier = SpinBarrier::new(num_threads);
        let sub_changed: [AtomicBool; 3] = [
            AtomicBool::new(false),
            AtomicBool::new(false),
            AtomicBool::new(false),
        ];

        let paid_ref = &paid_acts;
        let paid_off_ref = &paid_off;
        let sub_ref = &sub_acts;
        let sub_off_ref = &sub_off;
        let min_lucky_ref = &min_lucky_b;
        let max_useful_ref = &max_useful_b;
        let active_ref = &active_states;
        let sub_active_ref = &sub_active_states;
        let goal_ref = &goal_states;
        let unrev_ref = &unrev_states;
        let unrev_off_ref = &unrev_act_off;
        let unrev_acts_ref = &unrev_acts;
        let step0_ref = &step0_free_acts;
        let barrier_ref = &barrier;
        let sub_changed_ref = &sub_changed;

        // Split `pol` cleanly into disjoint `&mut [u8]` slices matching `state_cuts[t]..state_cuts[t+1]`.
        let mut pol_chunks: Vec<&mut [u8]> = Vec::with_capacity(num_threads);
        if need_policy {
            let mut rem: &mut [u8] = &mut pol;
            for t in 0..num_threads {
                let len = (state_cuts[t + 1] - state_cuts[t]) * pol_stride;
                let (head, tail) = rem.split_at_mut(len);
                pol_chunks.push(head);
                rem = tail;
            }
        } else {
            for _ in 0..num_threads {
                pol_chunks.push(&mut []);
            }
        }

        std::thread::scope(|scope| {
            for (t, my_pol) in pol_chunks.into_iter().enumerate() {
                let s_lo = state_cuts[t];
                let s_hi = state_cuts[t + 1];
                let a_lo = active_ref.partition_point(|&s| s < s_lo);
                let a_hi = active_ref.partition_point(|&s| s < s_hi);
                let sa_lo = sub_active_ref.partition_point(|&s| s < s_lo);
                let sa_hi = sub_active_ref.partition_point(|&s| s < s_hi);
                let g_lo = goal_ref.partition_point(|&s| s < s_lo);
                let g_hi = goal_ref.partition_point(|&s| s < s_hi);
                let u_lo = unrev_ref.partition_point(|&s| s < s_lo);
                let u_hi = unrev_ref.partition_point(|&s| s < s_hi);

                scope.spawn(move || {
                    let my_active = &active_ref[a_lo..a_hi];
                    let my_sub_active = &sub_active_ref[sa_lo..sa_hi];
                    let my_goals = &goal_ref[g_lo..g_hi];
                    let my_sub_ai_lo = sub_off_ref[s_lo] as usize;
                    let my_sub_ai_hi = sub_off_ref[s_hi] as usize;
                    let mut my_sub_prev_term: Vec<f32> =
                        vec![0.0f32; my_sub_ai_hi.saturating_sub(my_sub_ai_lo)];
                    let mut my_bucket_sub_active: Vec<usize> =
                        Vec::with_capacity(my_sub_active.len());
                    let mut row_off = [0usize; DEFAULT_BUDGET_BUCKETS + 1];

                    for b in 1..=num_buckets {
                        let max_k = b.min(max_cb);
                        for (k, slot) in row_off.iter_mut().enumerate().take(max_k + 1) {
                            *slot = ((b - k) % ring_rows) * n;
                        }
                        let row = row_off[0];
                        let prev_row = row_off[1];

                        for &gs in my_goals {
                            dp_ref[row + gs].store(one_bits, Ordering::Relaxed);
                        }

                        // Pass 1: Paid (`c >= delta`) actions reading completed rows `< b` via `row_off` LUT
                        // and split `acc_lo`/`acc_hi` FMA accumulators (zero 64-bit `% ring_rows` divq!).
                        if need_policy {
                            for &s in my_active {
                                if b < (min_lucky_ref[s] as usize)
                                    || b > (max_useful_ref[s] as usize)
                                {
                                    continue;
                                }
                                let p_idx = (s - s_lo) * pol_stride + b;
                                let prev_p =
                                    f32::from_bits(dp_ref[prev_row + s].load(Ordering::Relaxed));
                                let prev_act = my_pol[p_idx - 1];
                                if prev_p >= 1.0 - 1e-6 {
                                    dp_ref[row + s].store(one_bits, Ordering::Relaxed);
                                    my_pol[p_idx] = prev_act;
                                    continue;
                                }
                                let mut best_p = prev_p;
                                let mut best_act = prev_act;
                                let i0 = paid_off_ref[s] as usize;
                                let i1 = paid_off_ref[s + 1] as usize;
                                for act in &paid_ref[i0..i1] {
                                    if (act.min_b as usize) > b {
                                        break;
                                    }
                                    let p_acc = if act.frac == 0.0 {
                                        let rem_slice = &dp_ref[row_off[act.cb_lo as usize]..];
                                        let mut acc = 0.0f32;
                                        for (&to_u16, &ep) in edge_to
                                            [(act.e0 as usize)..(act.e1 as usize)]
                                            .iter()
                                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                        {
                                            acc += ep
                                                * f32::from_bits(
                                                    rem_slice[to_u16 as usize]
                                                        .load(Ordering::Relaxed),
                                                );
                                        }
                                        acc
                                    } else {
                                        let lo_slice = &dp_ref[row_off[act.cb_lo as usize]..];
                                        let hi_slice = &dp_ref[row_off[act.cb_hi as usize]..];
                                        let w_lo = 1.0 - act.frac;
                                        let w_hi = act.frac;
                                        let mut acc_lo = 0.0f32;
                                        let mut acc_hi = 0.0f32;
                                        for (&to_u16, &ep) in edge_to
                                            [(act.e0 as usize)..(act.e1 as usize)]
                                            .iter()
                                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                        {
                                            let to = to_u16 as usize;
                                            acc_lo += ep
                                                * f32::from_bits(
                                                    lo_slice[to].load(Ordering::Relaxed),
                                                );
                                            acc_hi += ep
                                                * f32::from_bits(
                                                    hi_slice[to].load(Ordering::Relaxed),
                                                );
                                        }
                                        w_lo * acc_lo + w_hi * acc_hi
                                    };
                                    if is_strictly_better_prob(p_acc, best_p) {
                                        best_p = p_acc;
                                        best_act = act.aid;
                                        if best_p >= 1.0 - 1e-6 {
                                            break;
                                        }
                                    }
                                }
                                dp_ref[row + s]
                                    .store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                                my_pol[p_idx] = best_act;
                            }
                        } else {
                            for &s in my_active {
                                if b < (min_lucky_ref[s] as usize)
                                    || b > (max_useful_ref[s] as usize)
                                {
                                    continue;
                                }
                                let prev_p =
                                    f32::from_bits(dp_ref[prev_row + s].load(Ordering::Relaxed));
                                if prev_p >= 1.0 - 1e-6 {
                                    dp_ref[row + s].store(one_bits, Ordering::Relaxed);
                                    continue;
                                }
                                let mut best_p = prev_p;
                                let i0 = paid_off_ref[s] as usize;
                                let i1 = paid_off_ref[s + 1] as usize;
                                for act in &paid_ref[i0..i1] {
                                    if (act.min_b as usize) > b {
                                        break;
                                    }
                                    let p_acc = if act.frac == 0.0 {
                                        let rem_slice = &dp_ref[row_off[act.cb_lo as usize]..];
                                        let mut acc = 0.0f32;
                                        for (&to_u16, &ep) in edge_to
                                            [(act.e0 as usize)..(act.e1 as usize)]
                                            .iter()
                                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                        {
                                            acc += ep
                                                * f32::from_bits(
                                                    rem_slice[to_u16 as usize]
                                                        .load(Ordering::Relaxed),
                                                );
                                        }
                                        acc
                                    } else {
                                        let lo_slice = &dp_ref[row_off[act.cb_lo as usize]..];
                                        let hi_slice = &dp_ref[row_off[act.cb_hi as usize]..];
                                        let w_lo = 1.0 - act.frac;
                                        let w_hi = act.frac;
                                        let mut acc_lo = 0.0f32;
                                        let mut acc_hi = 0.0f32;
                                        for (&to_u16, &ep) in edge_to
                                            [(act.e0 as usize)..(act.e1 as usize)]
                                            .iter()
                                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                        {
                                            let to = to_u16 as usize;
                                            acc_lo += ep
                                                * f32::from_bits(
                                                    lo_slice[to].load(Ordering::Relaxed),
                                                );
                                            acc_hi += ep
                                                * f32::from_bits(
                                                    hi_slice[to].load(Ordering::Relaxed),
                                                );
                                        }
                                        w_lo * acc_lo + w_hi * acc_hi
                                    };
                                    if p_acc > best_p {
                                        best_p = p_acc;
                                        if best_p >= 1.0 - 1e-6 {
                                            break;
                                        }
                                    }
                                }
                                dp_ref[row + s]
                                    .store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                            }
                        }

                        if has_sub && t == 0 {
                            sub_changed_ref[0].store(false, Ordering::Relaxed);
                            sub_changed_ref[1].store(false, Ordering::Relaxed);
                            sub_changed_ref[2].store(false, Ordering::Relaxed);
                        }
                        if has_unrev || has_sub || has_step0_free {
                            barrier_ref.wait();
                        }

                        let run_unrev =
                            |pol_slice: &mut [u8], u_lo_i: usize, u_hi_i: usize| -> bool {
                                let mut changed = false;
                                for ui in u_lo_i..u_hi_i {
                                    let s = unrev_ref[ui];
                                    if b < (min_lucky_ref[s] as usize)
                                        || b > (max_useful_ref[s] as usize)
                                    {
                                        continue;
                                    }
                                    let old_p =
                                        f32::from_bits(dp_ref[row + s].load(Ordering::Relaxed));
                                    if old_p >= 1.0 - 1e-6 {
                                        continue;
                                    }
                                    let p_idx = (s - s_lo) * pol_stride + b;
                                    let mut best_p = old_p;
                                    let mut best_act = if need_policy {
                                        pol_slice[p_idx]
                                    } else {
                                        u8::MAX
                                    };
                                    let u0 = unrev_off_ref[ui] as usize;
                                    let u1 = unrev_off_ref[ui + 1] as usize;
                                    for act in &unrev_acts_ref[u0..u1] {
                                        let mut p_acc = 0.0f32;
                                        for (&to_u16, &ep) in edge_to
                                            [(act.e0 as usize)..(act.e1 as usize)]
                                            .iter()
                                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                        {
                                            p_acc += ep
                                                * f32::from_bits(
                                                    dp_ref[row + (to_u16 as usize)]
                                                        .load(Ordering::Relaxed),
                                                );
                                        }
                                        if is_strictly_better_prob(p_acc, best_p) {
                                            best_p = p_acc;
                                            best_act = act.aid;
                                        }
                                    }
                                    let clamped = best_p.clamp(0.0, 1.0);
                                    if clamped > old_p {
                                        if clamped - old_p > 1e-5 || old_p == 0.0 {
                                            changed = true;
                                        }
                                        dp_ref[row + s].store(clamped.to_bits(), Ordering::Relaxed);
                                        if need_policy {
                                            pol_slice[p_idx] = best_act;
                                        }
                                    }
                                }
                                changed
                            };

                        if has_unrev {
                            let _ = run_unrev(my_pol, u_lo, u_hi);
                            if has_sub || has_step0_free {
                                barrier_ref.wait();
                            }
                        }

                        // Pass 1b (P5-3): Pre-filter `my_bucket_sub_active` and precompute
                        // `my_sub_prev_term` ONCE per bucket (zero `prev_row` reads or divisions
                        // inside the up-to-128 inner sweeps!) and skip `run_unrev` when unchanged!
                        if has_sub {
                            let cur_slice = &dp_ref[row..row + n];
                            let prev_slice = &dp_ref[prev_row..prev_row + n];
                            my_bucket_sub_active.clear();
                            for &s in my_sub_active.iter().rev() {
                                if b < (min_lucky_ref[s] as usize)
                                    || b > (max_useful_ref[s] as usize)
                                {
                                    continue;
                                }
                                if f32::from_bits(cur_slice[s].load(Ordering::Relaxed))
                                    >= 1.0 - 1e-6
                                {
                                    continue;
                                }
                                my_bucket_sub_active.push(s);
                                let i0 = sub_off_ref[s] as usize;
                                let i1 = sub_off_ref[s + 1] as usize;
                                for ai in i0..i1 {
                                    let act = sub_ref[ai];
                                    if (act.min_b as usize) > b {
                                        break;
                                    }
                                    let mut sum_prev = 0.0f32;
                                    for (&to_u16, &ep) in edge_to
                                        [(act.e0 as usize)..(act.e1 as usize)]
                                        .iter()
                                        .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                    {
                                        sum_prev += ep
                                            * f32::from_bits(
                                                prev_slice[to_u16 as usize].load(Ordering::Relaxed),
                                            );
                                    }
                                    my_sub_prev_term[ai - my_sub_ai_lo] = act.c_prev * sum_prev;
                                }
                            }

                            for sweep in 0..128usize {
                                let cur_slot = sweep % 3;
                                let next_slot = (sweep + 1) % 3;
                                if t == 0 {
                                    sub_changed_ref[next_slot].store(false, Ordering::Relaxed);
                                }
                                let mut local_changed = false;
                                for &s in &my_bucket_sub_active {
                                    let old_p =
                                        f32::from_bits(cur_slice[s].load(Ordering::Relaxed));
                                    if old_p >= 1.0 - 1e-6 {
                                        continue;
                                    }
                                    let p_idx = (s - s_lo) * pol_stride + b;
                                    let mut best_p = old_p;
                                    let mut best_act =
                                        if need_policy { my_pol[p_idx] } else { u8::MAX };
                                    let i0 = sub_off_ref[s] as usize;
                                    let i1 = sub_off_ref[s + 1] as usize;
                                    for ai in i0..i1 {
                                        let act = sub_ref[ai];
                                        if (act.min_b as usize) > b {
                                            break;
                                        }
                                        let sum_cur = if !act.has_self {
                                            let mut acc = 0.0f32;
                                            for (&to_u16, &ep) in edge_to
                                                [(act.e0 as usize)..(act.e1 as usize)]
                                                .iter()
                                                .zip(
                                                    &edge_prob
                                                        [(act.e0 as usize)..(act.e1 as usize)],
                                                )
                                            {
                                                acc += ep
                                                    * f32::from_bits(
                                                        cur_slice[to_u16 as usize]
                                                            .load(Ordering::Relaxed),
                                                    );
                                            }
                                            acc
                                        } else {
                                            let mut acc = 0.0f32;
                                            for (&to_u16, &ep) in edge_to
                                                [(act.e0 as usize)..(act.e1 as usize)]
                                                .iter()
                                                .zip(
                                                    &edge_prob
                                                        [(act.e0 as usize)..(act.e1 as usize)],
                                                )
                                            {
                                                let to = to_u16 as usize;
                                                if to != s {
                                                    acc += ep
                                                        * f32::from_bits(
                                                            cur_slice[to].load(Ordering::Relaxed),
                                                        );
                                                }
                                            }
                                            acc
                                        };
                                        let p_acc = act.c_cur * sum_cur
                                            + my_sub_prev_term[ai - my_sub_ai_lo];
                                        if need_policy {
                                            if is_strictly_better_prob(p_acc, best_p) {
                                                best_p = p_acc;
                                                best_act = act.aid;
                                                if best_p >= 1.0 - 1e-6 {
                                                    break;
                                                }
                                            }
                                        } else if p_acc > best_p {
                                            best_p = p_acc;
                                            if best_p >= 1.0 - 1e-6 {
                                                break;
                                            }
                                        }
                                    }
                                    let clamped = best_p.clamp(0.0, 1.0);
                                    if clamped > old_p {
                                        if clamped - old_p > 1e-5 || old_p == 0.0 {
                                            local_changed = true;
                                        }
                                        cur_slice[s].store(clamped.to_bits(), Ordering::Relaxed);
                                        if need_policy {
                                            my_pol[p_idx] = best_act;
                                        }
                                    }
                                }
                                if local_changed {
                                    sub_changed_ref[cur_slot].store(true, Ordering::Relaxed);
                                }
                                barrier_ref.wait();
                                if !sub_changed_ref[cur_slot].load(Ordering::Relaxed) {
                                    break;
                                }
                                if has_unrev {
                                    let _ = run_unrev(my_pol, u_lo, u_hi);
                                    barrier_ref.wait();
                                }
                            }
                        }

                        if has_step0_free && t == 0 {
                            let mut best_p = f32::from_bits(dp_ref[row].load(Ordering::Relaxed));
                            let mut best_act = if need_policy { my_pol[b] } else { u8::MAX };
                            for act in step0_ref {
                                let mut p_acc = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    p_acc += ep
                                        * f32::from_bits(
                                            dp_ref[row + (to_u16 as usize)].load(Ordering::Relaxed),
                                        );
                                }
                                if is_strictly_better_prob(p_acc, best_p) {
                                    best_p = p_acc;
                                    best_act = act.aid;
                                }
                            }
                            dp_ref[row].store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                            if need_policy {
                                my_pol[b] = best_act;
                            }
                        }

                        if t == 0 {
                            start_curve_ref[b]
                                .store(dp_ref[row].load(Ordering::Relaxed), Ordering::Relaxed);
                        }
                        barrier_ref.wait();
                    }
                });
            }
        });

        for b in 0..=num_buckets {
            start_curve[b] = f32::from_bits(start_curve_atomic[b].load(Ordering::Relaxed));
        }
    } else {
        // Single-threaded fast path over compact rolling ring buffer `dp` (`ring_rows * n`)
        let mut dp = vec![0.0f32; ring_rows * n];
        for &gs in &goal_states {
            dp[gs] = 1.0;
        }
        let mut row_off = [0usize; DEFAULT_BUDGET_BUCKETS + 1];
        let mut sub_prev_term: Vec<f32> = vec![0.0f32; sub_acts.len()];
        let mut bucket_sub_active: Vec<usize> = Vec::with_capacity(sub_active_states.len());

        for b in 0..=num_buckets {
            let max_k = b.min(max_cb);
            for (k, slot) in row_off.iter_mut().enumerate().take(max_k + 1) {
                *slot = ((b - k) % ring_rows) * n;
            }
            let row = row_off[0];

            if b >= 1 {
                let prev_row = row_off[1];

                for &gs in &goal_states {
                    dp[row + gs] = 1.0;
                }

                // Pass 1 (P5-4): Paid (`c >= delta`) actions via `row_off` LUT & split FMA accumulators.
                if need_policy {
                    for &s in &active_states {
                        if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                            continue;
                        }
                        let p_idx = s * pol_stride + b;
                        let prev_p = dp[prev_row + s];
                        let prev_act = pol[p_idx - 1];
                        if prev_p >= 1.0 - 1e-6 {
                            dp[row + s] = 1.0;
                            pol[p_idx] = prev_act;
                            continue;
                        }
                        let mut best_p = prev_p;
                        let mut best_act = prev_act;
                        let i0 = paid_off[s] as usize;
                        let i1 = paid_off[s + 1] as usize;
                        for act in &paid_acts[i0..i1] {
                            if (act.min_b as usize) > b {
                                break;
                            }
                            let p_acc = if act.frac == 0.0 {
                                let rem_slice = &dp[row_off[act.cb_lo as usize]..];
                                let mut acc = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    acc += ep * rem_slice[to_u16 as usize];
                                }
                                acc
                            } else {
                                let lo_slice = &dp[row_off[act.cb_lo as usize]..];
                                let hi_slice = &dp[row_off[act.cb_hi as usize]..];
                                let w_lo = 1.0 - act.frac;
                                let w_hi = act.frac;
                                let mut acc_lo = 0.0f32;
                                let mut acc_hi = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    let to = to_u16 as usize;
                                    acc_lo += ep * lo_slice[to];
                                    acc_hi += ep * hi_slice[to];
                                }
                                w_lo * acc_lo + w_hi * acc_hi
                            };
                            if is_strictly_better_prob(p_acc, best_p) {
                                best_p = p_acc;
                                best_act = act.aid;
                                if best_p >= 1.0 - 1e-6 {
                                    break;
                                }
                            }
                        }
                        dp[row + s] = best_p.clamp(0.0, 1.0);
                        pol[p_idx] = best_act;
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
                        let i0 = paid_off[s] as usize;
                        let i1 = paid_off[s + 1] as usize;
                        for act in &paid_acts[i0..i1] {
                            if (act.min_b as usize) > b {
                                break;
                            }
                            let p_acc = if act.frac == 0.0 {
                                let rem_slice = &dp[row_off[act.cb_lo as usize]..];
                                let mut acc = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    acc += ep * rem_slice[to_u16 as usize];
                                }
                                acc
                            } else {
                                let lo_slice = &dp[row_off[act.cb_lo as usize]..];
                                let hi_slice = &dp[row_off[act.cb_hi as usize]..];
                                let w_lo = 1.0 - act.frac;
                                let w_hi = act.frac;
                                let mut acc_lo = 0.0f32;
                                let mut acc_hi = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    let to = to_u16 as usize;
                                    acc_lo += ep * lo_slice[to];
                                    acc_hi += ep * hi_slice[to];
                                }
                                w_lo * acc_lo + w_hi * acc_hi
                            };
                            if p_acc > best_p {
                                best_p = p_acc;
                                if best_p >= 1.0 - 1e-6 {
                                    break;
                                }
                            }
                        }
                        dp[row + s] = best_p.clamp(0.0, 1.0);
                    }
                }
            }

            // Helper closure for pre-indexed 0-cost unveil actions (`unrev_states`).
            let run_unrev_st = |dp_buf: &mut [f32], pol_buf: &mut [u8]| -> (f32, bool) {
                let mut max_diff = 0.0f32;
                let mut newly_pos = false;
                for (ui, &s) in unrev_states.iter().enumerate() {
                    if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                        continue;
                    }
                    let old_p = dp_buf[row + s];
                    if old_p >= 1.0 - 1e-6 {
                        continue;
                    }
                    let p_idx = s * pol_stride + b;
                    let mut best_p = old_p;
                    let mut best_act = if need_policy { pol_buf[p_idx] } else { u8::MAX };
                    let u0 = unrev_act_off[ui] as usize;
                    let u1 = unrev_act_off[ui + 1] as usize;
                    for act in &unrev_acts[u0..u1] {
                        let mut p_acc = 0.0f32;
                        for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                            .iter()
                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                        {
                            p_acc += ep * dp_buf[row + (to_u16 as usize)];
                        }
                        if is_strictly_better_prob(p_acc, best_p) {
                            best_p = p_acc;
                            best_act = act.aid;
                        }
                    }
                    let clamped = best_p.clamp(0.0, 1.0);
                    if clamped > old_p {
                        let diff = clamped - old_p;
                        if diff > max_diff {
                            max_diff = diff;
                        }
                        if old_p == 0.0 {
                            newly_pos = true;
                        }
                        dp_buf[row + s] = clamped;
                        if need_policy {
                            pol_buf[p_idx] = best_act;
                        }
                    }
                }
                (max_diff, newly_pos)
            };

            if !unrev_states.is_empty() {
                let _ = run_unrev_st(&mut dp, &mut pol);
            }

            // Pass 1b (P5-3): Pre-filter `bucket_sub_active` and cache `sub_prev_term` ONCE per
            // bucket (zero `prev_row` reads or divisions inside inner sweeps!) and skip `run_unrev_st`
            // when zero sub-delta states changed!
            if b >= 1 && !sub_active_states.is_empty() {
                let prev_row = row_off[1];
                let has_unrev_st = !unrev_states.is_empty();
                bucket_sub_active.clear();
                for &s in sub_active_states.iter().rev() {
                    if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                        continue;
                    }
                    if dp[row + s] >= 1.0 - 1e-6 {
                        continue;
                    }
                    bucket_sub_active.push(s);
                    let i0 = sub_off[s] as usize;
                    let i1 = sub_off[s + 1] as usize;
                    for ai in i0..i1 {
                        let act = sub_acts[ai];
                        if (act.min_b as usize) > b {
                            break;
                        }
                        let mut sum_prev = 0.0f32;
                        for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                            .iter()
                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                        {
                            sum_prev += ep * dp[prev_row + (to_u16 as usize)];
                        }
                        sub_prev_term[ai] = act.c_prev * sum_prev;
                    }
                }

                for _sweep in 0..128usize {
                    let mut max_diff = 0.0f32;
                    let mut newly_pos = false;
                    for &s in &bucket_sub_active {
                        let old_p = dp[row + s];
                        if old_p >= 1.0 - 1e-6 {
                            continue;
                        }
                        let p_idx = s * pol_stride + b;
                        let mut best_p = old_p;
                        let mut best_act = if need_policy { pol[p_idx] } else { u8::MAX };
                        let i0 = sub_off[s] as usize;
                        let i1 = sub_off[s + 1] as usize;
                        for ai in i0..i1 {
                            let act = sub_acts[ai];
                            if (act.min_b as usize) > b {
                                break;
                            }
                            let sum_cur = if !act.has_self {
                                let mut acc = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    acc += ep * dp[row + (to_u16 as usize)];
                                }
                                acc
                            } else {
                                let mut acc = 0.0f32;
                                for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                                    .iter()
                                    .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                {
                                    let to = to_u16 as usize;
                                    if to != s {
                                        acc += ep * dp[row + to];
                                    }
                                }
                                acc
                            };
                            let p_acc = act.c_cur * sum_cur + sub_prev_term[ai];
                            if need_policy {
                                if is_strictly_better_prob(p_acc, best_p) {
                                    best_p = p_acc;
                                    best_act = act.aid;
                                    if best_p >= 1.0 - 1e-6 {
                                        break;
                                    }
                                }
                            } else if p_acc > best_p {
                                best_p = p_acc;
                                if best_p >= 1.0 - 1e-6 {
                                    break;
                                }
                            }
                        }
                        let clamped = best_p.clamp(0.0, 1.0);
                        if clamped > old_p {
                            let diff = clamped - old_p;
                            if diff > max_diff {
                                max_diff = diff;
                            }
                            if old_p == 0.0 {
                                newly_pos = true;
                            }
                            dp[row + s] = clamped;
                            if need_policy {
                                pol[p_idx] = best_act;
                            }
                        }
                    }
                    if max_diff <= 1e-5 && !newly_pos {
                        break;
                    }
                    if has_unrev_st {
                        let _ = run_unrev_st(&mut dp, &mut pol);
                    }
                }
            }

            // Pass 2b: Step-0 0-cost DAG sweep (OwnedFree & free Unveil).
            if !step0_free_acts.is_empty() && !graph.is_goal[0] {
                let mut best_p = dp[row];
                let mut best_act = if need_policy { pol[b] } else { u8::MAX };
                for act in &step0_free_acts {
                    let mut p_acc = 0.0f32;
                    for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                        .iter()
                        .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                    {
                        p_acc += ep * dp[row + (to_u16 as usize)];
                    }
                    if is_strictly_better_prob(p_acc, best_p) {
                        best_p = p_acc;
                        best_act = act.aid;
                    }
                }
                dp[row] = best_p.clamp(0.0, 1.0);
                if need_policy {
                    pol[b] = best_act;
                }
            }

            start_curve[b] = dp[row];
        }
    }

    // Forward-fill policy above `max_useful_b[s]` (contiguous slice fill!) so fallback / mid-craft
    // queries NEVER hit `u8::MAX` holes!
    if need_policy && num_buckets > 0 {
        for (s, &ub_u16) in max_useful_b.iter().enumerate() {
            let ub = ub_u16 as usize;
            if ub < num_buckets {
                let base = s * pol_stride;
                let fill_act = pol[base + ub];
                if fill_act != u8::MAX {
                    pol[(base + ub + 1)..(base + pol_stride)].fill(fill_act);
                }
            }
        }
    }

    (start_curve, pol, delta, num_buckets)
}

/// Reusable scratch buffers for `expected_policy_visits` (P5-11: lazy `inv_non_self` and
/// `O(|visited|)` resets across SSF subgradient iterations!).
struct VisitScratch {
    visits: Vec<f64>,
    inv_non_self: Vec<f64>,
    inv_stamp: Vec<u32>,
    frontier: Vec<f64>,
    next_frontier: Vec<f64>,
    active: Vec<u32>,
    next_active: Vec<u32>,
    in_next: Vec<u32>,
    touched: Vec<u32>,
    touched_stamp: Vec<u32>,
    call_stamp: u32,
    step_stamp: u32,
}

impl VisitScratch {
    fn new(n: usize) -> Self {
        Self {
            visits: vec![0.0; n],
            inv_non_self: vec![0.0; n],
            inv_stamp: vec![0; n],
            frontier: vec![0.0; n],
            next_frontier: vec![0.0; n],
            active: Vec::with_capacity(128),
            next_active: Vec::with_capacity(128),
            in_next: vec![0; n],
            touched: Vec::with_capacity(256),
            touched_stamp: vec![0; n],
            call_stamp: 0,
            step_stamp: 0,
        }
    }
}

/// Computes expected state visit counts under deterministic `policy_sa` starting at node `0`
/// into `scratch` (lazy `inv_non_self` + `O(|touched|)` resets, zero per-call Vec allocations!).
fn expected_policy_visits_into(graph: &MdpGraph, policy_sa: &[u32], scratch: &mut VisitScratch) {
    let n = graph.states.len();
    // O(|touched|) reset of previous call's visits and any leftover frontier mass.
    for &s_u32 in &scratch.touched {
        scratch.visits[s_u32 as usize] = 0.0;
    }
    scratch.touched.clear();
    for &s_u32 in &scratch.active {
        scratch.frontier[s_u32 as usize] = 0.0;
    }
    scratch.active.clear();
    scratch.next_active.clear();

    if n == 0 || graph.is_goal[0] {
        return;
    }

    scratch.call_stamp = scratch.call_stamp.wrapping_add(1);
    if scratch.call_stamp == 0 {
        scratch.inv_stamp.fill(0);
        scratch.touched_stamp.fill(0);
        scratch.call_stamp = 1;
    }
    let c_stamp = scratch.call_stamp;

    scratch.frontier[0] = 1.0;
    scratch.active.push(0);
    let mut remaining_mass = 1.0f64;
    let mut goal_mass = 0.0f64;

    for _step in 1..=5_000u32 {
        scratch.step_stamp = scratch.step_stamp.wrapping_add(1);
        if scratch.step_stamp == 0 {
            scratch.in_next.fill(0);
            scratch.step_stamp = 1;
        }
        let s_stamp = scratch.step_stamp;
        let mut active_mass = 0.0f64;
        scratch.next_active.clear();

        for idx in 0..scratch.active.len() {
            let s = scratch.active[idx] as usize;
            let m = scratch.frontier[s];
            scratch.frontier[s] = 0.0;
            if m <= 1e-13 || graph.is_goal[s] {
                continue;
            }
            let sa_u32 = policy_sa[s];
            if sa_u32 == u32::MAX {
                continue;
            }
            let sa = sa_u32 as usize;
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            if scratch.inv_stamp[s] != c_stamp {
                scratch.inv_stamp[s] = c_stamp;
                let mut p_self = 0.0f64;
                for e in e0..e1 {
                    if graph.edge_to[e] as usize == s {
                        p_self += graph.edge_prob[e] as f64;
                    }
                }
                scratch.inv_non_self[s] = if p_self < 1.0 - 1e-9 {
                    1.0 / (1.0 - p_self)
                } else {
                    0.0
                };
            }
            let inv = scratch.inv_non_self[s];
            if inv <= 0.0 {
                continue;
            }
            let eff_m = m * inv;
            if scratch.touched_stamp[s] != c_stamp {
                scratch.touched_stamp[s] = c_stamp;
                scratch.touched.push(s as u32);
            }
            scratch.visits[s] += eff_m;
            for e in e0..e1 {
                let to = graph.edge_to[e] as usize;
                if to == s {
                    continue;
                }
                let flow = eff_m * (graph.edge_prob[e] as f64);
                if graph.is_goal[to] {
                    goal_mass += flow;
                } else {
                    scratch.next_frontier[to] += flow;
                    active_mass += flow;
                    if scratch.in_next[to] != s_stamp {
                        scratch.in_next[to] = s_stamp;
                        scratch.next_active.push(to as u32);
                    }
                }
            }
        }

        std::mem::swap(&mut scratch.frontier, &mut scratch.next_frontier);
        std::mem::swap(&mut scratch.active, &mut scratch.next_active);
        remaining_mass = active_mass;
        if active_mass < 1e-7 || scratch.active.is_empty() {
            break;
        }
    }

    // Quasi-stationary geometric tail compensation for ultra-long horizon crafts (> 5,000 steps)
    // when a proper goal-absorbing fraction has already arrived (`goal_mass > 1e-9`).
    if remaining_mass >= 1e-7 && goal_mass > 1e-9 {
        let scale = 1.0 / goal_mass.clamp(1e-9, 1.0);
        for &s_u32 in &scratch.touched {
            scratch.visits[s_u32 as usize] *= scale;
        }
    }
}

/// Exact backward Gauss-Seidel Policy Evaluation for a fixed deterministic `policy_sa`,
/// returning the FULL `Vec<f64>` of exact expected costs `V_pi(0..n)` (with proper-policy
/// verification, compact division-free `PeNode` inner loop, and MacQueen-Porteus extrapolation).
fn evaluate_policy_ev_exact(
    graph: &MdpGraph,
    policy_sa: &[u32],
    action_costs: &[f64],
    max_sweeps: usize,
    eps: f64,
) -> Vec<f64> {
    let n = graph.states.len();
    if n == 0 {
        return Vec::new();
    }
    let proper = compute_proper_policy_states(graph, policy_sa);
    let edge_to = &graph.edge_to;
    let edge_prob = &graph.edge_prob;
    let mut v = vec![f64::INFINITY; n];
    let mut active = vec![false; n];
    let mut pe_nodes: Vec<PeNode> = Vec::with_capacity(n);

    for s in (0..n).rev() {
        if graph.is_goal[s] {
            v[s] = 0.0;
        } else if proper[s] && policy_sa[s] != u32::MAX {
            let sa = policy_sa[s] as usize;
            let cost = action_costs[graph.sa_action_id[sa] as usize];
            if !cost.is_finite() {
                continue;
            }
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            let mut p_self = 0.0f64;
            let mut has_self = false;
            for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                if to_u16 as usize == s {
                    p_self += ep as f64;
                    has_self = true;
                }
            }
            if p_self >= 1.0 - 1e-12 {
                continue;
            }
            let inv_non_self = if has_self { 1.0 / (1.0 - p_self) } else { 1.0 };
            v[s] = 0.0;
            active[s] = true;
            pe_nodes.push(PeNode {
                s: s as u32,
                e0: e0 as u32,
                e1: e1 as u32,
                scaled_cost: cost.max(0.0) * inv_non_self,
                inv_non_self,
                has_self,
            });
        }
    }
    if pe_nodes.is_empty() {
        return v;
    }

    let mut prev_d = vec![0.0f64; n];
    let mut cur_d = vec![0.0f64; n];
    let mut prev_d_valid = false;
    let mut since_jump = 0usize;

    for _ in 0..max_sweeps.max(1) {
        let mut max_delta = 0.0f64;
        for node in &pe_nodes {
            let s = node.s as usize;
            if !active[s] {
                cur_d[s] = 0.0;
                continue;
            }
            let e0 = node.e0 as usize;
            let e1 = node.e1 as usize;
            let q = if !node.has_self {
                let mut acc = node.scaled_cost;
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    acc += (ep as f64) * v[to_u16 as usize];
                }
                acc
            } else {
                let mut sum_other = 0.0f64;
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    let to = to_u16 as usize;
                    if to != s {
                        sum_other += (ep as f64) * v[to];
                    }
                }
                node.scaled_cost + sum_other * node.inv_non_self
            };
            if !q.is_finite() {
                v[s] = f64::INFINITY;
                active[s] = false;
                cur_d[s] = 0.0;
                continue;
            }
            let delta_s = q - v[s];
            cur_d[s] = delta_s;
            let abs_d = delta_s.abs();
            if abs_d > max_delta {
                max_delta = abs_d;
            }
            v[s] = q;
        }
        if max_delta <= eps {
            break;
        }
        since_jump += 1;
        if prev_d_valid && since_jump >= 16 {
            if try_macqueen_porteus_extrapolate(&mut v, &prev_d, &cur_d, &active) {
                prev_d_valid = false;
                since_jump = 0;
                continue;
            }
            since_jump = 8;
        }
        std::mem::swap(&mut prev_d, &mut cur_d);
        prev_d_valid = true;
    }

    v
}

pub(super) struct SsfSolveResult {
    pub(super) values: Vec<f64>,
    pub(super) policy: Vec<u8>,
    pub(super) sweeps: usize,
    pub(super) converged: bool,
    pub(super) shadow_prices: BTreeMap<String, f64>,
    pub(super) expected_usage: BTreeMap<String, f64>,
    pub(super) within_stock: bool,
}

/// **Solver 3 — Lagrangian SSF Solver (`solve_ssf_lagrangian`)**
///
/// Assumes `graph` was already filtered with hard zero-stock mask (`owned == 0` disallowed,
/// finite `base_stock_ssf`). Runs 15 subgradient iterations adjusting shadow prices `lambda_i`
/// in log-space using interned dense `0..M` currency IDs and `policy_sa` directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn solve_ssf_lagrangian_graph(
    graph: &MdpGraph,
    model: &BasePoolModel,
    pool: &CraftPool,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    config: &CraftSolverConfig,
) -> SsfSolveResult {
    let iters = config.ssf_subgradient_iters.max(1);
    let can_reach = compute_goal_reachability(graph);

    // Intern canonical currency names to dense `0..M` IDs (eliminating all String/BTreeMap ops
    // inside the 15-iteration Lagrangian subgradient hot loop!).
    let mut mat_names: Vec<String> = Vec::new();
    let mut mat_name_to_id: HashMap<String, usize> = HashMap::new();
    let mut stock_limits: Vec<f64> = Vec::new();
    let mut intern_mat = |name: String, stock: f64| -> usize {
        if let Some(&id) = mat_name_to_id.get(&name) {
            return id;
        }
        let id = mat_names.len();
        mat_name_to_id.insert(name.clone(), id);
        mat_names.push(name);
        stock_limits.push(stock);
        id
    };

    let mut act_mats: Vec<Vec<(usize, u32)>> = Vec::with_capacity(graph.action_catalog.len());
    let mut base_priors: Vec<f64> = Vec::with_capacity(graph.action_catalog.len());

    for act in &graph.action_catalog {
        if matches!(act, CraftPlanAction::RestartFreshBase) {
            let mid = intern_mat(
                SSF_BASE_STOCK_KEY.to_string(),
                config.base_stock_ssf.max(1) as f64,
            );
            act_mats.push(vec![(mid, 1)]);
            base_priors.push(config.base_cost_ex.max(1.0));
        } else {
            let mats: Vec<(usize, u32)> = act
                .materials(&model.item_type, Some(pool))
                .into_iter()
                .map(|(n, q)| {
                    let canon = canonicalize_currency_name(&n);
                    let owned = wallet.owned_qty(&canon).max(1) as f64;
                    let mid = intern_mat(canon, owned);
                    (mid, q)
                })
                .collect();
            let c = action_cost_ex(
                act,
                &model.item_type,
                Some(pool),
                None,
                economy,
                config.base_cost_ex,
                false,
            );
            base_priors.push(c.max(0.25));
            act_mats.push(mats);
        }
    }

    let num_mats = mat_names.len();
    // Initialize shadow prices inversely proportional to owned stack size (scarcer orbs cost more!).
    let mut lambda: Vec<f64> = stock_limits
        .iter()
        .map(|&stk| (20.0 / stk.max(1.0)).clamp(0.1, 200.0))
        .collect();
    let mut usage: Vec<f64> = vec![0.0; num_mats];
    let mut shadow_costs: Vec<f64> = vec![0.0; graph.action_catalog.len()];

    let mut best_values = vec![f64::INFINITY; graph.states.len()];
    let mut best_policy: Vec<u8> = vec![u8::MAX; graph.states.len()];
    let mut best_policy_sa: Vec<u32> = vec![u32::MAX; graph.states.len()];
    let mut best_sweeps = 0usize;
    let mut best_conv = false;
    let mut best_lambda: Vec<f64> = lambda.clone();
    let mut best_usage: Vec<f64> = vec![0.0; num_mats];
    let mut best_excess = f64::INFINITY;
    let mut best_weighted_score = f64::INFINITY;
    let mut warm_v: Option<Vec<f64>> = None;
    let mut visit_scratch = VisitScratch::new(graph.states.len());
    let mut prev_pol_sa: Vec<u32> = Vec::new();

    for iter in 0..iters {
        for aid in 0..graph.action_catalog.len() {
            let mut c = 0.05 + base_priors[aid] * 0.05;
            for &(mid, qty) in &act_mats[aid] {
                c += (qty as f64) * lambda[mid];
            }
            shadow_costs[aid] = c.max(0.05);
        }

        let (vals, pol, pol_sa, sweeps, conv) = solve_min_ev_graph_with_reach(
            graph,
            &shadow_costs,
            None,
            &can_reach,
            warm_v.as_deref(),
            config.max_vi_sweeps,
            config.vi_eps,
        );

        // P5-11: Skip `expected_policy_visits` & usage accumulation when `pol_sa` is unchanged!
        if pol_sa != prev_pol_sa {
            expected_policy_visits_into(graph, &pol_sa, &mut visit_scratch);
            usage.fill(0.0);
            for &s_u32 in &visit_scratch.touched {
                let s = s_u32 as usize;
                let vis = visit_scratch.visits[s];
                if vis <= 1e-9 || pol[s] == u8::MAX {
                    continue;
                }
                for &(mid, qty) in &act_mats[pol[s] as usize] {
                    usage[mid] += vis * (qty as f64);
                }
            }
            prev_pol_sa.clear();
            prev_pol_sa.extend_from_slice(&pol_sa);
        }

        let mut max_excess = 0.0f64;
        let mut scarcity_score = 0.0f64;
        for mid in 0..num_mats {
            let stk = stock_limits[mid].max(1.0);
            let ratio = usage[mid] / stk;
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
            best_values = vals.clone();
            best_policy = pol;
            best_policy_sa = pol_sa;
            best_sweeps = sweeps;
            best_conv = conv;
            best_lambda.copy_from_slice(&lambda);
            best_usage.copy_from_slice(&usage);
        }
        warm_v = Some(vals);

        // Smooth log-space multiplicative subgradient update (eliminates bang-bang oscillation!).
        let step = 0.5 / ((iter + 2) as f64).sqrt();
        for mid in 0..num_mats {
            let stk = stock_limits[mid].max(1.0);
            let grad = ((usage[mid] - stk) / stk).clamp(-2.0, 4.0);
            lambda[mid] = (lambda[mid] * (step * grad).exp()).clamp(0.05, 10_000.0);
        }
    }

    // Re-evaluate exact market-equivalent EV of `best_policy` across ALL `0..n` states!
    let market_costs: Vec<f64> = graph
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
    if !best_values.is_empty() && best_values[0].is_finite() {
        best_values =
            evaluate_policy_ev_exact(graph, &best_policy_sa, &market_costs, 2_000, config.vi_eps);
    }

    let shadow_prices: BTreeMap<String, f64> = mat_names
        .iter()
        .enumerate()
        .map(|(mid, name)| (name.clone(), best_lambda[mid]))
        .collect();
    let expected_usage: BTreeMap<String, f64> = mat_names
        .iter()
        .enumerate()
        .filter(|&(mid, _)| best_usage[mid] > 0.0)
        .map(|(mid, name)| (name.clone(), best_usage[mid]))
        .collect();

    SsfSolveResult {
        values: best_values,
        policy: best_policy,
        sweeps: best_sweeps,
        converged: best_conv,
        shadow_prices,
        expected_usage,
        within_stock: best_excess <= 1e-6,
    }
}
