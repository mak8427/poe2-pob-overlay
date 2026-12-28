use super::TRADE_WEB_BASE;
use super::stats_index::is_live_comp_equipment_category;
use crate::economy::percent_encode_component;
use crate::estimator::ItemFeatures;
use poe2_core::text::{contains_ascii_ci, strip_ascii_prefix_ci};
use poe2_core::types::{ItemHeader, ItemRarity, PriceFilterSpec, PriceQueryOptions};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// Strips PoE 2 base-type qualifier prefixes (`Superior`, `Exceptional`, `Synthesised`,
/// `Corrupted`) from Normal or Unidentified Unique `query.type` strings.
fn strip_item_base_prefixes(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        let next = strip_ascii_prefix_ci(s, "superior ")
            .or_else(|| strip_ascii_prefix_ci(s, "exceptional "))
            .or_else(|| strip_ascii_prefix_ci(s, "synthesised "))
            .or_else(|| strip_ascii_prefix_ci(s, "corrupted "));
        match next {
            Some(rest) => s = rest.trim_start(),
            None => return s,
        }
    }
}

/// Builds a rate-limit-friendly GGG Trade2 JSON search payload with strict-first iterative steps:
/// - Always uses `status: "available"` (Instant Buyout + In-Person) unless `opts.instant_only` (`"securable"`).
/// - Always sets `trade_filters.filters.collapse = {"option": "true"}`.
/// - NEVER emits `type: "weight"`.
/// - `relax_step == 0`: **Strict `AND`** for ALL enabled filters (truthful exact match, like Exiled Exchange 2).
/// - `relax_step == 1`: **Strict `AND`** for ALL enabled filters, softening roll minimums by `0.85×` and dropping `same_base`.
/// - `relax_step == 2`: **Anchor `AND` + Flex `COUNT(min: n - 1)`**, softening roll minimums by `0.80×` and dropping `same_base`.
/// - `relax_step >= 3`: Pre-relaxed `build_step2_filters` (`0.70×` core anchors / category + `iLvl - 10`) in `AND`.
pub fn build_trade_query(
    hdr: &ItemHeader,
    features: &ItemFeatures,
    filters: &[PriceFilterSpec],
    opts: &PriceQueryOptions,
    relax_step: u8,
) -> Value {
    let status_opt = if opts.instant_only {
        "securable"
    } else {
        "available"
    };

    let mut query_obj = Map::new();
    query_obj.insert("status".to_string(), json!({ "option": status_opt }));

    let is_unique = hdr.rarity.is_unique_like();
    if is_unique {
        let is_unidentified =
            hdr.base.trim().is_empty() || hdr.base.eq_ignore_ascii_case(&hdr.name);
        if is_unidentified {
            let base_raw = if !features.base_type.is_empty() {
                features.base_type.as_str()
            } else {
                hdr.name.as_str()
            };
            let base = strip_item_base_prefixes(base_raw);
            if !base.is_empty() {
                query_obj.insert("type".to_string(), json!(base));
            }
        } else {
            if !hdr.name.is_empty() {
                query_obj.insert("name".to_string(), json!(hdr.name));
            }
            if !features.base_type.is_empty() && features.base_type != hdr.name {
                query_obj.insert("type".to_string(), json!(features.base_type));
            }
        }
    } else if !is_live_comp_equipment_category(&features.category) {
        // Defense-in-depth when called directly for non-equipment items (e.g. Gems, Djinn Baryas,
        // Inscribed Ultimatums, Currency): pin exact `query.type` whenever a clean non-affixed
        // item name is available instead of emitting a nameless wildcard search.
        let clean_type: Option<&str> = match hdr.rarity {
            ItemRarity::Gem | ItemRarity::Currency => {
                let raw = if !hdr.base.trim().is_empty() {
                    hdr.base.trim()
                } else {
                    hdr.name.trim()
                };
                (!raw.is_empty()).then_some(raw)
            }
            ItemRarity::Normal => {
                let raw = if !hdr.base.trim().is_empty() {
                    hdr.base.trim()
                } else {
                    features.base_type.trim()
                };
                let stripped = strip_item_base_prefixes(raw);
                (!stripped.is_empty()).then_some(stripped)
            }
            ItemRarity::Rare => {
                let base = hdr.base.trim();
                (!base.is_empty()).then_some(base)
            }
            _ => None,
        };
        if let Some(qt) = clean_type {
            query_obj.insert("type".to_string(), json!(qt));
        }
    } else if opts.same_base && relax_step == 0 {
        // Only emit `query.type` for clean base types:
        // - Identified Rares (`hdr.base` non-empty)
        // - Normal items after stripping leading `"Superior "` / `"Exceptional "` / `"Synthesised "` / `"Corrupted "`
        // NEVER emit affixed Magic names like `"Fleet Expert Silk Slippers of the Fox"`.
        let query_type: Option<&str> = match hdr.rarity {
            ItemRarity::Rare => {
                let base = hdr.base.trim();
                (!base.is_empty()).then_some(base)
            }
            ItemRarity::Normal => {
                let raw_base = if !hdr.base.trim().is_empty() {
                    hdr.base.trim()
                } else {
                    features.base_type.trim()
                };
                let stripped = strip_item_base_prefixes(raw_base);
                (!stripped.is_empty()).then_some(stripped)
            }
            _ => None,
        };
        if let Some(qt) = query_type {
            query_obj.insert("type".to_string(), json!(qt));
        }
    }

    // Build filter groups
    let mut filters_obj = Map::new();

    // Type filters (category + rarity: unique vs nonunique + optional `type.ilvl`)
    let mut type_f = Map::new();
    if !features.category.is_empty() {
        type_f.insert("category".to_string(), json!({ "option": features.category }));
    }
    if is_unique {
        type_f.insert("rarity".to_string(), json!({ "option": "unique" }));
    } else if hdr.rarity == ItemRarity::Normal
        && is_live_comp_equipment_category(&features.category)
    {
        // Crafting bases (`Rarity: Normal`, e.g. iLv 82 Stellar Amulet) must match Normal bases
        // on the exact base type rather than mixing with random Rares.
        type_f.insert("rarity".to_string(), json!({ "option": "normal" }));
        if !query_obj.contains_key("type") {
            let raw_base = if !hdr.base.trim().is_empty() {
                hdr.base.trim()
            } else {
                features.base_type.trim()
            };
            let stripped = strip_item_base_prefixes(raw_base);
            if !stripped.is_empty() {
                query_obj.insert("type".to_string(), json!(stripped));
            }
        }
    } else if hdr.rarity.is_craftable() || hdr.rarity == ItemRarity::Unknown {
        type_f.insert("rarity".to_string(), json!({ "option": "nonunique" }));
    }

    // Trade filters: ALWAYS enable server-side 1-per-account dedup (`collapse: true`)
    filters_obj.insert(
        "trade_filters".to_string(),
        json!({
            "filters": {
                "collapse": { "option": "true" }
            }
        }),
    );

    // Misc filters (true `features.corrupted` when matching corrupted, plus unidentified,
    // mirrored, sanctified, and optional enabled `misc.*`).
    let mut misc_f = Map::new();
    if opts.match_corrupted {
        misc_f.insert(
            "corrupted".to_string(),
            json!({ "option": if features.corrupted { "true" } else { "false" } }),
        );
    }
    if features.unidentified {
        misc_f.insert("identified".to_string(), json!({ "option": "false" }));
    }
    if features.mirrored {
        misc_f.insert("mirrored".to_string(), json!({ "option": "true" }));
    }
    if features.sanctified {
        misc_f.insert("sanctified".to_string(), json!({ "option": "true" }));
    }

    // Separate enabled filters into type_filters, equipment_filters, misc_filters, AND stats,
    // and (at `relax_step == 2` only, when `custom_filters` is None) COUNT(n - 1) flexible stats.
    // Step 0 & Step 1 ALWAYS use strict `AND` for every checked filter (matching Exiled Exchange 2
    // truthfulness); Step 1 softens roll minimums by 0.85x, Step 2 softens by 0.80x and allows
    // dropping 1 flex mod, and Step 3+ uses pre-relaxed `build_step2_filters` minimums directly.
    let relax_mult = match relax_step {
        1 => 0.82,
        2 => 0.78,
        _ => 1.0,
    };
    let use_count_for_flex = relax_step == 2 && opts.custom_filters.is_none();
    let mut equip_f = Map::new();
    let mut req_f = Map::new();
    let mut and_stats: Vec<Value> = Vec::new();
    let mut count_stats: Vec<Value> = Vec::new();

    let mut stat_max_caps: HashMap<String, f64> = HashMap::new();
    for spec in filters.iter().filter(|f| f.enabled) {
        if let Some(base_id) = spec.id.strip_suffix("#max")
            && let Some(cap_v) = spec.min_value
        {
            stat_max_caps.insert(base_id.to_string(), cap_v);
        }
    }

    for spec in filters.iter().filter(|f| f.enabled) {
        if spec.id.ends_with("#max") {
            continue;
        }
        if spec.id == "req.lvl_max" {
            if let Some(max_v) = spec.min_value {
                let adj = match relax_step {
                    1 if max_v < 64.0 => (max_v + 8.0).min(64.0),
                    2 if max_v < 65.0 => (max_v + 10.0).min(65.0),
                    _ => max_v,
                }
                .round()
                .max(1.0) as i64;
                req_f.insert("lvl".to_string(), json!({ "max": adj }));
            }
            continue;
        }
        if let Some(equip_key) = spec.id.strip_prefix("equip.") {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0);
                val_obj.insert("min".to_string(), json!(adj));
            }
            equip_f.insert(equip_key.to_string(), Value::Object(val_obj));
            continue;
        }
        // Optional upper-bound Item Level cap (`type.ilvl_max`) used by Craft Profit probes so
        // leveling gear (e.g. iLv 15–29) never compares against iLv 82 endgame crafts.
        if spec.id == "type.ilvl_max" {
            if let Some(max_v) = spec.min_value {
                let adj = max_v.round().max(1.0) as i64;
                let entry = type_f
                    .entry("ilvl".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("max".to_string(), json!(adj));
                }
            }
            continue;
        }
        // Official GGG `/api/trade2/data/filters` places `ilvl` inside `type_filters.filters.ilvl`
        // (support both canonical `"type.ilvl"` and legacy `"misc.ilvl"`).
        if spec.id == "type.ilvl" || spec.id == "misc.ilvl" {
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                let entry = type_f
                    .entry("ilvl".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("min".to_string(), json!(adj));
                }
            }
            continue;
        }
        if let Some(type_key) = spec.id.strip_prefix("type.") {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                val_obj.insert("min".to_string(), json!(adj));
            }
            type_f.insert(type_key.to_string(), Value::Object(val_obj));
            continue;
        }
        if let Some(misc_key) = spec.id.strip_prefix("misc.") {
            if misc_key == "fractured_item" {
                misc_f.insert("fractured_item".to_string(), json!({ "option": "true" }));
                continue;
            }
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                val_obj.insert("min".to_string(), json!(adj));
            }
            misc_f.insert(misc_key.to_string(), Value::Object(val_obj));
            continue;
        }

        let mut stat_val = Map::with_capacity(2);
        if let Some(min_v) = spec.min_value {
            let adj = if relax_step == 1 || relax_step == 2 {
                if contains_ascii_ci(&spec.label, "level of all") {
                    (min_v - 1.0).max(1.0)
                } else if min_v >= 5.0 {
                    (min_v * relax_mult).floor().max(1.0)
                } else {
                    ((min_v * relax_mult) * 10.0).floor().max(1.0) / 10.0
                }
            } else {
                min_v
            };
            stat_val.insert("min".to_string(), json!(adj));
        }
        if let Some(&max_v) = stat_max_caps.get(&spec.id) {
            stat_val.insert("max".to_string(), json!(max_v));
        }

        let mut entry_map = Map::with_capacity(2);
        entry_map.insert("id".to_string(), Value::String(spec.id.clone()));
        entry_map.insert("value".to_string(), Value::Object(stat_val));
        let entry = Value::Object(entry_map);

        if !use_count_for_flex || spec.is_anchor {
            and_stats.push(entry);
        } else {
            count_stats.push(entry);
        }
    }

    if !type_f.is_empty() {
        filters_obj.insert("type_filters".to_string(), json!({ "filters": type_f }));
    }
    if !misc_f.is_empty() {
        filters_obj.insert("misc_filters".to_string(), json!({ "filters": misc_f }));
    }
    if !equip_f.is_empty() {
        filters_obj.insert(
            "equipment_filters".to_string(),
            json!({ "filters": equip_f }),
        );
    }
    if !req_f.is_empty() {
        filters_obj.insert("req_filters".to_string(), json!({ "filters": req_f }));
    }

    query_obj.insert("filters".to_string(), Value::Object(filters_obj));

    let mut stats_groups: Vec<Value> = Vec::new();
    if !and_stats.is_empty() {
        stats_groups.push(json!({
            "type": "and",
            "filters": and_stats
        }));
    }
    if !count_stats.is_empty() {
        let n = count_stats.len();
        let k = n.saturating_sub(1).max(1);
        stats_groups.push(json!({
            "type": "count",
            "value": { "min": k },
            "filters": count_stats
        }));
    }
    if stats_groups.is_empty() {
        stats_groups.push(json!({
            "type": "and",
            "filters": []
        }));
    }
    query_obj.insert("stats".to_string(), Value::Array(stats_groups));

    json!({
        "query": Value::Object(query_obj),
        "sort": { "price": "asc" }
    })
}

