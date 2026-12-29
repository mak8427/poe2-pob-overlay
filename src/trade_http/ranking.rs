use super::parsers::parse_age_hours_static;
use super::scoring::{
    assign_tiers, freshness_bonus, score_trade_item, score_waystone_trade_item, sort_key,
};
use super::{
    BOOKMARKLET_VER, TradeHttpState, parse_price_exalt_with_rates, resolve_chaos_exalt_rate,
    resolve_divine_exalt_rate, resolve_live_or_fallback_rates,
};
use crate::config::ScoringWeights;
use crate::daemon::sync_shared_economy_into;
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::runtime::DaemonRuntime;
use crate::types::{ComparisonResult, ItemRarity, SlotDecision, SlotVerdict};
use crate::{
    lock_engine, reload_config_and_notify_ui, resolve_active_league_no_reload,
    resolve_league_with_hint, spawn_background_guide_fetch,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MAX_BATCH_ITEMS: usize = 100;
const ENGINE_LOCK_CHUNK_SIZE: usize = 8;

#[derive(Debug, Deserialize)]
pub(super) struct RankRequest {
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    focus_skill: Option<String>,
    #[serde(default)]
    sort_by: Option<String>,
    #[serde(default)]
    fresh_only: bool,
    #[serde(default)]
    normalize_q20: bool,
    #[serde(default)]
    divine_exalt_rate: Option<f64>,
    #[serde(default)]
    items: Vec<TradeItemInput>,
}

#[derive(Debug, Deserialize)]
pub(super) struct TradeItemInput {
    #[serde(default)]
    pub(super) id: String,
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) base: String,
    #[serde(default)]
    pub(super) price_text: String,
    #[serde(default)]
    pub(super) seller: String,
    #[serde(default)]
    pub(super) age_text: String,
    #[serde(default)]
    pub(super) online_status: String,
    #[serde(default)]
    pub(super) raw_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct TradeSkillSnap {
    pub(super) name: String,
    pub(super) is_main: bool,
    pub(super) dps_old: f64,
    pub(super) dps_new: f64,
    pub(super) dps_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ScoreWeightsSnap {
    pub(super) dps: f64,
    pub(super) ehp: f64,
    pub(super) max_hit: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct BaseScoreParts {
    pub(super) ehp_pct: f64,
    pub(super) ehp_inf: bool,
    pub(super) max_hit_pct: f64,
    pub(super) res_bonus: f64,
    pub(super) qol_bonus: f64,
    pub(super) guide_bonus: f64,
    pub(super) fresh_bonus: f64,
    pub(super) blocker_penalty: f64,
    pub(super) price_exalt: Option<f64>,
    pub(super) price_raw_divines: Option<f64>,
    pub(super) weights: ScoreWeightsSnap,
    pub(super) unusable: bool,
    pub(super) hard_equip_blocked: bool,
    pub(super) freshness: String,
    pub(super) age_hours: Option<f64>,
    pub(super) main_label: String,
    pub(super) main_dps_old: f64,
    pub(super) main_dps_new: f64,
    pub(super) main_dps_pct: f64,
    pub(super) combo_dps_old: f64,
    pub(super) combo_dps_new: f64,
    pub(super) combo_dps_pct: f64,
}

/// Tier rank assigned to Trade Ranker items (`RankedTradeItem.tier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TradeTier {
    #[serde(rename = "GOD")]
    God,
    #[serde(rename = "S")]
    S,
    #[serde(rename = "A")]
    A,
    #[serde(rename = "B")]
    B,
    #[serde(rename = "C")]
    C,
    #[default]
    #[serde(rename = "SKIP", other)]
    Skip,
}

impl TradeTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::God => "GOD",
            Self::S => "S",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::Skip => "SKIP",
        }
    }
}

