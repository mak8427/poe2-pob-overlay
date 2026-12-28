use super::affix_humanize::{
    classify_skill_level_tag, has_word, humanize_pob_mod_lower_stack, merge_ring_affixes,
    push_unique_affix,
};
use super::maxroll::{humanize_maxroll_stat_keys, maxroll_stat_value_non_positive, prop_positive};
use super::{
    HttpClientError, ParsedGuide, ParsedGuideSkillGroup, ParsedGuideStage, read_local_guide_file,
};
use poe2_core::text::{contains_ascii_ci, lowercase_into};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct TreeJsonNodeDto {
    #[serde(default)]
    skill: Option<i64>,
    #[serde(default, rename = "stringId")]
    string_id: Option<String>,
}

#[derive(Deserialize)]
struct TreeJsonDto {
    #[serde(default)]
    nodes: HashMap<String, TreeJsonNodeDto>,
}

pub(super) fn load_pob_tree_string_ids_from_dir(tree_root: &Path) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(tree_root) else {
        return map;
    };

    let mut best: Option<((u32, u32, u32), String, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let tree_json = path.join("tree.json");
        if !tree_json.is_file() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        let mut parts = dir_name.split(['_', '.']);
        let maj = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let min = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let ver = (maj, min, patch);
        if best
            .as_ref()
            .is_none_or(|(bv, bn, _)| (ver, dir_name.as_str()) > (*bv, bn.as_str()))
        {
            best = Some((ver, dir_name, tree_json));
        }
    }

    let Some((_, _, tree_json)) = best else {
        return map;
    };
    let Ok(raw) = fs::read_to_string(&tree_json) else {
        return map;
    };
    let Ok(parsed) = serde_json::from_str::<TreeJsonDto>(&raw) else {
        return map;
    };
    map.reserve(parsed.nodes.len());
    for (k, node) in parsed.nodes {
        if let Some(sid) = node.string_id {
            let skill_id = node.skill.or_else(|| k.parse::<i64>().ok());
            if let Some(id) = skill_id {
                map.insert(sid.to_ascii_lowercase(), id);
            }
        }
    }
    map
}

fn pob_tree_string_ids() -> HashMap<String, i64> {
    let cfg = poe2_core::config::AppConfig::try_load()
        .map(|(c, _)| c)
        .unwrap_or_default();
    let tree_root = cfg.resolve_pob_dir().join("TreeData");
    load_pob_tree_string_ids_from_dir(&tree_root)
}

pub(super) fn normalize_poe2_build_slot(slot: &str) -> Option<&'static str> {
    let norm = match slot {
        "Helm" | "Helm1" | "Helmet" => "Helmet",
        "BodyArmour" | "BodyArmour1" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" | "Weapon2" => "Weapon 1",
        "Weapon 2" | "Offhand" | "Offhand1" | "Offhand2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring3" | "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Amulet" | "Amulet1" => "Amulet",
        "Belt" | "Belt1" => "Belt",
        "Gloves" | "Gloves1" => "Gloves",
        "Boots" | "Boots1" => "Boots",
        s if s.starts_with("Jewel") => "Jewel",
        _ => return None,
    };
    Some(norm)
}

pub(super) fn strip_numbered_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < bytes.len() && matches!(bytes[i], b'.' | b')' | b':') {
        return trimmed[i + 1..].trim();
    }
    // Strip markdown bullet `- ` ONLY when followed by whitespace so negative mods like
    // `-15% to Fire Resistance` keep their leading minus sign and are caught as downsides!
    if let Some(rest) = trimmed.strip_prefix('-') {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim();
        }
        return trimmed;
    }
    trimmed.trim_start_matches(['*', '•']).trim()
}

