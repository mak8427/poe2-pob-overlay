//! GGG Trade2 JSON & typed streaming DTO extractors (`evaluate_v3_from_trade_json*` and
//! `evaluate_v3_from_trade_item_dto`).

use std::collections::BTreeSet;

use poe2_core::item_text::{
    clean_mod_multiline, first_signed_num, parse_range_avg,
    strip_bracket_markup as strip_poe2_brackets,
};
use serde_json::Value;

use super::features_pass1::{V3Input, canonical_cat_id, parse_catalyst_key};
use super::features_pass2::evaluate_v3_input_mode;
use super::trade_dto::{TradeFetchItemDto, TradeFetchModDto};
use super::{V3EvalMode, V3Prediction};

/// Parses a GGG Trade2 JSON `item` object into a borrowed `V3Input` (using ONLY clipboard-visible
/// fields, never `extended`!) and evaluates `model_v3` in full mode.
#[cfg(test)]
pub(super) fn evaluate_v3_from_trade_json(item: &Value, category: &str) -> Option<V3Prediction> {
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
        .unwrap_or("");

    let ilvl = item.get("ilvl").and_then(Value::as_i64).unwrap_or(0);
    let corrupted = item
        .get("corrupted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let double_corrupted = item
        .get("doubleCorrupted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || item
            .get("double_corrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let sanctified = item
        .get("sanctified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mirrored = item
        .get("duplicated")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || item
            .get("mirrored")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let fractured = item
        .get("fractured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let desecrated = item
        .get("desecrated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut is_forgemarked = item
        .get("is_forgemarked")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || item
            .get("forgemarked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let mut n_forgemarked = 0usize;

    let mut sockets = 0i64;
    let mut jewel_sockets = 0i64;
    if let Some(socks) = item.get("sockets").and_then(Value::as_array) {
        for sk in socks {
            let is_j =
                sk.get("type").and_then(Value::as_str).is_some_and(|t| {
                    t.eq_ignore_ascii_case("J") || t.eq_ignore_ascii_case("jewel")
                }) || sk
                    .get("attr")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.eq_ignore_ascii_case("J"))
                    || sk
                        .get("sColour")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.eq_ignore_ascii_case("J"));
            if is_j {
                jewel_sockets += 1;
            } else {
                sockets += 1;
            }
        }
    }

    let mut req_level = 0i64;
    let mut req_str = 0i64;
    let mut req_dex = 0i64;
    let mut req_int = 0i64;
    if let Some(reqs) = item.get("requirements").and_then(Value::as_array) {
        for rq in reqs {
            let rn = strip_poe2_brackets(rq.get("name").and_then(Value::as_str).unwrap_or(""));
            let rnl = rn.trim();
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
            if rnl.eq_ignore_ascii_case("level") {
                req_level = iv;
            } else if rnl.eq_ignore_ascii_case("str") || rnl.eq_ignore_ascii_case("strength") {
                req_str = iv;
            } else if rnl.eq_ignore_ascii_case("dex") || rnl.eq_ignore_ascii_case("dexterity") {
                req_dex = iv;
            } else if rnl.eq_ignore_ascii_case("int") || rnl.eq_ignore_ascii_case("intelligence") {
                req_int = iv;
            }
        }
    }

    let mut quality = 0.0f64;
    let mut catalyst_qual = 0.0f64;
    let mut catalyst_type = String::new();
    let mut jewel_radius = 0.0f64;
    let mut runic_ward = 0.0f64;
    let mut reload_time = 0.0f64;
    let mut armour = 0.0f64;
    let mut evasion = 0.0f64;
    let mut prop_es = 0.0f64;
    let mut block = 0.0f64;
    let mut prop_spirit = 0.0f64;
    let mut phys_avg = 0.0f64;
    let mut ele_avg = 0.0f64;
    let mut chaos_avg = 0.0f64;
    let mut aps = 0.0f64;
    let mut crit_base = 0.0f64;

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
                    quality = quality.max(v.abs());
                }
            } else if let Some(cat_k) = parse_catalyst_key(&pn) {
                if let Some(v) = first_signed_num(first_v) {
                    catalyst_qual = catalyst_qual.max(v.abs());
                    quality = quality.max(v.abs());
                    catalyst_type = cat_k;
                }
            } else if pnl == "radius" {
                let rl = first_v.trim().to_ascii_lowercase();
                if rl.contains("large") {
                    jewel_radius = 3.0;
                } else if rl.contains("medium") {
                    jewel_radius = 2.0;
                } else if rl.contains("small") {
                    jewel_radius = 1.0;
                }
            } else if pnl.contains("ward") {
                if let Some(v) = first_signed_num(first_v) {
                    runic_ward = runic_ward.max(v.abs());
                }
            } else if pnl == "reload time" {
                if let Some(v) = first_signed_num(first_v) {
                    reload_time = reload_time.max(v.abs());
                }
            } else if pnl == "armour" {
                if let Some(v) = first_signed_num(first_v) {
                    armour = v.abs();
                }
            } else if pnl == "evasion rating" || pnl == "evasion" {
                if let Some(v) = first_signed_num(first_v) {
                    evasion = v.abs();
                }
            } else if pnl == "energy shield" {
                if let Some(v) = first_signed_num(first_v) {
                    prop_es = v.abs();
                }
            } else if pnl == "block chance" || pnl == "chance to block" {
                if let Some(v) = first_signed_num(first_v) {
                    block = v.abs();
                }
            } else if pnl == "spirit" {
                if let Some(v) = first_signed_num(first_v) {
                    prop_spirit = v.abs();
                }
            } else if pnl == "physical damage" {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair
                            .as_array()
                            .and_then(|p| p.first())
                            .and_then(Value::as_str)
                        {
                            phys_avg += parse_range_avg(s);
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
                            ele_avg += parse_range_avg(s);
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
                            chaos_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "attacks per second" {
                if let Some(v) = first_signed_num(first_v) {
                    aps = v.abs();
                }
            } else if (pnl == "critical hit chance" || pnl == "critical strike chance")
                && let Some(v) = first_signed_num(first_v)
            {
                crit_base = v.abs();
            }
        }
    }

    let mut has_granted_skill = false;
    let mut granted_skills: Vec<&str> = Vec::new();
    if let Some(gs) = item.get("grantedSkills").and_then(Value::as_array) {
        for g in gs {
            if let Some(s) = g.as_str() {
                has_granted_skill = true;
                granted_skills.push(s);
            } else if let Some(arr) = g.get("values").and_then(Value::as_array)
                && let Some(s) = arr
                    .first()
                    .and_then(|v| v.as_array().and_then(|p| p.first()).or(Some(v)))
                    .and_then(Value::as_str)
            {
                has_granted_skill = true;
                granted_skills.push(s);
            }
        }
    }

    let mut pure_exp_mods: Vec<&str> = Vec::with_capacity(8);
    let mut frac_mods: Vec<&str> = Vec::new();
    let mut desec_mods: Vec<&str> = Vec::new();
    let mut imp_mods: Vec<&str> = Vec::new();
    let mut ench_mods: Vec<&str> = Vec::new();
    let mut rune_mods: Vec<&str> = Vec::new();

    fn push_simple_mods<'a>(item: &'a Value, key: &str, dst: &mut Vec<&'a str>) {
        if let Some(arr) = item.get(key).and_then(Value::as_array) {
            for m in arr {
                if let Some(s) = m.as_str() {
                    if !s.trim().is_empty() {
                        dst.push(s);
                    }
                } else if let Some(s) = m
                    .get("description")
                    .or_else(|| m.get("text"))
                    .and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    dst.push(s);
                }
            }
        }
    }
    push_simple_mods(item, "fracturedMods", &mut frac_mods);
    push_simple_mods(item, "desecratedMods", &mut desec_mods);
    push_simple_mods(item, "implicitMods", &mut imp_mods);
    push_simple_mods(item, "enchantMods", &mut ench_mods);
    push_simple_mods(item, "runeMods", &mut rune_mods);

    let mut frac_set: BTreeSet<String> = frac_mods
        .iter()
        .map(|m| clean_mod_multiline(m).to_lowercase())
        .collect();
    let mut desec_set: BTreeSet<String> = desec_mods
        .iter()
        .map(|m| clean_mod_multiline(m).to_lowercase())
        .collect();

    if let Some(arr) = item.get("explicitMods").and_then(Value::as_array) {
        for m in arr {
            if let Some(s) = m.as_str() {
                let cl = clean_mod_multiline(s).to_lowercase();
                if !cl.is_empty() && !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    pure_exp_mods.push(s);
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
                    .unwrap_or(false)
                    || dom == "forgemarked";
                if is_fm_flag {
                    is_forgemarked = true;
                    n_forgemarked += 1;
                }
                if desc.is_empty() {
                    continue;
                }
                let cl = clean_mod_multiline(desc).to_lowercase();
                let is_fr = fl
                    .and_then(|f| f.get("fractured"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || dom == "fractured"
                    || is_fm_flag;
                let is_ds = fl
                    .and_then(|f| f.get("desecrated"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || dom == "desecrated";
                if is_fr {
                    if frac_set.insert(cl) {
                        frac_mods.push(desc);
                    }
                } else if is_ds {
                    if desec_set.insert(cl) {
                        desec_mods.push(desc);
                    }
                } else if !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    pure_exp_mods.push(desc);
                }
            }
        }
    }
    push_simple_mods(item, "craftedMods", &mut pure_exp_mods);

    let input = V3Input {
        category,
        base_type,
        rarity: rarity_str,
        is_unique,
        ilvl,
        req_level,
        req_str,
        req_dex,
        req_int,
        quality,
        catalyst_qual,
        catalyst_type: &catalyst_type,
        jewel_radius,
        runic_ward,
        reload_time,
        sockets,
        jewel_sockets,
        corrupted,
        double_corrupted,
        sanctified,
        mirrored,
        fractured,
        desecrated,
        is_forgemarked,
        n_forgemarked,
        has_granted_skill,
        armour,
        evasion,
        prop_es,
        block,
        prop_spirit,
        phys_avg,
        ele_avg,
        chaos_avg,
        aps,
        crit_base,
        pure_exp_mods: &pure_exp_mods,
        frac_mods: &frac_mods,
        desec_mods: &desec_mods,
        imp_mods: &imp_mods,
        ench_mods: &ench_mods,
        rune_mods: &rune_mods,
        granted_skills: &granted_skills,
    };
    evaluate_v3_input_mode(&input, mode)
}

/// Evaluates `model_v3` directly from a typed [`TradeFetchItemDto`] (using ONLY clipboard-visible
/// fields, never `extended`!), avoiding both `serde_json::Value` DOM and mod `String` clones.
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
        .unwrap_or("");

    let mut is_forgemarked = item.is_forgemarked || item.forgemarked;
    let mut n_forgemarked = 0usize;
    let mut sockets = 0i64;
    let mut jewel_sockets = 0i64;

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
            jewel_sockets += 1;
        } else {
            sockets += 1;
        }
    }

    let mut req_level = 0i64;
    let mut req_str = 0i64;
    let mut req_dex = 0i64;
    let mut req_int = 0i64;
    for rq in &item.requirements {
        let rn = strip_poe2_brackets(&rq.name);
        let rnl = rn.trim();
        let fv = rq.values.first().map(|v| v.0.as_str()).unwrap_or("");
        let Some(v) = first_signed_num(fv) else {
            continue;
        };
        let iv = v.abs().round() as i64;
        if rnl.eq_ignore_ascii_case("level") {
            req_level = iv;
        } else if rnl.eq_ignore_ascii_case("str") || rnl.eq_ignore_ascii_case("strength") {
            req_str = iv;
        } else if rnl.eq_ignore_ascii_case("dex") || rnl.eq_ignore_ascii_case("dexterity") {
            req_dex = iv;
        } else if rnl.eq_ignore_ascii_case("int") || rnl.eq_ignore_ascii_case("intelligence") {
            req_int = iv;
        }
    }

    let mut quality = 0.0f64;
    let mut catalyst_qual = 0.0f64;
    let mut catalyst_type = String::new();
    let mut jewel_radius = 0.0f64;
    let mut runic_ward = 0.0f64;
    let mut reload_time = 0.0f64;
    let mut armour = 0.0f64;
    let mut evasion = 0.0f64;
    let mut prop_es = 0.0f64;
    let mut block = 0.0f64;
    let mut prop_spirit = 0.0f64;
    let mut phys_avg = 0.0f64;
    let mut ele_avg = 0.0f64;
    let mut chaos_avg = 0.0f64;
    let mut aps = 0.0f64;
    let mut crit_base = 0.0f64;

    for prop in &item.properties {
        let pn = strip_poe2_brackets(&prop.name);
        let pnl = pn.trim().to_ascii_lowercase();
        let first_v = prop.values.first().map(|v| v.0.as_str()).unwrap_or("");
        if pnl == "quality" {
            if let Some(v) = first_signed_num(first_v) {
                quality = quality.max(v.abs());
            }
        } else if let Some(cat_k) = parse_catalyst_key(&pn) {
            if let Some(v) = first_signed_num(first_v) {
                catalyst_qual = catalyst_qual.max(v.abs());
                quality = quality.max(v.abs());
                catalyst_type = cat_k;
            }
        } else if pnl == "radius" {
            let rl = first_v.trim().to_ascii_lowercase();
            if rl.contains("large") {
                jewel_radius = 3.0;
            } else if rl.contains("medium") {
                jewel_radius = 2.0;
            } else if rl.contains("small") {
                jewel_radius = 1.0;
            }
        } else if pnl.contains("ward") {
            if let Some(v) = first_signed_num(first_v) {
                runic_ward = runic_ward.max(v.abs());
            }
        } else if pnl == "reload time" {
            if let Some(v) = first_signed_num(first_v) {
                reload_time = reload_time.max(v.abs());
            }
        } else if pnl == "armour" {
            if let Some(v) = first_signed_num(first_v) {
                armour = v.abs();
            }
        } else if pnl == "evasion rating" || pnl == "evasion" {
            if let Some(v) = first_signed_num(first_v) {
                evasion = v.abs();
            }
        } else if pnl == "energy shield" {
            if let Some(v) = first_signed_num(first_v) {
                prop_es = v.abs();
            }
        } else if pnl == "block chance" || pnl == "chance to block" {
            if let Some(v) = first_signed_num(first_v) {
                block = v.abs();
            }
        } else if pnl == "spirit" {
            if let Some(v) = first_signed_num(first_v) {
                prop_spirit = v.abs();
            }
        } else if pnl == "physical damage" {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    phys_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "elemental damage"
            || pnl == "fire damage"
            || pnl == "cold damage"
            || pnl == "lightning damage"
        {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ele_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "chaos damage" {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    chaos_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "attacks per second" {
            if let Some(v) = first_signed_num(first_v) {
                aps = v.abs();
            }
        } else if (pnl == "critical hit chance" || pnl == "critical strike chance")
            && let Some(v) = first_signed_num(first_v)
        {
            crit_base = v.abs();
        }
    }

    let mut has_granted_skill = false;
    let mut granted_skills: Vec<&str> = Vec::new();
    for g in &item.granted_skills {
        if let Some(ref s) = g.0 {
            has_granted_skill = true;
            granted_skills.push(s.as_str());
        }
    }

    let mut pure_exp_mods: Vec<&str> =
        Vec::with_capacity(item.explicit_mods.len() + item.crafted_mods.len());
    let mut frac_mods: Vec<&str> = Vec::with_capacity(item.fractured_mods.len());
    let mut desec_mods: Vec<&str> = Vec::with_capacity(item.desecrated_mods.len());
    let mut imp_mods: Vec<&str> = Vec::with_capacity(item.implicit_mods.len());
    let mut ench_mods: Vec<&str> = Vec::with_capacity(item.enchant_mods.len());
    let mut rune_mods: Vec<&str> = Vec::with_capacity(item.rune_mods.len());

    fn push_simple_mods<'a>(src: &'a [TradeFetchModDto], dst: &mut Vec<&'a str>) {
        for m in src {
            if !m.text.trim().is_empty() {
                dst.push(m.text.as_str());
            }
        }
    }
    push_simple_mods(&item.fractured_mods, &mut frac_mods);
    push_simple_mods(&item.desecrated_mods, &mut desec_mods);
    push_simple_mods(&item.implicit_mods, &mut imp_mods);
    push_simple_mods(&item.enchant_mods, &mut ench_mods);
    push_simple_mods(&item.rune_mods, &mut rune_mods);

    let has_special_mods = !frac_mods.is_empty()
        || !desec_mods.is_empty()
        || item.explicit_mods.iter().any(|m| m.is_object);
    if !has_special_mods {
        for m in &item.explicit_mods {
            if !m.text.trim().is_empty() {
                pure_exp_mods.push(m.text.as_str());
            }
        }
    } else {
        let mut frac_set: BTreeSet<String> = frac_mods
            .iter()
            .map(|m| clean_mod_multiline(m).to_lowercase())
            .collect();
        let mut desec_set: BTreeSet<String> = desec_mods
            .iter()
            .map(|m| clean_mod_multiline(m).to_lowercase())
            .collect();

        for m in &item.explicit_mods {
            if !m.is_object {
                let cl = clean_mod_multiline(&m.text).to_lowercase();
                if !cl.is_empty() && !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    pure_exp_mods.push(m.text.as_str());
                }
            } else {
                let dom = m.domain.as_deref().unwrap_or("");
                let is_fm = m.flags.forgemarked || dom.eq_ignore_ascii_case("forgemarked");
                if is_fm {
                    is_forgemarked = true;
                    n_forgemarked += 1;
                }
                let desc = m.text.trim();
                if desc.is_empty() {
                    continue;
                }
                let cl = clean_mod_multiline(desc).to_lowercase();
                let is_fr = m.flags.fractured || dom.eq_ignore_ascii_case("fractured") || is_fm;
                let is_ds = m.flags.desecrated || dom.eq_ignore_ascii_case("desecrated");
                if is_fr {
                    if frac_set.insert(cl) {
                        frac_mods.push(desc);
                    }
                } else if is_ds {
                    if desec_set.insert(cl) {
                        desec_mods.push(desc);
                    }
                } else if !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    pure_exp_mods.push(desc);
                }
            }
        }
    }
    push_simple_mods(&item.crafted_mods, &mut pure_exp_mods);

    let input = V3Input {
        category,
        base_type,
        rarity: rarity_str,
        is_unique,
        ilvl: item.ilvl.unwrap_or(0),
        req_level,
        req_str,
        req_dex,
        req_int,
        quality,
        catalyst_qual,
        catalyst_type: &catalyst_type,
        jewel_radius,
        runic_ward,
        reload_time,
        sockets,
        jewel_sockets,
        corrupted: item.corrupted,
        double_corrupted: item.double_corrupted || item.double_corrupted_snake,
        sanctified: item.sanctified,
        mirrored: item.duplicated || item.mirrored,
        fractured: item.fractured,
        desecrated: item.desecrated,
        is_forgemarked,
        n_forgemarked,
        has_granted_skill,
        armour,
        evasion,
        prop_es,
        block,
        prop_spirit,
        phys_avg,
        ele_avg,
        chaos_avg,
        aps,
        crit_base,
        pure_exp_mods: &pure_exp_mods,
        frac_mods: &frac_mods,
        desec_mods: &desec_mods,
        imp_mods: &imp_mods,
        ench_mods: &ench_mods,
        rune_mods: &rune_mods,
        granted_skills: &granted_skills,
    };
    evaluate_v3_input_mode(&input, mode)
}
