use super::panic_payload_message;
use super::profit_verify::{PendingScreenJob, ProfitVerifyJob, run_profit_screen_job};
use crate::daemon::resolve_active_league;
use crate::platform::trim_process_heap;
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DaemonRuntime, Generation, SummaryProfitTag,
};
use crate::types::ComparisonResult;
use crate::{UiEvent, lock_engine};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

/// Daemon-owned wrapper around the crafting pool, weight table, and rules config that allows
/// expensive `CraftPool::from_export` and `WeightTable::load_default` construction strictly
/// OUTSIDE the mutex lock so Ctrl+C (`try_lock()`) and concurrent craft queries never stall.
#[derive(Debug, Default)]
pub(crate) struct DaemonCraftState {
    pool: Option<Arc<crate::craft::CraftPool>>,
    weights: Option<Arc<crate::craft::WeightTable>>,
    pub(crate) rules_config: crate::craft::RulesConfig,
}

impl DaemonCraftState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_pool_loaded(&self) -> bool {
        self.pool.is_some()
    }

    pub(crate) fn set_pool(&mut self, pool: Arc<crate::craft::CraftPool>) {
        self.pool = Some(pool);
    }

    pub(crate) fn pool_arc(&self) -> Option<Arc<crate::craft::CraftPool>> {
        self.pool.clone()
    }

    pub(crate) fn weights_arc(&self) -> Option<Arc<crate::craft::WeightTable>> {
        self.weights.clone()
    }

    pub(crate) fn set_weights(&mut self, weights: Arc<crate::craft::WeightTable>) {
        self.weights = Some(weights);
    }

    pub(crate) fn rules_config(&self) -> crate::craft::RulesConfig {
        self.rules_config
    }

    pub(crate) fn evaluate_base(&self, raw_text: &str) -> crate::types::BaseCraftHint {
        crate::craft::evaluate_base_craft_hint_raw(raw_text, self.pool.as_deref())
    }
}

pub(super) fn load_craft_handles(
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
) -> (
    Option<Arc<crate::craft::CraftPool>>,
    Arc<crate::craft::WeightTable>,
    crate::craft::RulesConfig,
) {
    let (pool_arc, weights_opt, rules_cfg) = {
        let svc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
        (svc.pool_arc(), svc.weights_arc(), svc.rules_config())
    };
    let weights_arc = match weights_opt {
        Some(w) => w,
        None => {
            let loaded = Arc::new(crate::craft::WeightTable::load_default());
            let mut svc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = svc.weights_arc() {
                existing
            } else {
                svc.set_weights(Arc::clone(&loaded));
                loaded
            }
        }
    };
    (pool_arc, weights_arc, rules_cfg)
}

pub(crate) fn attach_base_craft_hint(
    res: &mut ComparisonResult,
    raw: &str,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
) {
    if res.waystone.is_some() || res.price_only {
        return;
    }
    // NEVER block regular Ctrl+C on a locked CraftService: use try_lock() and fall back to
    // pool=None (which still evaluates curated PoE 2 1.0 iLvl 81/82, open slots & craftability
    // in <0.1 ms). Always attach the parsed metadata so Summary Build/Profit callouts can inspect
    // open affix slots & craftability with zero re-parsing!
    let hint = match craft_svc.try_lock() {
        Ok(svc) => svc.evaluate_base(raw),
        Err(_) => crate::craft::evaluate_base_craft_hint_raw(raw, None),
    };
    res.base_craft_hint = Some(hint);
}

#[derive(Default)]
pub(crate) struct DaemonWallet {
    loaded_league: Option<String>,
    pub(crate) state: crate::craft::WalletState,
}