/// Validates a GGG PoE 2 Trade2 search `query_id` token (URL-safe gzip-base64 `H4sI...`
/// tokens routinely 150–600+ chars long, optionally padded with `=`). Strictly blocks path
/// traversal, query injection, whitespace, and control characters.
pub(super) fn is_valid_trade_query_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 4096
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'='))
}

/// Validates a GGG PoE 2 Trade2 listing ID inside `result[]` (short hex/alphanumeric token).
pub(super) fn is_valid_trade_listing_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn is_stat_filter_id(id: &str) -> bool {
    !id.starts_with("equip.")
        && !id.starts_with("type.")
        && !id.starts_with("misc.")
        && !id.starts_with("req.")
}

pub(super) fn relax_single_min_value(spec: &PriceFilterSpec, mult: f64) -> Option<f64> {
    spec.min_value.map(|min_v| {
        if spec.id == "req.lvl_max" {
            // Upper bound: relaxation widens allowed character level UPWARD while staying
            // below endgame Lv 65+ gear whenever possible — strictly aligned with `build_trade_query`!
            let bump = if mult >= 0.80 { 8.0 } else { 10.0 };
            let cap = if mult >= 0.80 { 64.0 } else { 65.0 };
            if min_v < cap {
                (min_v + bump).min(cap).round()
            } else {
                min_v.round()
            }
        } else if spec.id.starts_with("equip.")
            || spec.id.starts_with("type.")
            || spec.id.starts_with("misc.")
        {
            (min_v * mult).floor().max(1.0)
        } else if contains_ascii_ci(&spec.label, "level of all") {
            (min_v - 1.0).max(1.0)
        } else if min_v >= 5.0 {
            (min_v * mult).floor().max(1.0)
        } else {
            ((min_v * mult) * 10.0).floor().max(1.0) / 10.0
        }
    })
}

