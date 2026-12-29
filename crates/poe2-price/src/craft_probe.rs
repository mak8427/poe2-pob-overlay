use crate::PriceService;
use crate::cache::build_live_cache_key;
use crate::estimator::{
    CurrencyRates, EstimatorOutput, EstimatorParams, ItemFeatures, MarketListing,
    estimate_market_price,
};
use crate::trade_api::{
    LiveTradeComps, TradeApiError, TradeSearchContext, TradeStatsIndex, build_default_filters,
    fetch_live_comps_with_prefilters, validate_live_trade_target,
};
use poe2_core::fmt::format_wait_short;
use poe2_core::item_text::{clean_mod_line, first_signed_num, parse_item_header, parse_range_avg};
use poe2_core::types::{
    ItemHeader, ItemRarity, PriceEstimate, PriceFilterSpec, PriceQueryOptions, PriceSource,
    ProfitVerifyProbe, TradeProbeOutcome,
};
use std::time::Instant;

struct PreparedCraftProbeFilters {
    filters: Vec<PriceFilterSpec>,
    forced_ids: Vec<String>,
    had_extra_filters: bool,
}

fn force_crafted_mod_filters(
    probe: &ProfitVerifyProbe,
    category: &str,
    stats_idx: &TradeStatsIndex,
    filters: &mut Vec<PriceFilterSpec>,
) -> Vec<String> {
    let mut forced_ids: Vec<String> = Vec::new();
    for mod_line in &probe.forced_mod_lines {
        let clean = clean_mod_line(mod_line);
        if clean.trim().is_empty() {
            continue;
        }
        let lookup = stats_idx
            .lookup_mod_for_category(&clean, category)
            .or_else(|| stats_idx.lookup_mod_for_category(&clean, ""));
        let Some((stat_id, label)) = lookup else {
            continue;
        };
        if forced_ids.iter().any(|id| id == &stat_id) {
            continue;
        }
        let rolled = if clean.to_ascii_lowercase().contains(" to ") {
            let avg = parse_range_avg(&clean);
            if avg > 0.0 {
                Some(avg)
            } else {
                first_signed_num(&clean)
            }
        } else {
            first_signed_num(&clean)
        };
        let min_val = rolled.and_then(|v| {
            if v > 0.0 {
                let scaled = (v * 0.80).floor();
                Some(if v >= 2.0 { scaled.max(1.0) } else { v })
            } else {
                None
            }
        });
        forced_ids.push(stat_id.clone());
        if let Some(existing) = filters.iter_mut().find(|f| f.id == stat_id) {
            existing.enabled = true;
            existing.is_anchor = true;
            if existing.min_value.is_none() {
                existing.min_value = min_val;
            }
        } else {
            filters.insert(
                0,
                PriceFilterSpec {
                    id: stat_id,
                    label,
                    item_value: rolled.unwrap_or(1.0),
                    min_value: min_val,
                    enabled: true,
                    is_anchor: true,
                },
            );
        }
    }
    forced_ids
}