/// Lazily loads `~/.cache/poe2-pob-overlay/wallet_<league>.json` on first currency `Ctrl+C`,
/// Craft open, or Wallet edit. If no wallet file exists yet for the league, auto-seeds
/// `budget_ex` to `25%` of `CharacterWealth` (minimum 50 Ex).
pub(crate) fn ensure_wallet_loaded(
    wallet: &mut DaemonWallet,
    league: &str,
    price_svc: &PriceService,
    build_path: Option<&Path>,
) -> bool {
    let eff_league = {
        let resolved = price_svc.effective_league(league);
        if resolved.trim().is_empty() {
            "Standard".to_string()
        } else {
            resolved
        }
    };
    if wallet
        .loaded_league
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case(&eff_league))
    {
        return false;
    }

    let path = crate::craft::WalletState::path_for_league(&eff_league);
    if let Some(loaded) = crate::craft::WalletState::load_from_path_for_league(&path, &eff_league) {
        wallet.state = loaded;
    } else {
        let mut fresh = crate::craft::WalletState::new(&eff_league);
        if let Some(bp) = build_path {
            let wealth = price_svc.estimate_build_wealth(bp, &eff_league);
            if wealth.effective_wealth_ex.is_finite() && wealth.effective_wealth_ex > 0.0 {
                fresh.seed_budget_from_wealth(wealth.effective_wealth_ex);
            }
        }
        wallet.state = fresh;
    }
    wallet.loaded_league = Some(eff_league);
    true
}

/// Lazily loads PoB 2's PoE 2 1.0 `CraftPool` once (single-flight across craft & doctor workers);
/// releases `PobEngine` lock BEFORE JSON parse and runs `CraftPool::from_export` strictly OUTSIDE
/// `craft_svc.lock()`, never holding `engine` and `craft_svc` together.
pub(super) fn ensure_craft_pool_loaded(
    engine: &Arc<Mutex<PobEngine>>,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    craft_pool_load_lock: &Mutex<()>,
) {
    if craft_svc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_pool_loaded()
    {
        return;
    }
    let _single_flight = craft_pool_load_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if craft_svc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_pool_loaded()
    {
        return;
    }
    let spec = {
        let eng = lock_engine(engine);
        eng.craft_pool_export_spec()
    };
    let exported_bytes = spec.load_cached_or_run_oneshot().or_else(|_| {
        let mut eng = lock_engine(engine);
        eng.export_craft_pool_rpc_only_bytes()
    });
    match exported_bytes {
        Ok(bytes) => {
            match serde_json::from_slice::<crate::craft::CraftPoolExport>(&bytes) {
                Ok(export) => {
                    drop(bytes);
                    // Build the full indexed CraftPool completely UNLOCKED before swapping the Arc.
                    let pool = Arc::new(crate::craft::CraftPool::from_export(export));
                    craft_svc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .set_pool(pool);
                }
                Err(e) => {
                    eprintln!("Warning: failed to deserialize export_craft_pool JSON: {e}");
                }
            }
            trim_process_heap();
        }
        Err(e) => {
            eprintln!("Warning: export_craft_pool failed: {e}");
        }
    }
}

pub(crate) enum CraftJob {
    Report {
        generation: Generation<CraftTag>,
        candidate_raw: String,
        slot: String,
    },
    ProfitScreen {
        generation: Generation<SummaryProfitTag>,
        candidate_raw: String,
        live_price: Option<(f64, f64, f64)>,
        sell_threshold_ex: f64,
    },
    SolvePlan {
        generation: Generation<CraftPlanTag>,
        candidate_raw: String,
        slot: String,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
        mode: crate::craft::solver::SolveMode,
        budget_ex: Option<f64>,
    },
    EvalBenchPob {
        generation: Generation<BenchPobTag>,
        virtual_raw: String,
        slot: String,
    },
}

type PendingPlanJob = (
    Generation<CraftPlanTag>,
    String,
    String,
    Vec<crate::craft::solver::CraftTargetSpec>,
    crate::craft::solver::SolveMode,
    Option<f64>,
);

#[derive(Default)]
struct PendingCraftJobs {
    latest_bench: Option<(Generation<BenchPobTag>, String, String)>,
    latest_report: Option<(Generation<CraftTag>, String, String)>,
    latest_plan: Option<PendingPlanJob>,
    latest_screen: Option<PendingScreenJob>,
}

