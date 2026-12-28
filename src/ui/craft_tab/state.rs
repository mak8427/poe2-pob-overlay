use super::bench_refresh::{VirtualBenchHandles, refresh_bench_pob_in_place};
use super::pool_index::{CachedPoolIndex, resolve_target_min_ilvl, seed_default_targets};
use crate::craft::{
    CraftItemState, CraftPlanReport, CraftPool, CraftProgressDiff, CraftTargetSpec,
    DeterministicCraftReport, SolveMode, VirtualBenchState, WalletState, WeightTable,
    diff_craft_progress,
};
use crate::price::economy::EconomySnapshot;
use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DaemonGenerations, Generation, ProfitVerifyTag,
};
use crate::types::ComparisonResult;
use crate::ui::format::decision_of;
use crate::ui::tooltip::TooltipManager;
use gtk4::Box as GtkBox;
use gtk4::glib;
use std::rc::Rc;
use std::sync::Arc;

/// WeakRef-backed handle to the mounted Plan & Risk left column so `Solve Plan` / `PlanReady` /
/// `PlanError` update only the left column in-place without tearing down panel 5 or the ~130-widget
/// right risk-audit column (P9-8).
#[derive(Clone)]
pub(crate) struct PlanLeftHandle {
    pub(crate) left_box: glib::WeakRef<GtkBox>,
    pub(crate) candidate_raw: String,
    pub(crate) slot_name: String,
    pub(crate) report: Rc<DeterministicCraftReport>,
    pub(crate) eval_ctx: CraftEvalContext,
    pub(crate) wallet: WalletState,
    pub(crate) div_rate: f64,
    pub(crate) tips: TooltipManager,
}

/// Cap rendered pool rows so GTK4 layout & paint stays `< 5 ms` even on huge weapon pools.
pub(super) const MAX_POOL_ROWS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CraftSubTab {
    #[default]
    PlanAndRisk,
    VirtualBench,
    PoolAndEssences,
    Wallet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CraftPoolFilter {
    #[default]
    All,
    Prefix,
    Suffix,
    Bloodmarked,
    Desecrated,
    Essences,
}

/// Active Omen toggles on the interactive Virtual Crafting Bench.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VirtualBenchOmens {
    pub whittling: bool,
    pub sinistral: bool,
    pub dextral: bool,
    pub greater_ex: bool,
    pub crystallisation: bool,
    pub abyssal_echoes: bool,
}

/// Live PoB 2 comparison delta returned asynchronously for the Virtual Crafting Bench item.
#[derive(Debug, Clone)]
pub(crate) struct BenchPobDelta {
    pub dps_pct: f64,
    pub ehp_pct: f64,
    pub max_hit_delta: f64,
    pub summary: String,
}

/// Pinned MDP Craft Plan preserved across `Ctrl+C` copies on the same base so Compact Craft
/// tracks mid-craft Hit / Miss / Bricked progress automatically via `diff_craft_progress`.
#[derive(Debug, Clone)]
pub(crate) struct PinnedCraftPlan {
    pub base_name: String,
    pub item_type: String,
    pub item_raw: String,
    pub item_state: CraftItemState,
    pub targets: Vec<CraftTargetSpec>,
    pub plan: Rc<CraftPlanReport>,
    pub last_diff: Option<CraftProgressDiff>,
}

