//! GGG Trade2 JSON & typed streaming DTO extractors (`evaluate_v3_from_trade_json*` and
//! `evaluate_v3_from_trade_item_dto`).

use std::collections::BTreeSet;

use poe2_core::item_text::{
    clean_mod_multiline, first_signed_num, parse_range_avg,
    strip_bracket_markup as strip_poe2_brackets,
};
use serde_json::Value;

use super::features_pass1::{canonical_cat_id, parse_catalyst_key};
use super::features_pass2::evaluate_v3_raw_mode;
use super::trade_dto::{TradeFetchItemDto, TradeFetchModDto};
use super::{V3EvalMode, V3Prediction, V3RawExtract};

/// Parses a GGG Trade2 JSON `item` object into `V3RawExtract` (using ONLY clipboard-visible
/// fields, never `extended`!) and evaluates `model_v3` in full mode.
#[allow(dead_code)]
pub(crate) fn evaluate_v3_from_trade_json(item: &Value, category: &str) -> Option<V3Prediction> {
    evaluate_v3_from_trade_json_mode(item, category, V3EvalMode::Full)
}

/// Parses a GGG Trade2 JSON `item` object and evaluates `model_v3` with the requested [`V3EvalMode`].
pub(crate) fn evaluate_v3_from_trade_json_mode(
    item: &Value,
    category: &str,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    let frame_type = item.get("frameType").and_then(Value::as_u64);
    let rarity_str = match frame_type {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3 | 9) => "Unique",
        _ => item.get("rarity").and_then(Value::as_str).unwrap_or("Rare"),
    };
    let is_unique = matches!(frame_type, Some(3 | 9))
        || rarity_str.eq_ignore_ascii_case("unique")
        || rarity_str.eq_ignore_ascii_case("relic");
    if is_unique || canonical_cat_id(category).0 < 0 {
        return None;
    }
    if item.get("identified").and_then(Value::as_bool) == Some(false) {
        return None;
    }

    let base_type = item
        .get("baseType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("typeLine").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();

    let mut ext = V3RawExtract {
        category: category.to_string(),
        base_type,
        rarity: rarity_str.to_string(),
        is_unique,
        ilvl: item.get("ilvl").and_then(Value::as_i64).unwrap_or(0),
        corrupted: item
            .get("corrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        double_corrupted: item
            .get("doubleCorrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || item
                .get("double_corrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        sanctified: item
            .get("sanctified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        mirrored: item
            .get("duplicated")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || item
                .get("mirrored")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        fractured: item
            .get("fractured")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        desecrated: item
            .get("desecrated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_forgemarked: item
            .get("is_forgemarked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || item
                .get("forgemarked")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ..Default::default()
    };

    if let Some(socks) = item.get("sockets").and_then(Value::as_array) {
        for sk in socks {
            let is_j = sk
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("J"));
            if is_j {
                ext.jewel_sockets += 1;
            } else {
                ext.sockets += 1;
            }
        }
    }

    if let Some(reqs) = item.get("requirements").and_then(Value::as_array) {
        for rq in reqs {
            let rn = strip_poe2_brackets(rq.get("name").and_then(Value::as_str).unwrap_or(""));
            let rnl = rn.trim().to_ascii_lowercase();
            let fv = rq
                .get("values")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(v) = first_signed_num(fv) else {
                continue;
            };
            let iv = v.abs().round() as i64;
            if rnl == "level" {
                ext.req_level = iv;
            } else if rnl == "str" || rnl == "strength" {
                ext.req_str = iv;
            } else if rnl == "dex" || rnl == "dexterity" {
                ext.req_dex = iv;
            } else if rnl == "int" || rnl == "intelligence" {
                ext.req_int = iv;
            }
        }
    }

    if let Some(props) = item.get("properties").and_then(Value::as_array) {
        for prop in props {
            let pn = strip_poe2_brackets(prop.get("name").and_then(Value::as_str).unwrap_or(""));
            let pnl = pn.trim().to_ascii_lowercase();
            let vals = prop.get("values").and_then(Value::as_array);
            let first_v = vals
                .and_then(|a| a.first())
                .and_then(|v| v.as_array().and_then(|p| p.first()).or(Some(v)))
                .and_then(Value::as_str)
                .unwrap_or("");
            if pnl == "quality" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.quality = ext.quality.max(v.abs());
                }
            } else if let Some(cat_k) = parse_catalyst_key(&pn) {
                if let Some(v) = first_signed_num(first_v) {
                    ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                    ext.quality = ext.quality.max(v.abs());
                    ext.catalyst_type = cat_k;
                }
            } else if pnl == "radius" {
                let rl = first_v.trim().to_ascii_lowercase();
                if rl.contains("large") {
                    ext.jewel_radius = 3.0;
                } else if rl.contains("medium") {
                    ext.jewel_radius = 2.0;
                } else if rl.contains("small") {
                    ext.jewel_radius = 1.0;
                }
            } else if pnl.contains("ward") {
                if let Some(v) = first_signed_num(first_v) {
                    ext.runic_ward = ext.runic_ward.max(v.abs());
                }
            } else if pnl == "reload time" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.reload_time = ext.reload_time.max(v.abs());
                }
            } else if pnl == "armour" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.armour = v.abs();
                }
            } else if pnl == "evasion rating" || pnl == "evasion" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.evasion = v.abs();
                }
            } else if pnl == "energy shield" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.prop_es = v.abs();
                }
            } else if pnl == "block chance" || pnl == "chance to block" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.block = v.abs();
                }
            } else if pnl == "spirit" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.prop_spirit = v.abs();
                }
            } else if pnl == "physical damage" {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair
                            .as_array()
                            .and_then(|p| p.first())
                            .and_then(Value::as_str)
                        {
                            ext.phys_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "elemental damage"
                || pnl == "fire damage"
                || pnl == "cold damage"
                || pnl == "lightning damage"
            {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair
                            .as_array()
                            .and_then(|p| p.first())
                            .and_then(Value::as_str)
                        {
                            ext.ele_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "chaos damage" {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair
                            .as_array()
                            .and_then(|p| p.first())
                            .and_then(Value::as_str)
                        {
                            ext.chaos_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "attacks per second" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.aps = v.abs();
                }
            } else if (pnl == "critical hit chance" || pnl == "critical strike chance")
                && let Some(v) = first_signed_num(first_v)
            {
                ext.crit_base = v.abs();
            }
        }
    }

    if let Some(gs) = item.get("grantedSkills").and_then(Value::as_array) {
        for g in gs {
            if let Some(s) = g.as_str() {
                ext.has_granted_skill = true;
                ext.granted_skills.push(s.to_string());
            } else if let Some(arr) = g.get("values").and_then(Value::as_array)
                && let Some(s) = arr
                    .first()
                    .and_then(|v| v.as_array().and_then(|p| p.first()).or(Some(v)))
                    .and_then(Value::as_str)
            {
                ext.has_granted_skill = true;
                ext.granted_skills.push(s.to_string());
            }
        }
    }

    let push_simple_mods = |key: &str, dst: &mut Vec<String>| {
        if let Some(arr) = item.get(key).and_then(Value::as_array) {
            for m in arr {
                if let Some(s) = m.as_str() {
                    if !s.trim().is_empty() {
                        dst.push(s.to_string());
                    }
                } else if let Some(s) = m
                    .get("description")
                    .or_else(|| m.get("text"))
                    .and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    dst.push(s.to_string());
                }
            }
        }
    };
    push_simple_mods("fracturedMods", &mut ext.frac_mods);
    push_simple_mods("desecratedMods", &mut ext.desec_mods);
    push_simple_mods("implicitMods", &mut ext.imp_mods);
    push_simple_mods("enchantMods", &mut ext.ench_mods);
    push_simple_mods("runeMods", &mut ext.rune_mods);

    let mut frac_set: BTreeSet<String> = ext
        .frac_mods
        .iter()
        .map(|m| clean_mod_multiline(m).to_lowercase())
        .collect();
    let mut desec_set: BTreeSet<String> = ext
        .desec_mods
        .iter()
        .map(|m| clean_mod_multiline(m).to_lowercase())
        .collect();

    if let Some(arr) = item.get("explicitMods").and_then(Value::as_array) {
        for m in arr {
            if let Some(s) = m.as_str() {
                let cl = clean_mod_multiline(s).to_lowercase();
                if !cl.is_empty() && !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(s.to_string());
                }
            } else if let Some(obj) = m.as_object() {
                let fl = obj.get("flags").and_then(Value::as_object);
                let dom = obj
                    .get("domain")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let desc = obj
                    .get("description")
                    .or_else(|| obj.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let is_fm_flag = fl
                    .and_then(|f| f.get("forgemarked"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_fm_flag {
                    ext.is_forgemarked = true;
                    ext.n_forgemarked += 1;
                }
                if desc.is_empty() {
                    continue;
                }
                let cl = clean_mod_multiline(desc).to_lowercase();
                let is_fr = fl
                    .and_then(|f| f.get("fractured"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || dom == "fractured";
                let is_ds = fl
                    .and_then(|f| f.get("desecrated"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || dom == "desecrated";
                if is_fr {
                    if frac_set.insert(cl) {
                        ext.frac_mods.push(desc.to_string());
                    }
                } else if is_ds {
                    if desec_set.insert(cl) {
                        ext.desec_mods.push(desc.to_string());
                    }
                } else if !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(desc.to_string());
                }
            }
        }
    }
    push_simple_mods("craftedMods", &mut ext.pure_exp_mods);

    evaluate_v3_raw_mode(&ext, mode)
}

/// Evaluates `model_v3` directly from a typed [`TradeFetchItemDto`] (using ONLY clipboard-visible
/// fields, never `extended`!), avoiding `serde_json::Value` DOM allocations on `/fetch`.
pub(crate) fn evaluate_v3_from_trade_item_dto(
    item: &TradeFetchItemDto,
    category: &str,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    let rarity_str = match item.frame_type {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3 | 9) => "Unique",
        _ => item.rarity.as_deref().unwrap_or("Rare"),
    };
    let is_unique = matches!(item.frame_type, Some(3 | 9))
        || rarity_str.eq_ignore_ascii_case("unique")
        || rarity_str.eq_ignore_ascii_case("relic");
    if is_unique || canonical_cat_id(category).0 < 0 {
        return None;
    }
    if item.identified == Some(false) {
        return None;
    }

    let base_type = item
        .base_type
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(item.type_line.as_deref())
        .unwrap_or("")
        .to_string();

    let mut ext = V3RawExtract {
        category: category.to_string(),
        base_type,
        rarity: rarity_str.to_string(),
        is_unique,
        ilvl: item.ilvl.unwrap_or(0),
        corrupted: item.corrupted,
        double_corrupted: item.double_corrupted || item.double_corrupted_snake,
        sanctified: item.sanctified,
        mirrored: item.duplicated || item.mirrored,
        fractured: item.fractured,
        desecrated: item.desecrated,
        is_forgemarked: item.is_forgemarked || item.forgemarked,
        ..Default::default()
    };

    for sk in &item.sockets {
        let is_j = sk
            .sock_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("J") || t.eq_ignore_ascii_case("jewel"))
            || sk
                .attr
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("J"))
            || sk
                .s_colour
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("J"));
        if is_j {
            ext.jewel_sockets += 1;
        } else {
            ext.sockets += 1;
        }
    }

    for rq in &item.requirements {
        let rn = strip_poe2_brackets(&rq.name);
        let rnl = rn.trim().to_ascii_lowercase();
        let fv = rq.values.first().map(|v| v.0.as_str()).unwrap_or("");
        let Some(v) = first_signed_num(fv) else {
            continue;
        };
        let iv = v.abs().round() as i64;
        if rnl == "level" {
            ext.req_level = iv;
        } else if rnl == "str" || rnl == "strength" {
            ext.req_str = iv;
        } else if rnl == "dex" || rnl == "dexterity" {
            ext.req_dex = iv;
        } else if rnl == "int" || rnl == "intelligence" {
            ext.req_int = iv;
        }
    }

    for prop in &item.properties {
        let pn = strip_poe2_brackets(&prop.name);
        let pnl = pn.trim().to_ascii_lowercase();
        let first_v = prop.values.first().map(|v| v.0.as_str()).unwrap_or("");
        if pnl == "quality" {
            if let Some(v) = first_signed_num(first_v) {
                ext.quality = ext.quality.max(v.abs());
            }
        } else if let Some(cat_k) = parse_catalyst_key(&pn) {
            if let Some(v) = first_signed_num(first_v) {
                ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                ext.quality = ext.quality.max(v.abs());
                ext.catalyst_type = cat_k;
            }
        } else if pnl == "radius" {
            let rl = first_v.trim().to_ascii_lowercase();
            if rl.contains("large") {
                ext.jewel_radius = 3.0;
            } else if rl.contains("medium") {
                ext.jewel_radius = 2.0;
            } else if rl.contains("small") {
                ext.jewel_radius = 1.0;
            }
        } else if pnl.contains("ward") {
            if let Some(v) = first_signed_num(first_v) {
                ext.runic_ward = ext.runic_ward.max(v.abs());
            }
        } else if pnl == "reload time" {
            if let Some(v) = first_signed_num(first_v) {
                ext.reload_time = ext.reload_time.max(v.abs());
            }
        } else if pnl == "armour" {
            if let Some(v) = first_signed_num(first_v) {
                ext.armour = v.abs();
            }
        } else if pnl == "evasion rating" || pnl == "evasion" {
            if let Some(v) = first_signed_num(first_v) {
                ext.evasion = v.abs();
            }
        } else if pnl == "energy shield" {
            if let Some(v) = first_signed_num(first_v) {
                ext.prop_es = v.abs();
            }
        } else if pnl == "block chance" || pnl == "chance to block" {
            if let Some(v) = first_signed_num(first_v) {
                ext.block = v.abs();
            }
        } else if pnl == "spirit" {
            if let Some(v) = first_signed_num(first_v) {
                ext.prop_spirit = v.abs();
            }
        } else if pnl == "physical damage" {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ext.phys_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "elemental damage"
            || pnl == "fire damage"
            || pnl == "cold damage"
            || pnl == "lightning damage"
        {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ext.ele_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "chaos damage" {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ext.chaos_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "attacks per second" {
            if let Some(v) = first_signed_num(first_v) {
                ext.aps = v.abs();
            }
        } else if (pnl == "critical hit chance" || pnl == "critical strike chance")
            && let Some(v) = first_signed_num(first_v)
        {
            ext.crit_base = v.abs();
        }
    }

    for g in &item.granted_skills {
        if let Some(ref s) = g.0 {
            ext.has_granted_skill = true;
            ext.granted_skills.push(s.clone());
        }
    }

    let push_simple_mods = |src: &[TradeFetchModDto], dst: &mut Vec<String>| {
        for m in src {
            if !m.text.trim().is_empty() {
                dst.push(m.text.clone());
            }
        }
    };
    push_simple_mods(&item.fractured_mods, &mut ext.frac_mods);
    push_simple_mods(&item.desecrated_mods, &mut ext.desec_mods);
    push_simple_mods(&item.implicit_mods, &mut ext.imp_mods);
    push_simple_mods(&item.enchant_mods, &mut ext.ench_mods);
    push_simple_mods(&item.rune_mods, &mut ext.rune_mods);

    let has_special_mods = !ext.frac_mods.is_empty()
        || !ext.desec_mods.is_empty()
        || item.explicit_mods.iter().any(|m| m.is_object);
    if !has_special_mods {
        for m in &item.explicit_mods {
            if !m.text.trim().is_empty() {
                ext.pure_exp_mods.push(m.text.clone());
            }
        }
    } else {
        let mut frac_set: BTreeSet<String> = ext
            .frac_mods
            .iter()
            .map(|m| clean_mod_multiline(m).to_lowercase())
            .collect();
        let mut desec_set: BTreeSet<String> = ext
            .desec_mods
            .iter()
            .map(|m| clean_mod_multiline(m).to_lowercase())
            .collect();

        for m in &item.explicit_mods {
            if !m.is_object {
                let cl = clean_mod_multiline(&m.text).to_lowercase();
                if !cl.is_empty() && !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(m.text.clone());
                }
            } else {
                if m.flags.forgemarked {
                    ext.is_forgemarked = true;
                    ext.n_forgemarked += 1;
                }
                let desc = m.text.trim();
                if desc.is_empty() {
                    continue;
                }
                let cl = clean_mod_multiline(desc).to_lowercase();
                let dom = m.domain.as_deref().unwrap_or("");
                let is_fr = m.flags.fractured || dom.eq_ignore_ascii_case("fractured");
                let is_ds = m.flags.desecrated || dom.eq_ignore_ascii_case("desecrated");
                if is_fr {
                    if frac_set.insert(cl) {
                        ext.frac_mods.push(desc.to_string());
                    }
                } else if is_ds {
                    if desec_set.insert(cl) {
                        ext.desec_mods.push(desc.to_string());
                    }
                } else if !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(desc.to_string());
                }
            }
        }
    }
    push_simple_mods(&item.crafted_mods, &mut ext.pure_exp_mods);

    evaluate_v3_raw_mode(&ext, mode)
}
