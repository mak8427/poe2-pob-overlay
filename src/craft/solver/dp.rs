use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};

use crate::craft::data::{AffixSlot, CraftPool, EssenceTier};
use crate::craft::item_state::CraftItemState;
use crate::craft::rules::AbyssalBoneTier;
use crate::craft::wallet::{BudgetMode, WalletState, canonicalize_currency_name};
use crate::craft::weights::WeightTable;
use crate::price::economy::EconomySnapshot;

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
    len: usize,
}

impl FastStateMap {
    const EMPTY: u64 = u64::MAX;
    const VAL_MASK: u64 = 0x00FF_FFFF;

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
            slots: vec![Self::EMPTY; cap],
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

    fn grow(&mut self) {
        let new_cap = (self.slots.len().max(16)) * 2;
        let new_mask = new_cap - 1;
        let mut new_slots = vec![Self::EMPTY; new_cap];
        for &entry in &self.slots {
            if entry != Self::EMPTY {
                let k = entry >> 24;
                let mut idx = Self::hash_key(k, new_mask);
                while new_slots[idx] != Self::EMPTY {
                    idx = (idx + 1) & new_mask;
                }
                new_slots[idx] = entry;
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
        let packed = (k << 24) | ((val as u64) & Self::VAL_MASK);
        let mut idx = Self::hash_key(k, self.mask);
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
}

/// Dense compact CSR representation of the reachable crafting MDP (node `0` = concrete Step-0 start).
/// Uses `u16` destination IDs (`<= 25_001 < u16::MAX`), `f32` edge probabilities, and `u8` action IDs
/// (`6 B/edge` instead of `12 B/edge`, saving `-31.4 MB` at 25k states!).
#[derive(Debug, Clone)]
pub(crate) struct MdpGraph {
    pub states: Vec<CraftAbstractState>,
    pub state_to_id: FastStateMap,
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
    pub(crate) graph: MdpGraph,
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
            let ns = self.graph.states.len();
            let act_u8 = self.budget_dp_policy[b_idx * ns + sid];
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
        self.budget_start_curve
            .get(b_idx)
            .copied()
            .unwrap_or(0.0) as f64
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
    wallet_budget_ex: Option<f64>,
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
    let cheap_restart = restart_aid.is_some()
        && !ssf_mode
        && config.base_cost_ex <= 100.0
        && (config.mode != SolveMode::MaxBudgetSurvival
            || wallet_budget_ex.is_none_or(|b| !b.is_finite() || config.base_cost_ex <= b * 0.5));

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

        // Precompute side occupancy & unhit target flags once per state!
        let p_cnt = st.prefix_count(&model.target_slots);
        let s_cnt = st.suffix_count(&model.target_slots);
        let (cap_p, cap_s) = if st.rarity == 1 {
            (model.magic_max_prefixes, model.magic_max_suffixes)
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
                scratch.trans = concrete_step0_transitions(
                    pool,
                    item,
                    act,
                    &targets[..k],
                    model,
                    weights,
                    config.rules_config,
                );
            } else {
                if is_dominated_abstract_action(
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
                abstract_transitions_into(st, act, model, config.rules_config, &mut scratch);
            }
            if scratch.trans.is_empty() {
                continue;
            }

            let e_start = edge_to.len();
            let mut brick_mass = 0.0f64;
            for &(next_st, prob) in &scratch.trans {
                if is_impossible_frac_brick(next_st) {
                    brick_mass += prob;
                } else if let Some(nid) = state_to_id.get(&next_st) {
                    edge_to.push(nid as u16);
                    edge_prob.push(prob as f32);
                } else if states.len() < max_states {
                    let nid = states.len() as u32;
                    states.push(next_st);
                    state_to_id.insert(next_st, nid);
                    if next_st == fresh_abs {
                        fresh_normal_id = Some(nid);
                    }
                    edge_to.push(nid as u16);
                    edge_prob.push(prob as f32);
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
                let oid_u16 = oid as u16;
                if let Some(pos) = edge_to[e_start..].iter().position(|&id| id == oid_u16) {
                    edge_prob[e_start + pos] += brick_mass as f32;
                } else {
                    edge_to.push(oid_u16);
                    edge_prob.push(brick_mass as f32);
                }
            }
            if edge_to.len() == e_start {
                continue;
            }
            sa_action_id.push(aid as u8);
            sa_edge_offset.push(e_start as u32);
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

/// Backward reachability from goal states using a deduplicated `u16` flat CSR reverse adjacency
/// (~6-7x smaller transient peak RAM than storing duplicate `u32` edges per action!).
fn compute_goal_reachability(graph: &MdpGraph) -> Vec<bool> {
    let n = graph.states.len();
    if n == 0 {
        return Vec::new();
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
    reach
}

/// **Solver 1 — Unconstrained Min-EV MDP (`solve_min_ev`)**
///
/// Runs Modified Policy Iteration (Gauss-Seidel Bellman optimality sweeps accelerated by
/// up to 60-sweep Gauss-Seidel Policy Evaluation on the greedy action, with exact self-loop
/// elimination, `eps = 1e-4`, max 400 sweeps). Convergence is strictly certified on a full
/// Bellman optimality sweep (`|T v - v| <= eps`), guaranteeing the exact unique fixed point `V*`.
pub(crate) fn solve_min_ev_graph(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    max_sweeps: usize,
    eps: f64,
) -> (Vec<f64>, Vec<u8>, usize, bool) {
    let can_reach = compute_goal_reachability(graph);
    solve_min_ev_graph_with_reach(
        graph,
        action_costs,
        step0_action_costs,
        &can_reach,
        None,
        max_sweeps,
        eps,
    )
}

pub(crate) fn solve_min_ev_graph_with_reach(
    graph: &MdpGraph,
    action_costs: &[f64],
    step0_action_costs: Option<&[f64]>,
    can_reach: &[bool],
    warm_v: Option<&[f64]>,
    max_sweeps: usize,
    eps: f64,
) -> (Vec<f64>, Vec<u8>, usize, bool) {
    let n = graph.states.len();
    let max_sweeps = max_sweeps.max(1);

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
            let mut best_act = u8::MAX;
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
                    let p = graph.edge_prob[e] as f64;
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
                    best_act = aid as u8;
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
            converged = true;
            break;
        }

        // 2. Modified Policy Iteration accelerator: adaptive inner Gauss-Seidel policy-eval
        //    sweeps (8 on sweeps 1–2 while the greedy policy is still forming, ramping up to 60
        //    on long-horizon crafts!) evaluating ONLY the single greedy action `policy_sa[s]`.
        let mpi_k = match sweep {
            1..=2 => 8,
            3..=6 => 16,
            7..=12 => 32,
            _ => 60,
        };
        for _ in 0..mpi_k {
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
                    let p = graph.edge_prob[e] as f64;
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
                let q = ((cost.max(1e-6) + sum_other) / (1.0 - p_self)).min(1e12);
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
/// Streams directly over compact `graph.edge_to` / `graph.edge_prob` (ZERO duplicate edge copy!),
/// prunes by `act.min_b = cb + min_to(min_lucky_b[to])`, parallelizes across up to 4 threads via
/// `std::thread::scope` + `Barrier` when `active_states >= 1024`, and drops the full `dp` matrix
/// before returning only the `604 B` start-state curve `budget_start_curve`!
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
        (1.0, clean_b.floor() as usize)
    };

    if n == 0 {
        return (Vec::new(), Vec::new(), delta, num_buckets);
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
    // budget bucket `b <= num_buckets - min_from_start_b[s] = max_useful_b[s]`.
    // Disabled when `OwnedFree` (`step0_action_costs.is_some()`).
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
                for &to_u16 in &graph.edge_to[e0..e1] {
                    let to = to_u16 as usize;
                    if nd < dist_milli[to] {
                        dist_milli[to] = nd;
                        heap.push(Reverse((nd, to_u16 as u32)));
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
    for _ in 0..64 {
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
                for &to_u16 in &graph.edge_to[e0..e1] {
                    let to_b = min_lucky_b[to_u16 as usize] as usize;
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

    // Zero-edge-copy `DpAct`: streams directly over `graph.edge_to[e0..e1]` & `graph.edge_prob[e0..e1]`,
    // sorted by `min_b = cb + min_to(min_lucky_b[to])` for tight early break (`act.min_b > b`)!
    #[derive(Clone, Copy)]
    struct DpAct {
        min_b: u16,
        cb: u16,
        aid: u8,
        e0: u32,
        e1: u32,
    }
    let mut act_off: Vec<u32> = vec![0; n + 1];
    let mut acts_flat: Vec<DpAct> = Vec::with_capacity(graph.sa_action_id.len() / 2 + 16);
    let mut unrev_states: Vec<usize> = Vec::new();
    let mut step0_free_actions: Vec<usize> = Vec::new();
    let mut active_states: Vec<usize> = Vec::with_capacity(n / 2 + 16);
    let mut tmp_acts: Vec<DpAct> = Vec::with_capacity(32);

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
                let ge0 = graph.sa_edge_offset[sa] as usize;
                let ge1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut min_to_b = (num_buckets + 1) as u16;
                for &to_u16 in &graph.edge_to[ge0..ge1] {
                    let tb = min_lucky_b[to_u16 as usize];
                    if tb < min_to_b {
                        min_to_b = tb;
                    }
                }
                let act_min_b = cb.saturating_add(min_to_b as usize);
                if act_min_b <= max_b_s {
                    tmp_acts.push(DpAct {
                        min_b: act_min_b as u16,
                        cb: cb as u16,
                        aid: aid as u8,
                        e0: ge0 as u32,
                        e1: ge1 as u32,
                    });
                }
            }
        }
        tmp_acts.sort_unstable_by_key(|a| (a.min_b, a.cb));
        acts_flat.extend_from_slice(&tmp_acts);
        if has_free_unveil {
            unrev_states.push(s);
        }
        if acts_flat.len() > (act_off[s] as usize) {
            active_states.push(s);
        }
    }
    act_off[n] = acts_flat.len() as u32;

    let goal_states: Vec<usize> = (0..n).filter(|&s| graph.is_goal[s]).collect();
    // Adaptive parallel DP worker count: 4 threads for huge 3T/4T graphs (`>= 8k` active states
    // & `>= 800k` edges), 2 threads for medium graphs (`>= 2k` active states, low cache snoop +
    // padded `SpinBarrier`), 1 thread for small graphs!
    let avail_par = std::thread::available_parallelism().map_or(1, |p| p.get());
    let num_threads = if num_buckets >= 4
        && active_states.len() >= 8_192
        && graph.edge_to.len() >= 800_000
    {
        avail_par.min(4)
    } else if num_buckets >= 16 && active_states.len() >= 2_048 {
        avail_par.min(2)
    } else {
        1
    };

    let edge_to = &graph.edge_to;
    let edge_prob = &graph.edge_prob;

    if num_threads >= 2 {
        // Safe lock-free parallel sweep across `num_threads` workers synchronized by a `Barrier`.
        // Every thread writes strictly disjoint state indices `s` in row `b` while reading only
        // completed earlier rows `< b` (Relaxed loads/stores compile to plain `mov`/`movss`!).
        let total_cells = (num_buckets + 1) * n;
        let dp_atomic: Vec<AtomicU32> = (0..total_cells).map(|_| AtomicU32::new(0)).collect();
        let pol_atomic: Vec<AtomicU8> = if need_policy {
            (0..total_cells).map(|_| AtomicU8::new(u8::MAX)).collect()
        } else {
            Vec::new()
        };

        // Base case b = 0 on main thread
        let one_bits = 1.0f32.to_bits();
        for &gs in &goal_states {
            dp_atomic[gs].store(one_bits, Ordering::Relaxed);
        }
        for &s in &unrev_states {
            if min_lucky_b[s] > 0 {
                continue;
            }
            let mut best_p = f32::from_bits(dp_atomic[s].load(Ordering::Relaxed));
            let mut best_act = if need_policy {
                pol_atomic[s].load(Ordering::Relaxed)
            } else {
                u8::MAX
            };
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
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    let to = to_u16 as usize;
                    if graph.states[to].has_unrevealed_desecrated() {
                        strictly_acyclic = false;
                        break;
                    }
                    p_acc += ep * f32::from_bits(dp_atomic[to].load(Ordering::Relaxed));
                }
                if strictly_acyclic && p_acc > best_p + 1e-7 {
                    best_p = p_acc;
                    best_act = aid as u8;
                }
            }
            dp_atomic[s].store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            if need_policy {
                pol_atomic[s].store(best_act, Ordering::Relaxed);
            }
        }
        if !step0_free_actions.is_empty() && !graph.is_goal[0] {
            let mut best_p = f32::from_bits(dp_atomic[0].load(Ordering::Relaxed));
            let mut best_act = if need_policy {
                pol_atomic[0].load(Ordering::Relaxed)
            } else {
                u8::MAX
            };
            for &sa in &step0_free_actions {
                let aid = graph.sa_action_id[sa] as usize;
                let e0 = graph.sa_edge_offset[sa] as usize;
                let e1 = graph.sa_edge_offset[sa + 1] as usize;
                let mut p_acc = 0.0f32;
                let mut strictly_acyclic = true;
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    let to = to_u16 as usize;
                    if to == 0 {
                        strictly_acyclic = false;
                        break;
                    }
                    p_acc += ep * f32::from_bits(dp_atomic[to].load(Ordering::Relaxed));
                }
                if strictly_acyclic && p_acc > best_p + 1e-7 {
                    best_p = p_acc;
                    best_act = aid as u8;
                }
            }
            dp_atomic[0].store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            if need_policy {
                pol_atomic[0].store(best_act, Ordering::Relaxed);
            }
        }

        #[repr(align(64))]
        struct CacheLineUsize(AtomicUsize);

        // Ultra-low-latency sense-reversing atomic spin-then-yield barrier with cache-line
        // isolated counters (`~150 ns` vs `~300 us` Linux futex `std::sync::Barrier`!).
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
        // count so NO two threads ever false-share a cache line in `dp_atomic[row + ..]`!
        let total_work: usize = active_states
            .iter()
            .map(|&s| (act_off[s + 1] - act_off[s]) as usize + 1)
            .sum();
        let target_per_t = (total_work / num_threads).max(1);
        let mut state_cuts: Vec<usize> = Vec::with_capacity(num_threads + 1);
        state_cuts.push(0);
        let mut cur_a = 0usize;
        for _ in 0..(num_threads - 1) {
            let mut acc = 0usize;
            while cur_a < active_states.len() && acc < target_per_t {
                let s = active_states[cur_a];
                acc += (act_off[s + 1] - act_off[s]) as usize + 1;
                cur_a += 1;
            }
            let cut = if cur_a < active_states.len() {
                (active_states[cur_a] & !15usize).min(n)
            } else {
                n
            };
            let prev_cut = *state_cuts.last().unwrap();
            state_cuts.push(cut.max(prev_cut));
        }
        state_cuts.push(n);

        let has_unrev = !unrev_states.is_empty();
        let has_step0_free = !step0_free_actions.is_empty() && !graph.is_goal[0];
        let barrier = SpinBarrier::new(num_threads);

        let dp_ref = &dp_atomic;
        let pol_ref = &pol_atomic;
        let acts_ref = &acts_flat;
        let act_off_ref = &act_off;
        let min_lucky_ref = &min_lucky_b;
        let max_useful_ref = &max_useful_b;
        let active_ref = &active_states;
        let goal_ref = &goal_states;
        let unrev_ref = &unrev_states;
        let step0_ref = &step0_free_actions;
        let bucket_costs_ref = &bucket_costs;
        let barrier_ref = &barrier;

        std::thread::scope(|scope| {
            for t in 0..num_threads {
                let s_lo = state_cuts[t];
                let s_hi = state_cuts[t + 1];
                let a_lo = active_ref.partition_point(|&s| s < s_lo);
                let a_hi = active_ref.partition_point(|&s| s < s_hi);
                let g_lo = goal_ref.partition_point(|&s| s < s_lo);
                let g_hi = goal_ref.partition_point(|&s| s < s_hi);
                let u_lo = unrev_ref.partition_point(|&s| s < s_lo);
                let u_hi = unrev_ref.partition_point(|&s| s < s_hi);

                scope.spawn(move || {
                    let my_active = &active_ref[a_lo..a_hi];
                    let my_goals = &goal_ref[g_lo..g_hi];
                    let my_unrev = &unrev_ref[u_lo..u_hi];

                    for b in 1..=num_buckets {
                        let row = b * n;
                        let prev_row = (b - 1) * n;

                        for &gs in my_goals {
                            dp_ref[row + gs].store(one_bits, Ordering::Relaxed);
                        }

                        if need_policy {
                            for &s in my_active {
                                if b < (min_lucky_ref[s] as usize)
                                    || b > (max_useful_ref[s] as usize)
                                {
                                    continue;
                                }
                                let prev_p =
                                    f32::from_bits(dp_ref[prev_row + s].load(Ordering::Relaxed));
                                let prev_act = pol_ref[prev_row + s].load(Ordering::Relaxed);
                                if prev_p >= 1.0 - 1e-6 {
                                    dp_ref[row + s].store(one_bits, Ordering::Relaxed);
                                    pol_ref[row + s].store(prev_act, Ordering::Relaxed);
                                    continue;
                                }
                                let mut best_p = prev_p;
                                let mut best_act = prev_act;
                                let i0 = act_off_ref[s] as usize;
                                let i1 = act_off_ref[s + 1] as usize;
                                for act in &acts_ref[i0..i1] {
                                    if (act.min_b as usize) > b {
                                        break;
                                    }
                                    let rem_slice = &dp_ref[(b - (act.cb as usize)) * n..];
                                    let mut p_acc = 0.0f32;
                                    for (&to_u16, &ep) in edge_to
                                        [(act.e0 as usize)..(act.e1 as usize)]
                                        .iter()
                                        .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                    {
                                        p_acc += ep
                                            * f32::from_bits(
                                                rem_slice[to_u16 as usize].load(Ordering::Relaxed),
                                            );
                                    }
                                    if p_acc > best_p + 1e-7 {
                                        best_p = p_acc;
                                        best_act = act.aid;
                                    }
                                }
                                dp_ref[row + s]
                                    .store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                                pol_ref[row + s].store(best_act, Ordering::Relaxed);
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
                                let i0 = act_off_ref[s] as usize;
                                let i1 = act_off_ref[s + 1] as usize;
                                for act in &acts_ref[i0..i1] {
                                    if (act.min_b as usize) > b {
                                        break;
                                    }
                                    let rem_slice = &dp_ref[(b - (act.cb as usize)) * n..];
                                    let mut p_acc = 0.0f32;
                                    for (&to_u16, &ep) in edge_to
                                        [(act.e0 as usize)..(act.e1 as usize)]
                                        .iter()
                                        .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                                    {
                                        p_acc += ep
                                            * f32::from_bits(
                                                rem_slice[to_u16 as usize].load(Ordering::Relaxed),
                                            );
                                    }
                                    if p_acc > best_p {
                                        best_p = p_acc;
                                    }
                                }
                                dp_ref[row + s]
                                    .store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                            }
                        }

                        if has_unrev {
                            barrier_ref.wait();
                            for &s in my_unrev {
                                if b < (min_lucky_ref[s] as usize)
                                    || b > (max_useful_ref[s] as usize)
                                {
                                    continue;
                                }
                                let mut best_p =
                                    f32::from_bits(dp_ref[row + s].load(Ordering::Relaxed));
                                let mut best_act = if need_policy {
                                    pol_ref[row + s].load(Ordering::Relaxed)
                                } else {
                                    u8::MAX
                                };
                                let prev_p =
                                    f32::from_bits(dp_ref[prev_row + s].load(Ordering::Relaxed));
                                if prev_p > best_p {
                                    best_p = prev_p;
                                    if need_policy {
                                        best_act = pol_ref[prev_row + s].load(Ordering::Relaxed);
                                    }
                                }
                                let a0 = graph.state_action_offset[s] as usize;
                                let a1 = graph.state_action_offset[s + 1] as usize;
                                for sa in a0..a1 {
                                    let aid = graph.sa_action_id[sa] as usize;
                                    if bucket_costs_ref[aid] != 0 {
                                        continue;
                                    }
                                    let e0 = graph.sa_edge_offset[sa] as usize;
                                    let e1 = graph.sa_edge_offset[sa + 1] as usize;
                                    let mut p_acc = 0.0f32;
                                    let mut strictly_acyclic = true;
                                    for (&to_u16, &ep) in
                                        edge_to[e0..e1].iter().zip(&edge_prob[e0..e1])
                                    {
                                        let to = to_u16 as usize;
                                        if graph.states[to].has_unrevealed_desecrated() {
                                            strictly_acyclic = false;
                                            break;
                                        }
                                        p_acc += ep
                                            * f32::from_bits(
                                                dp_ref[row + to].load(Ordering::Relaxed),
                                            );
                                    }
                                    if strictly_acyclic && p_acc > best_p + 1e-7 {
                                        best_p = p_acc;
                                        best_act = aid as u8;
                                    }
                                }
                                dp_ref[row + s]
                                    .store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                                if need_policy {
                                    pol_ref[row + s].store(best_act, Ordering::Relaxed);
                                }
                            }
                        }

                        if has_step0_free {
                            barrier_ref.wait();
                            if t == 0 {
                                let mut best_p =
                                    f32::from_bits(dp_ref[row].load(Ordering::Relaxed));
                                let mut best_act = if need_policy {
                                    pol_ref[row].load(Ordering::Relaxed)
                                } else {
                                    u8::MAX
                                };
                                let prev_p =
                                    f32::from_bits(dp_ref[prev_row].load(Ordering::Relaxed));
                                if prev_p > best_p {
                                    best_p = prev_p;
                                    if need_policy {
                                        best_act = pol_ref[prev_row].load(Ordering::Relaxed);
                                    }
                                }
                                for &sa in step0_ref {
                                    let aid = graph.sa_action_id[sa] as usize;
                                    let e0 = graph.sa_edge_offset[sa] as usize;
                                    let e1 = graph.sa_edge_offset[sa + 1] as usize;
                                    let mut p_acc = 0.0f32;
                                    let mut strictly_acyclic = true;
                                    for (&to_u16, &ep) in
                                        edge_to[e0..e1].iter().zip(&edge_prob[e0..e1])
                                    {
                                        let to = to_u16 as usize;
                                        if to == 0 {
                                            strictly_acyclic = false;
                                            break;
                                        }
                                        p_acc += ep
                                            * f32::from_bits(
                                                dp_ref[row + to].load(Ordering::Relaxed),
                                            );
                                    }
                                    if strictly_acyclic && p_acc > best_p + 1e-7 {
                                        best_p = p_acc;
                                        best_act = aid as u8;
                                    }
                                }
                                dp_ref[row]
                                    .store(best_p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                                if need_policy {
                                    pol_ref[row].store(best_act, Ordering::Relaxed);
                                }
                            }
                        }

                        barrier_ref.wait();
                    }
                });
            }
        });

        let start_curve: Vec<f32> = (0..=num_buckets)
            .map(|b| f32::from_bits(dp_atomic[b * n].load(Ordering::Relaxed)))
            .collect();
        // Drop full `dp_atomic` (`14.4 MB` at 25k states) BEFORE materializing `pol: Vec<u8>`
        // so peak RAM never increases!
        drop(dp_atomic);
        let pol: Vec<u8> = if need_policy {
            pol_atomic.into_iter().map(AtomicU8::into_inner).collect()
        } else {
            Vec::new()
        };
        return (start_curve, pol, delta, num_buckets);
    }

    // Single-threaded fast path (zero thread/barrier overhead for small graphs)
    let mut dp = vec![0.0f32; (num_buckets + 1) * n];
    let mut pol = if need_policy {
        vec![u8::MAX; (num_buckets + 1) * n]
    } else {
        Vec::new()
    };

    for &gs in &goal_states {
        dp[gs] = 1.0;
    }

    // Strict bottom-up DAG sweep b = 0..=num_buckets (ZERO cycles!)
    for b in 0..=num_buckets {
        let row = b * n;

        if b >= 1 {
            let prev_row = (b - 1) * n;

            for &gs in &goal_states {
                dp[row + gs] = 1.0;
            }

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
                        if (act.min_b as usize) > b {
                            break;
                        }
                        let rem_slice = &dp[(b - (act.cb as usize)) * n..];
                        let mut p_acc = 0.0f32;
                        for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                            .iter()
                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                        {
                            p_acc += ep * rem_slice[to_u16 as usize];
                        }
                        if p_acc > best_p + 1e-7 {
                            best_p = p_acc;
                            best_act = act.aid;
                            if best_p >= 1.0 - 1e-6 {
                                break;
                            }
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
                        if (act.min_b as usize) > b {
                            break;
                        }
                        let rem_slice = &dp[(b - (act.cb as usize)) * n..];
                        let mut p_acc = 0.0f32;
                        for (&to_u16, &ep) in edge_to[(act.e0 as usize)..(act.e1 as usize)]
                            .iter()
                            .zip(&edge_prob[(act.e0 as usize)..(act.e1 as usize)])
                        {
                            p_acc += ep * rem_slice[to_u16 as usize];
                        }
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

        // Pass 2a: Free 0-cost DAG transitions for s != 0 (DesecrateUnveil without Echoes: Unrev -> Rev).
        for &s in &unrev_states {
            if b < (min_lucky_b[s] as usize) || b > (max_useful_b[s] as usize) {
                continue;
            }
            let mut best_p = dp[row + s];
            let mut best_act = if need_policy { pol[row + s] } else { u8::MAX };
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
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    let to = to_u16 as usize;
                    if graph.states[to].has_unrevealed_desecrated() {
                        strictly_acyclic = false;
                        break;
                    }
                    p_acc += ep * dp[row + to];
                }
                if strictly_acyclic && p_acc > best_p + 1e-7 {
                    best_p = p_acc;
                    best_act = aid as u8;
                }
            }
            dp[row + s] = best_p.clamp(0.0, 1.0);
            if need_policy {
                pol[row + s] = best_act;
            }
        }

        // Pass 2b: Step-0 0-cost DAG sweep across ALL `b = 0..=num_buckets` (OwnedFree & free Unveil).
        if !step0_free_actions.is_empty() && !graph.is_goal[0] {
            let mut best_p = dp[row];
            let mut best_act = if need_policy { pol[row] } else { u8::MAX };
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
                for (&to_u16, &ep) in edge_to[e0..e1].iter().zip(&edge_prob[e0..e1]) {
                    let to = to_u16 as usize;
                    if to == 0 {
                        strictly_acyclic = false;
                        break;
                    }
                    p_acc += ep * dp[row + to];
                }
                if strictly_acyclic && p_acc > best_p + 1e-7 {
                    best_p = p_acc;
                    best_act = aid as u8;
                }
            }
            dp[row] = best_p.clamp(0.0, 1.0);
            if need_policy {
                pol[row] = best_act;
            }
        }
    }

    let start_curve: Vec<f32> = (0..=num_buckets).map(|b| dp[b * n]).collect();
    (start_curve, pol, delta, num_buckets)
}

/// Computes expected state visit counts under deterministic `policy` starting at node `0`.
/// Uses sparse active-list propagation up to 5,000 steps (with exact quasi-stationary geometric
/// tail compensation if residual mass > 1e-7 remains), avoiding the 120-step truncation bias on
/// long-horizon T1 SSF crafts!
fn expected_policy_visits(graph: &MdpGraph, policy: &[u8]) -> Vec<f64> {
    let n = graph.states.len();
    let mut visits = vec![0.0f64; n];
    if n == 0 || graph.is_goal[0] {
        return visits;
    }

    // Pre-resolve `(policy_sa[s], 1 / (1 - p_self))` once so every step is O(|active|).
    let mut pol_sa = vec![u32::MAX; n];
    let mut inv_non_self = vec![0.0f64; n];
    for s in 0..n {
        if graph.is_goal[s] || policy[s] == u8::MAX {
            continue;
        }
        let aid = policy[s];
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        if let Some(sa) = (a0..a1).find(|&i| graph.sa_action_id[i] == aid) {
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            let mut p_self = 0.0f64;
            for e in e0..e1 {
                if graph.edge_to[e] as usize == s {
                    p_self += graph.edge_prob[e] as f64;
                }
            }
            if p_self < 1.0 - 1e-9 {
                pol_sa[s] = sa as u32;
                inv_non_self[s] = 1.0 / (1.0 - p_self);
            }
        }
    }

    let mut frontier = vec![0.0f64; n];
    let mut next_frontier = vec![0.0f64; n];
    let mut active: Vec<u32> = Vec::with_capacity(128);
    let mut next_active: Vec<u32> = Vec::with_capacity(128);
    let mut in_next = vec![0u32; n];

    frontier[0] = 1.0;
    active.push(0);
    let mut remaining_mass = 1.0f64;
    let mut goal_mass = 0.0f64;

    for step in 1..=5_000u32 {
        let mut active_mass = 0.0f64;
        next_active.clear();

        for &s_u32 in &active {
            let s = s_u32 as usize;
            let m = frontier[s];
            frontier[s] = 0.0;
            if m <= 1e-13 || graph.is_goal[s] {
                continue;
            }
            let sa_u32 = pol_sa[s];
            if sa_u32 == u32::MAX {
                continue;
            }
            let sa = sa_u32 as usize;
            let eff_m = m * inv_non_self[s];
            visits[s] += eff_m;
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            for e in e0..e1 {
                let to = graph.edge_to[e] as usize;
                if to == s {
                    continue;
                }
                let flow = eff_m * (graph.edge_prob[e] as f64);
                if graph.is_goal[to] {
                    goal_mass += flow;
                } else {
                    next_frontier[to] += flow;
                    active_mass += flow;
                    if in_next[to] != step {
                        in_next[to] = step;
                        next_active.push(to as u32);
                    }
                }
            }
        }

        std::mem::swap(&mut frontier, &mut next_frontier);
        std::mem::swap(&mut active, &mut next_active);
        remaining_mass = active_mass;
        if active_mass < 1e-7 || active.is_empty() {
            break;
        }
    }

    // Quasi-stationary geometric tail compensation for ultra-long horizon crafts (> 5,000 steps)
    // when a proper goal-absorbing fraction has already arrived (`goal_mass > 1e-9`).
    if remaining_mass >= 1e-7 && goal_mass > 1e-9 {
        let scale = 1.0 / goal_mass.clamp(1e-9, 1.0);
        for v in &mut visits {
            *v *= scale;
        }
    }

    visits
}

/// Exact backward Gauss-Seidel Policy Evaluation for a fixed deterministic `policy`,
/// returning exact expected cost `V_pi(0)` with zero horizon truncation!
fn evaluate_policy_ev_exact(
    graph: &MdpGraph,
    policy: &[u8],
    action_costs: &[f64],
    max_sweeps: usize,
    eps: f64,
) -> f64 {
    let n = graph.states.len();
    if n == 0 || graph.is_goal[0] {
        return 0.0;
    }
    let mut pol_sa = vec![u32::MAX; n];
    for s in 0..n {
        if graph.is_goal[s] || policy[s] == u8::MAX {
            continue;
        }
        let aid = policy[s];
        let a0 = graph.state_action_offset[s] as usize;
        let a1 = graph.state_action_offset[s + 1] as usize;
        if let Some(sa) = (a0..a1).find(|&i| graph.sa_action_id[i] == aid) {
            pol_sa[s] = sa as u32;
        }
    }
    let mut v = vec![0.0f64; n];
    for _ in 0..max_sweeps.max(1) {
        let mut max_delta = 0.0f64;
        for s in (0..n).rev() {
            let sa_u32 = pol_sa[s];
            if sa_u32 == u32::MAX || graph.is_goal[s] {
                continue;
            }
            let sa = sa_u32 as usize;
            let cost = action_costs[graph.sa_action_id[sa] as usize];
            if !cost.is_finite() {
                continue;
            }
            let e0 = graph.sa_edge_offset[sa] as usize;
            let e1 = graph.sa_edge_offset[sa + 1] as usize;
            let mut sum_other = 0.0f64;
            let mut p_self = 0.0f64;
            for e in e0..e1 {
                let to = graph.edge_to[e] as usize;
                let p = graph.edge_prob[e] as f64;
                if to == s {
                    p_self += p;
                } else {
                    sum_other += p * v[to];
                }
            }
            if p_self >= 1.0 - 1e-12 {
                continue;
            }
            let q = ((cost.max(0.0) + sum_other) / (1.0 - p_self)).min(1e12);
            let diff = (q - v[s]).abs();
            let rel = diff / q.abs().max(1.0);
            if diff > eps && rel > eps && diff > max_delta {
                max_delta = diff;
            }
            v[s] = q;
        }
        if max_delta <= eps {
            break;
        }
    }
    v[0]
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
/// in log-space so expected currency consumption fits `wallet.owned`.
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
    let mut best_policy: Vec<u8> = vec![u8::MAX; graph.states.len()];
    let mut best_sweeps = 0usize;
    let mut best_conv = false;
    let mut best_lambda = lambda.clone();
    let mut best_usage: BTreeMap<String, f64> = BTreeMap::new();
    let mut best_excess = f64::INFINITY;
    let mut best_weighted_score = f64::INFINITY;
    let mut warm_v: Option<Vec<f64>> = None;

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

        let (vals, pol, sweeps, conv) = solve_min_ev_graph_with_reach(
            graph,
            &shadow_costs,
            None,
            &can_reach,
            warm_v.as_deref(),
            config.max_vi_sweeps,
            config.vi_eps,
        );
        let visits = expected_policy_visits(graph, &pol);

        let mut usage: BTreeMap<String, f64> = BTreeMap::new();
        for (s, &vis) in visits.iter().enumerate() {
            if vis <= 1e-9 || pol[s] == u8::MAX {
                continue;
            }
            for (m, qty) in &act_mats[pol[s] as usize] {
                *usage.entry(m.clone()).or_insert(0.0) += vis * (*qty as f64);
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
            best_values = vals.clone();
            best_policy = pol;
            best_sweeps = sweeps;
            best_conv = conv;
            best_lambda = lambda.clone();
            best_usage = usage.clone();
        }
        warm_v = Some(vals);

        // Smooth log-space multiplicative subgradient update (eliminates bang-bang oscillation!).
        let step = 0.5 / ((iter + 2) as f64).sqrt();
        for (m, &stk) in &stock_limits {
            let used = usage.get(m).copied().unwrap_or(0.0);
            let grad = ((used - stk) / stk.max(1.0)).clamp(-2.0, 4.0);
            let cur = lambda.get(m).copied().unwrap_or(1.0);
            let next = (cur * (step * grad).exp()).clamp(0.05, 10_000.0);
            lambda.insert(m.clone(), next);
        }
    }

    // Re-evaluate exact market-equivalent EV of `best_policy` via Gauss-Seidel Policy Evaluation!
    let market_costs: Vec<f64> = graph
        .action_catalog
        .iter()
        .map(|a| action_cost_ex(a, &model.item_type, Some(pool), Some(wallet), economy, config.base_cost_ex, false))
        .collect();
    if !best_values.is_empty() && best_values[0].is_finite() {
        best_values[0] = evaluate_policy_ev_exact(
            graph,
            &best_policy,
            &market_costs,
            2_000,
            config.vi_eps,
        );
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
