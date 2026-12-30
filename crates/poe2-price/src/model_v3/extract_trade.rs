//! GGG Trade2 JSON & typed streaming DTO extractors (`evaluate_v3_from_trade_json*` and
//! `evaluate_v3_from_trade_item_dto`).

use std::collections::BTreeSet;

use poe2_core::item_text::{
    clean_mod_multiline, first_signed_num, parse_range_avg,
    strip_bracket_markup as strip_poe2_brackets,
};
use poe2_core::text::contains_ascii_ci;
use serde_json::Value;

use super::features_pass1::{V3Input, canonical_cat_id, parse_catalyst_key};
use super::features_pass2::evaluate_v3_input_mode;
use super::trade_dto::{TradeFetchItemDto, TradeFetchModDto};
use super::v5_blocks::{V5ExtraRaw, apply_flask_charm_prop_nums};
use super::{V3EvalMode, V3Prediction};

/// Parses a GGG Trade2 JSON `item` object into a borrowed `V3Input` (using ONLY clipboard-visible
/// fields, never `extended`!) and evaluates `model_v3` in full mode.
#[cfg(test)]
pub(super) fn evaluate_v3_from_trade_json(item: &Value, category: &str) -> Option<V3Prediction> {
    evaluate_v3_from_trade_json_mode(item, category, V3EvalMode::Full)
}

#[derive(Default)]
struct ParsedTradeReqs {
    req_level: i64,
    req_str: i64,
    req_dex: i64,
    req_int: i64,
}

#[derive(Default)]
struct ParsedTradeProps {
    quality: f64,
    catalyst_qual: f64,
    catalyst_type: String,
    jewel_radius: f64,
    runic_ward: f64,
    reload_time: f64,
    armour: f64,
    evasion: f64,
    prop_es: f64,
    block: f64,
    prop_spirit: f64,
    phys_avg: f64,
    ele_avg: f64,
    chaos_avg: f64,
    aps: f64,
    crit_base: f64,
    v5_extra: V5ExtraRaw,
}

struct ParsedTradeMods<'a> {
    pure_exp_mods: Vec<&'a str>,
    frac_mods: Vec<&'a str>,
    desec_mods: Vec<&'a str>,
    imp_mods: Vec<&'a str>,
    ench_mods: Vec<&'a str>,
    rune_mods: Vec<&'a str>,
    is_forgemarked: bool,
    n_forgemarked: usize,
}

#[inline]
fn resolve_trade_rarity(frame_type: Option<u64>, rarity_field: Option<&str>) -> (&str, bool) {
    let rarity_str = match frame_type {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3 | 9) => "Unique",
        _ => rarity_field.unwrap_or("Rare"),
    };
    let is_unique = matches!(frame_type, Some(3 | 9))
        || rarity_str.eq_ignore_ascii_case("unique")
        || rarity_str.eq_ignore_ascii_case("relic");
    (rarity_str, is_unique)
}

#[inline]
fn apply_trade_req(reqs: &mut ParsedTradeReqs, raw_name: &str, first_val: &str) {
    let rn = strip_poe2_brackets(raw_name);
    let rnl = rn.trim();
    let Some(v) = first_signed_num(first_val) else {
        return;
    };
    let iv = v.abs().round() as i64;
    if rnl.eq_ignore_ascii_case("level") {
        reqs.req_level = iv;
    } else if rnl.eq_ignore_ascii_case("str") || rnl.eq_ignore_ascii_case("strength") {
        reqs.req_str = iv;
    } else if rnl.eq_ignore_ascii_case("dex") || rnl.eq_ignore_ascii_case("dexterity") {
        reqs.req_dex = iv;
    } else if rnl.eq_ignore_ascii_case("int") || rnl.eq_ignore_ascii_case("intelligence") {
        reqs.req_int = iv;
    }
}

