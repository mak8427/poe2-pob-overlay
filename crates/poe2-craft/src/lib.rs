//! Clean-room MIT PoE 2 1.0 crafting engine (M0–M4).
//!
//! Public facade (`CraftService`) consumed by Stage 1B's native GTK4 `src/ui/craft_tab.rs`
//! and future solver/simulator milestones (M2–M4).
//!
//! Zero overhead on regular `Ctrl+C`: `CraftService::new()` starts empty and loads
//! the PoB 2 `export_craft_pool` data lazily on first Craft tab open.

pub mod advisor;
pub mod base_eval;
pub use poe2_core::craft_pool as data;
pub mod item_state;
pub mod profit;
pub mod rules;
pub mod sim;
pub mod solver;
pub mod wallet;
pub mod weights;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Structured error type for crafting service data, wallet, and weight override operations.
#[derive(Debug)]
pub enum CraftError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json(serde_json::Error),
    Pool(CraftPoolError),
    InvalidData(String),
}

impl fmt::Display for CraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "crafting I/O error at {}: {source}", path.display())
            }
            Self::Json(source) => write!(f, "crafting JSON error: {source}"),
            Self::Pool(source) => fmt::Display::fmt(source, f),
            Self::InvalidData(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CraftError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json(source) => Some(source),
            Self::Pool(source) => Some(source),
            Self::InvalidData(_) => None,
        }
    }
}

impl From<serde_json::Error> for CraftError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}

impl From<CraftPoolError> for CraftError {
    fn from(source: CraftPoolError) -> Self {
        Self::Pool(source)
    }
}

pub use advisor::{
    AdvisorOutput, BuildModScorer, NextMoveRecommendation, price_material_ex, recommend_next_moves,
};
pub use base_eval::{evaluate_base_craft_hint, evaluate_base_craft_hint_raw};
pub use data::{
    AffixSlot, CraftBase, CraftEssence, CraftLiquidEmotion, CraftMod, CraftPool, CraftPoolError,
    CraftPoolExport, CraftRune, CraftRuneSlot, EligibleMod, EssenceResolver, EssenceTier,
    ModPoolKind, ResolvedEssenceOutcome, is_mod_eligible_ordered, is_mod_eligible_ordered_owned,
    is_non_equipment_veiled_mod, parse_base_affix_caps_detailed,
    parse_base_affix_caps_from_implicits,
};
pub use item_state::{
    CraftItemState, ItemRarity, PreLockCheckItem, ResolvedCraftMod, SafetySeverity, SafetyWarning,
    WhittlingAssessment,
};
pub use profit::{
    BuildCraftAssessment, BuildCraftWorth, ProfitCraftReport, ProfitCraftVerdict,
    ProfitMoveRecommendation, ProfitVerificationState, ProfitVerifyProbe, TradeProbeOutcome,
    apply_trade_probe_result, assess_build_craft_worth, format_wait_short,
    has_verifiable_profit_candidates, reanchor_profit_report_to_live_price,
    recommend_profit_moves_with_live_price, select_next_verify_probe_index,
    sort_and_summarize_profit_report, summary_profit_signal_from_report,
    verify_profit_report_iterative,
};
pub use rules::{
    AbyssalBoneTier, AbyssalLordOmen, ActionLegality, AnnulOmen, ChaosOmens, CraftAction,
    CurrencyOrb, DesecrateApplyOmens, DesecrateUnveilOmens, EchoesOptimalStopping, EssenceOmens,
    ExaltOmens, FractureOutcome, RegalOmens, RulesConfig, SideOmen,
    abyssal_echoes_optimal_stopping, abyssal_echoes_single_target_prob, alchemy_affix_splits,
    annul_removal_distribution, chaos_add_possible_slots, chaos_removal_distribution,
    collect_item_homogenising_tags, essence_has_group_collision, evaluate_fracturing_orb,
    filter_homogenising_pool, filter_homogenising_pool_with_pool,
    filter_mods_with_floor_and_retention, mod_matches_abyssal_lord,
    mod_matches_abyssal_lord_with_pool, orb_level_floor, unveil_3_without_replacement_prob,
    validate_action, validate_essence_with_pool,
};
pub use sim::{
    CraftDatabase, CraftSimError, McVerificationReport, SplitMix64, VirtualBenchLogEntry,
    VirtualBenchSnapshot, VirtualBenchState, VirtualBenchStepResult, evaluate_mc_gap_warning,
    render_mod_stats_at_roll, verify_policy_mc,
};
pub use solver::{
    CraftAbstractState, CraftPlanAction, CraftPlanReport, CraftProgressDiff, CraftProgressOutcome,
    CraftRecipeStep, CraftSolverConfig, CraftTargetSpec, CraftVsBuyVerdict, MAX_TARGETS, SolveMode,
    SolvedCraftPolicy, action_cost_ex, build_craft_target_trade_query, concrete_mod_matches_target,
    diff_craft_progress, evaluate_craft_vs_buy, extract_plan_report, solve_and_verify_plan,
    solve_budget_survival, solve_craft_policy, solve_min_ev, solve_ssf_lagrangian,
    solver_price_material_ex,
};
pub use wallet::{
    BudgetMode, WalletState, WalletSyncProvider, WalletValuationMode, canonicalize_currency_name,
};
pub use weights::{
    ALPHA_HI, ALPHA_LO, ALPHA_MID, GroupWeightCurve, ProbabilityEstimate, WeightOverrideFile,
    WeightProvenance, WeightTable, ensure_unweighted_envelope, hit_prob_with_range,
    normalize_base_bucket, tier_decay_prior, unweighted_sensitivity_envelope,
};

use poe2_core::types::{BaseCraftHint, ModRemovalDelta, StatSensitivity};
use poe2_price::economy::EconomySnapshot;

static BUILTIN_WEIGHTS_CACHE: OnceLock<WeightTable> = OnceLock::new();

/// Read-only view of a single spawnable modifier in the item's crafting pool (for UI Pool tab).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolEntryView {
    pub mod_id: String,
    pub pool: ModPoolKind,
    pub slot: AffixSlot,
    pub affix_name: String,
    pub group: String,
    pub stat_line: String,
    pub required_ilvl: u8,
    pub tier_rank: u8,
    pub total_tiers: u8,
    pub mod_tags: Vec<String>,
    pub added_tags: Vec<String>,
    pub trade_hashes: Vec<u64>,
    pub already_on_item_group: bool,
}

/// Read-only view of a deterministic Essence guarantee applicable to the current base & rarity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EssenceGuaranteeView {
    pub essence_name: String,
    pub tier: EssenceTier,
    pub applies_to_current_rarity: bool,
    pub mod_slot: AffixSlot,
    pub guaranteed_stat: String,
    pub mod_ids: Vec<String>,
    pub note: String,
}

/// Complete 100% deterministic crafting report for an item (zero spawn-weight guesswork!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeterministicCraftReport {
    pub item: CraftItemState,
    pub craftable: bool,
    pub status_label: String,
    pub whittling: WhittlingAssessment,
    pub whittling_sinistral: Option<WhittlingAssessment>,
    pub whittling_dextral: Option<WhittlingAssessment>,
    pub fracture: FractureOutcome,
    pub safety_warnings: Vec<SafetyWarning>,
    pub pre_lock_checklist: Vec<PreLockCheckItem>,
    pub base_hint: BaseCraftHint,
    pub available_essences: Vec<EssenceGuaranteeView>,
    pub prefix_pool: Vec<PoolEntryView>,
    pub suffix_pool: Vec<PoolEntryView>,
    pub bloodmarked_pool: Vec<PoolEntryView>,
    /// Populated asynchronously by `eval_mod_removal` in PoB 2 (`<= 45 ms`).
    pub mod_removal_risks: Vec<ModRemovalDelta>,
    /// Ranked next-step crafting actions (Top 5 by net build value / Exalt).
    #[serde(default)]
    pub next_moves: Vec<NextMoveRecommendation>,
    /// Overall weight provenance tier across `next_moves` (never claims "Exact Weights").
    #[serde(default)]
    pub weight_provenance: WeightProvenance,
    /// Offline `v3`-backed market resale profit evaluation (`For Profit` mode).
    #[serde(default)]
    pub profit_report: ProfitCraftReport,
}

/// Lazy facade owning the PoB 2 1.0 `CraftPool`, `WeightTable`, and `RulesConfig`.
#[derive(Debug, Clone, Default)]
pub struct CraftService {
    pool: Option<Arc<CraftPool>>,
    weights: Option<Arc<WeightTable>>,
    pub rules_config: RulesConfig,
}

impl CraftService {
    pub fn new() -> Self {
        Self {
            pool: None,
            weights: None,
            rules_config: RulesConfig::default(),
        }
    }

    pub fn load_pool_from_json(&mut self, json: &str) -> Result<(), CraftError> {
        self.pool = Some(Arc::new(CraftPool::from_json(json)?));
        Ok(())
    }

    pub fn load_pool_from_export(&mut self, export: CraftPoolExport) {
        self.pool = Some(Arc::new(CraftPool::from_export(export)));
    }

    pub fn is_pool_loaded(&self) -> bool {
        self.pool.is_some()
    }

    pub fn pool(&self) -> Option<&CraftPool> {
        self.pool.as_deref()
    }

    /// Returns a cheap cloned `Arc<CraftPool>` handle so background workers can drop the
    /// `CraftService` mutex before acquiring other locks.
    pub fn pool_arc(&self) -> Option<Arc<CraftPool>> {
        self.pool.clone()
    }

    /// Lazily loads built-in clean-room weights + optional user override JSON from disk.
    pub fn ensure_weights_loaded(&mut self) -> &WeightTable {
        self.weights
            .get_or_insert_with(|| Arc::new(WeightTable::load_default()))
    }

    /// Returns a cheap cloned `Arc<WeightTable>` after ensuring weights are loaded.
    pub fn ensure_weights_arc(&mut self) -> Arc<WeightTable> {
        Arc::clone(
            self.weights
                .get_or_insert_with(|| Arc::new(WeightTable::load_default())),
        )
    }

    pub fn set_weights(&mut self, weights: WeightTable) {
        self.weights = Some(Arc::new(weights));
    }

    pub fn weights(&self) -> Option<&WeightTable> {
        self.weights.as_deref()
    }

    pub fn rules_config(&self) -> RulesConfig {
        self.rules_config
    }

    /// Instant (`< 0.5 ms`) base & iLvl breakpoint hint for Summary / Craft badges.
    pub fn evaluate_base(&self, raw_text: &str) -> BaseCraftHint {
        evaluate_base_craft_hint_raw(raw_text, self.pool.as_deref())
    }

    /// Produces the full deterministic Craft report for an item (100% backward-compatible).
    pub fn analyze_item(&self, raw_text: &str) -> DeterministicCraftReport {
        self.analyze_item_with_context(raw_text, None, None, &[], &[])
    }

    /// Produces the full deterministic + build-aware M2 crafting report, populating
    /// `next_moves` and `weight_provenance` using optional wallet, live economy, PoB
    /// stat sensitivities, and build guide targets.
    pub fn analyze_item_with_context(
        &self,
        raw_text: &str,
        wallet: Option<&WalletState>,
        economy: Option<&EconomySnapshot>,
        sensitivities: &[StatSensitivity],
        guide_targets: &[String],
    ) -> DeterministicCraftReport {
        analyze_item_with_pool_arc(
            self.pool.as_deref(),
            self.weights.as_deref(),
            &self.rules_config,
            raw_text,
            wallet,
            economy,
            sensitivities,
            guide_targets,
        )
    }
}

/// Lock-free item crafting report builder accepting detached `CraftPool`, `WeightTable`,
/// and `RulesConfig` references so callers (such as background workers) can drop
/// `Mutex<CraftService>` immediately after cloning `Arc` handles.
#[allow(clippy::too_many_arguments)]
pub fn analyze_item_with_pool_arc(
    pool: Option<&CraftPool>,
    weights: Option<&WeightTable>,
    rules_cfg: &RulesConfig,
    raw_text: &str,
    wallet: Option<&WalletState>,
    economy: Option<&EconomySnapshot>,
    sensitivities: &[StatSensitivity],
    guide_targets: &[String],
) -> DeterministicCraftReport {
    analyze_item_with_pool_arc_and_live_price(
        pool,
        weights,
        rules_cfg,
        raw_text,
        wallet,
        economy,
        sensitivities,
        guide_targets,
        None,
    )
}

