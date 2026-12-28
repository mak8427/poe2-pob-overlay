//! Native in-game GTK4 `⚒ Craft` inspector & 4-tab in-place expandable Craft Bench.
//!
//! Operates in two modes inside the same Wayland `Layer::Overlay` HUD window:
//! 1. **Compact (`510px`, `KeyboardMode::None`)**: de-boxed quiet status bar, conditional safety
//!    warnings & pinned plan tracker, combined 2-column Whittling | Fracture hairline strip,
//!    deduplicated Top 3 Next Moves, clean fixed-column Mod Risk Ladder (`Safest → Costliest`),
//!    conditional full-item Pre-Vaal warning, and a quiet Craft Bench footer caption.
//! 2. **Expanded Craft Bench (`~840px × ~68%h`, auto-pinned, unified `.drawer-topbar`)**:
//!    4 cohesive workflow tabs with underline `.craft-subtab` navigation:
//!    - `1. Plan & Risk` (default 58/42 split, `KeyboardMode::None`): target mod selector,
//!      Min-EV / Max Budget % / SSF MDP solver, Craft-vs-Buy + Trade2 `Buy Similar ↗`,
//!      Cairo 10k concrete MC percentile bar, branching step recipe + full right-column audit.
//!    - `2. Virtual Bench` (46/54 split, `KeyboardMode::None`): interactive PoE 2 1.0 orb/omen
//!      sandbox, What-If roll/mod editor, 50-step Undo/Reset, live PoB 2 `% DPS / % EHP / Max Hit`
//!      diff, and newest-first Bench Log.
//!    - `3. Pool & Essences` (100% width, `KeyboardMode::OnDemand` for search `Entry`):
//!      fixed-width tabular mod pool + Essences view with 1-click `[+Plan]` and `[+Sim]`.
//!    - `4. Wallet` (38/62 split, `KeyboardMode::None`): Policy & Budget controls + stash stacks
//!      with `Need ~N` badges from the active craft plan.

use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DaemonGenerations, Generation, ProfitVerifyTag,
};
use crate::craft::{
    AbyssalBoneTier, AffixSlot, BudgetMode, BuildCraftWorth, CraftItemState, CraftPlanAction,
    CraftPlanReport, CraftPool, CraftProgressDiff, CraftProgressOutcome, CraftRecipeStep,
    CraftTargetSpec, CraftVsBuyVerdict, DeterministicCraftReport, EssenceGuaranteeView,
    EssenceTier, ItemRarity, McVerificationReport, ModPoolKind, NextMoveRecommendation,
    PoolEntryView, PreLockCheckItem, ProfitCraftReport, ProfitCraftVerdict,
    ProfitMoveRecommendation,
    ProfitVerificationState, ResolvedCraftMod, SafetySeverity, SafetyWarning, SolveMode,
    VirtualBenchLogEntry, VirtualBenchState, WalletState, WalletValuationMode, WeightProvenance,
    WeightTable, WhittlingAssessment, assess_build_craft_worth, canonicalize_currency_name,
    diff_craft_progress, evaluate_fracturing_orb, has_verifiable_profit_candidates,
    solver_price_material_ex,
};
use crate::craft::profit::{format_ex_compact, format_signed_ex};
use crate::price::economy::EconomySnapshot;
use crate::types::{ComparisonResult, ModRemovalDelta};
use crate::ui::OverlayUi;
use crate::ui::format::{
    clear_box, decision_of, fmt_diff, fmt_num, fmt_pct, format_price_ex, rule,
};
use crate::ui::scaling::{MonitorMetrics, scale_px};
use crate::ui::tabs::{build_base_hint_strip, should_show_base_craft_hint};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_base_craft_hint, explain_compact_plan_tracker, explain_craft_expand_button,
    explain_craft_mc_bar, explain_craft_move_goal, explain_craft_recipe_step,
    explain_craft_solve_mode, explain_craft_target_chip, explain_craft_vs_buy,
    explain_craft_worth_banner, explain_essence_guarantee, explain_fracture_odds,
    explain_mod_risk_row_with_status, explain_next_craft_move, explain_pool_entry,
    explain_pre_lock_item, explain_profit_craft_move, explain_safety_warning,
    explain_virtual_bench_omen, explain_virtual_bench_orb, explain_wallet_mode,
    explain_whittling_requires_rare, explain_whittling_target,
};
use gtk4::cairo;
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, DrawingArea, Entry, EventControllerFocus, FlowBox, Grid, Label,
    Orientation, PolicyType, ScrolledWindow, SelectionMode,
};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Cap rendered pool rows so GTK4 layout & paint stays `< 5 ms` even on huge weapon pools.
const MAX_POOL_ROWS: usize = 120;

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
        if curr.rarity == ItemRarity::Unique {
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
struct CraftEvalContext {
    decision: Option<&'static str>,
    dps_pct: Option<f64>,
    ehp_pct: Option<f64>,
}

impl CraftEvalContext {
    fn from_result(res: &ComparisonResult, slot_name: &str) -> Self {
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

#[derive(Debug, Default)]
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
        self.cancel_bench_pob_eval();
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
        let diff = diff_craft_progress(
            &pinned.item_state,
            curr,
            &pinned.plan,
            &pinned.targets,
        );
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
        if self.selected_targets.iter().any(|t| {
            t.group.eq_ignore_ascii_case(&spec.group) && t.affix_type == spec.affix_type
        }) {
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

    pub(crate) fn cycle_plan_target_tier(
        &mut self,
        idx: usize,
        report: &DeterministicCraftReport,
    ) {
        let Some(spec) = self.selected_targets.get_mut(idx) else {
            return;
        };
        spec.min_tier = match spec.min_tier {
            1 => 2,
            2 => 3,
            _ => 1,
        };
        spec.min_ilvl = resolve_target_min_ilvl(report, &spec.group, spec.affix_type, spec.min_tier);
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

/// Wraps Craft tab content in a vertical `ScrolledWindow` that never propagates horizontal
/// natural width, preventing compact Craft views from stretching the compact overlay card wider.
fn wrap_craft_scroll_scaled(body: &GtkBox, inner: &GtkBox, max_h: i32) {
    let sw = ScrolledWindow::new();
    sw.set_policy(PolicyType::External, PolicyType::Automatic);
    sw.set_max_content_height(max_h.max(160));
    sw.set_propagate_natural_height(true);
    sw.set_propagate_natural_width(false);
    sw.set_overlay_scrolling(false);
    sw.set_child(Some(inner));
    body.append(&sw);
}

/// Scaled vertical chrome headroom reserved above/below expanded drawer scroll areas.
pub(crate) fn expanded_chrome_headroom(eff_scale: f64) -> i32 {
    scale_px(350, eff_scale, 260)
}

/// Computes the expanded Craft Bench logical width (`1.65×` compact width clamped to scaled
/// `760..=960` bounds, and never wider than `mon.width - 24` so it fits cleanly inside any monitor).
pub(crate) fn compute_expanded_card_width(
    compact_w: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
) -> i32 {
    let base = compact_w.max(320);
    let desired = ((base as f64) * 1.65).round() as i32;
    let min_w = scale_px(760, eff_scale, 640);
    let max_w = scale_px(960, eff_scale, 760).max(min_w);
    let clamped = desired.clamp(min_w, max_w);
    if mon.width > 0 {
        let max_fit = (mon.width - 24).max(320);
        clamped.min(max_fit).max(base.min(max_fit))
    } else {
        clamped.max(base)
    }
}

/// Computes the expanded drawer scroll height (`~48%` of monitor height, capped at scaled `510px`
/// and reserving chrome headroom so Plan & Risk / Pool & Essences never bloat vertically).
pub(crate) fn compute_expanded_scroll_max_height(
    compact_scroll_h: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
) -> i32 {
    let floor_h = compact_scroll_h.max(200);
    if mon.height > 0 {
        let chrome_h = expanded_chrome_headroom(eff_scale);
        let max_fit = (mon.height - chrome_h - 24).max(200);
        let pct_h = ((mon.height as f64) * 0.48).round() as i32;
        let abs_cap = scale_px(510, eff_scale, 340);
        let desired = pct_h.min(abs_cap).min(max_fit);
        desired.max(floor_h.min(max_fit))
    } else {
        floor_h.max(460)
    }
}

/// Strict gating for Wayland `KeyboardMode::OnDemand`: ONLY `true` when the Craft Bench is
/// expanded with a loaded report AND on the `PoolAndEssences` sub-tab (where the search `Entry` lives).
/// Compact mode (`!expanded`), `PlanAndRisk`, `VirtualBench`, and `Wallet` ALWAYS return `false`.
pub(crate) fn craft_has_editable_entries(
    expanded: bool,
    sub_tab: CraftSubTab,
    has_report: bool,
) -> bool {
    has_report && expanded && sub_tab == CraftSubTab::PoolAndEssences
}

/// Pure, sortable risk entry combining a `ResolvedCraftMod` with its PoB 2 Leave-One-Mod-Out delta.
#[derive(Debug, Clone)]
pub(crate) struct RankedModRisk {
    pub mod_index: usize,
    pub slot: AffixSlot,
    pub line: String,
    pub tier_rank: Option<u8>,
    pub tier_ilvl: Option<u8>,
    pub is_fractured: bool,
    pub is_desecrated: bool,
    pub is_unrevealed_desecrated: bool,
    pub is_bloodmarked: bool,
    pub is_whittle_target: bool,
    pub has_pob_delta: bool,
    pub dps_delta_pct: f64,
    pub ehp_delta_pct: f64,
    pub max_hit_delta: f64,
    pub res_uncapped: Vec<String>,
    pub loss_score: f64,
    pub role_label: &'static str,
    pub role_css: &'static str,
    pub row_risk_css: &'static str,
}

#[inline]
fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// Sorts explicit modifiers from **Safest → Costliest to Lose** (with permanently locked
/// Fractured mods placed after removable mods) and assigns clean plain-text role flags
/// (`Locked`, `! Whittle`, `Whittle`, `★ Keep`, `Caution`, `Safe`) — zero `⚠` glyphs and
/// zero redundant `Uncaps Res` text when the PoB delta already reports `Uncaps <Elem>`.
pub(crate) fn rank_mod_risks(report: &DeterministicCraftReport) -> Vec<RankedModRisk> {
    let mut rows: Vec<RankedModRisk> = report
        .item
        .explicit_mods
        .iter()
        .map(|m| {
            let delta = find_mod_removal_delta(&report.mod_removal_risks, m);
            let is_whittle_target = report.craftable
                && report.item.rarity == ItemRarity::Rare
                && !report.whittling.blocked_by_unrevealed_desecrated
                && report.whittling.target_indices.contains(&m.index);
            let (has_pob_delta, dps_pct, ehp_pct, max_hit, res_uncapped) = match delta {
                Some(d) => (
                    true,
                    sanitize_f64(d.dps_delta_pct),
                    sanitize_f64(d.ehp_delta_pct),
                    sanitize_f64(d.max_hit_delta),
                    d.res_uncapped.clone(),
                ),
                None => (false, 0.0, 0.0, 0.0, Vec::new()),
            };
            let dps_loss = (-dps_pct).max(0.0);
            let ehp_loss = (-ehp_pct).max(0.0);
            let mh_loss = (-max_hit).max(0.0) / 100.0;
            let uncap_penalty = (res_uncapped.len() as f64) * 50.0;
            let loss_score = dps_loss + ehp_loss + mh_loss + uncap_penalty;

            RankedModRisk {
                mod_index: m.index,
                slot: m.slot,
                line: m.line.clone(),
                tier_rank: m.tier_rank,
                tier_ilvl: m.tier_ilvl,
                is_fractured: m.is_fractured,
                is_desecrated: m.is_desecrated,
                is_unrevealed_desecrated: m.is_unrevealed_desecrated,
                is_bloodmarked: m.is_bloodmarked,
                is_whittle_target,
                has_pob_delta,
                dps_delta_pct: dps_pct,
                ehp_delta_pct: ehp_pct,
                max_hit_delta: max_hit,
                res_uncapped,
                loss_score,
                role_label: "",
                role_css: "",
                row_risk_css: "risk-safe",
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        a.is_fractured
            .cmp(&b.is_fractured)
            .then_with(|| a.loss_score.total_cmp(&b.loss_score))
            .then_with(|| {
                a.tier_ilvl
                    .unwrap_or(u8::MAX)
                    .cmp(&b.tier_ilvl.unwrap_or(u8::MAX))
            })
            .then_with(|| a.mod_index.cmp(&b.mod_index))
    });

    let top_removable_idx = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.is_fractured && r.has_pob_delta && r.loss_score >= 3.0)
        .max_by(|(_, a), (_, b)| a.loss_score.total_cmp(&b.loss_score))
        .map(|(i, _)| i);

    for (idx, r) in rows.iter_mut().enumerate() {
        let high_loss = r.dps_delta_pct <= -8.0
            || r.ehp_delta_pct <= -8.0
            || r.max_hit_delta <= -500.0;
        let med_loss = r.dps_delta_pct <= -2.0
            || r.ehp_delta_pct <= -2.0
            || r.max_hit_delta <= -150.0;

        let (lbl, flag_css, row_css) = if r.is_fractured {
            ("Locked", "locked", "risk-locked")
        } else if !r.res_uncapped.is_empty() {
            // Delta column already displays "Uncaps Fire/Cold/Light", so NEVER duplicate "Uncaps Res"!
            if r.is_whittle_target {
                ("⚠ Whittle", "keep", "risk-protect")
            } else {
                ("★ Keep", "keep", "risk-protect")
            }
        } else if r.is_whittle_target {
            if high_loss {
                ("⚠ Whittle", "keep", "risk-protect")
            } else {
                ("Whittle", "whittle", "risk-whittle")
            }
        } else if high_loss || top_removable_idx == Some(idx) {
            ("★ Keep", "keep", "risk-protect")
        } else if med_loss {
            ("Caution", "caution", "risk-caution")
        } else if r.has_pob_delta {
            ("Safe", "safe", "risk-safe")
        } else if r.is_unrevealed_desecrated {
            ("Unrev", "whittle", "risk-whittle")
        } else {
            ("", "", "risk-safe")
        };
        r.role_label = lbl;
        r.role_css = flag_css;
        r.row_risk_css = row_css;
    }

    rows
}

fn find_mod_removal_delta<'a>(
    risks: &'a [ModRemovalDelta],
    m: &ResolvedCraftMod,
) -> Option<&'a ModRemovalDelta> {
    risks
        .iter()
        .find(|d| d.mod_index == m.index)
        .or_else(|| {
            let trimmed = m.line.trim();
            (!trimmed.is_empty()).then(|| risks.iter().find(|d| d.mod_line.trim() == trimmed))?
        })
}

/// Aggregated mod-group entry for the Mod Pool Explorer (one row per rollable group).
#[derive(Debug, Clone)]
pub(crate) struct GroupedPoolEntry {
    pub best_mod_id: String,
    pub slot: AffixSlot,
    pub pool: ModPoolKind,
    pub group: String,
    pub affix_name: String,
    pub stat_line: String,
    pub best_tier_rank: u8,
    pub worst_tier_rank: u8,
    pub total_tiers: u8,
    pub rollable_tiers: usize,
    pub best_ilvl: u8,
    pub min_ilvl: u8,
    pub mod_tags: Vec<String>,
    pub trade_hashes: Vec<u64>,
    pub already_on_item_group: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PoolFilterCounts {
    pub all: usize,
    pub prefix: usize,
    pub suffix: usize,
    pub bloodmarked: usize,
    pub desecrated: usize,
    pub essences: usize,
}

fn pool_kind_label(pool: ModPoolKind) -> &'static str {
    match pool {
        ModPoolKind::Bloodmarked => "bloodmarked",
        ModPoolKind::Veiled => "desecrated",
        ModPoolKind::Jewel => "jewel",
        ModPoolKind::Corrupted => "corrupted",
        ModPoolKind::Flask => "flask",
        ModPoolKind::Charm => "charm",
        ModPoolKind::AssassinCoin => "coin",
        ModPoolKind::Item | ModPoolKind::Unknown => "standard",
    }
}

fn group_pool_entries<'a>(
    entries: impl IntoIterator<Item = &'a PoolEntryView>,
) -> Vec<GroupedPoolEntry> {
    let mut map: BTreeMap<(u8, u8, &str), Vec<&PoolEntryView>> = BTreeMap::new();
    for e in entries {
        let slot_ord = match e.slot {
            AffixSlot::Prefix => 0,
            AffixSlot::Suffix => 1,
            AffixSlot::Corrupted => 2,
            AffixSlot::Unknown => 3,
        };
        let pool_ord = match e.pool {
            ModPoolKind::Item => 0,
            ModPoolKind::Jewel => 1,
            ModPoolKind::Flask => 2,
            ModPoolKind::Charm => 3,
            ModPoolKind::AssassinCoin => 4,
            ModPoolKind::Veiled => 5,
            ModPoolKind::Bloodmarked => 6,
            ModPoolKind::Corrupted => 7,
            ModPoolKind::Unknown => 8,
        };
        let key_group = if e.group.is_empty() {
            e.mod_id.as_str()
        } else {
            e.group.as_str()
        };
        map.entry((slot_ord, pool_ord, key_group))
            .or_default()
            .push(e);
    }

    let mut out = Vec::with_capacity(map.len());
    for tiers in map.into_values() {
        let best = tiers
            .iter()
            .copied()
            .min_by(|a, b| {
                let ra = if a.tier_rank == 0 { u8::MAX } else { a.tier_rank };
                let rb = if b.tier_rank == 0 { u8::MAX } else { b.tier_rank };
                ra.cmp(&rb)
                    .then_with(|| b.required_ilvl.cmp(&a.required_ilvl))
                    .then_with(|| a.mod_id.cmp(&b.mod_id))
            })
            .expect("group has at least one entry");
        let worst_tier_rank = tiers
            .iter()
            .map(|e| e.tier_rank)
            .filter(|&r| r > 0)
            .max()
            .unwrap_or(best.tier_rank);
        let min_ilvl = tiers.iter().map(|e| e.required_ilvl).min().unwrap_or(best.required_ilvl);
        let blocked = tiers.iter().any(|e| e.already_on_item_group);
        out.push(GroupedPoolEntry {
            best_mod_id: best.mod_id.clone(),
            slot: best.slot,
            pool: best.pool,
            group: best.group.clone(),
            affix_name: best.affix_name.clone(),
            stat_line: best.stat_line.clone(),
            best_tier_rank: best.tier_rank,
            worst_tier_rank,
            total_tiers: best.total_tiers,
            rollable_tiers: tiers.len(),
            best_ilvl: best.required_ilvl,
            min_ilvl,
            mod_tags: best.mod_tags.clone(),
            trade_hashes: best.trade_hashes.clone(),
            already_on_item_group: blocked,
        });
    }

    out.sort_by(|a, b| {
        a.already_on_item_group
            .cmp(&b.already_on_item_group)
            .then_with(|| b.best_ilvl.cmp(&a.best_ilvl))
            .then_with(|| a.best_tier_rank.cmp(&b.best_tier_rank))
            .then_with(|| a.stat_line.cmp(&b.stat_line))
    });
    out
}

#[derive(Debug, Clone)]
pub(crate) struct IndexedPoolEntry {
    pub entry: GroupedPoolEntry,
    pub clean_stat: String,
    pub search_haystack: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedPoolIndex {
    pub report_ptr: usize,
    pub counts: PoolFilterCounts,
    pub all: Vec<IndexedPoolEntry>,
    /// Indices into `all` for base-rollable (`Item`/`Jewel`/`Flask`/`Charm`) pool entries,
    /// pre-sorted by `target_priority_score` descending.
    /// descending so `suggest_extra_targets_from_index` and the Virtual Bench picker avoid
    /// rebuilding `group_pool_entries` on every click.
    pub item_priority_indices: Vec<usize>,
}

impl CachedPoolIndex {
    pub(crate) fn build(report: &Rc<DeterministicCraftReport>) -> Self {
        let grouped = group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .chain(report.bloodmarked_pool.iter()),
        );
        let mut counts = PoolFilterCounts {
            essences: report.available_essences.len(),
            ..PoolFilterCounts::default()
        };
        let mut all = Vec::with_capacity(grouped.len());
        let mut item_priority_indices = Vec::new();
        for entry in grouped {
            counts.all += 1;
            if entry.pool == ModPoolKind::Bloodmarked {
                counts.bloodmarked += 1;
            } else {
                match entry.slot {
                    AffixSlot::Prefix => counts.prefix += 1,
                    AffixSlot::Suffix => counts.suffix += 1,
                    _ => {}
                }
                if entry.pool == ModPoolKind::Veiled {
                    counts.desecrated += 1;
                }
            }
            let is_item_pool = matches!(
                entry.pool,
                ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
            );
            let clean_stat = clean_pool_stat_display(&entry.stat_line);
            let mut hay = String::with_capacity(
                entry.stat_line.len() + entry.group.len() + entry.affix_name.len() + 32,
            );
            hay.push_str(&entry.stat_line.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&entry.group.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&entry.affix_name.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&entry.slot.short_label().to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(pool_kind_label(entry.pool));
            for tag in &entry.mod_tags {
                hay.push('\x1f');
                hay.push_str(&tag.to_ascii_lowercase());
            }
            let idx = all.len();
            all.push(IndexedPoolEntry {
                entry,
                clean_stat,
                search_haystack: hay,
            });
            if is_item_pool {
                item_priority_indices.push(idx);
            }
        }
        item_priority_indices.sort_by_key(|&i| std::cmp::Reverse(target_priority_score(&all[i].entry)));
        Self {
            report_ptr: Rc::as_ptr(report) as usize,
            counts,
            all,
            item_priority_indices,
        }
    }

    pub(crate) fn filter_indices(&self, filter: CraftPoolFilter, query: &str) -> Vec<usize> {
        if filter == CraftPoolFilter::Essences {
            return Vec::new();
        }
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let mut out = Vec::with_capacity(self.all.len().min(MAX_POOL_ROWS));
        for (idx, item) in self.all.iter().enumerate() {
            let e = &item.entry;
            let pass_filter = match filter {
                CraftPoolFilter::All => true,
                CraftPoolFilter::Prefix => {
                    e.pool != ModPoolKind::Bloodmarked && e.slot == AffixSlot::Prefix
                }
                CraftPoolFilter::Suffix => {
                    e.pool != ModPoolKind::Bloodmarked && e.slot == AffixSlot::Suffix
                }
                CraftPoolFilter::Bloodmarked => e.pool == ModPoolKind::Bloodmarked,
                CraftPoolFilter::Desecrated => {
                    e.pool == ModPoolKind::Veiled
                        && matches!(e.slot, AffixSlot::Prefix | AffixSlot::Suffix)
                }
                CraftPoolFilter::Essences => false,
            };
            if !pass_filter {
                continue;
            }
            if !tokens.is_empty()
                && !tokens
                    .iter()
                    .all(|tok| item.search_haystack.contains(tok.as_str()))
            {
                continue;
            }
            out.push(idx);
        }
        out
    }
}

#[cfg(test)]
fn count_unique_pool_groups<'a>(
    entries: impl IntoIterator<Item = &'a PoolEntryView>,
) -> (usize, usize) {
    let mut keys: HashSet<(u8, u8, &'a str)> = HashSet::new();
    let mut desec = 0usize;
    for e in entries {
        let slot_ord = match e.slot {
            AffixSlot::Prefix => 0,
            AffixSlot::Suffix => 1,
            AffixSlot::Corrupted => 2,
            AffixSlot::Unknown => 3,
        };
        let pool_ord = match e.pool {
            ModPoolKind::Item => 0,
            ModPoolKind::Jewel => 1,
            ModPoolKind::Flask => 2,
            ModPoolKind::Charm => 3,
            ModPoolKind::AssassinCoin => 4,
            ModPoolKind::Veiled => 5,
            ModPoolKind::Bloodmarked => 6,
            ModPoolKind::Corrupted => 7,
            ModPoolKind::Unknown => 8,
        };
        let key_group = if e.group.is_empty() {
            e.mod_id.as_str()
        } else {
            e.group.as_str()
        };
        if keys.insert((slot_ord, pool_ord, key_group)) && e.pool == ModPoolKind::Veiled {
            desec += 1;
        }
    }
    (keys.len(), desec)
}

/// Computes grouped counts for every Pool & Essences filter pill (zero String clones).
#[cfg(test)]
pub(crate) fn compute_pool_counts(report: &DeterministicCraftReport) -> PoolFilterCounts {
    let (pre_len, pre_desec) = count_unique_pool_groups(report.prefix_pool.iter());
    let (suf_len, suf_desec) = count_unique_pool_groups(report.suffix_pool.iter());
    let (blood_len, _) = count_unique_pool_groups(report.bloodmarked_pool.iter());
    PoolFilterCounts {
        all: pre_len + suf_len + blood_len,
        prefix: pre_len,
        suffix: suf_len,
        bloodmarked: blood_len,
        desecrated: pre_desec + suf_desec,
        essences: report.available_essences.len(),
    }
}

#[cfg(test)]
pub(crate) fn filter_grouped_pool(
    report: &DeterministicCraftReport,
    filter: CraftPoolFilter,
    query: &str,
) -> Vec<GroupedPoolEntry> {
    let grouped = match filter {
        CraftPoolFilter::All => group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .chain(report.bloodmarked_pool.iter()),
        ),
        CraftPoolFilter::Prefix => group_pool_entries(report.prefix_pool.iter()),
        CraftPoolFilter::Suffix => group_pool_entries(report.suffix_pool.iter()),
        CraftPoolFilter::Bloodmarked => group_pool_entries(report.bloodmarked_pool.iter()),
        CraftPoolFilter::Desecrated => group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .filter(|e| e.pool == ModPoolKind::Veiled),
        ),
        CraftPoolFilter::Essences => return Vec::new(),
    };

    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return grouped;
    }

    grouped
        .into_iter()
        .filter(|entry| matches_pool_tokens(entry, &tokens))
        .collect()
}

#[cfg(test)]
fn matches_pool_tokens(entry: &GroupedPoolEntry, tokens: &[String]) -> bool {
    let stat_low = entry.stat_line.to_ascii_lowercase();
    let group_low = entry.group.to_ascii_lowercase();
    let affix_low = entry.affix_name.to_ascii_lowercase();
    let slot_low = entry.slot.short_label().to_ascii_lowercase();
    let pool_low = pool_kind_label(entry.pool);
    tokens.iter().all(|tok| {
        stat_low.contains(tok)
            || group_low.contains(tok)
            || affix_low.contains(tok)
            || slot_low.contains(tok)
            || pool_low.contains(tok)
            || entry
                .mod_tags
                .iter()
                .any(|tag| tag.to_ascii_lowercase().contains(tok))
    })
}

fn matches_essence_query(ess: &EssenceGuaranteeView, query: &str) -> bool {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let name_low = ess.essence_name.to_ascii_lowercase();
    let stat_low = ess.guaranteed_stat.to_ascii_lowercase();
    let slot_low = ess.mod_slot.short_label().to_ascii_lowercase();
    let tier_low = essence_tier_label(ess.tier).to_ascii_lowercase();
    tokens.iter().all(|tok| {
        name_low.contains(tok)
            || stat_low.contains(tok)
            || slot_low.contains(tok)
            || tier_low.contains(tok)
    })
}

/// Converts a grouped pool entry into a clean `CraftTargetSpec` for the MDP planner.
pub(crate) fn pool_entry_to_target_spec(
    entry: &GroupedPoolEntry,
    report: &DeterministicCraftReport,
    min_tier: u8,
) -> CraftTargetSpec {
    let tier = if entry.total_tiers <= 1 {
        1
    } else {
        min_tier.clamp(1, 3)
    };
    let min_ilvl = resolve_target_min_ilvl(report, &entry.group, entry.slot, tier);
    CraftTargetSpec {
        group: entry.group.clone(),
        label: short_target_label(&entry.stat_line, &entry.group),
        affix_type: entry.slot,
        min_tier: tier,
        min_ilvl,
        essence_mod_id: None,
        trade_hashes: entry
            .trade_hashes
            .iter()
            .map(|h| format!("explicit.stat_{h}"))
            .collect(),
        min_roll_floor: None,
    }
}

fn resolve_target_min_ilvl(
    report: &DeterministicCraftReport,
    group: &str,
    slot: AffixSlot,
    min_tier: u8,
) -> u8 {
    let primary: &[PoolEntryView] = match slot {
        AffixSlot::Prefix => &report.prefix_pool,
        AffixSlot::Suffix => &report.suffix_pool,
        _ => &report.prefix_pool,
    };
    let extra: &[PoolEntryView] = match slot {
        AffixSlot::Prefix => &[],
        _ => &report.bloodmarked_pool,
    };
    let mut min_lvl = 0u8;
    for e in primary.iter().chain(extra.iter()) {
        if e.group.eq_ignore_ascii_case(group)
            && (min_tier == 0 || e.tier_rank == 0 || e.tier_rank <= min_tier)
            && (min_lvl == 0 || e.required_ilvl < min_lvl)
        {
            min_lvl = e.required_ilvl;
        }
    }
    min_lvl
}

/// Replaces raw GGG/PoB Lua stat format placeholders (e.g. `{0:+}%` -> `+#%`, `{0}` -> `#`)
/// so Desecrated/pool/Essence descriptions read cleanly in the HUD.
pub(crate) fn clean_pool_stat_display(s: &str) -> String {
    if !s.contains('{') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel_close) = s[i + 1..].find('}')
        {
            let close = i + 1 + rel_close;
            let inner = &s[i + 1..close];
            let (idx_part, fmt_opt) = match inner.split_once(':') {
                Some((a, b)) => (a, Some(b)),
                None => (inner, None),
            };
            let valid_idx = !idx_part.is_empty() && idx_part.bytes().all(|b| b.is_ascii_digit());
            let valid_fmt = fmt_opt.is_none_or(|f| !f.contains(' ') && !f.contains('{'));
            if valid_idx && valid_fmt {
                if fmt_opt.is_some_and(|f| f.starts_with('+')) {
                    out.push_str("+#");
                } else {
                    out.push('#');
                }
                if fmt_opt.is_some_and(|f| f.contains('%')) && !s[close + 1..].starts_with('%') {
                    out.push('%');
                }
                i = close + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn short_target_label(stat_line: &str, group: &str) -> String {
    let sanitized = clean_pool_stat_display(stat_line);
    let stat_line = sanitized.as_str();
    let low = stat_line.to_ascii_lowercase();
    if low.contains("movement speed") {
        return "Move Speed".to_string();
    }
    if low.contains("maximum life") && !low.contains("energy shield") {
        return "Max Life".to_string();
    }
    if low.contains("to spirit") {
        return "Spirit".to_string();
    }
    if low.contains("fire resistance") && !low.contains("all elemental") {
        return "Fire Res".to_string();
    }
    if low.contains("cold resistance") && !low.contains("all elemental") {
        return "Cold Res".to_string();
    }
    if low.contains("lightning resistance") && !low.contains("all elemental") {
        return "Light Res".to_string();
    }
    if low.contains("chaos resistance") {
        return "Chaos Res".to_string();
    }
    if low.contains("all elemental resistances") {
        return "All Ele Res".to_string();
    }
    if low.contains("to level of all") {
        if let Some(pos) = stat_line.find("all ") {
            let tail = &stat_line[pos + 4..];
            let clean = tail
                .trim_end_matches("Skills")
                .trim_end_matches("Gems")
                .trim();
            if !clean.is_empty() {
                return format!("+{clean} Lvl");
            }
        }
        return "+Skill Lvl".to_string();
    }
    let is_hybrid = stat_line.contains(" / ");
    if low.contains("increased physical damage") && !low.contains("accuracy") && !is_hybrid {
        return "Phys %".to_string();
    }
    if low.contains("increased energy shield")
        && !low.contains("evasion")
        && !low.contains("armour")
        && !is_hybrid
    {
        return "ES %".to_string();
    }
    if low.contains("increased armour") && !low.contains("evasion") && !low.contains("energy") {
        if low.contains("stun threshold") {
            return "Armour % / Stun".to_string();
        }
        if !is_hybrid {
            return "Armour %".to_string();
        }
    }
    if low.contains("increased evasion")
        && !low.contains("armour")
        && !low.contains("energy")
        && !is_hybrid
    {
        return "Evasion %".to_string();
    }
    if low.contains("to armour")
        && !low.contains("increased")
        && !low.contains("elemental")
        && !is_hybrid
    {
        return "Flat Armour".to_string();
    }
    if low.contains("attack speed") {
        return "Atk Speed".to_string();
    }
    if low.contains("cast speed") {
        return "Cast Speed".to_string();
    }
    if low.contains("critical hit chance") {
        return "Crit Chance".to_string();
    }
    if low.contains("critical damage bonus") {
        return "Crit Bonus".to_string();
    }
    if low.contains("maximum mana") {
        return "Max Mana".to_string();
    }
    if low.contains("spell damage") {
        return "Spell Dmg".to_string();
    }
    let clean = stat_line
        .split(" / ")
        .next()
        .unwrap_or(group)
        .trim();
    let trimmed: String = clean.chars().take(24).collect();
    if trimmed.is_empty() {
        group.to_string()
    } else {
        trimmed
    }
}

fn target_priority_score(entry: &GroupedPoolEntry) -> i32 {
    let low = entry.stat_line.to_ascii_lowercase();
    let mut score = 0;
    if matches!(
        entry.pool,
        ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
    ) {
        score += 30;
    } else if entry.pool == ModPoolKind::Veiled {
        score += 5;
    } else {
        score -= 40;
    }
    if !entry.trade_hashes.is_empty() {
        score += 20;
    }
    if entry.already_on_item_group {
        score += 15;
    }
    if low.contains("to level of all") || low.contains("movement speed") || low.contains("to spirit")
    {
        score += 60;
    } else if low.contains("maximum life")
        || low.contains("increased physical damage")
        || low.contains("increased energy shield")
        || low.contains("increased armour")
        || low.contains("increased evasion")
        || low.contains("spell damage")
    {
        score += 45;
    } else if low.contains("chaos resistance")
        || low.contains("all elemental resistances")
        || low.contains("fire resistance")
        || low.contains("cold resistance")
        || low.contains("lightning resistance")
        || low.contains("attack speed")
        || low.contains("cast speed")
        || low.contains("critical")
    {
        score += 35;
    } else if low.contains("light radius") || low.contains("thorns") || low.contains("reduced attribute")
    {
        score -= 50;
    }
    score + (entry.best_ilvl as i32) / 4
}

/// Auto-seeds 2–3 high-value craft target specs from the item's rollable pool so the player can
/// click `Solve Plan` immediately.
pub(crate) fn seed_default_targets(report: &DeterministicCraftReport) -> Vec<CraftTargetSpec> {
    let mut pre = group_pool_entries(report.prefix_pool.iter().filter(|e| {
        matches!(
            e.pool,
            ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
        )
    }));
    let mut suf = group_pool_entries(report.suffix_pool.iter().filter(|e| {
        matches!(
            e.pool,
            ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
        )
    }));
    pre.sort_by_key(|a| std::cmp::Reverse(target_priority_score(a)));
    suf.sort_by_key(|a| std::cmp::Reverse(target_priority_score(a)));

    let mut out = Vec::new();
    for entry in pre.into_iter().take(2) {
        out.push(pool_entry_to_target_spec(&entry, report, 2));
    }
    if let Some(entry) = suf.into_iter().next() {
        out.push(pool_entry_to_target_spec(&entry, report, 2));
    }
    out.truncate(3);
    out
}

fn suggest_extra_targets_from_index<'a>(
    pool_index: &'a CachedPoolIndex,
    selected: &[CraftTargetSpec],
    limit: usize,
) -> Vec<&'a GroupedPoolEntry> {
    let mut seen_labels: HashSet<String> = selected
        .iter()
        .map(|t| t.label.trim().to_ascii_lowercase())
        .collect();
    let mut picked = Vec::with_capacity(limit);
    for &idx in &pool_index.item_priority_indices {
        let e = &pool_index.all[idx].entry;
        if selected
            .iter()
            .any(|t| t.group.eq_ignore_ascii_case(&e.group) && t.affix_type == e.slot)
        {
            continue;
        }
        let lbl_key = short_target_label(&e.stat_line, &e.group).to_ascii_lowercase();
        if seen_labels.insert(lbl_key) {
            picked.push(e);
            if picked.len() >= limit {
                break;
            }
        }
    }
    picked
}