#[inline]
fn apply_trade_scalar_prop(
    props: &mut ParsedTradeProps,
    pn: &str,
    pnl: &str,
    first_v: &str,
) -> bool {
    if pnl == "quality" {
        if let Some(v) = first_signed_num(first_v) {
            props.quality = props.quality.max(v.abs());
        }
    } else if let Some(cat_k) = parse_catalyst_key(pn) {
        if let Some(v) = first_signed_num(first_v) {
            props.catalyst_qual = props.catalyst_qual.max(v.abs());
            props.quality = props.quality.max(v.abs());
            props.catalyst_type = cat_k;
        }
    } else if pnl == "radius" {
        let rl = first_v.trim().to_ascii_lowercase();
        if rl.contains("large") {
            props.jewel_radius = 3.0;
        } else if rl.contains("medium") {
            props.jewel_radius = 2.0;
        } else if rl.contains("small") {
            props.jewel_radius = 1.0;
        }
    } else if pnl.contains("ward") {
        if let Some(v) = first_signed_num(first_v) {
            props.runic_ward = props.runic_ward.max(v.abs());
        }
    } else if pnl == "reload time" {
        if let Some(v) = first_signed_num(first_v) {
            props.reload_time = props.reload_time.max(v.abs());
        }
    } else if pnl == "armour" {
        if let Some(v) = first_signed_num(first_v) {
            props.armour = v.abs();
        }
    } else if pnl == "evasion rating" || pnl == "evasion" {
        if let Some(v) = first_signed_num(first_v) {
            props.evasion = v.abs();
        }
    } else if pnl == "energy shield" {
        if let Some(v) = first_signed_num(first_v) {
            props.prop_es = v.abs();
        }
    } else if pnl == "block chance" || pnl == "chance to block" {
        if let Some(v) = first_signed_num(first_v) {
            props.block = v.abs();
        }
    } else if pnl == "spirit" {
        if let Some(v) = first_signed_num(first_v) {
            props.prop_spirit = v.abs();
        }
    } else if pnl == "attacks per second" {
        if let Some(v) = first_signed_num(first_v) {
            props.aps = v.abs();
        }
    } else if pnl == "critical hit chance" || pnl == "critical strike chance" {
        if let Some(v) = first_signed_num(first_v) {
            props.crit_base = v.abs();
        }
    } else {
        return false;
    }
    true
}

#[inline]
fn apply_trade_damage_prop<'a>(
    props: &mut ParsedTradeProps,
    pnl: &str,
    values: impl Iterator<Item = &'a str>,
) {
    if pnl == "physical damage" {
        for s in values {
            props.phys_avg += parse_range_avg(s);
        }
    } else if pnl == "elemental damage"
        || pnl == "fire damage"
        || pnl == "cold damage"
        || pnl == "lightning damage"
    {
        for s in values {
            props.ele_avg += parse_range_avg(s);
        }
    } else if pnl == "chaos damage" {
        for s in values {
            props.chaos_avg += parse_range_avg(s);
        }
    }
}

fn parse_json_sockets(item: &Value) -> (i64, i64) {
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
    (sockets, jewel_sockets)
}

fn parse_json_requirements(item: &Value) -> ParsedTradeReqs {
    let mut reqs = ParsedTradeReqs::default();
    if let Some(arr) = item.get("requirements").and_then(Value::as_array) {
        for rq in arr {
            let raw_name = rq.get("name").and_then(Value::as_str).unwrap_or("");
            let fv = rq
                .get("values")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            apply_trade_req(&mut reqs, raw_name, fv);
        }
    }
    reqs
}

fn parse_json_properties(item: &Value) -> ParsedTradeProps {
    let mut props = ParsedTradeProps::default();
    if let Some(arr) = item.get("properties").and_then(Value::as_array) {
        for prop in arr {
            let pn = strip_poe2_brackets(prop.get("name").and_then(Value::as_str).unwrap_or(""));
            let pnl = pn.trim().to_ascii_lowercase();
            let vals = prop.get("values").and_then(Value::as_array);
            let first_v = vals
                .and_then(|a| a.first())
                .and_then(|v| v.as_array().and_then(|p| p.first()).or(Some(v)))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !apply_trade_scalar_prop(&mut props, &pn, &pnl, first_v)
                && let Some(val_arr) = vals
            {
                let mut n0 = None;
                let mut n1 = None;
                for pair in val_arr {
                    let s = pair
                        .as_array()
                        .and_then(|p| p.first())
                        .or(Some(pair))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(num) = first_signed_num(s) {
                        if n0.is_none() {
                            n0 = Some(num);
                        } else if n1.is_none() {
                            n1 = Some(num);
                        }
                    }
                }
                if n0.is_none_or(|v0| {
                    !apply_flask_charm_prop_nums(&pnl, v0, n1, &mut props.v5_extra)
                }) {
                    let strs = val_arr.iter().filter_map(|pair| {
                        pair.as_array()
                            .and_then(|p| p.first())
                            .and_then(Value::as_str)
                    });
                    apply_trade_damage_prop(&mut props, &pnl, strs);
                }
            }
        }
    }
    props
}

