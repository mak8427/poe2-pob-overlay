use super::ItemFeatures;
use super::extract_clipboard::{
    accumulate_mod_line_clean, affix_cap_for, is_ignored_clean_mod, parse_damage_ranges_avg,
    parse_leading_number,
};
use super::metric_model::normalize_category_key;
use poe2_core::item_text::{clean_mod_line_fast, strip_bracket_markup_fast};
use poe2_core::text::{contains_ascii_ci, starts_with_ascii_ci};
use serde_json::Value;
use std::fmt::Write as _;

impl ItemFeatures {
    /// Extracts normalized features from a GGG Trade2 JSON `item` object using the same stat rules.
    #[allow(dead_code)]
    pub fn from_trade_json(item: &Value, fallback_category: &str) -> Self {
        let base_type = item
            .get("baseType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| item.get("typeLine").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();

        let ilvl = item.get("ilvl").and_then(Value::as_i64).unwrap_or(0);
        let corrupted = item
            .get("corrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || item
                .get("doubleCorrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || item
                .get("double_corrupted")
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
        let sanctified = item
            .get("sanctified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sockets = item
            .get("sockets")
            .and_then(Value::as_array)
            .map_or(0, |arr| {
                arr.iter().filter(|s| !is_jewel_socket_json(s)).count() as i64
            });

        let category = extract_trade_json_category(item, fallback_category);
        let frame_type = item.get("frameType").and_then(Value::as_u64);
        let is_unique = matches!(frame_type, Some(3 | 9))
            || item.get("rarity").and_then(Value::as_str).is_some_and(|r| {
                r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic")
            });

        let mut feat = Self {
            category,
            base_type,
            is_unique,
            ilvl,
            corrupted,
            mirrored,
            sanctified,
            sockets,
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;

        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut bracket_buf = String::new();
        let mut clean_buf = String::new();
        let mut low_buf = String::new();

        if let Some(props) = item.get("properties").and_then(Value::as_array) {
            for prop in props {
                let raw_name = prop
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let clean_name = if raw_name.contains('[') {
                    strip_bracket_markup_fast(raw_name, &mut b_stack, &mut bracket_buf).trim()
                } else {
                    raw_name
                };
                let values = prop.get("values").and_then(Value::as_array);
                let first_val = values
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_array)
                    .and_then(|pair| pair.first())
                    .and_then(Value::as_str)
                    .unwrap_or("");

                if clean_name.eq_ignore_ascii_case("armour") {
                    if let Some(v) = parse_leading_number(first_val) {
                        feat.armour = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("evasion rating")
                    || clean_name.eq_ignore_ascii_case("evasion")
                {
                    if let Some(v) = parse_leading_number(first_val) {
                        feat.evasion = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("energy shield") {
                    if let Some(v) = parse_leading_number(first_val) {
                        prop_es = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("block chance")
                    || clean_name.eq_ignore_ascii_case("chance to block")
                {
                    if let Some(v) = parse_leading_number(first_val) {
                        feat.block = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("spirit") {
                    if let Some(v) = parse_leading_number(first_val) {
                        prop_spirit = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("physical damage") {
                    if let Some(arr) = values {
                        for pair in arr {
                            if let Some(s) = pair
                                .as_array()
                                .and_then(|p| p.first())
                                .and_then(Value::as_str)
                            {
                                phys_avg += parse_damage_ranges_avg(s);
                            }
                        }
                    }
                } else if clean_name.eq_ignore_ascii_case("elemental damage")
                    || clean_name.eq_ignore_ascii_case("fire damage")
                    || clean_name.eq_ignore_ascii_case("cold damage")
                    || clean_name.eq_ignore_ascii_case("lightning damage")
                    || clean_name.eq_ignore_ascii_case("chaos damage")
                {
                    if let Some(arr) = values {
                        for pair in arr {
                            if let Some(s) = pair
                                .as_array()
                                .and_then(|p| p.first())
                                .and_then(Value::as_str)
                            {
                                ele_avg += parse_damage_ranges_avg(s);
                            }
                        }
                    }
                } else if clean_name.eq_ignore_ascii_case("attacks per second")
                    && let Some(v) = parse_leading_number(first_val)
                {
                    aps = v;
                }
            }
        }

        if let Some(reqs) = item.get("requirements").and_then(Value::as_array) {
            for r in reqs {
                let r_name = r.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if r_name.eq_ignore_ascii_case("level") {
                    if let Some(first_val) = r
                        .get("values")
                        .and_then(Value::as_array)
                        .and_then(|v| v.first())
                        .and_then(Value::as_array)
                        .and_then(|p| p.first())
                        .and_then(Value::as_str)
                        && let Some(lv) = parse_leading_number(first_val)
                    {
                        feat.req_lvl = lv.round() as i64;
                    }
                    break;
                }
            }
        }

        // Compute current-quality DPS from raw `properties` first so Trade2 comps match clipboard
        // quality scaling 1:1. Only fall back to GGG's 20%-quality `extended` stats when raw
        // `properties` were omitted (e.g. minimal payloads / synthetic tests).
        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }
        let ext_obj = item.get("extended");
        if let Some(ext) = ext_obj {
            if feat.pdps <= 0.0
                && let Some(v) = ext.get("pdps").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.pdps = v;
            }
            if feat.edps <= 0.0
                && let Some(v) = ext.get("edps").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.edps = v;
            }
            if feat.armour <= 0.0
                && let Some(v) = ext.get("ar").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.armour = v;
            }
            if feat.evasion <= 0.0
                && let Some(v) = ext.get("ev").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.evasion = v;
            }
            if prop_es <= 0.0
                && let Some(v) = ext.get("es").and_then(Value::as_f64)
                && v > 0.0
            {
                prop_es = v;
            }
        }

        let mut explicit_count = 0usize;
        let mut cap_mod_lines: Vec<String> = Vec::new();
        let mut special_explicit_mods: Vec<String> = Vec::new();
        for (key, is_explicit_key) in [
            ("implicitMods", false),
            ("enchantMods", false),
            ("runeMods", false),
            ("fracturedMods", true),
            ("desecratedMods", true),
            ("explicitMods", true),
            ("craftedMods", true),
        ] {
            if let Some(arr) = item.get(key).and_then(Value::as_array) {
                for m in arr {
                    let mod_str = m
                        .as_str()
                        .or_else(|| m.get("description").and_then(Value::as_str))
                        .or_else(|| m.get("text").and_then(Value::as_str));
                    if let Some(line) = mod_str {
                        let cleaned = clean_mod_line_fast(
                            line,
                            &mut b_stack,
                            &mut c_stack,
                            &mut bracket_buf,
                            &mut clean_buf,
                        );
                        if key == "fracturedMods" || key == "desecratedMods" {
                            if !cleaned.is_empty() {
                                special_explicit_mods.push(cleaned.to_string());
                            }
                        } else if key == "explicitMods"
                            && !special_explicit_mods.is_empty()
                            && let Some(pos) = special_explicit_mods
                                .iter()
                                .position(|s| s.eq_ignore_ascii_case(cleaned))
                        {
                            special_explicit_mods.swap_remove(pos);
                            continue;
                        }
                        if contains_ascii_ci(cleaned, "modifier") {
                            let tagged = match key {
                                "runeMods" => format!("{cleaned} (rune)"),
                                "enchantMods" => format!("{cleaned} (enchant)"),
                                "implicitMods" => format!("{cleaned} (implicit)"),
                                _ => cleaned.to_string(),
                            };
                            cap_mod_lines.push(tagged);
                        }
                        if is_ignored_clean_mod(cleaned)
                            || key == "runeMods"
                            || starts_with_ascii_ci(cleaned, "bonded:")
                        {
                            continue;
                        }
                        if is_explicit_key {
                            explicit_count += 1;
                        }
                        accumulate_mod_line_clean(
                            &mut feat,
                            cleaned,
                            &mut mod_spirit,
                            &mut mod_es,
                            &mut low_buf,
                        );
                    }
                }
            }
        }

        feat.es = if prop_es > 0.0 { prop_es } else { mod_es };
        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let rarity_label = match frame_type {
            Some(1) => "Magic",
            Some(2) => "Rare",
            Some(3 | 9) => "Unique",
            _ => item.get("rarity").and_then(Value::as_str).unwrap_or(""),
        };
        let identified = item
            .get("identified")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let affix_cap = if rarity_label.eq_ignore_ascii_case("rare")
            || rarity_label.eq_ignore_ascii_case("magic")
        {
            if cap_mod_lines.is_empty() {
                // Zero-allocation fast path (>99% of Trade2 listings have no affix-cap modifier).
                let is_jewel = feat.category.starts_with("jewel");
                let is_magic = rarity_label.eq_ignore_ascii_case("magic");
                let static_raw = match (is_jewel, is_magic, feat.corrupted) {
                    (true, true, true) => {
                        "Item Class: Jewels\nRarity: Magic\n--------\nCorrupted\n"
                    }
                    (true, true, false) => "Item Class: Jewels\nRarity: Magic\n",
                    (true, false, true) => {
                        "Item Class: Jewels\nRarity: Rare\n--------\nCorrupted\n"
                    }
                    (true, false, false) => "Item Class: Jewels\nRarity: Rare\n",
                    (false, true, true) => "Rarity: Magic\n--------\nCorrupted\n",
                    (false, true, false) => "Rarity: Magic\n",
                    (false, false, true) => "Rarity: Rare\n--------\nCorrupted\n",
                    (false, false, false) => "Rarity: Rare\n",
                };
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, static_raw)
            } else {
                let mut buf = String::with_capacity(64 + cap_mod_lines.len() * 36);
                if feat.category.starts_with("jewel") {
                    buf.push_str("Item Class: Jewels\n");
                }
                let _ = writeln!(buf, "Rarity: {rarity_label}");
                buf.push_str("--------\n");
                for cl in &cap_mod_lines {
                    buf.push_str(cl);
                    buf.push('\n');
                }
                if feat.corrupted {
                    buf.push_str("Corrupted\n");
                }
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, &buf)
            }
        } else {
            0
        };
        if affix_cap > 0 && identified && explicit_count > 0 {
            let ext_prefixes = ext_obj
                .and_then(|e| e.get("prefixes"))
                .and_then(Value::as_u64);
            let ext_suffixes = ext_obj
                .and_then(|e| e.get("suffixes"))
                .and_then(Value::as_u64);
            if let (Some(p), Some(s)) = (ext_prefixes, ext_suffixes) {
                let used = p.saturating_add(s) as usize;
                feat.open_affixes = affix_cap.saturating_sub(used) as f64;
            } else {
                feat.open_affixes = affix_cap.saturating_sub(explicit_count) as f64;
            }
        } else {
            feat.open_affixes = 0.0;
        }

        feat.unidentified = !identified;
        feat.clamp_non_negative();
        if identified {
            feat.v3_pred = crate::model_v3::evaluate_v3_from_trade_json_mode(
                item,
                &feat.category,
                crate::model_v3::V3EvalMode::NatOnly,
            );
        }
        feat
    }

    /// Extracts normalized features directly from a typed [`TradeFetchItemDto`] without building
    /// an untyped `serde_json::Value` DOM, evaluating `model_v3` in fast `NatOnly` mode.
    pub(crate) fn from_trade_item_dto(
        item: &crate::model_v3::TradeFetchItemDto,
        fallback_category: &str,
    ) -> Self {
        let base_type = item
            .base_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(item.type_line.as_deref())
            .unwrap_or("")
            .to_string();

        let ilvl = item.ilvl.unwrap_or(0);
        let corrupted = item.corrupted || item.double_corrupted || item.double_corrupted_snake;
        let mirrored = item.duplicated || item.mirrored;
        let sanctified = item.sanctified;
        let sockets = item
            .sockets
            .iter()
            .filter(|s| !is_jewel_socket_dto(s))
            .count() as i64;

        let category = extract_trade_dto_category(item, fallback_category);
        let frame_type = item.frame_type;
        let is_unique = matches!(frame_type, Some(3 | 9))
            || item.rarity.as_deref().is_some_and(|r| {
                r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic")
            });

        let mut feat = Self {
            category,
            base_type,
            is_unique,
            ilvl,
            corrupted,
            mirrored,
            sanctified,
            sockets,
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;

        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut bracket_buf = String::new();
        let mut clean_buf = String::new();
        let mut low_buf = String::new();

        for req in &item.requirements {
            if req.name.trim().eq_ignore_ascii_case("level") {
                if let Some(first_val) = req.values.first().map(|v| v.0.as_str())
                    && let Some(lv) = parse_leading_number(first_val)
                {
                    feat.req_lvl = lv.round() as i64;
                }
                break;
            }
        }

        for prop in &item.properties {
            let raw_name = prop.name.trim();
            let clean_name = if raw_name.contains('[') {
                strip_bracket_markup_fast(raw_name, &mut b_stack, &mut bracket_buf).trim()
            } else {
                raw_name
            };
            let first_val = prop.values.first().map(|v| v.0.as_str()).unwrap_or("");

            if clean_name.eq_ignore_ascii_case("armour") {
                if let Some(v) = parse_leading_number(first_val) {
                    feat.armour = v;
                }
            } else if clean_name.eq_ignore_ascii_case("evasion rating")
                || clean_name.eq_ignore_ascii_case("evasion")
            {
                if let Some(v) = parse_leading_number(first_val) {
                    feat.evasion = v;
                }
            } else if clean_name.eq_ignore_ascii_case("energy shield") {
                if let Some(v) = parse_leading_number(first_val) {
                    prop_es = v;
                }
            } else if clean_name.eq_ignore_ascii_case("block chance")
                || clean_name.eq_ignore_ascii_case("chance to block")
            {
                if let Some(v) = parse_leading_number(first_val) {
                    feat.block = v;
                }
            } else if clean_name.eq_ignore_ascii_case("spirit") {
                if let Some(v) = parse_leading_number(first_val) {
                    prop_spirit = v;
                }
            } else if clean_name.eq_ignore_ascii_case("physical damage") {
                for pv in &prop.values {
                    if !pv.0.is_empty() {
                        phys_avg += parse_damage_ranges_avg(&pv.0);
                    }
                }
            } else if clean_name.eq_ignore_ascii_case("elemental damage")
                || clean_name.eq_ignore_ascii_case("fire damage")
                || clean_name.eq_ignore_ascii_case("cold damage")
                || clean_name.eq_ignore_ascii_case("lightning damage")
                || clean_name.eq_ignore_ascii_case("chaos damage")
            {
                for pv in &prop.values {
                    if !pv.0.is_empty() {
                        ele_avg += parse_damage_ranges_avg(&pv.0);
                    }
                }
            } else if clean_name.eq_ignore_ascii_case("attacks per second")
                && let Some(v) = parse_leading_number(first_val)
            {
                aps = v;
            }
        }

        // Compute current-quality DPS from raw `properties` first so Trade2 DTO comps match
        // clipboard scaling 1:1; fall back to 20%-quality `extended` only when raw props absent.
        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }
        if let Some(ref ext) = item.extended {
            if feat.pdps <= 0.0
                && let Some(v) = ext.pdps
                && v > 0.0
            {
                feat.pdps = v;
            }
            if feat.edps <= 0.0
                && let Some(v) = ext.edps
                && v > 0.0
            {
                feat.edps = v;
            }
            if feat.armour <= 0.0
                && let Some(v) = ext.ar
                && v > 0.0
            {
                feat.armour = v;
            }
            if feat.evasion <= 0.0
                && let Some(v) = ext.ev
                && v > 0.0
            {
                feat.evasion = v;
            }
            if prop_es <= 0.0
                && let Some(v) = ext.es
                && v > 0.0
            {
                prop_es = v;
            }
        }

        let mut explicit_count = 0usize;
        let mut cap_mod_lines: Vec<String> = Vec::new();
        let mut special_explicit_mods: Vec<String> = Vec::new();
        for (tag_kind, is_explicit_key, mods) in [
            ("implicit", false, item.implicit_mods.as_slice()),
            ("enchant", false, item.enchant_mods.as_slice()),
            ("rune", false, item.rune_mods.as_slice()),
            ("fractured", true, item.fractured_mods.as_slice()),
            ("desecrated", true, item.desecrated_mods.as_slice()),
            ("explicit", true, item.explicit_mods.as_slice()),
            ("crafted", true, item.crafted_mods.as_slice()),
        ] {
            for m in mods {
                let line = m.text.as_str();
                if line.is_empty() {
                    continue;
                }
                let cleaned = clean_mod_line_fast(
                    line,
                    &mut b_stack,
                    &mut c_stack,
                    &mut bracket_buf,
                    &mut clean_buf,
                );
                if tag_kind == "fractured" || tag_kind == "desecrated" {
                    if !cleaned.is_empty() {
                        special_explicit_mods.push(cleaned.to_string());
                    }
                } else if tag_kind == "explicit"
                    && !special_explicit_mods.is_empty()
                    && let Some(pos) = special_explicit_mods
                        .iter()
                        .position(|s| s.eq_ignore_ascii_case(cleaned))
                {
                    special_explicit_mods.swap_remove(pos);
                    continue;
                }
                if contains_ascii_ci(cleaned, "modifier") {
                    let tagged = match tag_kind {
                        "rune" => format!("{cleaned} (rune)"),
                        "enchant" => format!("{cleaned} (enchant)"),
                        "implicit" => format!("{cleaned} (implicit)"),
                        _ => cleaned.to_string(),
                    };
                    cap_mod_lines.push(tagged);
                }
                if is_ignored_clean_mod(cleaned)
                    || tag_kind == "rune"
                    || starts_with_ascii_ci(cleaned, "bonded:")
                {
                    continue;
                }
                if is_explicit_key {
                    explicit_count += 1;
                }
                accumulate_mod_line_clean(
                    &mut feat,
                    cleaned,
                    &mut mod_spirit,
                    &mut mod_es,
                    &mut low_buf,
                );
            }
        }

        feat.es = if prop_es > 0.0 { prop_es } else { mod_es };
        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let rarity_label = match frame_type {
            Some(1) => "Magic",
            Some(2) => "Rare",
            Some(3 | 9) => "Unique",
            _ => item.rarity.as_deref().unwrap_or(""),
        };
        let identified = item.identified.unwrap_or(true);
        let affix_cap = if rarity_label.eq_ignore_ascii_case("rare")
            || rarity_label.eq_ignore_ascii_case("magic")
        {
            if cap_mod_lines.is_empty() {
                let is_jewel = feat.category.starts_with("jewel");
                let is_magic = rarity_label.eq_ignore_ascii_case("magic");
                let static_raw = match (is_jewel, is_magic, feat.corrupted) {
                    (true, true, true) => {
                        "Item Class: Jewels\nRarity: Magic\n--------\nCorrupted\n"
                    }
                    (true, true, false) => "Item Class: Jewels\nRarity: Magic\n",
                    (true, false, true) => {
                        "Item Class: Jewels\nRarity: Rare\n--------\nCorrupted\n"
                    }
                    (true, false, false) => "Item Class: Jewels\nRarity: Rare\n",
                    (false, true, true) => "Rarity: Magic\n--------\nCorrupted\n",
                    (false, true, false) => "Rarity: Magic\n",
                    (false, false, true) => "Rarity: Rare\n--------\nCorrupted\n",
                    (false, false, false) => "Rarity: Rare\n",
                };
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, static_raw)
            } else {
                let mut buf = String::with_capacity(64 + cap_mod_lines.len() * 36);
                if feat.category.starts_with("jewel") {
                    buf.push_str("Item Class: Jewels\n");
                }
                let _ = writeln!(buf, "Rarity: {rarity_label}");
                buf.push_str("--------\n");
                for cl in &cap_mod_lines {
                    buf.push_str(cl);
                    buf.push('\n');
                }
                if feat.corrupted {
                    buf.push_str("Corrupted\n");
                }
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, &buf)
            }
        } else {
            0
        };
        if affix_cap > 0 && identified && explicit_count > 0 {
            let ext_prefixes = item.extended.as_ref().and_then(|e| e.prefixes);
            let ext_suffixes = item.extended.as_ref().and_then(|e| e.suffixes);
            if let (Some(p), Some(s)) = (ext_prefixes, ext_suffixes) {
                let used = p.saturating_add(s) as usize;
                feat.open_affixes = affix_cap.saturating_sub(used) as f64;
            } else {
                feat.open_affixes = affix_cap.saturating_sub(explicit_count) as f64;
            }
        } else {
            feat.open_affixes = 0.0;
        }

        feat.unidentified = !identified;
        feat.clamp_non_negative();
        if identified {
            feat.v3_pred = crate::model_v3::evaluate_v3_from_trade_item_dto(
                item,
                &feat.category,
                crate::model_v3::V3EvalMode::NatOnly,
            );
        }
        feat
    }
}

fn extract_trade_json_category(item: &Value, fallback_category: &str) -> String {
    let mut item_cat_fallback: Option<String> = None;
    if let Some(cat_val) = item.get("category") {
        if let Some(cat_str) = cat_val.as_str()
            && !cat_str.trim().is_empty()
        {
            let norm = normalize_category_key(cat_str);
            if norm.contains('.') {
                return norm;
            }
            item_cat_fallback = Some(norm);
        } else if let Some(cat_obj) = cat_val.as_object()
            && let Some((k, v)) = cat_obj.iter().next()
            && !k.trim().is_empty()
        {
            let k_norm = crate::model_v3::normalize_trade_cat_root(k);
            let sub = v
                .as_array()
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .or_else(|| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(s) = sub {
                return normalize_category_key(&format!("{k_norm}.{s}"));
            }
            item_cat_fallback = Some(normalize_category_key(k_norm));
        }
    }
    if let Some(ext) = item.get("extended")
        && let Some(ext_cat) = ext.get("category").and_then(Value::as_str)
        && !ext_cat.is_empty()
    {
        if let Some(sub) = ext
            .get("subcategories")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            && !sub.is_empty()
        {
            let ec = ext_cat.trim();
            let sc = sub.trim();
            if ec.eq_ignore_ascii_case("weapon") && sc.eq_ignore_ascii_case("quarterstaff") {
                return "weapon.warstaff".to_string();
            }
            let mut out = String::with_capacity(ec.len() + 1 + sc.len());
            if ec.is_ascii() && sc.is_ascii() {
                out.push_str(ec);
                out.push('.');
                out.push_str(sc);
                out.make_ascii_lowercase();
                return out;
            }
            for ch in ec.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            out.push('.');
            for ch in sc.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            return out;
        }
        return normalize_category_key(ext_cat);
    }
    let fb = normalize_category_key(fallback_category);
    if let Some(cat_only) = item_cat_fallback {
        if fb.starts_with(&cat_only) && fb.as_bytes().get(cat_only.len()) == Some(&b'.') {
            return fb;
        }
        return cat_only;
    }
    fb
}

#[allow(dead_code)]
fn is_jewel_socket_json(sock: &Value) -> bool {
    let is_jewel_type = sock.get("type").and_then(Value::as_str).is_some_and(|t| {
        let trimmed = t.trim();
        trimmed.eq_ignore_ascii_case("jewel") || trimmed.eq_ignore_ascii_case("j")
    });
    let is_jewel_attr = sock
        .get("attr")
        .and_then(Value::as_str)
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("J"));
    let is_jewel_colour = sock
        .get("sColour")
        .and_then(Value::as_str)
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("J"));
    is_jewel_type || is_jewel_attr || is_jewel_colour
}

fn is_jewel_socket_dto(sock: &crate::model_v3::TradeFetchSocketDto) -> bool {
    let is_jewel_type = sock.sock_type.as_deref().is_some_and(|t| {
        t.trim().eq_ignore_ascii_case("jewel") || t.trim().eq_ignore_ascii_case("j")
    });
    let is_jewel_attr = sock
        .attr
        .as_deref()
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("J"));
    let is_jewel_colour = sock
        .s_colour
        .as_deref()
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("J"));
    is_jewel_type || is_jewel_attr || is_jewel_colour
}

fn extract_trade_dto_category(
    item: &crate::model_v3::TradeFetchItemDto,
    fallback_category: &str,
) -> String {
    let mut item_cat_fallback: Option<String> = None;
    if let Some(ref cat_str) = item.category
        && !cat_str.trim().is_empty()
    {
        let norm = normalize_category_key(cat_str);
        if norm.contains('.') {
            return norm;
        }
        item_cat_fallback = Some(norm);
    }
    if let Some(ref ext) = item.extended
        && let Some(ref ext_cat) = ext.category
        && !ext_cat.is_empty()
    {
        if let Some(sub) = ext.subcategories.first()
            && !sub.is_empty()
        {
            let ec = ext_cat.trim();
            let sc = sub.trim();
            if ec.eq_ignore_ascii_case("weapon") && sc.eq_ignore_ascii_case("quarterstaff") {
                return "weapon.warstaff".to_string();
            }
            let mut out = String::with_capacity(ec.len() + 1 + sc.len());
            if ec.is_ascii() && sc.is_ascii() {
                out.push_str(ec);
                out.push('.');
                out.push_str(sc);
                out.make_ascii_lowercase();
                return out;
            }
            for ch in ec.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            out.push('.');
            for ch in sc.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            return out;
        }
        return normalize_category_key(ext_cat);
    }
    let fb = normalize_category_key(fallback_category);
    if let Some(cat_only) = item_cat_fallback {
        if fb.starts_with(&cat_only) && fb.as_bytes().get(cat_only.len()) == Some(&b'.') {
            return fb;
        }
        return cat_only;
    }
    fb
}
