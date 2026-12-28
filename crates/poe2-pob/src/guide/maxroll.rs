use super::affix_humanize::{
    infer_stage_level_range, merge_ring_affixes, normalize_maxroll_slot, push_unique_affix,
};
use super::http::{ParsedAllowedUrl, http_get, is_safe_id};
use super::{HttpClientError, ParsedGuide, ParsedGuideSkillGroup, ParsedGuideStage};
use poe2_core::text::contains_ascii_ci;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

fn is_generic_planner_slug(id: &str) -> bool {
    matches!(
        id.to_lowercase().as_str(),
        "create"
            | "build"
            | "builds"
            | "community"
            | "community-builds"
            | "new"
            | "guides"
            | "poe2"
            | "planner"
            | "import"
            | "search"
            | "browse"
            | "my-builds"
            | "profile"
            | "profiles"
    )
}

pub(super) fn extract_maxroll_planner_id_from_html(html: &str) -> Option<String> {
    for needle in ["maxroll.gg/poe2/planner/", "/poe2/planner/"] {
        let mut cursor = html;
        while let Some((_, rest)) = cursor.split_once(needle) {
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if id.len() >= 5 && is_safe_id(&id) && !is_generic_planner_slug(&id) {
                return Some(id);
            }
            cursor = rest;
        }
    }
    None
}

fn extract_maxroll_planner_id(parsed_url: &ParsedAllowedUrl) -> Result<String, HttpClientError> {
    if let Some(tail) = parsed_url.path.strip_prefix("/poe2/planner/") {
        let id = tail.split('/').next().unwrap_or("").trim();
        if is_safe_id(id) && !is_generic_planner_slug(id) {
            return Ok(id.to_string());
        }
        return Err(HttpClientError::Parse(
            "Invalid Maxroll planner ID in URL".to_string(),
        ));
    }
    if !parsed_url.path.starts_with("/poe2/build-guides/") {
        return Err(HttpClientError::BlockedUrl {
            reason: "Unsupported Maxroll guide URL path".to_string(),
        });
    }
    let safe_url = format!("https://maxroll.gg{}", parsed_url.path);
    let (code, html) = http_get(&safe_url, &[])?;
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("Failed to load Maxroll guide page (HTTP {code})"),
        });
    }
    extract_maxroll_planner_id_from_html(&html)
        .filter(|id| is_safe_id(id))
        .ok_or_else(|| {
            HttpClientError::Parse(format!(
                "Could not find embedded Maxroll planner ID on {safe_url}"
            ))
        })
}