fn parse_json_granted_skills(item: &Value) -> (bool, Vec<&str>) {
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
    (has_granted_skill, granted_skills)
}

fn push_json_simple_mods<'a>(item: &'a Value, key: &str, dst: &mut Vec<&'a str>) {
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

fn parse_json_mods(item: &Value, is_forgemarked_init: bool) -> ParsedTradeMods<'_> {
    let mut pure_exp_mods: Vec<&str> = Vec::with_capacity(8);
    let mut frac_mods: Vec<&str> = Vec::new();
    let mut desec_mods: Vec<&str> = Vec::new();
    let mut imp_mods: Vec<&str> = Vec::new();
    let mut ench_mods: Vec<&str> = Vec::new();
    let mut rune_mods: Vec<&str> = Vec::new();
    let mut is_forgemarked = is_forgemarked_init;
    let mut n_forgemarked = 0usize;

    push_json_simple_mods(item, "fracturedMods", &mut frac_mods);
    push_json_simple_mods(item, "desecratedMods", &mut desec_mods);
    push_json_simple_mods(item, "implicitMods", &mut imp_mods);
    push_json_simple_mods(item, "enchantMods", &mut ench_mods);
    push_json_simple_mods(item, "runeMods", &mut rune_mods);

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
    push_json_simple_mods(item, "craftedMods", &mut pure_exp_mods);

    ParsedTradeMods {
        pure_exp_mods,
        frac_mods,
        desec_mods,
        imp_mods,
        ench_mods,
        rune_mods,
        is_forgemarked,
        n_forgemarked,
    }
}

/// Parses a GGG Trade2 JSON `item` object and evaluates `model_v3` with the requested [`V3EvalMode`].
pub(crate) fn evaluate_v3_from_trade_json_mode(
    item: &Value,
    category: &str,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    let frame_type = item.get("frameType").and_then(Value::as_u64);
    let (rarity_str, is_unique) =
        resolve_trade_rarity(frame_type, item.get("rarity").and_then(Value::as_str));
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
    let bool_flag = |k: &str| item.get(k).and_then(Value::as_bool).unwrap_or(false);

    let (sockets, jewel_sockets) = parse_json_sockets(item);
    let reqs = parse_json_requirements(item);
    let mut props = parse_json_properties(item);
    let name_str = item.get("name").and_then(Value::as_str).unwrap_or("");
    let type_line = item.get("typeLine").and_then(Value::as_str).unwrap_or("");
    props.v5_extra.is_exceptional = bool_flag("is_exceptional")
        || bool_flag("isExceptional")
        || contains_ascii_ci(base_type, "exceptional ")
        || contains_ascii_ci(name_str, "exceptional ")
        || contains_ascii_ci(type_line, "exceptional ");
    let (has_granted_skill, granted_skills) = parse_json_granted_skills(item);
    let mods = parse_json_mods(
        item,
        bool_flag("is_forgemarked") || bool_flag("forgemarked"),
    );

    let input = V3Input {
        category,
        base_type,
        rarity: rarity_str,
        is_unique,
        ilvl: item.get("ilvl").and_then(Value::as_i64).unwrap_or(0),
        req_level: reqs.req_level,
        req_str: reqs.req_str,
        req_dex: reqs.req_dex,
        req_int: reqs.req_int,
        quality: props.quality,
        catalyst_qual: props.catalyst_qual,
        catalyst_type: &props.catalyst_type,
        jewel_radius: props.jewel_radius,
        runic_ward: props.runic_ward,
        reload_time: props.reload_time,
        sockets,
        jewel_sockets,
        corrupted: bool_flag("corrupted"),
        double_corrupted: bool_flag("doubleCorrupted") || bool_flag("double_corrupted"),
        sanctified: bool_flag("sanctified"),
        mirrored: bool_flag("duplicated") || bool_flag("mirrored"),
        fractured: bool_flag("fractured"),
        desecrated: bool_flag("desecrated"),
        is_forgemarked: mods.is_forgemarked,
        n_forgemarked: mods.n_forgemarked,
        has_granted_skill,
        armour: props.armour,
        evasion: props.evasion,
        prop_es: props.prop_es,
        block: props.block,
        prop_spirit: props.prop_spirit,
        phys_avg: props.phys_avg,
        ele_avg: props.ele_avg,
        chaos_avg: props.chaos_avg,
        aps: props.aps,
        crit_base: props.crit_base,
        v5_extra: props.v5_extra,
        pure_exp_mods: &mods.pure_exp_mods,
        frac_mods: &mods.frac_mods,
        desec_mods: &mods.desec_mods,
        imp_mods: &mods.imp_mods,
        ench_mods: &mods.ench_mods,
        rune_mods: &mods.rune_mods,
        granted_skills: &granted_skills,
    };
    evaluate_v3_input_mode(&input, mode)
}

