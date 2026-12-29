use super::build::{
    handle_clear_guide, handle_cycle_preset, handle_equip, handle_refresh_guide,
    handle_set_guide_stage, handle_sync_now, handle_toggle_rotation_skill,
};
use super::craft::{CraftJob, DaemonCraftState, DaemonWallet, ensure_wallet_loaded};
use super::maps::{DaemonMapSession, handle_request_map_session, handle_reset_map_session};
use super::panic_payload_message;
use super::price::{PriceDispatcher, handle_cycle_sell_strictness, handle_price_item};
use super::profit_verify::{ProfitVerifyJob, ProfitVerifyMode};
use crate::cli::{
    handle_ui_set_guide_source, is_safe_open_url, is_valid_anchor, open_safe_url_detached,
    read_clipboard_guide_source,
};
use crate::clipboard::copy_text_to_wayland_clipboard;
use crate::config::AppConfig;
use crate::daemon::{
    resolve_active_league, spawn_background_guide_fetch, sync_engine_after_ui_self_persist,
};
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, DoctorTag, Generation};
use crate::ui::UiAction;
use crate::{UiEvent, lock_engine, worker_stack_medium};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

struct UiActionContext {
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    last_base_stats: Arc<Mutex<HashMap<String, f64>>>,
    craft_tx: mpsc::Sender<CraftJob>,
    profit_verify_tx: mpsc::Sender<ProfitVerifyJob>,
    doctor_tx: mpsc::Sender<Generation<DoctorTag>>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
}

/// Coalesces consecutive queued `SetPosition` / `SetScale` / `SetAnchor` actions before touching
/// disk or locking `PobEngine` (drag/zoom bursts collapse to 1 write!).
fn coalesce_ui_action(
    act: UiAction,
    action_rx: &mpsc::Receiver<UiAction>,
    pending_next: &mut Option<UiAction>,
) -> UiAction {
    match act {
        UiAction::SetPosition { mut x, mut y } => {
            while let Ok(next) = action_rx.try_recv() {
                match next {
                    UiAction::SetPosition { x: nx, y: ny } => {
                        x = nx;
                        y = ny;
                    }
                    other => {
                        *pending_next = Some(other);
                        break;
                    }
                }
            }
            UiAction::SetPosition { x, y }
        }
        UiAction::SetScale(mut s) => {
            while let Ok(next) = action_rx.try_recv() {
                match next {
                    UiAction::SetScale(ns) => s = ns,
                    other => {
                        *pending_next = Some(other);
                        break;
                    }
                }
            }
            UiAction::SetScale(s)
        }
        UiAction::SetAnchor(mut a) => {
            while let Ok(next) = action_rx.try_recv() {
                match next {
                    UiAction::SetAnchor(na) => a = na,
                    other => {
                        *pending_next = Some(other);
                        break;
                    }
                }
            }
            UiAction::SetAnchor(a)
        }
        other => other,
    }
}

fn apply_ui_self_persist(
    ctx: &UiActionContext,
    persisted: bool,
    mutate_ui: impl FnOnce(&mut crate::config::UiConfig),
) {
    let pending_guide = {
        let mut eng = lock_engine(&ctx.engine);
        if persisted {
            sync_engine_after_ui_self_persist(&mut eng, Some(ctx.price_svc.as_ref()), &ctx.rt);
        }
        mutate_ui(&mut eng.config.ui);
        eng.pending_remote_guide_source()
    };
    if let Some(src) = pending_guide {
        spawn_background_guide_fetch(ctx.engine.clone(), src, false, ctx.rt.clone());
    }
}

fn handle_set_anchor(ctx: &UiActionContext, new_anchor: String) {
    if !is_valid_anchor(&new_anchor) {
        return;
    }
    let persisted = match AppConfig::persist_ui_anchor(&new_anchor) {
        Ok(changed) => changed,
        Err(e) => {
            eprintln!("Warning: failed to persist ui.anchor: {e}");
            false
        }
    };
    apply_ui_self_persist(ctx, persisted, |ui| {
        ui.anchor = new_anchor;
        ui.pos_x = None;
        ui.pos_y = None;
    });
}

fn handle_set_position(ctx: &UiActionContext, x: i32, y: i32) {
    let nx = x.max(0);
    let ny = y.max(0);
    let persisted = match AppConfig::persist_ui_position(nx, ny) {
        Ok(changed) => changed,
        Err(e) => {
            eprintln!("Warning: failed to persist ui.pos_x/pos_y: {e}");
            false
        }
    };
    apply_ui_self_persist(ctx, persisted, |ui| {
        ui.pos_x = Some(nx);
        ui.pos_y = Some(ny);
    });
}