fn humanize_shorthand_affix(clean_lower: &str, out: &mut Vec<&'static str>) {
    let push_once = |out: &mut Vec<&'static str>, tag: &'static str| {
        if !out.contains(&tag) {
            out.push(tag);
        }
    };
    if has_word(clean_lower, "hp")
        || clean_lower.contains("flat life")
        || (has_word(clean_lower, "life")
            && !clean_lower.contains("leech")
            && !clean_lower.contains("regen")
            && !clean_lower.contains("on hit")
            && !clean_lower.contains("on kill"))
    {
        push_once(out, "Maximum Life");
    }
    if has_word(clean_lower, "ms")
        || clean_lower.contains("move speed")
        || clean_lower.contains("movespeed")
    {
        push_once(out, "Movement Speed");
    }
    let is_short_as_token = clean_lower
        .split([',', '/', '|', ';', '+', '&'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .any(|part| part.split_whitespace().count() <= 2 && has_word(part, "as"));
    if is_short_as_token
        || has_word(clean_lower, "ias")
        || clean_lower.contains("atk spd")
        || clean_lower.contains("atk speed")
    {
        push_once(out, "Attack Speed");
    }
    if has_word(clean_lower, "cs") || clean_lower.contains("cast spd") {
        push_once(out, "Cast Speed");
    }
    if clean_lower.contains("fire res") {
        push_once(out, "Fire Resistance");
    }
    if clean_lower.contains("cold res") {
        push_once(out, "Cold Resistance");
    }
    if clean_lower.contains("light res") || clean_lower.contains("lightning res") {
        push_once(out, "Lightning Resistance");
    }
    if clean_lower.contains("chaos res") {
        push_once(out, "Chaos Resistance");
    }
    if clean_lower.contains("ele res")
        || clean_lower.contains("all res")
        || has_word(clean_lower, "res")
        || has_word(clean_lower, "resists")
        || has_word(clean_lower, "resistances")
    {
        let has_specific = clean_lower.contains("fire res")
            || clean_lower.contains("cold res")
            || clean_lower.contains("light res")
            || clean_lower.contains("lightning res")
            || clean_lower.contains("chaos res");
        if !has_specific || clean_lower.contains("ele res") || clean_lower.contains("all res") {
            push_once(out, "Elemental Resistances");
        }
    }
    if has_word(clean_lower, "es") {
        push_once(out, "Energy Shield");
    }
    if has_word(clean_lower, "ev") || has_word(clean_lower, "eva") {
        push_once(out, "Evasion");
    }
    if has_word(clean_lower, "ar") || has_word(clean_lower, "armor") {
        push_once(out, "Armour");
    }
    if clean_lower.contains("crit chance") || has_word(clean_lower, "cc") {
        push_once(out, "Critical Chance");
    }
    if clean_lower.contains("crit multi")
        || clean_lower.contains("crit dmg")
        || clean_lower.contains("crit damage")
    {
        push_once(out, "Critical Damage");
    }
    if has_word(clean_lower, "pdps") || clean_lower.contains("phys dmg") {
        push_once(out, "Physical Damage");
    }
    if has_word(clean_lower, "edps") || clean_lower.contains("ele dmg") {
        push_once(out, "Elemental Damage");
    }
    if has_word(clean_lower, "dot") {
        push_once(out, "Damage over Time");
    }
    if has_word(clean_lower, "cdr") {
        push_once(out, "Cooldown Recovery");
    }
    if has_word(clean_lower, "str") {
        push_once(out, "Strength");
    }
    if has_word(clean_lower, "dex") {
        push_once(out, "Dexterity");
    }
    if has_word(clean_lower, "int") {
        push_once(out, "Intelligence");
    }
    if has_word(clean_lower, "attr") || has_word(clean_lower, "attrs") {
        push_once(out, "All Attributes");
    }
    if has_word(clean_lower, "mf")
        || has_word(clean_lower, "iir")
        || has_word(clean_lower, "rarity")
    {
        push_once(out, "Item Rarity");
    }
    if clean_lower.contains("+skills")
        || clean_lower.contains("+skill")
        || clean_lower.contains("+gem")
    {
        push_once(out, classify_skill_level_tag(clean_lower));
    }
}

fn push_build_line_affixes(line: &str, low_buf: &mut String, entry: &mut Vec<String>) {
    let clean = strip_numbered_prefix(line);
    if clean.is_empty() || clean.starts_with('-') || clean.starts_with('{') {
        return;
    }
    lowercase_into(clean, low_buf);
    if poe2_core::affix::is_downside_mod(low_buf) {
        return;
    }
    let (tags, len) = humanize_pob_mod_lower_stack(low_buf);
    for &human in &tags[..len] {
        push_unique_affix(entry, human);
    }
    if len == 0 {
        let mut shorthands = Vec::new();
        humanize_shorthand_affix(low_buf, &mut shorthands);
        for human in shorthands {
            push_unique_affix(entry, human);
        }
    }
}

fn extract_poe2_build_item_obj_affixes(
    obj: &Value,
    norm_slot: &str,
    low_buf: &mut String,
    entry: &mut Vec<String>,
) {
    if obj
        .get("rarity")
        .and_then(|v| v.as_str())
        .is_some_and(|r| r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic"))
        && let Some(uname) = obj
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        push_unique_affix(entry, &format!("Unique: {uname}"));
    }

    if obj
        .get("base_type")
        .or_else(|| obj.get("base"))
        .and_then(|v| v.as_str())
        .is_some_and(|b| contains_ascii_ci(b, "sceptre"))
    {
        push_unique_affix(entry, "Spirit");
    }

    if let Some(props) = obj.get("properties").and_then(|v| v.as_object()) {
        if prop_positive(props, &["armour", "armor"]) {
            push_unique_affix(entry, "Armour");
        }
        if prop_positive(props, &["evasion", "evasion_rating", "evasionRating"]) {
            push_unique_affix(entry, "Evasion");
        }
        if prop_positive(props, &["energy_shield", "energyShield", "es"]) {
            push_unique_affix(entry, "Energy Shield");
        }
        if prop_positive(props, &["block", "block_chance", "blockChance"]) {
            push_unique_affix(entry, "Block Chance");
        }
        if prop_positive(props, &["spirit"]) {
            push_unique_affix(entry, "Spirit");
        }
        if norm_slot == "Weapon 1" || norm_slot == "Weapon 2" {
            if prop_positive(props, &["physical_dps", "phys_dps", "physDps"]) {
                push_unique_affix(entry, "Physical Damage");
            }
            if prop_positive(props, &["elemental_dps", "ele_dps", "eleDps"]) {
                push_unique_affix(entry, "Elemental Damage");
            }
        }
    }

    for key in [
        "explicit_mods",
        "implicit_mods",
        "fractured_mods",
        "enchant_mods",
        "crafted_mods",
        "mods",
        "affixes",
        "stats",
    ] {
        if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_build_line_affixes(s, low_buf, entry);
                } else if let Some(mobj) = item.as_object() {
                    if let Some(txt) = mobj
                        .get("text")
                        .or_else(|| mobj.get("mod"))
                        .or_else(|| mobj.get("description"))
                        .or_else(|| mobj.get("label"))
                        .and_then(|v| v.as_str())
                    {
                        push_build_line_affixes(txt, low_buf, entry);
                    } else if let Some(stat_id) = mobj
                        .get("stat")
                        .or_else(|| mobj.get("id"))
                        .and_then(|v| v.as_str())
                    {
                        if mobj
                            .get("value")
                            .is_some_and(maxroll_stat_value_non_positive)
                        {
                            continue;
                        }
                        let (tags, len) = humanize_maxroll_stat_keys(stat_id);
                        for &human in &tags[..len] {
                            push_unique_affix(entry, human);
                        }
                    }
                }
            }
        } else if let Some(map) = obj.get(key).and_then(|v| v.as_object()) {
            for (stat_key, stat_val) in map {
                if maxroll_stat_value_non_positive(stat_val) {
                    continue;
                }
                let (tags, len) = humanize_maxroll_stat_keys(stat_key);
                for &human in &tags[..len] {
                    push_unique_affix(entry, human);
                }
            }
        }
    }
}