impl PendingCraftJobs {
    fn is_empty(&self) -> bool {
        self.latest_bench.is_none()
            && self.latest_report.is_none()
            && self.latest_plan.is_none()
            && self.latest_screen.is_none()
    }

    fn enqueue(&mut self, job: CraftJob) {
        match job {
            CraftJob::Report {
                generation,
                candidate_raw,
                slot,
            } => {
                if self
                    .latest_report
                    .as_ref()
                    .is_none_or(|(g, _, _)| generation >= *g)
                {
                    self.latest_report = Some((generation, candidate_raw, slot));
                }
            }
            CraftJob::ProfitScreen {
                generation,
                candidate_raw,
                live_price,
                sell_threshold_ex,
            } => {
                if self
                    .latest_screen
                    .as_ref()
                    .is_none_or(|(g, ..)| generation >= *g)
                {
                    self.latest_screen =
                        Some((generation, candidate_raw, live_price, sell_threshold_ex));
                }
            }
            CraftJob::SolvePlan {
                generation,
                candidate_raw,
                slot,
                targets,
                mode,
                budget_ex,
            } => {
                if self
                    .latest_plan
                    .as_ref()
                    .is_none_or(|(g, ..)| generation >= *g)
                {
                    self.latest_plan =
                        Some((generation, candidate_raw, slot, targets, mode, budget_ex));
                }
            }
            CraftJob::EvalBenchPob {
                generation,
                virtual_raw,
                slot,
            } => {
                if self
                    .latest_bench
                    .as_ref()
                    .is_none_or(|(g, _, _)| generation >= *g)
                {
                    self.latest_bench = Some((generation, virtual_raw, slot));
                }
            }
        }
    }

    fn drain_pending(&mut self, rx: &mpsc::Receiver<CraftJob>) {
        // Drain all pending jobs between every stage so interactive EvalBenchPob / Report
        // always jump ahead of queued background ProfitScreen / SolvePlan work!
        while let Ok(more) = rx.try_recv() {
            self.enqueue(more);
        }
    }
}

fn run_bench_pob_job(
    engine: &Arc<Mutex<PobEngine>>,
    rt: &DaemonRuntime,
    bench_gen: Generation<BenchPobTag>,
    virtual_raw: String,
    slot: String,
) {
    if !rt.gens.bench_pob.is_current(bench_gen) {
        return;
    }
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let cmp = {
            let mut eng = rt.lock_engine_foreground(engine);
            eng.compare_item_readonly(&virtual_raw)
        };
        if !rt.gens.bench_pob.is_current(bench_gen) {
            return;
        }
        if let Some(ev) = cmp
            .slots
            .iter()
            .find(|s| !slot.is_empty() && s.slot.eq_ignore_ascii_case(&slot))
            .or_else(|| cmp.slots.first())
        {
            let d = &ev.deltas;
            let dps_pct = if ev.skills.len() > 1 && d.rotation_old_dps > 0.0 {
                d.rotation_dps_pct
            } else {
                d.dps_pct
            };
            let ehp_pct = d.ehp_pct;
            let max_hit_delta = d.new_worst_max_hit - d.old_worst_max_hit;
            let summary = if !ev.blockers.is_empty() {
                ev.blockers.join(" · ")
            } else {
                format!("Slot: {} · {}", ev.slot, ev.verdict)
            };
            rt.ui.send(UiEvent::BenchPobDeltaReady {
                generation: bench_gen,
                dps_pct,
                ehp_pct,
                max_hit_delta,
                summary,
            });
        } else {
            rt.ui.send(UiEvent::BenchPobDeltaReady {
                generation: bench_gen,
                dps_pct: 0.0,
                ehp_pct: 0.0,
                max_hit_delta: 0.0,
                summary: cmp
                    .error
                    .unwrap_or_else(|| "Could not compare virtual item in PoB 2.".to_string()),
            });
        }
    }));
    if let Err(payload) = run {
        let msg = panic_payload_message(payload.as_ref());
        eprintln!("Error: craft-worker panicked on bench PoB gen {bench_gen}: {msg}");
        if rt.gens.bench_pob.is_current(bench_gen) {
            rt.ui.send(UiEvent::BenchPobDeltaReady {
                generation: bench_gen,
                dps_pct: 0.0,
                ehp_pct: 0.0,
                max_hit_delta: 0.0,
                summary: format!("Virtual PoB eval failed: {msg}"),
            });
        }
    }
}