pub(super) fn relaxed_filter_specs_with_mult(
    filters: &[PriceFilterSpec],
    mult: f64,
) -> Vec<PriceFilterSpec> {
    filters
        .iter()
        .map(|spec| {
            let mut copy = spec.clone();
            if copy.enabled {
                copy.min_value = relax_single_min_value(&copy, mult);
            }
            copy
        })
        .collect()
}

/// Builds the Step-2 progressively relaxed filter set from Step-0 `base_filters` whenever Step 1
/// still yields `< 3` matches, guaranteeing **monotonic relaxation** (never narrowing a Step-1
/// `COUNT(min: 1)` OR-group down to a single mandatory mod):
/// - When `!enabled_anchors.is_empty()` and flex mods exist: drops flex mods down to core anchors
///   (relaxing thresholds by 30%).
/// - When `enabled_anchors.len() >= 2` and no flex mods: relaxes to primary anchor only.
/// - When `enabled_anchors.is_empty()` and stat-flex count `<= 3` (already `COUNT(min: 1)` in
///   Step 1) or `<= 1` total filter: falls through directly to item category + `type.ilvl`
///   (`(ilvl - 10).max(1)`) so the user still gets comparable market pricing.
pub(super) fn build_step2_filters(
    base_filters: &[PriceFilterSpec],
    features: &ItemFeatures,
) -> (Vec<PriceFilterSpec>, String) {
    let enabled_anchors: Vec<usize> = base_filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled && f.is_anchor && f.id != "req.lvl_max")
        .map(|(i, _)| i)
        .collect();
    let req_lvl_idx = base_filters
        .iter()
        .position(|f| f.enabled && f.id == "req.lvl_max");
    let enabled_flex: Vec<usize> = base_filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled && !f.is_anchor && f.id != "req.lvl_max")
        .map(|(i, _)| i)
        .collect();
    let enabled_stat_flex_count = enabled_flex
        .iter()
        .filter(|&&i| is_stat_filter_id(&base_filters[i].id))
        .count();

    let mut next: Vec<PriceFilterSpec> = base_filters.to_vec();

    let (keep_indices, label): (HashSet<usize>, String) =
        if !enabled_anchors.is_empty() && !enabled_flex.is_empty() {
            // Never narrow a Step-1 COUNT(min: 1) OR-group down to a single mandatory flex mod:
            // drop flex mods down to core anchor(s) only!
            let keep: HashSet<usize> = enabled_anchors.into_iter().collect();
            (keep, "Auto-relaxed to core item stats".to_string())
        } else if enabled_anchors.len() >= 2 && enabled_flex.is_empty() {
            let keep = HashSet::from([enabled_anchors[0]]);
            (keep, "Auto-relaxed to top item stat".to_string())
        } else if enabled_anchors.is_empty()
            && enabled_stat_flex_count == 0
            && enabled_flex.len() >= 2
        {
            // All enabled flex filters are AND-ed non-stat filters (`equip.*`/`type.*`/`misc.*`):
            // dropping secondary filters down to the primary filter is strictly monotonic.
            let keep = HashSet::from([enabled_flex[0]]);
            (keep, "Auto-relaxed to primary stat".to_string())
        } else {
            // Either <= 1 filter was enabled, OR `enabled_anchors` is empty and Step 1 was already
            // a `COUNT(min: 1)` OR-group -> fall through to category + `type.ilvl` while STILL
            // preserving any campaign `req.lvl_max` cap so leveling gear never leaks Lv 82 endgame!
            for (idx, spec) in next.iter_mut().enumerate() {
                if Some(idx) == req_lvl_idx {
                    spec.enabled = true;
                    spec.min_value = relax_single_min_value(spec, 0.70);
                } else {
                    spec.enabled = false;
                }
            }
            if features.ilvl >= 1 {
                let min_ilvl = (features.ilvl - 10).max(1) as f64;
                if let Some(ilvl_spec) = next
                    .iter_mut()
                    .find(|f| f.id == "type.ilvl" || f.id == "misc.ilvl")
                {
                    ilvl_spec.id = "type.ilvl".to_string();
                    ilvl_spec.enabled = true;
                    ilvl_spec.min_value = Some(min_ilvl);
                } else {
                    next.push(PriceFilterSpec {
                        id: "type.ilvl".to_string(),
                        label: "Item Level".to_string(),
                        item_value: features.ilvl as f64,
                        min_value: Some(min_ilvl),
                        enabled: true,
                        is_anchor: false,
                    });
                }
                return (
                    next,
                    format!("Auto-relaxed to category + iLvl ≥ {:.0}", min_ilvl),
                );
            }
            return (next, "Auto-relaxed to item category".to_string());
        };

    let mut keep_indices = keep_indices;
    if let Some(ri) = req_lvl_idx {
        keep_indices.insert(ri);
    }

    for (idx, spec) in next.iter_mut().enumerate() {
        if keep_indices.contains(&idx) {
            spec.enabled = true;
            spec.min_value = relax_single_min_value(spec, 0.70);
        } else {
            spec.enabled = false;
        }
    }

    (next, label)
}