fn essence_tier_label(tier: EssenceTier) -> &'static str {
    match tier {
        EssenceTier::Lesser => "Lesser",
        EssenceTier::Normal => "Normal",
        EssenceTier::Greater => "Greater",
        EssenceTier::Perfect => "Perfect",
        EssenceTier::Corrupted => "Corrupted",
    }
}

fn slot_short_code(slot: AffixSlot) -> (&'static str, Option<&'static str>) {
    match slot {
        AffixSlot::Prefix => ("PRE", Some("affix-pre")),
        AffixSlot::Suffix => ("SUF", Some("affix-suf")),
        AffixSlot::Corrupted => ("COR", None),
        AffixSlot::Unknown => ("MOD", None),
    }
}

fn format_compact_delta(r: &RankedModRisk) -> (String, &'static str) {
    if !r.has_pob_delta {
        return if r.is_unrevealed_desecrated {
            ("Unrevealed".to_string(), "diff-warn")
        } else {
            ("–".to_string(), "diff-zero")
        };
    }
    if !r.res_uncapped.is_empty() {
        let res_txt = if r.res_uncapped.len() == 1 {
            format!("Uncaps {}", r.res_uncapped[0])
        } else {
            let short: Vec<String> = r
                .res_uncapped
                .iter()
                .map(|s| s.chars().take(1).collect())
                .collect();
            format!("Uncaps {}", short.join("/"))
        };
        if r.dps_delta_pct <= -1.0 {
            return (format!("{res_txt} · {} DPS", fmt_pct(r.dps_delta_pct)), "diff-neg");
        }
        return (res_txt, "diff-warn");
    }

    let mut parts = Vec::new();
    let show_dps = r.dps_delta_pct.abs() >= 0.1
        && (r.ehp_delta_pct.abs() < 5.0 || r.dps_delta_pct.abs() >= 1.0);
    let show_ehp = r.ehp_delta_pct.abs() >= 0.1
        && (r.dps_delta_pct.abs() < 5.0 || r.ehp_delta_pct.abs() >= 1.0);
    if show_dps {
        parts.push(format!("{} DPS", fmt_pct(r.dps_delta_pct)));
    }
    if show_ehp {
        parts.push(format!("{} EHP", fmt_pct(r.ehp_delta_pct)));
    }
    if parts.is_empty() && r.max_hit_delta.abs() >= 10.0 {
        let sign = if r.max_hit_delta > 0.0 { "+" } else { "-" };
        parts.push(format!("{sign}{} MH", fmt_num(r.max_hit_delta.abs())));
    }
    if parts.is_empty() {
        return ("~0%".to_string(), "diff-pos");
    }
    let cls = if r.dps_delta_pct <= -2.0 || r.ehp_delta_pct <= -2.0 || r.max_hit_delta <= -150.0 {
        "diff-neg"
    } else if r.dps_delta_pct < -0.1 || r.ehp_delta_pct < -0.1 {
        "diff-warn"
    } else {
        "diff-pos"
    };
    (parts.join(" · "), cls)
}

/// Single dominant headline delta for the expanded Mod Risk Ladder top line
/// (where line 2 already lists full `DPS · EHP · Max Hit`).
fn format_headline_delta(r: &RankedModRisk) -> (String, &'static str) {
    if !r.has_pob_delta {
        return format_compact_delta(r);
    }
    if !r.res_uncapped.is_empty() {
        let res_txt = if r.res_uncapped.len() == 1 {
            format!("Uncaps {}", r.res_uncapped[0])
        } else {
            let short: Vec<String> = r
                .res_uncapped
                .iter()
                .map(|s| s.chars().take(1).collect())
                .collect();
            format!("Uncaps {}", short.join("/"))
        };
        return (
            res_txt,
            if r.dps_delta_pct <= -2.0 {
                "diff-neg"
            } else {
                "diff-warn"
            },
        );
    }
    let dps_abs = r.dps_delta_pct.abs();
    let ehp_abs = r.ehp_delta_pct.abs();
    if dps_abs >= 0.1 && dps_abs >= ehp_abs {
        let cls = if r.dps_delta_pct <= -2.0 {
            "diff-neg"
        } else if r.dps_delta_pct < -0.1 {
            "diff-warn"
        } else {
            "diff-pos"
        };
        (format!("{} DPS", fmt_pct(r.dps_delta_pct)), cls)
    } else if ehp_abs >= 0.1 {
        let cls = if r.ehp_delta_pct <= -2.0 {
            "diff-neg"
        } else if r.ehp_delta_pct < -0.1 {
            "diff-warn"
        } else {
            "diff-pos"
        };
        (format!("{} EHP", fmt_pct(r.ehp_delta_pct)), cls)
    } else if r.max_hit_delta.abs() >= 10.0 {
        let sign = if r.max_hit_delta > 0.0 { "+" } else { "-" };
        let cls = if r.max_hit_delta <= -150.0 {
            "diff-neg"
        } else if r.max_hit_delta < 0.0 {
            "diff-warn"
        } else {
            "diff-pos"
        };
        (format!("{sign}{} MH", fmt_num(r.max_hit_delta.abs())), cls)
    } else {
        ("~0%".to_string(), "diff-pos")
    }
}

fn short_prelock_pill_text(item: &PreLockCheckItem) -> String {
    let low = item.label.to_ascii_lowercase();
    let icon = if item.passed { "✓" } else { "!" };
    if low.contains("quality") {
        let pct = item
            .label
            .split('(')
            .nth(1)
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or("20%");
        let num = pct.trim_end_matches('%');
        format!("{icon} Q{num}")
    } else if low.contains("rune") {
        format!("{icon} Runes")
    } else if low.contains("socket") {
        format!("{icon} Sockets")
    } else if low.contains("anoint") {
        format!("{icon} Anoint")
    } else {
        format!("{icon} {}", item.label)
    }
}

/// Concise compact status string dropping redundant `1/3P · 1/3S open` and `iLv N` already shown
/// in `.item-props` right above; preserves asymmetric base caps (e.g. `Craftable · 4P/2S Dusk`).
pub(crate) fn format_compact_craft_status(report: &DeterministicCraftReport) -> (String, &'static str) {
    if !report.craftable {
        return (report.status_label.clone(), "locked");
    }
    let rp = if report.item.rare_max_prefixes > 0 || report.item.rare_max_suffixes > 0 {
        report.item.rare_max_prefixes
    } else {
        report.item.max_prefixes
    };
    let rs = if report.item.rare_max_prefixes > 0 || report.item.rare_max_suffixes > 0 {
        report.item.rare_max_suffixes
    } else {
        report.item.max_suffixes
    };
    if rp != 3 || rs != 3 {
        let short_base = report
            .item
            .base_name
            .split_whitespace()
            .next()
            .unwrap_or(&report.item.base_name);
        (format!("Craftable · {rp}P/{rs}S {short_base}"), "ok")
    } else {
        ("Craftable".to_string(), "ok")
    }
}

fn compact_hit_column(mv: &NextMoveRecommendation) -> String {
    let lo = (mv.hit_prob_low * 100.0).clamp(0.0, 100.0);
    let hi = (mv.hit_prob_high * 100.0).clamp(0.0, 100.0);
    let mid = (mv.hit_prob_mid * 100.0).clamp(0.0, 100.0);
    if mv.provenance == WeightProvenance::Deterministic || (hi - lo).abs() < 0.8 {
        if mid >= 99.5 {
            "100%".to_string()
        } else if mid >= 10.0 {
            format!("{mid:.0}%")
        } else {
            format!("{mid:.1}%")
        }
    } else {
        format!("{lo:.0}–{hi:.0}%")
    }
}

fn short_risk_cue(risk_note: &str) -> Option<&'static str> {
    let low = risk_note.to_ascii_lowercase();
    if low.contains("upgrades normal") && low.contains("to rare") {
        Some("Normal to Rare")
    } else if low.contains("upgrades normal") && low.contains("to magic") {
        Some("Normal to Magic")
    } else if low.contains("upgrades magic") {
        Some("Magic to Rare")
    } else if low.contains("adds 2") {
        Some("Safe (+2)")
    } else if low.starts_with("safe") || low.starts_with("✓ safe") {
        Some("Safe")
    } else if low.contains("removes lowest") || low.contains("whittl") {
        Some("Whittles low iLv")
    } else if low.contains("removes 1 of") {
        Some("Tie remove")
    } else if low.contains("removes 1 random") {
        Some("Swaps 1 mod")
    } else {
        None
    }
}

/// Detects a shared target summary across Top Next Moves so Compact Craft prints `Targets: ...`
/// ONCE under the section header instead of repeating it on every row.
pub(crate) fn extract_shared_move_targets(moves: &[&NextMoveRecommendation]) -> Option<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for mv in moves {
        let g = mv.gain_note.trim();
        if !g.is_empty() {
            *counts.entry(g).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, c)| *c >= 2)
        .max_by_key(|(_, c)| *c)
        .map(|(s, _)| s.to_string())
}

fn craft_section_header(title: &str, tip: RichTooltip, tips: &TooltipManager) -> Label {
    let l = Label::new(Some(title));
    l.set_xalign(0.0);
    l.add_css_class("section-header");
    tips.attach(&l, tip);
    l
}

/// Renders the `⚒ Craft` tab body (Loading state, De-Boxed Compact Mode 1, or 4-Tab Expanded
/// Craft Bench Mode 2).
///
/// Returns `has_editable_entries` — strictly `true` ONLY when a report is loaded AND
/// `expanded && sub_tab == CraftSubTab::PoolAndEssences`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_craft_body(
    body: &GtkBox,
    res: &ComparisonResult,
    slot_name: &str,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    wallet_state: Rc<RefCell<WalletState>>,
    divine_ex_rate: f64,
    tips: &TooltipManager,
    scroll_max_h: i32,
) -> bool {
    let (
        expanded,
        sub_tab,
        move_goal,
        pool_filter,
        search_query,
        is_loading,
        report_opt,
        pinned_opt,
        flush_dirty_wallet,
    ) = {
        let mut st = craft_state.borrow_mut();
        st.sync_bench_slot(slot_name);
        let flush_dirty_wallet =
            st.wallet_dirty && !(st.expanded && st.sub_tab == CraftSubTab::Wallet);
        (
            st.expanded,
            st.sub_tab,
            st.move_goal,
            st.pool_filter,
            st.search_query.clone(),
            st.is_loading_for(&res.candidate_raw, slot_name),
            st.report_for(&res.candidate_raw, slot_name),
            st.last_pinned_plan.clone(),
            flush_dirty_wallet,
        )
    };
    if flush_dirty_wallet {
        let ui_flush = ui.clone();
        glib::idle_add_local_once(move || ui_flush.ensure_craft_report_requested());
    }
    let eval_ctx = CraftEvalContext::from_result(res, slot_name);
    let wallet_snap = wallet_state.borrow().clone();

    // ── Loading / Standby State ──
    let Some(report) = report_opt else {
        if expanded {
            let top_bar = GtkBox::new(Orientation::Horizontal, 6);
            top_bar.add_css_class("drawer-topbar");

            let hdr_lbl = Label::new(Some(if is_loading {
                "CRAFT BENCH · LOADING"
            } else {
                "CRAFT BENCH"
            }));
            hdr_lbl.add_css_class("drawer-title");
            hdr_lbl.set_xalign(0.0);
            hdr_lbl.set_hexpand(true);
            hdr_lbl.set_valign(Align::Center);
            tips.attach(&hdr_lbl, explain_craft_expand_button(true));
            top_bar.append(&hdr_lbl);

            let collapse_btn = Button::with_label("⤡ Compact");
            collapse_btn.add_css_class("drawer-collapse-btn");
            collapse_btn.set_valign(Align::Center);
            tips.attach(&collapse_btn, explain_craft_expand_button(true));
            {
                let ui_c = ui;
                collapse_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
            }
            top_bar.append(&collapse_btn);
            body.append(&top_bar);
            body.append(&rule());
        }

        let strip = GtkBox::new(Orientation::Horizontal, 6);
        strip.add_css_class("craft-strip");
        strip.add_css_class("gold");
        let msg = if is_loading {
            "Inspecting PoE 2 1.0 mod pool & exact PoB mod risk…"
        } else {
            "Craft inspection did not finish. Switch tabs or press Ctrl+C on this item to retry."
        };
        let lbl = Label::new(Some(msg));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        lbl.set_max_width_chars(if expanded { 76 } else { 38 });
        lbl.add_css_class("advice-text");
        strip.append(&lbl);
        tips.attach(
            &strip,
            RichTooltip::new(
                if is_loading {
                    "Loading Craft Inspector"
                } else {
                    "Craft Inspector Standby"
                },
                "mechanic",
                "Prepares PoE 2 1.0 mod pools and exact PoB 2 removal risk for this item.",
            )
            .section(
                "What Loads",
                "⚒ Legal [[prefix|Prefixes]], [[suffix|Suffixes]], and Essences at this [[ilvl_breakpoints|iLvl]]\n🛡 PoB 2 mod removal risk, [[whittling]] targets, and [[fracturing_orb]] odds",
            )
            .keywords(&["whittling", "fracturing_orb", "ilvl_breakpoints"]),
        );
        body.append(&strip);

        if let Some(hint) = res
            .base_craft_hint
            .as_ref()
            .filter(|h| should_show_base_craft_hint(h))
        {
            build_base_hint_strip(body, hint, tips);
        }
        return false;
    };

    // Ensure targets & bench are lazily seeded for this item.
    {
        let mut st = craft_state.borrow_mut();
        st.ensure_targets_seeded(&res.candidate_raw, &report);
        if expanded && sub_tab == CraftSubTab::VirtualBench {
            st.ensure_bench_initialized(&res.candidate_raw, &report);
        }
    }

    if !expanded {
        build_compact_craft_view(
            body,
            &report,
            move_goal,
            eval_ctx,
            pinned_opt.as_ref(),
            divine_ex_rate,
            ui,
            tips,
            scroll_max_h,
        );
        return false;
    }

    build_expanded_craft_bench(
        body,
        &res.candidate_raw,
        slot_name,
        report,
        sub_tab,
        eval_ctx,
        pool_filter,
        &search_query,
        &wallet_snap,
        divine_ex_rate,
        ui,
        craft_state,
        tips,
        scroll_max_h,
    );
    craft_has_editable_entries(true, sub_tab, true)
}

fn build_safety_warnings(container: &GtkBox, warnings: &[SafetyWarning], tips: &TooltipManager) {
    for w in warnings {
        let strip = GtkBox::new(Orientation::Vertical, 1);
        strip.add_css_class("craft-strip");
        match w.severity {
            SafetySeverity::Critical => strip.add_css_class("danger"),
            SafetySeverity::Warn => strip.add_css_class("warn"),
            SafetySeverity::Info => {}
        }

        let icon = match w.severity {
            SafetySeverity::Critical => "✕",
            SafetySeverity::Warn => "⚠",
            SafetySeverity::Info => "✦",
        };
        let title_l = Label::new(Some(&format!("{icon} {}", w.title)));
        title_l.set_xalign(0.0);
        title_l.set_wrap(true);
        title_l.set_max_width_chars(46);
        title_l.add_css_class("blocker");
        if w.severity == SafetySeverity::Critical {
            title_l.add_css_class("hard");
        }
        strip.append(&title_l);

        if !w.detail.trim().is_empty() {
            let det = Label::new(Some(w.detail.trim()));
            det.set_xalign(0.0);
            det.set_wrap(true);
            det.set_max_width_chars(48);
            det.add_css_class("advice-text");
            strip.append(&det);
        }

        let t_owned = w.title.clone();
        let d_owned = w.detail.clone();
        tips.attach_dynamic(&strip, move || Some(explain_safety_warning(&t_owned, &d_owned)));
        container.append(&strip);
    }
}

/// Returns `true` only when the compact Craft view has a non-default status worth dedicating a row
/// to (locked/Corrupted/Sanctified/Unique or asymmetric affix cap like `4P/2S Dusk`).
pub(crate) fn compact_craft_needs_status_bar(report: &DeterministicCraftReport) -> bool {
    if !report.craftable {
        return true;
    }
    let rp = if report.item.rare_max_prefixes > 0 || report.item.rare_max_suffixes > 0 {
        report.item.rare_max_prefixes
    } else {
        report.item.max_prefixes
    };
    let rs = if report.item.rare_max_prefixes > 0 || report.item.rare_max_suffixes > 0 {
        report.item.rare_max_suffixes
    } else {
        report.item.max_suffixes
    };
    rp != 3 || rs != 3
}

/// Returns `true` when the `Est.` provenance pill should be shown next to `Profit`.
/// Hidden on `NegativeEv` / `Unavailable` where every move already loses Exalts and no Trade2
/// check is needed (so users are not misled into thinking live pricing failed).
pub(crate) fn profit_header_shows_est_pill(prep: &ProfitCraftReport) -> bool {
    prep.probes_completed == 0
        && !matches!(
            prep.verdict,
            ProfitCraftVerdict::NegativeEv | ProfitCraftVerdict::Unavailable
        )
}

/// Combined 2-Column `Whittling | Fracture` Hairline Strip for Compact Craft (`~38px`).
/// When `inline_bench_ui` is `Some`, docks the `⤢ Bench` expand button on the right edge so normal
/// craftable 3P/3S items reclaim the entire redundant `Craftable` status row.
fn build_compact_diag_strip(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    inline_bench_ui: Option<OverlayUi>,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Horizontal, 0);
    strip.add_css_class("craft-diag-strip");

    // ── Left Cell (~58%): Whittling ──
    let left = GtkBox::new(Orientation::Vertical, 1);
    left.add_css_class("craft-diag-cell");
    left.add_css_class("first");
    left.set_hexpand(true);

    if !report.craftable || report.item.rarity != ItemRarity::Rare {
        let w_hdr = Label::new(Some("WHITTLING"));
        w_hdr.set_xalign(0.0);
        w_hdr.add_css_class("craft-diag-hdr");
        left.append(&w_hdr);

        if !report.craftable && report.item.rarity == ItemRarity::Rare {
            let txt = format!("Locked ({})", report.status_label);
            let w_val = Label::new(Some(&txt));
            w_val.set_xalign(0.0);
            w_val.set_ellipsize(EllipsizeMode::End);
            w_val.set_max_width_chars(28);
            w_val.add_css_class("craft-diag-val");
            w_val.add_css_class("muted");
            left.append(&w_val);

            tips.attach(
                &left,
                RichTooltip::new(
                    "Omen of Whittling (Item Locked)",
                    "mechanic",
                    format!(
                        "This item is **{}** and cannot use Chaos Orbs or [[whittling|Omen of Whittling]].",
                        report.status_label
                    ),
                )
                .badge("Locked")
                .section(
                    "Why Blocked",
                    "✕ [[corrupted|Corrupted]], [[sanctified|Sanctified]], and Mirrored items permanently lock crafting currency.",
                )
                .keywords(&["whittling", "corrupted", "sanctified"]),
            );
        } else {
            let w_val = Label::new(Some("Requires Rare item"));
            w_val.set_xalign(0.0);
            w_val.set_ellipsize(EllipsizeMode::End);
            w_val.set_max_width_chars(28);
            w_val.add_css_class("craft-diag-val");
            w_val.add_css_class("muted");
            left.append(&w_val);

            let rar_lbl = match report.item.rarity {
                ItemRarity::Magic => "Magic (blue)",
                ItemRarity::Normal => "Normal (white)",
                ItemRarity::Unique | ItemRarity::Relic => "Unique",
                _ => "non-Rare",
            };
            tips.attach(&left, explain_whittling_requires_rare(rar_lbl));
        }
    } else {
        let w = &report.whittling;
        let w_hdr_txt = if w.blocked_by_unrevealed_desecrated {
            "WHITTLING · DESYNCED".to_string()
        } else if w.is_ambiguous {
            "WHITTLING · ALT+CTRL+C".to_string()
        } else if let Some(ilv) = w.target_ilvl {
            format!("WHITTLING · iLv {ilv}")
        } else {
            "WHITTLING".to_string()
        };
        let w_hdr = Label::new(Some(&w_hdr_txt));
        w_hdr.set_xalign(0.0);
        w_hdr.add_css_class("craft-diag-hdr");
        left.append(&w_hdr);

        let w_val_txt = if w.is_tie && w.target_lines.len() > 1 {
            let n = w.target_lines.len();
            if n == 2 {
                "2 tied mods (50/50)".to_string()
            } else {
                let pct = (100.0 / n as f64).round() as usize;
                format!("{n} tied mods ({pct}%)")
            }
        } else if let Some(single) = w.target_lines.first() {
            single.clone()
        } else {
            w.summary.clone()
        };
        let w_val = Label::new(Some(&w_val_txt));
        w_val.set_xalign(0.0);
        w_val.set_ellipsize(EllipsizeMode::End);
        w_val.set_max_width_chars(28);
        w_val.add_css_class("craft-diag-val");
        if w.blocked_by_unrevealed_desecrated {
            w_val.add_css_class("danger");
        } else if w.is_tie || w.is_ambiguous {
            w_val.add_css_class("warn");
        } else if w.target_indices.is_empty() {
            w_val.add_css_class("muted");
        }
        left.append(&w_val);

        // Clean, non-redundant tooltip with semantic icons (never stuff full summary into title).
        let mut detail_lines: Vec<String> = Vec::new();
        if w.blocked_by_unrevealed_desecrated {
            detail_lines.push("⚠ Unrevealed Desecrated mod desyncs PoE 2's orange Whittling highlight.".to_string());
        } else if w.is_ambiguous {
            if let Some(ref warn) = w.warning {
                detail_lines.push(format!("⚠ {warn}"));
            } else {
                detail_lines.push("⚠ Press **Alt+Ctrl+C** in game to verify each mod's exact level.".to_string());
            }
        } else if w.is_tie && !w.target_lines.is_empty() {
            let ilv_tag = w
                .target_ilvl
                .map(|l| format!(" at **iLv {l}**"))
                .unwrap_or_default();
            let mods_joined = w
                .target_lines
                .iter()
                .map(|m| format!("**{m}**"))
                .collect::<Vec<_>>()
                .join(" or ");
            let n = w.target_lines.len();
            let odds_lbl = if n == 2 {
                "50/50 tie".to_string()
            } else {
                format!("1-in-{n} tie")
            };
            detail_lines.push(format!("⚠ **{odds_lbl}**{ilv_tag}: removes {mods_joined} at random."));
        } else if let Some(first) = w.target_lines.first() {
            let ilv_tag = w
                .target_ilvl
                .map(|l| format!(" (**iLv {l}**)"))
                .unwrap_or_default();
            detail_lines.push(format!("⚒ Removes **{first}**{ilv_tag}."));
        } else if !w.summary.trim().is_empty() {
            detail_lines.push(format!("• {}", w.summary.trim()));
        }
        if let Some(ref sin) = report.whittling_sinistral
            && let Some(line) = sin.target_lines.first()
        {
            let lvl = sin
                .target_ilvl
                .map(|l| format!(" (**iLv {l}**)"))
                .unwrap_or_default();
            detail_lines.push(format!("🛡 **Sinistral Erasure** (Prefixes): {line}{lvl}"));
        }
        if let Some(ref dex) = report.whittling_dextral
            && let Some(line) = dex.target_lines.first()
        {
            let lvl = dex
                .target_ilvl
                .map(|l| format!(" (**iLv {l}**)"))
                .unwrap_or_default();
            detail_lines.push(format!("🛡 **Dextral Erasure** (Suffixes): {line}{lvl}"));
        }
        let tip_detail = detail_lines.join("\n");
        let is_ambig = w.is_ambiguous;
        let is_desec = w.blocked_by_unrevealed_desecrated;
        tips.attach_dynamic(&left, move || {
            Some(explain_whittling_target(
                "Omen of Whittling",
                &tip_detail,
                is_ambig,
                is_desec,
            ))
        });
    }
    strip.append(&left);

    // ── Right Cell (~42%): Fracture ──
    let right = GtkBox::new(Orientation::Vertical, 1);
    right.add_css_class("craft-diag-cell");
    right.add_css_class("sep");

    let f = &report.fracture;
    let f_hdr = Label::new(Some("FRACTURE"));
    f_hdr.set_xalign(0.0);
    f_hdr.add_css_class("craft-diag-hdr");
    right.append(&f_hdr);

    let denom = f.fracturable_mod_indices.len();
    let (f_val_txt, f_val_cls) = if f.eligible && f.uses_unrevealed_desecrated_trick {
        (format!("1/{denom} · 33.3% ★"), Some("good"))
    } else if f.eligible && denom > 0 {
        (
            format!("1/{denom} · {:.1}%", f.per_mod_probability * 100.0),
            None,
        )
    } else {
        let short = f
            .ineligible_reason
            .as_deref()
            .unwrap_or(&f.summary)
            .split('(')
            .next()
            .unwrap_or("Not eligible")
            .trim()
            .to_string();
        (short, Some("muted"))
    };
    let f_val = Label::new(Some(&f_val_txt));
    f_val.set_xalign(0.0);
    f_val.set_ellipsize(EllipsizeMode::End);
    f_val.set_max_width_chars(20);
    f_val.add_css_class("craft-diag-val");
    if let Some(cls) = f_val_cls {
        f_val.add_css_class(cls);
    }
    right.append(&f_val);

    let eligible = f.eligible;
    let trick = f.uses_unrevealed_desecrated_trick;
    let detail = f.summary.clone();
    tips.attach_dynamic(&right, move || {
        Some(explain_fracture_odds(eligible, denom, trick, &detail))
    });
    strip.append(&right);

    if let Some(ui_c) = inline_bench_ui {
        let bench_btn = Button::with_label("⤢ Bench");
        bench_btn.add_css_class("drawer-collapse-btn");
        bench_btn.set_valign(Align::Center);
        bench_btn.set_margin_start(6);
        tips.attach(&bench_btn, explain_craft_expand_button(false));
        bench_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
        strip.append(&bench_btn);
    }

    container.append(&strip);
}

fn build_whittling_strip(
    container: &GtkBox,
    label: &str,
    assess: &WhittlingAssessment,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Vertical, 1);
    strip.add_css_class("craft-strip");
    if assess.blocked_by_unrevealed_desecrated {
        strip.add_css_class("danger");
    } else if assess.is_ambiguous || assess.is_tie {
        strip.add_css_class("warn");
    } else if !assess.target_indices.is_empty() {
        strip.add_css_class("gold");
    }

    let top = GtkBox::new(Orientation::Horizontal, 6);
    let hdr = Label::new(Some(label));
    hdr.add_css_class("tbl-hdr");
    hdr.set_valign(Align::Center);
    top.append(&hdr);

    if let Some(ilvl) = assess.target_ilvl {
        let chip = Label::new(Some(&format!(
            "iLv {ilvl}{}",
            if assess.is_tie { " · TIE" } else { "" }
        )));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class(if assess.is_tie || assess.is_ambiguous {
            "warn"
        } else {
            "locked"
        });
        chip.set_valign(Align::Center);
        top.append(&chip);
    } else if assess.blocked_by_unrevealed_desecrated {
        let chip = Label::new(Some("DESYNCED"));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class("protect");
        chip.set_valign(Align::Center);
        top.append(&chip);
    } else if assess.is_ambiguous {
        let chip = Label::new(Some("ALT+CTRL+C"));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class("warn");
        chip.set_valign(Align::Center);
        top.append(&chip);
    }
    strip.append(&top);

    let main_txt = if !assess.target_lines.is_empty() {
        assess.target_lines.join("  |  ")
    } else {
        assess.summary.clone()
    };
    let body_l = Label::new(Some(&main_txt));
    body_l.set_xalign(0.0);
    body_l.set_wrap(true);
    body_l.set_max_width_chars(44);
    body_l.add_css_class("advice-text");
    strip.append(&body_l);

    let tip_title = if label.to_ascii_uppercase().contains("SINISTRAL") {
        "Sinistral Erasure"
    } else if label.to_ascii_uppercase().contains("DEXTRAL") {
        "Dextral Erasure"
    } else {
        "Omen of Whittling"
    };
    let tip_detail = if assess.blocked_by_unrevealed_desecrated {
        "⚠ Unrevealed Desecrated mod desyncs PoE 2's orange Whittling highlight.".to_string()
    } else if assess.is_ambiguous {
        assess
            .warning
            .as_deref()
            .map(|w| format!("⚠ {w}"))
            .unwrap_or_else(|| {
                "⚠ Press **Alt+Ctrl+C** in game to verify each mod's exact level.".to_string()
            })
    } else if assess.is_tie && !assess.target_lines.is_empty() {
        let ilv_tag = assess
            .target_ilvl
            .map(|l| format!(" at **iLv {l}**"))
            .unwrap_or_default();
        let mods_joined = assess
            .target_lines
            .iter()
            .map(|m| format!("**{m}**"))
            .collect::<Vec<_>>()
            .join(" or ");
        let n = assess.target_lines.len();
        let odds_lbl = if n == 2 {
            "50/50 tie".to_string()
        } else {
            format!("1-in-{n} tie")
        };
        format!("⚠ **{odds_lbl}**{ilv_tag}: removes {mods_joined} at random.")
    } else if let Some(first) = assess.target_lines.first() {
        let ilv_tag = assess
            .target_ilvl
            .map(|l| format!(" (**iLv {l}**)"))
            .unwrap_or_default();
        format!("⚒ Removes **{first}**{ilv_tag}.")
    } else {
        format!("• {}", assess.summary.trim())
    };
    let is_ambig = assess.is_ambiguous;
    let is_desec = assess.blocked_by_unrevealed_desecrated;
    tips.attach_dynamic(&strip, move || {
        Some(explain_whittling_target(
            tip_title,
            &tip_detail,
            is_ambig,
            is_desec,
        ))
    });
    container.append(&strip);
}

fn build_fracture_strip(container: &GtkBox, report: &DeterministicCraftReport, tips: &TooltipManager) {
    let f = &report.fracture;
    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("craft-strip");
    if f.eligible && f.uses_unrevealed_desecrated_trick {
        strip.add_css_class("good");
    } else if f.eligible {
        strip.add_css_class("gold");
    }

    let hdr = Label::new(Some("FRACTURE"));
    hdr.add_css_class("tbl-hdr");
    hdr.set_valign(Align::Center);
    strip.append(&hdr);

    let denom = f.fracturable_mod_indices.len();
    let txt = if f.eligible && f.uses_unrevealed_desecrated_trick {
        format!("1/{denom} = 33.3% (Unrevealed Desecrated trick!)")
    } else if f.eligible && denom > 0 {
        format!("1/{denom} = {:.1}% per eligible mod", f.per_mod_probability * 100.0)
    } else {
        f.ineligible_reason
            .clone()
            .unwrap_or_else(|| f.summary.clone())
    };
    let val_l = Label::new(Some(&txt));
    val_l.set_xalign(0.0);
    val_l.set_hexpand(true);
    val_l.set_wrap(true);
    val_l.set_max_width_chars(34);
    val_l.add_css_class(if f.eligible && f.uses_unrevealed_desecrated_trick {
        "diff-pos"
    } else if f.eligible {
        "advice-text"
    } else {
        "subtitle"
    });
    strip.append(&val_l);

    let eligible = f.eligible;
    let trick = f.uses_unrevealed_desecrated_trick;
    let detail = f.summary.clone();
    tips.attach_dynamic(&strip, move || {
        Some(explain_fracture_odds(eligible, denom, trick, &detail))
    });
    container.append(&strip);
}

/// Clean Fixed-Column `MOD RISK LADDER`.
fn build_mod_risk_ladder(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    detailed: bool,
    tips: &TooltipManager,
) {
    container.append(&craft_section_header(
        "MOD RISK LADDER",
        RichTooltip::new(
            "PoB 2 Mod Removal Risk Ladder",
            "mechanic",
            "Ranks every explicit mod from safest to lose (top) to costliest to lose (bottom).",
        )
        .section(
            "How To Read",
            "✓ Top rows are safest to remove with Annul, Chaos, [[whittling]], or [[crystallisation]]\n★ Bottom rows protect your biggest DPS, EHP, or [[resistance_cap]] breakpoints\n⚒ Gold **i##** marks the lowest mod level hit first by Omen of Whittling",
        )
        .note("Press **Alt+Ctrl+C** in game if merged hybrid mods need exact level splits.")
        .keywords(&["whittling", "fracturing_orb", "crystallisation", "resistance_cap"]),
        tips,
    ));

    let ranked = rank_mod_risks(report);
    if ranked.is_empty() {
        let msg = if report.item.unidentified {
            "Unidentified item: identify first to inspect modifiers and PoB removal risk."
        } else {
            "No explicit modifiers on this base yet."
        };
        let empty = Label::new(Some(msg));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("subtitle");
        container.append(&empty);
        return;
    }

    let list = GtkBox::new(Orientation::Vertical, 1);
    for r in ranked {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("craft-risk-row");
        row.add_css_class(r.row_risk_css);

        let top = GtkBox::new(Orientation::Horizontal, 4);

        // Fixed Col 1: PRE / SUF
        let (slot_code, side_cls) = slot_short_code(r.slot);
        let slot_l = Label::new(Some(slot_code));
        slot_l.add_css_class("affix-kind");
        if let Some(c) = side_cls {
            slot_l.add_css_class(c);
        }
        slot_l.set_valign(Align::Center);
        top.append(&slot_l);

        // Fixed Col 2: T#
        let tier_txt = r
            .tier_rank
            .map(|t| format!("T{t}"))
            .unwrap_or_else(|| "–".to_string());
        let tier_l = Label::new(Some(&tier_txt));
        tier_l.add_css_class("affix-tier");
        if let Some(c) = side_cls {
            tier_l.add_css_class(c);
        }
        tier_l.set_valign(Align::Center);
        top.append(&tier_l);

        // Fixed Col 3: i# (gold highlight when lowest Whittling iLv!)
        let ilv_txt = r
            .tier_ilvl
            .map(|l| format!("i{l}"))
            .unwrap_or_else(|| "–".to_string());
        let ilv_l = Label::new(Some(&ilv_txt));
        ilv_l.add_css_class("craft-risk-ilv");
        if r.is_whittle_target {
            ilv_l.add_css_class("whittle-min");
        }
        ilv_l.set_xalign(0.0);
        ilv_l.set_valign(Align::Center);
        top.append(&ilv_l);

        // Flexible Col 4: Clean stat line (NO duplicate `(T2 · iLv 72)` suffix!)
        let line_l = Label::new(Some(&r.line));
        line_l.set_xalign(0.0);
        line_l.set_hexpand(true);
        line_l.set_ellipsize(EllipsizeMode::End);
        line_l.set_max_width_chars(if detailed { 28 } else { 24 });
        line_l.add_css_class("advice-text");
        top.append(&line_l);

        // Right Col 5: PoB Delta
        let (delta_txt, delta_cls) = if detailed {
            format_headline_delta(&r)
        } else {
            format_compact_delta(&r)
        };
        let top_shows_uncaps = delta_txt.starts_with("Uncaps ");
        let delta_l = Label::new(Some(&delta_txt));
        delta_l.add_css_class(delta_cls);
        delta_l.set_margin_start(8);
        delta_l.set_halign(Align::End);
        delta_l.set_valign(Align::Center);
        top.append(&delta_l);

        // Right Col 6: Plain right-aligned role flag (ZERO bordered box, ZERO `⚠`!)
        if !r.role_label.is_empty() {
            let role_l = Label::new(Some(r.role_label));
            role_l.add_css_class("craft-risk-flag");
            if !r.role_css.is_empty() {
                role_l.add_css_class(r.role_css);
            }
            role_l.set_margin_start(4);
            role_l.set_xalign(1.0);
            role_l.set_valign(Align::Center);
            top.append(&role_l);
        }
        row.append(&top);

        if detailed && r.has_pob_delta {
            let mh_str = if r.max_hit_delta >= 0.0 {
                format!("+{}", fmt_num(r.max_hit_delta))
            } else {
                format!("-{}", fmt_num(r.max_hit_delta.abs()))
            };
            let mut sub = format!(
                "DPS {}  ·  EHP {}  ·  Max Hit {mh_str}",
                fmt_pct(r.dps_delta_pct),
                fmt_pct(r.ehp_delta_pct),
            );
            if !r.res_uncapped.is_empty() && !top_shows_uncaps {
                sub.push_str(&format!("  ·  Uncaps {}", r.res_uncapped.join(", ")));
            }
            if r.is_bloodmarked {
                sub.push_str("  ·  Bloodmarked");
            } else if r.is_desecrated {
                sub.push_str("  ·  Desecrated");
            }
            let sub_l = Label::new(Some(&sub));
            sub_l.set_xalign(0.0);
            sub_l.set_margin_start(28);
            sub_l.set_wrap(true);
            sub_l.add_css_class("subtitle");
            row.append(&sub_l);
        }

        let mod_line = r.line.clone();
        let dps = r.dps_delta_pct;
        let ehp = r.ehp_delta_pct;
        let mh = r.max_hit_delta;
        let uncap = r.res_uncapped.clone();
        let is_whittle = r.is_whittle_target;
        let is_frac = r.is_fractured;
        let has_pob = r.has_pob_delta;
        tips.attach_dynamic(&row, move || {
            Some(explain_mod_risk_row_with_status(
                &mod_line, dps, ehp, mh, &uncap, is_whittle, is_frac, has_pob,
            ))
        });
        list.append(&row);
    }
    container.append(&list);
}