fn apply_craft_probe_guardrails(
    filters: &mut Vec<PriceFilterSpec>,
    forced_ids: &mut Vec<String>,
    forced_stat_cnt: usize,
    probe_ilvl: u8,
    is_fractured_probe: bool,
) -> bool {
    if is_fractured_probe && !filters.iter().any(|f| f.id == "misc.fractured_item") {
        filters.push(PriceFilterSpec {
            id: "misc.fractured_item".to_string(),
            label: "Fractured Item".to_string(),
            item_value: 1.0,
            min_value: Some(1.0),
            enabled: true,
            is_anchor: true,
        });
        forced_ids.push("misc.fractured_item".to_string());
    }
    if probe_ilvl >= 75
        && !filters
            .iter()
            .any(|f| f.id == "type.ilvl" || f.id == "misc.ilvl")
    {
        filters.push(PriceFilterSpec {
            id: "type.ilvl".to_string(),
            label: "Item Level".to_string(),
            item_value: probe_ilvl as f64,
            min_value: Some(probe_ilvl.saturating_sub(2) as f64),
            enabled: true,
            is_anchor: false,
        });
    } else if probe_ilvl > 0 && probe_ilvl < 68 {
        let max_ilvl = (probe_ilvl.saturating_add(22)).min(68) as f64;
        filters.push(PriceFilterSpec {
            id: "type.ilvl_max".to_string(),
            label: "Max Item Level".to_string(),
            item_value: probe_ilvl as f64,
            min_value: Some(max_ilvl),
            enabled: true,
            is_anchor: true,
        });
        forced_ids.push("type.ilvl_max".to_string());
    }

    // Prevent `+1/+2 to Level of all ... Skills` probes from matching `+3/+4/+5` endgame items.
    let skill_caps: Vec<PriceFilterSpec> = filters
        .iter()
        .filter(|f| {
            f.enabled
                && f.item_value >= 1.0
                && f.item_value <= 4.0
                && f.label.to_ascii_lowercase().contains("level of all")
                && !f.id.ends_with("#max")
        })
        .map(|f| PriceFilterSpec {
            id: format!("{}#max", f.id),
            label: format!("{} (max)", f.label),
            item_value: f.item_value,
            min_value: Some(f.item_value),
            enabled: true,
            is_anchor: true,
        })
        .collect();
    for cap in skill_caps {
        forced_ids.push(cap.id.clone());
        filters.push(cap);
    }

    let mut had_extra_filters = false;
    if !forced_ids.is_empty() {
        let max_extra = 3usize.saturating_sub(forced_stat_cnt);
        let mut extra_kept = 0usize;
        for f in filters.iter_mut() {
            if forced_ids.iter().any(|id| id == &f.id) {
                f.enabled = true;
                f.is_anchor = true;
            } else if f.id == "type.ilvl" || f.id == "misc.ilvl" {
                f.enabled = probe_ilvl >= 75;
                if f.enabled {
                    f.min_value = Some(probe_ilvl.saturating_sub(2) as f64);
                }
            } else if f.enabled {
                if extra_kept >= max_extra {
                    f.enabled = false;
                } else {
                    extra_kept += 1;
                    had_extra_filters = true;
                }
            }
        }
    }
    had_extra_filters
}

fn prepare_craft_probe_filters(
    raw_text: &str,
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    base_opts: &PriceQueryOptions,
    probe: &ProfitVerifyProbe,
    is_fractured_probe: bool,
) -> Result<PreparedCraftProbeFilters, TradeProbeOutcome> {
    let mut filters = build_default_filters(raw_text, hdr, target_features, stats_idx, base_opts);
    let mut forced_ids =
        force_crafted_mod_filters(probe, &target_features.category, stats_idx, &mut filters);
    let forced_stat_cnt = forced_ids
        .iter()
        .filter(|id| !id.starts_with("misc.") && !id.starts_with("type.") && !id.ends_with("#max"))
        .count();
    if !probe.forced_mod_lines.is_empty() && forced_stat_cnt == 0 {
        return Err(TradeProbeOutcome::Inconclusive {
            note: "Could not map the crafted modifier(s) to Trade2 stat filters.".to_string(),
        });
    }
    let had_extra_filters = apply_craft_probe_guardrails(
        &mut filters,
        &mut forced_ids,
        forced_stat_cnt,
        probe.ilvl,
        is_fractured_probe,
    );
    Ok(PreparedCraftProbeFilters {
        filters,
        forced_ids,
        had_extra_filters,
    })
}

