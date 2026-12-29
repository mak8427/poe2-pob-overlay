use super::craft::{DaemonCraftState, DaemonWallet, ensure_craft_pool_loaded, load_craft_handles};
use super::panic_payload_message;
use crate::daemon::resolve_active_league;
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, Generation, ProfitVerifyTag, SummaryProfitTag};
use crate::{UiEvent, lock_engine, worker_stack_medium};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

pub(super) type PendingScreenJob = (
    Generation<SummaryProfitTag>,
    String,
    Option<(f64, f64, f64)>,
    f64,
);

/// Fast ~1 µs line pre-scan rejecting uncraftable or low-iLvl items (`Rarity: Unique`/`Relic`/
/// `Currency`/`Gem`, `Corrupted`, `Mirrored`, `Sanctified`, `Unidentified`, `Item Level: < 65`)
/// BEFORE loading `CraftPool` or running full `CraftItemState::parse`.
pub(super) fn summary_profit_prescan_eligible(raw: &str) -> bool {
    let mut ilvl: Option<u32> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rarity) = trimmed.strip_prefix("Rarity:") {
            let r = rarity.trim();
            if r.eq_ignore_ascii_case("Unique")
                || r.eq_ignore_ascii_case("Relic")
                || r.eq_ignore_ascii_case("Currency")
                || r.eq_ignore_ascii_case("Gem")
            {
                return false;
            }
        } else if trimmed == "Corrupted"
            || trimmed == "Mirrored"
            || trimmed == "Sanctified"
            || trimmed == "Unidentified"
        {
            return false;
        } else if let Some(rest) = trimmed.strip_prefix("Item Level:")
            && let Ok(lvl) = rest.trim().parse::<u32>()
        {
            ilvl = Some(lvl);
            if lvl < 65 {
                return false;
            }
        }
    }
    ilvl.is_some_and(|l| l >= 65)
}