fn build_pre_lock_guard(
    container: &GtkBox,
    checklist: &[PreLockCheckItem],
    show_details: bool,
    tips: &TooltipManager,
) {
    let applicable: Vec<&PreLockCheckItem> = checklist.iter().filter(|c| c.applicable).collect();
    if applicable.is_empty() {
        return;
    }
    container.append(&craft_section_header(
        "PRE-SANCTIFY / PRE-VAAL GUARD",
        RichTooltip::new(
            "Pre-Lock 4-Point Guard",
            "mechanic",
            "Checks 4 permanent steps before locking this item with a Vaal Orb or [[sanctification|Omen of Sanctification]].",
        )
        .section(
            "Checklist",
            "⚒ Max [[quality|Quality]] and Artificer [[sockets_runes|Sockets]]\n✦ [[amulet_anoint|Amulet Anoint]] (Amulets) and socketed Runes or Soul Cores\n✕ Once [[corrupted|Corrupted]] or [[sanctified|Sanctified]], missed steps cannot be fixed",
        )
        .keywords(&["sanctification", "corrupted", "quality", "sockets_runes", "amulet_anoint"]),
        tips,
    ));

    let pill_row = GtkBox::new(Orientation::Horizontal, 5);
    pill_row.set_halign(Align::Start);
    for item in &applicable {
        let pill = Label::new(Some(&short_prelock_pill_text(item)));
        pill.add_css_class("craft-lock-pill");
        pill.add_css_class(if item.passed { "done" } else { "todo" });
        let lbl = item.label.clone();
        let passed = item.passed;
        let detail = item.detail.clone();
        tips.attach_dynamic(&pill, move || {
            Some(explain_pre_lock_item(&lbl, passed, &detail))
        });
        pill_row.append(&pill);
    }
    container.append(&pill_row);

    if show_details {
        let mut details: Vec<String> = Vec::new();
        for item in &applicable {
            if !item.passed {
                let d = item.detail.trim();
                if !d.is_empty() && !details.iter().any(|prev| prev.eq_ignore_ascii_case(d)) {
                    details.push(d.to_string());
                }
            }
        }
        if !details.is_empty() {
            let merged = format!("↳ {}", details.join(" · "));
            let dl = Label::new(Some(&merged));
            dl.set_xalign(0.0);
            dl.set_wrap(true);
            dl.set_max_width_chars(56);
            dl.add_css_class("subtitle");
            container.append(&dl);
        }
    }
}

fn provenance_ui_meta(prov: WeightProvenance) -> (&'static str, &'static str, &'static str) {
    match prov {
        WeightProvenance::Deterministic => ("Det", "det", "det"),
        WeightProvenance::CalibratedEst => ("Cal Est.", "cal", "cal"),
        WeightProvenance::UnweightedRange => ("Range Est.", "est", "est"),
    }
}

fn provenance_tip_summary(prov: WeightProvenance) -> &'static str {
    match prov {
        WeightProvenance::Deterministic => {
            "Guaranteed by PoE 2 rules with no hidden spawn-weight uncertainty."
        }
        WeightProvenance::CalibratedEst => {
            "Estimated from PoE 2 rarity tiers (roughly ±15%), since GGG keeps exact weights server-side."
        }
        WeightProvenance::UnweightedRange => {
            "Shows a low-to-high odds range across rarity assumptions for this mod pool."
        }
    }
}

fn condense_compact_action_label(label: &str) -> String {
    label
        .replace("Exalted Orb + Omen of ", "Exalt + ")
        .replace("Greater Exaltation", "Greater Exalt Omen")
}

/// Dual-goal `TOP NEXT MOVES` section (`My Build` vs `Profit`):
/// - Header carries an instant `[My Build] [Profit]` pill switch with EU5 tooltips.
/// - Shows a crisp 1-line Worth-It verdict bar so players immediately know whether crafting
///   is worth spending currency on before looking at individual orbs.
/// - Row 0 ONLY gets `.rank-top` gold left rail + subtle wash; Rows 1+ are calm hairlines.
#[allow(clippy::too_many_arguments)]
fn build_next_moves_section(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    move_goal: CraftMoveGoal,
    eval_ctx: CraftEvalContext,
    div_rate: f64,
    limit: usize,
    detailed: bool,
    show_prov_pill: bool,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let has_build = !report.next_moves.is_empty();
    let has_profit = !report.profit_report.moves.is_empty()
        || report.profit_report.verdict != ProfitCraftVerdict::Unavailable;
    if !has_build && !has_profit {
        return;
    }

    let hdr_row = GtkBox::new(Orientation::Horizontal, 4);
    hdr_row.set_margin_top(5);
    let hdr = craft_section_header(
        "TOP NEXT MOVES",
        explain_craft_move_goal(move_goal == CraftMoveGoal::ForProfit),
        tips,
    );
    hdr.set_margin_top(0);
    hdr.set_valign(Align::Center);
    hdr.set_hexpand(true);
    hdr_row.append(&hdr);

    // Compact `[My Build] [Profit]` goal switcher (0 ms local re-render)
    for (goal_id, lbl, is_profit) in [
        (CraftMoveGoal::ForMyBuild, "My Build", false),
        (CraftMoveGoal::ForProfit, "Profit", true),
    ] {
        let btn = Button::with_label(lbl);
        btn.add_css_class("craft-goal-pill");
        if move_goal == goal_id {
            btn.add_css_class("active");
        }
        btn.set_valign(Align::Center);
        tips.attach(&btn, explain_craft_move_goal(is_profit));
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.set_craft_move_goal(goal_id));
        hdr_row.append(&btn);
    }

    if show_prov_pill {
        if move_goal == CraftMoveGoal::ForProfit {
            let prep = &report.profit_report;
            if prep.verification_in_progress {
                let p = Label::new(Some("Trade2…"));
                p.add_css_class("prov-pill");
                p.add_css_class("cal");
                p.set_valign(Align::Center);
                tips.attach(&p, explain_craft_move_goal(true));
                hdr_row.append(&p);
            } else if has_verifiable_profit_candidates(prep)
                || prep.moves.iter().any(|m| {
                    m.verify_probe.is_some()
                        && matches!(
                            m.verification,
                            ProfitVerificationState::RateLimited
                                | ProfitVerificationState::TradeInconclusive
                        )
                })
            {
                let is_retry = prep.moves.iter().any(|m| {
                    matches!(
                        m.verification,
                        ProfitVerificationState::RateLimited
                            | ProfitVerificationState::TradeInconclusive
                    )
                });
                let vbtn = Button::with_label(if is_retry { "Retry" } else { "Verify" });
                vbtn.add_css_class("craft-goal-pill");
                vbtn.set_valign(Align::Center);
                tips.attach(
                    &vbtn,
                    RichTooltip::new(
                        "Check Profit on Live Trade2",
                        "pricing",
                        "Checks live PoE 2 Trade listings to confirm or disprove [[offline_estimate|offline profit estimates]].",
                    )
                    .badge("Live Trade Check")
                    .section(
                        "How It Works",
                        "◈ Compares top post-craft outcomes against live [[instant_buyout|Instant Buyout]] listings\n⏳ Paced safely within GGG Trade limits so the Price tab stays responsive",
                    )
                    .keywords(&["offline_estimate", "instant_buyout", "fair_value"]),
                );
                let ui_c = ui.clone();
                vbtn.connect_clicked(move |_| ui_c.maybe_request_profit_verification(true));
                hdr_row.append(&vbtn);
            } else if prep.probes_completed > 0 {
                let pill = Label::new(Some("Trade2"));
                pill.add_css_class("prov-pill");
                pill.add_css_class("det");
                pill.set_valign(Align::Center);
                tips.attach(&pill, explain_craft_move_goal(true));
                hdr_row.append(&pill);
            } else if profit_header_shows_est_pill(prep) {
                let pill = Label::new(Some("Est."));
                pill.add_css_class("prov-pill");
                pill.add_css_class("cal");
                pill.set_valign(Align::Center);
                tips.attach(&pill, explain_craft_move_goal(true));
                hdr_row.append(&pill);
            }
        } else {
            let (prov_lbl, prov_cls, _) = provenance_ui_meta(report.weight_provenance);
            let prov_pill = Label::new(Some(prov_lbl));
            prov_pill.add_css_class("prov-pill");
            prov_pill.add_css_class(prov_cls);
            prov_pill.set_valign(Align::Center);
            tips.attach(
                &prov_pill,
                RichTooltip::new(
                    format!(
                        "Odds Source: {}",
                        report.weight_provenance.badge_label()
                    ),
                    "mechanic",
                    provenance_tip_summary(report.weight_provenance),
                )
                .badge(prov_lbl)
                .section(
                    "Reading The Badge",
                    "✦ **Det**: guaranteed outcome or exact rule\n◈ **Cal Est. / Range Est.**: weighted odds from [[craft_weights_provenance|mod weight data]]",
                )
                .keywords(&["craft_weights_provenance"]),
            );
            hdr_row.append(&prov_pill);
        }
    }
    container.append(&hdr_row);

    match move_goal {
        CraftMoveGoal::ForMyBuild => {
            // 1. Honest Worth-It Banner for the player's build
            let worth = assess_build_craft_worth(
                &report.item,
                &report.base_hint,
                has_build,
                eval_ctx.decision,
                eval_ctx.dps_pct,
                eval_ctx.ehp_pct,
            );
            let (w_cls, w_prefix, w_badge) = match worth.worth {
                BuildCraftWorth::WorthCrafting => ("worth-good", "✓ ", "Worth Crafting"),
                BuildCraftWorth::CautionLowBase => ("worth-warn", "⚠ ", "Low Base / Caution"),
                BuildCraftWorth::Skip => ("worth-neg", "✕ ", "Skip"),
            };
            let wbar = GtkBox::new(Orientation::Horizontal, 4);
            wbar.add_css_class("craft-worth-bar");
            wbar.add_css_class(w_cls);
            let wl = Label::new(Some(&format!("{w_prefix}{}", worth.headline)));
            wl.set_xalign(0.0);
            wl.set_hexpand(true);
            wl.set_ellipsize(EllipsizeMode::End);
            wl.set_max_width_chars(if detailed { 66 } else { 54 });
            wl.add_css_class(match worth.worth {
                BuildCraftWorth::WorthCrafting => "subtitle",
                BuildCraftWorth::CautionLowBase => "diff-warn",
                BuildCraftWorth::Skip => "diff-neg",
            });
            wbar.append(&wl);
            let worth_detail = if worth.detail.trim().is_empty() {
                worth.headline.clone()
            } else {
                format!(
                    "**{}**. {}",
                    worth.headline.trim_end_matches('.'),
                    worth.detail.trim()
                )
            };
            tips.attach(
                &wbar,
                explain_craft_worth_banner("Build Crafting Verdict", &worth_detail, w_badge, false),
            );
            container.append(&wbar);

            let shown: Vec<&NextMoveRecommendation> =
                report.next_moves.iter().take(limit).collect();
            if shown.is_empty() {
                return;
            }

            let shared_target = extract_shared_move_targets(&shown);
            if let Some(ref shared) = shared_target {
                let tgt_l = Label::new(Some(shared));
                tgt_l.set_xalign(0.0);
                tgt_l.set_ellipsize(EllipsizeMode::End);
                tgt_l.set_max_width_chars(if detailed { 68 } else { 58 });
                tgt_l.add_css_class("subtitle");
                container.append(&tgt_l);
            }

            let list = GtkBox::new(Orientation::Vertical, 0);
            for (idx, mv) in shown.into_iter().enumerate() {
                let row = GtkBox::new(Orientation::Vertical, 1);
                row.add_css_class("craft-move-row");
                if idx == 0 {
                    row.add_css_class("rank-top");
                }

                let top = GtkBox::new(Orientation::Horizontal, 5);
                let left_text = if !detailed {
                    let base_lbl = condense_compact_action_label(&mv.action_label);
                    if let Some(cue) = short_risk_cue(&mv.risk_note) {
                        format!("{base_lbl} · {cue}")
                    } else {
                        base_lbl
                    }
                } else {
                    mv.action_label.clone()
                };
                let act_l = Label::new(Some(&left_text));
                act_l.set_xalign(0.0);
                act_l.set_hexpand(true);
                act_l.set_ellipsize(EllipsizeMode::End);
                act_l.set_max_width_chars(if detailed { 46 } else { 29 });
                act_l.add_css_class(if idx == 0 { "tbl-new" } else { "advice-text" });
                top.append(&act_l);

                let hit_str = compact_hit_column(mv);
                let hit_l = Label::new(Some(&hit_str));
                hit_l.add_css_class("craft-move-hit");
                hit_l.set_xalign(1.0);
                hit_l.set_valign(Align::Center);
                top.append(&hit_l);

                let cost_l = Label::new(Some(&mv.cost_label));
                cost_l.add_css_class("craft-move-cost");
                cost_l.set_xalign(1.0);
                cost_l.set_valign(Align::Center);
                top.append(&cost_l);

                if mv.owned_all {
                    let own_l = Label::new(Some("✓"));
                    own_l.add_css_class("wallet-owned-tag");
                    own_l.set_valign(Align::Center);
                    top.append(&own_l);
                }
                row.append(&top);

                if detailed {
                    let extra = if shared_target.as_deref() == Some(mv.gain_note.trim()) {
                        mv.risk_note.trim().to_string()
                    } else {
                        match (mv.gain_note.trim(), mv.risk_note.trim()) {
                            ("", r) => r.to_string(),
                            (g, "") => g.to_string(),
                            (g, r) => format!("{g} · {r}"),
                        }
                    };
                    if !extra.is_empty() {
                        let nl = Label::new(Some(&extra));
                        nl.set_xalign(0.0);
                        nl.set_ellipsize(EllipsizeMode::End);
                        nl.set_max_width_chars(62);
                        nl.add_css_class("subtitle");
                        row.append(&nl);
                    }
                }

                let (_, _, m_key) = provenance_ui_meta(mv.provenance);
                let action = mv.action_label.clone();
                let hit = mv.hit_label.clone();
                let cost_ex = mv.cost_ex;
                let owned = mv.owned_all;
                let gain = mv.gain_note.clone();
                let risk = mv.risk_note.clone();
                tips.attach_dynamic(&row, move || {
                    Some(explain_next_craft_move(
                        &action, &hit, m_key, cost_ex, owned, &gain, &risk,
                    ))
                });
                list.append(&row);
            }
            container.append(&list);
        }

        CraftMoveGoal::ForProfit => {
            let prep = &report.profit_report;
            let top_rate_limited = prep
                .moves
                .first()
                .is_some_and(|m| m.verification == ProfitVerificationState::RateLimited);
            let (w_cls, w_prefix, w_badge, lbl_cls) = if top_rate_limited {
                ("worth-warn", "⏳ ", "Rate-Limited", "diff-warn")
            } else {
                match prep.verdict {
                    ProfitCraftVerdict::Profitable => ("worth-good", "★ ", "+EV Craft", "diff-pos"),
                    ProfitCraftVerdict::NeedsVerify => {
                        ("worth-warn", "⚠ ", "Needs Trade Check", "diff-warn")
                    }
                    ProfitCraftVerdict::Marginal => ("worth-warn", "◈ ", "Thin Margin", "diff-warn"),
                    ProfitCraftVerdict::NegativeEv => ("worth-neg", "✕ ", "Negative EV", "diff-neg"),
                    ProfitCraftVerdict::Unavailable => ("worth-warn", "◈ ", "Unavailable", "subtitle"),
                }
            };
            let wbar = GtkBox::new(Orientation::Horizontal, 4);
            wbar.add_css_class("craft-worth-bar");
            wbar.add_css_class(w_cls);
            let summary_txt = if top_rate_limited {
                if let Some(ref note) = prep.verification_note {
                    format!("{w_prefix}{note}")
                } else {
                    format!("{w_prefix}{}", prep.verdict_summary)
                }
            } else if prep.verdict_summary.is_empty() {
                "Offline profit estimate unavailable for this item.".to_string()
            } else if prep
                .verdict_summary
                .starts_with(['✓', '◈', '⚠', '✕', '★', '⏳'])
            {
                prep.verdict_summary.clone()
            } else {
                format!("{w_prefix}{}", prep.verdict_summary)
            };
            let wl = Label::new(Some(&summary_txt));
            wl.set_xalign(0.0);
            wl.set_hexpand(true);
            wl.set_ellipsize(EllipsizeMode::End);
            wl.set_max_width_chars(if detailed { 66 } else { 54 });
            wl.add_css_class(lbl_cls);
            wbar.append(&wl);

            let baseline_src = if prep.current_price_live {
                "live Trade2"
            } else {
                "offline estimate"
            };
            let detail_tip = if prep.current_price_ex > 0.0 {
                let check_tail = prep
                    .verification_note
                    .as_deref()
                    .map(|n| format!(" {n}"))
                    .unwrap_or_default();
                format!(
                    "Baseline resale ({baseline_src}): **~{}** (typical range {}–{}).{check_tail}",
                    format_ex_compact(prep.current_price_ex, div_rate),
                    format_ex_compact(prep.current_q25_ex, div_rate),
                    format_ex_compact(prep.current_q75_ex, div_rate),
                )
            } else {
                prep.verdict_summary.clone()
            };
            tips.attach(
                &wbar,
                explain_craft_worth_banner("Profit Crafting Verdict", &detail_tip, w_badge, true),
            );
            container.append(&wbar);

            let shown: Vec<&ProfitMoveRecommendation> = prep.moves.iter().take(limit).collect();
            if shown.is_empty() {
                return;
            }

            let list = GtkBox::new(Orientation::Vertical, 0);
            for (idx, mv) in shown.into_iter().enumerate() {
                let row = GtkBox::new(Orientation::Vertical, 1);
                row.add_css_class("craft-move-row");
                if idx == 0 && mv.verdict == ProfitCraftVerdict::Profitable {
                    row.add_css_class("rank-top");
                }

                let top = GtkBox::new(Orientation::Horizontal, 5);
                let left_text = if !detailed {
                    let base_lbl = condense_compact_action_label(&mv.action_label);
                    if let Some(cue) = short_risk_cue(&mv.risk_note) {
                        format!("{base_lbl} · {cue}")
                    } else {
                        base_lbl
                    }
                } else {
                    mv.action_label.clone()
                };
                let act_l = Label::new(Some(&left_text));
                act_l.set_xalign(0.0);
                act_l.set_hexpand(true);
                act_l.set_ellipsize(EllipsizeMode::End);
                act_l.set_max_width_chars(if detailed { 42 } else { 25 });
                act_l.add_css_class(if idx == 0 && mv.verdict == ProfitCraftVerdict::Profitable {
                    "tbl-new"
                } else {
                    "advice-text"
                });
                top.append(&act_l);

                let v_glyph = match mv.verification {
                    ProfitVerificationState::TradeVerified => Some(("✓", "profit-pos")),
                    ProfitVerificationState::TradeDisproved => Some(("✕", "profit-neg")),
                    ProfitVerificationState::SuspiciousOod => Some(("⚠", "profit-warn")),
                    ProfitVerificationState::Verifying => Some(("…", "subtitle")),
                    ProfitVerificationState::TradeInconclusive => Some(("?", "profit-warn")),
                    ProfitVerificationState::RateLimited => Some(("⏳", "profit-warn")),
                    ProfitVerificationState::MlEstimate => None,
                };
                if let Some((glyph, g_cls)) = v_glyph {
                    let gl = Label::new(Some(glyph));
                    gl.add_css_class(g_cls);
                    gl.set_valign(Align::Center);
                    top.append(&gl);
                }

                let net_str = format_signed_ex(mv.net_profit_ex, div_rate);
                let net_l = Label::new(Some(&net_str));
                net_l.add_css_class("craft-move-hit");
                net_l.add_css_class(match mv.verdict {
                    ProfitCraftVerdict::Profitable => "profit-pos",
                    ProfitCraftVerdict::NeedsVerify | ProfitCraftVerdict::Marginal => "profit-warn",
                    _ => "profit-neg",
                });
                net_l.set_xalign(1.0);
                net_l.set_valign(Align::Center);
                top.append(&net_l);

                let cost_l = Label::new(Some(&mv.cost_label));
                cost_l.add_css_class("craft-move-cost");
                cost_l.set_xalign(1.0);
                cost_l.set_valign(Align::Center);
                top.append(&cost_l);

                if mv.owned_all {
                    let own_l = Label::new(Some("✓"));
                    own_l.add_css_class("wallet-owned-tag");
                    own_l.set_valign(Align::Center);
                    top.append(&own_l);
                }
                row.append(&top);

                if detailed && !mv.summary.is_empty() {
                    let nl = Label::new(Some(&mv.summary));
                    nl.set_xalign(0.0);
                    nl.set_ellipsize(EllipsizeMode::End);
                    nl.set_max_width_chars(64);
                    nl.add_css_class("subtitle");
                    row.append(&nl);
                }

                let action = mv.action_label.clone();
                let cur_ex = prep.current_price_ex;
                let cur_q25 = prep.current_q25_ex;
                let cur_q75 = prep.current_q75_ex;
                let cur_live = prep.current_price_live;
                let post_ex = mv.expected_post_price_ex;
                let ml_post_ex = mv.ml_post_price_ex;
                let cost_ex = mv.cost_ex;
                let net_ex = mv.net_profit_ex;
                let prob = mv.profit_prob;
                let upside = mv.upside_price_ex;
                let v_badge = match (mv.verdict, mv.verification) {
                    (ProfitCraftVerdict::Profitable, ProfitVerificationState::TradeVerified) => {
                        "✓ Trade2 +EV"
                    }
                    (ProfitCraftVerdict::Profitable, _) => "+EV (Est.)",
                    (ProfitCraftVerdict::NeedsVerify, ProfitVerificationState::Verifying) => {
                        "Checking Trade2…"
                    }
                    (_, ProfitVerificationState::RateLimited) => "⏳ Rate-Limited",
                    (ProfitCraftVerdict::NeedsVerify, _) => "⚠ Needs Trade Check",
                    (_, ProfitVerificationState::TradeDisproved) => "✕ Trade2 Disproved",
                    (ProfitCraftVerdict::Marginal, _) => "Thin Margin",
                    (ProfitCraftVerdict::NegativeEv, _) => "Negative EV",
                    (ProfitCraftVerdict::Unavailable, _) => "Unavailable",
                };
                let owned = mv.owned_all;
                let sum_line = mv.summary.clone();
                let risk = mv.risk_note.clone();
                let ood_note = mv.ood_reason.clone();
                let ver_label = match mv.verification {
                    ProfitVerificationState::TradeVerified => {
                        format!(
                            "Live Trade2 Verified ({} comps, {} total listings)",
                            mv.verified_comp_count.unwrap_or(0),
                            mv.verified_total_matches.unwrap_or(0),
                        )
                    }
                    ProfitVerificationState::TradeDisproved => {
                        format!(
                            "Disproved by live Trade2 ({} comps, {} listed; offline estimate was ~{})",
                            mv.verified_comp_count.unwrap_or(0),
                            mv.verified_total_matches.unwrap_or(0),
                            format_ex_compact(ml_post_ex, div_rate),
                        )
                    }
                    ProfitVerificationState::SuspiciousOod => {
                        "Unusually high offline estimate: click Verify above to check live Trade"
                            .to_string()
                    }
                    ProfitVerificationState::Verifying => {
                        "Checking live Trade2 listings…".to_string()
                    }
                    ProfitVerificationState::TradeInconclusive => {
                        "Too few live Trade2 matches to confirm this estimate"
                            .to_string()
                    }
                    ProfitVerificationState::RateLimited => {
                        "Skipped: GGG Trade cooling down (wait briefly or check live listings on the Price tab)"
                            .to_string()
                    }
                    ProfitVerificationState::MlEstimate => {
                        if cur_live {
                            "Offline estimate (matched to live Trade2 price)".to_string()
                        } else {
                            "Offline estimate (not checked on live Trade2 yet)".to_string()
                        }
                    }
                };
                tips.attach_dynamic(&row, move || {
                    Some(explain_profit_craft_move(
                        &action,
                        cur_ex,
                        cur_q25,
                        cur_q75,
                        post_ex,
                        cost_ex,
                        net_ex,
                        prob,
                        upside,
                        v_badge,
                        owned,
                        &sum_line,
                        &risk,
                        cur_live,
                        &ver_label,
                        ood_note.as_deref(),
                    ))
                });
                list.append(&row);
            }
            container.append(&list);
        }
    }
}

/// Conditional 1-line Compact Plan Tracker bar (0px when no plan is pinned!).
fn build_compact_plan_tracker(
    container: &GtkBox,
    pinned: &PinnedCraftPlan,
    div_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let btn = Button::new();
    btn.add_css_class("craft-plan-tracker");
    btn.set_hexpand(true);

    let row = GtkBox::new(Orientation::Horizontal, 6);
    let step_text = pinned
        .last_diff
        .as_ref()
        .map(|d| d.next_step_line.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&pinned.plan.compact_tracker_line);
    let est_ex = pinned
        .plan
        .mc_summary
        .as_ref()
        .map(|m| m.p50_ex)
        .unwrap_or(pinned.plan.expected_cost_ex);
    let line = format!("PLAN · {step_text} · Est {}", format_price_ex(est_ex, div_rate));

    let lbl = Label::new(Some(&line));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(EllipsizeMode::End);
    lbl.set_max_width_chars(44);
    lbl.add_css_class("tbl-new");
    row.append(&lbl);

    let mut outcome_note: Option<String> = None;
    if let Some(ref diff) = pinned.last_diff {
        let (badge_txt, badge_cls) = match diff.outcome {
            CraftProgressOutcome::Hit => ("✓ Hit!", Some("diff-pos")),
            CraftProgressOutcome::Miss => ("⚠ Miss", Some("diff-warn")),
            CraftProgressOutcome::Bricked => ("✕ Bricked", Some("diff-neg")),
            CraftProgressOutcome::Unchanged => ("", None),
        };
        if !badge_txt.is_empty() {
            let b = Label::new(Some(badge_txt));
            if let Some(cls) = badge_cls {
                b.add_css_class(cls);
            }
            b.set_valign(Align::Center);
            row.append(&b);
            let mut parts = Vec::new();
            if !diff.added_mods.is_empty() {
                parts.push(format!("Added: {}", diff.added_mods.join(", ")));
            }
            if !diff.removed_mods.is_empty() {
                parts.push(format!("Removed: {}", diff.removed_mods.join(", ")));
            }
            if !parts.is_empty() {
                outcome_note = Some(parts.join(" · "));
            }
        }
    }

    btn.set_child(Some(&row));
    let tracker_owned = line.clone();
    tips.attach_dynamic(&btn, move || {
        Some(explain_compact_plan_tracker(
            &tracker_owned,
            outcome_note.as_deref(),
        ))
    });
    btn.connect_clicked(move |_| ui.open_craft_subtab_expanded(CraftSubTab::PlanAndRisk));
    container.append(&btn);
}

fn item_can_be_locked(item: &CraftItemState) -> bool {
    !item.corrupted && !item.sanctified && !item.mirrored && !item.unidentified
}

fn compact_pre_vaal_should_show(item: &CraftItemState) -> bool {
    item_can_be_locked(item)
        && matches!(item.rarity, ItemRarity::Rare | ItemRarity::Unique)
        && (item.open_prefixes + item.open_suffixes == 0 || item.explicit_mods.len() >= 5)
}

/// **Mode 1 — De-Boxed Compact `⚒ Craft` View** (`510px`, fits in `<= 365px`, `KeyboardMode::None`).
#[allow(clippy::too_many_arguments)]
fn build_compact_craft_view(
    body: &GtkBox,
    report: &DeterministicCraftReport,
    move_goal: CraftMoveGoal,
    eval_ctx: CraftEvalContext,
    pinned: Option<&PinnedCraftPlan>,
    divine_ex_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let inner = GtkBox::new(Orientation::Vertical, 3);

    // 1. Conditional 1-Row Status Bar ONLY when non-default (locked/Corrupted/Unique or asymmetric
    //    caps like 4P/2S Dusk). On normal 3P/3S craftable items, `⤢ Bench` docks cleanly inline
    //    inside the Whittling | Fracture strip to reclaim a full vertical row!
    let show_status_bar = compact_craft_needs_status_bar(report);
    if show_status_bar {
        let status_bar = GtkBox::new(Orientation::Horizontal, 6);
        status_bar.add_css_class("craft-status-bar");

        let (status_txt, status_cls) = format_compact_craft_status(report);
        let status_l = Label::new(Some(&status_txt));
        status_l.set_xalign(0.0);
        status_l.set_hexpand(true);
        status_l.set_ellipsize(EllipsizeMode::End);
        status_l.add_css_class("craft-status-txt");
        status_l.add_css_class(status_cls);
        status_l.set_valign(Align::Center);
        tips.attach(
            &status_l,
            RichTooltip::new(
                format!("Craft Status: {}", report.status_label),
                "mechanic",
                format!(
                    "**{}** (iLv {}) with **{}P / {}S** open slots.",
                    report.item.base_name,
                    report.item.ilvl,
                    report.item.open_prefixes,
                    report.item.open_suffixes,
                ),
            )
            .section(
                "Base Caps",
                format!(
                    "⚒ Total [[craft_base_caps|affix cap]]: **{}P / {}S** ({}P / {}S [[open_affix|open]])\n✦ Tier unlocks follow [[ilvl_breakpoints|Item Level {}]]",
                    report.item.max_prefixes,
                    report.item.max_suffixes,
                    report.item.open_prefixes,
                    report.item.open_suffixes,
                    report.item.ilvl,
                ),
            )
            .keywords(&["craft_base_caps", "ilvl_breakpoints", "open_affix"]),
        );
        status_bar.append(&status_l);

        let expand_btn = Button::with_label("⤢ Craft Bench");
        expand_btn.add_css_class("drawer-collapse-btn");
        expand_btn.set_valign(Align::Center);
        tips.attach(&expand_btn, explain_craft_expand_button(false));
        {
            let ui_c = ui.clone();
            expand_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
        }
        status_bar.append(&expand_btn);
        inner.append(&status_bar);
    }

    // 2. Conditional Safety Warnings (0px when clean)
    if !report.safety_warnings.is_empty() {
        build_safety_warnings(&inner, &report.safety_warnings, tips);
    }

    // 3. Conditional 1-Line Compact Plan Tracker (0px when no plan pinned matching this item)
    if let Some(pin) = pinned.filter(|p| p.matches_item(&report.item)) {
        build_compact_plan_tracker(&inner, pin, divine_ex_rate, ui.clone(), tips);
    }

    // 4. Combined 2-Column Whittling | Fracture Hairline Strip (~38px)
    build_compact_diag_strip(
        &inner,
        report,
        (!show_status_bar).then(|| ui.clone()),
        tips,
    );

    // 5. Dual-goal TOP NEXT MOVES (`My Build` vs `Profit`, Top 3, with Worth-It banner)
    build_next_moves_section(
        &inner,
        report,
        move_goal,
        eval_ctx,
        divine_ex_rate,
        3,
        false,
        true,
        ui,
        tips,
    );

    // 6. Clean Fixed-Column MOD RISK LADDER · SAFEST → COSTLIEST TO LOSE
    build_mod_risk_ladder(&inner, report, false, tips);

    // 7. Conditional 1-line Pre-Vaal warning ONLY when lockable Rare/Unique is full/nearly full
    //    AND has >= 1 failing applicable check
    if compact_pre_vaal_should_show(&report.item) {
        let failing: Vec<String> = report
            .pre_lock_checklist
            .iter()
            .filter(|c| c.applicable && !c.passed)
            .map(short_prelock_pill_text)
            .collect();
        if !failing.is_empty() {
            let warn_line = Label::new(Some(&format!("Pre-Vaal: {}", failing.join(" · "))));
            warn_line.set_xalign(0.0);
            warn_line.set_ellipsize(EllipsizeMode::End);
            warn_line.add_css_class("diff-warn");
            tips.attach(
                &warn_line,
                RichTooltip::new(
                    "Pre-Vaal / Pre-Sanctify Check",
                    "mechanic",
                    "Finish Quality, Sockets, Anoint, and Runes before permanently locking this item.",
                )
                .section(
                    "Before You Lock",
                    "⚒ Max [[quality|Quality]], punch [[sockets_runes|Sockets]], instill [[amulet_anoint|Anoint]], and socket Runes\n✕ [[corrupted|Corruption]] and [[sanctification|Sanctification]] permanently block these upgrades",
                )
                .keywords(&["sanctification", "quality", "sockets_runes", "amulet_anoint"]),
            );
            inner.append(&warn_line);
        }
    }

    wrap_craft_scroll_scaled(body, &inner, scroll_max_h);
}