/// Post-Query Selection-Bias Guard: rejects false verification when returned listings are far
/// stronger endgame items (higher iLv, DPS, +Skills, or Defence) than the probed craft.
fn detect_craft_probe_selection_bias(
    target_features: &ItemFeatures,
    listings: &[MarketListing],
    probe_ilvl: u8,
) -> Option<String> {
    if listings.is_empty() {
        return None;
    }
    let median_f64 = |mut v: Vec<f64>| -> f64 {
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    };
    let med_ilvl = median_f64(
        listings
            .iter()
            .filter(|l| l.features.ilvl > 0)
            .map(|l| l.features.ilvl as f64)
            .collect(),
    );
    let med_dps = median_f64(
        listings
            .iter()
            .map(|l| l.features.pdps + l.features.edps)
            .collect(),
    );
    let med_skills = median_f64(listings.iter().map(|l| l.features.plus_skills).collect());
    let med_def = median_f64(
        listings
            .iter()
            .map(|l| l.features.armour + l.features.evasion + 2.5 * l.features.es)
            .collect(),
    );
    let target_dps = target_features.pdps + target_features.edps;
    let target_def = target_features.armour + target_features.evasion + 2.5 * target_features.es;

    let ilvl_bias = target_features.ilvl > 0
        && target_features.ilvl < 65
        && med_ilvl >= (target_features.ilvl as f64) + 25.0;
    let dps_bias = target_features.category.starts_with("weapon.")
        && target_dps > 0.0
        && med_dps >= target_dps * 2.5 + 80.0;
    let skill_bias =
        target_features.plus_skills >= 1.0 && med_skills >= target_features.plus_skills + 1.5;
    let def_bias = target_features.category.starts_with("armour.")
        && target_def > 0.0
        && med_def >= target_def * 3.0 + 150.0;

    if ilvl_bias || dps_bias || skill_bias || def_bias {
        Some(format!(
            "Matched Trade listings are much stronger (median iLv {:.0}, {:.0} DPS, +{:.0} Skills) than this iLv {} base and will not reflect its resale price.",
            med_ilvl, med_dps, med_skills, probe_ilvl
        ))
    } else {
        None
    }
}

impl PriceService {
    /// Returns true if the shared GGG Trade2 rate limiter has safe burst headroom for `needed`
    /// background profit-verification probes without starving the primary `Price` tab.
    /// Reserves 2 extra search tokens and 2 extra fetch tokens so live Price checks stay snappy.
    pub fn has_profit_verify_headroom(&self, needed: usize) -> bool {
        let now = Instant::now();
        let mut lim = self.rate_limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("search", needed.saturating_add(2), now)
            && lim.has_burst_headroom_at("fetch", needed.saturating_mul(2).saturating_add(2), now)
    }

    pub fn remaining_search_cooldown_secs(&self) -> Option<u64> {
        let now = Instant::now();
        let lim = self.rate_limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.remaining_cooldown_secs_at("search", now)
    }