fn collect_craft_report_build_context(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    rt: &DaemonRuntime,
    candidate_raw: &str,
    slot: &str,
) -> (
    String,
    Option<std::path::PathBuf>,
    Vec<crate::types::StatSensitivity>,
    Vec<String>,
) {
    let mut eng = lock_engine(engine);
    let league = resolve_active_league(&mut eng, Some(price_svc), rt);
    let build_path = eng.active_build_path();
    let sensitivities = eng.stat_sensitivities().to_vec();
    let mut targets: Vec<String> = if !slot.is_empty() {
        eng.guide_slot_target_affixes(slot)
    } else {
        Vec::new()
    };
    if targets.is_empty()
        && !slot.is_empty()
        && let Some(gm) = eng.evaluate_slot_guide_match(slot, candidate_raw)
    {
        if !gm.slot_priorities.is_empty() {
            targets.extend(gm.slot_priorities);
        } else {
            targets.extend(gm.matched_affixes);
            targets.extend(gm.missing_affixes);
        }
    }
    (league, build_path, sensitivities, targets)
}

fn attach_mod_removal_risks(
    engine: &Arc<Mutex<PobEngine>>,
    candidate_raw: &str,
    slot: &str,
    report: &mut crate::craft::DeterministicCraftReport,
) {
    if slot.is_empty() || report.item.explicit_mods.is_empty() || report.item.unidentified {
        return;
    }
    let mods: Vec<(usize, String)> = report
        .item
        .explicit_mods
        .iter()
        .filter(|m| !m.is_unrevealed_desecrated && !m.line.trim().is_empty())
        .take(6)
        .map(|m| {
            let target_line =
                if m.is_fractured && !m.line.to_ascii_lowercase().ends_with("(fractured)") {
                    format!("{} (fractured)", m.line)
                } else {
                    m.line.clone()
                };
            (m.index, target_line)
        })
        .collect();
    if mods.is_empty() {
        return;
    }
    let risks = {
        let mut eng = lock_engine(engine);
        eng.eval_item_mod_removals(candidate_raw, slot, &mods)
    };
    match risks {
        Ok(deltas) => report.mod_removal_risks = deltas,
        Err(e) => eprintln!("Warning: eval_item_mod_removals failed: {e}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_craft_report_job(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    wallet: &Arc<Mutex<DaemonWallet>>,
    rt: &DaemonRuntime,
    job_gen: Generation<CraftTag>,
    candidate_raw: String,
    slot: String,
) {
    if !rt.gens.craft.is_current(job_gen) {
        return;
    }
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ensure_craft_pool_loaded(engine, craft_svc, &rt.craft_pool_load_lock);
        if !rt.gens.craft.is_current(job_gen) {
            return;
        }
        let (league, build_path, sensitivities, guide_targets) = collect_craft_report_build_context(
            engine,
            price_svc.as_ref(),
            rt,
            &candidate_raw,
            &slot,
        );

        let eff_league = price_svc.effective_league(&league);
        let economy_opt = price_svc.cached_snapshot(&eff_league);
        let (wallet_snap, newly_loaded) = {
            let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
            let loaded =
                ensure_wallet_loaded(&mut w, &eff_league, price_svc, build_path.as_deref());
            (w.state.clone(), loaded)
        };
        if newly_loaded {
            rt.ui.send(UiEvent::WalletUpdated {
                wallet: Box::new(wallet_snap.clone()),
                refresh_craft: false,
            });
        }
        if !rt.gens.craft.is_current(job_gen) {
            return;
        }

        let live_current_price = price_svc
            .try_cached_live_price_default(&candidate_raw, &eff_league)
            .map(|est| (est.fair_ex, est.quick_sell_ex, est.patient_ex));
        let (pool_arc, weights_arc, rules_cfg) = load_craft_handles(craft_svc);
        let mut report = crate::craft::analyze_item_with_pool_arc_and_live_price(
            pool_arc.as_deref(),
            Some(weights_arc.as_ref()),
            &rules_cfg,
            &candidate_raw,
            Some(&wallet_snap),
            economy_opt.as_deref(),
            &sensitivities,
            &guide_targets,
            live_current_price,
        );
        if !rt.gens.craft.is_current(job_gen) {
            return;
        }

        attach_mod_removal_risks(engine, &candidate_raw, &slot, &mut report);
        if !rt.gens.craft.is_current(job_gen) {
            return;
        }

        rt.ui.send(UiEvent::CraftReportReady {
            candidate_raw,
            slot,
            generation: job_gen,
            report: Box::new(report),
            pool: pool_arc,
            weights: Some(weights_arc),
            economy: economy_opt,
        });
    }));
    if let Err(payload) = run {
        let msg = panic_payload_message(payload.as_ref());
        eprintln!("Error: craft-worker panicked on report gen {job_gen}: {msg}");
        if rt.gens.craft.is_current(job_gen) {
            rt.ui.send(UiEvent::CraftReportError {
                generation: job_gen,
                message: format!("Craft analysis failed: {msg}"),
            });
        }
    }
    rt.maybe_trim_process_heap();
}