fn handle_set_scale(ctx: &UiActionContext, new_scale: f64) {
    let clamped = crate::config::UiConfig::clamp_scale(new_scale);
    let rounded = (clamped * 100.0).round() / 100.0;
    let persisted = match AppConfig::persist_ui_scale(rounded) {
        Ok(changed) => changed,
        Err(e) => {
            eprintln!("Warning: failed to persist ui.scale: {e}");
            false
        }
    };
    apply_ui_self_persist(ctx, persisted, |ui| {
        ui.scale = rounded;
    });
}

fn handle_paste_and_load_guide(ctx: &UiActionContext, slots: Vec<String>, candidate_raw: String) {
    match read_clipboard_guide_source() {
        Ok(pasted) => {
            handle_ui_set_guide_source(
                &ctx.engine,
                &ctx.price_svc,
                pasted,
                slots,
                candidate_raw,
                &ctx.rt,
            );
        }
        Err(err) => {
            ctx.rt.ui.send(UiEvent::GuideStatus {
                loading: false,
                source: None,
                status: None,
                error: Some(err.to_string()),
                stage_manual: None,
                generation: None,
            });
        }
    }
}

fn handle_open_craft_buy_search(
    ctx: &UiActionContext,
    item_type: String,
    base_name: String,
    min_ilvl: u8,
    targets: Vec<crate::craft::solver::CraftTargetSpec>,
) {
    let league = {
        let mut eng = lock_engine(&ctx.engine);
        resolve_active_league(&mut eng, Some(ctx.price_svc.as_ref()), &ctx.rt)
    };
    let eff_league = ctx.price_svc.effective_league(&league);
    let base_opt = (!base_name.trim().is_empty()).then_some(base_name.as_str());
    match crate::craft::build_craft_target_trade_query(
        &item_type,
        base_opt,
        min_ilvl,
        &targets,
        &eff_league,
    ) {
        Ok((_, url)) => {
            if is_safe_open_url(&url) {
                open_safe_url_detached(&url, &ctx.rt.ui);
                ctx.rt.ui.send(UiEvent::StatusToast {
                    message: "✓ Opened Trade2 Buy-Similar search".to_string(),
                    is_err: false,
                });
            } else {
                eprintln!("Refusing to open non-allowlisted craft buy URL: {url}");
                ctx.rt.ui.send(UiEvent::StatusToast {
                    message: "Blocked unsafe Trade2 URL.".to_string(),
                    is_err: true,
                });
            }
        }
        Err(e) => {
            ctx.rt.ui.send(UiEvent::StatusToast {
                message: e.to_string(),
                is_err: true,
            });
        }
    }
}

fn mutate_wallet_and_notify(
    ctx: &UiActionContext,
    mutate: impl FnOnce(&mut crate::craft::WalletState),
) {
    let (league, build_path) = {
        let mut eng = lock_engine(&ctx.engine);
        (
            resolve_active_league(&mut eng, Some(ctx.price_svc.as_ref()), &ctx.rt),
            eng.active_build_path(),
        )
    };
    let snap = {
        let mut w = ctx.wallet.lock().unwrap_or_else(|e| e.into_inner());
        ensure_wallet_loaded(&mut w, &league, &ctx.price_svc, build_path.as_deref());
        mutate(&mut w.state);
        if let Err(e) = w.state.save() {
            eprintln!("Warning: failed saving crafting wallet: {e}");
        }
        w.state.clone()
    };
    ctx.rt.ui.send(UiEvent::WalletUpdated {
        wallet: Box::new(snap),
        refresh_craft: true,
    });
}

impl UiActionContext {
    fn send_gen_job<T, Tag>(
        &self,
        counter: &crate::runtime::GenerationCounter<Tag>,
        generation: Generation<Tag>,
        tx: &mpsc::Sender<T>,
        job: T,
        err_label: &str,
        err_event: Option<UiEvent>,
    ) {
        if counter.is_current(generation)
            && let Err(e) = tx.send(job)
        {
            eprintln!("Error: {err_label}: {e}");
            if counter.is_current(generation)
                && let Some(ev) = err_event
            {
                self.rt.ui.send(ev);
            }
        }
    }
}