pub fn build_trade_web_url(league: &str, query_id: Option<&str>) -> String {
    let enc = percent_encode_component(league);
    match query_id.filter(|s| is_valid_trade_query_id(s)) {
        Some(qid) => format!("{TRADE_WEB_BASE}/{enc}/{qid}"),
        None => format!("{TRADE_WEB_BASE}/{enc}"),
    }
}

/// Encodes a full Trade2 JSON payload (`{"query": ..., "sort": {"price": "asc"}}`) into a
/// direct `?q=` browser URL so PoE 2 Trade loads the exact filters, status, collapse, and sort
/// order even when GGG's stateless `H4sI...` token omits `sort` or when offline/rate-limited.
pub fn build_trade_query_web_url(
    league: &str,
    payload: &Value,
    fallback_query_id: Option<&str>,
) -> String {
    let clean_league = if league.trim().is_empty() {
        "Standard"
    } else {
        league.trim()
    };
    let enc_league = percent_encode_component(clean_league);
    if let Ok(compact) = serde_json::to_string(payload) {
        let enc_q = percent_encode_component(&compact);
        let url = format!("{TRADE_WEB_BASE}/{enc_league}?q={enc_q}");
        if url.len() <= 16_000 {
            return url;
        }
    }
    build_trade_web_url(clean_league, fallback_query_id)
}