    /// Runs a single rate-limit-safe live Trade2 verification probe for a synthesized post-craft
    /// item (`Craft → Profit` Layer 3 oracle). Reuses the 10-minute `live_cache` and forces the
    /// newly crafted mod(s) as strict `AND` `>=` filters so Trade2 returns the real competitive
    /// substitution ceiling.
    pub fn verify_craft_probe_live(
        &self,
        probe: &ProfitVerifyProbe,
        league: &str,
    ) -> TradeProbeOutcome {
        self.verify_craft_probe_live_cancellable(probe, league, &|| false)
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch_craft_probe_with_fallback(
        &self,
        raw_text: &str,
        hdr: &ItemHeader,
        target_features: &ItemFeatures,
        base_opts: &PriceQueryOptions,
        prepared: PreparedCraftProbeFilters,
        probe_ilvl: u8,
        search_ctx: &TradeSearchContext<'_>,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(LiveTradeComps, PriceQueryOptions), TradeApiError> {
        let mut used_opts = PriceQueryOptions {
            custom_filters: Some(prepared.filters.clone()),
            ..base_opts.clone()
        };
        let mut live = fetch_live_comps_with_prefilters(
            raw_text,
            hdr,
            target_features,
            &used_opts,
            search_ctx,
            None,
        )?;
        if !is_cancelled()
            && live.listings.len() < 2
            && prepared.had_extra_filters
            && !prepared.forced_ids.is_empty()
            && self.has_profit_verify_headroom(1)
        {
            let mut relaxed_filters = prepared.filters;
            for f in &mut relaxed_filters {
                f.enabled = prepared.forced_ids.iter().any(|id| id == &f.id)
                    || ((f.id == "type.ilvl" || f.id == "misc.ilvl") && probe_ilvl >= 75);
            }
            let relaxed_opts = PriceQueryOptions {
                custom_filters: Some(relaxed_filters),
                ..base_opts.clone()
            };
            match fetch_live_comps_with_prefilters(
                raw_text,
                hdr,
                target_features,
                &relaxed_opts,
                search_ctx,
                None,
            ) {
                Ok(relaxed_live) if relaxed_live.listings.len() > live.listings.len() => {
                    used_opts = relaxed_opts;
                    live = relaxed_live;
                }
                Err(TradeApiError::Cancelled) => return Err(TradeApiError::Cancelled),
                _ => {}
            }
        }
        Ok((live, used_opts))
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_craft_probe_live_outcome(
        &self,
        raw_text: &str,
        hdr: ItemHeader,
        mut target_features: ItemFeatures,
        live: LiveTradeComps,
        used_opts: PriceQueryOptions,
        effective_league: String,
        rates: &CurrencyRates,
        snap_currency_live: bool,
        cache_key: String,
        probe_ilvl: u8,
    ) -> TradeProbeOutcome {
        if !target_features.unidentified && target_features.v3_pred.is_none() {
            target_features.v3_pred = crate::model_v3::evaluate_v3_from_clipboard(
                raw_text,
                &target_features.category,
                hdr.rarity.as_str(),
                &hdr.name,
                &hdr.base,
            );
        }
        let est_params = EstimatorParams {
            query_total: Some(live.total_matches),
            ..EstimatorParams::default()
        };
        let est = estimate_market_price(&target_features, &live.listings, rates, &est_params);

        let Some((eff_fair, eff_q25, eff_q75, eff_w, eff_comps)) =
            resolve_craft_probe_live_estimate(&est, live.total_matches)
        else {
            return TradeProbeOutcome::Inconclusive {
                note: format!(
                    "Live Trade found only {} comparable listing(s) ({} total matches). Keeping estimate unverified.",
                    est.comp_count, live.total_matches
                ),
            };
        };
        if eff_fair > 2.5
            && let Some(bias_note) =
                detect_craft_probe_selection_bias(&target_features, &live.listings, probe_ilvl)
        {
            return TradeProbeOutcome::Inconclusive { note: bias_note };
        }
        let cached_est = PriceEstimate {
            ok: true,
            loading: false,
            source: PriceSource::Trade2Comps,
            league: effective_league,
            item_name: hdr.name,
            base_name: hdr.base,
            rarity: hdr.rarity,
            divine_ex_rate: rates.divine_ex,
            chaos_ex_rate: rates.chaos_ex,
            quick_sell_ex: eff_q25,
            fair_ex: eff_fair,
            patient_ex: eff_q75,
            confidence: est.confidence,
            confidence_pct: est.confidence_pct,
            total_matches: live.total_matches,
            comp_count: eff_comps,
            instant_count: est.instant_count,
            in_person_count: est.in_person_count,
            filtered_outliers: est.filtered_outliers,
            fixer_warning: est.fixer_warning,
            trade_url: Some(live.trade_url.clone()),
            relaxation_note: live.relaxation_note,
            active_filters: live.active_filters,
            options: used_opts,
            ..Default::default()
        };
        if snap_currency_live {
            self.put_live_cache(cache_key, cached_est);
        }
        TradeProbeOutcome::Verified {
            fair_ex: eff_fair,
            q25_ex: eff_q25,
            q75_ex: eff_q75,
            comp_count: eff_comps,
            total_matches: live.total_matches,
            trade_url: Some(live.trade_url),
            live_weight: eff_w,
        }
    }

    fn check_craft_probe_cache_or_headroom(&self, cache_key: &str) -> Option<TradeProbeOutcome> {
        if let Some(cached) = self.get_live_cache(cache_key) {
            if cached.ok && !cached.source.is_offline() && cached.comp_count >= 2 {
                return Some(TradeProbeOutcome::Verified {
                    fair_ex: cached.fair_ex,
                    q25_ex: cached.quick_sell_ex,
                    q75_ex: cached.patient_ex,
                    comp_count: cached.comp_count,
                    total_matches: cached.total_matches,
                    trade_url: cached.trade_url,
                    live_weight: 0.85,
                });
            }
            return Some(TradeProbeOutcome::Inconclusive {
                note: "Recent Trade check found too few comparable listings.".to_string(),
            });
        }
        if !self.has_profit_verify_headroom(1) {
            let wait_secs = self.remaining_search_cooldown_secs();
            let note = if let Some(s) = wait_secs {
                format!(
                    "GGG Trade rate-limited (retry in {}, or use Open on Trade).",
                    format_wait_short(s)
                )
            } else {
                "Paused to save GGG Trade headroom for the Price tab. Click Verify in a moment."
                    .to_string()
            };
            return Some(TradeProbeOutcome::RateLimited { wait_secs, note });
        }
        None
    }

    /// Cooperative cancellable variant of [`Self::verify_craft_probe_live`]: checks `is_cancelled()`
    /// before each pipeline stage / network call (including relaxed fallback) and forwards the
    /// callback into [`TradeSearchContext`].
    pub fn verify_craft_probe_live_cancellable(
        &self,
        probe: &ProfitVerifyProbe,
        league: &str,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> TradeProbeOutcome {
        let cancelled_outcome = || TradeProbeOutcome::Inconclusive {
            note: "Live Trade verification cancelled.".to_string(),
        };
        if is_cancelled() {
            return cancelled_outcome();
        }
        let raw_text = probe.post_clipboard.as_str();
        if !Self::is_priceable_clipboard(raw_text) {
            return TradeProbeOutcome::Inconclusive {
                note: "Could not build a live Trade search for this craft result.".to_string(),
            };
        }
        let effective_league = self.resolve_league(league, false);
        let hdr = parse_item_header(raw_text.trim_start_matches('\u{feff}'));
        let target_features = ItemFeatures::from_clipboard_light(raw_text);
        if validate_live_trade_target(&hdr, &target_features).is_err() {
            return TradeProbeOutcome::Inconclusive {
                note: "This item type cannot be checked with live Trade comparables.".to_string(),
            };
        }
        if is_cancelled() {
            return cancelled_outcome();
        }

        let stats_idx = self.ensure_trade_stats();
        if is_cancelled() {
            return cancelled_outcome();
        }
        let is_fractured_probe =
            raw_text.contains("(fractured)") || raw_text.contains("Fractured Item");
        let is_high_craftable = probe.ilvl >= 75
            || matches!(hdr.rarity, ItemRarity::Magic | ItemRarity::Normal)
            || is_fractured_probe;
        let base_opts = PriceQueryOptions {
            same_base: false,
            instant_only: false,
            match_corrupted: !target_features.corrupted && is_high_craftable,
            min_roll_ratio: 0.80,
            custom_filters: None,
        };
        let prepared = match prepare_craft_probe_filters(
            raw_text,
            &hdr,
            &target_features,
            &stats_idx,
            &base_opts,
            probe,
            is_fractured_probe,
        ) {
            Ok(p) => p,
            Err(outcome) => return outcome,
        };
        let cache_opts = PriceQueryOptions {
            custom_filters: Some(prepared.filters.clone()),
            ..base_opts.clone()
        };
        let cache_key = build_live_cache_key(
            &format!("__craft_probe__:{effective_league}"),
            raw_text,
            &cache_opts,
        );
        if let Some(early) = self.check_craft_probe_cache_or_headroom(&cache_key) {
            return early;
        }
        if is_cancelled() {
            return cancelled_outcome();
        }
        let snap = self.ensure_economy_snapshot(&effective_league);
        if is_cancelled() {
            return cancelled_outcome();
        }
        let rates = CurrencyRates {
            divine_ex: if snap.currency_rates_live {
                snap.divine_ex_rate
            } else {
                Self::offline_model_ref_divine_ex()
            },
            chaos_ex: snap.chaos_ex_rate,
        };
        let fallback_rates = snap.fallback_rates_override(rates.divine_ex);
        let search_ctx = TradeSearchContext {
            league: &effective_league,
            rates_in_ex: fallback_rates.as_ref().unwrap_or(&snap.rates_in_ex),
            divine_ex: rates.divine_ex,
            stats_idx: &stats_idx,
            limiter: &self.rate_limiter,
            is_cancelled: Some(is_cancelled),
        };
        match self.fetch_craft_probe_with_fallback(
            raw_text,
            &hdr,
            &target_features,
            &base_opts,
            prepared,
            probe.ilvl,
            &search_ctx,
            is_cancelled,
        ) {
            Ok((live, used_opts)) if !is_cancelled() => self.finalize_craft_probe_live_outcome(
                raw_text,
                hdr,
                target_features,
                live,
                used_opts,
                effective_league,
                &rates,
                snap.currency_rates_live,
                cache_key,
                probe.ilvl,
            ),
            Ok(_) => cancelled_outcome(),
            Err(err) => self.map_craft_probe_error(err),
        }
    }

    pub(crate) fn map_craft_probe_error(&self, err: TradeApiError) -> TradeProbeOutcome {
        match err {
            TradeApiError::Cancelled => TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            },
            TradeApiError::RateLimited { retry_after_secs } => {
                let wait_secs = self
                    .remaining_search_cooldown_secs()
                    .or(Some(retry_after_secs));
                let note = if let Some(s) = wait_secs {
                    format!(
                        "GGG Trade rate-limited (retry in {}, or use Open on Trade).",
                        format_wait_short(s)
                    )
                } else {
                    TradeApiError::RateLimited { retry_after_secs }.to_string()
                };
                TradeProbeOutcome::RateLimited { wait_secs, note }
            }
            err @ TradeApiError::HttpStatus { status: 429, .. } => {
                let wait_secs = self.remaining_search_cooldown_secs();
                let note = if let Some(s) = wait_secs {
                    format!(
                        "GGG Trade rate-limited (retry in {}, or use Open on Trade).",
                        format_wait_short(s)
                    )
                } else {
                    err.to_string()
                };
                TradeProbeOutcome::RateLimited { wait_secs, note }
            }
            other => TradeProbeOutcome::Inconclusive {
                note: format!("Live Trade check skipped: {other}"),
            },
        }
    }
}

/// Applies the craft-probe empirical ceiling to prevent circular `POE2M4` ML self-confirmation
/// whenever `estimator.rs` blends an inflated offline prior into 2+ verified non-fixer listings.
pub(crate) fn resolve_craft_probe_live_estimate(
    est: &EstimatorOutput,
    total_matches: u64,
) -> Option<(f64, f64, f64, f64, usize)> {
    // Break circular OOD self-confirmation: whenever `estimator.rs` retains significant
    // offline ML prior (`live_weight < 0.65`) because ML was far higher than the real
    // surviving Trade2 inliers, cap `eff_fair` by the pure empirical inlier ceiling!
    let mut inlier_prices: Vec<f64> = est
        .comps
        .iter()
        .filter(|c| c.rejected_reason.is_none() && c.price_ex.is_finite() && c.price_ex > 0.0)
        .map(|c| c.price_ex)
        .collect();
    inlier_prices.sort_by(|a, b| a.total_cmp(b));
    let emp_q = |p: f64| -> f64 {
        if inlier_prices.is_empty() {
            return 0.0;
        }
        let idx = ((inlier_prices.len() - 1) as f64 * p).round() as usize;
        inlier_prices[idx.min(inlier_prices.len() - 1)]
    };
    let emp_med = emp_q(0.50);
    // Layer-3 Ground-Truth Invariant: NEVER allow `estimator.rs`'s `POE2M4` hedonic
    // adjustment (`x.ln_price + beta * (h_target - x.h_score)`) to inflate a Craft
    // Profit verification probe above the raw anti-fixer Trade2 listing median!
    // When 2+ verified non-fixer listings match the forced crafted mod(s), their raw
    // listing median IS the true competitive substitution ceiling (zero ML circularity).
    let use_empirical_ceiling = est.ok
        && inlier_prices.len() >= 2
        && emp_med > 0.0
        && ((est.live_weight < 0.15 && total_matches >= 10) || est.fair_ex > emp_med * 1.15);

    if est.ok && ((est.live_weight >= 0.15 && est.comp_count >= 2) || use_empirical_ceiling) {
        if use_empirical_ceiling {
            Some((
                est.fair_ex.min(emp_med),
                est.quick_sell_ex.min(emp_q(0.25).max(0.05)),
                est.patient_ex.min(emp_q(0.75).max(emp_med)),
                est.live_weight.max(0.75),
                inlier_prices.len().max(est.comp_count),
            ))
        } else {
            Some((
                est.fair_ex,
                est.quick_sell_ex,
                est.patient_ex,
                est.live_weight,
                est.comp_count,
            ))
        }
    } else {
        None
    }
}
