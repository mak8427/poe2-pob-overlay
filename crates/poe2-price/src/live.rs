use crate::PriceService;
use crate::ange_safety::{compute_ange_safety, compute_ange_safety_with_features};
use crate::cache::{
    LastClipboardParse, PARSE_CACHE_CAP, build_live_cache_key, build_live_cache_key_parts,
    sanitize_roll_ratio,
};
use crate::economy::{EconomyHit, EconomySnapshot};
use crate::estimator::{
    self, CurrencyRates, EstimatorParams, ItemFeatures, OfflinePriceEstimate,
    estimate_offline_price,
};
use crate::trade_api::{
    TradeSearchContext, build_default_filters, build_trade_economy_item_url,
    build_trade_item_search_url, build_trade_web_url, fetch_live_comps_with_prefilters,
    sha256_digest, validate_live_trade_target,
};
use poe2_core::item_text::{parse_item_header, parse_item_header_slices};
use poe2_core::types::{
    ItemHeader, ItemRarity, PriceConfidence, PriceEstimate, PriceFilterSpec, PriceQueryOptions,
    PriceSource,
};
use std::sync::Arc;

type CachedDefaultFilters = (u64, bool, Vec<PriceFilterSpec>);

impl PriceService {
    /// `<1 ms` local lookup for Currency, Runes, Soul Cores, Essences, Fragments, Uncut Gems,
    /// Omens, Idols, and Uniques using cached `poe.ninja` + `poe2scout` snapshots.
    /// Never blocks on network requests.
    pub fn try_instant_economy_price(&self, raw_text: &str, league: &str) -> Option<PriceEstimate> {
        if !Self::is_priceable_clipboard(raw_text) {
            return None;
        }
        let (item_class, rarity, name, base) = parse_item_header_slices(raw_text);
        let effective_league = self.resolve_league_cow(league, false);
        let snap = self.get_cached_snapshot(&effective_league)?;
        let hit = snap.lookup_item_with_text(name, base, rarity, item_class, raw_text)?;
        self.build_economy_estimate_parts(
            name,
            base,
            ItemRarity::from_str_lossy(rarity),
            raw_text,
            &effective_league,
            &snap,
            &hit,
        )
    }