pub(super) fn humanize_maxroll_stat_keys(key: &str) -> ([&'static str; 4], usize) {
    let k = key.to_lowercase();
    // Skip enemy/penetration/break/recovery noise before matching player stats.
    if k.contains("penetration")
        || k.contains("broken_armour")
        || k.contains("armour_break")
        || k.contains("block_recovery")
        || k.contains("stun_recovery")
        || k.contains("enemy_")
        || k.contains("enemies_")
    {
        return ([""; 4], 0);
    }

    // Isolate minion-scoped stats so minion life / minion resistances never pollute player targets!
    if k.contains("minion") {
        if k.contains("skill_level") || k.contains("gem_level") {
            return (["+Minion Skill Levels", "", "", ""], 1);
        }
        if k.contains("resistance") || k.contains("damage_taken") {
            return ([""; 4], 0);
        }
        if k.contains("damage")
            || k.contains("attack_speed")
            || k.contains("cast_speed")
            || k.contains("crit")
        {
            return (["Minion Damage", "", "", ""], 1);
        }
        return ([""; 4], 0);
    }

    // Check Armour-applies-to-Elemental BEFORE generic Armour / physical_damage_reduction_rating!
    if (k.contains("physical_damage_reduction_rating") || k.contains("armour"))
        && (k.contains("elemental") || k.contains("fire_cold_lightning"))
    {
        return (["Armour applies to Ele", "", "", ""], 1);
    }

    // Specific +Skill Levels before generic +Skill Levels or damage categories.
    if k.contains("melee_skill") && (k.contains("level") || k.contains("gem")) {
        return (["+Melee Skill Levels", "", "", ""], 1);
    }
    if (k.contains("spell_skill")
        || (k.contains("spell") && (k.contains("skill_level") || k.contains("gem_level"))))
        && !k.contains("triggered")
    {
        return (["+Spell Skill Levels", "", "", ""], 1);
    }
    if k.contains("projectile_skill")
        || (k.contains("projectile") && (k.contains("skill_level") || k.contains("gem_level")))
    {
        return (["+Projectile Skill Levels", "", "", ""], 1);
    }
    if k.contains("skill_level") || k.contains("gem_level") || k.contains("melee_skill") {
        return (["+Skill Levels", "", "", ""], 1);
    }

    // Multi-element / dual-resistance keys (e.g. `fire_and_cold_damage_resistance_%`,
    // `fire_and_chaos_damage_resistance_%`) emit ALL matched resistance tags.
    if k.contains("all_elemental_resistances") || k.contains("resist_all_elements") {
        return (["Elemental Resistances", "", "", ""], 1);
    }
    if k.contains("resistance") {
        let mut out = [""; 4];
        let mut len = 0usize;
        if k.contains("fire") {
            out[len] = "Fire Resistance";
            len += 1;
        }
        if k.contains("cold") {
            out[len] = "Cold Resistance";
            len += 1;
        }
        if k.contains("lightning") {
            out[len] = "Lightning Resistance";
            len += 1;
        }
        if k.contains("chaos") {
            out[len] = "Chaos Resistance";
            len += 1;
        }
        if len > 0 {
            return (out, len);
        }
    }

    // Leech & recoup before physical_damage (e.g. base_life_leech_from_physical_attack_damage_permyriad).
    let single = if k.contains("life_leech") || (k.contains("leech") && k.contains("life")) {
        Some("Life Leech")
    } else if k.contains("mana_leech") || (k.contains("leech") && k.contains("mana")) {
        Some("Mana Leech")
    } else if k.contains("recoup") {
        Some("Recoup")
    } else if k.contains("maximum_life") || k == "base_life" {
        Some("Maximum Life")
    } else if k.contains("maximum_mana") || k == "base_mana" {
        Some("Maximum Mana")
    } else if k.contains("physical_damage_reduction_rating") || k.contains("armour") {
        Some("Armour")
    } else if k.contains("block") {
        Some("Block Chance")
    } else if k.contains("deflect") {
        Some("Deflection")
    } else if k.contains("movement_velocity") || k.contains("movement_speed") {
        Some("Movement Speed")
    } else if k.contains("spirit") {
        Some("Spirit")
    } else if k.contains("charm_slot") {
        Some("Charm Slots")
    } else if k.contains("energy_shield") {
        Some("Energy Shield")
    } else if k.contains("evasion") {
        Some("Evasion")
    } else if k.contains("attack_speed") || k.contains("skill_speed") {
        Some("Attack Speed")
    } else if k.contains("cast_speed") {
        Some("Cast Speed")
    } else if k.contains("cooldown_recovery") || k.contains("cooldown_speed") {
        Some("Cooldown Recovery")
    } else if k.contains("projectile_speed") {
        Some("Projectile Speed")
    } else if k.contains("critical_strike_chance")
        || k.contains("critical_hit_chance")
        || k.contains("critical_chance")
    {
        Some("Critical Chance")
    } else if k.contains("critical_strike_multiplier") || k.contains("critical_damage") {
        Some("Critical Damage")
    } else if k.contains("accuracy") {
        Some("Accuracy")
    } else if k.contains("spell_damage") {
        Some("Spell Damage")
    } else if k.contains("damage_over_time")
        || k.contains("bleed_damage")
        || k.contains("bleeding_damage")
        || k.contains("poison_damage")
        || k.contains("ignite_damage")
        || k.contains("ailment_damage")
    {
        Some("Damage over Time")
    } else if k.contains("to_gain_as_") || k.contains("gain_as_extra") {
        Some("Gain Extra Damage")
    } else if k.contains("physical_damage") {
        Some("Physical Damage")
    } else if k.contains("fire_damage")
        || k.contains("cold_damage")
        || k.contains("lightning_damage")
        || k.contains("elemental_damage")
    {
        Some("Elemental Damage")
    } else if k.contains("all_attributes") {
        Some("All Attributes")
    } else if k.contains("strength") {
        Some("Strength")
    } else if k.contains("dexterity") {
        Some("Dexterity")
    } else if k.contains("intelligence") {
        Some("Intelligence")
    } else if k.contains("light_radius") {
        Some("Light Radius")
    } else if k.contains("life_regeneration") || k.contains("life_regen") {
        Some("Life Regen")
    } else if k.contains("mana_regeneration") || k.contains("mana_regen") {
        Some("Mana Regen")
    } else if k.contains("item_found_rarity") || k.contains("rarity") {
        Some("Item Rarity")
    } else if k.contains("area_of_effect") {
        Some("Area of Effect")
    } else if k.contains("thorns") {
        Some("Thorns")
    } else if k.contains("stun") {
        Some("Stun")
    } else {
        None
    };
    match single {
        Some(t) => ([t, "", "", ""], 1),
        None => ([""; 4], 0),
    }
}

pub(super) fn maxroll_stat_value_non_positive(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().is_some_and(|x| x <= 0.0),
        Value::Array(arr) => {
            !arr.is_empty() && arr.iter().all(|x| x.as_f64().is_some_and(|n| n <= 0.0))
        }
        Value::Object(obj) => {
            if let Some(val) = obj.get("value").and_then(|x| x.as_f64()) {
                return val <= 0.0;
            }
            let min = obj.get("min").and_then(|x| x.as_f64());
            let max = obj.get("max").and_then(|x| x.as_f64());
            match (min, max) {
                (Some(lo), Some(hi)) => lo <= 0.0 && hi <= 0.0,
                (Some(lo), None) => lo <= 0.0,
                (None, Some(hi)) => hi <= 0.0,
                (None, None) => false,
            }
        }
        _ => false,
    }
}

