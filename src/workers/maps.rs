use crate::daemon::{resolve_active_league, resolve_active_league_cached};
use crate::platform::time::now_epoch_secs;
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, UiDispatcher};
use crate::types::PriceEstimate;
use crate::{UiEvent, lock_engine, worker_stack_small};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct DaemonMapSession {
    loaded_league: Option<String>,
    /// Last explicit non-empty league passed by a foreground handler or config/character source.
    /// `None` when operating in auto-detect mode so a temporary `"Standard"` fallback on tick 0
    /// never pins the poller away from the live detected league.
    explicit_league: Option<String>,
    pub(crate) tracker: crate::maps::SessionTracker,
    pub(crate) seeded_log_path: Option<PathBuf>,
    pub(super) log_configured: bool,
}

pub(crate) fn ensure_map_session_loaded(
    ms: &mut DaemonMapSession,
    league: &str,
    price_svc: &PriceService,
    client_log: Option<&Path>,
) {
    let trimmed_caller_league = league.trim();
    if !trimmed_caller_league.is_empty() {
        ms.explicit_league = Some(trimmed_caller_league.to_string());
    }
    let eff_league = {
        let resolved = price_svc.effective_league(trimmed_caller_league);
        if resolved.trim().is_empty() {
            "Standard".to_string()
        } else {
            resolved
        }
    };
    let div_rate_opt = price_svc
        .cached_snapshot(&eff_league)
        .map(|s| s.divine_ex_rate)
        .filter(|r| r.is_finite() && *r > 1.0);
    let div_rate = div_rate_opt.unwrap_or(crate::trade_http::DEFAULT_DIVINE_EXALT_RATE);

    let league_changed = !ms
        .loaded_league
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case(&eff_league));
    if league_changed {
        let prev_log_path = ms.seeded_log_path.clone();
        if ms.loaded_league.is_some() {
            // Drain any pending Client.txt lines into the outgoing league's tracker and persist
            // it to disk before swapping trackers so no runs or events are lost on league switch.
            if let Some(prev_lp) = prev_log_path.as_deref() {
                let _ = ms.tracker.poll_client_log(prev_lp);
            }
            if let Err(e) = ms.tracker.save() {
                eprintln!("Warning: failed saving map session before league switch: {e}");
            }
        }
        ms.tracker = crate::maps::SessionTracker::load_or_default(&eff_league, div_rate);
        ms.loaded_league = Some(eff_league);
        // Preserve the already-tracked Client.txt path across non-poller league switches
        // (e.g. `record_session_drop_if_valuable` passing `client_log = None`) and seed the
        // new tracker at current EOF immediately so lines written before the next poller tick
        // are never dropped and historical Client.txt content is never replayed.
        let target_lp = client_log.or(prev_log_path.as_deref());
        if let Some(lp) = target_lp {
            ms.tracker.seek_to_end(lp);
            ms.seeded_log_path = Some(lp.to_path_buf());
        } else {
            ms.seeded_log_path = None;
        }
    } else if let Some(rate) = div_rate_opt {
        ms.tracker.set_divine_exalt_rate(rate);
    }

    if let Some(lp) = client_log {
        ms.log_configured = true;
        if ms.seeded_log_path.as_deref() != Some(lp) {
            ms.tracker.seek_to_end(lp);
            ms.seeded_log_path = Some(lp.to_path_buf());
        }
    }
}

/// Returns `Some(total_ex)` if `est` is a confirmed (non-offline, non-loading) valuation worth
/// at least `1.0 Ex` across its stack, eligible for passive Map Session drop logging.
pub(crate) fn valuable_drop_ex(est: &PriceEstimate) -> Option<f64> {
    if !est.ok || est.loading || est.source.is_offline() {
        return None;
    }
    let qty = est.stack_size.unwrap_or(1).max(1) as f64;
    let total_ex = est.fair_ex * qty;
    (total_ex.is_finite() && total_ex >= 1.0).then_some(total_ex)
}