fn try_dispatch_craft_tx_action(ctx: &UiActionContext, act: UiAction) -> Option<UiAction> {
    let gens = &ctx.rt.gens;
    match act {
        UiAction::RequestCraftReport {
            candidate_raw,
            slot,
            generation,
        } => {
            ctx.send_gen_job(
                &gens.craft,
                generation,
                &ctx.craft_tx,
                CraftJob::Report {
                    generation,
                    candidate_raw,
                    slot,
                },
                "craft-worker channel closed",
                Some(UiEvent::CraftReportError {
                    generation,
                    message: "Craft worker unavailable. Restart overlay.".to_string(),
                }),
            );
            None
        }
        UiAction::ScreenCraftProfit {
            candidate_raw,
            live_price,
            sell_threshold_ex,
            generation,
        } => {
            ctx.send_gen_job(
                &gens.summary_profit,
                generation,
                &ctx.craft_tx,
                CraftJob::ProfitScreen {
                    generation,
                    candidate_raw,
                    live_price,
                    sell_threshold_ex,
                },
                "craft-worker channel closed on ScreenCraftProfit",
                None,
            );
            None
        }
        UiAction::SolveCraftPlan {
            candidate_raw,
            slot,
            targets,
            mode,
            budget_ex,
            generation,
        } => {
            ctx.send_gen_job(
                &gens.craft_plan,
                generation,
                &ctx.craft_tx,
                CraftJob::SolvePlan {
                    generation,
                    candidate_raw,
                    slot,
                    targets,
                    mode,
                    budget_ex,
                },
                "craft-worker channel closed on SolveCraftPlan",
                Some(UiEvent::CraftPlanError {
                    generation,
                    message: "Craft planner unavailable. Restart overlay.".to_string(),
                }),
            );
            None
        }
        UiAction::EvalVirtualBenchPob {
            virtual_raw,
            slot,
            generation,
        } => {
            ctx.send_gen_job(
                &gens.bench_pob,
                generation,
                &ctx.craft_tx,
                CraftJob::EvalBenchPob {
                    generation,
                    virtual_raw,
                    slot,
                },
                "craft-worker channel closed on EvalVirtualBenchPob",
                Some(UiEvent::BenchPobDeltaReady {
                    generation,
                    dps_pct: 0.0,
                    ehp_pct: 0.0,
                    max_hit_delta: 0.0,
                    summary: "Virtual PoB worker unavailable.".to_string(),
                }),
            );
            None
        }
        other => Some(other),
    }
}

fn try_dispatch_guide_or_layout_action(ctx: &UiActionContext, act: UiAction) -> Option<UiAction> {
    match act {
        UiAction::SetAnchor(new_anchor) => {
            handle_set_anchor(ctx, new_anchor);
            None
        }
        UiAction::SetPosition { x, y } => {
            handle_set_position(ctx, x, y);
            None
        }
        UiAction::SetScale(new_scale) => {
            handle_set_scale(ctx, new_scale);
            None
        }
        UiAction::SetGuideStage {
            index,
            slots,
            candidate_raw,
        } => {
            handle_set_guide_stage(
                &ctx.engine,
                &ctx.price_svc,
                &ctx.rt,
                index,
                slots,
                candidate_raw,
            );
            None
        }
        UiAction::SetGuideSource {
            source,
            slots,
            candidate_raw,
        } => {
            handle_ui_set_guide_source(
                &ctx.engine,
                &ctx.price_svc,
                source,
                slots,
                candidate_raw,
                &ctx.rt,
            );
            None
        }
        UiAction::PasteAndLoadGuide {
            slots,
            candidate_raw,
        } => {
            handle_paste_and_load_guide(ctx, slots, candidate_raw);
            None
        }
        UiAction::RefreshGuide {
            slots,
            candidate_raw,
        } => {
            handle_refresh_guide(&ctx.engine, &ctx.rt, slots, candidate_raw);
            None
        }
        UiAction::ClearGuide { candidate_raw } => {
            handle_clear_guide(&ctx.engine, &ctx.price_svc, &ctx.rt, candidate_raw);
            None
        }
        UiAction::VerifyCraftProfit {
            candidate_raw,
            slot,
            generation,
            profit_report,
            max_probes,
        } => {
            ctx.send_gen_job(
                &ctx.rt.gens.profit_verify,
                generation,
                &ctx.profit_verify_tx,
                ProfitVerifyJob {
                    mode: ProfitVerifyMode::CraftTab { generation, slot },
                    candidate_raw,
                    profit_report: *profit_report,
                    max_probes,
                },
                "profit-verify channel closed",
                None,
            );
            None
        }
        UiAction::RequestBuildDoctor { generation } => {
            ctx.send_gen_job(
                &ctx.rt.gens.doctor,
                generation,
                &ctx.doctor_tx,
                generation,
                "doctor-worker channel closed",
                Some(UiEvent::BuildDoctorError {
                    generation,
                    message: "Build Doctor worker unavailable. Restart overlay.".to_string(),
                }),
            );
            None
        }
        other => Some(other),
    }
}