/// Builds a direct `?q=` PoE 2 Trade search URL from an item header, features, filters, and
/// query options without issuing any HTTP request (used for offline/rate-limited fallbacks and
/// live draft edits in the Price tab's `Trade` button).
pub fn build_trade_item_search_url(
    hdr: &ItemHeader,
    features: &ItemFeatures,
    filters: &[PriceFilterSpec],
    opts: &PriceQueryOptions,
    league: &str,
) -> String {
    let payload = build_trade_query(hdr, features, filters, opts, 0);
    build_trade_query_web_url(league, &payload, None)
}

/// Builds a direct `?q=` PoE 2 Trade search URL for an economy-priced item (Unique, Currency,
/// Rune, Soul Core, Essence, Omen, Fragment, Gem, Tablet) so `Trade` opens that item directly
/// instead of a blank search page.
pub fn build_trade_economy_item_url(
    league: &str,
    item_name: &str,
    base_name: &str,
    is_unique: bool,
) -> String {
    let mut query_obj = Map::new();
    query_obj.insert("status".to_string(), json!({ "option": "available" }));
    if is_unique {
        let name = item_name.trim();
        let base = strip_item_base_prefixes(base_name.trim());
        if !name.is_empty() && !name.eq_ignore_ascii_case(base) {
            query_obj.insert("name".to_string(), json!(name));
        }
        if !base.is_empty() {
            query_obj.insert("type".to_string(), json!(base));
        }
        query_obj.insert(
            "filters".to_string(),
            json!({
                "type_filters": {
                    "filters": {
                        "rarity": { "option": "unique" }
                    }
                }
            }),
        );
    } else {
        let target = if !item_name.trim().is_empty() {
            item_name.trim()
        } else {
            base_name.trim()
        };
        let clean = strip_item_base_prefixes(target);
        if !clean.is_empty() {
            query_obj.insert("type".to_string(), json!(clean));
        }
    }
    query_obj.insert(
        "stats".to_string(),
        json!([{ "type": "and", "filters": [] }]),
    );
    let payload = json!({
        "query": Value::Object(query_obj),
        "sort": { "price": "asc" }
    });
    build_trade_query_web_url(league, &payload, None)
}