/// **Mode 2 — Clean 4-Tab Expanded Craft Bench** (`~840px × ~68%h`, auto-pinned, unified `.drawer-topbar`).
#[allow(clippy::too_many_arguments)]
fn build_expanded_craft_bench(
    body: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
    sub_tab: CraftSubTab,
    eval_ctx: CraftEvalContext,
    pool_filter: CraftPoolFilter,
    search_query: &str,
    wallet: &WalletState,
    divine_ex_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let pool_index = craft_state.borrow_mut().pool_index_for(&report);
    let counts = pool_index.counts;

    // Unified `.drawer-topbar`: CRAFT BENCH + 4 underline `.craft-subtab`s + status + [⤡ Compact]
    let top_bar = GtkBox::new(Orientation::Horizontal, 5);
    top_bar.add_css_class("drawer-topbar");

    let title_l = Label::new(Some("CRAFT BENCH"));
    title_l.add_css_class("drawer-title");
    title_l.set_valign(Align::Center);
    title_l.set_margin_end(4);
    tips.attach(&title_l, explain_craft_expand_button(true));
    top_bar.append(&title_l);

    let owned_count = wallet.owned.values().filter(|&&q| q > 0).count();
    type SubTabSpec = (
        CraftSubTab,
        String,
        &'static str,
        &'static str,
        &'static str,
        &'static [&'static str],
    );
    let subtab_specs: [SubTabSpec; 4] = [
        (
            CraftSubTab::PlanAndRisk,
            "Plan & Risk".to_string(),
            "Plans multi-step crafting paths with cost spreads, Craft-vs-Buy checks, and PoB 2 risk audits.",
            "Included",
            "⚒ Optimal [[craft_mdp_plan|branching recipe]] and 10,000-trial [[mc_percentiles|cost spread]]\n🛡 Full PoB 2 risk ladder, [[whittling]] targets, and [[fracturing_orb]] odds",
            &["craft_mdp_plan", "mc_percentiles", "whittling", "fracturing_orb"],
        ),
        (
            CraftSubTab::VirtualBench,
            "Virtual Bench".to_string(),
            "Risk-free PoE 2 crafting simulator with 50-step Undo and live PoB 2 DPS/EHP diffs.",
            "Included",
            "⚒ Test orbs, Omens, and roll edits in the [[virtual_craft_bench|Virtual Bench]]\n⚔ Check live [[combo_dps|DPS]], [[ehp|EHP]], and [[max_hit|Max Hit]] before spending currency",
            &["virtual_craft_bench", "combo_dps", "ehp", "max_hit"],
        ),
        (
            CraftSubTab::PoolAndEssences,
            format!("Pool & Essences ({})", counts.all),
            "Browse every legal modifier group and guaranteed Essence for this base and iLvl.",
            "Quick Actions",
            "⚒ Click **[+Plan]** to add targets to the [[craft_mdp_plan|Craft Planner]]\n✦ Click **[+Sim]** to test any mod in the [[virtual_craft_bench|Virtual Bench]]",
            &["ilvl_breakpoints", "mod_tier", "craft_mdp_plan", "virtual_craft_bench"],
        ),
        (
            CraftSubTab::Wallet,
            format!("Wallet ({owned_count})"),
            "Set Trade budget or SSF stock limits and track your stash currency stacks.",
            "Modes",
            "◈ Switch between Trade budget, [[craft_wallet|SSF Owned-Only]], and Owned=Free valuation\n✓ Press **Ctrl+C** on stash stacks to sync quantities automatically",
            &["craft_wallet", "budget_survival_dp"],
        ),
    ];

    let mut wallet_tab_btn_weak: Option<glib::WeakRef<Button>> = None;
    for (tab_id, lbl, tip_body, sec_hdr, sec_body, kws) in subtab_specs {
        let btn = Button::with_label(&lbl);
        btn.add_css_class("craft-subtab");
        if sub_tab == tab_id {
            btn.add_css_class("active");
        }
        if tab_id == CraftSubTab::Wallet {
            wallet_tab_btn_weak = Some(btn.downgrade());
        }
        tips.attach(
            &btn,
            RichTooltip::new(lbl.clone(), "control", tip_body)
                .section(sec_hdr, sec_body)
                .keywords(kws),
        );
        let st_c = Rc::clone(&craft_state);
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| {
            let (changed, flush_wallet) = {
                let mut st = st_c.borrow_mut();
                if st.sub_tab == tab_id {
                    (false, false)
                } else {
                    st.sub_tab = tab_id;
                    let flush = st.wallet_dirty && tab_id != CraftSubTab::Wallet;
                    (true, flush)
                }
            };
            if flush_wallet {
                ui_c.ensure_craft_report_requested();
            }
            if changed {
                ui_c.rerender_craft_panel();
            }
        });
        top_bar.append(&btn);
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&spacer);

    let (status_short, _) = format_compact_craft_status(&report);
    let status_lbl = Label::new(Some(&format!("{status_short} · iLv {}", report.item.ilvl)));
    status_lbl.add_css_class("subtitle");
    status_lbl.set_valign(Align::Center);
    top_bar.append(&status_lbl);

    let collapse_btn = Button::with_label("⤡ Compact");
    collapse_btn.add_css_class("drawer-collapse-btn");
    collapse_btn.set_valign(Align::Center);
    tips.attach(&collapse_btn, explain_craft_expand_button(true));
    {
        let ui_c = ui.clone();
        collapse_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
    }
    top_bar.append(&collapse_btn);
    body.append(&top_bar);
    body.append(&rule());

    match sub_tab {
        CraftSubTab::PlanAndRisk => build_plan_and_risk_subtab(
            body,
            candidate_raw,
            slot_name,
            report,
            eval_ctx,
            wallet,
            divine_ex_rate,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::VirtualBench => build_virtual_bench_subtab(
            body,
            candidate_raw,
            slot_name,
            report,
            divine_ex_rate,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::PoolAndEssences => build_pool_and_essences_subtab(
            body,
            candidate_raw,
            report,
            pool_index,
            pool_filter,
            search_query,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::Wallet => build_wallet_subtab(
            body,
            candidate_raw,
            wallet,
            divine_ex_rate,
            craft_state,
            wallet_tab_btn_weak,
            ui,
            tips,
            scroll_max_h,
        ),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Expanded Sub-Tab 1: Plan & Risk (58% Left / 42% Right, KeyboardMode::None)
// ═══════════════════════════════════════════════════════════════════════════

/// Draws the 52px Cairo 10,000-trial Concrete MC Cost Distribution Bar:
/// track, `p10..p90` whisker with end ticks & labels, centered `p25..p75` IQR gradient bar,
/// solid gold `p50` diamond, hollow `mean` circle (offset above bar with stem when overlapping `p50`),
/// dashed Budget Cap vertical line (green/amber/crimson), and crisp in-canvas labels.
fn draw_mc_distribution_bar(
    cr: &cairo::Context,
    width: i32,
    height: i32,
    mc: &McVerificationReport,
    budget_ex: f64,
) {
    let w = width.max(60) as f64;
    let h = height.max(36) as f64;
    let pad_l = 12.0;
    let pad_r = 12.0;
    let track_w = (w - pad_l - pad_r).max(20.0);
    let cy = h * 0.56;

    let has_budget = budget_ex.is_finite() && budget_ex > 0.0;
    let p10 = sanitize_f64(mc.p10_ex).max(0.0);
    let p25 = sanitize_f64(mc.p25_ex).max(p10);
    let p50 = sanitize_f64(mc.p50_ex).max(p25);
    let p75 = sanitize_f64(mc.p75_ex).max(p50);
    let p90 = sanitize_f64(mc.p90_ex).max(p75);
    let mean = sanitize_f64(mc.mean_ex).max(0.0);

    let max_val = p90
        .max(mean)
        .max(if has_budget { budget_ex } else { 0.0 })
        .max(1.0)
        * 1.12;
    let map_x = |v: f64| -> f64 { pad_l + (v.clamp(0.0, max_val) / max_val) * track_w };

    // 1. Subtle horizontal background track
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
    cr.rectangle(pad_l, cy - 3.0, track_w, 6.0);
    let _ = cr.fill();

    // 2. p10..p90 whisker line + end ticks
    let x10 = map_x(p10);
    let x90 = map_x(p90);
    cr.set_source_rgba(0.78, 0.66, 0.42, 0.65);
    cr.set_line_width(1.6);
    cr.move_to(x10, cy);
    cr.line_to(x90, cy);
    let _ = cr.stroke();

    cr.set_line_width(1.5);
    cr.move_to(x10, cy - 6.0);
    cr.line_to(x10, cy + 6.0);
    cr.move_to(x90, cy - 6.0);
    cr.line_to(x90, cy + 6.0);
    let _ = cr.stroke();

    // 3. p25..p75 IQR burnished-gold gradient bar (centered on midpoint even when p25 == p75)
    let x25 = map_x(p25);
    let x75 = map_x(p75);
    let iqr_w = (x75 - x25).max(3.0);
    let iqr_mid = (x25 + x75) * 0.5;
    let iqr_left = (iqr_mid - iqr_w * 0.5).clamp(pad_l, pad_l + track_w - iqr_w);
    let bar_h = 12.0;
    let grad = cairo::LinearGradient::new(iqr_left, 0.0, iqr_left + iqr_w, 0.0);
    grad.add_color_stop_rgba(0.0, 0.78, 0.66, 0.42, 0.34);
    grad.add_color_stop_rgba(1.0, 0.85, 0.72, 0.44, 0.68);
    let _ = cr.set_source(&grad);
    cr.rectangle(iqr_left, cy - bar_h * 0.5, iqr_w, bar_h);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.86, 0.74, 0.48, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // 4. Dashed Budget Cap vertical line (green >=70%, amber >=35%, crimson <35%)
    let xb_opt = if has_budget {
        let xb = map_x(budget_ex);
        let (r, g, b) = if mc.prob_within_budget >= 0.70 {
            (0.48, 0.83, 0.42)
        } else if mc.prob_within_budget >= 0.35 {
            (0.94, 0.71, 0.24)
        } else {
            (0.91, 0.45, 0.42)
        };
        cr.set_source_rgba(r, g, b, 0.92);
        cr.set_line_width(1.6);
        cr.set_dash(&[3.0, 2.5], 0.0);
        cr.move_to(xb, 11.0);
        cr.line_to(xb, h - 10.0);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        Some((xb, r, g, b))
    } else {
        None
    };

    let xm = map_x(mean);
    let x50 = map_x(p50);

    // 5. Hollow `mean` circle (offset above bar with 1px stem when close to `p50` diamond)
    let mean_cy = if (xm - x50).abs() < 11.0 {
        let top_y = (cy - 10.0).max(12.0);
        cr.set_source_rgba(0.92, 0.89, 0.82, 0.75);
        cr.set_line_width(1.0);
        cr.move_to(xm, top_y + 3.6);
        cr.line_to(xm, cy);
        let _ = cr.stroke();
        top_y
    } else {
        cy
    };
    cr.arc(xm, mean_cy, 3.8, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.06, 0.06, 0.08, 0.92);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.92, 0.89, 0.82, 0.95);
    cr.set_line_width(1.5);
    let _ = cr.stroke();

    // 6. Solid gold `p50` (median) diamond
    let d = 5.2;
    cr.move_to(x50, cy - d);
    cr.line_to(x50 + d, cy);
    cr.line_to(x50, cy + d);
    cr.line_to(x50 - d, cy);
    cr.close_path();
    cr.set_source_rgba(0.96, 0.84, 0.50, 1.0);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.10, 0.08, 0.05, 0.95);
    cr.set_line_width(1.1);
    let _ = cr.stroke();

    // 7. Crisp in-canvas 8.5px labels (`Cap`, `p50`, and `p10`/`p90` when wide enough)
    cr.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(8.5);
    let draw_centered_lbl = |cr: &cairo::Context, x: f64, y: f64, txt: &str| {
        if let Ok(ext) = cr.text_extents(txt) {
            let lx = (x - ext.width() * 0.5).clamp(2.0, (w - ext.width() - 2.0).max(2.0));
            cr.move_to(lx, y);
            let _ = cr.show_text(txt);
        }
    };

    let mut p50_bottom = false;
    if let Some((xb, r, g, b)) = xb_opt {
        cr.set_source_rgba(r, g, b, 0.95);
        draw_centered_lbl(cr, xb, 9.0, "Cap");
        if (xb - x50).abs() < 34.0 {
            p50_bottom = true;
        }
    }
    cr.set_source_rgba(0.96, 0.84, 0.50, 0.95);
    draw_centered_lbl(cr, x50, if p50_bottom { h - 2.5 } else { 9.0 }, "p50");

    if (x90 - x10) >= 42.0 {
        cr.set_source_rgba(0.75, 0.72, 0.66, 0.72);
        if !p50_bottom || (x10 - x50).abs() >= 26.0 {
            draw_centered_lbl(cr, x10, h - 2.5, "p10");
        }
        if !p50_bottom || (x90 - x50).abs() >= 26.0 {
            draw_centered_lbl(cr, x90, h - 2.5, "p90");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_plan_left_column(
    left: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
    eval_ctx: CraftEvalContext,
    wallet: &WalletState,
    div_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
) {
    clear_box(left);

    let (
        selected_targets,
        solve_mode,
        move_goal,
        plan_loading,
        plan_report,
        plan_error,
        is_pinned,
    ) = {
        let st = craft_state.borrow();
        let cur_plan = st.plan_report_for(candidate_raw);
        let pinned_same = st
            .last_pinned_plan
            .as_ref()
            .zip(cur_plan.as_ref())
            .is_some_and(|(p, cur)| Rc::ptr_eq(&p.plan, cur));
        (
            st.selected_targets.clone(),
            st.solve_mode,
            st.move_goal,
            st.plan_loading,
            cur_plan,
            st.plan_error.clone(),
            pinned_same,
        )
    };

    // 1. Target Mod Pills Header + `[+ Pick from Pool]` jump button
    let tgt_hdr_row = GtkBox::new(Orientation::Horizontal, 6);
    let tgt_hdr = craft_section_header(
        &format!("TARGET MODS ({}/{})", selected_targets.len(), crate::craft::MAX_TARGETS),
        RichTooltip::new(
            "Crafting Target Modifiers",
            "mechanic",
            "Pick 1 to 4 target mods for the [[craft_mdp_plan|Craft Planner]] to solve.",
        )
        .section(
            "Controls",
            "✦ Click a target's tier chip to cycle **T1 / T2+ / T3+** ([[mod_tier]])\n⚒ Add more mods from **Pool & Essences** at this base's [[ilvl_breakpoints|iLvl]]",
        )
        .keywords(&["craft_mdp_plan", "mod_tier", "ilvl_breakpoints"]),
        tips,
    );
    tgt_hdr.set_hexpand(true);
    tgt_hdr_row.append(&tgt_hdr);

    let pick_btn = Button::with_label("+ Pick from Pool");
    pick_btn.add_css_class("craft-mini-btn");
    pick_btn.set_valign(Align::Center);
    tips.attach(
        &pick_btn,
        RichTooltip::new(
            "Pick Target Mods from Pool",
            "control",
            "Opens Pool & Essences to search legal mods and add them with [+Plan].",
        )
        .section(
            "Tip",
            "⚒ Select up to **4 targets** for the [[craft_mdp_plan|Craft Planner]] to optimize together.",
        )
        .keywords(&["craft_mdp_plan"]),
    );
    {
        let st_c = Rc::clone(&craft_state);
        let ui_c = ui.clone();
        pick_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                st.sub_tab = CraftSubTab::PoolAndEssences;
                if st.pool_filter == CraftPoolFilter::Essences {
                    st.pool_filter = CraftPoolFilter::All;
                }
            }
            ui_c.rerender_craft_panel();
        });
    }
    tgt_hdr_row.append(&pick_btn);
    left.append(&tgt_hdr_row);

    let left_w = left.downgrade();
    let wallet_owned = wallet.clone();
    let raw_owned = candidate_raw.to_string();
    let slot_owned = slot_name.to_string();

    // Helper closure to refresh ONLY the left Plan column while keeping the ~130-widget right column mounted!
    let make_refresh_left = || {
        let lw = left_w.clone();
        let raw_c = raw_owned.clone();
        let slot_c = slot_owned.clone();
        let rep_c = Rc::clone(&report);
        let wal_c = wallet_owned.clone();
        let ui_c = ui.clone();
        let st_c = Rc::clone(&craft_state);
        let tips_c = tips.clone();
        move || {
            tips_c.hide_all();
            if let Some(lbox) = lw.upgrade() {
                populate_plan_left_column(
                    &lbox,
                    &raw_c,
                    &slot_c,
                    Rc::clone(&rep_c),
                    eval_ctx,
                    &wal_c,
                    div_rate,
                    ui_c.clone(),
                    Rc::clone(&st_c),
                    &tips_c,
                );
            }
        }
    };

    // Active target chips in a balanced 2-column homogeneous Grid ([T2+] [×] pinned flush right)
    if !selected_targets.is_empty() {
        let tgt_grid = Grid::new();
        tgt_grid.set_column_homogeneous(true);
        tgt_grid.set_column_spacing(4);
        tgt_grid.set_row_spacing(4);

        for (idx, spec) in selected_targets.iter().enumerate() {
            let chip_box = GtkBox::new(Orientation::Horizontal, 3);
            chip_box.add_css_class("craft-target-chip");
            chip_box.add_css_class("active");

            let (slot_code, side_cls) = slot_short_code(spec.affix_type);
            let sl = Label::new(Some(slot_code));
            sl.add_css_class("affix-kind");
            if let Some(c) = side_cls {
                sl.add_css_class(c);
            }
            chip_box.append(&sl);

            let name_l = Label::new(Some(&spec.label));
            name_l.set_xalign(0.0);
            name_l.set_hexpand(true);
            name_l.set_ellipsize(EllipsizeMode::End);
            name_l.set_max_width_chars(18);
            chip_box.append(&name_l);

            let tier_txt = match spec.min_tier {
                1 => "T1",
                2 => "T2+",
                3 => "T3+",
                _ => "Any",
            };
            let tier_btn = Button::with_label(tier_txt);
            tier_btn.add_css_class("craft-mini-btn");
            tier_btn.add_css_class("active");
            {
                let st_c = Rc::clone(&craft_state);
                let rep_c = Rc::clone(&report);
                let refresh = make_refresh_left();
                tier_btn.connect_clicked(move |_| {
                    st_c.borrow_mut().cycle_plan_target_tier(idx, &rep_c);
                    refresh();
                });
            }
            chip_box.append(&tier_btn);

            let rm_btn = Button::with_label("×");
            rm_btn.add_css_class("craft-mini-btn");
            {
                let st_c = Rc::clone(&craft_state);
                let refresh = make_refresh_left();
                rm_btn.connect_clicked(move |_| {
                    st_c.borrow_mut().remove_plan_target(idx);
                    refresh();
                });
            }
            chip_box.append(&rm_btn);

            let lbl_owned = spec.label.clone();
            let mt = spec.min_tier;
            let mi = spec.min_ilvl;
            tips.attach_dynamic(&chip_box, move || {
                Some(explain_craft_target_chip(&lbl_owned, slot_code, mt, mi, true))
            });
            tgt_grid.attach(&chip_box, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
        }
        left.append(&tgt_grid);
    }

    // Separate natural-width `Quick add:` row (zero stretched slabs, reuses CachedPoolIndex!)
    if selected_targets.len() < crate::craft::MAX_TARGETS {
        let pool_index = craft_state.borrow_mut().pool_index_for(&report);
        let extras = suggest_extra_targets_from_index(&pool_index, &selected_targets, 3);
        if !extras.is_empty() {
            let qa_row = GtkBox::new(Orientation::Horizontal, 4);
            qa_row.set_halign(Align::Start);
            qa_row.set_margin_top(1);

            let qa_lbl = Label::new(Some("Quick add:"));
            qa_lbl.add_css_class("tbl-hdr");
            qa_lbl.set_valign(Align::Center);
            qa_row.append(&qa_lbl);

            for extra in extras {
                let short = short_target_label(&extra.stat_line, &extra.group);
                let (slot_code, _) = slot_short_code(extra.slot);
                let add_btn = Button::with_label(&format!("+ {short}"));
                add_btn.add_css_class("craft-mini-btn");
                add_btn.set_valign(Align::Center);
                let spec = pool_entry_to_target_spec(extra, &report, 2);
                let lbl_o = spec.label.clone();
                let mt = spec.min_tier;
                let mi = spec.min_ilvl;
                tips.attach_dynamic(&add_btn, move || {
                    Some(explain_craft_target_chip(&lbl_o, slot_code, mt, mi, false))
                });
                {
                    let st_c = Rc::clone(&craft_state);
                    let refresh = make_refresh_left();
                    add_btn.connect_clicked(move |_| {
                        let _ = st_c.borrow_mut().add_plan_target(spec.clone());
                        refresh();
                    });
                }
                qa_row.append(&add_btn);
            }
            left.append(&qa_row);
        }
    }

    // 2. Solve Mode Row: [Min EV] [Max Budget %] [SSF] + [Solve Plan] + provenance pill
    let mode_row = GtkBox::new(Orientation::Horizontal, 5);
    mode_row.set_margin_top(2);
    let mut mode_btns: Vec<(SolveMode, Button)> = Vec::with_capacity(3);
    for (mode_id, lbl) in [
        (SolveMode::MinExpectedCost, "Min EV"),
        (SolveMode::MaxBudgetSurvival, "Max Budget %"),
        (SolveMode::SsfOwnedOnly, "SSF"),
    ] {
        let btn = Button::with_label(lbl);
        btn.add_css_class("wallet-pill");
        if solve_mode == mode_id {
            btn.add_css_class("active");
        }
        tips.attach(&btn, explain_craft_solve_mode(mode_id));
        mode_row.append(&btn);
        mode_btns.push((mode_id, btn));
    }
    let weak_mode_btns: Vec<(SolveMode, glib::WeakRef<Button>)> = mode_btns
        .iter()
        .map(|(m, b)| (*m, b.downgrade()))
        .collect();
    for (mode_id, btn) in mode_btns {
        let st_c = Rc::clone(&craft_state);
        let btns_w = weak_mode_btns.clone();
        let refresh = make_refresh_left();
        btn.connect_clicked(move |_| {
            let (changed, cancelled_loading) = st_c.borrow_mut().set_solve_mode(mode_id);
            if changed {
                if cancelled_loading {
                    refresh();
                } else {
                    for (other_m, bw) in &btns_w {
                        if let Some(b) = bw.upgrade() {
                            if *other_m == mode_id {
                                b.add_css_class("active");
                            } else {
                                b.remove_css_class("active");
                            }
                        }
                    }
                }
            }
        });
    }

    let solve_spacer = GtkBox::new(Orientation::Horizontal, 0);
    solve_spacer.set_hexpand(true);
    mode_row.append(&solve_spacer);

    let solve_btn = Button::with_label(if plan_loading {
        "Solving…"
    } else {
        "Solve Plan"
    });
    solve_btn.add_css_class("craft-expand-btn");
    solve_btn.set_sensitive(!plan_loading && !selected_targets.is_empty() && report.craftable);
    tips.attach(
        &solve_btn,
        RichTooltip::new(
            "Solve Multi-Step Craft Plan",
            "control",
            "Finds the best crafting path and verifies real cost odds across 10,000 simulated crafts.",
        )
        .section(
            "What You Get",
            "⚒ Optimal [[craft_mdp_plan|branching recipe]] with Hit and Miss recovery steps\n◈ 10,000-trial [[mc_percentiles|cost percentiles]] (p10 / p50 / p90) and [[budget_survival_dp|budget odds]]",
        )
        .keywords(&["craft_mdp_plan", "mc_percentiles", "budget_survival_dp"]),
    );
    {
        let ui_c = ui.clone();
        let st_c = Rc::clone(&craft_state);
        let raw_c = candidate_raw.to_string();
        let slot_c = slot_name.to_string();
        let tgts_c = selected_targets.clone();
        let budget_c = wallet.budget_ex;
        solve_btn.connect_clicked(move |_| {
            let live_mode = st_c.borrow().solve_mode;
            ui_c.request_solve_craft_plan(
                raw_c.clone(),
                slot_c.clone(),
                tgts_c.clone(),
                live_mode,
                budget_c,
            );
        });
    }
    mode_row.append(&solve_btn);

    let active_prov = plan_report
        .as_ref()
        .map(|p| p.provenance)
        .unwrap_or(report.weight_provenance);
    let (prov_lbl, prov_cls, _) = provenance_ui_meta(active_prov);
    let prov_pill = Label::new(Some(prov_lbl));
    prov_pill.add_css_class("prov-pill");
    prov_pill.add_css_class(prov_cls);
    prov_pill.set_valign(Align::Center);
    tips.attach(
        &prov_pill,
        RichTooltip::new(
            format!("Odds Source: {}", active_prov.badge_label()),
            "mechanic",
            provenance_tip_summary(active_prov),
        )
        .section(
            "Reading The Badge",
            "✦ **Det**: guaranteed step or exact rule\n◈ **Cal Est. / Range Est.**: weighted pool odds ([[craft_weights_provenance|mod weight data]])",
        )
        .keywords(&["craft_weights_provenance"]),
    );
    mode_row.append(&prov_pill);
    left.append(&mode_row);

    if let Some(ref err) = plan_error {
        let es = GtkBox::new(Orientation::Horizontal, 5);
        es.add_css_class("craft-strip");
        es.add_css_class("danger");
        let el = Label::new(Some(&format!("✕ {err}")));
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.add_css_class("advice-text");
        es.append(&el);
        left.append(&es);
    }

    // 3. Craft-vs-Buy Strip + 1-click `Buy Similar ↗` Trade2 button
    let verdict_for_strip = plan_report
        .as_ref()
        .map(|p| p.craft_vs_buy_verdict.clone())
        .unwrap_or_else(|| CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex: 0.0,
            reason: "Compare live Trade2 instant buyouts for these target mods before slamming."
                .to_string(),
        });
    build_craft_vs_buy_strip(
        left,
        &verdict_for_strip,
        &report.item,
        &selected_targets,
        div_rate,
        ui.clone(),
        tips,
    );

    // 4. Solved Plan View: Cairo 10k MC Bar + Branching Recipe + Action Buttons
    if let Some(ref plan) = plan_report {
        if let Some(ref mc) = plan.mc_summary {
            build_mc_distribution_section(left, mc, plan.budget_ex, div_rate, tips);
        }
        if let Some(ref w) = plan.warning {
            let ws = GtkBox::new(Orientation::Horizontal, 5);
            ws.add_css_class("craft-strip");
            ws.add_css_class("warn");
            let wl = Label::new(Some(&format!("⚠ {w}")));
            wl.set_xalign(0.0);
            wl.set_wrap(true);
            wl.add_css_class("advice-text");
            ws.append(&wl);
            left.append(&ws);
        }

        left.append(&craft_section_header(
            &format!("BRANCHING CRAFT RECIPE ({} STEPS)", plan.steps.len()),
            RichTooltip::new(
                "Optimal Branching Recipe",
                "mechanic",
                "Step-by-step legal PoE 2 crafting path with Hit and Miss branches and live costs.",
            )
            .section(
                "How To Follow",
                "⚒ Follow **Step 1** first; hover any row for full odds and [[mc_percentiles|cost math]]\n✓ Green checks mark orbs already owned in your [[craft_wallet|Crafting Wallet]]",
            )
            .keywords(&["craft_mdp_plan", "mc_percentiles", "craft_wallet"]),
            tips,
        ));

        let step_list = GtkBox::new(Orientation::Vertical, 1);
        for (i, step) in plan.steps.iter().enumerate() {
            build_recipe_step_row(&step_list, step, i == 0, div_rate, tips);
        }
        if plan.steps.is_empty() {
            let done_l = Label::new(Some(&plan.compact_tracker_line));
            done_l.set_xalign(0.0);
            done_l.add_css_class("diff-pos");
            step_list.append(&done_l);
        }
        left.append(&step_list);

        // Action row: [Test in Virtual Bench] + [Pin Plan to Compact]
        let act_row = GtkBox::new(Orientation::Horizontal, 6);
        act_row.set_margin_top(3);

        let bench_btn = Button::with_label("Test in Virtual Bench");
        bench_btn.add_css_class("drawer-act-btn");
        tips.attach(
            &bench_btn,
            RichTooltip::new(
                "Test Plan in Virtual Bench",
                "control",
                "Loads this item into the risk-free [[virtual_craft_bench|Virtual Bench]] to practice these orbs.",
            )
            .section(
                "Why Test First",
                "⚒ Roll real PoE 2 mod pools with **50-step Undo** and zero currency spent\n⚔ Run **PoB Diff** to check live [[combo_dps|DPS]] and [[ehp|EHP]] changes",
            )
            .keywords(&["virtual_craft_bench", "combo_dps", "ehp"]),
        );
        {
            let st_c = Rc::clone(&craft_state);
            let rep_c = Rc::clone(&report);
            let raw_c = candidate_raw.to_string();
            let ui_c = ui.clone();
            bench_btn.connect_clicked(move |_| {
                {
                    let mut st = st_c.borrow_mut();
                    st.ensure_bench_initialized(&raw_c, &rep_c);
                    st.sub_tab = CraftSubTab::VirtualBench;
                }
                ui_c.rerender_craft_panel();
            });
        }
        act_row.append(&bench_btn);

        let pin_btn = Button::with_label(if is_pinned {
            "✓ Pinned to Compact"
        } else {
            "Pin Plan to Compact"
        });
        pin_btn.add_css_class("craft-expand-btn");
        tips.attach(
            &pin_btn,
            RichTooltip::new(
                "Pin Plan to Compact Craft",
                "control",
                "Pins a 1-line tracker in Compact Craft that auto-checks your progress on Ctrl+C.",
            )
            .section(
                "Mid-Craft Tracking",
                "✓ Detects added or removed mods each time you copy this item\n⚒ Shows **Hit**, **Miss**, or **Bricked** and your next [[craft_mdp_plan|plan step]]",
            )
            .keywords(&["craft_mdp_plan"]),
        );
        {
            let st_c = Rc::clone(&craft_state);
            let plan_c = Rc::clone(plan);
            let rep_c = Rc::clone(&report);
            let raw_c = candidate_raw.to_string();
            let tgts_c = selected_targets.clone();
            let ui_c = ui.clone();
            pin_btn.connect_clicked(move |btn| {
                {
                    let mut st = st_c.borrow_mut();
                    st.last_pinned_plan = Some(PinnedCraftPlan {
                        base_name: rep_c.item.base_name.clone(),
                        item_type: rep_c.item.item_type.clone(),
                        item_raw: raw_c.clone(),
                        item_state: rep_c.item.clone(),
                        targets: tgts_c.clone(),
                        plan: Rc::clone(&plan_c),
                        last_diff: None,
                    });
                }
                btn.set_label("✓ Pinned to Compact");
                ui_c.show_status_toast("✓ Plan pinned to Compact Craft tracker", false);
            });
        }
        act_row.append(&pin_btn);
        left.append(&act_row);
    } else {
        // Before solving: Dual-goal Top 5 Next Moves (`My Build` vs `Profit`) + quiet solver hint
        build_next_moves_section(
            left,
            &report,
            move_goal,
            eval_ctx,
            div_rate,
            5,
            true,
            false,
            ui,
            tips,
        );
        let hint_l = Label::new(Some(
            "Adjust target mods above and click Solve Plan for 10,000-trial cost odds and branching recipe.",
        ));
        hint_l.set_xalign(0.0);
        hint_l.set_wrap(true);
        hint_l.add_css_class("subtitle");
        hint_l.set_margin_top(2);
        left.append(&hint_l);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_plan_and_risk_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
    eval_ctx: CraftEvalContext,
    wallet: &WalletState,
    divine_ex_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let div_rate = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };

    let cols = GtkBox::new(Orientation::Horizontal, 10);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(false);

    // ── Left Column (~55%): Targets, Solve Controls, Craft-vs-Buy, 10k MC Bar, Recipe ──
    let left = GtkBox::new(Orientation::Vertical, 4);
    left.set_hexpand(true);
    populate_plan_left_column(
        &left,
        candidate_raw,
        slot_name,
        Rc::clone(&report),
        eval_ctx,
        wallet,
        div_rate,
        ui,
        craft_state,
        tips,
    );

    // ── Right Column (~45%): Full Risk Ladder, Mechanics, Pre-Vaal Guard, Base iLv ──
    let right = GtkBox::new(Orientation::Vertical, 4);
    right.add_css_class("craft-col-right");
    right.set_size_request(340, -1);

    if !report.safety_warnings.is_empty() {
        build_safety_warnings(&right, &report.safety_warnings, tips);
    }
    build_mod_risk_ladder(&right, &report, true, tips);

    right.append(&craft_section_header(
        "DETERMINISTIC MECHANICS",
        RichTooltip::new(
            "Whittling & Fracturing Mechanics",
            "mechanic",
            "Exact PoE 2 1.0 targeting rules for [[whittling|Omen of Whittling]] and [[fracturing_orb|Fracturing Orb]].",
        )
        .section(
            "Rules Checked",
            "⚒ **Whittling**: removes the lowest non-fractured mod level (**All**, **Sinistral**, **Dextral**)\n✦ **Fracture**: exact lock odds, including the **1-in-3** unrevealed [[desecrated_mods|Desecrated]] trick",
        )
        .keywords(&["whittling", "fracturing_orb", "desecrated_mods"]),
        tips,
    ));
    if !report.craftable || report.item.rarity != ItemRarity::Rare {
        let strip = GtkBox::new(Orientation::Vertical, 1);
        strip.add_css_class("craft-strip");
        let hdr = Label::new(Some("WHITTLING (ALL)"));
        hdr.set_xalign(0.0);
        hdr.add_css_class("tbl-hdr");
        strip.append(&hdr);
        if !report.craftable && report.item.rarity == ItemRarity::Rare {
            let msg = format!(
                "Item is locked ({}): Omen of Whittling cannot be applied.",
                report.status_label
            );
            let body_l = Label::new(Some(&msg));
            body_l.set_xalign(0.0);
            body_l.set_wrap(true);
            body_l.set_max_width_chars(44);
            body_l.add_css_class("subtitle");
            strip.append(&body_l);
            tips.attach(
                &strip,
                RichTooltip::new(
                    "Omen of Whittling (Item Locked)",
                    "mechanic",
                    format!(
                        "This item is **{}** and cannot use Chaos Orbs or [[whittling|Omen of Whittling]].",
                        report.status_label
                    ),
                )
                .badge("Locked")
                .section(
                    "Why Blocked",
                    "✕ [[corrupted|Corrupted]], [[sanctified|Sanctified]], and Mirrored items permanently lock crafting currency.",
                )
                .keywords(&["whittling", "corrupted", "sanctified"]),
            );
        } else {
            let body_l = Label::new(Some(
                "Requires a Rare item: Chaos Orbs cannot be used on Magic or Normal items.",
            ));
            body_l.set_xalign(0.0);
            body_l.set_wrap(true);
            body_l.set_max_width_chars(44);
            body_l.add_css_class("subtitle");
            strip.append(&body_l);
            let rar_lbl = match report.item.rarity {
                ItemRarity::Magic => "Magic (blue)",
                ItemRarity::Normal => "Normal (white)",
                ItemRarity::Unique | ItemRarity::Relic => "Unique",
                _ => "non-Rare",
            };
            tips.attach(&strip, explain_whittling_requires_rare(rar_lbl));
        }
        right.append(&strip);
    } else {
        build_whittling_strip(&right, "WHITTLING (ALL)", &report.whittling, tips);
        if let Some(ref sin) = report.whittling_sinistral {
            build_whittling_strip(&right, "SINISTRAL ERASURE (PREFIX)", sin, tips);
        }
        if let Some(ref dex) = report.whittling_dextral {
            build_whittling_strip(&right, "DEXTRAL ERASURE (SUFFIX)", dex, tips);
        }
    }
    build_fracture_strip(&right, &report, tips);

    if item_can_be_locked(&report.item) {
        build_pre_lock_guard(&right, &report.pre_lock_checklist, true, tips);
    }

    // Base & iLvl Breakpoints
    right.append(&craft_section_header(
        "BASE & ILVL BREAKPOINTS",
        explain_base_craft_hint(&report.base_hint),
        tips,
    ));
    let base_box = GtkBox::new(Orientation::Vertical, 2);
    base_box.add_css_class("craft-strip");
    if report.base_hint.worth_crafting {
        base_box.add_css_class("good");
    } else if !report.base_hint.missed_breakpoints.is_empty() {
        base_box.add_css_class("warn");
    }
    let base_hdr = Label::new(Some(&format!(
        "{} · iLv {} · {}P/{}S ({}P/{}S open)",
        report.item.base_name,
        report.item.ilvl,
        report.item.max_prefixes,
        report.item.max_suffixes,
        report.item.open_prefixes,
        report.item.open_suffixes,
    )));
    base_hdr.set_xalign(0.0);
    base_hdr.set_wrap(true);
    base_hdr.add_css_class("tbl-new");
    base_box.append(&base_hdr);

    if !report.base_hint.headline.trim().is_empty() {
        let hl = Label::new(Some(report.base_hint.headline.trim()));
        hl.set_xalign(0.0);
        hl.set_wrap(true);
        hl.add_css_class("advice-text");
        base_box.append(&hl);
    }
    for u in &report.base_hint.unlocked_highlights {
        let l = Label::new(Some(&format!("✓ {u}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("diff-pos");
        base_box.append(&l);
    }
    for m in &report.base_hint.missed_breakpoints {
        let l = Label::new(Some(&format!("✕ {m}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("diff-warn");
        base_box.append(&l);
    }
    tips.attach(&base_box, explain_base_craft_hint(&report.base_hint));
    right.append(&base_box);

    cols.append(&left);
    cols.append(&right);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}

fn build_craft_vs_buy_strip(
    container: &GtkBox,
    verdict: &CraftVsBuyVerdict,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    div_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("craft-verdict-strip");

    let (css_cls, text) = match verdict {
        CraftVsBuyVerdict::CraftWins {
            expected_craft_ex,
            market_buy_ex,
            savings_ex,
            ..
        } => (
            Some("craft-wins"),
            format!(
                "CRAFT WINS · Est {} vs Market {} (Save ~{})",
                format_price_ex(*expected_craft_ex, div_rate),
                format_price_ex(*market_buy_ex, div_rate),
                format_price_ex(*savings_ex, div_rate),
            ),
        ),
        CraftVsBuyVerdict::BuyInstead {
            expected_craft_ex,
            market_buy_ex,
            ..
        } => (
            Some("buy-instead"),
            if !expected_craft_ex.is_finite() || *expected_craft_ex <= 0.0 {
                format!(
                    "BUY INSTEAD · Market {} (craft not feasible on this base)",
                    format_price_ex(*market_buy_ex, div_rate),
                )
            } else {
                format!(
                    "BUY INSTEAD · Market {} beats Craft Est {}",
                    format_price_ex(*market_buy_ex, div_rate),
                    format_price_ex(*expected_craft_ex, div_rate),
                )
            },
        ),
        CraftVsBuyVerdict::CloseCall {
            expected_craft_ex,
            market_buy_ex,
            ..
        } => (
            Some("close-call"),
            format!(
                "CLOSE CALL · Craft {} vs Market {}",
                format_price_ex(*expected_craft_ex, div_rate),
                format_price_ex(*market_buy_ex, div_rate),
            ),
        ),
        CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex,
            reason,
        } => {
            if *expected_craft_ex > 0.0 {
                (
                    None,
                    format!(
                        "Craft Est {} · Check live Trade2 buyouts",
                        format_price_ex(*expected_craft_ex, div_rate),
                    ),
                )
            } else {
                (None, reason.clone())
            }
        }
    };
    if let Some(cls) = css_cls {
        strip.add_css_class(cls);
    }

    let lbl = Label::new(Some(&text));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_wrap(true);
    lbl.set_max_width_chars(38);
    lbl.add_css_class("advice-text");
    strip.append(&lbl);

    let has_hashes = targets.iter().any(|t| !t.trade_hashes.is_empty());
    let buy_btn = Button::with_label("Buy Similar ↗");
    buy_btn.add_css_class("trade-shop-btn");
    buy_btn.set_valign(Align::Center);
    buy_btn.set_sensitive(has_hashes);
    tips.attach(
        &buy_btn,
        RichTooltip::new(
            "Open Trade2 Buy-Similar Search",
            "control",
            "Opens live PoE 2 Trade [[instant_buyout|Instant Buyout]] listings matching your target modifiers and base.",
        )
        .section(
            "Before You Craft",
            "◈ Compare [[craft_vs_buy_trade|Craft vs Buy]] market prices before spending orbs\n✦ Filters automatically by item category, iLvl, and mapped target stats",
        )
        .keywords(&["craft_vs_buy_trade", "instant_buyout"]),
    );
    {
        let itype = item.item_type.clone();
        let bname = item.base_name.clone();
        let min_ilvl = targets.iter().map(|t| t.min_ilvl).max().unwrap_or(0);
        let tgts = targets.to_vec();
        buy_btn.connect_clicked(move |_| {
            ui.request_open_craft_buy_search(itype.clone(), bname.clone(), min_ilvl, tgts.clone());
        });
    }
    strip.append(&buy_btn);

    // R14-09: Attach Craft-vs-Buy tooltip to the text `lbl` sibling instead of wrapping `strip`
    // so leaving the adjacent `Buy Similar ↗` button onto the verdict text re-opens cleanly.
    let v_owned = verdict.clone();
    tips.attach_dynamic(&lbl, move || Some(explain_craft_vs_buy(&v_owned, div_rate)));
    container.append(&strip);
}

fn format_mc_distribution_caption(
    mc: &McVerificationReport,
    budget_ex: f64,
    div_rate: f64,
) -> String {
    let mut caption = format!(
        "p10 {}  ·  ◆ p50 {}  ·  ○ mean {}  ·  p90 {}",
        format_price_ex(mc.p10_ex, div_rate),
        format_price_ex(mc.p50_ex, div_rate),
        format_price_ex(mc.mean_ex, div_rate),
        format_price_ex(mc.p90_ex, div_rate),
    );
    if budget_ex.is_finite() && budget_ex > 0.0 {
        caption.push_str(&format!(
            "  ·  P(≤Budget) {:.0}%",
            (mc.prob_within_budget * 100.0).clamp(0.0, 100.0)
        ));
    } else {
        caption.push_str("  ·  Uncapped budget");
    }
    caption
}

fn build_mc_distribution_section(
    container: &GtkBox,
    mc: &McVerificationReport,
    budget_ex: f64,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let hdr = craft_section_header(
        &format!("10,000-TRIAL COST SIMULATION ({:.1} ms)", mc.elapsed_ms),
        explain_craft_mc_bar(mc, budget_ex, div_rate),
        tips,
    );
    container.append(&hdr);

    let area = DrawingArea::new();
    area.add_css_class("craft-mc-canvas");
    area.set_content_height(52);
    area.set_hexpand(true);
    {
        let mc_draw = mc.clone();
        area.set_draw_func(move |_da, cr, w, h| {
            draw_mc_distribution_bar(cr, w, h, &mc_draw, budget_ex);
        });
    }
    tips.attach(&area, explain_craft_mc_bar(mc, budget_ex, div_rate));
    container.append(&area);

    let caption = format_mc_distribution_caption(mc, budget_ex, div_rate);
    let cap_l = Label::new(Some(&caption));
    cap_l.set_xalign(0.0);
    cap_l.set_ellipsize(EllipsizeMode::End);
    cap_l.add_css_class("subtitle");
    tips.attach(&cap_l, explain_craft_mc_bar(mc, budget_ex, div_rate));
    container.append(&cap_l);

    if let Some(ref gap_warn) = mc.gap_warning {
        let gw = GtkBox::new(Orientation::Horizontal, 4);
        gw.add_css_class("craft-strip");
        gw.add_css_class("warn");
        let gl = Label::new(Some(&format!("⚠ {gap_warn}")));
        gl.set_xalign(0.0);
        gl.set_wrap(true);
        gl.add_css_class("subtitle");
        gw.append(&gl);
        container.append(&gw);
    }
}

fn build_recipe_step_row(
    container: &GtkBox,
    step: &CraftRecipeStep,
    is_first: bool,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let row = GtkBox::new(Orientation::Vertical, 1);
    row.add_css_class("craft-step-row");
    if is_first {
        row.add_css_class("step-first");
    }

    let top = GtkBox::new(Orientation::Horizontal, 5);
    let act_l = Label::new(Some(&format!("{}. {}", step.step_num, step.action_label)));
    act_l.set_xalign(0.0);
    act_l.set_hexpand(true);
    act_l.set_ellipsize(EllipsizeMode::End);
    act_l.set_max_width_chars(34);
    act_l.add_css_class(if is_first { "tbl-new" } else { "advice-text" });
    top.append(&act_l);

    let hit_str = if let Some((lo, hi)) = step.hit_prob_range {
        format!(
            "{:.0}–{:.0}%",
            (lo * 100.0).clamp(0.0, 100.0),
            (hi * 100.0).clamp(0.0, 100.0)
        )
    } else {
        format!("{:.0}%", (step.hit_prob * 100.0).clamp(0.0, 100.0))
    };
    let hit_l = Label::new(Some(&hit_str));
    hit_l.add_css_class("craft-move-hit");
    hit_l.set_xalign(1.0);
    hit_l.set_valign(Align::Center);
    top.append(&hit_l);

    let cost_l = Label::new(Some(&format_price_ex(step.cost_ex, div_rate)));
    cost_l.add_css_class("craft-move-cost");
    cost_l.set_xalign(1.0);
    cost_l.set_valign(Align::Center);
    top.append(&cost_l);

    if step.wallet_owned_note.starts_with("Owned") {
        let own = Label::new(Some("✓"));
        own.add_css_class("wallet-owned-tag");
        own.set_valign(Align::Center);
        top.append(&own);
    }
    row.append(&top);

    let branch = format!("Hit: {}  ·  Miss: {}", step.on_hit_summary, step.on_miss_summary);
    let br_l = Label::new(Some(&branch));
    br_l.set_xalign(0.0);
    br_l.set_ellipsize(EllipsizeMode::End);
    br_l.set_max_width_chars(56);
    br_l.add_css_class("subtitle");
    row.append(&br_l);

    let step_owned = step.clone();
    tips.attach_dynamic(&row, move || {
        Some(explain_craft_recipe_step(&step_owned, div_rate))
    });
    container.append(&row);
}

// ═══════════════════════════════════════════════════════════════════════════
// Expanded Sub-Tab 2: Virtual Bench (46% Left / 54% Right, KeyboardMode::None)
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Copy)]
enum BenchOrbButton {
    Exalt,
    GreaterExalt,
    PerfectExalt,
    Chaos,
    GreaterChaos,
    Annul,
    Fracture,
    Alchemy,
    Regal,
    Transmute,
    Augment,
    AbyssalBone,
}

fn resolve_bench_orb_action(
    orb: BenchOrbButton,
    omens: VirtualBenchOmens,
    item: &CraftItemState,
) -> (CraftPlanAction, &'static str, &'static str) {
    let side = if omens.sinistral {
        Some(AffixSlot::Prefix)
    } else if omens.dextral {
        Some(AffixSlot::Suffix)
    } else {
        None
    };
    match orb {
        BenchOrbButton::Exalt => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::ExaltSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::ExaltDextral,
                _ => CraftPlanAction::Exalt,
            };
            let det = if omens.greater_ex {
                "Adds 2 random modifiers to a Rare via Omen of Greater Exaltation (combines with Sinistral/Dextral)."
            } else {
                "Adds 1 random modifier to a Rare item (combines with Sinistral/Dextral/2× Exalt omens)."
            };
            (act, "Exalt", det)
        }
        BenchOrbButton::GreaterExalt => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::ExaltGreaterSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::ExaltGreaterDextral,
                _ => CraftPlanAction::GreaterExalt,
            };
            let det = if omens.greater_ex {
                "Adds 2 modifiers with minimum mod iLv 35 floor via Omen of Greater Exaltation (combines with Sinistral/Dextral)."
            } else {
                "Adds 1 modifier with minimum mod iLv 35 floor (combines with Sinistral/Dextral/2× Exalt)."
            };
            (act, "Greater Ex", det)
        }
        BenchOrbButton::PerfectExalt => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::ExaltPerfectSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::ExaltPerfectDextral,
                _ => CraftPlanAction::PerfectExalt,
            };
            let det = if omens.greater_ex {
                "Adds 2 modifiers with minimum mod iLv 50 floor via Omen of Greater Exaltation (combines with Sinistral/Dextral)."
            } else {
                "Adds 1 modifier with minimum mod iLv 50 floor (combines with Sinistral/Dextral/2× Exalt)."
            };
            (act, "Perfect Ex", det)
        }
        BenchOrbButton::Chaos => {
            let act = if omens.whittling {
                match side {
                    Some(AffixSlot::Prefix) => CraftPlanAction::WhittleSinistralErasure,
                    Some(AffixSlot::Suffix) => CraftPlanAction::WhittleDextralErasure,
                    _ => CraftPlanAction::WhittleChaos,
                }
            } else {
                CraftPlanAction::Chaos
            };
            (act, "Chaos", "Replaces 1 non-fractured modifier on a Rare (toggle Whittling + Sinistral/Dextral to target lowest iLv).")
        }
        BenchOrbButton::GreaterChaos => (
            CraftPlanAction::GreaterChaos,
            "Greater Chaos",
            "Replaces 1 random non-fractured modifier with a minimum mod iLv 35 replacement.",
        ),
        BenchOrbButton::Annul => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::AnnulSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::AnnulDextral,
                _ => CraftPlanAction::Annul,
            };
            (act, "Annul", "Removes 1 non-fractured modifier on Magic or Rare (toggle Sinistral or Dextral to target Prefix or Suffix only).")
        }
        BenchOrbButton::Fracture => (
            CraftPlanAction::FractureOrb,
            "Fracture",
            "Locks 1 random eligible explicit modifier permanently (requires 4+ mods; 1/3 odds with unrevealed Desecrated mod).",
        ),
        BenchOrbButton::Alchemy => (
            CraftPlanAction::Alchemy,
            "Alchemy",
            "Upgrades a Normal base into a 4-mod Rare.",
        ),
        BenchOrbButton::Regal => (
            CraftPlanAction::Regal,
            "Regal",
            "Upgrades a Magic item to Rare and adds 1 modifier.",
        ),
        BenchOrbButton::Transmute => (
            CraftPlanAction::Transmute,
            "Transmute",
            "Upgrades a Normal base to a 1-mod Magic item.",
        ),
        BenchOrbButton::Augment => (
            CraftPlanAction::Augment,
            "Augment",
            "Adds a second modifier to a 1-mod Magic item.",
        ),
        BenchOrbButton::AbyssalBone => {
            if item.has_unrevealed_desecrated() {
                (
                    CraftPlanAction::DesecrateUnveil {
                        bone_tier: AbyssalBoneTier::Preserved,
                        echoes: omens.abyssal_echoes,
                    },
                    "Unveil Bone",
                    "Unveils the staged Desecrated modifier at the Well of Souls (uses Abyssal Echoes if toggled).",
                )
            } else {
                (
                    CraftPlanAction::DesecrateBone {
                        bone_tier: AbyssalBoneTier::Preserved,
                        necro: side,
                        echoes: omens.abyssal_echoes,
                    },
                    "Abyssal Bone",
                    "Applies a Preserved Abyssal Bone and unveils at the Well of Souls (toggle Sinistral/Dextral/Echoes).",
                )
            }
        }
    }
}