fn parse_dto_sockets(item: &TradeFetchItemDto) -> (i64, i64) {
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
    (sockets, jewel_sockets)
}

fn parse_dto_requirements(item: &TradeFetchItemDto) -> ParsedTradeReqs {
    let mut reqs = ParsedTradeReqs::default();
    for rq in &item.requirements {
        let fv = rq.values.first().map(|v| v.0.as_str()).unwrap_or("");
        apply_trade_req(&mut reqs, &rq.name, fv);
    }
    reqs
}

fn parse_dto_properties(item: &TradeFetchItemDto) -> ParsedTradeProps {
    let mut props = ParsedTradeProps::default();
    for prop in &item.properties {
        let pn = strip_poe2_brackets(&prop.name);
        let pnl = pn.trim().to_ascii_lowercase();
        let first_v = prop.values.first().map(|v| v.0.as_str()).unwrap_or("");
        if !apply_trade_scalar_prop(&mut props, &pn, &pnl, first_v) {
            let mut n0 = None;
            let mut n1 = None;
            for pv in &prop.values {
                if let Some(num) = first_signed_num(pv.0.as_str()) {
                    if n0.is_none() {
                        n0 = Some(num);
                    } else if n1.is_none() {
                        n1 = Some(num);
                    }
                }
            }
            if n0.is_none_or(|v0| !apply_flask_charm_prop_nums(&pnl, v0, n1, &mut props.v5_extra)) {
                let strs = prop
                    .values
                    .iter()
                    .map(|pv| pv.0.as_str())
                    .filter(|s| !s.is_empty());
                apply_trade_damage_prop(&mut props, &pnl, strs);
            }
        }
    }
    props
}

fn parse_dto_granted_skills(item: &TradeFetchItemDto) -> (bool, Vec<&str>) {
    let mut has_granted_skill = false;
    let mut granted_skills: Vec<&str> = Vec::new();
    for g in &item.granted_skills {
        if let Some(ref s) = g.0 {
            has_granted_skill = true;
            granted_skills.push(s.as_str());
        }
    }
    (has_granted_skill, granted_skills)
}

fn push_dto_simple_mods<'a>(src: &'a [TradeFetchModDto], dst: &mut Vec<&'a str>) {
    for m in src {
        if !m.text.trim().is_empty() {
            dst.push(m.text.as_str());
        }
    }
}