fn is_official_trade2_price_option(currency: &str) -> bool {
    matches!(
        currency,
        "aug"
            | "transmute"
            | "exalted"
            | "regal"
            | "chaos"
            | "vaal"
            | "alch"
            | "divine"
            | "annul"
            | "mirror"
    )
}

/// Builds a targeted `?q=` PoE 2 Trade URL that isolates a single comparable listing by seller
/// account, exact base type (plus Unique name when unique), item level, corruption state, and
/// listed price so clicking `↗` opens that exact item on the Trade site.
#[allow(clippy::too_many_arguments)]
pub fn build_trade_listing_web_url(
    league: &str,
    account_name: &str,
    base_type: &str,
    unique_name: Option<&str>,
    ilvl: i64,
    corrupted: bool,
    price_amount: f64,
    price_currency: &str,
) -> Option<String> {
    let acct = account_name.trim();
    if acct.is_empty() || league.trim().is_empty() {
        return None;
    }
    let mut query_obj = Map::new();
    // Use `status: "any"` so the user can still inspect the listing even if the seller went AFK/offline.
    query_obj.insert("status".to_string(), json!({ "option": "any" }));

    let clean_base = strip_item_base_prefixes(base_type.trim());
    if let Some(uname) = unique_name.map(str::trim).filter(|s| !s.is_empty())
        && !uname.eq_ignore_ascii_case(clean_base)
    {
        query_obj.insert("name".to_string(), json!(uname));
    }
    if !clean_base.is_empty() {
        query_obj.insert("type".to_string(), json!(clean_base));
    }

    let mut trade_f = Map::new();
    trade_f.insert("account".to_string(), json!({ "input": acct }));
    if is_official_trade2_price_option(price_currency)
        && price_amount.is_finite()
        && price_amount > 0.0
    {
        let rounded = if (price_amount - price_amount.round()).abs() < 1e-6 {
            json!(price_amount.round() as i64)
        } else {
            json!((price_amount * 100.0).round() / 100.0)
        };
        trade_f.insert(
            "price".to_string(),
            json!({
                "option": price_currency,
                "min": rounded,
                "max": rounded
            }),
        );
    }

    let mut filters_obj = Map::new();
    filters_obj.insert("trade_filters".to_string(), json!({ "filters": trade_f }));
    if ilvl > 0 {
        filters_obj.insert(
            "type_filters".to_string(),
            json!({
                "filters": {
                    "ilvl": { "min": ilvl, "max": ilvl }
                }
            }),
        );
    }
    filters_obj.insert(
        "misc_filters".to_string(),
        json!({
            "filters": {
                "corrupted": { "option": if corrupted { "true" } else { "false" } }
            }
        }),
    );

    query_obj.insert("filters".to_string(), Value::Object(filters_obj));
    query_obj.insert(
        "stats".to_string(),
        json!([{ "type": "and", "filters": [] }]),
    );
    let payload = json!({
        "query": Value::Object(query_obj),
        "sort": { "price": "asc" }
    });
    Some(build_trade_query_web_url(league, &payload, None))
}