impl PinnedCraftPlan {
    /// Returns `true` when `curr` is a compatible craft candidate for this pinned plan
    /// (same base & item type, non-Unique, and if locked/uncraftable, shares at least one
    /// explicit mod line or group with the pinned item so unrelated corrupted drops never match).
    pub(crate) fn matches_item(&self, curr: &CraftItemState) -> bool {
        if curr.rarity.is_unique_like() {
            return false;
        }
        if !self.base_name.eq_ignore_ascii_case(&curr.base_name)
            || !self.item_type.eq_ignore_ascii_case(&curr.item_type)
        {
            return false;
        }
        if !curr.is_craftable() && !self.item_state.explicit_mods.is_empty() {
            let shares_any_mod = curr.explicit_mods.iter().any(|cm| {
                self.item_state.explicit_mods.iter().any(|pm| {
                    (!cm.line.trim().is_empty() && cm.line.eq_ignore_ascii_case(&pm.line))
                        || (!cm.group.is_empty() && cm.group.eq_ignore_ascii_case(&pm.group))
                })
            });
            if !shares_any_mod {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CraftMoveGoal {
    /// Rank next orbs by expected PoB 2 build upgrade per Exalt spent.
    #[default]
    ForMyBuild,
    /// Rank next orbs by expected market profit (`Post-Craft Price - Current Price - Orb Cost`).
    ForProfit,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CraftEvalContext {
    pub(super) decision: Option<&'static str>,
    pub(super) dps_pct: Option<f64>,
    pub(super) ehp_pct: Option<f64>,
}

impl CraftEvalContext {
    pub(super) fn from_result(res: &ComparisonResult, slot_name: &str) -> Self {
        let eval_opt = if !slot_name.is_empty() {
            res.slots
                .iter()
                .find(|e| e.slot == slot_name)
                .or_else(|| res.slots.get(res.best_slot_index))
                .or_else(|| res.slots.first())
        } else {
            res.slots
                .get(res.best_slot_index)
                .or_else(|| res.slots.first())
        };
        let Some(ev) = eval_opt else {
            return Self::default();
        };
        let dec = match decision_of(ev) {
            crate::types::SlotDecision::Good => Some("upgrade"),
            crate::types::SlotDecision::Analyze | crate::types::SlotDecision::Unspecified => {
                Some("sidegrade")
            }
            crate::types::SlotDecision::Bad | crate::types::SlotDecision::Unusable => {
                Some("downgrade")
            }
        };
        let dps_pct = if ev.deltas.rotation_old_dps > 0.0 {
            ev.deltas.rotation_dps_pct
        } else {
            ev.deltas.dps_pct
        };
        let ehp_pct = ev.deltas.ehp_pct;
        Self {
            decision: dec,
            dps_pct: dps_pct.is_finite().then_some(dps_pct),
            ehp_pct: ehp_pct.is_finite().then_some(ehp_pct),
        }
    }
}

#[derive(Default)]
pub(crate) struct CraftUiState {
    pub expanded: bool,
    pub sub_tab: CraftSubTab,
    pub move_goal: CraftMoveGoal,
    pub pool_filter: CraftPoolFilter,
    pub search_query: String,
    pub loading_raw: Option<String>,
    /// Slot name associated with the in-flight craft report request.
    pub loading_slot: Option<String>,
    /// Latest generation issued or invalidated by the UI thread; rejects stale queued replies.
    pub requested_generation: Generation<CraftTag>,
    /// True when wallet edits occurred while viewing the Wallet sub-tab and a Craft report refresh is deferred.
    pub wallet_dirty: bool,
    pub report: Option<(String, Rc<DeterministicCraftReport>)>,
    /// Slot name the cached `report` had its PoB 2 mod-removal deltas computed against.
    pub report_slot: Option<String>,
    /// Shared immutable CraftPool + WeightTable + cached EconomySnapshot for Virtual Bench actions.
    pub pool: Option<Arc<CraftPool>>,
    pub weights: Option<Arc<WeightTable>>,
    pub economy: Option<Arc<EconomySnapshot>>,

    // ── Cached pre-grouped Pool & Essences index (computed once per report) ──
    pub cached_pool_index: Option<Rc<CachedPoolIndex>>,

    // ── Plan & Risk (MDP + 10k MC) state ──
    pub selected_targets: Vec<CraftTargetSpec>,
    pub targets_seeded_for_raw: Option<String>,
    pub solve_mode: SolveMode,
    pub plan_loading: bool,
    pub plan_generation: Generation<CraftPlanTag>,
    pub plan_report: Option<(String, Rc<CraftPlanReport>)>,
    pub plan_error: Option<String>,
    pub last_pinned_plan: Option<PinnedCraftPlan>,

    // ── Virtual Crafting Bench state ──
    pub bench: Option<VirtualBenchState>,
    pub bench_for_raw: Option<String>,
    pub bench_omens: VirtualBenchOmens,
    pub bench_picker_open: bool,
    pub bench_status: Option<(String, bool)>,
    pub bench_pob_loading: bool,
    pub bench_pob_gen: Generation<BenchPobTag>,
    pub bench_pob_slot: Option<String>,
    pub bench_pob_delta: Option<BenchPobDelta>,

    // ── WeakRef-backed mounted sub-tab handles for in-place updates (P9-8) ──
    pub bench_handles: Option<VirtualBenchHandles>,
    pub plan_left_box: Option<PlanLeftHandle>,

    // ── Layer-3 Trade2 Profit Verification state ──
    pub profit_verify_generation: Generation<ProfitVerifyTag>,
    pub profit_verified_for: Option<(String, String)>,

    gens: DaemonGenerations,
}

impl CraftUiState {
    pub(crate) fn new(gens: DaemonGenerations) -> Self {
        Self {
            gens,
            ..Default::default()
        }
    }

    pub(crate) fn report_for(
        &self,
        candidate_raw: &str,
        slot: &str,
    ) -> Option<Rc<DeterministicCraftReport>> {
        if candidate_raw.is_empty() {
            return None;
        }
        let slot_matches = match self.report_slot.as_deref() {
            Some(s) if !slot.is_empty() => s == slot,
            _ => true,
        };
        if !slot_matches {
            return None;
        }
        self.report
            .as_ref()
            .filter(|(raw, _)| raw == candidate_raw)
            .map(|(_, rep)| Rc::clone(rep))
    }

    pub(crate) fn is_loading_for(&self, candidate_raw: &str, slot: &str) -> bool {
        !candidate_raw.is_empty()
            && self.loading_raw.as_deref() == Some(candidate_raw)
            && self.loading_slot.as_deref().unwrap_or("") == slot
    }

    pub(crate) fn plan_report_for(&self, candidate_raw: &str) -> Option<Rc<CraftPlanReport>> {
        if candidate_raw.is_empty() {
            return None;
        }
        self.plan_report
            .as_ref()
            .filter(|(raw, _)| raw == candidate_raw)
            .map(|(_, plan)| Rc::clone(plan))
    }

    pub(crate) fn invalidate_report(&mut self) {
        self.requested_generation = self.gens.craft.invalidate();
        self.plan_generation = self.gens.craft_plan.invalidate();
        self.profit_verify_generation = self.gens.profit_verify.invalidate();
        self.profit_verified_for = None;
        self.wallet_dirty = false;
        self.report = None;
        self.report_slot = None;
        self.cached_pool_index = None;
        self.loading_raw = None;
        self.loading_slot = None;
        self.plan_loading = false;
        self.plan_report = None;
        self.plan_error = None;
        self.bench_handles = None;
        self.plan_left_box = None;
        self.cancel_bench_pob_eval();
    }

    /// Updates the mounted Virtual Bench PoB button + KPI strip in-place if alive (P9-8).
    pub(crate) fn try_refresh_bench_pob_in_place(&self) -> bool {
        self.bench_handles.as_ref().is_some_and(|h| {
            refresh_bench_pob_in_place(h, self.bench_pob_loading, self.bench_pob_delta.as_ref())
        })
    }

    /// Cancels any in-flight Virtual Bench PoB evaluation and clears stale delta/slot state.
    pub(crate) fn cancel_bench_pob_eval(&mut self) {
        self.bench_pob_gen = self.gens.bench_pob.invalidate();
        self.bench_pob_loading = false;
        self.bench_pob_delta = None;
        self.bench_pob_slot = None;
    }

    /// Invalidates cached or in-flight Virtual Bench PoB diff whenever the active slot changes.
    pub(crate) fn sync_bench_slot(&mut self, slot_name: &str) {
        if !slot_name.is_empty()
            && self
                .bench_pob_slot
                .as_deref()
                .is_some_and(|s| s != slot_name)
        {
            self.cancel_bench_pob_eval();
        }
    }

    /// Bumps generation to trigger a silent background craft re-analysis (e.g. after a wallet edit)
    /// without wiping the currently displayed Craft Bench / Wallet sub-tab.
    pub(crate) fn start_background_refresh(
        &mut self,
        candidate_raw: &str,
        slot: &str,
    ) -> Generation<CraftTag> {
        let generation = self.gens.craft.next();
        self.requested_generation = generation;
        self.wallet_dirty = false;
        self.loading_raw = Some(candidate_raw.to_string());
        self.loading_slot = Some(slot.to_string());
        generation
    }

    /// Clears in-flight loading state when `generation` matches `requested_generation` (or is `ZERO`).
    /// Returns `true` when loading state was actually cleared.
    pub(crate) fn clear_loading(&mut self, generation: Generation<CraftTag>) -> bool {
        if generation.is_zero() || self.requested_generation == generation {
            let had = self.loading_raw.is_some() || self.loading_slot.is_some();
            self.loading_raw = None;
            self.loading_slot = None;
            had
        } else {
            false
        }
    }

    /// Resets item-specific transient state (pool search, current plan, virtual bench) when
    /// inspecting a different item, while keeping `last_pinned_plan` alive for auto-diff tracking.
    pub(crate) fn reset_pool_search(&mut self) {
        self.search_query.clear();
        self.pool_filter = CraftPoolFilter::All;
        self.cached_pool_index = None;
        self.plan_generation = self.gens.craft_plan.invalidate();
        self.plan_loading = false;
        self.plan_report = None;
        self.plan_error = None;
        self.targets_seeded_for_raw = None;
        self.bench = None;
        self.bench_for_raw = None;
        self.bench_omens = VirtualBenchOmens::default();
        self.bench_picker_open = false;
        self.bench_status = None;
        self.bench_handles = None;
        self.plan_left_box = None;
        self.cancel_bench_pob_eval();
    }

    pub(crate) fn pool_index_for(
        &mut self,
        report: &Rc<DeterministicCraftReport>,
    ) -> Rc<CachedPoolIndex> {
        let ptr = Rc::as_ptr(report) as usize;
        if let Some(ref cached) = self.cached_pool_index
            && cached.report_ptr == ptr
        {
            return Rc::clone(cached);
        }
        let built = Rc::new(CachedPoolIndex::build(report));
        self.cached_pool_index = Some(Rc::clone(&built));
        built
    }

    /// Updates `last_pinned_plan` mid-craft progress diff when a newly copied item matches the
    /// pinned plan's base name. Ignores Unique items and unrelated locked/corrupted drops that
    /// share zero explicit mod lines or groups with the pinned craft item.
    pub(crate) fn update_pinned_plan_diff(
        &mut self,
        candidate_raw: &str,
        report: &DeterministicCraftReport,
    ) {
        let Some(ref mut pinned) = self.last_pinned_plan else {
            return;
        };
        if pinned.item_raw == candidate_raw {
            return;
        }
        let curr = &report.item;
        if !pinned.matches_item(curr) {
            return;
        }
        let diff = diff_craft_progress(&pinned.item_state, curr, &pinned.plan, &pinned.targets);
        pinned.last_diff = Some(diff);
        pinned.item_raw = candidate_raw.to_string();
        pinned.item_state = curr.clone();
    }

    /// Ensures `selected_targets` are seeded for `candidate_raw` on first load.
    pub(crate) fn ensure_targets_seeded(
        &mut self,
        candidate_raw: &str,
        report: &DeterministicCraftReport,
    ) {
        if self.targets_seeded_for_raw.as_deref() == Some(candidate_raw) {
            return;
        }
        // If we have a pinned plan matching this exact item, inherit its targets!
        if let Some(ref pinned) = self.last_pinned_plan
            && pinned.matches_item(&report.item)
            && !pinned.targets.is_empty()
        {
            self.selected_targets = pinned.targets.clone();
            self.targets_seeded_for_raw = Some(candidate_raw.to_string());
            return;
        }
        self.selected_targets = seed_default_targets(report);
        self.targets_seeded_for_raw = Some(candidate_raw.to_string());
    }

    /// Ensures `VirtualBenchState` is initialized for `candidate_raw`.
    pub(crate) fn ensure_bench_initialized(
        &mut self,
        candidate_raw: &str,
        report: &DeterministicCraftReport,
    ) {
        if self.bench_for_raw.as_deref() == Some(candidate_raw) && self.bench.is_some() {
            return;
        }
        let seed = stable_seed_from_str(candidate_raw) ^ 0x51A7_BEEF_1337;
        self.bench = Some(VirtualBenchState::from_item_with_db(
            report.item.clone(),
            seed,
            self.pool.as_deref(),
        ));
        self.bench_for_raw = Some(candidate_raw.to_string());
        self.bench_status = None;
        self.cancel_bench_pob_eval();
    }

    /// Adds a target mod to `selected_targets` (up to `MAX_TARGETS = 4`, deduped by group+slot).
    /// Returns `Ok(true)` if added, `Ok(false)` if already present, or `Err` if cap reached.
    pub(crate) fn add_plan_target(&mut self, spec: CraftTargetSpec) -> Result<bool, String> {
        if self
            .selected_targets
            .iter()
            .any(|t| t.group.eq_ignore_ascii_case(&spec.group) && t.affix_type == spec.affix_type)
        {
            return Ok(false);
        }
        if self.selected_targets.len() >= crate::craft::MAX_TARGETS {
            return Err(format!(
                "Maximum {} target mods per plan. Remove one first.",
                crate::craft::MAX_TARGETS
            ));
        }
        self.selected_targets.push(spec);
        self.plan_generation = self.gens.craft_plan.invalidate();
        self.plan_loading = false;
        self.plan_report = None;
        self.plan_error = None;
        Ok(true)
    }

    pub(crate) fn remove_plan_target(&mut self, idx: usize) {
        if idx < self.selected_targets.len() {
            self.selected_targets.remove(idx);
            self.plan_generation = self.gens.craft_plan.invalidate();
            self.plan_loading = false;
            self.plan_report = None;
            self.plan_error = None;
        }
    }

    pub(crate) fn cycle_plan_target_tier(&mut self, idx: usize, report: &DeterministicCraftReport) {
        let Some(spec) = self.selected_targets.get_mut(idx) else {
            return;
        };
        spec.min_tier = match spec.min_tier {
            1 => 2,
            2 => 3,
            _ => 1,
        };
        spec.min_ilvl =
            resolve_target_min_ilvl(report, &spec.group, spec.affix_type, spec.min_tier);
        self.plan_generation = self.gens.craft_plan.invalidate();
        self.plan_loading = false;
        self.plan_report = None;
        self.plan_error = None;
    }

    pub(crate) fn begin_plan_solve(&mut self) -> Generation<CraftPlanTag> {
        let generation = self.gens.craft_plan.next();
        self.plan_generation = generation;
        self.plan_loading = true;
        self.plan_error = None;
        generation
    }

    /// Switches `solve_mode`. When a solve is already in flight, bumps `plan_generation` and
    /// clears `plan_loading` so stale replies are discarded and `Solve Plan` can be re-enabled.
    /// Returns `(changed, cancelled_loading)`.
    pub(crate) fn set_solve_mode(&mut self, mode: SolveMode) -> (bool, bool) {
        if self.solve_mode == mode {
            return (false, false);
        }
        self.solve_mode = mode;
        let was_loading = self.plan_loading;
        if was_loading {
            self.plan_generation = self.gens.craft_plan.invalidate();
            self.plan_loading = false;
        }
        (true, was_loading)
    }

    pub(crate) fn apply_plan_ready(
        &mut self,
        candidate_raw: String,
        generation: Generation<CraftPlanTag>,
        plan: CraftPlanReport,
    ) -> bool {
        if generation != self.plan_generation || candidate_raw.is_empty() {
            return false;
        }
        self.plan_loading = false;
        self.plan_error = None;
        self.plan_report = Some((candidate_raw, Rc::new(plan)));
        true
    }

    pub(crate) fn apply_plan_error(
        &mut self,
        generation: Generation<CraftPlanTag>,
        message: String,
    ) -> bool {
        if !generation.is_zero() && generation != self.plan_generation {
            return false;
        }
        self.plan_loading = false;
        self.plan_error = Some(message);
        true
    }

    pub(crate) fn begin_bench_pob_eval(&mut self) -> Generation<BenchPobTag> {
        let generation = self.gens.bench_pob.next();
        self.bench_pob_gen = generation;
        self.bench_pob_loading = true;
        generation
    }

    pub(crate) fn apply_bench_pob_delta(
        &mut self,
        generation: Generation<BenchPobTag>,
        dps_pct: f64,
        ehp_pct: f64,
        max_hit_delta: f64,
        summary: String,
    ) -> bool {
        if generation != self.bench_pob_gen {
            return false;
        }
        self.bench_pob_loading = false;
        self.bench_pob_delta = Some(BenchPobDelta {
            dps_pct,
            ehp_pct,
            max_hit_delta,
            summary,
        });
        true
    }
}

fn stable_seed_from_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if h == 0 { 0x9E37_79B9_7F4A_7C15 } else { h }
}