impl std::fmt::Display for TradeTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct TradeSlotOption {
    pub(super) slot: String,
    pub(super) decision: SlotDecision,
    pub(super) verdict: SlotVerdict,
    pub(super) life_diff: f64,
    pub(super) res_summary: String,
    pub(super) guide_pct: Option<f64>,
    pub(super) highlights: Vec<String>,
    pub(super) blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) breakage: Option<crate::types::BuildBreakageReport>,
    pub(super) skills: Vec<TradeSkillSnap>,
    pub(super) base_score_parts: BaseScoreParts,
}

#[derive(Debug, Serialize)]
pub(super) struct RankedTradeItem {
    pub(super) id: String,
    pub(super) rank: usize,
    pub(super) tier: TradeTier,
    pub(super) score: f64,
    pub(super) value_score: f64,
    pub(super) name: String,
    pub(super) base: String,
    pub(super) rarity: ItemRarity,
    pub(super) slot: String,
    pub(super) price_text: String,
    pub(super) price_exalt: Option<f64>,
    pub(super) seller: String,
    pub(super) age_text: String,
    pub(super) age_hours: Option<f64>,
    pub(super) freshness: String,
    pub(super) online_status: String,
    pub(super) decision: SlotDecision,
    pub(super) verdict: SlotVerdict,
    pub(super) focus_label: String,
    pub(super) dps_old: f64,
    pub(super) dps_new: f64,
    pub(super) dps_pct: f64,
    pub(super) ehp_pct: f64,
    pub(super) ehp_inf: bool,
    pub(super) max_hit_pct: f64,
    pub(super) life_diff: f64,
    pub(super) armour_item: f64,
    pub(super) res_summary: String,
    pub(super) guide_pct: Option<f64>,
    pub(super) highlights: Vec<String>,
    pub(super) blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) breakage: Option<crate::types::BuildBreakageReport>,
    pub(super) skills: Vec<TradeSkillSnap>,
    pub(super) base_score_parts: BaseScoreParts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) slot_options: Vec<TradeSlotOption>,
    pub(super) ok: bool,
    pub(super) error: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct RankSuccessResponse {
    ok: bool,
    bookmarklet_version: u32,
    build_rev: String,
    normalize_q20: bool,
    divine_exalt_rate: f64,
    live_divine_exalt_rate: f64,
    chaos_exalt_rate: f64,
    elapsed_ms: f64,
    pub(super) evaluated: usize,
    total_submitted: usize,
    truncated: bool,
    build_name: String,
    character_class: String,
    level: i64,
    main_skill: String,
    active_focus: String,
    sort_by: String,
    available_skills: Vec<String>,
    items: Vec<RankedTradeItem>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum RankResponse {
    Cancelled {
        ok: bool,
        cancelled: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
    },
    Success(Box<RankSuccessResponse>),
}

pub(super) struct RankContext<'a> {
    pub(super) focus_skill: Option<&'a str>,
    pub(super) sort_by: &'a str,
    pub(super) weights: &'a ScoringWeights,
    pub(super) div_rate: f64,
    pub(super) chaos_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BatchBuildSnap {
    loaded_path: Option<PathBuf>,
    loaded_mtime: Option<SystemTime>,
    preset_name: String,
    weight_bits: (u64, u64, u64),
    guide_source: Option<String>,
    guide_stage: Option<usize>,
}

fn capture_batch_build_snap(eng: &PobEngine) -> BatchBuildSnap {
    let weights = eng.active_profile_weights();
    let profile = eng.active_profile();
    let guide_stage = eng.current_guide_stage_index().or(profile.guide_stage);
    BatchBuildSnap {
        loaded_path: eng.loaded_path().map(Path::to_path_buf),
        loaded_mtime: eng.loaded_mtime(),
        preset_name: profile.preset,
        weight_bits: (
            weights.dps.max(0.1).to_bits(),
            weights.ehp.max(0.1).to_bits(),
            weights.max_hit.max(0.1).to_bits(),
        ),
        guide_source: eng
            .loaded_guide_source()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        guide_stage,
    }
}

pub(super) fn compute_build_rev(
    loaded_path: Option<&Path>,
    loaded_mtime: Option<SystemTime>,
    preset_name: &str,
    weights: &ScoringWeights,
    guide_source: Option<&str>,
    guide_stage: Option<usize>,
) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    };
    if let Some(p) = loaded_path {
        mix(p.to_string_lossy().as_bytes());
    } else {
        mix(b"");
    }
    let (secs, nanos) = loaded_mtime
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0u64, 0u32), |d| (d.as_secs(), d.subsec_nanos()));
    mix(&secs.to_le_bytes());
    mix(&nanos.to_le_bytes());
    mix(preset_name.trim().to_ascii_lowercase().as_bytes());
    mix(&weights.dps.max(0.1).to_bits().to_le_bytes());
    mix(&weights.ehp.max(0.1).to_bits().to_le_bytes());
    mix(&weights.max_hit.max(0.1).to_bits().to_le_bytes());
    mix(guide_source.map(str::trim).unwrap_or("").as_bytes());
    let stage_encoded: u64 = guide_stage.map_or(u64::MAX, |s| s as u64);
    mix(&stage_encoded.to_le_bytes());
    format!("{hash:016x}")
}