pub(super) fn extract_poe2_build_slot_affixes(val: &Value) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let mut ring_lists: Vec<Vec<String>> = Vec::new();
    let Some(slots) = val.get("inventory_slots").and_then(|v| v.as_array()) else {
        return slot_affixes;
    };
    let has_primary_weapon = slots.iter().any(|s| {
        s.get("inventory_id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| matches!(id, "Weapon" | "Weapon1" | "Weapon 1"))
    });
    let has_primary_offhand = slots.iter().any(|s| {
        s.get("inventory_id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| matches!(id, "Offhand" | "Offhand1" | "Weapon 2"))
    });
    let mut low_buf = String::with_capacity(128);
    for slot in slots {
        let Some(inv_id) = slot.get("inventory_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if (inv_id == "Weapon2" && has_primary_weapon)
            || (inv_id == "Offhand2" && has_primary_offhand)
        {
            continue;
        }
        let Some(norm_slot) = normalize_poe2_build_slot(inv_id) else {
            continue;
        };
        let mut item_affixes: Vec<String> = Vec::new();
        if let Some(item_obj) = slot.get("item") {
            extract_poe2_build_item_obj_affixes(
                item_obj,
                norm_slot,
                &mut low_buf,
                &mut item_affixes,
            );
        }
        extract_poe2_build_item_obj_affixes(slot, norm_slot, &mut low_buf, &mut item_affixes);
        if let Some(text) = slot.get("additional_text").and_then(|v| v.as_str()) {
            for raw_line in text.lines() {
                push_build_line_affixes(raw_line, &mut low_buf, &mut item_affixes);
            }
        }

        if norm_slot == "Ring" {
            if !item_affixes.is_empty() {
                ring_lists.push(item_affixes);
            }
        } else if !item_affixes.is_empty() {
            let entry = slot_affixes.entry(norm_slot.to_string()).or_default();
            for tag in item_affixes {
                push_unique_affix(entry, &tag);
            }
        }
    }
    if !ring_lists.is_empty() {
        let merged = merge_ring_affixes(&ring_lists, &slot_affixes);
        if !merged.is_empty() {
            slot_affixes.insert("Ring".to_string(), merged);
        }
    }
    slot_affixes
}

fn poe2_build_stage_rank_and_levels(name: &str) -> (u8, i64, i64) {
    let low = name.to_lowercase();
    if low.contains("cruel") {
        if low.contains("act 1-3") || low.contains("acts 1-3") {
            (4, 43, 64)
        } else if low.contains("act 1") || low.contains("act1") {
            (4, 43, 52)
        } else if low.contains("act 2") || low.contains("act2") {
            (5, 53, 58)
        } else if low.contains("act 3")
            || low.contains("act3")
            || low.contains("act 6")
            || low.contains("act6")
        {
            (6, 59, 64)
        } else {
            (6, 43, 64)
        }
    } else if low.contains("act 1") || low.contains("act1") {
        (1, 1, 15)
    } else if low.contains("act 2") || low.contains("act2") {
        (2, 16, 28)
    } else if low.contains("act 3") || low.contains("act3") {
        (3, 29, 42)
    } else if low.contains("act 4") || low.contains("act4") {
        (4, 43, 52)
    } else if low.contains("act 5") || low.contains("act5") {
        (5, 53, 58)
    } else if low.contains("act 6") || low.contains("act6") {
        (6, 59, 64)
    } else if low.contains("early endgame") || low.contains("pre ") || low.contains("starter") {
        (7, 65, 74)
    } else if low.contains("swap") {
        (8, 75, 82)
    } else if low.contains("mid") {
        (9, 83, 90)
    } else if low.contains("high") || low.contains("pinnacle") || low.contains("uber") {
        (10, 91, 100)
    } else if low.contains("endgame") {
        (9, 65, 100)
    } else {
        (50, 1, 100)
    }
}

fn parse_poe2_build_stage_with_map(
    raw: &str,
    string_ids: &HashMap<String, i64>,
    compact_stage_name: bool,
) -> Result<(String, u8, ParsedGuideStage), HttpClientError> {
    let val: Value = serde_json::from_str(raw).map_err(|source| HttpClientError::Json {
        context: "PoE2 .build file contains invalid JSON",
        source,
    })?;
    let full_name = val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("PoE 2 Build File")
        .trim()
        .to_string();

    let stage_name = if compact_stage_name {
        full_name
            .split_once(" - ")
            .map(|(left, _)| left.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| full_name.clone())
    } else {
        full_name.clone()
    };

    let mut passive_order = Vec::new();
    let mut seen_passives = HashSet::new();
    if let Some(arr) = val.get("passives").and_then(|v| v.as_array()) {
        for p in arr {
            let resolved = p
                .as_i64()
                .or_else(|| p.get("hash").and_then(|v| v.as_i64()))
                .or_else(|| {
                    p.get("id")
                        .and_then(|v| v.as_str())
                        .and_then(|sid| string_ids.get(&sid.to_ascii_lowercase()).copied())
                });
            if let Some(id) = resolved
                && seen_passives.insert(id)
            {
                passive_order.push(id);
            }
        }
    }

    let mut skill_groups = Vec::new();
    if let Some(arr) = val.get("skills").and_then(|v| v.as_array()) {
        for grp in arr {
            let active = grp
                .get("id")
                .or_else(|| grp.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let supports: Vec<String> = grp
                .get("support_skills")
                .or_else(|| grp.get("supports"))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str()
                                .or_else(|| x.get("id").and_then(|y| y.as_str()))
                                .or_else(|| x.get("name").and_then(|y| y.as_str()))
                        })
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            if !active.is_empty() {
                skill_groups.push(ParsedGuideSkillGroup {
                    active_id: active,
                    support_ids: supports,
                });
            }
        }
    }

    let slot_affixes = extract_poe2_build_slot_affixes(&val);
    let (rank, min_level, max_level) = poe2_build_stage_rank_and_levels(&full_name);

    Ok((
        full_name,
        rank,
        ParsedGuideStage {
            name: stage_name,
            min_level,
            max_level,
            passive_order,
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        },
    ))
}

pub(super) fn parse_poe2_build_file(raw: &str, src: &str) -> Result<ParsedGuide, HttpClientError> {
    let string_ids = pob_tree_string_ids();
    let (title, _, stage) = parse_poe2_build_stage_with_map(raw, &string_ids, false)?;
    Ok(ParsedGuide {
        title,
        provider: "PoE2 .build".to_string(),
        source_url: src.to_string(),
        stages: vec![stage],
    })
}

pub(super) fn parse_poe2_build_dir_with_map(
    dir: &Path,
    src: &str,
    string_ids: &HashMap<String, i64>,
) -> Result<ParsedGuide, HttpClientError> {
    let mut parsed_stages: Vec<(u8, usize, String, ParsedGuideStage)> = Vec::new();
    let mut guide_title: Option<String> = None;

    for entry in fs::read_dir(dir)
        .map_err(|source| HttpClientError::Io {
            context: format!("Cannot read .build directory at {dir:?}"),
            source,
        })?
        .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_build = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("build"));
        if !is_build {
            continue;
        }
        let Some(raw) = read_local_guide_file(&path)? else {
            continue;
        };
        let (full_name, rank, stage) = parse_poe2_build_stage_with_map(&raw, string_ids, true)?;
        if guide_title.is_none()
            && let Some((_, right)) = full_name.split_once(" - ")
        {
            let cleaned = right.trim();
            if cleaned.len() >= 6 {
                guide_title = Some(cleaned.to_string());
            }
        }
        parsed_stages.push((rank, stage.passive_order.len(), full_name, stage));
    }

    if parsed_stages.is_empty() {
        return Err(HttpClientError::Parse(format!(
            "No .build files found in {}",
            dir.display()
        )));
    }

    parsed_stages.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let stages: Vec<ParsedGuideStage> = parsed_stages.into_iter().map(|(_, _, _, s)| s).collect();
    let title = guide_title.unwrap_or_else(|| {
        dir.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("PoE 2 Build Guide")
            .to_string()
    });

    Ok(ParsedGuide {
        title,
        provider: "PoE2 .build".to_string(),
        source_url: src.to_string(),
        stages,
    })
}

pub(super) fn parse_poe2_build_dir(dir: &Path, src: &str) -> Result<ParsedGuide, HttpClientError> {
    let string_ids = pob_tree_string_ids();
    parse_poe2_build_dir_with_map(dir, src, &string_ids)
}