fn is_innate_maxroll_skill(active_id: &str) -> bool {
    let base = active_id.rsplit('/').next().unwrap_or(active_id);
    base.starts_with("SkillGemPlayerDefault") || base == "SkillGemShieldBlock"
}

fn replay_maxroll_history(hist: &[Value]) -> Vec<i64> {
    let mut order: Vec<i64> = Vec::with_capacity(hist.len());
    let mut active: HashSet<i64> = HashSet::with_capacity(hist.len());

    let push_id = |id: i64, order: &mut Vec<i64>, active: &mut HashSet<i64>| {
        if active.insert(id) {
            order.push(id);
        }
    };
    let remove_id = |id: i64, order: &mut Vec<i64>, active: &mut HashSet<i64>| {
        if active.remove(&id) {
            order.retain(|&x| x != id);
        }
    };

    for entry in hist {
        if let Some(id) = entry.as_i64() {
            push_id(id, &mut order, &mut active);
        } else if let Some(obj) = entry.as_object() {
            if let Some(id) = obj.get("id").and_then(|v| v.as_i64()) {
                push_id(id, &mut order, &mut active);
            }
            if let Some(add_val) = obj.get("add") {
                if let Some(id) = add_val.as_i64() {
                    push_id(id, &mut order, &mut active);
                } else if let Some(arr) = add_val.as_array() {
                    for item in arr {
                        if let Some(id) = item.as_i64() {
                            push_id(id, &mut order, &mut active);
                        }
                    }
                }
            }
            if let Some(rem_val) = obj.get("remove") {
                if let Some(id) = rem_val.as_i64() {
                    remove_id(id, &mut order, &mut active);
                } else if let Some(arr) = rem_val.as_array() {
                    for item in arr {
                        if let Some(id) = item.as_i64() {
                            remove_id(id, &mut order, &mut active);
                        }
                    }
                }
            }
        }
    }
    order
}