pub(super) fn run_profit_screen_job(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    wallet: &Arc<Mutex<DaemonWallet>>,
    profit_verify_tx: &mpsc::Sender<ProfitVerifyJob>,
    rt: &DaemonRuntime,
    job: PendingScreenJob,
) {
    let (screen_gen, candidate_raw, live_price, sell_threshold_ex) = job;
    if !rt.gens.summary_profit.is_current(screen_gen)
        || !summary_profit_prescan_eligible(&candidate_raw)
    {
        return;
    }

    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ensure_craft_pool_loaded(engine, craft_svc, &rt.craft_pool_load_lock);
        if !rt.gens.summary_profit.is_current(screen_gen) {
            return;
        }
        let (pool_opt, weights_arc, rules_cfg) = load_craft_handles(craft_svc);
        let Some(pool) = pool_opt else {
            return;
        };
        let item = crate::craft::CraftItemState::parse(&candidate_raw, Some(&pool));
        if !item.is_craftable() || item.ilvl < 65 || item.unidentified {
            return;
        }
        let eff_league = price_svc.effective_league("");
        let economy_opt = price_svc.cached_snapshot(&eff_league);
        let div_rate = economy_opt
            .as_deref()
            .map(|e| e.divine_ex_rate)
            .filter(|&r| r.is_finite() && r > 1.0)
            .unwrap_or(100.0);
        let live_anchor = live_price.or_else(|| {
            price_svc
                .try_cached_live_price_default(&candidate_raw, &eff_league)
                .map(|est| (est.fair_ex, est.quick_sell_ex, est.patient_ex))
        });
        let wallet_snap = {
            let w = wallet.lock().unwrap_or_else(|e| e.into_inner());
            w.state.clone()
        };
        let tag_refs = item.effective_tag_refs();
        let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
        let is_flask = item.item_type.eq_ignore_ascii_case("Flask");
        let is_charm = item.item_type.eq_ignore_ascii_case("Charm");
        let is_non_equip = is_jewel || is_flask || is_charm;
        let include_veiled = !is_non_equip
            && item.rarity == crate::types::ItemRarity::Rare
            && (item.has_unrevealed_desecrated() || !item.has_desecrated());
        let pools: &[crate::craft::ModPoolKind] = if is_jewel {
            &[crate::craft::ModPoolKind::Jewel]
        } else if is_flask {
            &[crate::craft::ModPoolKind::Flask]
        } else if is_charm {
            &[crate::craft::ModPoolKind::Charm]
        } else if include_veiled {
            &[
                crate::craft::ModPoolKind::Item,
                crate::craft::ModPoolKind::Veiled,
            ]
        } else {
            &[crate::craft::ModPoolKind::Item]
        };
        let elig = pool.eligible_mods_for_item(&tag_refs, item.ilvl, pools, None, !is_non_equip);
        let profit_rep = crate::craft::recommend_profit_moves_with_live_price(
            &candidate_raw,
            &pool,
            &item,
            &weights_arc,
            &wallet_snap,
            economy_opt.as_deref(),
            &rules_cfg,
            &elig,
            live_anchor,
        );
        if !rt.gens.summary_profit.is_current(screen_gen) {
            return;
        }
        let min_profit_ex = (0.20 * sell_threshold_ex).clamp(3.0, 25.0);
        // If any top candidate is flagged SuspiciousOod OR is a large unverified
        // endgame claim (iLv >= 75) with safe Trade2 headroom, verify on Trade2
        // BEFORE flashing Summary!
        let needs_trade_verify = profit_rep.moves.iter().take(2).any(|m| {
            m.verify_probe.is_some()
                && (m.verification == crate::craft::ProfitVerificationState::SuspiciousOod
                    || (m.verification == crate::craft::ProfitVerificationState::MlEstimate
                        && m.net_profit_ex >= min_profit_ex
                        && m.profit_prob >= 0.45))
        });
        if needs_trade_verify
            && item.ilvl >= 75
            && crate::craft::has_verifiable_profit_candidates(&profit_rep)
            && price_svc.has_profit_verify_headroom(2)
        {
            let _ = profit_verify_tx.send(ProfitVerifyJob {
                mode: ProfitVerifyMode::SummaryScreen {
                    generation: screen_gen,
                    min_profit_ex,
                    div_rate,
                },
                candidate_raw,
                profit_report: profit_rep,
                max_probes: 2,
            });
            return;
        }
        let signal = crate::craft::summary_profit_signal_from_report(
            &profit_rep,
            min_profit_ex,
            div_rate,
            true,
        );
        if rt.gens.summary_profit.is_current(screen_gen) {
            rt.ui.send(UiEvent::SummaryProfitScreened {
                candidate_raw,
                generation: screen_gen,
                signal,
            });
        }
    }));
    if let Err(payload) = run {
        let msg = panic_payload_message(payload.as_ref());
        eprintln!("Error: craft-worker panicked on ProfitScreen gen {screen_gen}: {msg}");
    }
}

pub(crate) enum ProfitVerifyMode {
    CraftTab {
        generation: Generation<ProfitVerifyTag>,
        slot: String,
    },
    SummaryScreen {
        generation: Generation<SummaryProfitTag>,
        min_profit_ex: f64,
        div_rate: f64,
    },
}

pub(crate) struct ProfitVerifyJob {
    pub(crate) mode: ProfitVerifyMode,
    pub(crate) candidate_raw: String,
    pub(crate) profit_report: crate::craft::ProfitCraftReport,
    pub(crate) max_probes: usize,
}