fn estimate_solver_base_cost(
    price_svc: &PriceService,
    candidate_raw: &str,
    eff_league: &str,
    item: &crate::craft::CraftItemState,
) -> f64 {
    // Estimate realistic starting-base replacement cost so the MDP never
    // recommends throwing away an expensive or already-Fractured base for 5 Ex!
    let cached_base_ex = price_svc
        .try_cached_live_price_default(candidate_raw, eff_league)
        .map(|est| est.fair_ex)
        .filter(|&v| v.is_finite() && v > 0.0);
    if item.has_fractured() {
        cached_base_ex.unwrap_or(250.0).max(250.0)
    } else if let Some(px) = cached_base_ex {
        px.clamp(3.0, 5_000.0)
    } else if item.ilvl >= 82 {
        20.0
    } else if item.ilvl >= 78 {
        8.0
    } else {
        5.0
    }
}

fn run_craft_plan_job(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    wallet: &Arc<Mutex<DaemonWallet>>,
    rt: &DaemonRuntime,
    plan_job: PendingPlanJob,
) {
    let (plan_gen, candidate_raw, _slot, targets, mode, budget_ex) = plan_job;
    if !rt.gens.craft_plan.is_current(plan_gen) {
        return;
    }
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ensure_craft_pool_loaded(engine, craft_svc, &rt.craft_pool_load_lock);
        if !rt.gens.craft_plan.is_current(plan_gen) {
            return;
        }
        let (pool_opt, weights_arc, rules_config) = load_craft_handles(craft_svc);
        let Some(pool) = pool_opt else {
            if rt.gens.craft_plan.is_current(plan_gen) {
                rt.ui.send(UiEvent::CraftPlanError {
                    generation: plan_gen,
                    message: "Craft modifier pool failed to load from PoB 2.".to_string(),
                });
            }
            return;
        };

        let (league, build_path) = {
            let mut eng = lock_engine(engine);
            (
                resolve_active_league(&mut eng, Some(price_svc.as_ref()), rt),
                eng.active_build_path(),
            )
        };
        let eff_league = price_svc.effective_league(&league);
        let economy_opt = price_svc.cached_snapshot(&eff_league);
        let mut wallet_snap = {
            let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
            let _ = ensure_wallet_loaded(&mut w, &eff_league, price_svc, build_path.as_deref());
            w.state.clone()
        };
        wallet_snap.budget_ex = budget_ex.filter(|b| b.is_finite() && *b > 0.0);
        if mode == crate::craft::SolveMode::SsfOwnedOnly {
            wallet_snap.mode = crate::craft::BudgetMode::SsfOwnedOnly;
        }

        let item = crate::craft::CraftItemState::parse(&candidate_raw, Some(&pool));
        let est_base_cost =
            estimate_solver_base_cost(price_svc, &candidate_raw, &eff_league, &item);
        let cfg = crate::craft::CraftSolverConfig {
            mode,
            rules_config,
            base_cost_ex: est_base_cost,
            base_stock_ssf: if item.has_fractured() { 0 } else { 3 },
            ..Default::default()
        };
        let seed = 0xC4AF_7133_9001u64 ^ (targets.len() as u64);
        let (plan_report, _policy) = crate::craft::solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights_arc,
            &wallet_snap,
            economy_opt.as_deref(),
            &cfg,
            10_000,
            seed,
        );
        if !rt.gens.craft_plan.is_current(plan_gen) {
            return;
        }

        rt.ui.send(UiEvent::CraftPlanReady {
            candidate_raw,
            generation: plan_gen,
            plan: Box::new(plan_report),
        });
    }));
    if let Err(payload) = run {
        let msg = panic_payload_message(payload.as_ref());
        eprintln!("Error: craft-worker panicked on plan gen {plan_gen}: {msg}");
        if rt.gens.craft_plan.is_current(plan_gen) {
            rt.ui.send(UiEvent::CraftPlanError {
                generation: plan_gen,
                message: format!("Craft planner failed: {msg}"),
            });
        }
    }
    rt.maybe_trim_process_heap();
}