/// Logs an already-validated `total_ex` drop into the active [`crate::maps::SessionTracker`],
/// avoiding redundant `PriceEstimate` clones on the clipboard/price hot paths.
pub(crate) fn record_session_drop_ex(
    map_session: &Arc<Mutex<DaemonMapSession>>,
    price_svc: &PriceService,
    league: &str,
    raw: &str,
    total_ex: f64,
    client_log: Option<&Path>,
    ui: &UiDispatcher,
) -> bool {
    if !total_ex.is_finite() || total_ex < 1.0 {
        return false;
    }
    let now = now_epoch_secs();
    let update = {
        let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
        ensure_map_session_loaded(&mut ms, league, price_svc, client_log);
        let logged = ms
            .tracker
            .record_copied_drop_from_clipboard(raw, total_ex, now);
        if logged {
            if let Err(e) = ms.tracker.save() {
                eprintln!("Warning: failed saving map session: {e}");
            }
            Some((ms.tracker.snapshot(now), ms.log_configured))
        } else {
            None
        }
    };
    if let Some((snap, log_configured)) = update {
        ui.send(UiEvent::MapSessionUpdate {
            snapshot: Box::new(snap),
            log_configured,
        });
        true
    } else {
        false
    }
}

fn build_regex_context_from_parts(
    last_base_stats: &Arc<Mutex<HashMap<String, f64>>>,
    char_level: u32,
    arch_rep: Option<crate::pob::archetypes::BuildArchetypeReport>,
    danger_mods: &[String],
) -> crate::maps::BuildRegexContext {
    let base_stats = last_base_stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut ctx = crate::maps::BuildRegexContext::from_build_state(
        &base_stats,
        char_level,
        arch_rep.as_ref(),
        danger_mods,
    );
    // If no item has been compared yet (`base_stats` empty), seed rough defense layers from
    // the auto-detected archetype report so Waystone bricks still reflect the character.
    if !ctx.defense.has_stats
        && let Some(ref rep) = arch_rep
    {
        for layer in &rep.detected_defense_layers {
            let l = layer.to_ascii_lowercase();
            if l.contains("armour") || l.contains("armor") {
                ctx.defense.armour = true;
            }
            if l.contains("evasion") || l == "ev" {
                ctx.defense.evasion = true;
            }
            if l.contains("energy") || l == "es" {
                ctx.defense.energy_shield = true;
            }
            if l == "ci" || l.contains("chaos inoculation") {
                ctx.defense.chaos_inoculation = true;
                ctx.defense.energy_shield = true;
            }
            if l.contains("block") {
                ctx.defense.block = true;
            }
        }
    }
    ctx
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MapPollerStateKey {
    pub(super) in_map: bool,
    active_zone: String,
    maps_completed: usize,
    deaths: u32,
    drops_logged: usize,
    divine_exalt_rate_bits: u64,
    log_configured: bool,
    league: String,
}

impl MapPollerStateKey {
    fn from_key(key: (bool, &str, usize, u32, usize), ms: &DaemonMapSession) -> Self {
        let (in_map, active_zone, maps_completed, deaths, drops_logged) = key;
        Self {
            in_map,
            active_zone: active_zone.to_string(),
            maps_completed,
            deaths,
            drops_logged,
            divine_exalt_rate_bits: ms.tracker.divine_exalt_rate.to_bits(),
            log_configured: ms.log_configured,
            league: ms.tracker.league.clone(),
        }
    }

    fn matches_key(&self, key: (bool, &str, usize, u32, usize), ms: &DaemonMapSession) -> bool {
        let (in_map, active_zone, maps_completed, deaths, drops_logged) = key;
        self.in_map == in_map
            && self.active_zone == active_zone
            && self.maps_completed == maps_completed
            && self.deaths == deaths
            && self.drops_logged == drops_logged
            && self.divine_exalt_rate_bits == ms.tracker.divine_exalt_rate.to_bits()
            && self.log_configured == ms.log_configured
            && self.league == ms.tracker.league
    }

    pub(super) fn from_session(ms: &DaemonMapSession, now: u64) -> Self {
        Self::from_key(ms.tracker.state_key(now), ms)
    }

    #[cfg(test)]
    pub(super) fn matches(&self, ms: &DaemonMapSession, now: u64) -> bool {
        self.matches_key(ms.tracker.state_key(now), ms)
    }
}

pub(crate) fn spawn_map_session_poller(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    initial_league: String,
    initial_client_log: Option<PathBuf>,
    rt: DaemonRuntime,
) {
    let _ = thread::Builder::new()
        .name("map-session-poller".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let mut league = initial_league;
            let mut client_log = initial_client_log;
            let mut ticks_since_log_probe: u32 = 0;
            let mut seen_revs = (rt.live_sync.revision(), rt.config_revision());
            let mut synced_econ_key: Option<(String, u64)> = None;

            // Initial load & broadcast
            let initial_char_name = {
                let eng = lock_engine(&engine);
                eng.active_character_name()
            };
            let (mut last_state_key, mut last_broadcast_epoch) = {
                let now = now_epoch_secs();
                let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                ensure_map_session_loaded(&mut ms, &league, &price_svc, client_log.as_deref());
                ms.tracker.set_character_name(initial_char_name);
                ms.log_configured = client_log.is_some();
                let init_key = MapPollerStateKey::from_session(&ms, now);
                let snap = ms.tracker.snapshot(now);
                rt.ui.send(UiEvent::MapSessionUpdate {
                    snapshot: Box::new(snap),
                    log_configured: ms.log_configured,
                });
                (Some(init_key), now)
            };

            loop {
                if rt.shutdown.wait_timeout(Duration::from_secs(2)) {
                    break;
                }

                ticks_since_log_probe = ticks_since_log_probe.wrapping_add(1);
                // Driven directly from LiveSyncBus / config revisions (zero redundant stat(2) syscalls!).
                let cur_revs = (rt.live_sync.revision(), rt.config_revision());
                let cfg_changed = cur_revs != seen_revs;
                if cfg_changed {
                    seen_revs = cur_revs;
                }
                let periodic_probe = ticks_since_log_probe.is_multiple_of(15);
                let cur_eff = price_svc.effective_league(&league);
                let cur_econ_key = price_svc
                    .cached_snapshot(&cur_eff)
                    .map(|s| (cur_eff, s.fetched_epoch));
                let should_sync_econ = cur_econ_key.is_some() && cur_econ_key != synced_econ_key;
                // Always probe engine periodically (every 30s) so PoB build league switches are
                // detected even without config.toml edits, and whenever economy refreshed or config changed.
                let probed_engine = cfg_changed || should_sync_econ || periodic_probe;
                let mut fresh_char_name: Option<Option<String>> = None;
                if probed_engine {
                    let (found_log, fresh_league, char_name) = {
                        let mut eng = lock_engine(&engine);
                        let lg =
                            resolve_active_league_cached(&mut eng, Some(price_svc.as_ref()), &rt);
                        let log_opt = if client_log.is_none() || cfg_changed {
                            eng.config.resolve_client_log()
                        } else {
                            None
                        };
                        (log_opt, lg, eng.active_character_name())
                    };
                    fresh_char_name = Some(char_name);
                    let fresh_eff = price_svc.effective_league(&fresh_league);
                    if let Some(snap) = price_svc.cached_snapshot(&fresh_eff) {
                        synced_econ_key = Some((fresh_eff, snap.fetched_epoch));
                    }
                    if cfg_changed || found_log.is_some() {
                        client_log = found_log;
                    }
                    // Unconditionally adopt `fresh_league` (including empty "" when clearing
                    // an explicit `[price] league` override back to auto-detect).
                    league = fresh_league;
                }

                let now = now_epoch_secs();
                let to_broadcast = {
                    let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                    if probed_engine {
                        if league.trim().is_empty() {
                            ms.explicit_league = None;
                        }
                        if cfg_changed && client_log.is_none() {
                            ms.seeded_log_path = None;
                        }
                    } else if let Some(ref exp) = ms.explicit_league
                        && !exp.is_empty()
                        && !exp.eq_ignore_ascii_case(&league)
                    {
                        // Follow explicit foreground league changes without ever pinning a
                        // transient `"Standard"` auto-detect fallback.
                        league = exp.clone();
                    }
                    ensure_map_session_loaded(&mut ms, &league, &price_svc, client_log.as_deref());
                    if let Some(ch_opt) = fresh_char_name {
                        ms.tracker.set_character_name(ch_opt);
                    }
                    ms.log_configured = client_log.is_some();
                    let events = client_log
                        .as_deref()
                        .map_or(0, |p| ms.tracker.poll_client_log(p));
                    let ticked_changed = ms.tracker.tick(now);
                    if (events > 0 || ticked_changed)
                        && let Err(e) = ms.tracker.save()
                    {
                        eprintln!("Warning: failed saving map session: {e}");
                    }
                    // Compute state_key(now) ONCE per tick before checking changes/cloning snapshot!
                    let cur_key = ms.tracker.state_key(now);
                    let in_map = cur_key.0;
                    let changed = last_state_key
                        .as_ref()
                        .is_none_or(|prev| !prev.matches_key(cur_key, &ms));
                    let periodic_in_map = in_map && now.saturating_sub(last_broadcast_epoch) >= 5;
                    if changed || periodic_in_map {
                        last_state_key = Some(MapPollerStateKey::from_key(cur_key, &ms));
                        let snap = ms.tracker.snapshot(now);
                        last_broadcast_epoch = now;
                        Some((snap, ms.log_configured))
                    } else {
                        None
                    }
                };
                if let Some((snap, log_configured)) = to_broadcast {
                    rt.ui.send(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                }
            }
        });
}

pub(super) fn handle_reset_map_session(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    map_session: &Arc<Mutex<DaemonMapSession>>,
    rt: &DaemonRuntime,
) {
    let (league, client_log, char_name) = {
        let mut eng = lock_engine(engine);
        (
            resolve_active_league(&mut eng, Some(price_svc), rt),
            eng.config.resolve_client_log(),
            eng.active_character_name(),
        )
    };
    let now = now_epoch_secs();
    let (snap, log_configured) = {
        let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
        ensure_map_session_loaded(&mut ms, &league, price_svc, client_log.as_deref());
        ms.tracker.set_character_name(char_name);
        ms.log_configured = client_log.is_some();
        ms.tracker.reset();
        if let Err(e) = ms.tracker.save() {
            eprintln!("Warning: failed saving reset map session: {e}");
        }
        (ms.tracker.snapshot(now), ms.log_configured)
    };
    rt.ui.send(UiEvent::MapSessionUpdate {
        snapshot: Box::new(snap),
        log_configured,
    });
    rt.ui.send(UiEvent::StatusToast {
        message: "✓ Map session reset".to_string(),
        is_err: false,
    });
}

pub(super) fn handle_request_map_session(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    map_session: &Arc<Mutex<DaemonMapSession>>,
    last_base_stats: &Arc<Mutex<HashMap<String, f64>>>,
    rt: &DaemonRuntime,
) {
    let (league, client_log, char_name, char_level, arch_rep, danger_mods) = {
        let mut eng = lock_engine(engine);
        (
            resolve_active_league(&mut eng, Some(price_svc), rt),
            eng.config.resolve_client_log(),
            eng.active_character_name(),
            eng.character_level(),
            eng.current_archetype_report(),
            eng.config.waystone.danger_mods.clone(),
        )
    };
    let now = now_epoch_secs();
    let (snap, log_configured) = {
        let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
        ensure_map_session_loaded(&mut ms, &league, price_svc, client_log.as_deref());
        ms.tracker.set_character_name(char_name);
        ms.log_configured = client_log.is_some();
        let events = client_log
            .as_deref()
            .map_or(0, |p| ms.tracker.poll_client_log(p));
        let ticked_changed = ms.tracker.tick(now);
        if (events > 0 || ticked_changed)
            && let Err(e) = ms.tracker.save()
        {
            eprintln!("Warning: failed saving map session: {e}");
        }
        (ms.tracker.snapshot(now), ms.log_configured)
    };
    let ctx = build_regex_context_from_parts(last_base_stats, char_level, arch_rep, &danger_mods);
    rt.ui.send(UiEvent::BuildRegexContextReady(Box::new(ctx)));
    rt.ui.send(UiEvent::MapSessionUpdate {
        snapshot: Box::new(snap),
        log_configured,
    });
}