fn is_exalt_orb_button(orb: BenchOrbButton) -> bool {
    matches!(
        orb,
        BenchOrbButton::Exalt | BenchOrbButton::GreaterExalt | BenchOrbButton::PerfectExalt
    )
}

fn bench_orb_display_cost_ex(
    orb: BenchOrbButton,
    omens: VirtualBenchOmens,
    item: &CraftItemState,
    pool_opt: Option<&CraftPool>,
    econ_opt: Option<&EconomySnapshot>,
) -> f64 {
    let (action, _, _) = resolve_bench_orb_action(orb, omens, item);
    let base = crate::craft::action_cost_ex(
        &action,
        &item.item_type,
        pool_opt,
        None,
        econ_opt,
        5.0,
        false,
    );
    if omens.greater_ex && is_exalt_orb_button(orb) {
        let (omen_ex, _) = solver_price_material_ex("Omen of Greater Exaltation", econ_opt);
        base + omen_ex
    } else {
        base
    }
}

/// Executes a Virtual Bench orb click, simulating true 2-mod **Omen of Greater Exaltation**
/// (single undo snapshot, single log entry, 1 orb + 1 Omen cost) when `omens.greater_ex` is active.
fn apply_bench_orb_with_omens(
    bench: &mut VirtualBenchState,
    orb: BenchOrbButton,
    omens: VirtualBenchOmens,
    pool: &CraftPool,
    weights: &WeightTable,
    econ: Option<&EconomySnapshot>,
) -> Result<String, crate::craft::CraftSimError> {
    let (action, _, _) = resolve_bench_orb_action(orb, omens, &bench.item);
    if !omens.greater_ex || !is_exalt_orb_button(orb) {
        return bench
            .apply_action(&action, pool, weights, econ)
            .map(|r| r.summary);
    }

    let pre_spent = bench.total_spent_ex;
    let res1 = bench.apply_action(&action, pool, weights, econ)?;
    let (omen_ex, _) = solver_price_material_ex("Omen of Greater Exaltation", econ);
    let step_cost = res1.cost_ex + omen_ex;
    let combined_label = format!("{} + Greater Exaltation", res1.action_label);

    let has_second_slot = if omens.sinistral {
        bench.item.open_prefixes > 0
    } else if omens.dextral {
        bench.item.open_suffixes > 0
    } else {
        bench.item.open_prefixes > 0 || bench.item.open_suffixes > 0
    };

    if has_second_slot && let Ok(res2) = bench.apply_action(&action, pool, weights, econ) {
        // Merge the 2nd undo snapshot & log entry so Undo reverts both mods cleanly in 1 click.
        let _ = bench.undo_stack.pop();
        let _ = bench.step_log.pop();
        bench.next_step_num = bench.next_step_num.saturating_sub(1);
        bench.total_spent_ex = pre_spent + step_cost;

        let mut all_added = res1.added_mods;
        all_added.extend(res2.added_mods);
        let summary = format!("Added 2 mods (Greater Exaltation): {}", all_added.join(" & "));
        if let Some(entry) = bench.step_log.last_mut() {
            entry.action_label = combined_label;
            entry.cost_ex = step_cost;
            entry.added_mods = all_added;
            entry.summary = summary.clone();
        }
        return Ok(summary);
    }

    bench.total_spent_ex = pre_spent + step_cost;
    let suffix = if has_second_slot {
        " (no 2nd eligible mod)"
    } else {
        " (only 1 open slot; 2nd mod skipped)"
    };
    let summary = format!("{}{suffix}", res1.summary);
    if let Some(entry) = bench.step_log.last_mut() {
        entry.action_label = combined_label;
        entry.cost_ex = step_cost;
        entry.summary = summary.clone();
    }
    Ok(summary)
}

fn bench_orb_family_class(orb: BenchOrbButton) -> Option<&'static str> {
    match orb {
        BenchOrbButton::Annul | BenchOrbButton::Chaos | BenchOrbButton::GreaterChaos => {
            Some("orb-danger")
        }
        BenchOrbButton::Fracture | BenchOrbButton::PerfectExalt => Some("orb-premium"),
        BenchOrbButton::AbyssalBone => Some("orb-abyssal"),
        _ => None,
    }
}

fn bench_orb_is_ineligible(orb: BenchOrbButton, item: &CraftItemState) -> bool {
    if !item.is_craftable() {
        return true;
    }
    let magic_only_base = item.item_type.eq_ignore_ascii_case("Flask")
        || item.item_type.eq_ignore_ascii_case("Charm");
    match orb {
        BenchOrbButton::Transmute => item.rarity != ItemRarity::Normal,
        BenchOrbButton::Alchemy => magic_only_base || item.rarity != ItemRarity::Normal,
        BenchOrbButton::Augment => {
            item.rarity != ItemRarity::Magic || (item.open_prefixes == 0 && item.open_suffixes == 0)
        }
        BenchOrbButton::Regal => magic_only_base || item.rarity != ItemRarity::Magic,
        BenchOrbButton::Exalt | BenchOrbButton::GreaterExalt | BenchOrbButton::PerfectExalt => {
            item.rarity != ItemRarity::Rare || (item.open_prefixes == 0 && item.open_suffixes == 0)
        }
        BenchOrbButton::Chaos | BenchOrbButton::GreaterChaos => {
            item.rarity != ItemRarity::Rare || !item.explicit_mods.iter().any(|m| !m.is_fractured)
        }
        BenchOrbButton::Annul => {
            !matches!(item.rarity, ItemRarity::Magic | ItemRarity::Rare)
                || !item.explicit_mods.iter().any(|m| !m.is_fractured)
        }
        BenchOrbButton::Fracture => !evaluate_fracturing_orb(item).eligible,
        BenchOrbButton::AbyssalBone => {
            if item.has_unrevealed_desecrated() {
                false
            } else {
                item.rarity != ItemRarity::Rare
                    || item.has_desecrated()
                    || CraftPlanAction::bone_noun_for_type(&item.item_type).is_none()
            }
        }
    }
}

fn format_bench_live_footer(item: &CraftItemState, sim_whittle: &WhittlingAssessment) -> String {
    let wh_short = if !item.is_craftable() {
        item.lock_reason().unwrap_or("Locked").to_string()
    } else if item.rarity != ItemRarity::Rare {
        "Needs Rare".to_string()
    } else if sim_whittle.blocked_by_unrevealed_desecrated {
        "Desynced".to_string()
    } else {
        sim_whittle
            .target_ilvl
            .map(|l| format!("iLv {l}"))
            .unwrap_or_else(|| "–".to_string())
    };
    let sim_frac = evaluate_fracturing_orb(item);
    let fr_short = if sim_frac.eligible && !sim_frac.fracturable_mod_indices.is_empty() {
        format!(
            "1/{} ({:.0}%)",
            sim_frac.fracturable_mod_indices.len(),
            sim_frac.per_mod_probability * 100.0
        )
    } else {
        let reason = sim_frac
            .ineligible_reason
            .as_deref()
            .unwrap_or(&sim_frac.summary);
        let low = reason.to_ascii_lowercase();
        if low.contains("already has a fractured") {
            "Already fractured".to_string()
        } else if low.contains("requires a rare") {
            "Needs Rare".to_string()
        } else if low.contains("at least 4") {
            format!("Need 4+ mods ({}/4)", sim_frac.total_explicit_mods)
        } else if low.contains("hybrid") {
            "Alt+Ctrl+C needed".to_string()
        } else {
            reason
                .split('(')
                .next()
                .unwrap_or("Not eligible")
                .trim()
                .to_string()
        }
    };
    format!("Live Whittle: {wh_short}  ·  Fracture: {fr_short}")
}

#[derive(Clone)]
struct BenchOrbHandle {
    orb: BenchOrbButton,
    btn: glib::WeakRef<Button>,
    name_l: glib::WeakRef<Label>,
    price_l: glib::WeakRef<Label>,
}

#[derive(Clone)]
struct VirtualBenchHandles {
    sim_hdr: glib::WeakRef<Label>,
    undo_btn: glib::WeakRef<Button>,
    reset_btn: glib::WeakRef<Button>,
    pob_btn: glib::WeakRef<Button>,
    kpi_container: glib::WeakRef<GtkBox>,
    mods_hdr: glib::WeakRef<Label>,
    sim_mods_box: glib::WeakRef<GtkBox>,
    picker_container: glib::WeakRef<GtkBox>,
    add_toggle: glib::WeakRef<Button>,
    live_foot: glib::WeakRef<Label>,
    status_box: glib::WeakRef<GtkBox>,
    log_hdr: glib::WeakRef<Label>,
    log_box: glib::WeakRef<GtkBox>,
    orb_handles: Vec<BenchOrbHandle>,
    tips: TooltipManager,
}

fn refresh_bench_orb_buttons(
    orb_handles: &[BenchOrbHandle],
    omens: VirtualBenchOmens,
    item: &CraftItemState,
    pool_opt: Option<&CraftPool>,
    econ_opt: Option<&EconomySnapshot>,
    div_rate: f64,
) {
    for h in orb_handles {
        let (_, short_lbl, _) = resolve_bench_orb_action(h.orb, omens, item);
        let cost_ex = bench_orb_display_cost_ex(h.orb, omens, item, pool_opt, econ_opt);
        let price_txt = format_price_ex(cost_ex, div_rate);
        if let Some(nl) = h.name_l.upgrade()
            && nl.text().as_str() != short_lbl
        {
            nl.set_text(short_lbl);
        }
        if let Some(pl) = h.price_l.upgrade()
            && pl.text().as_str() != price_txt
        {
            pl.set_text(&price_txt);
        }
        if let Some(btn) = h.btn.upgrade() {
            if bench_orb_is_ineligible(h.orb, item) {
                btn.add_css_class("orb-ineligible");
            } else {
                btn.remove_css_class("orb-ineligible");
            }
        }
    }
}

fn populate_bench_kpi_container(
    kpi_container: &GtkBox,
    pob_loading: bool,
    pob_delta: Option<&BenchPobDelta>,
) {
    clear_box(kpi_container);
    if let Some(d) = pob_delta {
        let kpi_strip = GtkBox::new(Orientation::Horizontal, 0);
        kpi_strip.add_css_class("craft-bench-kpi");
        kpi_strip.set_homogeneous(true);
        let items = [
            (
                "COMBO DPS",
                fmt_pct(d.dps_pct),
                if d.dps_pct > 0.5 {
                    "pos"
                } else if d.dps_pct < -0.5 {
                    "neg"
                } else {
                    ""
                },
            ),
            (
                "EFF. HP",
                fmt_pct(d.ehp_pct),
                if d.ehp_pct > 0.5 {
                    "pos"
                } else if d.ehp_pct < -0.5 {
                    "neg"
                } else {
                    ""
                },
            ),
            (
                "MAX HIT",
                fmt_diff(d.max_hit_delta, "", None),
                if d.max_hit_delta > 10.0 {
                    "pos"
                } else if d.max_hit_delta < -10.0 {
                    "neg"
                } else {
                    ""
                },
            ),
        ];
        for (i, (lbl, val, cls)) in items.into_iter().enumerate() {
            let cell = GtkBox::new(Orientation::Vertical, 0);
            cell.add_css_class("craft-diag-cell");
            cell.add_css_class(if i == 0 { "first" } else { "sep" });
            let hl = Label::new(Some(lbl));
            hl.set_xalign(0.0);
            hl.add_css_class("craft-diag-hdr");
            cell.append(&hl);
            let vl = Label::new(Some(&val));
            vl.set_xalign(0.0);
            vl.add_css_class("craft-diag-val");
            match cls {
                "pos" => vl.add_css_class("good"),
                "neg" => vl.add_css_class("danger"),
                _ => {}
            }
            cell.append(&vl);
            kpi_strip.append(&cell);
        }
        kpi_container.append(&kpi_strip);

        if !d.summary.trim().is_empty() {
            let sl = Label::new(Some(d.summary.trim()));
            sl.set_xalign(0.0);
            sl.set_ellipsize(EllipsizeMode::End);
            sl.add_css_class("subtitle");
            kpi_container.append(&sl);
        }
    } else {
        let prompt_box = GtkBox::new(Orientation::Horizontal, 4);
        prompt_box.add_css_class("craft-bench-kpi");
        let msg = if pob_loading {
            "Simulating virtual item in PoB 2…"
        } else {
            "Click ⚡ PoB Diff to simulate live DPS / EHP / Max Hit delta"
        };
        let pl = Label::new(Some(msg));
        pl.set_xalign(0.0);
        pl.set_hexpand(true);
        pl.set_ellipsize(EllipsizeMode::End);
        pl.add_css_class("subtitle");
        prompt_box.append(&pl);
        kpi_container.append(&prompt_box);
    }
}

fn refresh_virtual_bench_in_place(
    handles: &VirtualBenchHandles,
    craft_state: &Rc<RefCell<CraftUiState>>,
    report: &Rc<DeterministicCraftReport>,
    div_rate: f64,
) {
    let (
        bench_item,
        undo_count,
        total_spent_ex,
        step_log_len,
        recent_log,
        omens,
        picker_open,
        bench_status,
        pob_loading,
        pob_delta,
        pool_opt,
        econ_opt,
    ) = {
        let st = craft_state.borrow();
        let Some(b) = st.bench.as_ref() else {
            return;
        };
        let recent_log: Vec<VirtualBenchLogEntry> =
            b.step_log.iter().rev().take(24).cloned().collect();
        (
            b.item.clone(),
            b.undo_stack.len(),
            b.total_spent_ex,
            b.step_log.len(),
            recent_log,
            st.bench_omens,
            st.bench_picker_open,
            st.bench_status.clone(),
            st.bench_pob_loading,
            st.bench_pob_delta.clone(),
            st.pool.clone(),
            st.economy.clone(),
        )
    };

    let used_p = bench_item
        .explicit_mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Prefix)
        .count();
    let used_s = bench_item
        .explicit_mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Suffix)
        .count();

    if let Some(sh) = handles.sim_hdr.upgrade() {
        sh.set_text(&format!(
            "{} · {} · {}/{}P {}/{}S · Spent {}",
            bench_item.base_name,
            bench_item.rarity.as_str(),
            used_p,
            bench_item.max_prefixes,
            used_s,
            bench_item.max_suffixes,
            format_price_ex(total_spent_ex, div_rate),
        ));
    }
    if let Some(ub) = handles.undo_btn.upgrade() {
        ub.set_label(&format!("Undo ({undo_count})"));
        ub.set_sensitive(undo_count > 0);
    }
    if let Some(rb) = handles.reset_btn.upgrade() {
        rb.set_sensitive(undo_count > 0 || step_log_len > 0);
    }
    if let Some(pb) = handles.pob_btn.upgrade() {
        let lbl = if pob_loading {
            "Evaluating…"
        } else {
            "⚡ PoB Diff"
        };
        if pb.label().as_deref() != Some(lbl) {
            pb.set_label(lbl);
        }
        pb.set_sensitive(!pob_loading);
    }
    if let Some(kc) = handles.kpi_container.upgrade() {
        populate_bench_kpi_container(&kc, pob_loading, pob_delta.as_ref());
    }
    if let Some(mh) = handles.mods_hdr.upgrade() {
        mh.set_text(&format!("SIMULATED MODS ({})", bench_item.explicit_mods.len()));
    }
    if let Some(at) = handles.add_toggle.upgrade() {
        at.set_label(if picker_open { "Hide Picker" } else { "+ Add Mod" });
    }

    let sim_whittle = bench_item.whittling_target();
    let can_whittle = bench_item.is_craftable() && bench_item.rarity == ItemRarity::Rare;
    if let Some(sim_mods_box) = handles.sim_mods_box.upgrade() {
        handles.tips.hide_all();
        clear_box(&sim_mods_box);
        if bench_item.explicit_mods.is_empty() {
            let empty = Label::new(Some("Normal base: click Transmute, Alchemy, or + Add Mod."));
            empty.set_xalign(0.0);
            empty.add_css_class("subtitle");
            sim_mods_box.append(&empty);
        } else {
            for (idx, m) in bench_item.explicit_mods.iter().enumerate() {
                let row = GtkBox::new(Orientation::Horizontal, 4);
                row.add_css_class("craft-risk-row");
                let is_wh = can_whittle
                    && !sim_whittle.blocked_by_unrevealed_desecrated
                    && sim_whittle.target_indices.contains(&m.index);
                if m.is_fractured {
                    row.add_css_class("risk-locked");
                } else if is_wh {
                    row.add_css_class("risk-whittle");
                } else {
                    row.add_css_class("risk-safe");
                }

                let (slot_code, side_cls) = slot_short_code(m.slot);
                let sl = Label::new(Some(slot_code));
                sl.add_css_class("affix-kind");
                if let Some(c) = side_cls {
                    sl.add_css_class(c);
                }
                row.append(&sl);

                let ilv_txt = m
                    .tier_ilvl
                    .map(|l| format!("i{l}"))
                    .unwrap_or_else(|| "–".to_string());
                let il = Label::new(Some(&ilv_txt));
                il.add_css_class("craft-risk-ilv");
                if is_wh {
                    il.add_css_class("whittle-min");
                }
                row.append(&il);

                let line_l = Label::new(Some(&m.line));
                line_l.set_xalign(0.0);
                line_l.set_hexpand(true);
                line_l.set_ellipsize(EllipsizeMode::End);
                line_l.set_max_width_chars(24);
                line_l.add_css_class("advice-text");
                row.append(&line_l);

                if m.mod_id.is_some() && pool_opt.is_some() {
                    for (lbl, pct) in [("50%", 0.5), ("100%", 1.0)] {
                        let rb = Button::with_label(lbl);
                        rb.add_css_class("craft-mini-btn");
                        let st_c = Rc::clone(craft_state);
                        let rep_c = Rc::clone(report);
                        let h_c = handles.clone();
                        rb.connect_clicked(move |_| {
                            {
                                let mut st = st_c.borrow_mut();
                                let pool_c = st.pool.clone();
                                if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                                    match b.edit_what_if_roll(idx, pct, p) {
                                        Ok(()) => {
                                            st.bench_status =
                                                Some((format!("Set mod roll to {lbl}"), false));
                                            st.cancel_bench_pob_eval();
                                        }
                                        Err(e) => st.bench_status = Some((e.to_string(), true)),
                                    }
                                }
                            }
                            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
                        });
                        row.append(&rb);
                    }
                }

                let rm = Button::with_label("×");
                rm.add_css_class("craft-mini-btn");
                {
                    let st_c = Rc::clone(craft_state);
                    let rep_c = Rc::clone(report);
                    let h_c = handles.clone();
                    rm.connect_clicked(move |_| {
                        {
                            let mut st = st_c.borrow_mut();
                            let pool_c = st.pool.clone();
                            if let Some(ref mut b) = st.bench {
                                let _ = b.remove_what_if_mod_with_db(idx, pool_c.as_deref());
                            }
                            st.cancel_bench_pob_eval();
                        }
                        refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
                    });
                }
                row.append(&rm);
                sim_mods_box.append(&row);
            }
        }
    }

    if let Some(picker_box) = handles.picker_container.upgrade() {
        clear_box(&picker_box);
        if picker_open {
            let pick_box = GtkBox::new(Orientation::Vertical, 2);
            pick_box.add_css_class("craft-strip");
            pick_box.add_css_class("gold");
            let existing_groups: HashSet<String> = bench_item
                .explicit_mods
                .iter()
                .map(|m| m.group.to_ascii_lowercase())
                .collect();
            let pool_index = craft_state.borrow_mut().pool_index_for(report);

            let flow = FlowBox::new();
            flow.add_css_class("stage-flow");
            flow.set_selection_mode(SelectionMode::None);
            flow.set_row_spacing(3);
            flow.set_column_spacing(3);
            flow.set_min_children_per_line(1);
            flow.set_max_children_per_line(3);

            let mut added_cands = 0usize;
            for &idx in &pool_index.item_priority_indices {
                let cand = &pool_index.all[idx].entry;
                if existing_groups.contains(&cand.group.to_ascii_lowercase()) {
                    continue;
                }
                let short = short_target_label(&cand.stat_line, &cand.group);
                let (sc, _) = slot_short_code(cand.slot);
                let btn = Button::with_label(&format!("+ {sc} {short}"));
                btn.add_css_class("craft-mini-btn");
                let mid = cand.best_mod_id.clone();
                let st_c = Rc::clone(craft_state);
                let rep_c = Rc::clone(report);
                let h_c = handles.clone();
                btn.connect_clicked(move |_| {
                    {
                        let mut st = st_c.borrow_mut();
                        let pool_c = st.pool.clone();
                        if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                            match b.add_what_if_mod(&mid, 0.75, p) {
                                Ok(()) => {
                                    st.bench_status =
                                        Some((format!("Added {short} (75% roll)"), false));
                                    st.cancel_bench_pob_eval();
                                }
                                Err(e) => st.bench_status = Some((e.to_string(), true)),
                            }
                        }
                    }
                    refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
                });
                flow.insert(&btn, -1);
                if let Some(fc) = btn.parent() {
                    fc.set_focusable(false);
                }
                added_cands += 1;
                if added_cands >= 9 {
                    break;
                }
            }
            pick_box.append(&flow);
            picker_box.append(&pick_box);
            picker_box.set_visible(true);
        } else {
            picker_box.set_visible(false);
        }
    }

    if let Some(lf) = handles.live_foot.upgrade() {
        lf.set_text(&format_bench_live_footer(&bench_item, &sim_whittle));
    }

    if let Some(sb) = handles.status_box.upgrade() {
        clear_box(&sb);
        if let Some((ref msg, is_err)) = bench_status {
            let sl = Label::new(Some(msg));
            sl.set_xalign(0.0);
            sl.set_wrap(true);
            sl.add_css_class(if is_err { "diff-warn" } else { "diff-pos" });
            sb.append(&sl);
            sb.set_visible(true);
        } else {
            sb.set_visible(false);
        }
    }

    if let Some(lh) = handles.log_hdr.upgrade() {
        lh.set_text(&format!("BENCH LOG ({step_log_len} STEPS)"));
    }
    if let Some(log_box) = handles.log_box.upgrade() {
        clear_box(&log_box);
        if recent_log.is_empty() {
            let empty = Label::new(Some("Click any currency orb above to start simulating."));
            empty.set_xalign(0.0);
            empty.add_css_class("subtitle");
            log_box.append(&empty);
        } else {
            for entry in &recent_log {
                let lr = GtkBox::new(Orientation::Vertical, 0);
                lr.add_css_class("craft-log-row");
                let top = GtkBox::new(Orientation::Horizontal, 5);
                let al = Label::new(Some(&format!("#{} {}", entry.step_num, entry.action_label)));
                al.set_xalign(0.0);
                al.set_hexpand(true);
                al.set_ellipsize(EllipsizeMode::End);
                al.add_css_class("tbl-new");
                top.append(&al);

                let cl = Label::new(Some(&format_price_ex(entry.cost_ex, div_rate)));
                cl.add_css_class("subtitle");
                top.append(&cl);
                lr.append(&top);

                let sum = Label::new(Some(&entry.summary));
                sum.set_xalign(0.0);
                sum.set_wrap(true);
                sum.set_max_width_chars(50);
                sum.add_css_class("subtitle");
                lr.append(&sum);
                log_box.append(&lr);
            }
        }
    }

    refresh_bench_orb_buttons(
        &handles.orb_handles,
        omens,
        &bench_item,
        pool_opt.as_deref(),
        econ_opt.as_deref(),
        div_rate,
    );
}

