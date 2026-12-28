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

mod dp;
mod pool_model;
mod transitions;
mod types;

#[cfg(test)]
pub(crate) mod tests;

pub use dp::SolvedCraftPolicy;
pub use pool_model::BasePoolModel;
pub use types::*;

pub(crate) use dp::{FastStateMap, MdpGraph, solve_budget_survival_graph, solve_min_ev_graph};
pub(crate) use pool_model::FloorBucket;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use crate::data::{AffixSlot, CraftPool};
use crate::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::rules::AbyssalBoneTier;
use crate::sim::{McVerificationReport, verify_policy_mc};
use crate::wallet::{BudgetMode, WalletState, WalletValuationMode};
use crate::weights::{ALPHA_HI, ALPHA_LO, WeightProvenance, WeightTable, tier_decay_prior};
use poe2_core::item_text::slot_to_trade2_category_with_subtype;
use poe2_core::url::{TRADE2_SEARCH_BASE, percent_encode_component};
use poe2_price::economy::EconomySnapshot;

use dp::{build_action_catalog, build_mdp_graph, solve_ssf_lagrangian_graph};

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
    let explicit_budget = wallet.budget_ex.filter(|b| b.is_finite() && *b >= 0.0);
    let early_budget_ex = explicit_budget.unwrap_or(0.0);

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
            overflow_restart_id: None,
        };
        SolvedCraftPolicy {
            graph: empty_graph,
            model,
            targets: active_targets.clone(),
            config: config.clone(),
            min_ev_policy: Vec::new(),
            min_ev_values: Vec::new(),
            budget_start_curve: Vec::new(),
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

    let ssf_mode =
        config.mode == SolveMode::SsfOwnedOnly || wallet.mode == BudgetMode::SsfOwnedOnly;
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

    // O(1) mutually-exclusive target pre-check (e.g. +Fire Spell Skills + +Cold Spell Skills on Wand)
    if model.mutually_exclusive_targets {
        return make_infeasible_policy(
            model,
            "Selected target modifiers are mutually exclusive (dynamic elemental/tag blockers prevent holding both simultaneously).".to_string(),
        );
    }

    // O(1) target-rollability pre-check BEFORE graph expansion (98x faster on infeasible targets!)
    let start_abs_check = project_concrete_internal(
        item,
        &active_targets,
        model.cutoffs,
        Some(&model.target_elem_blockers),
    );
    for (i, target_spec) in active_targets.iter().enumerate().take(k) {
        if (start_abs_check.target_mask & (1u8 << i)) == 0 && !model.is_target_rollable(i) {
            let reason = if model.base_elem_lock == 2 {
                "Base tags permanently block one or more target spell elements (e.g. Withered Wand blocks Fire/Cold/Lightning/Physical spell mods).".to_string()
            } else {
                format!(
                    "Target '{}' cannot roll on {} at iLv {} (and no Essence grants it).",
                    target_spec.label, model.base_name, model.ilvl
                )
            };
            return make_infeasible_policy(model, reason);
        }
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
        explicit_budget,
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

    let (
        min_ev_values,
        min_ev_policy,
        vi_sweeps,
        vi_converged,
        ssf_shadow_prices,
        ssf_expected_usage,
        ssf_within_stock,
    ) = if ssf_mode {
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

    // Respect ANY explicit finite non-negative `wallet.budget_ex` (including `Some(0.0)` in
    // OpportunityCost or OwnedFree); only `None` (Uncapped) derives `1.5 * EV` in MaxBudgetSurvival.
    let budget_ex = if let Some(b) = explicit_budget {
        b
    } else if config.mode == SolveMode::MaxBudgetSurvival {
        if abstract_ev_ex.is_finite() && abstract_ev_ex > 0.0 {
            (abstract_ev_ex * 1.5).clamp(50.0, 50_000.0)
        } else {
            0.0
        }
    } else {
        0.0
    };

    // Run Exact Budget Survival DP ONLY in MaxBudgetSurvival mode (saving CPU & RAM in MinEV/SSF!).
    let has_any_goal = graph.is_goal.iter().any(|&g| g);
    let run_budget_dp = has_any_goal && config.mode == SolveMode::MaxBudgetSurvival;
    let (budget_start_curve, budget_dp_policy, budget_delta, budget_num_buckets) = if run_budget_dp
    {
        solve_budget_survival_graph(
            &graph,
            &action_costs,
            step0_costs.as_deref(),
            budget_ex,
            config.budget_buckets,
            true,
        )
    } else {
        (Vec::new(), Vec::new(), 1.0, 0)
    };

    let reachable_states = graph.states.len();
    let dp_budget_success_prob = if reachable_states == 0 {
        0.0
    } else if graph.is_goal[0] {
        1.0
    } else {
        budget_start_curve
            .get(budget_num_buckets)
            .copied()
            .unwrap_or(0.0) as f64
    };

    let feasible = if config.mode == SolveMode::MaxBudgetSurvival {
        reachable_states > 0 && (graph.is_goal[0] || dp_budget_success_prob > 0.0)
    } else {
        abstract_ev_ex.is_finite()
    };
    let warning = if !feasible {
        if model.base_elem_lock == 2 {
            Some("Base tags permanently block one or more target spell elements (e.g. Withered Wand blocks Fire/Cold/Lightning/Physical spell mods).".to_string())
        } else if config.mode == SolveMode::MaxBudgetSurvival && abstract_ev_ex.is_finite() {
            Some(format!(
                "Current budget ({:.0} Ex) is insufficient to reach all target modifiers.",
                budget_ex
            ))
        } else if ssf_mode {
            Some("No legal craft path exists with your current SSF currency stock.".to_string())
        } else {
            Some("One or more target mods cannot roll on this base or item level.".to_string())
        }
    } else if ssf_mode && !ssf_within_stock {
        Some(
            "Expected SSF currency exceeds stash stock. Farm more currency or relax a target tier."
                .to_string(),
        )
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
        budget_start_curve,
        budget_dp_policy,
        budget_delta,
        budget_num_buckets,
        budget_ex,
        abstract_ev_ex: if abstract_ev_ex.is_finite() {
            abstract_ev_ex
        } else {
            0.0
        },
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
            reason: "Unpriced mod combo: click Buy Similar to check live Trade2 before spending currency."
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
                "Craft wins: est. {:.0} Ex vs ~{:.0} Ex market (save ~{:.0} Ex)",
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
                "Buy instead: est. {:.0} Ex exceeds ~{:.0} Ex market (+{:.0} Ex)",
                expected_craft_ex, buy_ex, extra
            ),
        }
    } else {
        CraftVsBuyVerdict::CloseCall {
            expected_craft_ex,
            market_buy_ex: buy_ex,
            summary: format!(
                "Close call: est. {:.0} Ex is near ~{:.0} Ex market price",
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
            if let Some(sa) = (a0..a1).find(|&i| policy.graph.sa_action_id[i] == aid as u8) {
                let e0 = policy.graph.sa_edge_offset[sa] as usize;
                let e1 = policy.graph.sa_edge_offset[sa + 1] as usize;
                for e in e0..e1 {
                    edges.push((
                        policy.graph.edge_to[e] as usize,
                        policy.graph.edge_prob[e] as f64,
                    ));
                }
            }

            let cur_ev = policy
                .min_ev_values
                .get(cur_sid)
                .copied()
                .unwrap_or(f64::INFINITY);

            // Classify progress ("hit") vs setback ("miss") transitions.
            let mut hit_edges: Vec<(usize, f64)> = Vec::new();
            let mut miss_edges: Vec<(usize, f64)> = Vec::new();
            for &(to, p) in &edges {
                let ns = policy.graph.states[to];
                let to_ev = policy
                    .min_ev_values
                    .get(to)
                    .copied()
                    .unwrap_or(f64::INFINITY);
                let preserved_targets = (ns.target_mask & st.target_mask) == st.target_mask;
                let gained_target = preserved_targets && ns.target_mask != st.target_mask;
                let fractured_target = !st.has_fractured()
                    && ns.frac_slot >= 1
                    && ns.frac_slot <= (policy.targets.len() as u8);
                let staged_for_frac =
                    matches!(act, CraftPlanAction::DesecrateStageUnrevealed { .. })
                        && ns.has_unrevealed_desecrated();
                let clean_progress = policy.graph.is_goal[to]
                    || gained_target
                    || fractured_target
                    || staged_for_frac
                    || (to_ev + 0.5 < cur_ev && preserved_targets);
                if clean_progress {
                    hit_edges.push((to, p));
                } else {
                    miss_edges.push((to, p));
                }
            }

            let is_deterministic = edges.len() == 1;
            let hit_prob: f64 = if !hit_edges.is_empty() {
                hit_edges
                    .iter()
                    .map(|(_, p)| *p)
                    .sum::<f64>()
                    .clamp(0.0, 1.0)
            } else if is_deterministic {
                edges[0].1.clamp(0.0, 1.0)
            } else {
                0.0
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
                    let va = policy
                        .min_ev_values
                        .get(a.0)
                        .copied()
                        .unwrap_or(f64::INFINITY);
                    let vb = policy
                        .min_ev_values
                        .get(b.0)
                        .copied()
                        .unwrap_or(f64::INFINITY);
                    va.total_cmp(&vb).then_with(|| b.1.total_cmp(&a.1))
                })
                .or_else(|| edges.iter().max_by(|a, b| a.1.total_cmp(&b.1)))
                .map(|&(to, _)| to);

            let on_hit_summary = match next_hit_sid {
                Some(to) if policy.graph.is_goal[to] => {
                    "All target mods hit. Craft finished!".to_string()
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
                        format!("Hits {}: next Step {}", newly_hit.join(" + "), step_idx + 1)
                    } else if !st.has_fractured()
                        && ns.frac_slot >= 1
                        && ns.frac_slot <= (policy.targets.len() as u8)
                    {
                        let ti = (ns.frac_slot - 1) as usize;
                        format!(
                            "Fractures {} permanently: next Step {}",
                            policy.targets[ti].label,
                            step_idx + 1
                        )
                    } else if matches!(act, CraftPlanAction::DesecrateStageUnrevealed { .. }) {
                        format!(
                            "Stages unrevealed Desecrated (4 mods): Fracture at Step {}",
                            step_idx + 1
                        )
                    } else {
                        format!("Advances item state: next Step {}", step_idx + 1)
                    }
                }
                None => "Continue".to_string(),
            };

            let on_miss_summary =
                if let Some(&(miss_to, _)) = miss_edges.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                    let ms = policy.graph.states[miss_to];
                    if let Some(rec_act) = policy.select_action(
                        &ms,
                        false,
                        (policy.config.mode == SolveMode::MaxBudgetSurvival).then_some(rem_budget),
                    ) {
                        format!(
                            "Recover with {}",
                            rec_act.display_label(&policy.model.item_type, Some(pool))
                        )
                    } else {
                        "Out of budget (stop)".to_string()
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
    let craft_vs_buy_verdict = if !policy.feasible {
        if let Some(buy_ex) = policy
            .config
            .buy_now_market_ex
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            CraftVsBuyVerdict::BuyInstead {
                expected_craft_ex: 0.0,
                market_buy_ex: buy_ex,
                extra_cost_ex: 0.0,
                summary: format!(
                    "Buy instead (~{:.0} Ex): craft is not feasible on this base or budget",
                    buy_ex
                ),
            }
        } else {
            CraftVsBuyVerdict::UnpricedCheckTrade2 {
                expected_craft_ex: 0.0,
                reason: policy.warning.clone().unwrap_or_else(|| {
                    "Craft is not feasible with current base or constraints.".to_string()
                }),
            }
        }
    } else {
        evaluate_craft_vs_buy(
            ev_for_verdict,
            policy.config.buy_now_market_ex,
            policy.config.buy_now_q25_ex,
            policy.config.buy_now_q75_ex,
        )
    };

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
        return "Craft complete: all target mods already on item!".to_string();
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
        "Step 1/{total}: {} ({cost_txt}, {pct_txt})",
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

    let restarted_fresh =
        prev_item.rarity != ItemRarity::Normal && curr_item.rarity == ItemRarity::Normal;

    let fractured_junk_blocks_goal = fractured_junk && {
        // Only bricked if fracturing this junk mod leaves fewer slots on its side than
        // remaining targets targeting that side (mirrors `dp.rs` infeasibility check!).
        let mut need_p = 0u8;
        let mut need_s = 0u8;
        for (i, t) in active_targets.iter().enumerate() {
            if (curr_abs.target_mask & (1u8 << i)) == 0 {
                match t.affix_type {
                    AffixSlot::Prefix => need_p += 1,
                    AffixSlot::Suffix => need_s += 1,
                    _ => {}
                }
            }
        }
        let hit_p = (0..k)
            .filter(|&i| {
                (curr_abs.target_mask & (1u8 << i)) != 0
                    && active_targets[i].affix_type == AffixSlot::Prefix
            })
            .count() as u8;
        let hit_s = (0..k)
            .filter(|&i| {
                (curr_abs.target_mask & (1u8 << i)) != 0
                    && active_targets[i].affix_type == AffixSlot::Suffix
            })
            .count() as u8;
        let frac_p = u8::from(curr_abs.frac_slot == (k as u8) + 1);
        let frac_s = u8::from(curr_abs.frac_slot == (k as u8) + 2);
        hit_p + need_p + frac_p > curr_item.rare_max_prefixes
            || hit_s + need_s + frac_s > curr_item.rare_max_suffixes
    };

    let hit_all_targets = k > 0 && curr_abs.is_goal(k);
    let outcome = if unchanged {
        CraftProgressOutcome::Unchanged
    } else if hit_all_targets {
        CraftProgressOutcome::Hit
    } else if became_locked || fractured_junk_blocks_goal {
        CraftProgressOutcome::Bricked
    } else if restarted_fresh || fractured_junk {
        CraftProgressOutcome::Miss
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

    let suggested_deduct_currency = if outcome == CraftProgressOutcome::Unchanged || restarted_fresh
    {
        None
    } else {
        infer_used_currency(prev_item, curr_item, &added_mods, &removed_mods, plan)
    };

    let next_step_line = if hit_all_targets {
        "Craft complete: all target mods hit!".to_string()
    } else if outcome == CraftProgressOutcome::Bricked {
        "Item bricked: restart on a fresh base.".to_string()
    } else if outcome == CraftProgressOutcome::Unchanged {
        plan.compact_tracker_line.clone()
    } else if outcome == CraftProgressOutcome::Hit {
        if let Some(step2) = plan.steps.get(1) {
            format!(
                "Step {}/{}: {} ({:.0} Ex, {:.0}%)",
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
            .unwrap_or_else(|| "Missed target: re-evaluate next move.".to_string())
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
    // Swapping to a fresh Normal base consumes no currency orb (never charge Orb of Annulment!).
    if prev_item.rarity != ItemRarity::Normal && curr_item.rarity == ItemRarity::Normal {
        return None;
    }
    // Unveiling an unrevealed Desecrated mod at the Well of Souls is free (or consumes Abyssal Echoes,
    // never a Chaos Orb!).
    if prev_item.has_unrevealed_desecrated() && !curr_item.has_unrevealed_desecrated() {
        if let Some(step1) = plan.steps.first()
            && matches!(
                step1.action,
                CraftPlanAction::DesecrateUnveil { echoes: true, .. }
            )
        {
            return Some(("Omen of Abyssal Echoes".to_string(), 1));
        }
        return None;
    }

    // Prefer matching against step 1 of the active plan when transition shape agrees!
    if let Some(step1) = plan.steps.first() {
        let mats = step1.action.materials(&curr_item.item_type, None);
        if let Some((primary_mat, qty)) = mats.first() {
            let matches_shape = match &step1.action {
                CraftPlanAction::FractureOrb => {
                    !prev_item.has_fractured() && curr_item.has_fractured()
                }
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
                | CraftPlanAction::AnnulLight => added_mods.is_empty() && !removed_mods.is_empty(),
                CraftPlanAction::DesecrateBone { .. }
                | CraftPlanAction::DesecrateStageUnrevealed { .. } => {
                    !prev_item.has_desecrated() && curr_item.has_desecrated()
                }
                _ => false,
            };
            if matches_shape {
                let mat_name = match &step1.action {
                    CraftPlanAction::EssenceMagic { .. }
                    | CraftPlanAction::PerfectEssence { .. } => step1
                        .action_label
                        .split(" + ")
                        .next()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.starts_with("Metadata/"))
                        .unwrap_or(primary_mat.as_str())
                        .to_string(),
                    _ => primary_mat.clone(),
                };
                return Some((mat_name, *qty));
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
) -> Result<(serde_json::Value, String), crate::sim::CraftSimError> {
    if targets.is_empty() {
        return Err(crate::sim::CraftSimError::InvalidTradeTarget {
            detail: "No target modifiers selected for Trade2 buy check.".to_string(),
        });
    }

    let mut stat_filters: Vec<serde_json::Value> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut unmapped_targets: Vec<&str> = Vec::new();

    for spec in targets {
        let mut first_line_for_target = true;
        let mut spec_contributed = false;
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
            spec_contributed = true;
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
        if !spec_contributed {
            let lbl = if spec.label.is_empty() {
                spec.group.as_str()
            } else {
                spec.label.as_str()
            };
            unmapped_targets.push(lbl);
        }
    }

    if !unmapped_targets.is_empty() {
        return Err(crate::sim::CraftSimError::InvalidTradeTarget {
            detail: format!(
                "Target modifier(s) [{}] have no mapped Trade2 stat filters, so a live buy search cannot be built.",
                unmapped_targets.join(", ")
            ),
        });
    }
    if stat_filters.is_empty() {
        return Err(crate::sim::CraftSimError::InvalidTradeTarget {
            detail: "Target modifiers have no mapped Trade2 stat filters, so a live buy search cannot be built."
                .to_string(),
        });
    }

    let sub_type = infer_trade2_subtype_from_base(base_name);
    let category = slot_to_trade2_category_with_subtype(item_type, sub_type);
    let mut type_f = serde_json::Map::new();
    type_f.insert(
        "category".to_string(),
        serde_json::json!({ "option": category }),
    );
    type_f.insert(
        "rarity".to_string(),
        serde_json::json!({ "option": "nonunique" }),
    );
    if min_ilvl > 0 {
        type_f.insert("ilvl".to_string(), serde_json::json!({ "min": min_ilvl }));
    }

    let mut query_obj = serde_json::Map::new();
    query_obj.insert(
        "status".to_string(),
        serde_json::json!({ "option": "securable" }),
    );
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

    let compact = serde_json::to_string(&payload).map_err(|e| {
        crate::sim::CraftSimError::InvalidTradeTarget {
            detail: format!("failed to serialize Trade2 query JSON: {e}"),
        }
    })?;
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