/// Lock-free item crafting report builder that additionally anchors `For Profit` baseline
/// valuation to an already-fetched live Trade2 `(fair_ex, q25_ex, q75_ex)` when available.
#[allow(clippy::too_many_arguments)]
pub fn analyze_item_with_pool_arc_and_live_price(
    pool: Option<&CraftPool>,
    weights: Option<&WeightTable>,
    rules_cfg: &RulesConfig,
    raw_text: &str,
    wallet: Option<&WalletState>,
    economy: Option<&EconomySnapshot>,
    sensitivities: &[StatSensitivity],
    guide_targets: &[String],
    live_current_price: Option<(f64, f64, f64)>,
) -> DeterministicCraftReport {
    let item = CraftItemState::parse(raw_text, pool);
    let craftable = item.is_craftable();
    let status_label = if craftable {
        format!(
            "Craftable ({}/{}P · {}/{}S open)",
            item.open_prefixes, item.max_prefixes, item.open_suffixes, item.max_suffixes
        )
    } else {
        item.lock_reason().unwrap_or("Not craftable").to_string()
    };

    let whittling = item.whittling_target();
    let whittling_sinistral = if item.non_fractured_count(Some(AffixSlot::Prefix)) > 0 {
        Some(item.whittling_with_erasure_target(AffixSlot::Prefix))
    } else {
        None
    };
    let whittling_dextral = if item.non_fractured_count(Some(AffixSlot::Suffix)) > 0 {
        Some(item.whittling_with_erasure_target(AffixSlot::Suffix))
    } else {
        None
    };

    let fracture = evaluate_fracturing_orb(&item);
    let safety_warnings = item.safety_warnings();
    let pre_lock_checklist = item.pre_lock_checklist();

    let (
        base_hint,
        available_essences,
        prefix_pool,
        suffix_pool,
        bloodmarked_pool,
        advisor_out,
        profit_report,
    ) = if let Some(p) = pool {
        // Single pool scan for `[Item/Jewel/Flask/Charm, (Veiled)]` at `ilvl = 100` shared across
        // `base_eval`, `recommend_next_moves`, `prefix_pool`, and `suffix_pool`
        // (replaces 4 redundant `eligible_mods_for_item` scans with 1!).
        let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
        let is_flask = item.item_type.eq_ignore_ascii_case("Flask");
        let is_charm = item.item_type.eq_ignore_ascii_case("Charm");
        let is_non_equip = is_jewel || is_flask || is_charm;
        let item_ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
        let tag_refs = item.effective_tag_refs();
        let main_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel, ModPoolKind::Veiled]
        } else if is_flask {
            &[ModPoolKind::Flask]
        } else if is_charm {
            &[ModPoolKind::Charm]
        } else {
            &[ModPoolKind::Item, ModPoolKind::Veiled]
        };
        let main_100 = p.eligible_mods_for_item(&tag_refs, 100, main_pools, None, !is_non_equip);

        let base_hint =
            base_eval::evaluate_base_craft_hint_with_eligible(&item, Some(p), Some(&main_100));

        let main_at_ilvl: Vec<EligibleMod<'_>> = main_100
            .into_iter()
            .filter(|em| em.mod_entry.level <= item_ilvl)
            .collect();

        let wt = weights
            .unwrap_or_else(|| BUILTIN_WEIGHTS_CACHE.get_or_init(WeightTable::builtin_clean_room));
        let default_wallet = WalletState::default();
        let active_wallet = wallet.unwrap_or(&default_wallet);
        let adv = advisor::recommend_next_moves_with_precomputed(
            p,
            &item,
            wt,
            active_wallet,
            economy,
            sensitivities,
            guide_targets,
            rules_cfg,
            Some(&main_at_ilvl),
        );
        let profit_rep = profit::recommend_profit_moves_with_live_price(
            raw_text,
            p,
            &item,
            wt,
            active_wallet,
            economy,
            rules_cfg,
            &main_at_ilvl,
            live_current_price,
        );
        let (pre_views, suf_views) =
            build_prefix_suffix_pool_views_from_slice(p, &item, &main_at_ilvl);
        let blood_views = if is_flask || is_charm {
            Vec::new()
        } else {
            build_pool_views(p, &item, &[ModPoolKind::Bloodmarked], AffixSlot::Suffix)
        };
        (
            base_hint,
            build_essence_views(p, &item),
            pre_views,
            suf_views,
            blood_views,
            adv,
            profit_rep,
        )
    } else {
        (
            evaluate_base_craft_hint(&item, None),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            AdvisorOutput {
                next_moves: Vec::new(),
                weight_provenance: WeightProvenance::Deterministic,
            },
            ProfitCraftReport::default(),
        )
    };

    DeterministicCraftReport {
        item,
        craftable,
        status_label,
        whittling,
        whittling_sinistral,
        whittling_dextral,
        fracture,
        safety_warnings,
        pre_lock_checklist,
        base_hint,
        available_essences,
        prefix_pool,
        suffix_pool,
        bloodmarked_pool,
        mod_removal_risks: Vec::new(),
        next_moves: advisor_out.next_moves,
        weight_provenance: advisor_out.weight_provenance,
        profit_report,
    }
}

fn pool_entry_from_eligible(
    pool: &CraftPool,
    em: &EligibleMod<'_>,
    existing_groups: &std::collections::HashSet<&str>,
) -> PoolEntryView {
    PoolEntryView {
        mod_id: em.mod_entry.id.clone(),
        pool: em.mod_entry.pool,
        slot: pool.mod_slot(em.mod_entry),
        affix_name: em.mod_entry.name.clone(),
        group: em.mod_entry.group.clone(),
        stat_line: em.mod_entry.joined_stats(),
        required_ilvl: em.mod_entry.level,
        tier_rank: em.tier_rank,
        total_tiers: em.total_tiers_for_base,
        mod_tags: pool
            .mod_tags_iter(em.mod_entry)
            .map(str::to_string)
            .collect(),
        added_tags: pool
            .mod_added_tags_iter(em.mod_entry)
            .map(str::to_string)
            .collect(),
        trade_hashes: em.mod_entry.trade_hashes.clone(),
        already_on_item_group: existing_groups.contains(em.mod_entry.group.as_str()),
    }
}

fn sort_pool_entries(entries: &mut [PoolEntryView]) {
    entries.sort_by(|a, b| {
        a.group
            .cmp(&b.group)
            .then_with(|| b.required_ilvl.cmp(&a.required_ilvl))
            .then_with(|| a.mod_id.cmp(&b.mod_id))
    });
}