fn parse_dto_mods(item: &TradeFetchItemDto, is_forgemarked_init: bool) -> ParsedTradeMods<'_> {
    let mut pure_exp_mods: Vec<&str> =
        Vec::with_capacity(item.explicit_mods.len() + item.crafted_mods.len());
    let mut frac_mods: Vec<&str> = Vec::with_capacity(item.fractured_mods.len());
    let mut desec_mods: Vec<&str> = Vec::with_capacity(item.desecrated_mods.len());
    let mut imp_mods: Vec<&str> = Vec::with_capacity(item.implicit_mods.len());
    let mut ench_mods: Vec<&str> = Vec::with_capacity(item.enchant_mods.len());
    let mut rune_mods: Vec<&str> = Vec::with_capacity(item.rune_mods.len());
    let mut is_forgemarked = is_forgemarked_init;
    let mut n_forgemarked = 0usize;

    push_dto_simple_mods(&item.fractured_mods, &mut frac_mods);
    push_dto_simple_mods(&item.desecrated_mods, &mut desec_mods);
    push_dto_simple_mods(&item.implicit_mods, &mut imp_mods);
    push_dto_simple_mods(&item.enchant_mods, &mut ench_mods);
    push_dto_simple_mods(&item.rune_mods, &mut rune_mods);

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
    push_dto_simple_mods(&item.crafted_mods, &mut pure_exp_mods);

    ParsedTradeMods {
        pure_exp_mods,
        frac_mods,
        desec_mods,
        imp_mods,
        ench_mods,
        rune_mods,
        is_forgemarked,
        n_forgemarked,
    }
}

/// Evaluates `model_v3` directly from a typed [`TradeFetchItemDto`] (using ONLY clipboard-visible
/// fields, never `extended`!), avoiding both `serde_json::Value` DOM and mod `String` clones.
pub(crate) fn evaluate_v3_from_trade_item_dto(
    item: &TradeFetchItemDto,
    category: &str,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    let (rarity_str, is_unique) = resolve_trade_rarity(item.frame_type, item.rarity.as_deref());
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

    let (sockets, jewel_sockets) = parse_dto_sockets(item);
    let reqs = parse_dto_requirements(item);
    let mut props = parse_dto_properties(item);
    props.v5_extra.is_exceptional = item.is_exceptional
        || item.is_exceptional_camel
        || contains_ascii_ci(base_type, "exceptional ")
        || item
            .name
            .as_deref()
            .is_some_and(|n| contains_ascii_ci(n, "exceptional "))
        || item
            .type_line
            .as_deref()
            .is_some_and(|t| contains_ascii_ci(t, "exceptional "));
    let (has_granted_skill, granted_skills) = parse_dto_granted_skills(item);
    let mods = parse_dto_mods(item, item.is_forgemarked || item.forgemarked);

    let input = V3Input {
        category,
        base_type,
        rarity: rarity_str,
        is_unique,
        ilvl: item.ilvl.unwrap_or(0),
        req_level: reqs.req_level,
        req_str: reqs.req_str,
        req_dex: reqs.req_dex,
        req_int: reqs.req_int,
        quality: props.quality,
        catalyst_qual: props.catalyst_qual,
        catalyst_type: &props.catalyst_type,
        jewel_radius: props.jewel_radius,
        runic_ward: props.runic_ward,
        reload_time: props.reload_time,
        sockets,
        jewel_sockets,
        corrupted: item.corrupted,
        double_corrupted: item.double_corrupted || item.double_corrupted_snake,
        sanctified: item.sanctified,
        mirrored: item.duplicated || item.mirrored,
        fractured: item.fractured,
        desecrated: item.desecrated,
        is_forgemarked: mods.is_forgemarked,
        n_forgemarked: mods.n_forgemarked,
        has_granted_skill,
        armour: props.armour,
        evasion: props.evasion,
        prop_es: props.prop_es,
        block: props.block,
        prop_spirit: props.prop_spirit,
        phys_avg: props.phys_avg,
        ele_avg: props.ele_avg,
        chaos_avg: props.chaos_avg,
        aps: props.aps,
        crit_base: props.crit_base,
        v5_extra: props.v5_extra,
        pure_exp_mods: &mods.pure_exp_mods,
        frac_mods: &mods.frac_mods,
        desec_mods: &mods.desec_mods,
        imp_mods: &mods.imp_mods,
        ench_mods: &mods.ench_mods,
        rune_mods: &mods.rune_mods,
        granted_skills: &granted_skills,
    };
    evaluate_v3_input_mode(&input, mode)
}