#[allow(clippy::too_many_arguments)]
fn build_virtual_bench_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
    divine_ex_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let div_rate = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };

    let (bench_item, omens, pob_loading, pool_opt, econ_opt) = {
        let mut st = craft_state.borrow_mut();
        st.ensure_bench_initialized(candidate_raw, &report);
        let b = st.bench.as_ref().expect("bench initialized");
        (
            b.item.clone(),
            st.bench_omens,
            st.bench_pob_loading,
            st.pool.clone(),
            st.economy.clone(),
        )
    };

    let cols = GtkBox::new(Orientation::Horizontal, 10);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(false);

    // ── Left Column (~46%): Simulated Item, Toolbar, PoB Diff KPIs, Mods & What-If Editor ──
    let left = GtkBox::new(Orientation::Vertical, 4);
    left.set_size_request(355, -1);

    let sim_hdr = Label::new(None);
    sim_hdr.set_xalign(0.0);
    sim_hdr.set_ellipsize(EllipsizeMode::End);
    sim_hdr.add_css_class("tbl-new");
    left.append(&sim_hdr);

    // Toolbar: [Undo (N)] [Reset] [⚡ PoB Diff]
    let toolbar = GtkBox::new(Orientation::Horizontal, 5);
    let undo_btn = Button::with_label("Undo (0)");
    undo_btn.add_css_class("drawer-act-btn");
    toolbar.append(&undo_btn);

    let reset_btn = Button::with_label("Reset");
    reset_btn.add_css_class("drawer-act-btn");
    toolbar.append(&reset_btn);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    toolbar.append(&spacer);

    let pob_btn = Button::with_label(if pob_loading {
        "Evaluating…"
    } else {
        "⚡ PoB Diff"
    });
    pob_btn.add_css_class("craft-expand-btn");
    pob_btn.set_sensitive(!pob_loading);
    tips.attach(
        &pob_btn,
        RichTooltip::new(
            "Evaluate Virtual Item in PoB 2",
            "control",
            "Simulates live [[combo_dps|DPS]], [[ehp|EHP]], and [[max_hit|Max Hit]] deltas against your loaded PoB 2 build.",
        )
        .section(
            "Safe Preview",
            "✓ Runs on your [[virtual_craft_bench|Virtual Bench]] item without replacing your real HUD item\n⚔ Shows exact stat gain or loss before you spend real currency",
        )
        .keywords(&["virtual_craft_bench", "combo_dps", "ehp", "max_hit"]),
    );
    {
        let st_c = Rc::clone(&craft_state);
        let ui_c = ui.clone();
        let slot_c = slot_name.to_string();
        pob_btn.connect_clicked(move |_| {
            let virt_raw = {
                let mut st = st_c.borrow_mut();
                let raw = st.bench.as_ref().map(|b| b.to_pob_clipboard_text());
                if raw.is_some() {
                    st.bench_pob_slot = Some(slot_c.clone());
                }
                raw
            };
            if let Some(raw) = virt_raw {
                ui_c.request_eval_virtual_bench_pob(raw, slot_c.clone());
            }
        });
    }
    toolbar.append(&pob_btn);
    left.append(&toolbar);

    // Live PoB Delta KPI Strip (compact 1-line prompt before simulating; 3-col strip after)
    let kpi_container = GtkBox::new(Orientation::Vertical, 1);
    left.append(&kpi_container);

    // Simulated Explicit Mods Header + `[+ Add Mod]` toggle
    let mod_hdr_row = GtkBox::new(Orientation::Horizontal, 6);
    let mods_hdr = craft_section_header(
        "SIMULATED MODS (0)",
        RichTooltip::new(
            "Virtual Item Modifiers",
            "mechanic",
            "Edit simulated rolls, remove stats, or add any legal mod from this base's pool.",
        )
        .section(
            "Controls",
            "✦ **50%** / **100%**: set numeric roll within the mod's tier range\n⚒ **×**: strip a mod · **+ Add Mod**: inject any legal mod on the [[virtual_craft_bench|Virtual Bench]]",
        )
        .keywords(&["virtual_craft_bench", "mod_tier"]),
        tips,
    );
    mods_hdr.set_hexpand(true);
    mod_hdr_row.append(&mods_hdr);

    let add_toggle = Button::with_label("+ Add Mod");
    add_toggle.add_css_class("craft-mini-btn");
    add_toggle.set_valign(Align::Center);
    mod_hdr_row.append(&add_toggle);
    left.append(&mod_hdr_row);

    let sim_mods_box = GtkBox::new(Orientation::Vertical, 1);
    left.append(&sim_mods_box);

    let picker_container = GtkBox::new(Orientation::Vertical, 0);
    picker_container.set_visible(false);
    left.append(&picker_container);

    let live_foot = Label::new(None);
    live_foot.set_xalign(0.0);
    live_foot.add_css_class("subtitle");
    live_foot.set_margin_top(2);
    left.append(&live_foot);

    // ── Right Column (~54%): Active Omens, 3-Column Currency Bench Grid, Bench Log ──
    let right = GtkBox::new(Orientation::Vertical, 4);
    right.add_css_class("craft-col-right");
    right.set_hexpand(true);

    right.append(&craft_section_header(
        "ACTIVE OMENS",
        RichTooltip::new(
            "Virtual Bench Active Omens",
            "control",
            "Toggle active Omens before clicking Exalt, Chaos, Annul, or Abyssal Bone below.",
        )
        .section(
            "Omen Pairing",
            "⚒ **Whittling / Sinistral / Dextral**: steer [[whittling|Whittling]], Exalt, Annul, or Bone targets\n✦ **Crystallise / Echoes**: protect sides on [[crystallisation|Perfect Essences]] or reroll [[abyssal_echoes|Unveils]]",
        )
        .keywords(&["virtual_craft_bench", "whittling", "crystallisation", "abyssal_echoes"]),
        tips,
    ));

    let omen_flow = FlowBox::new();
    omen_flow.add_css_class("stage-flow");
    omen_flow.set_selection_mode(SelectionMode::None);
    omen_flow.set_row_spacing(4);
    omen_flow.set_column_spacing(4);
    omen_flow.set_min_children_per_line(1);
    omen_flow.set_max_children_per_line(6);

    type OmenCheckFn = fn(VirtualBenchOmens) -> bool;
    type BenchOmenSpec = (
        &'static str,
        &'static str,
        OmenCheckFn,
        &'static str,
        fn(&mut VirtualBenchOmens),
    );
    let omen_specs: [BenchOmenSpec; 6] = [
        (
            "Whittling",
            "Whittling",
            |o| o.whittling,
            "Forces Chaos Orb to remove the lowest required mod iLvl.",
            |o| o.whittling = !o.whittling,
        ),
        (
            "Sinistral",
            "Sinistral",
            |o| o.sinistral,
            "Restricts Exalt, Whittling Erasure, Annul, or Bone Necromancy to Prefixes.",
            |o| {
                o.sinistral = !o.sinistral;
                if o.sinistral {
                    o.dextral = false;
                }
            },
        ),
        (
            "Dextral",
            "Dextral",
            |o| o.dextral,
            "Restricts Exalt, Whittling Erasure, Annul, or Bone Necromancy to Suffixes.",
            |o| {
                o.dextral = !o.dextral;
                if o.dextral {
                    o.sinistral = false;
                }
            },
        ),
        (
            "2× Exalt",
            "Omen of Greater Exaltation",
            |o| o.greater_ex,
            "Makes your next Exalt, Greater Exalt, or Perfect Exalt add TWO modifiers instead of one (combines with Sinistral/Dextral).",
            |o| o.greater_ex = !o.greater_ex,
        ),
        (
            "Crystallise",
            "Crystallisation",
            |o| o.crystallisation,
            "Protects the opposite side when applying Perfect Essences from Pool & Essences.",
            |o| o.crystallisation = !o.crystallisation,
        ),
        (
            "Echoes",
            "Abyssal Echoes",
            |o| o.abyssal_echoes,
            "Enables 1-time Well of Souls reroll on Abyssal Bone unveils.",
            |o| o.abyssal_echoes = !o.abyssal_echoes,
        ),
    ];

    let mut omen_btns: Vec<(OmenCheckFn, Button)> = Vec::with_capacity(6);
    for (btn_lbl, full_name, is_active_fn, detail, _) in omen_specs {
        let active = is_active_fn(omens);
        let btn = Button::with_label(btn_lbl);
        btn.add_css_class("craft-omen-toggle");
        if active {
            btn.add_css_class("active");
        }
        {
            let st_c = Rc::clone(&craft_state);
            tips.attach_dynamic(&btn, move || {
                let cur = is_active_fn(st_c.try_borrow().ok()?.bench_omens);
                Some(explain_virtual_bench_omen(full_name, cur, detail))
            });
        }
        omen_flow.insert(&btn, -1);
        if let Some(fc) = btn.parent() {
            fc.set_focusable(false);
        }
        omen_btns.push((is_active_fn, btn));
    }
    right.append(&omen_flow);

    right.append(&craft_section_header(
        "CURRENCY BENCH",
        RichTooltip::new(
            "Simulated Currency Orbs",
            "control",
            "Click any orb to simulate it against the real PoE 2 1.0 modifier pool.",
        )
        .section(
            "Live Tracking",
            "◈ Tracks simulated currency spent\n✓ Every click supports **50-step Undo** and Reset on the [[virtual_craft_bench|Virtual Bench]]",
        )
        .keywords(&["virtual_craft_bench"]),
        tips,
    ));

    let grid = Grid::new();
    grid.set_column_homogeneous(true);
    grid.set_column_spacing(4);
    grid.set_row_spacing(4);

    let orb_list = [
        BenchOrbButton::Exalt,
        BenchOrbButton::GreaterExalt,
        BenchOrbButton::PerfectExalt,
        BenchOrbButton::Chaos,
        BenchOrbButton::GreaterChaos,
        BenchOrbButton::Annul,
        BenchOrbButton::Fracture,
        BenchOrbButton::Alchemy,
        BenchOrbButton::Regal,
        BenchOrbButton::Transmute,
        BenchOrbButton::Augment,
        BenchOrbButton::AbyssalBone,
    ];

    let mut orb_handles: Vec<BenchOrbHandle> = Vec::with_capacity(orb_list.len());
    let mut orb_buttons_built: Vec<(BenchOrbButton, Button)> = Vec::with_capacity(orb_list.len());

    for (i, orb) in orb_list.into_iter().enumerate() {
        let (_, short_lbl, _) = resolve_bench_orb_action(orb, omens, &bench_item);
        let cost_ex = bench_orb_display_cost_ex(
            orb,
            omens,
            &bench_item,
            pool_opt.as_deref(),
            econ_opt.as_deref(),
        );
        let btn = Button::new();
        let inner_box = GtkBox::new(Orientation::Vertical, 0);
        inner_box.set_halign(Align::Center);
        inner_box.set_valign(Align::Center);

        let name_l = Label::new(Some(short_lbl));
        name_l.add_css_class("craft-orb-name");
        name_l.set_halign(Align::Center);
        inner_box.append(&name_l);

        let price_l = Label::new(Some(&format_price_ex(cost_ex, div_rate)));
        price_l.add_css_class("craft-orb-price");
        price_l.set_halign(Align::Center);
        inner_box.append(&price_l);

        btn.set_child(Some(&inner_box));
        btn.add_css_class("craft-bench-orb");
        if let Some(fam) = bench_orb_family_class(orb) {
            btn.add_css_class(fam);
        }
        if bench_orb_is_ineligible(orb, &bench_item) {
            btn.add_css_class("orb-ineligible");
        }
        btn.set_sensitive(pool_opt.is_some());
        {
            let st_c = Rc::clone(&craft_state);
            tips.attach_dynamic(&btn, move || {
                let st = st_c.try_borrow().ok()?;
                let item = &st.bench.as_ref()?.item;
                let (_, lbl, det) = resolve_bench_orb_action(orb, st.bench_omens, item);
                let c_ex = bench_orb_display_cost_ex(
                    orb,
                    st.bench_omens,
                    item,
                    st.pool.as_deref(),
                    st.economy.as_deref(),
                );
                Some(explain_virtual_bench_orb(lbl, c_ex, det, div_rate))
            });
        }
        orb_handles.push(BenchOrbHandle {
            orb,
            btn: btn.downgrade(),
            name_l: name_l.downgrade(),
            price_l: price_l.downgrade(),
        });
        grid.attach(&btn, (i % 3) as i32, (i / 3) as i32, 1, 1);
        orb_buttons_built.push((orb, btn));
    }
    right.append(&grid);

    let status_box = GtkBox::new(Orientation::Vertical, 0);
    status_box.set_visible(false);
    right.append(&status_box);

    // Bench Log (newest first!)
    let log_hdr = craft_section_header(
        "BENCH LOG (0 STEPS)",
        RichTooltip::new(
            "Virtual Craft Step Log",
            "mechanic",
            "Newest-first log of every simulated orb, Omen, and mod change in this session.",
        )
        .section(
            "How To Use",
            "⚒ Review exact roll history and currency spent across your [[virtual_craft_bench|Virtual Bench]] session.",
        )
        .keywords(&["virtual_craft_bench"]),
        tips,
    );
    right.append(&log_hdr);

    let log_box = GtkBox::new(Orientation::Vertical, 2);
    right.append(&log_box);

    let handles = VirtualBenchHandles {
        sim_hdr: sim_hdr.downgrade(),
        undo_btn: undo_btn.downgrade(),
        reset_btn: reset_btn.downgrade(),
        pob_btn: pob_btn.downgrade(),
        kpi_container: kpi_container.downgrade(),
        mods_hdr: mods_hdr.downgrade(),
        sim_mods_box: sim_mods_box.downgrade(),
        picker_container: picker_container.downgrade(),
        add_toggle: add_toggle.downgrade(),
        live_foot: live_foot.downgrade(),
        status_box: status_box.downgrade(),
        log_hdr: log_hdr.downgrade(),
        log_box: log_box.downgrade(),
        orb_handles: orb_handles.clone(),
        tips: tips.clone(),
    };

    // Wire Omen toggles in-place (< 0.1 ms: flips .active + updates 12 orb labels/costs!)
    let weak_omens: Vec<(OmenCheckFn, glib::WeakRef<Button>)> = omen_btns
        .iter()
        .map(|(f, b)| (*f, b.downgrade()))
        .collect();
    for ((_, btn), (_, _, _, _, toggle_fn)) in omen_btns.into_iter().zip(omen_specs) {
        let st_c = Rc::clone(&craft_state);
        let om_w = weak_omens.clone();
        let orbs_c = orb_handles.clone();
        btn.connect_clicked(move |_| {
            let (new_omens, item_opt, pool_c, econ_c) = {
                let mut st = st_c.borrow_mut();
                toggle_fn(&mut st.bench_omens);
                (
                    st.bench_omens,
                    st.bench.as_ref().map(|b| b.item.clone()),
                    st.pool.clone(),
                    st.economy.clone(),
                )
            };
            for (chk_fn, bw) in &om_w {
                if let Some(b) = bw.upgrade() {
                    if chk_fn(new_omens) {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            }
            if let Some(item) = item_opt.as_ref() {
                refresh_bench_orb_buttons(
                    &orbs_c,
                    new_omens,
                    item,
                    pool_c.as_deref(),
                    econ_c.as_deref(),
                    div_rate,
                );
            }
        });
    }

    // Wire Undo / Reset / Add Mod / 12 Orb clicks to in-place partial updates!
    {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let h_c = handles.clone();
        undo_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                if let Some(ref mut b) = st.bench {
                    b.undo();
                }
                st.bench_status = None;
                st.cancel_bench_pob_eval();
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
    {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let h_c = handles.clone();
        reset_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                if let Some(ref mut b) = st.bench {
                    b.reset();
                }
                st.bench_status = None;
                st.cancel_bench_pob_eval();
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
    {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let h_c = handles.clone();
        add_toggle.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                st.bench_picker_open = !st.bench_picker_open;
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
    for (orb, btn) in orb_buttons_built {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let h_c = handles.clone();
        btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                let omens_now = st.bench_omens;
                let pool_c = st.pool.clone();
                let wt_c = st.weights.clone();
                let econ_c = st.economy.clone();
                if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                    let fallback_wt;
                    let wt_ref = match wt_c.as_deref() {
                        Some(w) => w,
                        None => {
                            fallback_wt = WeightTable::builtin_clean_room();
                            &fallback_wt
                        }
                    };
                    match apply_bench_orb_with_omens(b, orb, omens_now, p, wt_ref, econ_c.as_deref()) {
                        Ok(summary) => {
                            st.bench_status = Some((summary, false));
                            st.cancel_bench_pob_eval();
                        }
                        Err(err) => {
                            st.bench_status = Some((err.to_string(), true));
                        }
                    }
                }
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }

    // Initial populate of left dynamic area, status, log, and orb states
    refresh_virtual_bench_in_place(&handles, &craft_state, &report, div_rate);

    cols.append(&left);
    cols.append(&right);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}

// ═══════════════════════════════════════════════════════════════════════════
// Expanded Sub-Tab 3: Pool & Essences (100% width, KeyboardMode::OnDemand)
// ═══════════════════════════════════════════════════════════════════════════

struct PoolRowSlot {
    row: glib::WeakRef<GtkBox>,
    slot_l: glib::WeakRef<Label>,
    tier_l: glib::WeakRef<Label>,
    ilv_l: glib::WeakRef<Label>,
    stat_l: glib::WeakRef<Label>,
    blood_tag: glib::WeakRef<Label>,
    desec_tag: glib::WeakRef<Label>,
    plan_btn: glib::WeakRef<Button>,
    pool_index: Rc<CachedPoolIndex>,
    bound_index: Rc<Cell<Option<usize>>>,
}

impl PoolRowSlot {
    #[allow(clippy::too_many_arguments)]
    fn create(
        parent: &GtkBox,
        candidate_raw: &str,
        report: &Rc<DeterministicCraftReport>,
        pool_index: &Rc<CachedPoolIndex>,
        craft_state: &Rc<RefCell<CraftUiState>>,
        ui: &OverlayUi,
        tips: &TooltipManager,
    ) -> Self {
        let bound_index: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("craft-pool-row");

        let slot_l = Label::new(None);
        slot_l.add_css_class("affix-kind");
        slot_l.set_valign(Align::Center);
        row.append(&slot_l);

        let tier_l = Label::new(None);
        tier_l.add_css_class("craft-pool-tier");
        tier_l.set_xalign(0.0);
        tier_l.set_valign(Align::Center);
        row.append(&tier_l);

        let ilv_l = Label::new(None);
        ilv_l.add_css_class("craft-pool-ilvl");
        ilv_l.set_xalign(0.0);
        ilv_l.set_valign(Align::Center);
        row.append(&ilv_l);

        let stat_l = Label::new(None);
        stat_l.set_xalign(0.0);
        stat_l.set_hexpand(true);
        stat_l.set_wrap(true);
        stat_l.set_max_width_chars(68);
        stat_l.add_css_class("advice-text");
        row.append(&stat_l);

        let blood_tag = Label::new(Some("BLOOD"));
        blood_tag.add_css_class("craft-risk-tag");
        blood_tag.add_css_class("protect");
        blood_tag.set_margin_end(2);
        blood_tag.set_valign(Align::Center);
        blood_tag.set_visible(false);
        row.append(&blood_tag);

        let desec_tag = Label::new(Some("DESEC"));
        desec_tag.add_css_class("craft-risk-tag");
        desec_tag.add_css_class("locked");
        desec_tag.set_margin_end(2);
        desec_tag.set_valign(Align::Center);
        desec_tag.set_visible(false);
        row.append(&desec_tag);

        // 1-click [+Plan] button (lazily builds CraftTargetSpec ONLY on click; zero deep-clone!)
        let plan_btn = Button::with_label("+Plan");
        plan_btn.add_css_class("craft-mini-btn");
        plan_btn.set_valign(Align::Center);
        {
            let idx_c = Rc::clone(pool_index);
            let bound_c = Rc::clone(&bound_index);
            let rep_c = Rc::clone(report);
            let st_c = Rc::clone(craft_state);
            let ui_c = ui.clone();
            let pb_w = plan_btn.downgrade();
            plan_btn.connect_clicked(move |_| {
                let Some(entry_idx) = bound_c.get() else {
                    return;
                };
                let Some(indexed) = idx_c.all.get(entry_idx) else {
                    return;
                };
                let spec = pool_entry_to_target_spec(&indexed.entry, &rep_c, 2);
                let lbl = spec.label.clone();
                let res = st_c.borrow_mut().add_plan_target(spec);
                match res {
                    Ok(true) => {
                        if let Some(b) = pb_w.upgrade() {
                            b.set_label("✓ Plan");
                            b.add_css_class("active");
                        }
                        ui_c.show_status_toast(&format!("✓ Added {lbl} to Craft Plan"), false);
                    }
                    Ok(false) => {
                        ui_c.show_status_toast(&format!("{lbl} is already in Craft Plan"), false);
                    }
                    Err(e) => ui_c.show_status_toast(&e, true),
                }
            });
        }
        row.append(&plan_btn);

        // 1-click [+Sim] button (adds concrete mod to Virtual Bench)
        let sim_btn = Button::with_label("+Sim");
        sim_btn.add_css_class("craft-mini-btn");
        sim_btn.set_valign(Align::Center);
        {
            let idx_c = Rc::clone(pool_index);
            let bound_c = Rc::clone(&bound_index);
            let st_c = Rc::clone(craft_state);
            let rep_c = Rc::clone(report);
            let raw_c = candidate_raw.to_string();
            let ui_c = ui.clone();
            sim_btn.connect_clicked(move |_| {
                let Some(entry_idx) = bound_c.get() else {
                    return;
                };
                let Some(indexed) = idx_c.all.get(entry_idx) else {
                    return;
                };
                let mid = indexed.entry.best_mod_id.clone();
                let lbl = short_target_label(&indexed.entry.stat_line, &indexed.entry.group);
                let res_msg = {
                    let mut st = st_c.borrow_mut();
                    st.ensure_bench_initialized(&raw_c, &rep_c);
                    let pool_c = st.pool.clone();
                    if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                        match b.add_what_if_mod(&mid, 0.75, p) {
                            Ok(()) => {
                                st.bench_status = Some((format!("Added {lbl} (75% roll)"), false));
                                st.cancel_bench_pob_eval();
                                st.sub_tab = CraftSubTab::VirtualBench;
                                Ok(format!("✓ Added {lbl} to Virtual Bench"))
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    } else {
                        Err("Craft pool still loading.".to_string())
                    }
                };
                match res_msg {
                    Ok(m) => {
                        ui_c.show_status_toast(&m, false);
                        ui_c.rerender_craft_panel();
                    }
                    Err(e) => ui_c.show_status_toast(&e, true),
                }
            });
        }
        row.append(&sim_btn);

        {
            let idx_c = Rc::clone(pool_index);
            let bound_c = Rc::clone(&bound_index);
            tips.attach_dynamic(&row, move || {
                let entry_idx = bound_c.get()?;
                let item = idx_c.all.get(entry_idx)?;
                let e = &item.entry;
                Some(explain_pool_entry(
                    &item.clean_stat,
                    &e.group,
                    e.best_ilvl,
                    e.best_tier_rank,
                    e.total_tiers,
                    pool_kind_label(e.pool),
                    &e.mod_tags,
                    e.already_on_item_group,
                ))
            });
        }

        parent.append(&row);
        Self {
            row: row.downgrade(),
            slot_l: slot_l.downgrade(),
            tier_l: tier_l.downgrade(),
            ilv_l: ilv_l.downgrade(),
            stat_l: stat_l.downgrade(),
            blood_tag: blood_tag.downgrade(),
            desec_tag: desec_tag.downgrade(),
            plan_btn: plan_btn.downgrade(),
            pool_index: Rc::clone(pool_index),
            bound_index,
        }
    }

    fn bind(&self, entry_idx: usize, in_plan: bool) {
        self.bound_index.set(Some(entry_idx));
        let item = &self.pool_index.all[entry_idx];
        let entry = &item.entry;
        if let Some(row) = self.row.upgrade() {
            if entry.already_on_item_group {
                row.add_css_class("blocked");
            } else {
                row.remove_css_class("blocked");
            }
            row.set_visible(true);
        }
        if let Some(slot_l) = self.slot_l.upgrade() {
            let (slot_code, side_cls) = slot_short_code(entry.slot);
            if slot_l.text().as_str() != slot_code {
                slot_l.set_text(slot_code);
            }
            slot_l.remove_css_class("affix-pre");
            slot_l.remove_css_class("affix-suf");
            if let Some(c) = side_cls {
                slot_l.add_css_class(c);
            }
        }
        if let Some(tier_l) = self.tier_l.upgrade() {
            let tier_txt = if entry.best_tier_rank > 0 && entry.total_tiers > 0 {
                if entry.worst_tier_rank > entry.best_tier_rank {
                    format!(
                        "T{}-T{}/{}",
                        entry.best_tier_rank, entry.worst_tier_rank, entry.total_tiers
                    )
                } else {
                    format!("T{}/{}", entry.best_tier_rank, entry.total_tiers)
                }
            } else {
                format!("{}t", entry.rollable_tiers)
            };
            if tier_l.text().as_str() != tier_txt {
                tier_l.set_text(&tier_txt);
            }
        }
        if let Some(ilv_l) = self.ilv_l.upgrade() {
            let ilv_txt = if entry.min_ilvl < entry.best_ilvl {
                format!("iLv {}-{}", entry.min_ilvl, entry.best_ilvl)
            } else {
                format!("iLv {}", entry.best_ilvl)
            };
            if ilv_l.text().as_str() != ilv_txt {
                ilv_l.set_text(&ilv_txt);
            }
        }
        if let Some(stat_l) = self.stat_l.upgrade()
            && stat_l.text().as_str() != item.clean_stat
        {
            stat_l.set_text(&item.clean_stat);
        }
        if let Some(bt) = self.blood_tag.upgrade() {
            bt.set_visible(entry.pool == ModPoolKind::Bloodmarked);
        }
        if let Some(dt) = self.desec_tag.upgrade() {
            dt.set_visible(entry.pool == ModPoolKind::Veiled);
        }
        if let Some(pb) = self.plan_btn.upgrade() {
            let is_bloodmarked = entry.pool == ModPoolKind::Bloodmarked;
            let lbl = if is_bloodmarked {
                "Blood"
            } else if in_plan {
                "✓ Plan"
            } else {
                "+Plan"
            };
            if pb.label().as_deref() != Some(lbl) {
                pb.set_label(lbl);
            }
            pb.set_sensitive(!is_bloodmarked);
            if in_plan && !is_bloodmarked {
                pb.add_css_class("active");
            } else {
                pb.remove_css_class("active");
            }
        }
    }

    fn hide(&self) {
        self.bound_index.set(None);
        if let Some(row) = self.row.upgrade() {
            row.set_visible(false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_pool_and_essences_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    report: Rc<DeterministicCraftReport>,
    pool_index: Rc<CachedPoolIndex>,
    initial_filter: CraftPoolFilter,
    initial_query: &str,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let counts = pool_index.counts;
    let controls = GtkBox::new(Orientation::Horizontal, 4);
    controls.set_margin_top(2);
    controls.set_margin_bottom(2);

    let filter_specs = [
        (CraftPoolFilter::All, format!("All ({})", counts.all), counts.all),
        (CraftPoolFilter::Prefix, format!("Prefix ({})", counts.prefix), counts.prefix),
        (CraftPoolFilter::Suffix, format!("Suffix ({})", counts.suffix), counts.suffix),
        (
            CraftPoolFilter::Bloodmarked,
            format!("Blood ({})", counts.bloodmarked),
            counts.bloodmarked,
        ),
        (
            CraftPoolFilter::Desecrated,
            format!("Desec ({})", counts.desecrated),
            counts.desecrated,
        ),
        (
            CraftPoolFilter::Essences,
            format!("Essences ({})", counts.essences),
            counts.essences,
        ),
    ];

    let mut filter_btns: Vec<(CraftPoolFilter, usize, Button)> =
        Vec::with_capacity(filter_specs.len());
    for (fid, flbl, cnt) in filter_specs {
        let btn = Button::with_label(&flbl);
        btn.add_css_class("craft-filter-pill");
        if initial_filter == fid {
            btn.add_css_class("active");
        } else if cnt == 0 {
            btn.add_css_class("empty");
        }
        let tip_summary = match fid {
            CraftPoolFilter::All => "Shows all legal [[prefix|Prefix]], [[suffix|Suffix]], [[desecrated_mods|Desecrated]], and [[bloodmarked|Bloodmarked]] mod groups.",
            CraftPoolFilter::Prefix => "Filters the mod pool to rollable [[prefix|Prefix]] groups on this base.",
            CraftPoolFilter::Suffix => "Filters the mod pool to rollable [[suffix|Suffix]] groups on this base.",
            CraftPoolFilter::Bloodmarked => "Filters to PoE 2 1.0 [[bloodmarked|Bloodmarked]] suffix modifiers.",
            CraftPoolFilter::Desecrated => "Filters to [[desecrated_mods|Desecrated]] Well of Souls unveil modifiers.",
            CraftPoolFilter::Essences => "Lists guaranteed Essences for this base split by usable rarity.",
        };
        tips.attach(
            &btn,
            RichTooltip::new(flbl, "control", tip_summary)
                .section(
                    "Pool Actions",
                    "⚒ Click **[+Plan]** to target a mod, or **[+Sim]** to add it to the [[virtual_craft_bench|Virtual Bench]].",
                )
                .keywords(&["ilvl_breakpoints", "bloodmarked", "desecrated_mods", "crystallisation"]),
        );
        controls.append(&btn);
        filter_btns.push((fid, cnt, btn));
    }

    let search_entry = Entry::new();
    search_entry.add_css_class("filter-min-entry");
    search_entry.set_hexpand(true);
    search_entry.set_width_chars(16);
    gtk4::prelude::EntryExt::set_alignment(&search_entry, 0.0);
    search_entry.set_placeholder_text(Some("Filter mod, essence, or tag…"));
    if !initial_query.is_empty() {
        search_entry.set_text(initial_query);
    }
    tips.attach(
        &search_entry,
        RichTooltip::new(
            "Filter Legal Mod Pool & Essences",
            "control",
            "Type space-separated keywords to filter legal modifier groups and guaranteed Essences live.",
        )
        .section(
            "Examples",
            "• **life**, **fire res**, **speed**, **chaos**, **prefix**, **suffix**\n✦ Checks [[ilvl_breakpoints|iLvl unlocks]] and [[mod_tier|tier ranges]] for this exact base",
        )
        .keywords(&["ilvl_breakpoints", "mod_tier"]),
    );
    {
        let focus_ctrl = EventControllerFocus::new();
        let ui_f = ui.clone();
        focus_ctrl.connect_enter(move |_| {
            ui_f.ensure_keyboard_on_demand();
        });
        search_entry.add_controller(focus_ctrl);
    }
    controls.append(&search_entry);
    body.append(&controls);

    let count_lbl = Label::new(None);
    count_lbl.set_xalign(0.0);
    count_lbl.add_css_class("subtitle");
    body.append(&count_lbl);

    let list_box = GtkBox::new(Orientation::Vertical, 1);
    let pool_rows_box = GtkBox::new(Orientation::Vertical, 1);
    let empty_lbl = Label::new(Some(
        "No legal modifiers match the active filter and search query at this item's iLvl.",
    ));
    empty_lbl.set_xalign(0.0);
    empty_lbl.set_wrap(true);
    empty_lbl.add_css_class("subtitle");
    empty_lbl.set_visible(false);
    let essences_box = GtkBox::new(Orientation::Vertical, 1);
    essences_box.set_visible(false);

    list_box.append(&pool_rows_box);
    list_box.append(&empty_lbl);
    list_box.append(&essences_box);

    let pool_slots: Rc<RefCell<Vec<PoolRowSlot>>> = Rc::new(RefCell::new(Vec::new()));
    let raw_owned = candidate_raw.to_string();

    update_pool_or_essences_view(
        &pool_rows_box,
        &empty_lbl,
        &essences_box,
        &count_lbl,
        &pool_slots,
        &raw_owned,
        &report,
        &pool_index,
        initial_filter,
        initial_query,
        &craft_state,
        &ui,
        tips,
    );

    // Shared debounce handle cancelled on BOTH filter-pill click and new search typing!
    let debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    // Filter pills update ONLY reusable rows / essences in place (keeps Entry focus!)
    let weak_btns: Vec<(CraftPoolFilter, usize, glib::WeakRef<Button>)> = filter_btns
        .iter()
        .map(|(fid, cnt, b)| (*fid, *cnt, b.downgrade()))
        .collect();
    for (fid, _, btn) in filter_btns {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let idx_c = Rc::clone(&pool_index);
        let slots_c = Rc::clone(&pool_slots);
        let tips_c = tips.clone();
        let ui_c = ui.clone();
        let raw_c = raw_owned.clone();
        let pool_w = pool_rows_box.downgrade();
        let empty_w = empty_lbl.downgrade();
        let ess_w = essences_box.downgrade();
        let cnt_w = count_lbl.downgrade();
        let btns_w = weak_btns.clone();
        let deb_c = Rc::clone(&debounce_id);
        btn.connect_clicked(move |_| {
            if let Some(prev) = deb_c.borrow_mut().take() {
                prev.remove();
            }
            let query = {
                let mut st = st_c.borrow_mut();
                st.pool_filter = fid;
                st.search_query.clone()
            };
            for (other_id, other_cnt, bw) in &btns_w {
                if let Some(b) = bw.upgrade() {
                    if *other_id == fid {
                        b.add_css_class("active");
                        b.remove_css_class("empty");
                    } else {
                        b.remove_css_class("active");
                        if *other_cnt == 0 {
                            b.add_css_class("empty");
                        } else {
                            b.remove_css_class("empty");
                        }
                    }
                }
            }
            if let (Some(pb), Some(el), Some(eb), Some(cl)) = (
                pool_w.upgrade(),
                empty_w.upgrade(),
                ess_w.upgrade(),
                cnt_w.upgrade(),
            ) {
                update_pool_or_essences_view(
                    &pb, &el, &eb, &cl, &slots_c, &raw_c, &rep_c, &idx_c, fid, &query, &st_c,
                    &ui_c, &tips_c,
                );
            }
        });
    }

    // 120ms debounced live search reading LIVE `(pool_filter, search_query)` on fire!
    {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let idx_c = Rc::clone(&pool_index);
        let slots_c = Rc::clone(&pool_slots);
        let tips_c = tips.clone();
        let ui_c = ui;
        let raw_c = raw_owned;
        let pool_w = pool_rows_box.downgrade();
        let empty_w = empty_lbl.downgrade();
        let ess_w = essences_box.downgrade();
        let cnt_w = count_lbl.downgrade();
        let deb_c = Rc::clone(&debounce_id);
        search_entry.connect_changed(move |entry| {
            let q = entry.text().to_string();
            {
                st_c.borrow_mut().search_query = q;
            }
            if let Some(prev) = deb_c.borrow_mut().take() {
                prev.remove();
            }
            let rep_t = Rc::clone(&rep_c);
            let idx_t = Rc::clone(&idx_c);
            let slots_t = Rc::clone(&slots_c);
            let st_t = Rc::clone(&st_c);
            let tips_t = tips_c.clone();
            let ui_t = ui_c.clone();
            let raw_t = raw_c.clone();
            let pool_t = pool_w.clone();
            let empty_t = empty_w.clone();
            let ess_t = ess_w.clone();
            let cnt_t = cnt_w.clone();
            let deb_clear = Rc::clone(&deb_c);
            let id = glib::timeout_add_local_once(
                std::time::Duration::from_millis(120),
                move || {
                    *deb_clear.borrow_mut() = None;
                    let (live_filter, live_query) = {
                        let st = st_t.borrow();
                        (st.pool_filter, st.search_query.clone())
                    };
                    if let (Some(pb), Some(el), Some(eb), Some(cl)) = (
                        pool_t.upgrade(),
                        empty_t.upgrade(),
                        ess_t.upgrade(),
                        cnt_t.upgrade(),
                    ) {
                        update_pool_or_essences_view(
                            &pb,
                            &el,
                            &eb,
                            &cl,
                            &slots_t,
                            &raw_t,
                            &rep_t,
                            &idx_t,
                            live_filter,
                            &live_query,
                            &st_t,
                            &ui_t,
                            &tips_t,
                        );
                    }
                },
            );
            *deb_c.borrow_mut() = Some(id);
        });
    }

    wrap_craft_scroll_scaled(body, &list_box, (scroll_max_h - 86).max(200));
}

#[allow(clippy::too_many_arguments)]
fn update_pool_or_essences_view(
    pool_rows_box: &GtkBox,
    empty_lbl: &Label,
    essences_box: &GtkBox,
    count_lbl: &Label,
    pool_slots: &Rc<RefCell<Vec<PoolRowSlot>>>,
    candidate_raw: &str,
    report: &Rc<DeterministicCraftReport>,
    pool_index: &Rc<CachedPoolIndex>,
    filter: CraftPoolFilter,
    query: &str,
    craft_state: &Rc<RefCell<CraftUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) {
    // R14-15: Dismiss any open tooltip before rebinding/hiding pool rows or rebuilding Essences.
    tips.hide_all();

    if filter == CraftPoolFilter::Essences {
        pool_rows_box.set_visible(false);
        empty_lbl.set_visible(false);
        clear_box(essences_box);
        populate_essences_rows(
            essences_box,
            count_lbl,
            candidate_raw,
            report,
            query,
            craft_state,
            ui,
            tips,
        );
        essences_box.set_visible(true);
        return;
    }

    essences_box.set_visible(false);
    let matched_indices = pool_index.filter_indices(filter, query);
    let total = matched_indices.len();
    let shown = total.min(MAX_POOL_ROWS);

    if total == 0 {
        count_lbl.set_text("0 matching mod groups");
        pool_rows_box.set_visible(false);
        empty_lbl.set_visible(true);
        for slot in pool_slots.borrow().iter() {
            slot.hide();
        }
        return;
    }

    empty_lbl.set_visible(false);
    pool_rows_box.set_visible(true);

    if total > MAX_POOL_ROWS {
        count_lbl.set_text(&format!(
            "Showing {shown} of {total} legal mod groups at iLv {} (dimmed = already on item)",
            report.item.ilvl
        ));
    } else {
        count_lbl.set_text(&format!(
            "Showing {total} legal mod groups at iLv {} (dimmed = already on item)",
            report.item.ilvl
        ));
    }

    let existing_plan_keys: HashSet<(String, AffixSlot)> = craft_state
        .borrow()
        .selected_targets
        .iter()
        .map(|t| (t.group.to_ascii_lowercase(), t.affix_type))
        .collect();

    let mut slots = pool_slots.borrow_mut();
    while slots.len() < shown {
        slots.push(PoolRowSlot::create(
            pool_rows_box,
            candidate_raw,
            report,
            pool_index,
            craft_state,
            ui,
            tips,
        ));
    }

    for (i, &entry_idx) in matched_indices.iter().take(shown).enumerate() {
        let item = &pool_index.all[entry_idx];
        let in_plan =
            existing_plan_keys.contains(&(item.entry.group.to_ascii_lowercase(), item.entry.slot));
        slots[i].bind(entry_idx, in_plan);
    }
    for slot in slots.iter().skip(shown) {
        slot.hide();
    }
}

/// Resolves the Crystallisation removal side (`Some(Prefix)` = Sinistral, `Some(Suffix)` = Dextral)
/// from the Virtual Bench's active Omen toggles for a Perfect Essence click.
fn resolve_essence_crystallisation_side(
    omens: VirtualBenchOmens,
    essence_slot: AffixSlot,
) -> Option<AffixSlot> {
    if !omens.crystallisation {
        return None;
    }
    if omens.sinistral {
        Some(AffixSlot::Prefix)
    } else if omens.dextral {
        Some(AffixSlot::Suffix)
    } else {
        match essence_slot {
            AffixSlot::Prefix => Some(AffixSlot::Prefix),
            AffixSlot::Suffix => Some(AffixSlot::Suffix),
            AffixSlot::Unknown | AffixSlot::Corrupted => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_essences_rows(
    list_box: &GtkBox,
    count_lbl: &Label,
    candidate_raw: &str,
    report: &Rc<DeterministicCraftReport>,
    query: &str,
    craft_state: &Rc<RefCell<CraftUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) {
    // Quiet 1-line `.subtitle` explainer (NO heavy gold box!)
    count_lbl.set_text(
        "Magic to Rare (Lesser/Normal/Greater): +1 guaranteed mod, 0 random. Rare Only (Perfect/Corrupted): swaps 1 mod (pair with Crystallisation).",
    );

    let filtered: Vec<&EssenceGuaranteeView> = report
        .available_essences
        .iter()
        .filter(|e| matches_essence_query(e, query))
        .collect();
    if filtered.is_empty() {
        let empty = Label::new(Some("No Essences match this base and filter."));
        empty.set_xalign(0.0);
        empty.add_css_class("subtitle");
        list_box.append(&empty);
        return;
    }

    let mut usable: Vec<&EssenceGuaranteeView> = filtered
        .iter()
        .copied()
        .filter(|e| e.applies_to_current_rarity)
        .collect();
    let mut other: Vec<&EssenceGuaranteeView> = filtered
        .into_iter()
        .filter(|e| !e.applies_to_current_rarity)
        .collect();
    usable.sort_by(|a, b| a.essence_name.cmp(&b.essence_name));
    other.sort_by(|a, b| a.essence_name.cmp(&b.essence_name));

    for (heading, items) in [
        ("USABLE NOW (CURRENT RARITY)", usable),
        ("OTHER RARITY", other),
    ] {
        if items.is_empty() {
            continue;
        }
        list_box.append(&craft_section_header(
            &format!("{heading} ({})", items.len()),
            RichTooltip::new(
                heading,
                "mechanic",
                "Guaranteed Essence outcomes for this exact base from PoE 2 1.0 tables.",
            )
            .section(
                "Rarity Rules",
                "⚒ **Lesser / Normal / Greater**: upgrade [[magic_item|Magic]] to Rare (+1 guaranteed mod)\n⚠ **Perfect / Corrupted**: swap 1 mod on [[rare_item|Rare]] (pair with [[crystallisation|Crystallisation]])",
            )
            .keywords(&["crystallisation", "magic_item", "rare_item"]),
            tips,
        ));
        for ess in items {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("craft-ess-row");
            if !ess.applies_to_current_rarity {
                row.add_css_class("dim");
            }

            let (slot_code, side_cls) = slot_short_code(ess.mod_slot);
            let slot_l = Label::new(Some(slot_code));
            slot_l.add_css_class("affix-kind");
            if let Some(c) = side_cls {
                slot_l.add_css_class(c);
            }
            slot_l.set_valign(Align::Center);
            row.append(&slot_l);

            let name_l = Label::new(Some(&ess.essence_name));
            name_l.set_xalign(0.0);
            name_l.set_width_chars(24);
            name_l.set_ellipsize(EllipsizeMode::End);
            name_l.add_css_class("tbl-new");
            row.append(&name_l);

            let clean_ess_stat = clean_pool_stat_display(&ess.guaranteed_stat);
            let stat_l = Label::new(Some(&clean_ess_stat));
            stat_l.set_xalign(0.0);
            stat_l.set_hexpand(true);
            stat_l.set_ellipsize(EllipsizeMode::End);
            stat_l.set_max_width_chars(38);
            stat_l.add_css_class("advice-text");
            row.append(&stat_l);

            let tier_lbl = essence_tier_label(ess.tier);
            let tag_l = Label::new(Some(tier_lbl));
            tag_l.add_css_class("subtitle");
            tag_l.set_valign(Align::Center);
            row.append(&tag_l);

            if let Some(first_mid) = ess.mod_ids.first() {
                let sim_btn = Button::with_label("+Sim");
                sim_btn.add_css_class("craft-mini-btn");
                sim_btn.set_valign(Align::Center);
                let mid = first_mid.clone();
                let ename = ess.essence_name.clone();
                let etier = ess.tier;
                let eslot = ess.mod_slot;
                let st_c = Rc::clone(craft_state);
                let rep_c = Rc::clone(report);
                let raw_c = candidate_raw.to_string();
                let ui_c = ui.clone();
                sim_btn.connect_clicked(move |_| {
                    let res_msg = {
                        let mut st = st_c.borrow_mut();
                        st.ensure_bench_initialized(&raw_c, &rep_c);
                        let omens = st.bench_omens;
                        let pool_c = st.pool.clone();
                        let wt_c = st.weights.clone();
                        let econ_c = st.economy.clone();
                        if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                            let matched_action = if etier.is_rare_only()
                                && b.item.rarity == ItemRarity::Rare
                            {
                                let crystallisation =
                                    resolve_essence_crystallisation_side(omens, eslot);
                                Some(CraftPlanAction::PerfectEssence {
                                    essence_id: ename.clone(),
                                    target_idx: 0,
                                    crystallisation,
                                })
                            } else if etier.is_magic_only() && b.item.rarity == ItemRarity::Magic {
                                Some(CraftPlanAction::EssenceMagic {
                                    essence_id: ename.clone(),
                                    target_idx: 0,
                                })
                            } else {
                                None
                            };

                            if let Some(action) = matched_action {
                                let fallback_wt;
                                let wt_ref = match wt_c.as_deref() {
                                    Some(w) => w,
                                    None => {
                                        fallback_wt = WeightTable::builtin_clean_room();
                                        &fallback_wt
                                    }
                                };
                                match b.apply_action(&action, p, wt_ref, econ_c.as_deref()) {
                                    Ok(res) => {
                                        let msg = format!("✓ {}", res.summary);
                                        st.bench_status = Some((res.summary, false));
                                        st.cancel_bench_pob_eval();
                                        st.sub_tab = CraftSubTab::VirtualBench;
                                        Ok(msg)
                                    }
                                    Err(e) => Err(e.to_string()),
                                }
                            } else {
                                match b.add_what_if_mod(&mid, 0.75, p) {
                                    Ok(()) => {
                                        st.bench_status =
                                            Some((format!("Simulated {ename}"), false));
                                        st.cancel_bench_pob_eval();
                                        st.sub_tab = CraftSubTab::VirtualBench;
                                        Ok(format!("✓ Added {ename} mod to Virtual Bench"))
                                    }
                                    Err(e) => Err(e.to_string()),
                                }
                            }
                        } else {
                            Err("Craft pool still loading.".to_string())
                        }
                    };
                    match res_msg {
                        Ok(m) => {
                            ui_c.show_status_toast(&m, false);
                            ui_c.rerender_craft_panel();
                        }
                        Err(e) => ui_c.show_status_toast(&e, true),
                    }
                });
                row.append(&sim_btn);
            }

            let e_name = ess.essence_name.clone();
            let e_stat = clean_ess_stat;
            let e_note = ess.note.clone();
            let applies = ess.applies_to_current_rarity;
            tips.attach_dynamic(&row, move || {
                Some(explain_essence_guarantee(
                    &e_name, tier_lbl, &e_stat, applies, &e_note,
                ))
            });
            list_box.append(&row);
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Expanded Sub-Tab 4: Wallet (38% Left / 62% Right, KeyboardMode::None)
// ═══════════════════════════════════════════════════════════════════════════

fn wallet_mode_tip_key(mode: BudgetMode) -> &'static str {
    match mode {
        BudgetMode::TradeLiquid => "liquid",
        BudgetMode::SsfOwnedOnly => "owned",
    }
}

fn wallet_valuation_tip_key(val: WalletValuationMode) -> &'static str {
    match val {
        WalletValuationMode::OpportunityCost => "market",
        WalletValuationMode::OwnedFree => "sunk",
    }
}

pub(crate) fn budget_preset_matches(active: Option<f64>, preset: Option<f64>) -> bool {
    let norm = |v: Option<f64>| v.filter(|x| x.is_finite() && *x > 0.0);
    match (norm(active), norm(preset)) {
        (None, None) => true,
        (Some(a), Some(b)) => (a - b).abs() <= 1.5,
        _ => false,
    }
}

pub(crate) fn format_wallet_currency_name(canon_lower: &str) -> String {
    canon_lower
        .split_whitespace()
        .enumerate()
        .map(|(i, word)| {
            if i > 0 && matches!(word, "of" | "the" | "and" | "to") {
                word.to_string()
            } else {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn wallet_currency_importance(canon_lower: &str) -> u8 {
    if canon_lower.contains("mirror")
        || canon_lower.contains("fracturing")
        || canon_lower.contains("divine")
        || canon_lower.contains("whittling")
        || canon_lower.contains("perfect ")
        || canon_lower.contains("ancient ")
        || canon_lower.contains("concentrated liquid")
        || canon_lower.starts_with("omen of sinistral")
        || canon_lower.starts_with("omen of dextral")
        || canon_lower.starts_with("omen of greater")
        || canon_lower.starts_with("omen of abyssal")
    {
        0
    } else if canon_lower.contains("greater ")
        || canon_lower.contains("annulment")
        || canon_lower.contains("chaos orb")
        || canon_lower.contains("preserved ")
        || canon_lower.starts_with("omen of ")
        || canon_lower.contains("liquid ")
        || canon_lower.starts_with("distilled ")
    {
        1
    } else {
        2
    }
}

/// Sorts owned wallet stacks by crafting tier importance, then count descending, then name.
pub(crate) fn sort_wallet_stacks(wallet: &WalletState) -> Vec<(String, String, u32)> {
    let mut rows: Vec<(String, String, u32)> = wallet
        .owned
        .iter()
        .filter(|(_, qty)| **qty > 0)
        .map(|(canon, &qty)| (canon.clone(), format_wallet_currency_name(canon), qty))
        .collect();
    rows.sort_by(|a, b| {
        wallet_currency_importance(&a.0)
            .cmp(&wallet_currency_importance(&b.0))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    rows
}

#[derive(Clone)]
struct WalletHeaderHandles {
    policy_prefix: String,
    cap_sub: glib::WeakRef<Label>,
    stacks_hdr: glib::WeakRef<Label>,
    wallet_tab_btn: Option<glib::WeakRef<Button>>,
}

impl WalletHeaderHandles {
    fn sync_tracked_count(&self, count: usize) {
        if let Some(cs) = self.cap_sub.upgrade() {
            cs.set_text(&format!("{} · {count} tracked stacks", self.policy_prefix));
        }
        if let Some(sh) = self.stacks_hdr.upgrade() {
            sh.set_text(&format!("STASH STACKS ({count})"));
        }
        if let Some(tb) = self.wallet_tab_btn.as_ref().and_then(|w| w.upgrade()) {
            tb.set_label(&format!("Wallet ({count})"));
        }
    }
}

fn format_wallet_policy_prefix(wallet: &WalletState, div_rate: f64) -> String {
    if wallet.mode == BudgetMode::SsfOwnedOnly {
        "Mode: SSF Owned Only".to_string()
    } else {
        let budget_lbl = match wallet.budget_ex {
            Some(b) if b.is_finite() && b > 0.0 => format_price_ex(b, div_rate),
            _ => "Uncapped".to_string(),
        };
        format!("Cap: {budget_lbl}")
    }
}

/// Starter currencies shown when the Wallet has 0 tracked stacks and no active plan needs,
/// preventing an empty right-column void and allowing 1-click `+1` tracking.
const WALLET_STARTER_ORBS: [&str; 6] = [
    "Exalted Orb",
    "Chaos Orb",
    "Divine Orb",
    "Omen of Whittling",
    "Fracturing Orb",
    "Greater Exalted Orb",
];

/// Sub-tab 4: 38/62 Split Crafting Wallet (de-boxed Policy & Budget Left, Stash Stacks + Plan
/// `Need ~N` badges Right). Zero text inputs — strictly `KeyboardMode::None` on Wayland!
#[allow(clippy::too_many_arguments)]
fn build_wallet_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    wallet: &WalletState,
    divine_ex_rate: f64,
    craft_state: Rc<RefCell<CraftUiState>>,
    wallet_tab_btn_weak: Option<glib::WeakRef<Button>>,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let div_rate = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };
    let owned_count = wallet.owned.values().filter(|&&q| q > 0).count();

    // Extract expected material needs from active solved plan's 10k MC summary (if any)
    let mut plan_needs: HashMap<String, f64> = HashMap::new();
    if let Some(plan) = craft_state.borrow().plan_report_for(candidate_raw)
        && let Some(ref mc) = plan.mc_summary
    {
        for (mat, avg) in &mc.avg_currency_used {
            if avg.is_finite() && *avg >= 0.05 {
                plan_needs.insert(canonicalize_currency_name(mat), *avg);
            }
        }
    }

    let cols = GtkBox::new(Orientation::Horizontal, 10);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(false);

    // ── Left Column (~38%): De-boxed Policy & Budget Controls ──
    let left = GtkBox::new(Orientation::Vertical, 5);
    left.set_size_request(285, -1);

    let policy_prefix = format_wallet_policy_prefix(wallet, div_rate);
    let league_lbl = if wallet.league.is_empty() {
        "Standard"
    } else {
        wallet.league.as_str()
    };
    left.append(&craft_section_header(
        &format!("WALLET POLICY · {}", league_lbl.to_uppercase()),
        explain_wallet_mode(
            wallet_mode_tip_key(wallet.mode),
            wallet_valuation_tip_key(wallet.valuation),
            wallet.budget_ex,
            owned_count,
        ),
        tips,
    ));

    let cap_sub = Label::new(Some(&format!("{policy_prefix} · {owned_count} tracked stacks")));
    cap_sub.set_xalign(0.0);
    cap_sub.add_css_class("subtitle");
    left.append(&cap_sub);

    // Mode pills
    let ml = Label::new(Some("MODE"));
    ml.set_xalign(0.0);
    ml.add_css_class("tbl-hdr");
    left.append(&ml);

    let mode_row = GtkBox::new(Orientation::Horizontal, 4);
    for (target_mode, label) in [
        (BudgetMode::TradeLiquid, "Trade Liquid"),
        (BudgetMode::SsfOwnedOnly, "SSF Owned Only"),
    ] {
        let btn = Button::with_label(label);
        btn.add_css_class("wallet-pill");
        if wallet.mode == target_mode {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            explain_wallet_mode(
                wallet_mode_tip_key(target_mode),
                wallet_valuation_tip_key(wallet.valuation),
                wallet.budget_ex,
                owned_count,
            ),
        );
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.request_set_wallet_mode(target_mode));
        mode_row.append(&btn);
    }
    left.append(&mode_row);

    // Valuation pills
    let vl = Label::new(Some("VALUATION"));
    vl.set_xalign(0.0);
    vl.add_css_class("tbl-hdr");
    vl.set_margin_top(2);
    left.append(&vl);

    let val_row = GtkBox::new(Orientation::Horizontal, 4);
    for (target_val, label) in [
        (WalletValuationMode::OpportunityCost, "Opportunity Cost"),
        (WalletValuationMode::OwnedFree, "Owned = Free"),
    ] {
        let btn = Button::with_label(label);
        btn.add_css_class("wallet-pill");
        if wallet.valuation == target_val {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            explain_wallet_mode(
                wallet_mode_tip_key(wallet.mode),
                wallet_valuation_tip_key(target_val),
                wallet.budget_ex,
                owned_count,
            ),
        );
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.request_set_wallet_valuation(target_val));
        val_row.append(&btn);
    }
    left.append(&val_row);

    // Budget presets (Trade Liquid) in balanced 3x2 homogeneous Grid
    if wallet.mode == BudgetMode::TradeLiquid {
        let bl = Label::new(Some("BUDGET CAP"));
        bl.set_xalign(0.0);
        bl.add_css_class("tbl-hdr");
        bl.set_margin_top(2);
        left.append(&bl);

        let presets = WalletState::budget_presets(div_rate);
        let bgrid = Grid::new();
        bgrid.set_column_homogeneous(true);
        bgrid.set_column_spacing(4);
        bgrid.set_row_spacing(4);

        for (i, (label, preset_ex)) in presets.into_iter().enumerate() {
            let btn = Button::with_label(label);
            btn.add_css_class("wallet-pill");
            if budget_preset_matches(wallet.budget_ex, preset_ex) {
                btn.add_css_class("active");
            }
            tips.attach(
                &btn,
                explain_wallet_mode(
                    wallet_mode_tip_key(wallet.mode),
                    wallet_valuation_tip_key(wallet.valuation),
                    preset_ex,
                    owned_count,
                ),
            );
            let ui_c = ui.clone();
            btn.connect_clicked(move |_| ui_c.request_set_wallet_budget(preset_ex));
            bgrid.attach(&btn, (i % 3) as i32, (i / 3) as i32, 1, 1);
        }
        left.append(&bgrid);
    }

    let sync_hint = Label::new(Some(
        "Auto-syncs stacks on Ctrl+C from your PoE 2 stash.",
    ));
    sync_hint.set_xalign(0.0);
    sync_hint.set_wrap(true);
    sync_hint.set_max_width_chars(34);
    sync_hint.add_css_class("subtitle");
    sync_hint.set_margin_top(4);
    left.append(&sync_hint);

    // ── Right Column (~62%): Compact Stash Stacks + `Need ~N` Plan Badges ──
    let right = GtkBox::new(Orientation::Vertical, 3);
    right.add_css_class("craft-col-right");
    right.set_hexpand(true);

    let stacks_hdr = craft_section_header(
        &format!("STASH STACKS ({owned_count})"),
        explain_wallet_mode(
            wallet_mode_tip_key(wallet.mode),
            wallet_valuation_tip_key(wallet.valuation),
            wallet.budget_ex,
            owned_count,
        ),
        tips,
    );
    right.append(&stacks_hdr);

    let hdr_handles = WalletHeaderHandles {
        policy_prefix,
        cap_sub: cap_sub.downgrade(),
        stacks_hdr: stacks_hdr.downgrade(),
        wallet_tab_btn: wallet_tab_btn_weak,
    };

    let stacks = sort_wallet_stacks(wallet);
    let list = GtkBox::new(Orientation::Vertical, 2);
    if stacks.is_empty() && plan_needs.is_empty() {
        let hint = Label::new(Some(
            "Hover any currency in stash + Ctrl+C to sync, or tap +1 below:",
        ));
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        hint.add_css_class("subtitle");
        right.append(&hint);

        for name in WALLET_STARTER_ORBS {
            build_wallet_stack_row(&list, name, 0, None, hdr_handles.clone(), ui.clone(), tips);
        }
    } else {
        let mut shown_canons: HashSet<String> = HashSet::new();

        for (canon, display, qty) in stacks {
            shown_canons.insert(canon.clone());
            let need = plan_needs.get(&canon).copied();
            build_wallet_stack_row(&list, &display, qty, need, hdr_handles.clone(), ui.clone(), tips);
        }
        // Also surface any plan-needed material with 0 owned so player sees missing mats immediately!
        let mut missing_needs: Vec<(String, f64)> = plan_needs
            .into_iter()
            .filter(|(c, _)| !shown_canons.contains(c))
            .collect();
        missing_needs.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (canon, need) in missing_needs {
            let display = format_wallet_currency_name(&canon);
            build_wallet_stack_row(
                &list,
                &display,
                0,
                Some(need),
                hdr_handles.clone(),
                ui.clone(),
                tips,
            );
        }
    }
    right.append(&list);

    cols.append(&left);
    cols.append(&right);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}

#[allow(clippy::too_many_arguments)]
fn build_wallet_stack_row(
    list: &GtkBox,
    display: &str,
    qty: u32,
    need: Option<f64>,
    hdr_handles: WalletHeaderHandles,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let row = GtkBox::new(Orientation::Horizontal, 5);
    row.add_css_class("craft-pool-row");

    let name_l = Label::new(Some(display));
    name_l.set_xalign(0.0);
    name_l.set_hexpand(true);
    name_l.set_ellipsize(EllipsizeMode::End);
    name_l.set_max_width_chars(34);
    name_l.add_css_class("advice-text");
    row.append(&name_l);

    let need_l_weak = if let Some(n) = need {
        let need_txt = if n >= 10.0 {
            format!("Need ~{:.0}", n.round())
        } else {
            format!("Need ~{n:.1}")
        };
        let need_l = Label::new(Some(&need_txt));
        need_l.add_css_class("craft-risk-tag");
        need_l.add_css_class(if (qty as f64) >= n { "safe" } else { "warn" });
        need_l.set_valign(Align::Center);
        row.append(&need_l);
        Some(need_l.downgrade())
    } else {
        None
    };

    let live_qty = Rc::new(std::cell::Cell::new(qty));
    let qty_l = Label::new(Some(&format!("×{qty}")));
    qty_l.add_css_class("wallet-owned-tag");
    if qty == 0 {
        qty_l.add_css_class("zero");
    }
    qty_l.set_valign(Align::Center);
    row.append(&qty_l);

    {
        let disp_owned = display.to_string();
        let qty_c = Rc::clone(&live_qty);
        tips.attach_dynamic(&row, move || {
            let cur_q = qty_c.get();
            Some(
                RichTooltip::new(
                    format!("{disp_owned} (×{cur_q})"),
                    "mechanic",
                    "Tracked in your [[craft_wallet|Crafting Wallet]] for budget and SSF craft planning.",
                )
                .section(
                    "Quick Sync",
                    format!(
                        "✓ Press **Ctrl+C** on your **{disp_owned}** stack in stash to auto-refresh\n⚒ Use **−1 / +1** buttons to update stock mid-craft"
                    ),
                )
                .keywords(&["craft_wallet"]),
            )
        });
    }

    let minus_btn = Button::with_label("−1");
    minus_btn.add_css_class("craft-mini-btn");
    minus_btn.set_valign(Align::Center);
    minus_btn.set_sensitive(qty > 0);
    row.append(&minus_btn);

    let plus_btn = Button::with_label("+1");
    plus_btn.add_css_class("craft-mini-btn");
    plus_btn.set_valign(Align::Center);
    row.append(&plus_btn);

    let apply_delta_ui = |delta: i32,
                          ui_c: &OverlayUi,
                          nm: &str,
                          live_qty: &std::cell::Cell<u32>,
                          qty_w: &glib::WeakRef<Label>,
                          minus_w: &glib::WeakRef<Button>,
                          need_w: Option<&glib::WeakRef<Label>>,
                          need_val: Option<f64>,
                          hdr: &WalletHeaderHandles| {
        let (new_q, tracked_cnt) = ui_c.request_adjust_wallet_stack_in_place(nm.to_string(), delta);
        live_qty.set(new_q);
        if let Some(ql) = qty_w.upgrade() {
            ql.set_text(&format!("×{new_q}"));
            if new_q == 0 {
                ql.add_css_class("zero");
            } else {
                ql.remove_css_class("zero");
            }
        }
        if let Some(mb) = minus_w.upgrade() {
            mb.set_sensitive(new_q > 0);
        }
        if let (Some(nl), Some(n)) = (need_w.and_then(|w| w.upgrade()), need_val) {
            nl.remove_css_class("safe");
            nl.remove_css_class("warn");
            nl.add_css_class(if (new_q as f64) >= n { "safe" } else { "warn" });
        }
        hdr.sync_tracked_count(tracked_cnt);
    };

    {
        let ui_c = ui.clone();
        let nm = display.to_string();
        let lq = Rc::clone(&live_qty);
        let qw = qty_l.downgrade();
        let mw = minus_btn.downgrade();
        let nw = need_l_weak.clone();
        let hh = hdr_handles.clone();
        minus_btn.connect_clicked(move |_| {
            apply_delta_ui(-1, &ui_c, &nm, &lq, &qw, &mw, nw.as_ref(), need, &hh);
        });
    }
    {
        let ui_c = ui;
        let nm = display.to_string();
        let lq = Rc::clone(&live_qty);
        let qw = qty_l.downgrade();
        let mw = minus_btn.downgrade();
        let nw = need_l_weak;
        let hh = hdr_handles;
        plus_btn.connect_clicked(move |_| {
            apply_delta_ui(1, &ui_c, &nm, &lq, &qw, &mw, nw.as_ref(), need, &hh);
        });
    }

    list.append(&row);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::craft::FractureOutcome;
    use crate::types::BaseCraftHint;

    fn mk_mod(
        index: usize,
        slot: AffixSlot,
        line: &str,
        tier_ilvl: Option<u8>,
        is_fractured: bool,
    ) -> ResolvedCraftMod {
        ResolvedCraftMod {
            index,
            mod_id: None,
            group: format!("G{index}"),
            slot,
            affix_name: None,
            tier_rank: Some(2),
            tier_ilvl,
            is_fractured,
            is_desecrated: false,
            is_unrevealed_desecrated: false,
            is_bloodmarked: false,
            grants_skill: false,
            mod_tags: Vec::new(),
            added_tags: Vec::new(),
            line: line.to_string(),
        }
    }

    fn mk_report(mods: Vec<ResolvedCraftMod>, risks: Vec<ModRemovalDelta>) -> DeterministicCraftReport {
        let item = CraftItemState {
            item_class: "Boots".to_string(),
            item_type: "Boots".to_string(),
            rarity: ItemRarity::Rare,
            item_name: "Storm Stride".to_string(),
            base_name: "Satin Slippers".to_string(),
            ilvl: 82,
            drop_tier: None,
            unidentified: false,
            max_prefixes: 3,
            max_suffixes: 3,
            rare_max_prefixes: 3,
            rare_max_suffixes: 3,
            open_prefixes: 1,
            open_suffixes: 1,
            quality: 20,
            max_quality: 20,
            catalyst_kind: None,
            sockets: 1,
            max_sockets: 1,
            filled_rune_sockets: 1,
            empty_sockets: 0,
            runes: vec!["+12% Fire Res".to_string()],
            anoint: None,
            corrupted: false,
            mirrored: false,
            sanctified: false,
            runeforged: false,
            is_exceptional: false,
            is_advanced_copy: true,
            implicit_lines: Vec::new(),
            enchant_lines: Vec::new(),
            explicit_mods: mods,
            effective_tags: std::collections::HashSet::new(),
            hybrid_ambiguous: false,
            hybrid_warning: None,
            hybrid_min_possible_ilvl: None,
            hybrid_ambiguous_slot: None,
        };
        let whittling = item.whittling_target();
        DeterministicCraftReport {
            item,
            craftable: true,
            status_label: "Craftable (1/3P · 1/3S open)".to_string(),
            whittling,
            whittling_sinistral: None,
            whittling_dextral: None,
            fracture: FractureOutcome {
                eligible: true,
                ineligible_reason: None,
                total_explicit_mods: 4,
                fracturable_mod_indices: vec![0, 1, 2, 3],
                per_mod_probability: 0.25,
                uses_unrevealed_desecrated_trick: false,
                summary: "1 in 4".to_string(),
            },
            safety_warnings: Vec::new(),
            pre_lock_checklist: Vec::new(),
            base_hint: BaseCraftHint::default(),
            available_essences: Vec::new(),
            prefix_pool: Vec::new(),
            suffix_pool: Vec::new(),
            bloodmarked_pool: Vec::new(),
            mod_removal_risks: risks,
            next_moves: Vec::new(),
            weight_provenance: crate::craft::WeightProvenance::Deterministic,
            profit_report: Default::default(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_pool_entry(
        mod_id: &str,
        pool: ModPoolKind,
        slot: AffixSlot,
        group: &str,
        stat: &str,
        ilvl: u8,
        rank: u8,
        total: u8,
        tags: &[&str],
        already_on: bool,
    ) -> PoolEntryView {
        PoolEntryView {
            mod_id: mod_id.to_string(),
            pool,
            slot,
            affix_name: mod_id.to_string(),
            group: group.to_string(),
            stat_line: stat.to_string(),
            required_ilvl: ilvl,
            tier_rank: rank,
            total_tiers: total,
            mod_tags: tags.iter().map(|s| (*s).to_string()).collect(),
            added_tags: Vec::new(),
            trade_hashes: vec![3299347043],
            already_on_item_group: already_on,
        }
    }

    #[test]
    fn mod_risk_ladder_sorts_safest_to_costliest_and_avoids_warning_glyph_and_uncap_duplication() {
        let mods = vec![
            mk_mod(0, AffixSlot::Prefix, "+120 to maximum Life", Some(75), true),
            mk_mod(1, AffixSlot::Suffix, "+42% to Fire Resistance", Some(72), false),
            mk_mod(2, AffixSlot::Prefix, "35% increased Movement Speed", Some(82), false),
            mk_mod(3, AffixSlot::Suffix, "+10% Light Radius", Some(12), false),
            mk_mod(4, AffixSlot::Prefix, "+25 to Energy Shield", Some(35), false),
        ];
        let risks = vec![
            ModRemovalDelta {
                mod_index: 0,
                mod_line: "+120 to maximum Life".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -18.0,
                max_hit_delta: -600.0,
                res_uncapped: Vec::new(),
            },
            ModRemovalDelta {
                mod_index: 1,
                mod_line: "+42% to Fire Resistance".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -12.0,
                max_hit_delta: -500.0,
                res_uncapped: vec!["Fire".to_string()],
            },
            ModRemovalDelta {
                mod_index: 2,
                mod_line: "35% increased Movement Speed".to_string(),
                dps_delta_pct: -24.5,
                ehp_delta_pct: 0.0,
                max_hit_delta: 0.0,
                res_uncapped: Vec::new(),
            },
            ModRemovalDelta {
                mod_index: 3,
                mod_line: "+10% Light Radius".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: 0.0,
                max_hit_delta: 0.0,
                res_uncapped: Vec::new(),
            },
            ModRemovalDelta {
                mod_index: 4,
                mod_line: "+25 to Energy Shield".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -3.2,
                max_hit_delta: -80.0,
                res_uncapped: Vec::new(),
            },
        ];

        let report = mk_report(mods, risks);
        let ranked = rank_mod_risks(&report);

        let order: Vec<usize> = ranked.iter().map(|r| r.mod_index).collect();
        assert_eq!(order, vec![3, 4, 2, 1, 0]);
        assert_eq!(ranked[0].role_label, "Whittle");
        assert_eq!(ranked[0].row_risk_css, "risk-whittle");
        assert_eq!(ranked[1].role_label, "Caution");
        assert_eq!(ranked[1].row_risk_css, "risk-caution");
        assert_eq!(ranked[2].role_label, "★ Keep");
        assert_eq!(ranked[2].row_risk_css, "risk-protect");
        // Fire Res delta already prints "Uncaps Fire", so flag must be "★ Keep" (NOT "Uncaps Res"!)
        assert_eq!(ranked[3].role_label, "★ Keep");
        assert!(!ranked[3].role_label.contains("Uncaps"));
        assert_eq!(ranked[4].role_label, "Locked");
        assert_eq!(ranked[4].row_risk_css, "risk-locked");
        assert!(ranked.iter().all(|r| !r.role_label.contains('⚠')));
    }

    #[test]
    fn pool_grouping_filtering_and_multi_term_search_work() {
        let mut rep = mk_report(Vec::new(), Vec::new());
        rep.prefix_pool = vec![
            mk_pool_entry(
                "Life1",
                ModPoolKind::Item,
                AffixSlot::Prefix,
                "IncreasedLife",
                "+(100-119) to maximum Life",
                75,
                1,
                8,
                &["resource", "life"],
                true,
            ),
            mk_pool_entry(
                "Life2",
                ModPoolKind::Item,
                AffixSlot::Prefix,
                "IncreasedLife",
                "+(80-99) to maximum Life",
                64,
                2,
                8,
                &["resource", "life"],
                true,
            ),
            mk_pool_entry(
                "MoveSpd1",
                ModPoolKind::Item,
                AffixSlot::Prefix,
                "MovementVelocity",
                "35% increased Movement Speed",
                82,
                1,
                7,
                &["speed"],
                false,
            ),
            mk_pool_entry(
                "DesecLife",
                ModPoolKind::Veiled,
                AffixSlot::Prefix,
                "AbyssLife",
                "+(60-75) to maximum Life / +(10-15)% Chaos Resistance",
                78,
                1,
                2,
                &["life", "chaos"],
                false,
            ),
        ];
        rep.suffix_pool = vec![mk_pool_entry(
            "FireRes1",
            ModPoolKind::Item,
            AffixSlot::Suffix,
            "FireResistance",
            "+(41-45)% to Fire Resistance",
            72,
            1,
            8,
            &["elemental", "fire", "resistance"],
            false,
        )];
        rep.bloodmarked_pool = vec![mk_pool_entry(
            "BloodSkill1",
            ModPoolKind::Bloodmarked,
            AffixSlot::Suffix,
            "BloodOffering",
            "Grants Skill: Level 18 Blood Offering",
            78,
            1,
            1,
            &["blood"],
            false,
        )];

        let counts = compute_pool_counts(&rep);
        assert_eq!(counts.prefix, 3);
        assert_eq!(counts.suffix, 1);
        assert_eq!(counts.bloodmarked, 1);
        assert_eq!(counts.desecrated, 1);
        assert_eq!(counts.all, 5);

        let pre = filter_grouped_pool(&rep, CraftPoolFilter::Prefix, "");
        assert_eq!(pre.len(), 3);
        assert_eq!(pre[0].group, "MovementVelocity");
        assert_eq!(pre[1].group, "AbyssLife");
        assert_eq!(pre[2].group, "IncreasedLife");
        assert!(pre[2].already_on_item_group);

        let fire_res = filter_grouped_pool(&rep, CraftPoolFilter::All, "FIRE resistance");
        assert_eq!(fire_res.len(), 1);
        assert_eq!(fire_res[0].group, "FireResistance");

        let blood = filter_grouped_pool(&rep, CraftPoolFilter::Bloodmarked, "offering");
        assert_eq!(blood.len(), 1);
        assert_eq!(blood[0].group, "BloodOffering");

        let desec = filter_grouped_pool(&rep, CraftPoolFilter::Desecrated, "chaos");
        assert_eq!(desec.len(), 1);
        assert_eq!(desec[0].group, "AbyssLife");

        // Auto-seeded targets select Move Speed, Max Life, and Fire Res
        let seeded = seed_default_targets(&rep);
        assert_eq!(seeded.len(), 3);
        assert!(seeded.iter().any(|t| t.group == "MovementVelocity"));
        assert!(seeded.iter().any(|t| t.group == "IncreasedLife"));
        assert!(seeded.iter().any(|t| t.group == "FireResistance"));
    }

    #[test]
    fn expanded_width_clamps_safely_across_monitor_sizes() {
        let w_1080 = compute_expanded_card_width(
            510,
            1.0,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert_eq!(w_1080, 842);

        let w_floor = compute_expanded_card_width(
            400,
            1.0,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert_eq!(w_floor, 760);

        let w_cap = compute_expanded_card_width(
            650,
            1.0,
            MonitorMetrics { width: 3840, height: 2160 },
        );
        assert_eq!(w_cap, 960);

        let w_1440 = compute_expanded_card_width(
            653,
            1.28,
            MonitorMetrics { width: 2560, height: 1440 },
        );
        assert_eq!(w_1440, 1077);

        let w_small = compute_expanded_card_width(
            510,
            1.0,
            MonitorMetrics { width: 800, height: 600 },
        );
        assert_eq!(w_small, 776);

        let h_1080 = compute_expanded_scroll_max_height(
            380,
            1.0,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert_eq!(h_1080, 510);
        assert!(h_1080 + expanded_chrome_headroom(1.0) <= 1080);

        let h_1080_zoom = compute_expanded_scroll_max_height(
            518,
            1.5,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert!(h_1080_zoom + expanded_chrome_headroom(1.5) <= 1080);

        let h_deck = compute_expanded_scroll_max_height(
            296,
            0.78,
            MonitorMetrics { width: 1280, height: 800 },
        );
        assert_eq!(h_deck, 384);
        assert!(h_deck + expanded_chrome_headroom(0.78) <= 800);
    }

    #[test]
    fn has_editable_entries_gating_keeps_compact_plan_bench_and_wallet_keyboard_none() {
        assert!(!craft_has_editable_entries(false, CraftSubTab::PlanAndRisk, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::VirtualBench, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::PoolAndEssences, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::Wallet, true));

        assert!(craft_has_editable_entries(true, CraftSubTab::PoolAndEssences, true));
        assert!(!craft_has_editable_entries(true, CraftSubTab::PoolAndEssences, false));
        assert!(!craft_has_editable_entries(true, CraftSubTab::PlanAndRisk, true));
        assert!(!craft_has_editable_entries(true, CraftSubTab::VirtualBench, true));
        assert!(!craft_has_editable_entries(true, CraftSubTab::Wallet, true));
    }

    #[test]
    fn compact_status_drops_duplicate_3p3s_but_highlights_asymmetric_dusk_base() {
        let mut rep = mk_report(Vec::new(), Vec::new());
        assert_eq!(format_compact_craft_status(&rep), ("Craftable".to_string(), "ok"));
        assert!(!compact_craft_needs_status_bar(&rep));

        rep.item.base_name = "Dusk Ring".to_string();
        rep.item.rare_max_prefixes = 4;
        rep.item.rare_max_suffixes = 2;
        assert_eq!(
            format_compact_craft_status(&rep),
            ("Craftable · 4P/2S Dusk".to_string(), "ok")
        );
        assert!(compact_craft_needs_status_bar(&rep));

        rep.craftable = false;
        rep.status_label = "Corrupted".to_string();
        assert_eq!(
            format_compact_craft_status(&rep),
            ("Corrupted".to_string(), "locked")
        );
        assert!(compact_craft_needs_status_bar(&rep));

        let mut prep = ProfitCraftReport {
            verdict: ProfitCraftVerdict::NegativeEv,
            ..Default::default()
        };
        assert!(!profit_header_shows_est_pill(&prep));
        prep.verdict = ProfitCraftVerdict::Unavailable;
        assert!(!profit_header_shows_est_pill(&prep));
        prep.verdict = ProfitCraftVerdict::Marginal;
        assert!(profit_header_shows_est_pill(&prep));
        prep.probes_completed = 1;
        assert!(!profit_header_shows_est_pill(&prep));
    }

    #[test]
    fn wallet_stack_sorting_title_casing_and_preset_matching() {
        let mut w = WalletState::new("Standard");
        w.add_to_stack("Exalted Orb", 120);
        w.add_to_stack("Omen of Whittling", 2);
        w.add_to_stack("Greater Exalted Orb", 14);
        w.add_to_stack("Divine Orb", 6);
        w.add_to_stack("Orb of Annulment", 9);

        let sorted = sort_wallet_stacks(&w);
        assert_eq!(sorted.len(), 5);
        assert_eq!(sorted[0].1, "Divine Orb");
        assert_eq!(sorted[1].1, "Omen of Whittling");
        assert_eq!(sorted[2].1, "Greater Exalted Orb");
        assert_eq!(sorted[3].1, "Orb of Annulment");
        assert_eq!(sorted[4].1, "Exalted Orb");

        assert_eq!(
            format_wallet_currency_name("omen of sinistral exaltation"),
            "Omen of Sinistral Exaltation"
        );
        assert_eq!(
            format_wallet_currency_name("essence of the abyss"),
            "Essence of the Abyss"
        );

        assert!(budget_preset_matches(None, None));
        assert!(!budget_preset_matches(Some(100.0), None));
        assert!(budget_preset_matches(Some(300.0), Some(300.0)));
        assert!(budget_preset_matches(Some(301.0), Some(300.0)));
        assert!(!budget_preset_matches(Some(500.0), Some(300.0)));
    }

    #[test]
    fn craft_ui_state_rejects_stale_item_and_slot_mismatch() {
        let rep = Rc::new(mk_report(Vec::new(), Vec::new()));
        let mut st = CraftUiState {
            report: Some(("item_a".to_string(), Rc::clone(&rep))),
            report_slot: Some("Ring 1".to_string()),
            loading_raw: Some("item_b".to_string()),
            loading_slot: Some("Ring 2".to_string()),
            ..Default::default()
        };

        assert!(st.report_for("item_a", "Ring 1").is_some());
        assert!(st.report_for("item_a", "Ring 2").is_none());
        assert!(st.report_for("item_b", "Ring 1").is_none());
        assert!(st.report_for("", "Ring 1").is_none());

        assert!(st.is_loading_for("item_b", "Ring 2"));
        assert!(!st.is_loading_for("item_b", "Ring 1"));
        assert!(!st.is_loading_for("item_a", "Ring 2"));

        st.invalidate_report();
        assert!(st.report_for("item_a", "Ring 1").is_none());
        assert!(!st.is_loading_for("item_b", "Ring 2"));

        let gen1 = st.start_background_refresh("item_c", "Boots");
        assert!(st.is_loading_for("item_c", "Boots"));
        assert!(!st.clear_loading(Generation::from_raw(gen1.get() + 77)));
        assert!(st.is_loading_for("item_c", "Boots"));
        assert!(st.clear_loading(gen1));
        assert!(!st.is_loading_for("item_c", "Boots"));

        let _gen2 = st.start_background_refresh("item_d", "Helmet");
        assert!(st.clear_loading(Generation::ZERO));
        assert!(!st.is_loading_for("item_d", "Helmet"));

        st.search_query = "chaos res".to_string();
        st.pool_filter = CraftPoolFilter::Suffix;
        st.reset_pool_search();
        assert!(st.search_query.is_empty());
        assert_eq!(st.pool_filter, CraftPoolFilter::All);
    }

    #[test]
    fn mod_risk_handles_whittle_uncap_hazard_and_non_finite_deltas() {
        let mods = vec![
            mk_mod(0, AffixSlot::Suffix, "+38% to Cold Resistance", Some(15), false),
            mk_mod(1, AffixSlot::Prefix, "+15 Strength", Some(50), false),
        ];
        let risks = vec![
            ModRemovalDelta {
                mod_index: 0,
                mod_line: "+38% to Cold Resistance".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -10.0,
                max_hit_delta: -400.0,
                res_uncapped: vec!["Cold".to_string()],
            },
            ModRemovalDelta {
                mod_index: 1,
                mod_line: "+15 Strength".to_string(),
                dps_delta_pct: f64::NAN,
                ehp_delta_pct: f64::NEG_INFINITY,
                max_hit_delta: f64::INFINITY,
                res_uncapped: Vec::new(),
            },
        ];
        let rep = mk_report(mods, risks);
        let ranked = rank_mod_risks(&rep);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].mod_index, 1);
        assert_eq!(ranked[0].role_label, "Safe");
        assert!(ranked[0].loss_score.is_finite());
        assert_eq!(ranked[1].mod_index, 0);
        assert!(ranked[1].is_whittle_target);
        assert_eq!(ranked[1].role_label, "⚠ Whittle");
        assert_eq!(ranked[1].row_risk_css, "risk-protect");
    }

    #[test]
    fn prelock_pills_distinguish_sockets_and_runes_socketed_without_warning_glyph() {
        let sock_item = PreLockCheckItem {
            label: "Max Artificer Sockets (2/2)".into(),
            applicable: true,
            passed: true,
            detail: "2/2 sockets".into(),
        };
        let rune_item = PreLockCheckItem {
            label: "Runes / Soul Cores Socketed".into(),
            applicable: true,
            passed: false,
            detail: "1 empty socket".into(),
        };
        assert_eq!(short_prelock_pill_text(&sock_item), "✓ Sockets");
        assert_eq!(short_prelock_pill_text(&rune_item), "! Runes");
    }

    #[test]
    fn shared_move_targets_deduplicates_common_gain_notes() {
        let mk_mv = |action: &str, gain: &str| NextMoveRecommendation {
            action_label: action.into(),
            hit_prob_mid: 0.32,
            hit_prob_low: 0.27,
            hit_prob_high: 0.37,
            hit_label: "27-37%".into(),
            provenance: WeightProvenance::CalibratedEst,
            cost_ex: 5.0,
            cost_label: "5 Ex".into(),
            owned_all: true,
            missing_mats: Vec::new(),
            gain_note: gain.into(),
            risk_note: "Safe — adds 2 mods".into(),
            ev_score: 10.0,
        };
        let a = mk_mv("Exalt + Greater Omen", "Targets: Armour->Ele, Light Res");
        let b = mk_mv("Greater Exalt", "Targets: Armour->Ele, Light Res");
        let c = mk_mv("Fracturing Orb", "Locks 1 of 4 mods");
        assert_eq!(
            extract_shared_move_targets(&[&a, &b, &c]).as_deref(),
            Some("Targets: Armour->Ele, Light Res")
        );
        assert_eq!(extract_shared_move_targets(&[&a, &c]), None);
        assert_eq!(compact_hit_column(&a), "27–37%");
    }

    fn mk_dummy_plan(budget_ex: f64) -> CraftPlanReport {
        CraftPlanReport {
            mode: SolveMode::MinExpectedCost,
            targets: Vec::new(),
            steps: Vec::new(),
            compact_tracker_line: "Exalt -> done".to_string(),
            expected_cost_ex: 42.0,
            budget_ex,
            dp_budget_success_prob: 0.75,
            mc_summary: None,
            craft_vs_buy_verdict: CraftVsBuyVerdict::UnpricedCheckTrade2 {
                expected_craft_ex: 42.0,
                reason: "test".to_string(),
            },
            solve_ms: 3.0,
            reachable_states: 12,
            provenance: WeightProvenance::Deterministic,
            feasible: true,
            warning: None,
        }
    }

    #[test]
    fn plan_report_keyed_by_candidate_raw_never_bleeds_across_items() {
        let mut st = CraftUiState::default();
        let gen_a = st.begin_plan_solve();
        assert!(st.apply_plan_ready("item_a".to_string(), gen_a, mk_dummy_plan(200.0)));
        assert!(st.plan_report_for("item_a").is_some());
        assert!(st.plan_report_for("item_b").is_none());
        assert!(st.plan_report_for("").is_none());

        // Switching items via reset_pool_search clears plan AND bumps generation so late
        // in-flight solves for item_a cannot land on item_b.
        let gen_inflight = st.begin_plan_solve();
        st.reset_pool_search();
        assert!(st.plan_report_for("item_a").is_none());
        assert!(!st.apply_plan_ready(
            "item_a".to_string(),
            gen_inflight,
            mk_dummy_plan(200.0)
        ));
    }

    #[test]
    fn update_pinned_plan_diff_ignores_unique_and_unrelated_corrupted_drops() {
        let mut pinned_rep = mk_report(
            vec![
                mk_mod(0, AffixSlot::Prefix, "+95 to maximum Life", Some(73), false),
                mk_mod(1, AffixSlot::Suffix, "+42% to Fire Resistance", Some(72), false),
            ],
            Vec::new(),
        );
        pinned_rep.item.explicit_mods[0].group = "IncreasedLife".to_string();
        pinned_rep.item.explicit_mods[1].group = "FireResistance".to_string();

        let mut st = CraftUiState {
            last_pinned_plan: Some(PinnedCraftPlan {
                base_name: pinned_rep.item.base_name.clone(),
                item_type: pinned_rep.item.item_type.clone(),
                item_raw: "orig_craft".to_string(),
                item_state: pinned_rep.item.clone(),
                targets: Vec::new(),
                plan: Rc::new(mk_dummy_plan(0.0)),
                last_diff: None,
            }),
            ..Default::default()
        };

        // 1. Unique item on the exact same base must be ignored completely.
        let mut unique_rep = mk_report(
            vec![mk_mod(0, AffixSlot::Prefix, "+50 to Spirit", Some(50), false)],
            Vec::new(),
        );
        unique_rep.item.rarity = ItemRarity::Unique;
        unique_rep.item.corrupted = true;
        st.update_pinned_plan_diff("unique_drop", &unique_rep);
        assert!(st.last_pinned_plan.as_ref().unwrap().last_diff.is_none());
        assert_eq!(st.last_pinned_plan.as_ref().unwrap().item_raw, "orig_craft");

        // 2. Unrelated corrupted Rare on the same base sharing zero explicit mods/groups
        // must be ignored rather than marking the active craft Bricked.
        let mut unrelated_corrupted = mk_report(
            vec![mk_mod(0, AffixSlot::Suffix, "+18% to Light Radius", Some(12), false)],
            Vec::new(),
        );
        unrelated_corrupted.item.explicit_mods[0].group = "LightRadius".to_string();
        unrelated_corrupted.item.corrupted = true;
        st.update_pinned_plan_diff("unrelated_corrupted_drop", &unrelated_corrupted);
        assert!(st.last_pinned_plan.as_ref().unwrap().last_diff.is_none());
        assert_eq!(st.last_pinned_plan.as_ref().unwrap().item_raw, "orig_craft");

        // 3. Actually Vaal-corrupting the pinned item (shares at least one mod/group) DOES update
        // the diff to Bricked.
        let mut vaaled_self = pinned_rep.clone();
        vaaled_self.item.corrupted = true;
        st.update_pinned_plan_diff("vaaled_self_raw", &vaaled_self);
        let pinned_after = st.last_pinned_plan.as_ref().unwrap();
        assert_eq!(pinned_after.item_raw, "vaaled_self_raw");
        assert_eq!(
            pinned_after.last_diff.as_ref().unwrap().outcome,
            CraftProgressOutcome::Bricked
        );
    }

    #[test]
    fn clean_pool_stat_display_sanitizes_lua_placeholders_and_preserves_ranges() {
        assert_eq!(
            clean_pool_stat_display("You take {0:+}% of damage from Blocked Hits while Blocking"),
            "You take +#% of damage from Blocked Hits while Blocking"
        );
        assert_eq!(
            clean_pool_stat_display("Adds {0} to {1} Physical Damage"),
            "Adds # to # Physical Damage"
        );
        assert_eq!(
            clean_pool_stat_display("{0:+.1f}% to Critical Hit Chance"),
            "+#% to Critical Hit Chance"
        );
        assert_eq!(
            clean_pool_stat_display("+(80-100) to maximum Life"),
            "+(80-100) to maximum Life"
        );
    }

    #[test]
    fn mc_caption_hides_budget_probability_when_uncapped_and_crystallisation_resolves_side() {
        let mc = McVerificationReport {
            trials: 10_000,
            p10_ex: 10.0,
            p25_ex: 20.0,
            p50_ex: 35.0,
            p75_ex: 55.0,
            p90_ex: 80.0,
            mean_ex: 40.0,
            success_rate: 1.0,
            prob_within_budget: 0.82,
            abstract_ev_ex: 39.0,
            abstract_vs_concrete_gap_pct: 2.5,
            gap_warning: None,
            avg_currency_used: Vec::new(),
            elapsed_ms: 2.1,
        };
        let uncapped = format_mc_distribution_caption(&mc, 0.0, 100.0);
        assert!(uncapped.contains("Uncapped budget"));
        assert!(!uncapped.contains("P(≤Budget)"));

        let capped = format_mc_distribution_caption(&mc, 100.0, 100.0);
        assert!(capped.contains("P(≤Budget) 82%"));
        assert!(!capped.contains("Uncapped budget"));

        let mut omens = VirtualBenchOmens::default();
        assert_eq!(
            resolve_essence_crystallisation_side(omens, AffixSlot::Prefix),
            None
        );
        omens.crystallisation = true;
        assert_eq!(
            resolve_essence_crystallisation_side(omens, AffixSlot::Prefix),
            Some(AffixSlot::Prefix)
        );
        assert_eq!(
            resolve_essence_crystallisation_side(omens, AffixSlot::Suffix),
            Some(AffixSlot::Suffix)
        );
        omens.dextral = true;
        assert_eq!(
            resolve_essence_crystallisation_side(omens, AffixSlot::Prefix),
            Some(AffixSlot::Suffix)
        );
        omens.dextral = false;
        omens.sinistral = true;
        assert_eq!(
            resolve_essence_crystallisation_side(omens, AffixSlot::Suffix),
            Some(AffixSlot::Prefix)
        );
    }

    #[test]
    fn hybrid_target_labels_and_compact_delta_suppression_and_placeholder_percent() {
        // Hybrid armour/stun must not collide with pure Armour %
        assert_eq!(
            short_target_label("(39-42)% increased Armour / +(95-136) to Stun Threshold", "G1"),
            "Armour % / Stun"
        );
        assert_eq!(
            short_target_label("(92-110)% increased Armour", "G2"),
            "Armour %"
        );
        // `{0:+%}` without trailing `%` must preserve `%`
        assert_eq!(clean_pool_stat_display("You take {0:+%} of damage"), "You take +#% of damage");
        assert_eq!(clean_pool_stat_display("You take {0:+%}% of damage"), "You take +#% of damage");

        // Compact delta drops `< 1.0%` secondary EHP noise when primary DPS >= 5.0%
        let r = RankedModRisk {
            mod_index: 0,
            slot: AffixSlot::Prefix,
            line: "+115% increased Armour".to_string(),
            tier_rank: Some(1),
            tier_ilvl: Some(72),
            is_fractured: false,
            is_whittle_target: false,
            is_desecrated: false,
            is_unrevealed_desecrated: false,
            is_bloodmarked: false,
            has_pob_delta: true,
            dps_delta_pct: -31.4,
            ehp_delta_pct: -0.3,
            max_hit_delta: 0.0,
            res_uncapped: Vec::new(),
            loss_score: 31.4,
            role_label: "★ Keep",
            role_css: "keep",
            row_risk_css: "risk-protect",
        };
        let (compact_txt, _) = format_compact_delta(&r);
        assert_eq!(compact_txt, "-31.4% DPS");

        // Headline delta picks single dominant metric
        let (head_txt, _) = format_headline_delta(&r);
        assert_eq!(head_txt, "-31.4% DPS");

        // Caption includes symbol legend
        let mc = McVerificationReport {
            trials: 10_000,
            p10_ex: 10.0,
            p25_ex: 20.0,
            p50_ex: 35.0,
            p75_ex: 55.0,
            p90_ex: 80.0,
            mean_ex: 40.0,
            success_rate: 1.0,
            prob_within_budget: 0.75,
            abstract_ev_ex: 39.0,
            abstract_vs_concrete_gap_pct: 2.5,
            gap_warning: None,
            avg_currency_used: Vec::new(),
            elapsed_ms: 1.8,
        };
        let cap = format_mc_distribution_caption(&mc, 50.0, 100.0);
        assert!(cap.contains("◆ p50"));
        assert!(cap.contains("○ mean"));

        // CachedPoolIndex matches filter_grouped_pool results & counts exactly
        let mut rep = mk_report(Vec::new(), Vec::new());
        rep.prefix_pool.push(PoolEntryView {
            mod_id: "Life1".to_string(),
            slot: AffixSlot::Prefix,
            pool: ModPoolKind::Item,
            group: "IncreasedLife".to_string(),
            affix_name: "Hale".to_string(),
            stat_line: "+(40-50) to maximum Life".to_string(),
            tier_rank: 1,
            total_tiers: 3,
            required_ilvl: 50,
            mod_tags: vec!["life".to_string()],
            added_tags: Vec::new(),
            trade_hashes: Vec::new(),
            already_on_item_group: false,
        });
        rep.suffix_pool.push(PoolEntryView {
            mod_id: "Desec1".to_string(),
            slot: AffixSlot::Suffix,
            pool: ModPoolKind::Veiled,
            group: "DesecChaos".to_string(),
            affix_name: "of the Abyss".to_string(),
            stat_line: "+(15-20)% to Chaos Resistance".to_string(),
            tier_rank: 1,
            total_tiers: 1,
            required_ilvl: 65,
            mod_tags: vec!["chaos".to_string(), "resistance".to_string()],
            added_tags: Vec::new(),
            trade_hashes: Vec::new(),
            already_on_item_group: false,
        });
        let rep_rc = Rc::new(rep);
        let idx = CachedPoolIndex::build(&rep_rc);
        assert_eq!(idx.counts, compute_pool_counts(&rep_rc));
        assert_eq!(idx.counts.all, 2);
        assert_eq!(idx.counts.prefix, 1);
        assert_eq!(idx.counts.suffix, 1);
        assert_eq!(idx.counts.desecrated, 1);
        assert_eq!(idx.filter_indices(CraftPoolFilter::All, "life").len(), 1);
        assert_eq!(idx.filter_indices(CraftPoolFilter::Desecrated, "chaos").len(), 1);
        assert_eq!(idx.filter_indices(CraftPoolFilter::Prefix, "chaos").len(), 0);
        // P03-06: CachedPoolIndex pre-sorts Item pool entries for suggest_extra_targets_from_index
        assert_eq!(idx.item_priority_indices.len(), 1);
        let extras = suggest_extra_targets_from_index(&idx, &[], 3);
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].group, "IncreasedLife");
    }

    #[test]
    fn r14_state_cancellation_pinned_matching_eligibility_bloodmarked_and_wallet_fixes() {
        // R14-02 & R14-14: cancel_bench_pob_eval bumps generation, clears loading/delta/slot,
        // and sync_bench_slot clears stale diff on slot switch.
        let mut st = CraftUiState::default();
        st.bench_omens.whittling = true;
        st.bench_pob_slot = Some("Ring 1".to_string());
        let g1 = st.begin_bench_pob_eval();
        assert!(st.bench_pob_loading);
        st.cancel_bench_pob_eval();
        assert!(!st.bench_pob_loading);
        assert!(st.bench_pob_slot.is_none());
        assert!(!st.apply_bench_pob_delta(g1, 10.0, 5.0, 100.0, "stale".into()));

        st.bench_pob_slot = Some("Ring 1".to_string());
        let g2 = st.begin_bench_pob_eval();
        assert!(st.apply_bench_pob_delta(g2, 8.0, 2.0, 50.0, "ok".into()));
        assert!(st.bench_pob_delta.is_some());
        st.sync_bench_slot("Ring 1");
        assert!(st.bench_pob_delta.is_some());
        st.sync_bench_slot("Ring 2");
        assert!(st.bench_pob_delta.is_none());
        assert!(st.bench_pob_slot.is_none());

        // R14-14: reset_pool_search resets bench_omens
        st.bench_omens.whittling = true;
        st.bench_omens.greater_ex = true;
        st.reset_pool_search();
        assert_eq!(st.bench_omens, VirtualBenchOmens::default());

        // R14-03: plan target mutations bump plan_generation and clear plan_loading
        let mut rep = mk_report(
            vec![mk_mod(0, AffixSlot::Prefix, "+90 to maximum Life", Some(44), false)],
            Vec::new(),
        );
        rep.bloodmarked_pool.push(mk_pool_entry(
            "BloodSkill1",
            ModPoolKind::Bloodmarked,
            AffixSlot::Suffix,
            "BloodOffering",
            "Grants Skill: Level 18 Blood Offering",
            78,
            1,
            1,
            &["blood"],
            false,
        ));
        // R14-19: resolve_target_min_ilvl chains report.bloodmarked_pool
        assert_eq!(
            resolve_target_min_ilvl(&rep, "BloodOffering", AffixSlot::Suffix, 1),
            78
        );

        let pg1 = st.begin_plan_solve();
        assert!(st.plan_loading);
        let spec = CraftTargetSpec {
            group: "IncreasedLife".into(),
            label: "Max Life".into(),
            affix_type: AffixSlot::Prefix,
            min_tier: 2,
            min_ilvl: 50,
            essence_mod_id: None,
            trade_hashes: Vec::new(),
            min_roll_floor: None,
        };
        assert_eq!(st.add_plan_target(spec), Ok(true));
        assert!(!st.plan_loading);
        assert_ne!(st.plan_generation, pg1);
        assert!(!st.apply_plan_ready("item_a".into(), pg1, mk_dummy_plan(100.0)));

        let pg2 = st.begin_plan_solve();
        st.cycle_plan_target_tier(0, &rep);
        assert!(!st.plan_loading);
        assert_ne!(st.plan_generation, pg2);

        let pg3 = st.begin_plan_solve();
        st.remove_plan_target(0);
        assert!(!st.plan_loading);
        assert_ne!(st.plan_generation, pg3);

        // R14-10: Corrupted Rare is NOT tagged as Whittling target & hides Pre-Vaal guard
        let mut corr_rep = rep.clone();
        corr_rep.craftable = false;
        corr_rep.item.corrupted = true;
        let corr_ranked = rank_mod_risks(&corr_rep);
        assert!(!corr_ranked[0].is_whittle_target);
        assert!(!item_can_be_locked(&corr_rep.item));
        assert!(!compact_pre_vaal_should_show(&corr_rep.item));

        // Magic 2-mod item with 0 open slots must NOT trigger Compact Pre-Vaal guard
        let mut magic_item = rep.item.clone();
        magic_item.rarity = ItemRarity::Magic;
        magic_item.open_prefixes = 0;
        magic_item.open_suffixes = 0;
        assert!(!compact_pre_vaal_should_show(&magic_item));

        // R14-11: bench_orb_is_ineligible & format_bench_live_footer
        assert!(bench_orb_is_ineligible(BenchOrbButton::Exalt, &corr_rep.item));
        assert!(bench_orb_is_ineligible(BenchOrbButton::Annul, &corr_rep.item));
        assert!(!bench_orb_is_ineligible(BenchOrbButton::Annul, &magic_item));
        assert!(bench_orb_is_ineligible(BenchOrbButton::Chaos, &magic_item));

        let mut jewel = rep.item.clone();
        jewel.item_type = "Jewel".to_string();
        assert!(bench_orb_is_ineligible(BenchOrbButton::AbyssalBone, &jewel));
        let mut desec_boots = rep.item.clone();
        desec_boots.explicit_mods[0].is_desecrated = true;
        assert!(bench_orb_is_ineligible(BenchOrbButton::AbyssalBone, &desec_boots));
        assert!(!bench_orb_is_ineligible(BenchOrbButton::AbyssalBone, &rep.item));

        let mut frac_boots = rep.item.clone();
        frac_boots.explicit_mods[0].is_fractured = true;
        let frac_foot = format_bench_live_footer(&frac_boots, &frac_boots.whittling_target());
        assert!(frac_foot.contains("Already fractured"), "{frac_foot}");
        let magic_foot = format_bench_live_footer(&magic_item, &magic_item.whittling_target());
        assert!(magic_foot.contains("Live Whittle: Needs Rare"), "{magic_foot}");
        assert!(magic_foot.contains("Fracture: Needs Rare"), "{magic_foot}");

        // R14-12: 2× Exalt omen toggle never hijacks plain Exalt into GreaterExalt
        let mut omens = VirtualBenchOmens {
            greater_ex: true,
            ..Default::default()
        };
        let (act, lbl, det) = resolve_bench_orb_action(BenchOrbButton::Exalt, omens, &rep.item);
        assert_eq!(act, CraftPlanAction::Exalt);
        assert_eq!(lbl, "Exalt");
        assert!(det.contains("Omen of Greater Exaltation"));
        omens.sinistral = true;
        let (act_s, _, _) = resolve_bench_orb_action(BenchOrbButton::Exalt, omens, &rep.item);
        assert_eq!(act_s, CraftPlanAction::ExaltSinistral);

        // R14-13: PinnedCraftPlan::matches_item shared across target seeding & compact tracker
        let pinned = PinnedCraftPlan {
            base_name: rep.item.base_name.clone(),
            item_type: rep.item.item_type.clone(),
            item_raw: "rare_orig".into(),
            item_state: rep.item.clone(),
            targets: vec![CraftTargetSpec {
                group: "MovementVelocity".into(),
                label: "Move Speed".into(),
                affix_type: AffixSlot::Prefix,
                min_tier: 1,
                min_ilvl: 82,
                essence_mod_id: None,
                trade_hashes: Vec::new(),
                min_roll_floor: None,
            }],
            plan: Rc::new(mk_dummy_plan(50.0)),
            last_diff: None,
        };
        let mut uniq_same_base = rep.clone();
        uniq_same_base.item.rarity = ItemRarity::Unique;
        assert!(!pinned.matches_item(&uniq_same_base.item));
        assert!(pinned.matches_item(&rep.item));
        st.last_pinned_plan = Some(pinned);
        st.targets_seeded_for_raw = None;
        st.ensure_targets_seeded("uniq_raw", &uniq_same_base);
        assert!(st.selected_targets.is_empty());

        // R14-21: SSF cap_sub wording, budget_preset_matches <= 0/non-finite, and qty > 0 count
        let mut w = WalletState::new("Standard");
        w.mode = BudgetMode::SsfOwnedOnly;
        w.budget_ex = Some(200.0);
        assert_eq!(format_wallet_policy_prefix(&w, 100.0), "Mode: SSF Owned Only");
        w.mode = BudgetMode::TradeLiquid;
        assert!(format_wallet_policy_prefix(&w, 100.0).starts_with("Cap: "));
        assert!(budget_preset_matches(Some(0.0), None));
        assert!(budget_preset_matches(Some(-5.0), None));
        assert!(budget_preset_matches(Some(f64::NAN), None));
        assert!(budget_preset_matches(None, Some(0.0)));
    }

    #[test]
    fn eval07_wallet_dirty_solve_mode_cancel_and_jewel_flask_charm_pools() {
        // #1: wallet_dirty clears on start_background_refresh and invalidate_report
        let mut st = CraftUiState {
            wallet_dirty: true,
            ..Default::default()
        };
        let _ = st.start_background_refresh("item_raw", "Ring 1");
        assert!(!st.wallet_dirty);
        st.wallet_dirty = true;
        st.invalidate_report();
        assert!(!st.wallet_dirty);

        // #5: set_solve_mode while plan_loading cancels in-flight solve and bumps generation
        st.solve_mode = SolveMode::MinExpectedCost;
        let g1 = st.begin_plan_solve();
        assert!(st.plan_loading);
        assert_eq!(st.set_solve_mode(SolveMode::MinExpectedCost), (false, false));
        assert!(st.plan_loading);
        assert_eq!(st.set_solve_mode(SolveMode::SsfOwnedOnly), (true, true));
        assert!(!st.plan_loading);
        assert_ne!(st.plan_generation, g1);
        assert!(!st.apply_plan_ready("item_a".into(), g1, mk_dummy_plan(50.0)));
        assert_eq!(st.set_solve_mode(SolveMode::MaxBudgetSurvival), (true, false));

        // #6: Jewel / Flask / Charm pools populate CachedPoolIndex & seed_default_targets
        for (kind, item_type, stat_pre, stat_suf) in [
            (
                ModPoolKind::Jewel,
                "Jewel",
                "10% increased Maximum Energy Shield",
                "+12% to Critical Damage Bonus",
            ),
            (
                ModPoolKind::Flask,
                "Flask",
                "30% increased Amount Recovered",
                "Removes Bleeding on use",
            ),
            (
                ModPoolKind::Charm,
                "Charm",
                "20% increased Duration",
                "15% reduced Charges per use",
            ),
        ] {
            let mut rep = mk_report(Vec::new(), Vec::new());
            rep.item.item_type = item_type.to_string();
            rep.prefix_pool.push(mk_pool_entry(
                "P1",
                kind,
                AffixSlot::Prefix,
                "PreGrp",
                stat_pre,
                50,
                1,
                2,
                &["tag"],
                false,
            ));
            rep.suffix_pool.push(mk_pool_entry(
                "S1",
                kind,
                AffixSlot::Suffix,
                "SufGrp",
                stat_suf,
                50,
                1,
                2,
                &["tag"],
                false,
            ));
            let rep_rc = Rc::new(rep);
            let idx = CachedPoolIndex::build(&rep_rc);
            assert_eq!(idx.item_priority_indices.len(), 2, "{item_type}");
            let extras = suggest_extra_targets_from_index(&idx, &[], 3);
            assert_eq!(extras.len(), 2, "{item_type}");
            let seeded = seed_default_targets(&rep_rc);
            assert_eq!(seeded.len(), 2, "{item_type}");
        }

        // #6: Flask and Charm dim Alchemy (Normal) and Regal (Magic) while keeping Transmute/Augment
        let base_rep = mk_report(Vec::new(), Vec::new());
        for kind in ["Flask", "Charm"] {
            let mut norm = base_rep.item.clone();
            norm.item_type = kind.to_string();
            norm.rarity = ItemRarity::Normal;
            assert!(!bench_orb_is_ineligible(BenchOrbButton::Transmute, &norm));
            assert!(bench_orb_is_ineligible(BenchOrbButton::Alchemy, &norm));

            let mut magic = norm.clone();
            magic.rarity = ItemRarity::Magic;
            magic.open_prefixes = 1;
            assert!(!bench_orb_is_ineligible(BenchOrbButton::Augment, &magic));
            assert!(bench_orb_is_ineligible(BenchOrbButton::Regal, &magic));
        }
    }
}