/// Dedicated background worker for Layer-3 iterative Trade2 profit verification so network probes
/// never block `<10 ms` local `craft-worker` reports or Virtual Bench PoB evaluations.
pub(crate) fn spawn_profit_verify_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    rt: DaemonRuntime,
) -> mpsc::Sender<ProfitVerifyJob> {
    let (tx, rx) = mpsc::channel::<ProfitVerifyJob>();
    if let Err(e) = thread::Builder::new()
        .name("profit-verify".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            while let Ok(first_job) = rx.recv() {
                let mut latest_craft: Option<ProfitVerifyJob> = None;
                let mut latest_summary: Option<ProfitVerifyJob> = None;
                let mut enqueue = |job: ProfitVerifyJob| match job.mode {
                    ProfitVerifyMode::CraftTab { generation, .. } => {
                        if latest_craft.as_ref().is_none_or(|cur| match cur.mode {
                            ProfitVerifyMode::CraftTab { generation: g, .. } => generation >= g,
                            _ => true,
                        }) {
                            latest_craft = Some(job);
                        }
                    }
                    ProfitVerifyMode::SummaryScreen { generation, .. } => {
                        if latest_summary.as_ref().is_none_or(|cur| match cur.mode {
                            ProfitVerifyMode::SummaryScreen { generation: g, .. } => {
                                generation >= g
                            }
                            _ => true,
                        }) {
                            latest_summary = Some(job);
                        }
                    }
                };
                enqueue(first_job);
                while let Ok(more) = rx.try_recv() {
                    enqueue(more);
                }

                // 1. Prioritize interactive Craft tab verification.
                if let Some(job) = latest_craft
                    && let ProfitVerifyMode::CraftTab {
                        generation: job_gen,
                        slot,
                    } = job.mode
                    && rt.gens.profit_verify.is_current(job_gen)
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let league = {
                            let mut eng = lock_engine(&engine);
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt)
                        };
                        if !rt.gens.profit_verify.is_current(job_gen) {
                            return;
                        }
                        let mut rep = job.profit_report;
                        let raw = job.candidate_raw;
                        crate::craft::verify_profit_report_iterative(
                            &price_svc,
                            &mut rep,
                            &league,
                            job.max_probes.min(3),
                            || {
                                !rt.gens.profit_verify.is_current(job_gen)
                                    || rt.shutdown.is_requested()
                            },
                            |updated| {
                                if rt.gens.profit_verify.is_current(job_gen) {
                                    rt.ui.send(UiEvent::ProfitVerificationUpdate {
                                        candidate_raw: raw.clone(),
                                        slot: slot.clone(),
                                        generation: job_gen,
                                        profit_report: Box::new(updated.clone()),
                                    });
                                }
                            },
                        );
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!("Error: profit-verify worker panicked on gen {job_gen}: {msg}");
                    }
                }

                // 2. Background Summary Profit Craft screening (only notifies Summary after
                //    Trade2 confirms +EV >= materiality floor).
                if let Some(job) = latest_summary
                    && let ProfitVerifyMode::SummaryScreen {
                        generation: screen_gen,
                        min_profit_ex,
                        div_rate,
                    } = job.mode
                    && rt.gens.summary_profit.is_current(screen_gen)
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let league = price_svc.effective_league("");
                        if !rt.gens.summary_profit.is_current(screen_gen) {
                            return;
                        }
                        let mut rep = job.profit_report;
                        let raw = job.candidate_raw;
                        crate::craft::verify_profit_report_iterative(
                            &price_svc,
                            &mut rep,
                            &league,
                            job.max_probes.min(2),
                            || {
                                !rt.gens.summary_profit.is_current(screen_gen)
                                    || rt.shutdown.is_requested()
                            },
                            |_| {},
                        );
                        if rt.gens.summary_profit.is_current(screen_gen) {
                            let signal = crate::craft::summary_profit_signal_from_report(
                                &rep,
                                min_profit_ex,
                                div_rate,
                                false,
                            );
                            rt.ui.send(UiEvent::SummaryProfitScreened {
                                candidate_raw: raw,
                                generation: screen_gen,
                                signal,
                            });
                        }
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!(
                            "Error: profit-verify summary screen panicked on gen {screen_gen}: {msg}"
                        );
                    }
                }
            }
        })
    {
        eprintln!("Warning: failed to spawn profit-verify worker: {e}");
    }
    tx
}