    fn build_economy_estimate(
        &self,
        hdr: &ItemHeader,
        raw_text: &str,
        effective_league: &str,
        snap: &EconomySnapshot,
        hit: &EconomyHit,
    ) -> Option<PriceEstimate> {
        self.build_economy_estimate_parts(
            &hdr.name,
            &hdr.base,
            hdr.rarity,
            raw_text,
            effective_league,
            snap,
            hit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_economy_estimate_parts(
        &self,
        item_name: &str,
        item_base: &str,
        rarity: ItemRarity,
        raw_text: &str,
        effective_league: &str,
        snap: &EconomySnapshot,
        hit: &EconomyHit,
    ) -> Option<PriceEstimate> {
        if !hit.unit_price_ex.is_finite()
            || hit.unit_price_ex <= 0.0
            || !hit.total_price_ex.is_finite()
        {
            return None;
        }
        // `fair_ex` holds the unit price; UI multiplies `fair_ex * stack_size` when `stack_size > 1`.
        let (spread_lo, spread_hi) = if hit.is_unique {
            (0.85, 1.15)
        } else {
            (0.96, 1.04)
        };
        let fair_ex = hit.unit_price_ex;
        let quick_sell_ex = fair_ex * spread_lo;
        let patient_ex = fair_ex * spread_hi;

        let (confidence, confidence_pct) = if hit.is_unique {
            if hit.volume_or_qty >= 40.0 {
                (PriceConfidence::High, 88u8)
            } else if hit.volume_or_qty >= 8.0 {
                (PriceConfidence::Medium, 68u8)
            } else {
                (PriceConfidence::Low, 42u8)
            }
        } else if hit.volume_or_qty >= 50.0 {
            (PriceConfidence::High, 94u8)
        } else if hit.volume_or_qty >= 5.0 {
            (PriceConfidence::High, 82u8)
        } else {
            (PriceConfidence::Medium, 65u8)
        };

        let base_name = if !item_base.is_empty() {
            item_base.to_string()
        } else {
            item_name.to_string()
        };

        // `<0.1 ms` pure-math 3:1 Reforging Bench EV for uncorrupted stackables/Waystones
        // (suppressed for Uniques and Corrupted/Mirrored/Sanctified items which cannot be reforged).
        let locked_from_reforge = is_locked_from_reforge(raw_text);
        let reforge_ev = if !hit.is_unique && !locked_from_reforge {
            snap.compute_reforge_3to1_ev(item_name).or_else(|| {
                if !item_base.is_empty() && !item_base.eq_ignore_ascii_case(item_name) {
                    snap.compute_reforge_3to1_ev(item_base)
                } else {
                    None
                }
            })
        } else {
            None
        };

        let trade_url = Some(build_trade_economy_item_url(
            effective_league,
            item_name,
            &base_name,
            hit.is_unique,
        ));
        let mut estimate = PriceEstimate {
            ok: true,
            loading: false,
            source: hit.source,
            league: effective_league.to_string(),
            item_name: item_name.to_string(),
            base_name,
            rarity,
            divine_ex_rate: snap.divine_ex_rate,
            chaos_ex_rate: snap.chaos_ex_rate,
            quick_sell_ex,
            fair_ex,
            patient_ex,
            confidence,
            confidence_pct,
            total_matches: hit.volume_or_qty.round().max(0.0) as u64,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: hit.trend_7d_pct,
            stack_size: hit.stack_size,
            trade_url,
            relaxation_note: None,
            error: None,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters: Vec::new(),
            options: self.default_query_options(),
            reforge_ev,
            ange_safety: None,
            sellability: None,
        };
        if hit.is_unique {
            estimate.ange_safety = compute_ange_safety(raw_text, &estimate);
        }
        Some(estimate)
    }

    /// `<1 ms` in-memory lookup for a fresh live Trade2 valuation cached within the last 10 minutes
    /// (zero network I/O). Allows repeat Ctrl+C checks of recently priced items to render immediately
    /// without re-waiting on the background debounce timer.
    pub fn try_cached_live_price(
        &self,
        raw_text: &str,
        league: &str,
        opts: &PriceQueryOptions,
    ) -> Option<PriceEstimate> {
        if !Self::is_priceable_clipboard(raw_text) {
            return None;
        }
        // Fast zero-alloc exit when no live Trade2 valuations have been cached yet.
        {
            let cache = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.is_empty() {
                return None;
            }
        }
        let effective_league = self.resolve_league_cow(league, false);
        let cache_key = build_live_cache_key_parts(
            &effective_league,
            raw_text,
            opts.same_base,
            opts.instant_only,
            opts.match_corrupted,
            sanitize_roll_ratio(opts.min_roll_ratio),
            opts.custom_filters.as_deref(),
        );
        let mut cached = self.get_live_cache(&cache_key)?;
        if cached.ok && !cached.source.is_offline() {
            cached.loading = false;
            cached.source = PriceSource::Cache;
            Some(cached)
        } else {
            None
        }
    }

    /// `<1 ms` in-memory lookup for a fresh live Trade2 valuation using the active default query
    /// options from `PriceConfig` (used by `Craft → Profit` to anchor baseline resale value with
    /// zero extra network requests).
    pub fn try_cached_live_price_default(
        &self,
        raw_text: &str,
        league: &str,
    ) -> Option<PriceEstimate> {
        let opts = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            Self::default_query_options_for(&cfg)
        };
        self.try_cached_live_price(raw_text, league, &opts)
    }

    fn try_offline_model_estimate(
        raw_text: &str,
        hdr: &ItemHeader,
        features: &ItemFeatures,
        rates: &CurrencyRates,
    ) -> Option<OfflinePriceEstimate> {
        if raw_text.contains("Unidentified") && raw_text.lines().any(|l| l.trim() == "Unidentified")
        {
            return None;
        }
        if features.is_unique || hdr.rarity.is_unique_like() {
            return None;
        }
        if validate_live_trade_target(hdr, features).is_err() {
            return None;
        }
        estimate_offline_price(features, rates)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_offline_estimate(
        raw_text: &str,
        features: &ItemFeatures,
        league: String,
        hdr: ItemHeader,
        base_name: String,
        rates: &CurrencyRates,
        off: OfflinePriceEstimate,
        loading: bool,
        trade_url: Option<String>,
        relaxation_note: Option<String>,
        error: Option<String>,
        active_filters: Vec<PriceFilterSpec>,
        options: PriceQueryOptions,
    ) -> PriceEstimate {
        let mut estimate = PriceEstimate {
            ok: true,
            loading,
            source: PriceSource::OfflineModel,
            league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate: rates.divine_ex,
            chaos_ex_rate: rates.chaos_ex,
            quick_sell_ex: off.quick_sell_ex,
            fair_ex: off.fair_ex,
            patient_ex: off.patient_ex,
            confidence: off.confidence,
            confidence_pct: off.confidence_pct,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url,
            relaxation_note,
            error,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options,
            reforge_ev: None,
            ange_safety: None,
            sellability: None,
        };
        // Compute Ange Safety even when `loading == true` whenever `est.ok && est.fair_ex > 0.0`
        // so rapid Dump Queue triage (`PriceCancelled`) never loses Safe Floor or Meta Sleeper alerts!
        estimate.ange_safety = compute_ange_safety_with_features(raw_text, features, &estimate);
        estimate
    }

    fn lookup_cached_parse(
        &self,
        raw_hash: [u32; 8],
    ) -> (Option<Arc<ItemFeatures>>, Option<CachedDefaultFilters>) {
        let guard = self.last_parse.lock().unwrap_or_else(|e| e.into_inner());
        match guard.iter().find(|c| c.sha256 == raw_hash) {
            Some(c) => (Some(Arc::clone(&c.features)), c.default_filters.clone()),
            None => (None, None),
        }
    }

    fn resolve_placeholder_filters(
        &self,
        raw_text: &str,
        hdr: &ItemHeader,
        features: &ItemFeatures,
        cached_filters: Option<CachedDefaultFilters>,
        clean_opts: &PriceQueryOptions,
    ) -> (Vec<PriceFilterSpec>, Option<CachedDefaultFilters>) {
        if let Some(custom) = &clean_opts.custom_filters {
            return (custom.clone(), None);
        }
        let stats_idx = self.current_stats_index_nonblocking();
        let ratio_bits = clean_opts.min_roll_ratio.to_bits();
        let reused = cached_filters.and_then(|(rb, api, flt)| {
            (rb == ratio_bits && api == stats_idx.loaded_from_api).then_some(flt)
        });
        let flt = reused.unwrap_or_else(|| {
            build_default_filters(raw_text, hdr, features, &stats_idx, clean_opts)
        });
        let cache_entry = Some((ratio_bits, stats_idx.loaded_from_api, flt.clone()));
        (flt, cache_entry)
    }

    fn store_last_clipboard_parse(
        &self,
        raw_hash: [u32; 8],
        features: Arc<ItemFeatures>,
        default_filters: Option<CachedDefaultFilters>,
    ) {
        let mut guard = self.last_parse.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.iter().position(|c| c.sha256 == raw_hash) {
            guard.remove(pos);
        } else if guard.len() >= PARSE_CACHE_CAP {
            guard.pop_back();
        }
        guard.push_front(LastClipboardParse {
            sha256: raw_hash,
            features,
            default_filters,
        });
    }

    /// Builds an immediate non-blocking initial estimate (`loading: true`) with pre-populated
    /// smart filters, live exchange rates, AND an instant `<1 ms` pure-Rust offline market
    /// assessment (`source: "offline-model"`) for priceable Rare/Magic/Normal gear while live
    /// Trade2 comparables load in the background and auto-update the HUD.
    pub fn build_loading_placeholder(
        &self,
        raw_text: &str,
        league: &str,
        opts: &PriceQueryOptions,
    ) -> PriceEstimate {
        let hdr = parse_item_header(raw_text.trim_start_matches('\u{feff}'));
        let raw_hash = sha256_digest(raw_text.as_bytes());
        let (cached_features, cached_filters) = self.lookup_cached_parse(raw_hash);
        let features = cached_features
            .unwrap_or_else(|| Arc::new(ItemFeatures::from_clipboard_with_header(raw_text, &hdr)));

        let effective_league = self.resolve_league(league, false);
        let (divine_ex_rate, chaos_ex_rate) =
            self.try_live_rates(&effective_league).unwrap_or_else(|| {
                let (_, fallback_chaos) = self.live_rates_resolved(&effective_league);
                (Self::offline_model_ref_divine_ex(), fallback_chaos)
            });
        let rates = CurrencyRates {
            divine_ex: divine_ex_rate,
            chaos_ex: chaos_ex_rate,
        };

        let mut clean_opts = opts.clone();
        clean_opts.min_roll_ratio = sanitize_roll_ratio(clean_opts.min_roll_ratio);
        let (active_filters, built_default_filters) = self.resolve_placeholder_filters(
            raw_text,
            &hdr,
            &features,
            cached_filters,
            &clean_opts,
        );
        self.store_last_clipboard_parse(raw_hash, Arc::clone(&features), built_default_filters);

        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };
        let trade_url = Some(build_trade_item_search_url(
            &hdr,
            &features,
            &active_filters,
            &clean_opts,
            &effective_league,
        ));

        if let Some(off) = Self::try_offline_model_estimate(raw_text, &hdr, &features, &rates) {
            return Self::build_offline_estimate(
                raw_text,
                &features,
                effective_league,
                hdr,
                base_name,
                &rates,
                off,
                true,
                trade_url,
                None,
                None,
                active_filters,
                clean_opts,
            );
        }

        PriceEstimate {
            ok: false,
            loading: true,
            source: PriceSource::Trade2Comps,
            league: effective_league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate,
            chaos_ex_rate,
            quick_sell_ex: 0.0,
            fair_ex: 0.0,
            patient_ex: 0.0,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url,
            relaxation_note: None,
            error: None,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options: clean_opts,
            reforge_ev: None,
            ange_safety: None,
            sellability: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_error_estimate(
        league: String,
        hdr: ItemHeader,
        base_name: String,
        divine_ex_rate: f64,
        chaos_ex_rate: f64,
        err_msg: String,
        active_filters: Vec<PriceFilterSpec>,
        options: PriceQueryOptions,
        trade_url: Option<String>,
    ) -> PriceEstimate {
        let trade_url = trade_url.or_else(|| Some(build_trade_web_url(&league, None)));
        PriceEstimate {
            ok: false,
            loading: false,
            source: PriceSource::Trade2Comps,
            league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate,
            chaos_ex_rate,
            quick_sell_ex: 0.0,
            fair_ex: 0.0,
            patient_ex: 0.0,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url,
            relaxation_note: None,
            error: Some(err_msg),
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options,
            reforge_ev: None,
            ange_safety: None,
            sellability: None,
        }
    }

    /// Runs a live rate-limit-safe GGG Trade2 comp search + SOTA robust valuation pipeline,
    /// backed by a 10-minute in-memory cache of up to 128 items.
    pub fn price_item_live(
        &self,
        raw_text: &str,
        league: &str,
        opts: PriceQueryOptions,
    ) -> PriceEstimate {
        self.price_item_live_cancellable(raw_text, league, opts, &|| false)
            .unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_trade2_price_estimate(
        hdr: ItemHeader,
        base_name: String,
        effective_league: String,
        source: PriceSource,
        ok: bool,
        rates: &CurrencyRates,
        est: estimator::EstimatorOutput,
        live: crate::trade_api::LiveTradeComps,
        error: Option<String>,
        opts: PriceQueryOptions,
    ) -> PriceEstimate {
        PriceEstimate {
            ok,
            loading: false,
            source,
            league: effective_league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate: rates.divine_ex,
            chaos_ex_rate: rates.chaos_ex,
            quick_sell_ex: est.quick_sell_ex,
            fair_ex: est.fair_ex,
            patient_ex: est.patient_ex,
            confidence: est.confidence,
            confidence_pct: est.confidence_pct,
            total_matches: live.total_matches,
            comp_count: est.comp_count,
            instant_count: est.instant_count,
            in_person_count: est.in_person_count,
            filtered_outliers: est.filtered_outliers,
            fixer_warning: est.fixer_warning,
            trend_7d_pct: None,
            stack_size: None,
            trade_url: Some(live.trade_url),
            relaxation_note: live.relaxation_note,
            error,
            histogram: est.histogram,
            comps: est.comps,
            active_filters: live.active_filters,
            options: opts,
            reforge_ev: None,
            ange_safety: None,
            sellability: if ok { est.sellability } else { None },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_live_trade_success(
        &self,
        raw_text: &str,
        hdr: ItemHeader,
        base_name: String,
        effective_league: String,
        target_features: &ItemFeatures,
        mut live: crate::trade_api::LiveTradeComps,
        rates: &CurrencyRates,
        snap_currency_live: bool,
        cache_key: String,
        opts: PriceQueryOptions,
    ) -> PriceEstimate {
        let est_params = EstimatorParams {
            query_total: Some(live.total_matches),
            ..EstimatorParams::default()
        };
        let est = estimator::estimate_market_price_owned(
            target_features,
            std::mem::take(&mut live.listings),
            rates,
            &est_params,
        );
        if est.ok {
            let source = if est.live_weight < 0.15 {
                PriceSource::OfflineModel
            } else {
                PriceSource::Trade2Comps
            };
            let live_weight = est.live_weight;
            let mut estimate = Self::build_trade2_price_estimate(
                hdr,
                base_name,
                effective_league,
                source,
                true,
                rates,
                est,
                live,
                None,
                opts,
            );
            estimate.ange_safety =
                compute_ange_safety_with_features(raw_text, target_features, &estimate);
            if snap_currency_live && live_weight > 0.0 {
                self.put_live_cache(cache_key, estimate.clone());
            }
            return estimate;
        }
        if let Some(off) = Self::try_offline_model_estimate(raw_text, &hdr, target_features, rates)
        {
            return Self::build_offline_estimate(
                raw_text,
                target_features,
                effective_league,
                hdr,
                base_name,
                rates,
                off,
                false,
                Some(live.trade_url),
                live.relaxation_note,
                Some(
                    "No live Trade listings matched these filters. Showing offline estimate (relax filters or use Open on Trade)."
                        .to_string(),
                ),
                live.active_filters,
                opts,
            );
        }
        Self::build_trade2_price_estimate(
            hdr,
            base_name,
            effective_league,
            PriceSource::Trade2Comps,
            false,
            rates,
            est,
            live,
            Some(
                "No comparable listings matched these filters. Relax filters or use Open on Trade."
                    .to_string(),
            ),
            opts,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_live_trade_error(
        raw_text: &str,
        hdr: ItemHeader,
        base_name: String,
        effective_league: String,
        target_features: &ItemFeatures,
        stats_idx: &crate::trade_api::TradeStatsIndex,
        prebuilt_default_filters: Option<Vec<PriceFilterSpec>>,
        rates: &CurrencyRates,
        opts: PriceQueryOptions,
        err_msg: String,
    ) -> PriceEstimate {
        let active_filters = match &opts.custom_filters {
            Some(custom) => custom.clone(),
            None => prebuilt_default_filters.unwrap_or_else(|| {
                build_default_filters(raw_text, &hdr, target_features, stats_idx, &opts)
            }),
        };
        let fallback_trade_url = Some(build_trade_item_search_url(
            &hdr,
            target_features,
            &active_filters,
            &opts,
            &effective_league,
        ));
        if let Some(off) = Self::try_offline_model_estimate(raw_text, &hdr, target_features, rates)
        {
            Self::build_offline_estimate(
                raw_text,
                target_features,
                effective_league,
                hdr,
                base_name,
                rates,
                off,
                false,
                fallback_trade_url,
                None,
                Some(format!(
                    "{} · Showing offline estimate",
                    err_msg.trim_end_matches('.')
                )),
                active_filters,
                opts,
            )
        } else {
            Self::build_error_estimate(
                effective_league,
                hdr,
                base_name,
                rates.divine_ex,
                rates.chaos_ex,
                err_msg,
                active_filters,
                opts,
                fallback_trade_url,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_live_trade_search_and_estimate(
        &self,
        raw_text: &str,
        hdr: ItemHeader,
        base_name: String,
        effective_league: String,
        snap: &EconomySnapshot,
        cache_key: String,
        opts: PriceQueryOptions,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<PriceEstimate> {
        let rates = CurrencyRates {
            divine_ex: if snap.currency_rates_live {
                snap.divine_ex_rate
            } else {
                Self::offline_model_ref_divine_ex()
            },
            chaos_ex: snap.chaos_ex_rate,
        };
        let (cached_features, cached_filters) =
            self.lookup_cached_parse(sha256_digest(raw_text.as_bytes()));
        let target_features = cached_features
            .unwrap_or_else(|| Arc::new(ItemFeatures::from_clipboard_with_header(raw_text, &hdr)));
        if let Err(err) = validate_live_trade_target(&hdr, &target_features) {
            let item_url = Some(build_trade_economy_item_url(
                &effective_league,
                &hdr.name,
                &base_name,
                target_features.is_unique,
            ));
            return Some(Self::build_error_estimate(
                effective_league,
                hdr,
                base_name,
                rates.divine_ex,
                rates.chaos_ex,
                err.to_string(),
                Vec::new(),
                opts,
                item_url,
            ));
        }

        let stats_idx = self.ensure_trade_stats();
        if is_cancelled() {
            return None;
        }
        let prebuilt_default_filters = opts.custom_filters.is_none().then_some(()).and_then(|()| {
            let ratio_bits = opts.min_roll_ratio.to_bits();
            cached_filters.and_then(|(rb, api, flt)| {
                (rb == ratio_bits && api == stats_idx.loaded_from_api).then_some(flt)
            })
        });
        let fallback_rates = snap.fallback_rates_override(rates.divine_ex);
        let search_ctx = TradeSearchContext {
            league: &effective_league,
            rates_in_ex: fallback_rates.as_ref().unwrap_or(&snap.rates_in_ex),
            divine_ex: rates.divine_ex,
            stats_idx: &stats_idx,
            limiter: &self.rate_limiter,
            is_cancelled: Some(is_cancelled),
        };
        match fetch_live_comps_with_prefilters(
            raw_text,
            &hdr,
            &target_features,
            &opts,
            &search_ctx,
            prebuilt_default_filters.clone(),
        ) {
            Ok(live) if !is_cancelled() => Some(self.finalize_live_trade_success(
                raw_text,
                hdr,
                base_name,
                effective_league,
                &target_features,
                live,
                &rates,
                snap.currency_rates_live,
                cache_key,
                opts,
            )),
            Ok(_) => None,
            Err(err) if err.is_cancelled() || is_cancelled() => None,
            Err(err) => Some(Self::finalize_live_trade_error(
                raw_text,
                hdr,
                base_name,
                effective_league,
                &target_features,
                &stats_idx,
                prebuilt_default_filters,
                &rates,
                opts,
                err.to_string(),
            )),
        }
    }

    /// Cooperative cancellable variant of [`Self::price_item_live`]: checks `is_cancelled()`
    /// before each pipeline stage and actively kills in-flight `curl` subprocesses within 25 ms
    /// when a newer item supersedes the current price job. Returns `None` if cancelled.
    pub fn price_item_live_cancellable(
        &self,
        raw_text: &str,
        league: &str,
        mut opts: PriceQueryOptions,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<PriceEstimate> {
        if is_cancelled() {
            return None;
        }
        opts.min_roll_ratio = sanitize_roll_ratio(opts.min_roll_ratio);
        let hdr = parse_item_header(raw_text.trim_start_matches('\u{feff}'));
        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };
        if !Self::is_priceable_clipboard(raw_text) {
            let effective_league = self.resolve_league(league, false);
            let (divine_ex, chaos_ex) = self.live_rates_resolved(&effective_league);
            return Some(Self::build_error_estimate(
                effective_league,
                hdr,
                base_name,
                divine_ex,
                chaos_ex,
                "Clipboard text is not a recognized PoE 2 item".to_string(),
                Vec::new(),
                opts,
                None,
            ));
        }
        let effective_league = self.resolve_league(league, true);
        if is_cancelled() {
            return None;
        }

        let cache_key = build_live_cache_key(&effective_league, raw_text, &opts);
        if let Some(mut cached) = self.get_live_cache(&cache_key) {
            if !cached.source.is_offline() {
                cached.source = PriceSource::Cache;
            }
            return Some(cached);
        }

        let snap = self.ensure_economy_snapshot(&effective_league);
        if is_cancelled() {
            return None;
        }
        if let Some(hit) = snap.lookup_item_with_text(
            &hdr.name,
            &hdr.base,
            hdr.rarity.as_str(),
            &hdr.item_class,
            raw_text,
        ) && !hit.is_unique
            && let Some(est) =
                self.build_economy_estimate(&hdr, raw_text, &effective_league, &snap, &hit)
        {
            return Some(est);
        }

        self.run_live_trade_search_and_estimate(
            raw_text,
            hdr,
            base_name,
            effective_league,
            &snap,
            cache_key,
            opts,
            is_cancelled,
        )
    }
}

fn is_locked_from_reforge(raw_text: &str) -> bool {
    for raw_line in raw_text.lines() {
        let l = raw_line.trim();
        if l.len() >= 5 && l.as_bytes()[..5].eq_ignore_ascii_case(b"note:") {
            break;
        }
        if l.eq_ignore_ascii_case("corrupted")
            || l.eq_ignore_ascii_case("twice corrupted")
            || l.eq_ignore_ascii_case("mirrored")
            || l.eq_ignore_ascii_case("sanctified")
        {
            return true;
        }
    }
    false
}