pub(super) fn latch_build_meta_from_comparison(
    build_name: &mut String,
    char_class: &mut String,
    char_level: &mut i64,
    cmp: &ComparisonResult,
) {
    if !cmp.ok {
        return;
    }
    if build_name.is_empty() && !cmp.build_name.is_empty() {
        *build_name = cmp.build_name.clone();
        *char_class = cmp
            .character
            .ascend_class_name
            .clone()
            .filter(|s| !s.is_empty() && s != "None")
            .unwrap_or_else(|| cmp.character.class_name.clone());
        *char_level = cmp.character.level;
    }
}

fn extract_char_meta_from_ping(ping: &Value) -> (String, i64) {
    let ch = ping.get("character");
    let cls = ch
        .and_then(|c| c.get("ascendClassName"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && *s != "None")
        .or_else(|| ch.and_then(|c| c.get("className")).and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let lvl = ch
        .and_then(|c| c.get("level"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    (cls, lvl)
}

struct CapturedBatchMeta {
    weights: ScoringWeights,
    div_fallback: f64,
    chaos_fallback: f64,
    league: String,
    pending_guide: Option<String>,
    build_rev: String,
    fallback_build_name: String,
    fallback_char_class: String,
    fallback_char_level: i64,
}

struct ScoredBatchResult {
    ranked: Vec<RankedTradeItem>,
    available_skills: BTreeSet<String>,
    build_name: String,
    char_class: String,
    char_level: i64,
    main_skill_name: String,
}

fn collect_valid_batch_items(
    items: Vec<TradeItemInput>,
) -> (Vec<TradeItemInput>, Vec<String>, usize, bool) {
    let mut total_submitted = 0usize;
    let mut valid_items: Vec<TradeItemInput> = Vec::with_capacity(items.len().min(MAX_BATCH_ITEMS));
    let mut raw_texts: Vec<String> = Vec::with_capacity(items.len().min(MAX_BATCH_ITEMS));
    for mut it in items {
        if it.raw_text.trim().is_empty() {
            continue;
        }
        total_submitted += 1;
        if valid_items.len() < MAX_BATCH_ITEMS {
            raw_texts.push(std::mem::take(&mut it.raw_text));
            valid_items.push(it);
        }
    }
    let truncated = total_submitted > MAX_BATCH_ITEMS;
    (valid_items, raw_texts, total_submitted, truncated)
}

fn cancelled_rank_response(reason: Option<&'static str>) -> RankResponse {
    RankResponse::Cancelled {
        ok: false,
        cancelled: true,
        reason,
    }
}

fn evaluate_empty_rank_batch(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    http_state: &TradeHttpState,
    rt: &DaemonRuntime,
    client_key: &str,
    my_gen: u64,
) -> Result<CapturedBatchMeta, RankResponse> {
    let mut eng = lock_engine(engine);
    if !http_state.is_rank_gen_current(client_key, my_gen) {
        return Err(cancelled_rank_response(None));
    }
    reload_config_and_notify_ui(&mut eng, Some(price_svc), rt);
    let _ = eng.ensure_build_fresh();
    let league = resolve_active_league_no_reload(&mut eng, Some(price_svc));
    let pending = eng.pending_remote_guide_source();
    let weights = eng.active_profile_weights();
    let snap = capture_batch_build_snap(&eng);
    let build_rev = compute_build_rev(
        snap.loaded_path.as_deref(),
        snap.loaded_mtime,
        &snap.preset_name,
        &weights,
        snap.guide_source.as_deref(),
        snap.guide_stage,
    );
    let (fallback_char_class, fallback_char_level) = extract_char_meta_from_ping(&eng.ping());
    Ok(CapturedBatchMeta {
        weights,
        div_fallback: resolve_divine_exalt_rate(&eng.config),
        chaos_fallback: resolve_chaos_exalt_rate(&eng.config),
        league,
        pending_guide: pending,
        build_rev,
        fallback_build_name: eng.active_build_name(),
        fallback_char_class,
        fallback_char_level,
    })
}

fn capture_chunk0_batch_meta(
    eng: &mut PobEngine,
    price_svc: &PriceService,
    comps: &[ComparisonResult],
    cur_snap: &BatchBuildSnap,
    pre_league: &str,
) -> (CapturedBatchMeta, Option<String>) {
    let char_league = comps.iter().find_map(|c| {
        let l = c.character.last_league.trim();
        (!l.is_empty()).then_some(l)
    });
    let league = if let Some(cl) = char_league {
        let lg = resolve_league_with_hint(&eng.config.price, cl);
        if !lg.eq_ignore_ascii_case(pre_league) {
            sync_shared_economy_into(eng, price_svc, &lg);
        }
        lg
    } else {
        let lg = resolve_active_league_no_reload(eng, None);
        if !lg.eq_ignore_ascii_case(pre_league) {
            sync_shared_economy_into(eng, price_svc, &lg);
        }
        lg
    };
    let pending_g = eng.pending_remote_guide_source();
    let weights = eng.active_profile_weights();
    let build_rev = compute_build_rev(
        cur_snap.loaded_path.as_deref(),
        cur_snap.loaded_mtime,
        &cur_snap.preset_name,
        &weights,
        cur_snap.guide_source.as_deref(),
        cur_snap.guide_stage,
    );
    let (fallback_char_class, fallback_char_level) = if comps.iter().any(|c| c.ok) {
        (String::new(), 0)
    } else {
        extract_char_meta_from_ping(&eng.ping())
    };
    let meta = CapturedBatchMeta {
        weights,
        div_fallback: resolve_divine_exalt_rate(&eng.config),
        chaos_fallback: resolve_chaos_exalt_rate(&eng.config),
        league,
        pending_guide: None,
        build_rev,
        fallback_build_name: eng.active_build_name(),
        fallback_char_class,
        fallback_char_level,
    };
    (meta, pending_g)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_chunked_rank_batch(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    http_state: &TradeHttpState,
    rt: &DaemonRuntime,
    client_key: &str,
    my_gen: u64,
    raw_texts: &[String],
    normalize_q20: bool,
) -> Result<(Vec<ComparisonResult>, CapturedBatchMeta), RankResponse> {
    // Release engine lock between small chunks so in-game Ctrl+C hotkeys and /status never
    // starve behind a large batch. Capture weights, config, league, rates, and build_rev AFTER
    // `ensure_build_fresh()` on chunk 0 so chunk 0 is never scored with the old build's weights!
    let mut batch_build_snap: Option<BatchBuildSnap> = None;
    let mut comparisons: Vec<ComparisonResult> = Vec::with_capacity(raw_texts.len());
    let mut captured_meta: Option<CapturedBatchMeta> = None;

    for (chunk_idx, chunk) in raw_texts.chunks(ENGINE_LOCK_CHUNK_SIZE).enumerate() {
        if chunk_idx > 0 {
            rt.wait_for_foreground_engine_waiters();
        }
        if !http_state.is_rank_gen_current(client_key, my_gen) {
            return Err(cancelled_rank_response(None));
        }
        let (chunk_comps, build_changed, chunk0_pending) = {
            let mut eng = lock_engine(engine);
            if !http_state.is_rank_gen_current(client_key, my_gen) {
                return Err(cancelled_rank_response(None));
            }
            let mut pre_league = String::new();
            if chunk_idx == 0 {
                reload_config_and_notify_ui(&mut eng, Some(price_svc), rt);
                let _ = eng.ensure_build_fresh();
                pre_league =
                    resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
                sync_shared_economy_into(&mut eng, price_svc, &pre_league);
            }
            let pre_snap = capture_batch_build_snap(&eng);
            if let Some(ref expected) = batch_build_snap
                && *expected != pre_snap
            {
                return Err(cancelled_rank_response(Some("build_changed")));
            }
            let comps = eng.compare_batch_items(chunk, normalize_q20, || {
                !http_state.is_rank_gen_current(client_key, my_gen)
            });
            let cur_snap = capture_batch_build_snap(&eng);
            let changed = match &batch_build_snap {
                None => {
                    batch_build_snap = Some(cur_snap.clone());
                    false
                }
                Some(expected) => *expected != cur_snap || comps.iter().any(|c| c.reloaded_build),
            };
            let pending = if chunk_idx == 0 {
                let (meta, pending_g) =
                    capture_chunk0_batch_meta(&mut eng, price_svc, &comps, &cur_snap, &pre_league);
                captured_meta = Some(meta);
                pending_g
            } else {
                None
            };
            (comps, changed, pending)
        };
        if let Some(src) = chunk0_pending {
            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
        }
        if build_changed {
            return Err(cancelled_rank_response(Some("build_changed")));
        }
        comparisons.extend(chunk_comps);
    }

    Ok((
        comparisons,
        captured_meta.expect("batch metadata captured on chunk 0"),
    ))
}

fn build_unusable_ranked_item(
    item: TradeItemInput,
    error: Option<String>,
    focus_skill: Option<&str>,
    weights_snap: &ScoreWeightsSnap,
    div_rate: f64,
    chaos_rate: f64,
) -> RankedTradeItem {
    let (age_hours, freshness_str) = parse_age_hours_static(&item.age_text, &item.online_status);
    let freshness = freshness_str.to_string();
    let fresh_bonus = freshness_bonus(freshness_str);
    let (price_exalt, price_raw_divines) =
        parse_price_exalt_with_rates(&item.price_text, div_rate, chaos_rate);
    let focus_label = focus_skill
        .map(str::to_string)
        .unwrap_or_else(|| "Main".to_string());
    RankedTradeItem {
        id: item.id,
        rank: 0,
        tier: TradeTier::Skip,
        score: -1000.0,
        value_score: -1000.0,
        name: item.name,
        base: item.base,
        rarity: ItemRarity::Unknown,
        slot: String::new(),
        price_exalt,
        price_text: item.price_text,
        seller: item.seller,
        age_text: item.age_text,
        age_hours,
        freshness: freshness.clone(),
        online_status: item.online_status,
        decision: SlotDecision::Unusable,
        verdict: SlotVerdict::ParseError,
        focus_label: focus_label.clone(),
        dps_old: 0.0,
        dps_new: 0.0,
        dps_pct: 0.0,
        ehp_pct: 0.0,
        ehp_inf: false,
        max_hit_pct: 0.0,
        life_diff: 0.0,
        armour_item: 0.0,
        res_summary: String::new(),
        guide_pct: None,
        highlights: Vec::new(),
        blockers: error.clone().into_iter().collect(),
        breakage: None,
        skills: Vec::new(),
        base_score_parts: BaseScoreParts {
            ehp_pct: 0.0,
            ehp_inf: false,
            max_hit_pct: 0.0,
            res_bonus: 0.0,
            qol_bonus: 0.0,
            guide_bonus: 0.0,
            fresh_bonus,
            blocker_penalty: 0.0,
            price_exalt,
            price_raw_divines,
            weights: weights_snap.clone(),
            unusable: true,
            hard_equip_blocked: true,
            freshness,
            age_hours,
            main_label: focus_label,
            main_dps_old: 0.0,
            main_dps_new: 0.0,
            main_dps_pct: 0.0,
            combo_dps_old: 0.0,
            combo_dps_new: 0.0,
            combo_dps_pct: 0.0,
        },
        slot_options: Vec::new(),
        ok: false,
        error,
    }
}

fn collect_available_skills(
    cmp: &ComparisonResult,
    available_skills: &mut BTreeSet<String>,
    main_skill_name: &mut String,
) {
    for ev in &cmp.slots {
        for sk in &ev.skills {
            if !sk.name.is_empty() {
                if !available_skills.contains(sk.name.as_str()) {
                    available_skills.insert(sk.name.clone());
                }
                if sk.is_main && main_skill_name.is_empty() {
                    *main_skill_name = sk.name.clone();
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn score_and_sort_ranked_items(
    valid_items: Vec<TradeItemInput>,
    raw_texts: &[String],
    comparisons: Vec<ComparisonResult>,
    focus_skill: Option<&str>,
    sort_by: &str,
    fresh_only: bool,
    weights_snap: &ScoreWeightsSnap,
    rank_ctx: &RankContext<'_>,
) -> ScoredBatchResult {
    let mut available_skills: BTreeSet<String> = BTreeSet::new();
    let mut ranked: Vec<RankedTradeItem> = Vec::with_capacity(valid_items.len());
    let mut build_name = String::new();
    let mut char_class = String::new();
    let mut char_level = 0i64;
    let mut main_skill_name = String::new();

    for ((item, raw_text), cmp) in valid_items
        .into_iter()
        .zip(raw_texts.iter())
        .zip(comparisons)
    {
        latch_build_meta_from_comparison(&mut build_name, &mut char_class, &mut char_level, &cmp);

        if cmp.ok
            && cmp.slots.is_empty()
            && let Some(ref ws) = cmp.waystone
        {
            ranked.push(score_waystone_trade_item(
                item,
                &cmp,
                ws,
                weights_snap,
                rank_ctx,
            ));
            continue;
        }

        if !cmp.ok || cmp.slots.is_empty() {
            ranked.push(build_unusable_ranked_item(
                item,
                cmp.error,
                focus_skill,
                weights_snap,
                rank_ctx.div_rate,
                rank_ctx.chaos_rate,
            ));
            continue;
        }

        collect_available_skills(&cmp, &mut available_skills, &mut main_skill_name);
        ranked.push(score_trade_item(item, raw_text, &cmp, rank_ctx));
    }

    if fresh_only {
        ranked.retain(|it| {
            let fresh_age = it.age_hours.is_none_or(|h| h <= 24.5);
            !matches!(it.freshness.as_str(), "AFK" | "DND" | "OFFLINE")
                && (fresh_age || it.freshness == "INSTANT")
        });
    }

    // Display order uses pure power score + gentle freshness tiebreaker
    ranked.sort_by(|a, b| {
        let a_ok = a.ok && a.decision != SlotDecision::Unusable;
        let b_ok = b.ok && b.decision != SlotDecision::Unusable;
        b_ok.cmp(&a_ok).then_with(|| {
            let key_a = sort_key(a, sort_by);
            let key_b = sort_key(b, sort_by);
            key_b
                .total_cmp(&key_a)
                .then_with(|| b.score.total_cmp(&a.score))
        })
    });

    assign_tiers(&mut ranked, sort_by);

    ScoredBatchResult {
        ranked,
        available_skills,
        build_name,
        char_class,
        char_level,
        main_skill_name,
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_rank_response(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    rt: &DaemonRuntime,
    t0: Instant,
    meta: CapturedBatchMeta,
    req_divine_rate: Option<f64>,
    fresh_only: bool,
    normalize_q20: bool,
    focus_skill: Option<String>,
    sort_by: String,
    total_submitted: usize,
    truncated: bool,
    valid_items: Vec<TradeItemInput>,
    raw_texts: &[String],
    comparisons: Vec<ComparisonResult>,
) -> RankResponse {
    let CapturedBatchMeta {
        weights,
        div_fallback,
        chaos_fallback,
        league,
        pending_guide: empty_pending,
        build_rev,
        fallback_build_name,
        fallback_char_class,
        fallback_char_level,
    } = meta;
    if let Some(src) = empty_pending {
        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
    }
    let (default_div_rate, chaos_rate) =
        resolve_live_or_fallback_rates(div_fallback, chaos_fallback, price_svc, &league);
    let div_rate = req_divine_rate
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(default_div_rate);

    let weights_snap = ScoreWeightsSnap {
        dps: weights.dps.max(0.1),
        ehp: weights.ehp.max(0.1),
        max_hit: weights.max_hit.max(0.1),
    };
    let rank_ctx = RankContext {
        focus_skill: focus_skill.as_deref(),
        sort_by: &sort_by,
        weights: &weights,
        div_rate,
        chaos_rate,
    };

    let mut scored = score_and_sort_ranked_items(
        valid_items,
        raw_texts,
        comparisons,
        focus_skill.as_deref(),
        &sort_by,
        fresh_only,
        &weights_snap,
        &rank_ctx,
    );
    if scored.build_name.is_empty() {
        scored.build_name = fallback_build_name;
        scored.char_class = fallback_char_class;
        scored.char_level = fallback_char_level;
    }

    RankResponse::Success(Box::new(RankSuccessResponse {
        ok: true,
        bookmarklet_version: BOOKMARKLET_VER,
        build_rev,
        normalize_q20,
        divine_exalt_rate: div_rate,
        live_divine_exalt_rate: default_div_rate,
        chaos_exalt_rate: chaos_rate,
        elapsed_ms: (t0.elapsed().as_secs_f64() * 1000.0).round(),
        evaluated: scored.ranked.len(),
        total_submitted,
        truncated,
        build_name: scored.build_name,
        character_class: scored.char_class,
        level: scored.char_level,
        main_skill: scored.main_skill_name,
        active_focus: focus_skill.unwrap_or_else(|| "auto".to_string()),
        sort_by,
        available_skills: scored.available_skills.into_iter().collect(),
        items: scored.ranked,
    }))
}

pub(super) fn handle_rank_batch(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    http_state: &TradeHttpState,
    rt: &DaemonRuntime,
    req: RankRequest,
) -> RankResponse {
    let t0 = Instant::now();
    // Per-tab single-flight cancellation generation so Tab 2 never cancels/freezes Tab 1.
    let client_key = req
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect::<String>())
        .unwrap_or_else(|| "__default__".to_string());
    let my_gen = http_state.next_rank_gen(&client_key);

    let focus_skill = req
        .focus_skill
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(str::to_string);
    let sort_by = req.sort_by.as_deref().unwrap_or("overall").to_lowercase();
    let normalize_q20 = req.normalize_q20;

    let (valid_items, raw_texts, total_submitted, truncated) = collect_valid_batch_items(req.items);

    let (comparisons, meta) = if raw_texts.is_empty() {
        match evaluate_empty_rank_batch(engine, price_svc, http_state, rt, &client_key, my_gen) {
            Ok(meta) => (Vec::new(), meta),
            Err(cancelled) => return cancelled,
        }
    } else {
        match evaluate_chunked_rank_batch(
            engine,
            price_svc,
            http_state,
            rt,
            &client_key,
            my_gen,
            &raw_texts,
            normalize_q20,
        ) {
            Ok(res) => res,
            Err(cancelled) => return cancelled,
        }
    };

    if !http_state.is_rank_gen_current(&client_key, my_gen) {
        return cancelled_rank_response(None);
    }

    finalize_rank_response(
        engine,
        price_svc,
        rt,
        t0,
        meta,
        req.divine_exalt_rate,
        req.fresh_only,
        normalize_q20,
        focus_skill,
        sort_by,
        total_submitted,
        truncated,
        valid_items,
        &raw_texts,
        comparisons,
    )
}