pub(crate) fn spawn_craft_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    profit_verify_tx: mpsc::Sender<ProfitVerifyJob>,
    rt: DaemonRuntime,
) -> mpsc::Sender<CraftJob> {
    let (tx, rx) = mpsc::channel::<CraftJob>();
    if let Err(e) = thread::Builder::new()
        .name("craft-worker".to_string())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let mut pending = PendingCraftJobs::default();
            loop {
                if pending.is_empty() {
                    let Ok(first_job) = rx.recv() else {
                        break;
                    };
                    pending.enqueue(first_job);
                }
                pending.drain_pending(&rx);

                // ── Priority 1: Interactive Virtual Bench Readonly PoB 2 Diff ──
                if let Some((bench_gen, virtual_raw, slot)) = pending.latest_bench.take() {
                    run_bench_pob_job(&engine, &rt, bench_gen, virtual_raw, slot);
                    continue;
                }
                // ── Priority 2: Interactive Deterministic + M2 Craft Report ──
                if let Some((job_gen, candidate_raw, slot)) = pending.latest_report.take() {
                    run_craft_report_job(
                        &engine,
                        &price_svc,
                        &craft_svc,
                        &wallet,
                        &rt,
                        job_gen,
                        candidate_raw,
                        slot,
                    );
                    continue;
                }
                // ── Priority 3: Craft M3 Dual MDP Solver + 10k Concrete MC Verification ──
                if let Some(plan_job) = pending.latest_plan.take() {
                    run_craft_plan_job(&engine, &price_svc, &craft_svc, &wallet, &rt, plan_job);
                    continue;
                }
                // ── Priority 4: Background Profit Craft Screen for Summary Tab ──
                if let Some(screen_job) = pending.latest_screen.take() {
                    run_profit_screen_job(
                        &engine,
                        &price_svc,
                        &craft_svc,
                        &wallet,
                        &profit_verify_tx,
                        &rt,
                        screen_job,
                    );
                }
            }
        })
    {
        eprintln!("Warning: failed to spawn craft-worker thread: {e}");
    }
    tx
}