/// Extracts allocated passive nodes from a Maxroll `passives.variants[i]` entry.
/// - When `nodes` is present (array or object/map), `nodes` is authoritative for WHICH nodes are
///   allocated; `history` is used only to preserve allocation order for nodes present in `nodes`,
///   and any remaining `nodes` not listed in `history` are appended.
/// - When `nodes` is absent/empty, `history` is replayed completely (including integer IDs,
///   weapon-set objects `{"id": N, "set": 1|2}`, `{"add": [...]}` and `{"remove": [...]}`).
pub(super) fn extract_maxroll_variant_passives(var: &Value) -> (Vec<i64>, bool) {
    let replayed_hist = var
        .get("history")
        .and_then(|v| v.as_array())
        .map(|arr| replay_maxroll_history(arr))
        .unwrap_or_default();

    let mut node_list: Vec<i64> = Vec::new();
    let mut node_set: HashSet<i64> = HashSet::new();
    if let Some(nodes_val) = var.get("nodes") {
        if let Some(arr) = nodes_val.as_array() {
            node_list.reserve(arr.len());
            for n in arr {
                let id = n
                    .as_i64()
                    .or_else(|| n.as_str().and_then(|s| s.parse::<i64>().ok()))
                    .or_else(|| n.get("id").and_then(|v| v.as_i64()));
                if let Some(id) = id
                    && node_set.insert(id)
                {
                    node_list.push(id);
                }
            }
        } else if let Some(map) = nodes_val.as_object() {
            let mut keys: Vec<i64> = map
                .iter()
                .filter(|(_, v)| !v.is_null() && **v != Value::Bool(false))
                .filter_map(|(k, _)| k.parse::<i64>().ok())
                .collect();
            keys.sort_unstable();
            node_list.reserve(keys.len());
            for id in keys {
                if node_set.insert(id) {
                    node_list.push(id);
                }
            }
        }
    }

    if !node_set.is_empty() {
        let mut ordered = Vec::with_capacity(node_set.len());
        let mut seen = HashSet::with_capacity(node_set.len());
        for id in replayed_hist {
            if node_set.contains(&id) && seen.insert(id) {
                ordered.push(id);
            }
        }
        for id in node_list {
            if seen.insert(id) {
                ordered.push(id);
            }
        }
        (ordered, true)
    } else {
        (replayed_hist, false)
    }
}

pub(super) fn prop_positive(props: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().any(|k| {
        props.get(*k).is_some_and(|v| {
            v.as_f64().is_some_and(|n| n > 0.0)
                || v.as_str()
                    .and_then(|s| s.trim_end_matches('%').parse::<f64>().ok())
                    .is_some_and(|n| n > 0.0)
        })
    })
}