fn build_prefix_suffix_pool_views_from_slice(
    pool: &CraftPool,
    item: &CraftItemState,
    eligible: &[EligibleMod<'_>],
) -> (Vec<PoolEntryView>, Vec<PoolEntryView>) {
    let existing_groups: std::collections::HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let mut prefixes = Vec::new();
    let mut suffixes = Vec::new();
    for em in eligible {
        match pool.mod_slot(em.mod_entry) {
            AffixSlot::Prefix => {
                prefixes.push(pool_entry_from_eligible(pool, em, &existing_groups))
            }
            AffixSlot::Suffix => {
                suffixes.push(pool_entry_from_eligible(pool, em, &existing_groups))
            }
            _ => {}
        }
    }
    sort_pool_entries(&mut prefixes);
    sort_pool_entries(&mut suffixes);
    (prefixes, suffixes)
}

fn build_pool_views(
    pool: &CraftPool,
    item: &CraftItemState,
    pools: &[ModPoolKind],
    slot: AffixSlot,
) -> Vec<PoolEntryView> {
    let tag_refs = item.effective_tag_refs();
    let existing_groups: std::collections::HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();

    let ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
    let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
    let is_flask = item.item_type.eq_ignore_ascii_case("Flask");
    let is_charm = item.item_type.eq_ignore_ascii_case("Charm");
    let is_non_equip = is_jewel || is_flask || is_charm;
    let query_pools: Vec<ModPoolKind> = if pools.contains(&ModPoolKind::Item) {
        if is_jewel {
            vec![ModPoolKind::Jewel, ModPoolKind::Veiled]
        } else if is_flask {
            vec![ModPoolKind::Flask]
        } else if is_charm {
            vec![ModPoolKind::Charm]
        } else {
            pools.to_vec()
        }
    } else {
        pools.to_vec()
    };

    let mut entries: Vec<PoolEntryView> = pool
        .eligible_mods_for_item(&tag_refs, ilvl, &query_pools, Some(slot), !is_non_equip)
        .iter()
        .map(|em| pool_entry_from_eligible(pool, em, &existing_groups))
        .collect();

    sort_pool_entries(&mut entries);
    entries
}

fn build_essence_views(pool: &CraftPool, item: &CraftItemState) -> Vec<EssenceGuaranteeView> {
    let is_excluded_type = item.item_type.eq_ignore_ascii_case("Flask")
        || item.item_type.eq_ignore_ascii_case("Charm")
        || item.item_type.eq_ignore_ascii_case("Jewel");
    if is_excluded_type {
        return Vec::new();
    }
    let Some(base) = pool.find_base(&item.base_name) else {
        return Vec::new();
    };
    if base.item_type.eq_ignore_ascii_case("Flask")
        || base.item_type.eq_ignore_ascii_case("Charm")
        || base.item_type.eq_ignore_ascii_case("Jewel")
    {
        return Vec::new();
    }
    let can_craft = item.is_craftable();
    let has_removable_for_slot = |slot: AffixSlot| -> bool {
        let has_open_target = match slot {
            AffixSlot::Prefix => item.open_prefixes > 0,
            AffixSlot::Suffix => item.open_suffixes > 0,
            _ => true,
        };
        if has_open_target {
            item.non_fractured_count(None) > 0
        } else {
            item.non_fractured_count(Some(slot)) > 0
        }
    };
    let existing_groups: std::collections::HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();

    let mut out = Vec::new();
    for ess in &pool.essences {
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let tier = ess.tier_enum();
        let note = if tier.is_magic_only() {
            "Magic only -> upgrades to Rare (+1 guaranteed mod, 0 extra random mods)".to_string()
        } else {
            "Rare only -> removes 1 random mod (or P/S w/ Crystallisation) + adds guaranteed mod"
                .to_string()
        };

        match outcome {
            ResolvedEssenceOutcome::GuaranteedMod(mid) => {
                if let Some(cm) = pool.find_mod(&mid)
                    && !cm.group.is_empty()
                    && existing_groups.contains(cm.group.as_str())
                {
                    continue;
                }
                let (slot, stat) = if mid == "EssenceGrantedPassive" {
                    (
                        AffixSlot::Suffix,
                        "Allocates a random Delirium Notable Passive".to_string(),
                    )
                } else {
                    pool.find_mod(&mid)
                        .map(|m| (m.slot(), m.joined_stats()))
                        .unwrap_or((AffixSlot::Unknown, mid.clone()))
                };
                let rare_room = match slot {
                    AffixSlot::Prefix => item.rare_open_prefixes() > 0,
                    AffixSlot::Suffix => item.rare_open_suffixes() > 0,
                    _ => true,
                };
                let applies = can_craft
                    && ((tier.is_magic_only() && item.rarity == ItemRarity::Magic && rare_room)
                        || (tier.is_rare_only()
                            && item.rarity == ItemRarity::Rare
                            && has_removable_for_slot(slot)));
                out.push(EssenceGuaranteeView {
                    essence_name: ess.name.clone(),
                    tier,
                    applies_to_current_rarity: applies,
                    mod_slot: slot,
                    guaranteed_stat: stat,
                    mod_ids: vec![mid],
                    note,
                });
            }
            ResolvedEssenceOutcome::AttributeChoice(mids) => {
                let remaining_mids: Vec<String> = mids
                    .into_iter()
                    .filter(|mid| {
                        pool.find_mod(mid).is_none_or(|cm| {
                            cm.group.is_empty() || !existing_groups.contains(cm.group.as_str())
                        })
                    })
                    .collect();
                if remaining_mids.is_empty() {
                    continue;
                }
                let slot = pool
                    .find_mod(&remaining_mids[0])
                    .map(CraftMod::slot)
                    .unwrap_or(AffixSlot::Suffix);
                let rare_room = match slot {
                    AffixSlot::Prefix => item.rare_open_prefixes() > 0,
                    AffixSlot::Suffix => item.rare_open_suffixes() > 0,
                    _ => true,
                };
                let applies = can_craft
                    && ((tier.is_magic_only() && item.rarity == ItemRarity::Magic && rare_room)
                        || (tier.is_rare_only()
                            && item.rarity == ItemRarity::Rare
                            && has_removable_for_slot(slot)));
                let stat = if remaining_mids.len() == 1 {
                    pool.find_mod(&remaining_mids[0])
                        .map(CraftMod::joined_stats)
                        .unwrap_or_else(|| remaining_mids[0].clone())
                } else {
                    pool.find_mod(&remaining_mids[0])
                        .map(|m| {
                            format!(
                                "{} (Str / Dex / Int)",
                                m.primary_stat().replace("Strength", "Str/Dex/Int")
                            )
                        })
                        .unwrap_or_else(|| "Strength, Dexterity, or Intelligence".to_string())
                };
                out.push(EssenceGuaranteeView {
                    essence_name: ess.name.clone(),
                    tier,
                    applies_to_current_rarity: applies,
                    mod_slot: slot,
                    guaranteed_stat: stat,
                    mod_ids: remaining_mids,
                    note,
                });
            }
            ResolvedEssenceOutcome::MarkOfTheAbyssalLord => {
                let applies = can_craft
                    && tier.is_rare_only()
                    && item.rarity == ItemRarity::Rare
                    && item.non_fractured_count(None) > 0;
                out.push(EssenceGuaranteeView {
                    essence_name: ess.name.clone(),
                    tier,
                    applies_to_current_rarity: applies,
                    mod_slot: AffixSlot::Unknown,
                    guaranteed_stat: "Mark of the Abyssal Lord (next Bone unveils Abyssal-only)"
                        .to_string(),
                    mod_ids: Vec::new(),
                    note,
                });
            }
        }
    }
    out
}

// ===========================================================================
// Comprehensive Test Suite:
// - 50+ Golden PoE 2 1.0 Mechanics Unit Tests
// - 25 Real PoE 2 1.0 Clipboard Fixture Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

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
    ) -> CraftMod {
        CraftMod {
            id: id.into(),
            pool,
            affix: affix.into(),
            name: name.into(),
            group: group.into(),
            level,
            stats: stats.iter().map(|s| s.to_string()).collect(),
            weight_keys: weight_keys.iter().map(|s| s.to_string()).collect(),
            weight_vals: weight_vals.to_vec(),
            mod_tags: vec![],
            added_tags: added_tags.iter().map(|s| s.to_string()).collect(),
            trade_hashes: vec![1001],
        }
    }

    /// Rich clean-room in-memory CraftPool matching PoB 2 0.27.0 schemas for golden tests.
    fn build_test_pool() -> CraftPool {
        let mut export = CraftPoolExport {
            pob_version: "0.27.0-test".into(),
            ..Default::default()
        };
        export
            .renamed_bases
            .insert("Armoured Vest".into(), "Adorned Coat".into());
        export
            .renamed_bases
            .insert("Steeltoe Boots".into(), "Studded Boots".into());
        export
            .renamed_bases
            .insert("Spriggan Staff".into(), "Druidic Staff".into());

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
                id: "FourRingLake2".into(),
                name: "Gloam Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                implicit: "-1 Prefix Modifier allowed\n+1 Suffix Modifier allowed".into(),
                max_prefixes: 2,
                max_suffixes: 4,
                ..Default::default()
            },
            CraftBase {
                id: "FourRingLake3".into(),
                name: "Penumbra Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                implicit: "+2 Prefix Modifiers allowed\n-2 Suffix Modifiers allowed".into(),
                max_prefixes: 5,
                max_suffixes: 1,
                ..Default::default()
            },
            CraftBase {
                id: "FourRingLake4".into(),
                name: "Tenebrous Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                implicit: "-2 Prefix Modifiers allowed\n+2 Suffix Modifiers allowed".into(),
                max_prefixes: 1,
                max_suffixes: 5,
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
                id: "FourAmuletB1c".into(),
                name: "Absent Amulet".into(),
                item_type: "Amulet".into(),
                tags: vec!["default".into(), "amulet".into()],
                implicit: "-1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
                max_prefixes: 2,
                max_suffixes: 2,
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
                    "chaos_implicit_skill".into(),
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
                id: "FourBodyStr10".into(),
                name: "Adorned Coat".into(),
                item_type: "Body Armour".into(),
                sub_type: "Armour".into(),
                tags: vec![
                    "armour".into(),
                    "body_armour".into(),
                    "str_armour".into(),
                    "default".into(),
                ],
                armour: 420.0,
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourBootsDexInt10".into(),
                name: "Satin Slippers".into(),
                item_type: "Boots".into(),
                tags: vec![
                    "armour".into(),
                    "boots".into(),
                    "dex_int_armour".into(),
                    "default".into(),
                ],
                evasion: 95.0,
                energy_shield: 45.0,
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "FourMace2H".into(),
                name: "Cultist Greathammer".into(),
                item_type: "Two Hand Mace".into(),
                tags: vec![
                    "mace".into(),
                    "weapon".into(),
                    "two_hand_weapon".into(),
                    "default".into(),
                ],
                phys_min: 70.0,
                phys_max: 110.0,
                aps: 1.05,
                crit: 5.0,
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "JewelStr".into(),
                name: "Ruby".into(),
                item_type: "Jewel".into(),
                tags: vec!["default".into(), "jewel".into(), "strjewel".into()],
                max_prefixes: 2,
                max_suffixes: 2,
                ..Default::default()
            },
        ];

        export.mods = vec![
            // Life tiers
            mk_mod(
                "IncreasedLife1",
                ModPoolKind::Item,
                "Prefix",
                "Hale",
                "IncreasedLife",
                1,
                &["+(10-19) to maximum Life"],
                &["body_armour", "boots", "ring", "amulet", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "IncreasedLife4",
                ModPoolKind::Item,
                "Prefix",
                "Stalwart",
                "IncreasedLife",
                24,
                &["+(40-59) to maximum Life"],
                &["body_armour", "boots", "ring", "amulet", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "IncreasedLife7",
                ModPoolKind::Item,
                "Prefix",
                "Rotund",
                "IncreasedLife",
                46,
                &["+(100-119) to maximum Life"],
                &["body_armour", "boots", "ring", "amulet", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "IncreasedLife8",
                ModPoolKind::Item,
                "Prefix",
                "Virile",
                "IncreasedLife",
                54,
                &["+(120-139) to maximum Life"],
                &["body_armour", "boots", "ring", "amulet", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "IncreasedLife13",
                ModPoolKind::Item,
                "Prefix",
                "Prime",
                "IncreasedLife",
                80,
                &["+(225-250) to maximum Life"],
                &["body_armour", "default"],
                &[1, 0],
                &[],
            ),
            // Low max-tier group for Max-Tier Retention testing (highest tier is iLv 25 < floor 35/50/40!)
            mk_mod(
                "LowCapMod1",
                ModPoolKind::Item,
                "Prefix",
                "Minor",
                "LowCapGroup",
                10,
                &["+(5-8) to Light Radius"],
                &["ring", "body_armour", "default"],
                &[1, 1, 0],
                &[],
            ),
            mk_mod(
                "LowCapMod2",
                ModPoolKind::Item,
                "Prefix",
                "Bright",
                "LowCapGroup",
                25,
                &["+(9-12) to Light Radius"],
                &["ring", "body_armour", "default"],
                &[1, 1, 0],
                &[],
            ),
            // Mana tiers
            mk_mod(
                "IncreasedMana2",
                ModPoolKind::Item,
                "Prefix",
                "Cobalt",
                "IncreasedMana",
                6,
                &["+(15-24) to maximum Mana"],
                &["ring", "amulet", "wand", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "IncreasedMana10",
                ModPoolKind::Item,
                "Prefix",
                "Mazarine",
                "IncreasedMana",
                65,
                &["+(125-149) to maximum Mana"],
                &["ring", "amulet", "wand", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            // Fire / Cold / Lightning / Chaos Res
            mk_mod(
                "FireResist1",
                ModPoolKind::Item,
                "Suffix",
                "of the Whelpling",
                "FireResistance",
                1,
                &["+(6-10)% to Fire Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "FireResist6",
                ModPoolKind::Item,
                "Suffix",
                "of the Volcano",
                "FireResistance",
                60,
                &["+(31-35)% to Fire Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "FireResist8",
                ModPoolKind::Item,
                "Suffix",
                "of Tzteosh",
                "FireResistance",
                82,
                &["+(41-45)% to Fire Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "ColdResist4",
                ModPoolKind::Item,
                "Suffix",
                "of the Yeti",
                "ColdResistance",
                38,
                &["+(21-25)% to Cold Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "ColdResist8",
                ModPoolKind::Item,
                "Suffix",
                "of Haast",
                "ColdResistance",
                82,
                &["+(41-45)% to Cold Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "LightningResist8",
                ModPoolKind::Item,
                "Suffix",
                "of Ephij",
                "LightningResistance",
                82,
                &["+(41-45)% to Lightning Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "ChaosResist6",
                ModPoolKind::Item,
                "Suffix",
                "of Bameth",
                "ChaosResistance",
                81,
                &["+(24-27)% to Chaos Resistance"],
                &["armour", "ring", "amulet", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            // Attributes
            mk_mod(
                "Strength2",
                ModPoolKind::Item,
                "Suffix",
                "of the Wrestler",
                "Strength",
                11,
                &["+(9-12) to Strength"],
                &["ring", "amulet", "str_armour", "mace", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "Strength6",
                ModPoolKind::Item,
                "Suffix",
                "of the Goliath",
                "Strength",
                55,
                &["+(25-27) to Strength"],
                &["ring", "amulet", "str_armour", "mace", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "Dexterity6",
                ModPoolKind::Item,
                "Suffix",
                "of the Leopard",
                "Dexterity",
                55,
                &["+(25-27) to Dexterity"],
                &["ring", "amulet", "dex_int_armour", "default"],
                &[1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "Intelligence6",
                ModPoolKind::Item,
                "Suffix",
                "of the Sage",
                "Intelligence",
                55,
                &["+(25-27) to Intelligence"],
                &["ring", "amulet", "int_armour", "wand", "default"],
                &[1, 1, 1, 1, 0],
                &[],
            ),
            mk_mod(
                "EssencePercentStrength1",
                ModPoolKind::Item,
                "Suffix",
                "of the Essence",
                "PercentageStrength",
                72,
                &["(7-10)% increased Strength"],
                &["default"],
                &[0],
                &[],
            ),
            mk_mod(
                "EssencePercentDexterity1",
                ModPoolKind::Item,
                "Suffix",
                "of the Essence",
                "PercentageDexterity",
                72,
                &["(7-10)% increased Dexterity"],
                &["default"],
                &[0],
                &[],
            ),
            mk_mod(
                "EssencePercentIntelligence1",
                ModPoolKind::Item,
                "Suffix",
                "of the Essence",
                "PercentageIntelligence",
                72,
                &["(7-10)% increased Intelligence"],
                &["default"],
                &[0],
                &[],
            ),
            // Defences (for EssenceDisplayDefences)
            mk_mod(
                "LocalIncreasedEnergyShieldPercent5",
                ModPoolKind::Item,
                "Prefix",
                "Dauntless",
                "LocalEnergyShieldPercent",
                54,
                &["(68-79)% increased Energy Shield"],
                &["int_armour", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "LocalIncreasedEvasionAndEnergyShield5_",
                ModPoolKind::Item,
                "Prefix",
                "Evanescent",
                "LocalEvasionAndEnergyShield",
                54,
                &["(68-79)% increased Evasion and Energy Shield"],
                &["dex_int_armour", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "LocalIncreasedPhysicalDamageReductionRatingPercent5",
                ModPoolKind::Item,
                "Prefix",
                "Thickened",
                "LocalPhysicalDamageReductionRatingPercent",
                54,
                &["(68-79)% increased Armour"],
                &["str_armour", "default"],
                &[1, 0],
                &[],
            ),
            // Boots movement speed
            mk_mod(
                "MovementVelocity6",
                ModPoolKind::Item,
                "Prefix",
                "Hellion's",
                "MovementVelocity",
                82,
                &["35% increased Movement Speed"],
                &["boots", "default"],
                &[1, 0],
                &[],
            ),
            // Weapon phys + hybrid phys/acc
            mk_mod(
                "LocalIncreasedPhysicalDamagePercent8",
                ModPoolKind::Item,
                "Prefix",
                "Merciless",
                "LocalPhysicalDamagePercent",
                82,
                &["(170-179)% increased Physical Damage"],
                &["weapon", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "LocalIncreasedPhysicalDamagePercentAndAccuracyRating3",
                ModPoolKind::Item,
                "Prefix",
                "Squire's",
                "LocalPhysicalDamagePercentAndAccuracyRating",
                23,
                &[
                    "(30-39)% increased Physical Damage",
                    "+(41-60) to Accuracy Rating",
                ],
                &["weapon", "default"],
                &[1, 0],
                &[],
            ),
            // Wand element-locked spell mods (dynamic negative blockers!)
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
            ),
            // Veiled mods (equipment vs non-equipment)
            mk_mod(
                "AbyssModRingUlamanPrefixLife",
                ModPoolKind::Veiled,
                "Prefix",
                "Ulaman's",
                "AbyssRingLife",
                65,
                &["+(60-80) to maximum Life"],
                &["ring", "default", "ulaman_mod"],
                &[1, 0, 1],
                &[],
            ),
            mk_mod(
                "HistoricAbyssJewelAttributesGrantExtraStrength",
                ModPoolKind::Veiled,
                "",
                "",
                "HistoricStr",
                1,
                &["Conquered Attribute Passive Skills also grant +(4-8) to Strength"],
                &["historic_abyss_jewel_1", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "UniqueHeartPrefixDamageGainedAsFire",
                ModPoolKind::Veiled,
                "",
                "",
                "HeartFire",
                1,
                &["Gain (9-15)% of Damage as Extra Fire Damage"],
                &["heart_unique_jewel_prefix", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "GenesisTreeBeltArchonEffect",
                ModPoolKind::Veiled,
                "Prefix",
                "Unshackling",
                "ArchonEffect",
                1,
                &["(20-39)% increased effect of Archon Buffs on you"],
                &["amulet", "ring", "breach_desecration", "default"],
                &[0, 0, 1, 0],
                &[],
            ),
            // Bloodmarked mods (including skill-granting!)
            mk_mod(
                "ConquerorsAmuletUnleash1",
                ModPoolKind::Bloodmarked,
                "Suffix",
                "of Blood",
                "ConquerorsUnleash",
                65,
                &["Grants Skill: Unleash"],
                &["amulet", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "ConquerorsBodyArmourWitheringPresence1",
                ModPoolKind::Bloodmarked,
                "Suffix",
                "of Blood",
                "ConquerorsWitheringPresence",
                65,
                &["Grants Skill: Withering Presence"],
                &["body_armour", "default"],
                &[1, 0],
                &[],
            ),
            mk_mod(
                "ConquerorsMarakethRingReservationEfficiency1",
                ModPoolKind::Bloodmarked,
                "Suffix",
                "of Blood",
                "ReservationEfficiency",
                65,
                &["(5-10)% increased Reservation Efficiency of Skills"],
                &["ring", "default"],
                &[1, 0],
                &[],
            ),
        ];

        export.essences = vec![
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
                name: "Greater Essence of the Body".into(),
                tier: "Greater".into(),
                tier_level: 60,
                essence_type: "Life".into(),
                mods: HashMap::from([
                    ("Body Armour".into(), "IncreasedLife8".into()),
                    ("Amulet".into(), "IncreasedLife7".into()),
                ]),
            },
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyGreaterEssenceDefences".into(),
                name: "Greater Essence of Enhancement".into(),
                tier: "Greater".into(),
                tier_level: 60,
                essence_type: "Defences".into(),
                mods: HashMap::from([
                    ("Body Armour".into(), "EssenceDisplayDefences3".into()),
                    ("Boots".into(), "EssenceDisplayDefences3".into()),
                ]),
            },
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyPerfectEssenceAttribute".into(),
                name: "Perfect Essence of the Infinite".into(),
                tier: "Perfect".into(),
                tier_level: 72,
                essence_type: "Attribute".into(),
                mods: HashMap::from([("Amulet".into(), "EssenceDisplayAttributes5".into())]),
            },
            CraftEssence {
                id: "Metadata/Items/Currency/CurrencyCorruptedEssenceAbyss".into(),
                name: "Essence of the Abyss".into(),
                tier: "Corrupted".into(),
                tier_level: 1,
                essence_type: "Abyss".into(),
                mods: HashMap::new(),
            },
        ];

        CraftPool::from_export(export)
    }

    // =======================================================================
    // PART A: 50+ GOLDEN PoE 2 1.0 MECHANICS UNIT TESTS
    // =======================================================================

    #[test]
    fn g01_no_orb_of_scouring_restart_uses_fresh_base() {
        let pool = build_test_pool();
        let state = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+45 to maximum Life\n",
            Some(&pool),
        );
        assert!(
            validate_action(
                &state,
                &CraftAction::RestartFreshBase,
                RulesConfig::default()
            )
            .legal
        );
        // Verify CurrencyOrb JSON deserialization rejects any nonexistent "Scouring" variant.
        assert!(serde_json::from_str::<CurrencyOrb>("\"Scouring\"").is_err());
    }

    #[test]
    fn g02_ordered_weight_key_withered_wand_blocks_fire_allows_chaos() {
        let pool = build_test_pool();
        let base = pool.find_base("Withered Wand").unwrap();
        let tags: HashSet<&str> = pool.base_tags_iter(base).collect();
        let fire = pool
            .find_mod("GlobalFireSpellGemsLevelWeaponPrefix4")
            .unwrap();
        let cold = pool
            .find_mod("GlobalColdSpellGemsLevelWeaponPrefix4")
            .unwrap();
        let chaos = pool
            .find_mod("GlobalChaosSpellGemsLevelWeaponPrefix4")
            .unwrap();
        assert!(!pool.is_mod_eligible(fire, &tags));
        assert!(!pool.is_mod_eligible(cold, &tags));
        assert!(pool.is_mod_eligible(chaos, &tags));
    }

    #[test]
    fn g03_dynamic_added_tags_from_existing_fire_mod_block_cold_and_chaos() {
        let pool = build_test_pool();
        let raw = "Item Class: Wands\nRarity: Rare\nPyre Branch\nAttuned Wand\n--------\nItem Level: 81\n--------\n{ Prefix Modifier \"Immolating\" (Tier: 1) }\n+4 to Level of all Fire Spell Skills\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        let tags = state.effective_tag_refs();
        assert!(tags.contains("no_cold_spell_mods"));
        assert!(tags.contains("no_chaos_spell_mods"));
        let cold = pool
            .find_mod("GlobalColdSpellGemsLevelWeaponPrefix4")
            .unwrap();
        let chaos = pool
            .find_mod("GlobalChaosSpellGemsLevelWeaponPrefix4")
            .unwrap();
        assert!(!pool.is_mod_eligible(cold, &tags));
        assert!(!pool.is_mod_eligible(chaos, &tags));
    }

    #[test]
    fn g04_dusk_ring_4p_2s_caps_and_open_slots() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nShadow Coil\nDusk Ring\n--------\nItem Level: 82\n--------\n+1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life\n{ Prefix Modifier \"Mazarine\" (Tier: 2) }\n+135(125-149) to maximum Mana\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+43(41-45)% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44(41-45)% to Cold Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        assert_eq!((state.max_prefixes, state.max_suffixes), (4, 2));
        assert_eq!((state.open_prefixes, state.open_suffixes), (2, 0));
    }

    #[test]
    fn g05_gloam_ring_2p_4s_caps() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nNight Band\nGloam Ring\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\n+1 Suffix Modifier allowed (implicit)\n--------\n+110 to maximum Life\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        assert_eq!((state.max_prefixes, state.max_suffixes), (2, 4));
    }

    #[test]
    fn g06_penumbra_5p_1s_and_tenebrous_1p_5s() {
        let pool = build_test_pool();
        assert_eq!(
            pool.max_affix_caps("Penumbra Ring", "Ring", "Rare", &[]),
            (5, 1)
        );
        assert_eq!(
            pool.max_affix_caps("Tenebrous Ring", "Ring", "Rare", &[]),
            (1, 5)
        );
    }

    #[test]
    fn g07_absent_amulet_2p_2s_and_jewel_2p_2s() {
        let pool = build_test_pool();
        assert_eq!(
            pool.max_affix_caps("Absent Amulet", "Amulet", "Rare", &[]),
            (2, 2)
        );
        assert_eq!(pool.max_affix_caps("Ruby", "Jewel", "Rare", &[]), (2, 2));
    }

    #[test]
    fn g08_alchemy_splits_respect_non_3_3_caps() {
        assert_eq!(alchemy_affix_splits(3, 3), vec![(1, 3), (2, 2), (3, 1)]);
        assert_eq!(alchemy_affix_splits(4, 2), vec![(2, 2), (3, 1)]);
        assert_eq!(alchemy_affix_splits(5, 1), vec![(3, 1)]);
        assert_eq!(alchemy_affix_splits(2, 2), vec![(2, 2)]);
    }

    #[test]
    fn g09_orb_level_floors_exact_values() {
        assert_eq!(orb_level_floor(CurrencyOrb::Transmutation), None);
        assert_eq!(orb_level_floor(CurrencyOrb::GreaterTransmutation), Some(44));
        assert_eq!(orb_level_floor(CurrencyOrb::PerfectTransmutation), Some(70));
        assert_eq!(orb_level_floor(CurrencyOrb::Augmentation), None);
        assert_eq!(orb_level_floor(CurrencyOrb::GreaterAugmentation), Some(44));
        assert_eq!(orb_level_floor(CurrencyOrb::PerfectAugmentation), Some(70));
        assert_eq!(orb_level_floor(CurrencyOrb::Regal), None);
        assert_eq!(orb_level_floor(CurrencyOrb::GreaterRegal), Some(35));
        assert_eq!(orb_level_floor(CurrencyOrb::PerfectRegal), Some(50));
        assert_eq!(orb_level_floor(CurrencyOrb::Exalted), None);
        assert_eq!(orb_level_floor(CurrencyOrb::GreaterExalted), Some(35));
        assert_eq!(orb_level_floor(CurrencyOrb::PerfectExalted), Some(50));
        assert_eq!(orb_level_floor(CurrencyOrb::Chaos), None);
        assert_eq!(orb_level_floor(CurrencyOrb::GreaterChaos), Some(35));
        assert_eq!(orb_level_floor(CurrencyOrb::PerfectChaos), Some(50));
        assert_eq!(
            orb_level_floor(CurrencyOrb::AbyssalBone(AbyssalBoneTier::Gnawed)),
            None
        );
        assert_eq!(
            orb_level_floor(CurrencyOrb::AbyssalBone(AbyssalBoneTier::Preserved)),
            None
        );
        assert_eq!(
            orb_level_floor(CurrencyOrb::AbyssalBone(AbyssalBoneTier::Ancient)),
            Some(40)
        );
    }

    #[test]
    fn g10_floor_filtering_greater_exalt_35_strips_low_tiers() {
        let pool = build_test_pool();
        let life_mods = pool.mods_in_group("IncreasedLife");
        let filtered = filter_mods_with_floor_and_retention(&life_mods, 82, Some(35));
        assert!(!filtered.iter().any(|m| m.level < 35));
        assert!(filtered.iter().any(|m| m.id == "IncreasedLife7"));
        assert!(filtered.iter().any(|m| m.id == "IncreasedLife8"));
    }

    #[test]
    fn g11_floor_filtering_perfect_exalt_50_strips_below_50() {
        let pool = build_test_pool();
        let life_mods = pool.mods_in_group("IncreasedLife");
        let filtered = filter_mods_with_floor_and_retention(&life_mods, 82, Some(50));
        assert!(!filtered.iter().any(|m| m.id == "IncreasedLife7")); // lvl 46 stripped
        assert!(filtered.iter().any(|m| m.id == "IncreasedLife8")); // lvl 54 kept
    }

    #[test]
    fn g12_max_tier_retention_keeps_highest_tier_when_group_max_below_floor() {
        let pool = build_test_pool();
        let low_group = pool.mods_in_group("LowCapGroup"); // tiers at lvl 10 and lvl 25
        // Floor = 50 (Perfect Exalt) -> group MUST NOT be deleted; retain lvl 25 tier!
        let retained_50 = filter_mods_with_floor_and_retention(&low_group, 82, Some(50));
        assert_eq!(retained_50.len(), 1);
        assert_eq!(retained_50[0].id, "LowCapMod2");
        assert_eq!(retained_50[0].level, 25);

        // Floor = 40 (Ancient Bone) -> same retention!
        let retained_40 = filter_mods_with_floor_and_retention(&low_group, 82, Some(40));
        assert_eq!(retained_40.len(), 1);
        assert_eq!(retained_40[0].id, "LowCapMod2");

        // Floor = 70 (Perfect Augment) at ilvl 18 -> retain highest tier <= 18 (lvl 10)!
        let retained_70_low_ilvl = filter_mods_with_floor_and_retention(&low_group, 18, Some(70));
        assert_eq!(retained_70_low_ilvl.len(), 1);
        assert_eq!(retained_70_low_ilvl[0].id, "LowCapMod1");
    }

    #[test]
    fn g13_gnawed_bone_capped_at_ilvl_64() {
        let pool = build_test_pool();
        let rare_65 = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 65\n--------\n+45 to maximum Life\n",
            Some(&pool),
        );
        let rare_64 = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 64\n--------\n+45 to maximum Life\n",
            Some(&pool),
        );
        let act = CraftAction::DesecrateApply {
            bone: AbyssalBoneTier::Gnawed,
            omens: DesecrateApplyOmens::default(),
        };
        assert!(!validate_action(&rare_65, &act, RulesConfig::default()).legal);
        assert!(validate_action(&rare_64, &act, RulesConfig::default()).legal);
    }

    #[test]
    fn g14_preserved_and_ancient_bones_work_at_ilvl_82() {
        let pool = build_test_pool();
        let rare_82 = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+45 to maximum Life\n",
            Some(&pool),
        );
        for bone in [AbyssalBoneTier::Preserved, AbyssalBoneTier::Ancient] {
            let act = CraftAction::DesecrateApply {
                bone,
                omens: DesecrateApplyOmens::default(),
            };
            assert!(validate_action(&rare_82, &act, RulesConfig::default()).legal);
        }
    }

    #[test]
    fn g15_max_one_desecrated_mod_per_item() {
        let pool = build_test_pool();
        let already = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+70 to maximum Life (desecrated)\n+42% to Fire Resistance\n",
            Some(&pool),
        );
        let act = CraftAction::DesecrateApply {
            bone: AbyssalBoneTier::Ancient,
            omens: DesecrateApplyOmens::default(),
        };
        assert!(!validate_action(&already, &act, RulesConfig::default()).legal);
    }

    #[test]
    fn g16_sinistral_erasure_alone_is_random_prefix_not_lowest_ilvl() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Hale\" (Tier: 8) }\n+15(10-19) to maximum Life\n{ Prefix Modifier \"Mazarine\" (Tier: 2) }\n+140(125-149) to maximum Mana\n{ Suffix Modifier \"of the Whelpling\" (Tier: 8) }\n+8(6-10)% to Fire Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        // Sinistral Erasure ALONE -> 50/50 random Prefix (ignores suffix AND does NOT target lowest ilvl!)
        let dist_alone = chaos_removal_distribution(
            &state,
            ChaosOmens {
                whittling: false,
                erasure: Some(SideOmen::Sinistral),
            },
        );
        assert_eq!(dist_alone.len(), 2);
        assert!((dist_alone[0].1 - 0.5).abs() < 1e-9);
        assert!((dist_alone[1].1 - 0.5).abs() < 1e-9);
    }

    #[test]
    fn g17_whittling_plus_sinistral_erasure_targets_lowest_ilvl_prefix() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Stalwart\" (Tier: 5) }\n+50(40-59) to maximum Life\n{ Prefix Modifier \"Mazarine\" (Tier: 2) }\n+140(125-149) to maximum Mana\n{ Suffix Modifier \"of the Whelpling\" (Tier: 8) }\n+8(6-10)% to Fire Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        // Whittling alone targets iLv 1 Suffix (index 2).
        let w_only = chaos_removal_distribution(
            &state,
            ChaosOmens {
                whittling: true,
                erasure: None,
            },
        );
        assert_eq!(w_only, vec![(2, 1.0)]);

        // Whittling + Sinistral Erasure targets iLv 24 Prefix (index 0), ignoring iLv 1 Suffix!
        let w_sin = chaos_removal_distribution(
            &state,
            ChaosOmens {
                whittling: true,
                erasure: Some(SideOmen::Sinistral),
            },
        );
        assert_eq!(w_sin, vec![(0, 1.0)]);
    }

    #[test]
    fn g18_whittling_ignores_fractured_lowest_ilvl_mod() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Fractured Prefix Modifier \"Hale\" (Tier: 8) }\n+15(10-19) to maximum Life (fractured)\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        let w = state.whittling_target();
        assert_eq!(w.target_indices, vec![1]);
        assert_eq!(w.target_ilvl, Some(46));
    }

    #[test]
    fn g19_whittling_handles_exact_ilvl_tie() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+43(41-45)% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+42(41-45)% to Cold Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        let w = state.whittling_target();
        assert!(w.is_tie);
        assert_eq!(w.target_indices, vec![0, 1]);
        assert_eq!(w.target_ilvl, Some(82));
        let dist = chaos_removal_distribution(
            &state,
            ChaosOmens {
                whittling: true,
                erasure: None,
            },
        );
        assert_eq!(dist, vec![(0, 0.5), (1, 0.5)]);
    }

    #[test]
    fn g20_whittling_emits_red_warning_on_unrevealed_desecrated() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n+44% to Fire Resistance\nDesecrated Suffix\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        let w = state.whittling_target();
        assert!(w.blocked_by_unrevealed_desecrated);
        assert!(w.warning.is_some());
        let warnings = state.safety_warnings();
        assert!(
            warnings
                .iter()
                .any(|sw| sw.code == "UNREVEALED_DESECRATED_WHITTLE"
                    && sw.severity == SafetySeverity::Critical)
        );
    }

    #[test]
    fn g21_chaos_add_slot_can_roll_either_side_when_not_full() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+43(41-45)% to Cold Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool)); // 1P/2S on 3P/3S -> 2P/1S open
        let sides = chaos_add_possible_slots(&state, AffixSlot::Prefix);
        assert_eq!(sides, vec![AffixSlot::Prefix, AffixSlot::Suffix]);
    }

    #[test]
    fn g22_fracture_1_in_3_trick_with_unrevealed_desecrated() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n+44% to Fire Resistance\n+43% to Cold Resistance\nDesecrated Prefix\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        let frac = evaluate_fracturing_orb(&state);
        assert!(frac.eligible);
        assert_eq!(frac.total_explicit_mods, 4);
        assert_eq!(frac.fracturable_mod_indices, vec![0, 1, 2]);
        assert!((frac.per_mod_probability - (1.0 / 3.0)).abs() < 1e-9);
        assert!(frac.uses_unrevealed_desecrated_trick);
    }

    #[test]
    fn g23_fracture_normal_4_mods_is_1_in_4() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n+44% to Fire Resistance\n+43% to Cold Resistance\n+26% to Chaos Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        let frac = evaluate_fracturing_orb(&state);
        assert!(frac.eligible);
        assert_eq!(frac.fracturable_mod_indices.len(), 4);
        assert!((frac.per_mod_probability - 0.25).abs() < 1e-9);
        assert!(!frac.uses_unrevealed_desecrated_trick);
    }

    #[test]
    fn g24_fracture_rejects_3_mods_or_already_fractured() {
        let pool = build_test_pool();
        let three = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n+44% to Fire Resistance\n+43% to Cold Resistance\n",
            Some(&pool),
        );
        assert!(!evaluate_fracturing_orb(&three).eligible);

        let already_frac = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life (fractured)\n+44% to Fire Resistance\n+43% to Cold Resistance\n+26% to Chaos Resistance\n",
            Some(&pool),
        );
        assert!(!evaluate_fracturing_orb(&already_frac).eligible);
    }

    #[test]
    fn g25_abyssal_echoes_single_target_is_1_minus_1_minus_p3_squared() {
        // 10 equal-weight groups, 1 target -> p3 = 3/10 = 0.3
        let weights = vec![1.0; 10];
        let p3 = unveil_3_without_replacement_prob(&weights, &[0]);
        assert!((p3 - 0.3).abs() < 1e-12);
        let p_echoes = abyssal_echoes_single_target_prob(p3);
        // Exact commit-or-discard reroll = 1 - 0.7^2 = 0.51 (NOT 6/10 = 0.60!)
        assert!((p_echoes - 0.51).abs() < 1e-12);
        assert!((p_echoes - 0.60).abs() > 0.08);
    }

    #[test]
    fn g26_abyssal_echoes_optimal_stopping_keep_iff_ge_expected_max() {
        // 4 equal-weight groups with utilities [100, 50, 10, 0]
        // 4 subsets of size 3:
        // {100,50,10}->max 100, {100,50,0}->max 100, {100,10,0}->max 100, {50,10,0}->max 50
        // E[max(U)] = (3*100 + 1*50)/4 = 87.5
        // With Echoes: if batch 1 max == 50 (< 87.5), reroll -> gets 87.5; if max == 100, keep -> 100.
        // EV with echoes = 0.75 * 100 + 0.25 * 87.5 = 96.875; reroll_prob = 0.25!
        let res = abyssal_echoes_optimal_stopping(&[1.0, 1.0, 1.0, 1.0], &[100.0, 50.0, 10.0, 0.0]);
        assert!((res.ev_without_echoes - 87.5).abs() < 1e-9);
        assert!((res.keep_threshold - 87.5).abs() < 1e-9);
        assert!((res.reroll_prob - 0.25).abs() < 1e-9);
        assert!((res.ev_with_echoes - 96.875).abs() < 1e-9);
    }

    #[test]
    fn g27_unveil_3_without_replacement_weighted_plackett_luce() {
        // Weights [2, 1, 1, 1] (total 5), target = index 0 (weight 2)
        // P(miss) = P(all 3 drawn from {1,1,1}) = (3/5)*(2/4)*(1/3) = 6/60 = 0.1
        // P(hit) = 0.9
        let p = unveil_3_without_replacement_prob(&[2.0, 1.0, 1.0, 1.0], &[0]);
        assert!((p - 0.9).abs() < 1e-12);
    }

    #[test]
    fn g28_lesser_normal_greater_essences_are_magic_only_and_reject_crystallisation() {
        let pool = build_test_pool();
        let magic = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRuby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let rare = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        for tier in [
            EssenceTier::Lesser,
            EssenceTier::Normal,
            EssenceTier::Greater,
        ] {
            let ok_act = CraftAction::Essence {
                tier,
                essence_name: "Greater Essence of the Body".into(),
                target_slot: AffixSlot::Prefix,
                omens: EssenceOmens::default(),
            };
            assert!(validate_action(&magic, &ok_act, RulesConfig::default()).legal);
            assert!(!validate_action(&rare, &ok_act, RulesConfig::default()).legal);

            let bad_cryst = CraftAction::Essence {
                tier,
                essence_name: "Greater Essence of the Body".into(),
                target_slot: AffixSlot::Prefix,
                omens: EssenceOmens {
                    crystallisation: Some(SideOmen::Sinistral),
                },
            };
            assert!(!validate_action(&magic, &bad_cryst, RulesConfig::default()).legal);
        }
    }

    #[test]
    fn g29_perfect_and_corrupted_essences_are_rare_only_and_support_crystallisation() {
        let pool = build_test_pool();
        let magic = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Magic\nSolar Amulet of Tzteosh\n--------\nItem Level: 82\n--------\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let rare = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Rare\nTest Torc\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n",
            Some(&pool),
        );
        for tier in [EssenceTier::Perfect, EssenceTier::Corrupted] {
            let act = CraftAction::Essence {
                tier,
                essence_name: "Perfect Essence of the Infinite".into(),
                target_slot: AffixSlot::Suffix,
                omens: EssenceOmens {
                    crystallisation: Some(SideOmen::Sinistral),
                },
            };
            assert!(!validate_action(&magic, &act, RulesConfig::default()).legal);
            assert!(validate_action(&rare, &act, RulesConfig::default()).legal);
        }
    }

    #[test]
    fn g30_crystallisation_blocks_when_target_side_full_and_removes_opposite_side() {
        let pool = build_test_pool();
        let full_suffixes = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Rare\nTest Torc\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44(41-45)% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44(41-45)% to Lightning Resistance\n",
            Some(&pool),
        );
        // Suffixes full (3/3); Sinistral Crystallisation removes a Prefix -> NO room for Suffix Essence!
        let bad = CraftAction::Essence {
            tier: EssenceTier::Perfect,
            essence_name: "Perfect Essence of the Infinite".into(),
            target_slot: AffixSlot::Suffix,
            omens: EssenceOmens {
                crystallisation: Some(SideOmen::Sinistral),
            },
        };
        assert!(!validate_action(&full_suffixes, &bad, RulesConfig::default()).legal);

        // Dextral Crystallisation removes a Suffix -> frees room for Suffix Essence!
        let good = CraftAction::Essence {
            tier: EssenceTier::Perfect,
            essence_name: "Perfect Essence of the Infinite".into(),
            target_slot: AffixSlot::Suffix,
            omens: EssenceOmens {
                crystallisation: Some(SideOmen::Dextral),
            },
        };
        assert!(validate_action(&full_suffixes, &good, RulesConfig::default()).legal);
    }

    #[test]
    fn g31_legacy_homogenising_omens_gated_off_by_default() {
        let pool = build_test_pool();
        let rare = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
            Some(&pool),
        );
        let magic = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRotund Ruby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
            Some(&pool),
        );
        let homog_ex = CraftAction::Exalt {
            orb: CurrencyOrb::Exalted,
            omens: ExaltOmens {
                legacy_homogenising: true,
                ..Default::default()
            },
        };
        let homog_regal = CraftAction::Regal {
            orb: CurrencyOrb::Regal,
            omens: RegalOmens {
                legacy_homogenising_coronation: true,
            },
        };
        let default_cfg = RulesConfig::default();
        assert!(!default_cfg.allow_legacy_standard_omens);
        assert!(!validate_action(&rare, &homog_ex, default_cfg).legal);
        assert!(!validate_action(&magic, &homog_regal, default_cfg).legal);

        let std_cfg = RulesConfig {
            allow_legacy_standard_omens: true,
        };
        assert!(validate_action(&rare, &homog_ex, std_cfg).legal);
        assert!(validate_action(&magic, &homog_regal, std_cfg).legal);
    }

    #[test]
    fn g32_orthogonal_exalt_omen_stacking_and_greater_exaltation_slot_warning() {
        let pool = build_test_pool();
        let ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nQuality (Life and Mana Modifiers): +20% (augmented)\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life\n{ Prefix Modifier \"Mazarine\" (Tier: 2) }\n+135(125-149) to maximum Mana\n",
            Some(&pool),
        );
        // Only 1 open Prefix -> Sinistral + GreaterExaltation + Catalysing is legal with a 1-slot note!
        let act = CraftAction::Exalt {
            orb: CurrencyOrb::GreaterExalted,
            omens: ExaltOmens {
                side: Some(SideOmen::Sinistral),
                greater_exaltation: true,
                catalysing: true,
                legacy_homogenising: false,
            },
        };
        let leg = validate_action(&ring, &act, RulesConfig::default());
        assert!(leg.legal);
        assert!(!leg.notes.is_empty());

        // 3 open Suffixes -> Dextral + GreaterExaltation + Catalysing has full value (no warning note).
        let act_suf = CraftAction::Exalt {
            orb: CurrencyOrb::GreaterExalted,
            omens: ExaltOmens {
                side: Some(SideOmen::Dextral),
                greater_exaltation: true,
                catalysing: true,
                legacy_homogenising: false,
            },
        };
        let leg_suf = validate_action(&ring, &act_suf, RulesConfig::default());
        assert!(leg_suf.legal);
        assert!(leg_suf.notes.is_empty());
    }

    #[test]
    fn g33_catalysing_exaltation_rejects_non_jewellery_or_zero_catalyst() {
        let pool = build_test_pool();
        let body = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nTest Chest\nVile Robe\n--------\nQuality: +20% (augmented)\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
            Some(&pool),
        );
        let q0_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
            Some(&pool),
        );
        let cat_ex = CraftAction::Exalt {
            orb: CurrencyOrb::Exalted,
            omens: ExaltOmens {
                catalysing: true,
                ..Default::default()
            },
        };
        assert!(!validate_action(&body, &cat_ex, RulesConfig::default()).legal);
        assert!(!validate_action(&q0_ring, &cat_ex, RulesConfig::default()).legal);
    }

    #[test]
    fn g34_omen_of_light_annuls_only_desecrated_mod_deterministically() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n+70 to maximum Life (desecrated)\n+44% to Fire Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        assert!(
            validate_action(
                &state,
                &CraftAction::Annul {
                    omen: Some(AnnulOmen::Light)
                },
                RulesConfig::default()
            )
            .legal
        );
        let dist = annul_removal_distribution(&state, Some(AnnulOmen::Light));
        assert_eq!(dist, vec![(1, 1.0)]);
    }

    #[test]
    fn g35_annul_sinistral_dextral_respect_fractured_mods() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Fractured Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life (fractured)\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        assert!(
            !validate_action(
                &state,
                &CraftAction::Annul {
                    omen: Some(AnnulOmen::SinistralAnnulment)
                },
                RulesConfig::default()
            )
            .legal
        );
        assert!(
            validate_action(
                &state,
                &CraftAction::Annul {
                    omen: Some(AnnulOmen::DextralAnnulment)
                },
                RulesConfig::default()
            )
            .legal
        );
        assert_eq!(
            annul_removal_distribution(&state, Some(AnnulOmen::DextralAnnulment)),
            vec![(1, 1.0)]
        );
    }

    #[test]
    fn g36_bloodmark_skill_triggers_hard_red_runeforge_warning() {
        let pool = build_test_pool();
        let raw = "Item Class: Amulets\nRarity: Rare\nCrimson Torc\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Blood\" (Tier: 1) }\nGrants Skill: Unleash\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        assert!(state.has_bloodmarked_skill());
        let warnings = state.safety_warnings();
        let bm = warnings
            .iter()
            .find(|w| w.code == "BLOODMARK_RUNEFORGE_HAZARD")
            .expect("must emit bloodmark runeforge hazard");
        assert_eq!(bm.severity, SafetySeverity::Critical);
        assert!(bm.detail.contains("Do NOT Runeforge this item"));
    }

    #[test]
    fn g37_non_skill_bloodmark_does_not_false_alarm_runeforge_skill_guard() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nCrimson Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Blood\" (Tier: 1) }\n8(5-10)% increased Reservation Efficiency of Skills\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        assert!(!state.has_bloodmarked_skill());
        assert!(
            !state
                .safety_warnings()
                .iter()
                .any(|w| w.code == "BLOODMARK_RUNEFORGE_HAZARD")
        );
    }

    #[test]
    fn g38_pre_sanctify_4_point_checklist_flags_all_missing_steps_on_amulet_and_body() {
        let pool = build_test_pool();
        let raw_amulet = "Item Class: Amulets\nRarity: Rare\nRaw Torc\nSolar Amulet\n--------\nItem Level: 82\n--------\n+12 to Spirit (implicit)\n--------\n+110 to maximum Life\n";
        let st_amu = CraftItemState::parse(raw_amulet, Some(&pool));
        let cl_amu = st_amu.pre_lock_checklist();
        assert_eq!(cl_amu.len(), 4);
        assert!(!cl_amu[0].passed); // Quality 0/20
        assert!(!cl_amu[1].applicable); // Amulet has 0 standard sockets
        assert!(cl_amu[2].applicable && !cl_amu[2].passed); // Missing Anoint!

        let raw_body = "Item Class: Body Armours\nRarity: Rare\nRaw Robe\nVile Robe\n--------\nQuality: +12% (augmented)\nSockets: S\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n";
        let st_body = CraftItemState::parse(raw_body, Some(&pool));
        let cl_body = st_body.pre_lock_checklist();
        assert!(!cl_body[0].passed); // 12% < 20%
        assert!(!cl_body[1].passed); // 1/2 sockets
        assert!(!cl_body[2].applicable); // Not an amulet
        assert!(!cl_body[3].passed); // 0/2 runes filled
    }

    #[test]
    fn g39_pre_sanctify_4_point_checklist_passes_when_fully_prepped() {
        let pool = build_test_pool();
        let prepped_body = "Item Class: Body Armours\nRarity: Rare\nFinished Robe\nVile Robe\n--------\nQuality: +20% (augmented)\nSockets: S S\n--------\nItem Level: 82\n--------\n+12% to Fire Resistance (rune)\n+12% to Cold Resistance (rune)\n--------\n+230 to maximum Life\n";
        let st = CraftItemState::parse(prepped_body, Some(&pool));
        assert!(st.pre_lock_checklist().iter().all(|c| c.passed));

        let prepped_amu = "Item Class: Amulets\nRarity: Rare\nFinished Torc\nSolar Amulet\n--------\nQuality (Life and Mana Modifiers): +20% (augmented)\n--------\nItem Level: 82\n--------\nAllocates Fast Acting Toxins (enchant)\n--------\n+15 to Spirit (implicit)\n--------\n+110 to maximum Life\n";
        let st2 = CraftItemState::parse(prepped_amu, Some(&pool));
        assert!(st2.pre_lock_checklist().iter().all(|c| c.passed));
    }

    #[test]
    fn g40_breach_ring_max_quality_is_40_percent() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nBreach Band\nBreach Ring\n--------\nQuality (Life and Mana Modifiers): +20% (augmented)\n--------\nItem Level: 82\n--------\n+20% to Maximum Quality (implicit)\n--------\n+110 to maximum Life\n";
        let st = CraftItemState::parse(raw, Some(&pool));
        assert_eq!(st.max_quality, 40);
        assert!(!st.pre_lock_checklist()[0].passed); // 20/40 not maxed!
    }

    #[test]
    fn g41_hybrid_ambiguity_detector_warns_on_plain_ctrl_c_clears_on_alt_ctrl_c() {
        let pool = build_test_pool();
        let plain = "Item Class: Two Hand Maces\nRarity: Rare\nCrush Maul\nCultist Greathammer\n--------\nItem Level: 82\n--------\n205% increased Physical Damage\n+52 to Accuracy Rating\n";
        let st_plain = CraftItemState::parse(plain, Some(&pool));
        assert!(st_plain.hybrid_ambiguous);
        assert_eq!(
            st_plain.hybrid_warning.as_deref(),
            Some(
                "Press Alt+Ctrl+C so Whittling checks the exact mod level instead of guessing merged hybrid lines."
            )
        );

        let advanced = "Item Class: Two Hand Maces\nRarity: Rare\nCrush Maul\nCultist Greathammer\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Merciless\" (Tier: 1) }\n175(170-179)% increased Physical Damage\n{ Prefix Modifier \"Squire's\" (Tier: 6) }\n35(30-39)% increased Physical Damage\n+52(41-60) to Accuracy Rating\n";
        let st_adv = CraftItemState::parse(advanced, Some(&pool));
        assert!(!st_adv.hybrid_ambiguous);
        assert!(st_adv.hybrid_warning.is_none());
        let w = st_adv.whittling_target();
        assert_eq!(w.target_indices, vec![1]);
        assert_eq!(w.target_ilvl, Some(23));
    }

    #[test]
    fn g42_corrupted_mirrored_sanctified_are_hard_uncraftable() {
        let pool = build_test_pool();
        for flag in ["Corrupted", "Mirrored", "Sanctified"] {
            let raw = format!(
                "Item Class: Rings\nRarity: Rare\nLocked Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n--------\n{flag}\n"
            );
            let st = CraftItemState::parse(&raw, Some(&pool));
            assert!(!st.is_craftable(), "{flag} must be uncraftable");
            assert!(
                !validate_action(
                    &st,
                    &CraftAction::Exalt {
                        orb: CurrencyOrb::Exalted,
                        omens: ExaltOmens::default()
                    },
                    RulesConfig::default()
                )
                .legal
            );
        }
    }

    #[test]
    fn g43_abyssal_lord_omen_tag_mapping() {
        assert_eq!(AbyssalLordOmen::Liege.required_tag(), "amanamu_mod");
        assert_eq!(AbyssalLordOmen::Sovereign.required_tag(), "ulaman_mod");
        assert_eq!(AbyssalLordOmen::Blackblooded.required_tag(), "kurgal_mod");
    }

    #[test]
    fn g44_essence_display_defences_and_attributes_and_abyss_in_service_report() {
        let pool = build_test_pool();
        let mut svc = CraftService::new();
        svc.pool = Some(Arc::new(pool));
        assert!(svc.pool_arc().is_some());
        let magic_robe = "Item Class: Body Armours\nRarity: Magic\nPrime Vile Robe\n--------\nItem Level: 82\n--------\n+230 to maximum Life\n";
        let report = svc.analyze_item(magic_robe);
        let enh = report
            .available_essences
            .iter()
            .find(|e| e.essence_name == "Greater Essence of Enhancement")
            .expect("should resolve Defence essence for Vile Robe");
        assert!(enh.applies_to_current_rarity);
        assert_eq!(
            enh.mod_ids,
            vec!["LocalIncreasedEnergyShieldPercent5".to_string()]
        );
        // Existing `IncreasedLife` group on `magic_robe` must exclude `Greater Essence of the Body`!
        assert!(
            !report
                .available_essences
                .iter()
                .any(|e| e.essence_name == "Greater Essence of the Body"),
            "existing IncreasedLife group must exclude Greater Essence of the Body"
        );
    }

    #[test]
    fn g45_base_eval_ilvl_80_wand_and_missed_ilvl_79_wand() {
        let pool = build_test_pool();
        let w80 = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Normal\nAttuned Wand\n--------\nItem Level: 80\n",
            Some(&pool),
        );
        assert!(w80.worth_crafting);
        assert_eq!(w80.badge, "CRAFT BASE!");
        assert!(
            w80.unlocked_highlights
                .iter()
                .any(|h| h.contains("T1 Spell"))
        );
        assert!(
            w80.unlocked_highlights
                .iter()
                .any(|h| h.contains("+4 Ele Spell"))
        );

        let w79 = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Normal\nBone Wand\n--------\nItem Level: 79\n",
            Some(&pool),
        );
        assert!(
            w79.missed_breakpoints
                .iter()
                .any(|m| m.contains("iLv 79: 1 short of T1 Spell"))
        );
    }

    #[test]
    fn g46_base_eval_ilvl_82_boots_and_magic_canvas() {
        let pool = build_test_pool();
        let boots82 = evaluate_base_craft_hint_raw(
            "Item Class: Boots\nRarity: Normal\nSatin Slippers\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        assert!(boots82.worth_crafting);
        assert_eq!(boots82.badge, "CRAFT BASE!");
        assert!(
            boots82
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("35% Move Speed"))
        );

        let magic_boots = evaluate_base_craft_hint_raw(
            "Item Class: Boots\nRarity: Magic\nHellion's Satin Slippers\n--------\nItem Level: 82\n--------\n35% increased Movement Speed\n",
            Some(&pool),
        );
        assert!(magic_boots.worth_crafting);
        assert_eq!(magic_boots.badge, "MAGIC CANVAS");
    }

    #[test]
    fn g47_base_eval_unidentified_drop_tier_vs_ilvl_note() {
        let pool = build_test_pool();
        let unid = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Rare\nWithered Wand (Tier 5)\n--------\nItem Level: 81\n--------\nUnidentified\n",
            Some(&pool),
        );
        let note = unid.drop_tier_note.expect("must emit drop_tier_note");
        assert!(note.contains("Tier 5"));
        assert!(note.contains("iLv 81"));
        assert!(note.contains("Future crafting always uses Item Level"));
    }

    #[test]
    fn g48_base_eval_silent_on_low_ilvl_vendor_junk() {
        let pool = build_test_pool();
        let junk = evaluate_base_craft_hint_raw(
            "Item Class: Body Armours\nRarity: Normal\nAdorned Coat\n--------\nItem Level: 42\n",
            Some(&pool),
        );
        assert!(!junk.worth_crafting);
        assert!(junk.badge.is_empty());
        assert!(junk.headline.is_empty());
    }

    #[test]
    fn g49_veiled_pool_on_equipment_excludes_historic_heart_genesis() {
        let mut svc = CraftService::new();
        svc.pool = Some(Arc::new(build_test_pool()));
        let rep = svc.analyze_item(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
        );
        assert!(
            rep.prefix_pool
                .iter()
                .any(|e| e.mod_id == "AbyssModRingUlamanPrefixLife")
        );
        assert!(
            !rep.prefix_pool
                .iter()
                .any(|e| e.mod_id.starts_with("HistoricAbyssJewel"))
        );
        assert!(
            !rep.prefix_pool
                .iter()
                .any(|e| e.mod_id.starts_with("UniqueHeart"))
        );
        assert!(
            !rep.prefix_pool
                .iter()
                .any(|e| e.mod_id.starts_with("GenesisTree"))
        );
    }

    #[test]
    fn g50_service_bloodmarked_pool_populated_and_renamed_base_normalized() {
        let mut svc = CraftService::new();
        svc.pool = Some(Arc::new(build_test_pool()));
        let rep = svc.analyze_item(
            "Item Class: Body Armours\nRarity: Rare\nOld Name\nArmoured Vest\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
        );
        assert_eq!(rep.item.base_name, "Adorned Coat");
        assert!(
            rep.bloodmarked_pool
                .iter()
                .any(|m| m.mod_id == "ConquerorsBodyArmourWitheringPresence1")
        );
    }

    #[test]
    fn g51_transmute_augment_alchemy_regal_legality_matrix() {
        let pool = build_test_pool();
        let normal = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let magic_1 = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRotund Ruby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
            Some(&pool),
        );
        let magic_2 = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRotund Ruby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let cfg = RulesConfig::default();
        assert!(
            validate_action(
                &normal,
                &CraftAction::Transmute(CurrencyOrb::PerfectTransmutation),
                cfg
            )
            .legal
        );
        assert!(validate_action(&normal, &CraftAction::Alchemy, cfg).legal);
        assert!(
            !validate_action(
                &normal,
                &CraftAction::Augment(CurrencyOrb::Augmentation),
                cfg
            )
            .legal
        );
        assert!(
            validate_action(
                &magic_1,
                &CraftAction::Augment(CurrencyOrb::PerfectAugmentation),
                cfg
            )
            .legal
        );
        assert!(
            !validate_action(
                &magic_2,
                &CraftAction::Augment(CurrencyOrb::Augmentation),
                cfg
            )
            .legal
        );
        assert!(
            validate_action(
                &magic_2,
                &CraftAction::Regal {
                    orb: CurrencyOrb::GreaterRegal,
                    omens: RegalOmens::default()
                },
                cfg
            )
            .legal
        );
    }

    #[test]
    fn g52_full_rare_desecrate_apply_with_sinistral_necromancy_validation() {
        let pool = build_test_pool();
        let full_rare = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nFull Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Fractured Prefix Modifier \"Rotund\" (Tier: 3) }\n+110(100-119) to maximum Life (fractured)\n{ Prefix Modifier \"Mazarine\" (Tier: 2) }\n+140(125-149) to maximum Mana\n{ Prefix Modifier \"Bright\" (Tier: 1) }\n+11(9-12) to Light Radius\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+43(41-45)% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+42(41-45)% to Lightning Resistance\n",
            Some(&pool),
        );
        let sin_necro = CraftAction::DesecrateApply {
            bone: AbyssalBoneTier::Ancient,
            omens: DesecrateApplyOmens {
                necromancy: Some(SideOmen::Sinistral),
                lord: Some(AbyssalLordOmen::Sovereign),
            },
        };
        assert!(validate_action(&full_rare, &sin_necro, RulesConfig::default()).legal);
    }

    #[test]
    fn g53_whittling_plus_dextral_erasure_targets_lowest_ilvl_suffix() {
        let pool = build_test_pool();
        let raw = "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Hale\" (Tier: 8) }\n+15(10-19) to maximum Life\n{ Suffix Modifier \"of the Yeti\" (Tier: 5) }\n+22(21-25)% to Cold Resistance\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n";
        let state = CraftItemState::parse(raw, Some(&pool));
        // Plain Whittling targets iLv 1 Prefix (index 0).
        assert_eq!(state.whittling_target().target_indices, vec![0]);
        // Whittling + Dextral Erasure skips Prefix and targets iLv 38 Suffix (index 1)!
        let w_dex = state.whittling_with_erasure_target(AffixSlot::Suffix);
        assert_eq!(w_dex.target_indices, vec![1]);
        assert_eq!(w_dex.target_ilvl, Some(38));
    }

    #[test]
    fn g54_base_eval_fracture_bait_and_missed_ilvl_81_boots() {
        let pool = build_test_pool();
        let frac_bait = evaluate_base_craft_hint_raw(
            "Item Class: Boots\nRarity: Rare\nSwift Treads\nSatin Slippers\n--------\nItem Level: 82\n--------\n35% increased Movement Speed\n+110 to maximum Life\n+44% to Fire Resistance\nDesecrated Suffix\n",
            Some(&pool),
        );
        assert_eq!(frac_bait.badge, "FRACTURE BAIT");
        assert!(frac_bait.headline.contains("1-in-3"));

        let boots81 = evaluate_base_craft_hint_raw(
            "Item Class: Boots\nRarity: Normal\nSatin Slippers\n--------\nItem Level: 81\n",
            Some(&pool),
        );
        assert!(
            boots81
                .missed_breakpoints
                .iter()
                .any(|m| m.contains("35% Move Speed"))
        );
    }

    // =======================================================================
    // PART B: 25 INDIVIDUAL REAL PoE 2 1.0 CLIPBOARD FIXTURE TESTS
    // =======================================================================

    fn test_service() -> CraftService {
        let mut svc = CraftService::new();
        svc.pool = Some(Arc::new(build_test_pool()));
        svc
    }

    #[test]
    fn fixture_01_standard_rare_ruby_ring_plain() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nBlight Band\nRuby Ring\n--------\nRequirements:\nLevel: 60\n--------\nItem Level: 82\n--------\n+28% to Fire Resistance (implicit)\n--------\n+115 to maximum Life\n+43% to Cold Resistance\n+42% to Lightning Resistance\n+26 to Strength\n",
        );
        assert!(f.craftable);
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (3, 3));
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (2, 0));
    }

    #[test]
    fn fixture_02_alt_ctrl_c_rare_ring_exact_whittling() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nBlight Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Implicit Modifier }\n+28(20-30)% to Fire Resistance (implicit)\n--------\n{ Prefix Modifier \"Stalwart\" (Tier: 5) — Life }\n+52(40-59) to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) — Elemental, Fire, Resistance }\n+44(41-45)% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) — Elemental, Cold, Resistance }\n+43(41-45)% to Cold Resistance\n",
        );
        assert!(f.item.is_advanced_copy);
        assert_eq!(f.whittling.target_indices, vec![0]);
        assert_eq!(f.whittling.target_ilvl, Some(24));
    }

    #[test]
    fn fixture_03_dusk_ring_4p_2s() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nDusk Loop\nDusk Ring\n--------\nItem Level: 82\n--------\n+1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n--------\n+110 to maximum Life\n+140 to maximum Mana\n+44% to Fire Resistance\n",
        );
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (4, 2));
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (2, 1));
        assert_eq!(f.base_hint.badge, "CRAFT BASE!");
    }

    #[test]
    fn fixture_04_gloam_ring_2p_4s() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nGloam Loop\nGloam Ring\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\n+1 Suffix Modifier allowed (implicit)\n--------\n+110 to maximum Life\n+44% to Fire Resistance\n+43% to Cold Resistance\n+42% to Lightning Resistance\n",
        );
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (2, 4));
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (1, 1));
    }

    #[test]
    fn fixture_05_penumbra_ring_5p_1s() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Normal\nPenumbra Ring\n--------\nItem Level: 82\n--------\n+2 Prefix Modifiers allowed (implicit)\n-2 Suffix Modifiers allowed (implicit)\n",
        );
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (5, 1));
    }

    #[test]
    fn fixture_06_tenebrous_ring_1p_5s() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Normal\nTenebrous Ring\n--------\nItem Level: 82\n--------\n-2 Prefix Modifiers allowed (implicit)\n+2 Suffix Modifiers allowed (implicit)\n",
        );
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (1, 5));
    }

    #[test]
    fn fixture_07_absent_amulet_2p_2s() {
        let f = test_service().analyze_item(
            "Item Class: Amulets\nRarity: Rare\nVoid Chain\nAbsent Amulet\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n--------\n+110 to maximum Life\n+44% to Fire Resistance\n",
        );
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (2, 2));
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (1, 1));
    }

    #[test]
    fn fixture_08_withered_wand_negative_tags() {
        let f = test_service().analyze_item(
            "Item Class: Wands\nRarity: Normal\nWithered Wand\n--------\nItem Level: 81\n--------\nGrants Skill: Level 18 Chaos Bolt\n",
        );
        assert!(f.item.effective_tags.contains("no_fire_spell_mods"));
        assert!(
            !f.prefix_pool
                .iter()
                .any(|m| m.mod_id == "GlobalFireSpellGemsLevelWeaponPrefix4")
        );
        assert!(
            f.prefix_pool
                .iter()
                .any(|m| m.mod_id == "GlobalChaosSpellGemsLevelWeaponPrefix4")
        );
    }

    #[test]
    fn fixture_09_attuned_wand_fire_mod_dynamic_blocker() {
        let f = test_service().analyze_item(
            "Item Class: Wands\nRarity: Rare\nEmber Spire\nAttuned Wand\n--------\nItem Level: 81\n--------\n{ Prefix Modifier \"Immolating\" (Tier: 1) }\n+4 to Level of all Fire Spell Skills\n",
        );
        assert!(
            !f.prefix_pool
                .iter()
                .any(|m| m.mod_id == "GlobalColdSpellGemsLevelWeaponPrefix4")
        );
    }

    #[test]
    fn fixture_10_fractured_ilvl1_skipped_by_whittling() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nFractured Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Fractured Prefix Modifier \"Hale\" (Tier: 8) }\n+14(10-19) to maximum Life (fractured)\n{ Suffix Modifier \"of the Yeti\" (Tier: 5) }\n+23(21-25)% to Cold Resistance\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n",
        );
        assert!(f.item.has_fractured());
        assert_eq!(f.whittling.target_indices, vec![1]);
        assert_eq!(f.whittling.target_ilvl, Some(38));
    }

    #[test]
    fn fixture_11_unrevealed_desecrated_1_in_3_fracture_and_whittle_warning() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nAbyssal Loop\nRuby Ring\n--------\nItem Level: 82\n--------\n+115 to maximum Life\n+44% to Fire Resistance\n+43% to Cold Resistance\nDesecrated Suffix\n",
        );
        assert!(f.fracture.uses_unrevealed_desecrated_trick);
        assert!((f.fracture.per_mod_probability - (1.0 / 3.0)).abs() < 1e-9);
        assert!(f.whittling.blocked_by_unrevealed_desecrated);
    }

    #[test]
    fn fixture_12_revealed_desecrated_omen_of_light_annul() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nUnveiled Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+115 to maximum Life\n+72 to maximum Life (desecrated)\n+44% to Fire Resistance\n",
        );
        assert!(f.item.has_desecrated());
        assert!(!f.item.has_unrevealed_desecrated());
        assert_eq!(
            annul_removal_distribution(&f.item, Some(AnnulOmen::Light)),
            vec![(1, 1.0)]
        );
    }

    #[test]
    fn fixture_13_bloodmarked_amulet_unleash_runeforge_guard() {
        let f = test_service().analyze_item(
            "Item Class: Amulets\nRarity: Rare\nBlood Talisman\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Blood\" (Tier: 1) }\nGrants Skill: Unleash\n{ Prefix Modifier \"Rotund\" (Tier: 3) }\n+112(100-119) to maximum Life\n",
        );
        assert!(f.item.has_bloodmarked_skill());
        assert!(
            f.safety_warnings
                .iter()
                .any(|w| w.code == "BLOODMARK_RUNEFORGE_HAZARD")
        );
    }

    #[test]
    fn fixture_14_bloodmarked_body_withering_presence_guard() {
        let f = test_service().analyze_item(
            "Item Class: Body Armours\nRarity: Rare\nBlood Shroud\nVile Robe\n--------\nItem Level: 82\n--------\nGrants Skill: Withering Presence\n+230 to maximum Life\n",
        );
        assert!(f.item.has_bloodmarked_skill());
    }

    #[test]
    fn fixture_15_hybrid_phys_acc_plain_ctrl_c_warning() {
        let f = test_service().analyze_item(
            "Item Class: Two Hand Maces\nRarity: Rare\nSkull Crusher\nCultist Greathammer\n--------\nItem Level: 82\n--------\n208% increased Physical Damage\n+55 to Accuracy Rating\n+26 to Strength\n",
        );
        assert!(f.item.hybrid_ambiguous);
        assert!(
            f.safety_warnings
                .iter()
                .any(|w| w.code == "HYBRID_AMBIGUITY")
        );
    }

    #[test]
    fn fixture_16_hybrid_phys_acc_alt_ctrl_c_exact_slot_and_whittle() {
        let f = test_service().analyze_item(
            "Item Class: Two Hand Maces\nRarity: Rare\nSkull Crusher\nCultist Greathammer\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Merciless\" (Tier: 1) }\n175(170-179)% increased Physical Damage\n{ Prefix Modifier \"Squire's\" (Tier: 6) }\n34(30-39)% increased Physical Damage\n+50(41-60) to Accuracy Rating\n{ Suffix Modifier \"of the Goliath\" (Tier: 3) }\n+26(25-27) to Strength\n",
        );
        assert!(!f.item.hybrid_ambiguous);
        assert_eq!(f.item.explicit_mods.len(), 3);
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (1, 2));
        assert_eq!(f.whittling.target_indices, vec![1]);
    }

    #[test]
    fn fixture_17_corrupted_item_locked() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nVaaled Loop\nRuby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n--------\nCorrupted\n",
        );
        assert!(!f.craftable);
        assert!(f.item.corrupted);
    }

    #[test]
    fn fixture_18_sanctified_item_locked() {
        let f = test_service().analyze_item(
            "Item Class: Body Armours\nRarity: Rare\nHoly Shroud\nVile Robe\n--------\nQuality: +20% (augmented)\nSockets: S S\n--------\nItem Level: 82\n--------\n+230 to maximum Life\n--------\nSanctified\n",
        );
        assert!(!f.craftable);
        assert!(f.item.sanctified);
    }

    #[test]
    fn fixture_19_mirrored_item_locked() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nMirror Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+115 to maximum Life\n--------\nMirrored\n",
        );
        assert!(!f.craftable);
        assert!(f.item.mirrored);
    }

    #[test]
    fn fixture_20_unidentified_tier_5_drop() {
        let f = test_service().analyze_item(
            "Item Class: Boots\nRarity: Rare\nSatin Slippers (Tier 5)\n--------\nItem Level: 82\n--------\nUnidentified\n",
        );
        assert!(f.item.unidentified);
        assert_eq!(f.item.drop_tier, Some(5));
        assert!(
            f.base_hint
                .drop_tier_note
                .as_deref()
                .unwrap()
                .contains("Tier 5")
        );
    }

    #[test]
    fn fixture_21_magic_canvas_boots_35_ms() {
        let f = test_service().analyze_item(
            "Item Class: Boots\nRarity: Magic\nHellion's Satin Slippers\n--------\nItem Level: 82\n--------\n35% increased Movement Speed\n",
        );
        assert_eq!(f.item.rarity, ItemRarity::Magic);
        assert_eq!(f.base_hint.badge, "MAGIC CANVAS");
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (0, 1));
    }

    #[test]
    fn fixture_22_renamed_base_armoured_vest_to_adorned_coat() {
        let f = test_service().analyze_item(
            "Item Class: Body Armours\nRarity: Normal\nArmoured Vest\n--------\nItem Level: 82\n",
        );
        assert_eq!(f.item.base_name, "Adorned Coat");
        assert_eq!(f.base_hint.badge, "CRAFT BASE!");
    }

    #[test]
    fn fixture_23_breach_ring_40_quality_prelock_pass() {
        let f = test_service().analyze_item(
            "Item Class: Rings\nRarity: Rare\nBreach Circle\nBreach Ring\n--------\nQuality (Life and Mana Modifiers): +40% (augmented)\n--------\nItem Level: 82\n--------\n+20% to Maximum Quality (implicit)\n--------\n+115 to maximum Life\n",
        );
        assert_eq!(f.item.quality, 40);
        assert_eq!(f.item.max_quality, 40);
        assert!(f.pre_lock_checklist.iter().all(|c| c.passed));
    }

    #[test]
    fn fixture_24_anointed_solar_amulet_prelock_pass() {
        let f = test_service().analyze_item(
            "Item Class: Amulets\nRarity: Rare\nSun Pendant\nSolar Amulet\n--------\nQuality (Life and Mana Modifiers): +20% (augmented)\n--------\nItem Level: 82\n--------\nAllocates Beef (enchant)\n--------\n+15 to Spirit (implicit)\n--------\n+115 to maximum Life\n",
        );
        assert_eq!(f.item.anoint.as_deref(), Some("Beef"));
        assert!(f.pre_lock_checklist.iter().all(|c| c.passed));
    }

    #[test]
    fn fixture_25_jewel_2p_2s_open_slots() {
        let f = test_service().analyze_item(
            "Item Class: Jewels\nRarity: Rare\nCrimson Eye\nRuby\n--------\nItem Level: 80\n--------\n+10% increased Armour\n+3% increased Attack Speed\n",
        );
        assert_eq!((f.item.max_prefixes, f.item.max_suffixes), (2, 2));
        assert_eq!((f.item.open_prefixes, f.item.open_suffixes), (1, 1));
    }

    #[test]
    fn live_pob2_export_roundtrip_if_env_provided() {
        let Ok(path) = std::env::var("POE2_LIVE_CRAFT_POOL_JSON") else {
            return;
        };
        let raw = std::fs::read_to_string(&path).expect("read exported craft pool JSON");
        let mut svc = CraftService::new();
        svc.load_pool_from_json(&raw)
            .expect("CraftPool::from_json must parse live export_craft_pool JSON");
        let pool = svc.pool().unwrap();

        assert!(pool.bases.len() >= 1500, "bases={}", pool.bases.len());
        assert!(pool.mods.len() >= 3500, "mods={}", pool.mods.len());
        assert!(
            pool.essences.len() >= 80,
            "essences={}",
            pool.essences.len()
        );
        assert!(
            pool.liquid_emotions.len() >= 500,
            "liquid_emotions={}",
            pool.liquid_emotions.len()
        );
        assert!(pool.runes.len() >= 200, "runes={}", pool.runes.len());

        // Verify true non-3/3 caps on live PoB 2 0.27.0 bases
        assert_eq!(
            pool.max_affix_caps("Dusk Ring", "Ring", "Rare", &[]),
            (4, 2)
        );
        assert_eq!(
            pool.max_affix_caps("Gloam Ring", "Ring", "Rare", &[]),
            (2, 4)
        );
        assert_eq!(
            pool.max_affix_caps("Penumbra Ring", "Ring", "Rare", &[]),
            (5, 1)
        );
        assert_eq!(
            pool.max_affix_caps("Tenebrous Ring", "Ring", "Rare", &[]),
            (1, 5)
        );
        assert_eq!(
            pool.max_affix_caps("Absent Amulet", "Amulet", "Rare", &[]),
            (2, 2)
        );
        assert_eq!(pool.normalize_base_name("Armoured Vest"), "Adorned Coat");

        // Verify Withered Wand ordered weightKey against live ModItem.lua
        let withered = svc.analyze_item(
            "Item Class: Wands\nRarity: Normal\nWithered Wand\n--------\nItem Level: 81\n",
        );
        assert!(withered.item.effective_tags.contains("no_fire_spell_mods"));
        assert!(
            !withered
                .prefix_pool
                .iter()
                .any(|m| m.mod_id.contains("FireSpell"))
        );
        assert!(
            withered
                .prefix_pool
                .iter()
                .any(|m| m.mod_id.contains("ChaosSpell"))
        );

        // Verify EVERY EssenceResolver Defence/Attribute/Ring-Body resolved mod ID exists in live ModItem.lua!
        for base_name in [
            "Vile Robe",
            "Satin Slippers",
            "Ruby Ring",
            "Solar Amulet",
            "Adorned Coat",
        ] {
            if let Some(base) = pool.find_base(base_name) {
                for ess in &pool.essences {
                    if let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) {
                        match outcome {
                            ResolvedEssenceOutcome::GuaranteedMod(mid) => {
                                // Skip PoB display-only exclusive mods not in ModItem.lua
                                if !mid.starts_with("EssenceGranted")
                                    && !mid.starts_with("EssenceBreach")
                                    && !mid.starts_with("EssenceCorrupt")
                                {
                                    assert!(
                                        pool.find_mod(&mid).is_some(),
                                        "Essence '{}' on '{}' resolved to missing mod_id '{}'",
                                        ess.name,
                                        base.name,
                                        mid
                                    );
                                }
                            }
                            ResolvedEssenceOutcome::AttributeChoice(mids) => {
                                for mid in mids {
                                    assert!(
                                        pool.find_mod(&mid).is_some(),
                                        "Essence '{}' on '{}' resolved to missing attr mod_id '{}'",
                                        ess.name,
                                        base.name,
                                        mid
                                    );
                                }
                            }
                            ResolvedEssenceOutcome::MarkOfTheAbyssalLord => {}
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn review_regressions_wand_granted_skill_twice_corrupted_jewel_sockets_and_utf8() {
        // 1. Wand `Grants Skill: Level 18 Chaos Bolt` AFTER `Item Level:` must stay implicit, NOT leak into explicit_mods!
        let wand_raw = "\
Item Class: Wands
Rarity: Rare
Blight Spire
Withered Wand
--------
Item Level: 81
--------
Grants Skill: Level 18 Chaos Bolt
--------
+4 to Level of all Chaos Spell Skills
98% increased Spell Damage
24% increased Cast Speed
";
        let wand = CraftItemState::parse(wand_raw, None);
        assert_eq!(
            wand.explicit_mods.len(),
            3,
            "Grants Skill: Level 18 must NOT leak into explicit_mods"
        );
        assert!(wand.implicit_lines.iter().any(|l| l.contains("Chaos Bolt")));
        assert!(
            !evaluate_fracturing_orb(&wand).eligible,
            "3-mod wand must NOT falsely pass >=4 Fracture gate"
        );

        // 2. Twice Corrupted must mark corrupted=true and not craftable
        let dbl_raw = "\
Item Class: Amulets
Rarity: Rare
Doom Heart
Solar Amulet
--------
Item Level: 82
--------
+60 to maximum Life
--------
Twice Corrupted
";
        let dbl = CraftItemState::parse(dbl_raw, None);
        assert!(dbl.corrupted);
        assert!(!dbl.is_craftable());
        assert_eq!(dbl.explicit_mods.len(), 1);

        // 3. Jewel sockets (`J`) in `Sockets: S S J` must NOT count as empty Rune sockets
        let sock_raw = "\
Item Class: Body Armours
Rarity: Rare
Iron Shell
Adorned Coat
--------
Quality: +20%
Sockets: S S J
--------
Item Level: 82
--------
+12% to Fire Resistance (rune)
+12% to Cold Resistance (rune)
--------
+95 to maximum Life
";
        let sock = CraftItemState::parse(sock_raw, None);
        assert_eq!(sock.sockets, 2);
        assert_eq!(sock.runes.len(), 2);
        assert!(
            sock.pre_lock_checklist()
                .iter()
                .find(|c| c.label.contains("Runes"))
                .expect("runes check")
                .passed
        );

        // 4. Multi-byte UTF-8 lines never panic or produce Latin-1 mojibake
        let utf8_raw = "\
Item Class: Amulets
Rarity: Rare
Étoile — Sun
Solar Amulet
--------
Item Level: 82
--------
Allocates Élan — Test (enchant)
--------
+100(90-105) to maximum Life — Étoile’s Grace
";
        let u = CraftItemState::parse(utf8_raw, None);
        assert_eq!(u.anoint.as_deref(), Some("Élan — Test"));
        assert!(u.explicit_mods[0].line.contains("Étoile’s Grace"));
        let stripped = item_state::strip_advanced_value_ranges("+100(90-105) to Life — Étoile’s");
        assert_eq!(stripped, "+100 to Life — Étoile’s");
        let skel = data::normalize_stat_skeleton("+100(90-105) to Life — Étoile’s");
        assert!(skel.contains("— étoile’s"));
    }

    #[test]
    fn service_analyze_item_with_context_wires_next_moves_and_provenance() {
        let svc = test_service();
        let raw = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Cobalt\" (Tier: 7) }\n+20(15-24) to maximum Mana\n{ Suffix Modifier \"of the Wrestler\" (Tier: 6) }\n+11(9-12) to Strength\n";

        // 1. Backward-compatible analyze_item still populates next_moves when pool is loaded.
        let base_report = svc.analyze_item(raw);
        assert!(base_report.craftable);
        assert!(!base_report.next_moves.is_empty());
        assert!(base_report.next_moves.len() <= 5);

        // 2. Context-aware call respects SSF wallet + sensitivities.
        let mut ssf_wallet = WalletState::new("Conquerors of Wraeclast");
        ssf_wallet.mode = BudgetMode::SsfOwnedOnly;
        ssf_wallet.add_to_stack("Exalted Orb", 4);
        let sens = vec![StatSensitivity {
            key: "life".into(),
            label: "+100 Max Life".into(),
            unit: "+100 max Life".into(),
            dps_pct: 0.0,
            ehp_pct: 9.0,
            max_hit_pct: 7.0,
        }];
        let ctx_report = svc.analyze_item_with_context(
            raw,
            Some(&ssf_wallet),
            None,
            &sens,
            &["Maximum Life".to_string()],
        );
        assert!(!ctx_report.next_moves.is_empty());
        assert!(ctx_report.next_moves.iter().all(|m| m.owned_all));
        assert!(matches!(
            ctx_report.weight_provenance,
            WeightProvenance::CalibratedEst | WeightProvenance::UnweightedRange
        ));
    }

    #[test]
    fn r03_08_r03_10_p03_01_essence_views_gating_flask_pool_and_lock_free_helper() {
        let svc = test_service();
        let pool = svc.pool().expect("pool loaded");

        // 1. R03-08: Corrupted Magic Ring -> essence views exist for info, but applies == false!
        let corr_magic = "Item Class: Rings\nRarity: Magic\nRuby Ring of the Whelpling\n--------\nItem Level: 82\n--------\n+25% to Fire Resistance (implicit)\n--------\n+10% to Fire Resistance\n--------\nCorrupted\n";
        let corr_rep = svc.analyze_item(corr_magic);
        assert!(!corr_rep.craftable);
        assert!(
            corr_rep
                .available_essences
                .iter()
                .all(|e| !e.applies_to_current_rarity),
            "Corrupted items must NEVER mark any essence as applies_to_current_rarity"
        );

        // 2. R03-08: Rare with full fractured Prefixes -> Prefix Perfect Essence must have applies == false!
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 1,
            max_suffixes: 1,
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
        export.mods.push(mk_mod(
            "Mana1",
            ModPoolKind::Item,
            "Prefix",
            "Cobalt",
            "IncreasedMana",
            10,
            &["+(20-30) to maximum Mana"],
            &["ring", "default"],
            &[1, 0],
            &[],
        ));
        export.mods.push(mk_mod(
            "PerfLife1",
            ModPoolKind::Item,
            "Prefix",
            "Essence",
            "IncreasedLife",
            70,
            &["+(120-130) to maximum Life"],
            &["default"],
            &[0],
            &[],
        ));
        export.mods.push(mk_mod(
            "FireRes1",
            ModPoolKind::Item,
            "Suffix",
            "of the Whelpling",
            "FireResistance",
            1,
            &["+(6-10)% to Fire Resistance"],
            &["ring", "default"],
            &[1, 0],
            &[],
        ));
        export.mods.push(mk_mod(
            "FlaskRecov1",
            ModPoolKind::Flask,
            "Prefix",
            "Saturated",
            "FlaskRecoveryAmount",
            10,
            &["(40-50)% more Recovery"],
            &["life_flask", "default"],
            &[1, 0],
            &[],
        ));
        export.essences.push(CraftEssence {
            id: "PerfLife".into(),
            name: "Perfect Essence of the Body".into(),
            tier: "Perfect".into(),
            tier_level: 75,
            essence_type: "Life".into(),
            mods: HashMap::from([("Ring".into(), "PerfLife1".into())]),
        });
        let custom_pool = CraftPool::from_export(export);

        let full_frac_pref_ring = "\
Item Class: Rings
Rarity: Rare
Locked Band
Ruby Ring
--------
Item Level: 82
--------
+25 to maximum Mana (fractured)
+8% to Fire Resistance
";
        let item_full_p = CraftItemState::parse(full_frac_pref_ring, Some(&custom_pool));
        assert_eq!(item_full_p.open_prefixes, 0);
        assert_eq!(item_full_p.non_fractured_count(Some(AffixSlot::Prefix)), 0);
        let ess_views = build_essence_views(&custom_pool, &item_full_p);
        assert_eq!(ess_views.len(), 1);
        assert!(
            !ess_views[0].applies_to_current_rarity,
            "Full fractured Prefix side must block Prefix Perfect Essence"
        );

        // 3. R03-10 + P03-01: Flask queries ModPoolKind::Flask & lock-free helper matches!
        let flask_raw = "\
Item Class: Life Flasks
Rarity: Normal
Ultimate Life Flask
--------
Item Level: 80
";
        let rep_arc = analyze_item_with_pool_arc(
            Some(&custom_pool),
            None,
            &RulesConfig::default(),
            flask_raw,
            None,
            None,
            &[],
            &[],
        );
        assert!(
            rep_arc
                .prefix_pool
                .iter()
                .any(|e| e.pool == ModPoolKind::Flask && e.mod_id == "FlaskRecov1"),
            "Flask must query ModPoolKind::Flask: {:?}",
            rep_arc.prefix_pool
        );
        assert!(rep_arc.available_essences.is_empty());

        // Lock-free helper matches CraftService::analyze_item_with_context identically.
        let ring_raw = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+20 to maximum Mana\n";
        let r_svc = svc.analyze_item_with_context(ring_raw, None, None, &[], &[]);
        let r_free = analyze_item_with_pool_arc(
            Some(pool),
            svc.weights(),
            &svc.rules_config,
            ring_raw,
            None,
            None,
            &[],
            &[],
        );
        assert_eq!(r_svc.next_moves.len(), r_free.next_moves.len());
        assert_eq!(r_svc.prefix_pool.len(), r_free.prefix_pool.len());
    }
}