fn dispatch_ui_action(ctx: &UiActionContext, act: UiAction) {
    let Some(act) = try_dispatch_craft_tx_action(ctx, act) else {
        return;
    };
    let Some(act) = try_dispatch_guide_or_layout_action(ctx, act) else {
        return;
    };
    match act {
        UiAction::Equip { item_text, slot } => handle_equip(&ctx.engine, &ctx.rt, item_text, slot),
        UiAction::SyncNow => handle_sync_now(&ctx.engine, &ctx.price_svc, &ctx.rt),
        UiAction::ToggleRotationSkill {
            skill,
            include,
            candidate_raw,
        } => handle_toggle_rotation_skill(&ctx.engine, &ctx.rt, skill, include, candidate_raw),
        UiAction::CyclePreset { candidate_raw } => handle_cycle_preset(
            &ctx.engine,
            &ctx.price_svc,
            &ctx.craft_svc,
            &ctx.rt,
            candidate_raw,
        ),
        UiAction::PriceItem {
            candidate_raw,
            options,
            persist_prefs,
            generation,
        } => handle_price_item(
            &ctx.engine,
            &ctx.price_svc,
            &ctx.price_dispatcher,
            &ctx.rt,
            candidate_raw,
            options,
            persist_prefs,
            generation,
        ),
        UiAction::CycleSellStrictness => {
            handle_cycle_sell_strictness(&ctx.engine, &ctx.price_svc, &ctx.rt)
        }
        UiAction::OpenCraftBuySearch {
            item_type,
            base_name,
            min_ilvl,
            targets,
        } => handle_open_craft_buy_search(ctx, item_type, base_name, min_ilvl, targets),
        UiAction::UpdateWallet {
            mode,
            valuation,
            budget_ex,
        } => mutate_wallet_and_notify(ctx, |st| {
            st.mode = mode;
            st.valuation = valuation;
            st.budget_ex = budget_ex.filter(|b| b.is_finite() && *b > 0.0);
            st.updated_epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
        }),
        UiAction::AdjustWalletStack { name, delta } => mutate_wallet_and_notify(ctx, |st| {
            st.add_to_stack(&name, delta);
        }),
        UiAction::CopyPriceText(text) | UiAction::CopyRegexText(text) => {
            if let Err(err) = copy_text_to_wayland_clipboard(&text) {
                eprintln!("Warning: {err}");
                ctx.rt.ui.send(UiEvent::StatusToast {
                    message: err.to_string(),
                    is_err: true,
                });
            }
        }
        UiAction::ResetMapSession => {
            handle_reset_map_session(&ctx.engine, &ctx.price_svc, &ctx.map_session, &ctx.rt)
        }
        UiAction::RequestMapSession => handle_request_map_session(
            &ctx.engine,
            &ctx.price_svc,
            &ctx.map_session,
            &ctx.last_base_stats,
            &ctx.rt,
        ),
        UiAction::OpenUrl(url) => {
            if is_safe_open_url(&url) {
                open_safe_url_detached(&url, &ctx.rt.ui);
            } else {
                eprintln!("Refusing to open non-allowlisted URL: {url}");
            }
        }
        UiAction::SetAnchor(_)
        | UiAction::SetPosition { .. }
        | UiAction::SetScale(_)
        | UiAction::SetGuideStage { .. }
        | UiAction::SetGuideSource { .. }
        | UiAction::PasteAndLoadGuide { .. }
        | UiAction::RefreshGuide { .. }
        | UiAction::ClearGuide { .. }
        | UiAction::RequestCraftReport { .. }
        | UiAction::VerifyCraftProfit { .. }
        | UiAction::ScreenCraftProfit { .. }
        | UiAction::SolveCraftPlan { .. }
        | UiAction::EvalVirtualBenchPob { .. }
        | UiAction::RequestBuildDoctor { .. } => unreachable!(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_ui_action_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    last_base_stats: Arc<Mutex<HashMap<String, f64>>>,
    craft_tx: mpsc::Sender<CraftJob>,
    profit_verify_tx: mpsc::Sender<ProfitVerifyJob>,
    doctor_tx: mpsc::Sender<Generation<DoctorTag>>,
    action_rx: mpsc::Receiver<UiAction>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
) {
    let ctx = UiActionContext {
        engine,
        price_svc,
        craft_svc,
        wallet,
        map_session,
        last_base_stats,
        craft_tx,
        profit_verify_tx,
        doctor_tx,
        price_dispatcher,
        rt,
    };
    let _ = thread::Builder::new()
        .name("ui-action".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            let mut pending_next: Option<UiAction> = None;
            loop {
                let act = match pending_next.take() {
                    Some(a) => a,
                    None => match action_rx.recv() {
                        Ok(a) => a,
                        Err(_) => break,
                    },
                };
                let act = coalesce_ui_action(act, &action_rx, &mut pending_next);
                let act_run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    dispatch_ui_action(&ctx, act);
                }));
                if let Err(payload) = act_run {
                    let msg = panic_payload_message(payload.as_ref());
                    eprintln!("Error: ui-action worker panicked: {msg}");
                    ctx.rt.ui.send(UiEvent::StatusToast {
                        message: format!("Overlay action failed: {msg}"),
                        is_err: true,
                    });
                }
            }
        });
}