pub(super) fn parse_maxroll_planner_json(
    outer: &Value,
    orig_url: &str,
) -> Result<ParsedGuide, HttpClientError> {
    let title = outer
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Maxroll PoE 2 Guide")
        .to_string();
    let data: Cow<'_, Value> = match outer.get("data") {
        Some(Value::String(inner_str)) => Cow::Owned(serde_json::from_str(inner_str).map_err(
            |source| HttpClientError::Json {
                context: "Maxroll planner embedded data contains invalid JSON",
                source,
            },
        )?),
        Some(v @ Value::Object(_)) => Cow::Borrowed(v),
        _ => {
            return Err(HttpClientError::Parse(
                "Maxroll planner missing data payload".to_string(),
            ));
        }
    };
    let all_items = data.get("items").and_then(|v| v.as_object());

    let profiles = data
        .get("profiles")
        .and_then(|v| v.as_array())
        .ok_or_else(|| HttpClientError::Parse("Maxroll planner has no profiles".to_string()))?;

    let mut stages = Vec::new();
    let total = profiles.len();
    for (idx, p) in profiles.iter().enumerate() {
        let name = p
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Stage")
            .to_string();
        let (min_level, max_level) = infer_stage_level_range(&name, idx, total);

        // Extract passives from active variant (`nodes` authoritative with `history` order;
        // full `history` replay with add/remove/weapon-set nodes; recover from WIP stub active variant).
        let mut passive_order = Vec::new();
        if let Some(pv) = p.get("passives") {
            let active_idx = pv.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = pv.get("variants").and_then(|v| v.as_array())
                && let Some(active_var) = variants.get(active_idx).or_else(|| variants.first())
            {
                let (active_nodes, had_explicit_nodes) =
                    extract_maxroll_variant_passives(active_var);
                if !had_explicit_nodes && variants.len() > 1 && active_nodes.len() < 60 {
                    // Some Maxroll Endgame profiles leave an unfinished secondary variant active
                    // (e.g. 41 nodes vs a complete 150-node variant); prefer the complete tree.
                    let best_other = variants
                        .iter()
                        .map(|v| extract_maxroll_variant_passives(v).0)
                        .max_by_key(Vec::len)
                        .unwrap_or_default();
                    if best_other.len() >= 80 && best_other.len() >= active_nodes.len() * 2 {
                        passive_order = best_other;
                    } else {
                        passive_order = active_nodes;
                    }
                } else {
                    passive_order = active_nodes;
                }
            }
        }

        // Skill groups from active step (filtering weapon-innate defaults & duplicate active gems)
        let mut skill_groups = Vec::new();
        let mut seen_active_skills: HashSet<String> = HashSet::new();
        if let Some(sk) = p.get("skills") {
            let step_idx = sk.get("step").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(steps) = sk.get("steps").and_then(|v| v.as_array())
                && let Some(st) = steps.get(step_idx).or_else(|| steps.first())
                && let Some(slist) = st.get("skills").and_then(|v| v.as_array())
            {
                for grp in slist {
                    if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                        let mut ids: Vec<String> = gems
                            .iter()
                            .filter_map(|g| g.get("id").and_then(|x| x.as_str()))
                            .map(|s| s.to_string())
                            .collect();
                        if !ids.is_empty() {
                            let active_id = ids.remove(0);
                            if is_innate_maxroll_skill(&active_id) {
                                continue;
                            }
                            if !seen_active_skills.insert(active_id.clone()) {
                                continue;
                            }
                            skill_groups.push(ParsedGuideSkillGroup {
                                active_id,
                                support_ids: ids,
                            });
                        }
                    }
                }
            }
        }

        // Slot target affixes from equipment variant -> top-level items
        let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
        let mut ring_affix_lists: Vec<Vec<String>> = Vec::new();
        if let Some(eq) = p.get("equipment") {
            let active_idx = eq.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = eq.get("variants").and_then(|v| v.as_array())
                && let Some(var) = variants.get(active_idx).or_else(|| variants.first())
                && let Some(map) = var.get("items").and_then(|v| v.as_object())
            {
                let resolves_to_item = |key: &str| -> bool {
                    let Some(val) = map.get(key) else {
                        return false;
                    };
                    let Some(items_map) = all_items else {
                        return false;
                    };
                    if let Some(s) = val.as_str() {
                        items_map.contains_key(s)
                    } else if let Some(n) = val.as_i64() {
                        items_map.contains_key(&n.to_string())
                    } else {
                        false
                    }
                };
                let has_primary_weapon = resolves_to_item("Weapon") || resolves_to_item("Weapon1");
                let has_primary_offhand =
                    resolves_to_item("Offhand") || resolves_to_item("Offhand1");
                for (slot_key, item_id_val) in map {
                    if slot_key.starts_with("Flask")
                        || slot_key.starts_with("Charm")
                        || slot_key.contains("Socket")
                        || (slot_key == "Weapon2" && has_primary_weapon)
                        || (slot_key == "Offhand2" && has_primary_offhand)
                    {
                        continue;
                    }
                    let item_id_cow: Option<Cow<'_, str>> = item_id_val
                        .as_str()
                        .map(Cow::Borrowed)
                        .or_else(|| item_id_val.as_i64().map(|n| Cow::Owned(n.to_string())));
                    let Some(id_str) = item_id_cow else {
                        continue;
                    };
                    let Some(item_obj) = all_items.and_then(|m| m.get(id_str.as_ref())) else {
                        continue;
                    };
                    let norm_slot = normalize_maxroll_slot(slot_key);
                    let mut item_affixes: Vec<String> = Vec::new();

                    // Case-insensitive Unique / Relic rarity hint
                    if item_obj
                        .get("rarity")
                        .and_then(|v| v.as_str())
                        .is_some_and(|r| {
                            r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic")
                        })
                        && let Some(uname) = item_obj
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    {
                        push_unique_affix(&mut item_affixes, &format!("Unique: {uname}"));
                    }

                    // Check item properties (armour / evasion / energy_shield / block / spirit / weapon DPS)
                    if let Some(props) = item_obj.get("properties").and_then(|v| v.as_object()) {
                        if prop_positive(props, &["armour", "armor"]) {
                            push_unique_affix(&mut item_affixes, "Armour");
                        }
                        if prop_positive(props, &["evasion", "evasion_rating", "evasionRating"]) {
                            push_unique_affix(&mut item_affixes, "Evasion");
                        }
                        if prop_positive(props, &["energy_shield", "energyShield", "es"]) {
                            push_unique_affix(&mut item_affixes, "Energy Shield");
                        }
                        if prop_positive(props, &["block", "block_chance", "blockChance"]) {
                            push_unique_affix(&mut item_affixes, "Block Chance");
                        }
                        if prop_positive(props, &["spirit"]) {
                            push_unique_affix(&mut item_affixes, "Spirit");
                        }
                        if norm_slot == "Weapon 1" || norm_slot == "Weapon 2" {
                            if prop_positive(
                                props,
                                &["physical_dps", "phys_dps", "physDps", "physical_damage"],
                            ) {
                                push_unique_affix(&mut item_affixes, "Physical Damage");
                            }
                            if prop_positive(
                                props,
                                &["elemental_dps", "ele_dps", "eleDps", "elemental_damage"],
                            ) {
                                push_unique_affix(&mut item_affixes, "Elemental Damage");
                            }
                        }
                    }

                    // Shield / Buckler base metadata implies Block Chance; Sceptre base implies Spirit
                    if let Some(base) = item_obj.get("base").and_then(|v| v.as_str()) {
                        if norm_slot == "Weapon 2"
                            && (base.contains("/Shields/") || base.contains("/Bucklers/"))
                        {
                            push_unique_affix(&mut item_affixes, "Block Chance");
                        }
                        if contains_ascii_ci(base, "sceptre") {
                            push_unique_affix(&mut item_affixes, "Spirit");
                        }
                    }

                    // Extract explicit + implicit + fractured + enchant stats (skipping <= 0 downsides)
                    if let Some(stats_obj) = item_obj.get("stats").and_then(|v| v.as_object()) {
                        for bucket in ["explicit", "implicit", "fractured", "enchant"] {
                            if let Some(bmap) = stats_obj.get(bucket).and_then(|v| v.as_object()) {
                                for (stat_key, stat_val) in bmap {
                                    if maxroll_stat_value_non_positive(stat_val) {
                                        continue;
                                    }
                                    let (tags, len) = humanize_maxroll_stat_keys(stat_key);
                                    for &human in &tags[..len] {
                                        push_unique_affix(&mut item_affixes, human);
                                    }
                                }
                            }
                        }
                    }

                    if norm_slot == "Ring" {
                        if !item_affixes.is_empty() {
                            ring_affix_lists.push(item_affixes);
                        }
                    } else {
                        let entry = slot_affixes.entry(norm_slot).or_default();
                        for tag in item_affixes {
                            push_unique_affix(entry, &tag);
                        }
                    }
                }
            }
        }

        if !ring_affix_lists.is_empty() {
            let merged_rings = merge_ring_affixes(&ring_affix_lists, &slot_affixes);
            if !merged_rings.is_empty() {
                slot_affixes.insert("Ring".to_string(), merged_rings);
            }
        }

        stages.push(ParsedGuideStage {
            name,
            min_level,
            max_level,
            passive_order,
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        });
    }

    Ok(ParsedGuide {
        title,
        provider: "Maxroll".to_string(),
        source_url: orig_url.to_string(),
        stages,
    })
}

pub(super) fn fetch_maxroll_guide(
    parsed_url: &ParsedAllowedUrl,
    orig_url: &str,
) -> Result<ParsedGuide, HttpClientError> {
    let planner_id = extract_maxroll_planner_id(parsed_url)?;
    let api_url = format!("https://planners.maxroll.gg/profiles/poe2/{planner_id}");
    let (code, body) = http_get(&api_url, &[])?;
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("Failed to fetch Maxroll planner {planner_id} (HTTP {code})"),
        });
    }
    let outer: Value = serde_json::from_str(&body).map_err(|source| HttpClientError::Json {
        context: "Maxroll planner API returned invalid JSON",
        source,
    })?;
    parse_maxroll_planner_json(&outer, orig_url)
}
