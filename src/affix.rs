use crate::types::{GuideItemMatch, ItemMeta, RankedAffix, RawMod};
use std::collections::HashMap;

/// Parses the first number (with optional leading `-`) from `s` without heap allocation.
fn first_number(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i].is_ascii_digit() {
            let start = if i > 0 && bytes[i - 1] == b'-' {
                i - 1
            } else {
                i
            };
            let mut end = i + 1;
            let mut seen_dot = false;
            while end < len {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.' && !seen_dot && end + 1 < len && bytes[end + 1].is_ascii_digit()
                {
                    seen_dot = true;
                    end += 1;
                } else {
                    break;
                }
            }
            return s[start..end].parse::<f64>().unwrap_or(0.0);
        }
        i += 1;
    }
    0.0
}

/// Returns true for clipboard lines that are item *properties / requirements / metadata*, not modifiers
/// (e.g. `Strength: 20`, `Str: 20`, `Level: 16`, `Requirements:`, `Requires Level 16, 20 Str`,
/// `Armour: 89 (augmented)`, `Item Level: 70`, `Sockets: S S`, `Corrupted`, `Unidentified`).
pub fn is_property_line(line: &str) -> bool {
    let l = line.trim();
    if l.is_empty() || l.starts_with("---") || l.starts_with("{ ") {
        return true;
    }
    let low = l.to_lowercase();
    if matches!(
        low.as_str(),
        "corrupted"
            | "twice corrupted"
            | "mirrored"
            | "unidentified"
            | "sanctified"
            | "desecrated prefix"
            | "desecrated suffix"
            | "split"
            | "synthesised"
            | "relic"
    ) {
        return true;
    }
    if low.ends_with(':')
        || low.starts_with("requires ")
        || low.starts_with("requires:")
        || low.starts_with("requirements")
        || low.starts_with("item level")
        || low.starts_with("item class")
        || low.starts_with("rarity:")
        || low.starts_with("sockets:")
        || low.starts_with("note:")
        || low.starts_with("limited to:")
        || low.starts_with("quality:")
        || low.starts_with("catalyst:")
        || low.starts_with("charm slots:")
        || low.starts_with("radius:")
        || low.starts_with("place into an allocated")
        || low.starts_with("right click to")
    {
        return true;
    }
    if let Some((key, val)) = l.split_once(':') {
        let key_t = key.trim();
        let kl = key_t.to_lowercase();
        // Genuine modifier prefixes with colons
        if kl.starts_with("grants")
            || kl.starts_with("allocates")
            || kl.starts_with("bonded")
            || kl.starts_with("weapon set")
            || kl.starts_with("while ")
            || kl.starts_with("on ")
            || kl.starts_with("when ")
        {
            return false;
        }
        let key_alpha = !key_t.is_empty()
            && key_t
                .chars()
                .all(|c| c.is_alphabetic() || c == ' ' || c == '\'' || c == '-');
        let words = key_t.split_whitespace().count();
        let v = val.trim_start();
        let val_numeric = v
            .chars()
            .next()
            .is_none_or(|c| c.is_ascii_digit() || c == '+' || c == '-');
        if key_alpha && words <= 4 && val_numeric {
            return true;
        }
    }
    false
}

/// Detects negative / downside modifiers (e.g. `-20% to Fire Resistance`, `5% reduced Movement Speed`)
/// while preserving beneficial reductions (`reduced Attribute Requirements`, `reduced Mana Cost`,
/// `reduced Spirit Reservation`, `reduced Damage taken`, etc.).
pub(crate) fn is_downside_mod(m: &str) -> bool {
    let t = m.trim_start();
    if t.starts_with('-') {
        return true;
    }
    if m.contains("reduced ") || m.contains("less ") {
        let explicit_downside = m.contains("cooldown recovery")
            || ((m.contains("enemy") || m.contains("enemies")) && m.contains("against "));
        if explicit_downside {
            return true;
        }
        let beneficial = m.contains("attribute requirement")
            || m.contains("requirements")
            || m.contains("mana cost")
            || m.contains("life cost")
            || m.contains("cost of skills")
            || m.contains("charges used")
            || m.contains("spirit reservation")
            || m.contains("reservation")
            || m.contains("damage taken")
            || m.contains("extra damage from critical")
            || m.contains("enemy")
            || m.contains("enemies")
            || m.contains("duration on you")
            || m.contains("duration of ailments on you")
            || m.contains("effect of ")
            || m.contains("curse effect")
            || m.contains("reflected")
            || m.contains("slow potency")
            || m.contains("movement speed penalty")
            || m.contains("penalties")
            || m.contains("cooldown")
            || m.contains("delay");
        if !beneficial {
            return true;
        }
    }
    false
}

/// Classifies an explicit PoE 2 modifier line into Prefix ("PRE") vs Suffix ("SUF")
/// following PoE 2 mod pools. Implicits, Runes, Enchants, Fractured, Crafted keep their tag.
fn classify_affix_type(kind: &str, m: &str) -> &'static str {
    match kind {
        "implicit" => return "IMP",
        "rune" => return "RUNE",
        "enchant" => return "ENC",
        "fractured" => return "FRAC",
        "crafted" => return "CRAFT",
        _ => {}
    }

    // Stun and Block Recovery is always a utility Suffix, never a Shield Block Prefix
    if m.contains("stun and block recovery") || m.contains("block recovery") {
        return "SUF";
    }

    // Check PoE 2 Prefixes that could otherwise collide with suffix substrings
    // (e.g. hybrid "% increased Physical Damage + Accuracy", Shield Block Chance)
    if m.contains("increased physical damage")
        || m.contains("block")
        || m.contains("charm slot")
    {
        return "PRE";
    }

    // Clear PoE 2 Suffixes
    if m.contains("resistance")
        || m.contains("strength")
        || m.contains("dexterity")
        || m.contains("intelligence")
        || m.contains("all attributes")
        || m.contains("attack speed")
        || m.contains("cast speed")
        || m.contains("critical")
        || m.contains("accuracy")
        || m.contains("level of all")
        || m.contains("regenerate")
        || m.contains("life regeneration")
        || m.contains("mana regeneration")
        || m.contains("leech")
        || m.contains("on kill")
        || m.contains("on hit")
        || m.contains("light radius")
        || m.contains("stun threshold")
        || m.contains("ailment threshold")
        || m.contains("stun duration")
        || m.contains("attribute requirements")
        || m.contains("thorns")
        || (m.contains("armour") && m.contains("elemental"))
        || (m.contains("charm") && !m.contains("charm slot"))
        || m.contains("recoup")
    {
        return "SUF";
    }

    // Clear PoE 2 Prefixes
    if m.contains("maximum life")
        || m.contains("maximum energy shield")
        || m.contains("maximum mana")
        || m.contains("movement speed")
        || m.contains("spirit")
        || m.contains("adds ")
        || m.contains("increased elemental damage")
        || m.contains("increased spell damage")
        || m.contains("increased fire damage")
        || m.contains("increased cold damage")
        || m.contains("increased lightning damage")
        || m.contains("increased chaos damage")
        || (m.contains("increased armour") && !m.contains("armour break"))
        || m.contains("increased evasion")
        || m.contains("increased energy shield")
        || (m.contains("to armour") && !m.contains("armour break"))
        || m.contains("to evasion")
        || m.contains("to energy shield")
        || m.contains("rarity of items")
    {
        return "PRE";
    }

    "MOD"
}

#[derive(Debug, Clone, Default)]
struct AdvancedModInfo {
    is_prefix: Option<bool>,
    mod_tier: Option<u8>,
    roll_pct: Option<u8>,
}

/// Strips `Alt+Ctrl+C` range annotations like `45(40-49)` -> `45` and trailing `(fractured)` / `(implicit)`,
/// returning `(cleaned_lowercase_line, average_roll_pct)`.
fn strip_ranges_and_compute_roll(line: &str) -> (String, Option<u8>) {
    let mut cleaned = String::with_capacity(line.len());
    let mut pct_sum = 0.0f64;
    let mut pct_count = 0u32;

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] == b'(' {
            // Find matching ')'
            if let Some(rel_end) = line[i + 1..].find(')') {
                let inner = &line[i + 1..i + 1 + rel_end];
                // Check if inner is a range like "40-49" or "-10--5" or "1.2-2.4"
                if let Some((lo_s, hi_s)) = split_numeric_range(inner) {
                    if let (Ok(lo), Ok(hi)) = (lo_s.parse::<f64>(), hi_s.parse::<f64>()) {
                        // Extract the rolled value right before '(' from `cleaned`
                        if let Some(val) = trailing_number(&cleaned) {
                            if (hi - lo).abs() > f64::EPSILON {
                                let pct = ((val - lo) / (hi - lo) * 100.0).clamp(0.0, 100.0);
                                pct_sum += pct;
                                pct_count += 1;
                            } else {
                                pct_sum += 100.0;
                                pct_count += 1;
                            }
                        }
                        i += rel_end + 2;
                        continue;
                    }
                } else if inner.parse::<f64>().is_ok() {
                    // Fixed value annotation like `12(12)` -> strip `(12)`
                    i += rel_end + 2;
                    continue;
                } else if matches!(
                    inner.to_lowercase().as_str(),
                    "implicit"
                        | "fractured"
                        | "crafted"
                        | "enchant"
                        | "rune"
                        | "desecrated"
                        | "augmented"
                        | "unscalable"
                ) {
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        cleaned.push(ch);
        i += ch.len_utf8();
    }

    let norm = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let roll_pct = if pct_count > 0 {
        Some((pct_sum / pct_count as f64).round().clamp(0.0, 100.0) as u8)
    } else {
        None
    };
    (norm, roll_pct)
}

fn split_numeric_range(inner: &str) -> Option<(&str, &str)> {
    let s = inner.trim();
    if s.is_empty() {
        return None;
    }
    // Skip optional leading minus for the lower bound
    let search_start = if s.starts_with('-') { 1 } else { 0 };
    let dash_rel = s[search_start..].find('-')?;
    let dash_idx = search_start + dash_rel;
    let lo = s[..dash_idx].trim();
    let hi = s[dash_idx + 1..].trim();
    if lo.is_empty() || hi.is_empty() {
        return None;
    }
    Some((lo, hi))
}

fn trailing_number(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let mut start = end;
    let mut seen_digit = false;
    while start > 0 {
        let b = bytes[start - 1];
        if b.is_ascii_digit() {
            seen_digit = true;
            start -= 1;
        } else if b == b'.' && seen_digit {
            start -= 1;
        } else if b == b'-' && seen_digit {
            start -= 1;
            break;
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    s[start..end].parse::<f64>().ok()
}

/// Parses PoE 2 `Alt+Ctrl+C` advanced mod descriptions (`{ Prefix Modifier "..." (Tier: N) }`)
/// and roll ranges `val(min-max)` into a lookup table keyed by normalized lowercase mod line.
fn parse_advanced_mod_info(candidate_raw: &str) -> HashMap<String, AdvancedModInfo> {
    let mut map = HashMap::new();
    if candidate_raw.is_empty()
        || (!candidate_raw.contains('{') && !candidate_raw.contains('('))
    {
        return map;
    }
    let mut cur_prefix: Option<bool> = None;
    let mut cur_tier: Option<u8> = None;

    for raw_line in candidate_raw.lines() {
        let l = raw_line.trim();
        if l.is_empty() {
            continue;
        }
        if l.starts_with("--------") {
            cur_prefix = None;
            cur_tier = None;
            continue;
        }
        if l.starts_with('{') && l.ends_with('}') {
            let low = l.to_lowercase();
            cur_prefix = if low.contains("prefix modifier") {
                Some(true)
            } else if low.contains("suffix modifier") {
                Some(false)
            } else {
                None
            };
            cur_tier = low.split_once("(tier:").and_then(|(_, rest)| {
                let num_str: String = rest
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                num_str.parse::<u8>().ok()
            });
            continue;
        }

        if cur_prefix.is_some() || cur_tier.is_some() || l.contains('(') {
            let (norm, roll_pct) = strip_ranges_and_compute_roll(l);
            if !norm.is_empty() && (cur_prefix.is_some() || cur_tier.is_some() || roll_pct.is_some())
            {
                map.insert(
                    norm,
                    AdvancedModInfo {
                        is_prefix: cur_prefix,
                        mod_tier: cur_tier,
                        roll_pct,
                    },
                );
            }
        }
    }
    map
}

fn normalize_lookup_key(line: &str) -> String {
    let (norm, _) = strip_ranges_and_compute_roll(line);
    norm
}

/// Counts `{ Prefix Modifier ... }` and `{ Suffix Modifier ... }` header blocks in
/// `Alt+Ctrl+C` advanced clipboard text so multi-line hybrid modifiers count as 1 slot each.
fn count_advanced_modifier_blocks(candidate_raw: &str) -> Option<(u8, u8)> {
    if candidate_raw.is_empty() || !candidate_raw.contains('{') {
        return None;
    }
    let mut pre: u8 = 0;
    let mut suf: u8 = 0;
    let mut found_any = false;
    for raw_line in candidate_raw.lines() {
        let l = raw_line.trim();
        if l.starts_with('{') && l.ends_with('}') {
            let low = l.to_lowercase();
            if low.contains("prefix modifier") {
                pre = pre.saturating_add(1);
                found_any = true;
            } else if low.contains("suffix modifier") {
                suf = suf.saturating_add(1);
                found_any = true;
            }
        }
    }
    if found_any { Some((pre, suf)) } else { None }
}

/// Counts remaining open prefix/suffix slots for Magic (1/1) or Rare (3/3, or 2/2 for Jewels) items.
/// Prefers `Alt+Ctrl+C` modifier header blocks when present so multi-line hybrid modifiers count as 1 slot.
/// Returns `(None, None)` if non-advanced explicit modifiers contain unclassified `"MOD"` lines.
pub fn count_open_affixes(
    rarity: &str,
    item_type: &str,
    ranked: &[RankedAffix],
    candidate_raw: &str,
) -> (Option<u8>, Option<u8>) {
    let cap: u8 = if rarity.eq_ignore_ascii_case("rare") {
        if item_type.to_lowercase().contains("jewel") {
            2
        } else {
            3
        }
    } else if rarity.eq_ignore_ascii_case("magic") {
        1
    } else {
        return (None, None);
    };

    if let Some((pre, suf)) = count_advanced_modifier_blocks(candidate_raw) {
        return (Some(cap.saturating_sub(pre)), Some(cap.saturating_sub(suf)));
    }

    let mut pre: u8 = 0;
    let mut suf: u8 = 0;
    for af in ranked {
        match af.affix_type.as_str() {
            "PRE" => pre = pre.saturating_add(1),
            "SUF" => suf = suf.saturating_add(1),
            "FRAC" | "CRAFT" => {
                // Fractured/crafted affixes still occupy a prefix or suffix slot!
                let low = af.text.to_lowercase();
                match classify_affix_type("explicit", &low) {
                    "PRE" => pre = pre.saturating_add(1),
                    "SUF" => suf = suf.saturating_add(1),
                    _ => return (None, None),
                }
            }
            "MOD" => {
                // Unclassified explicit modifier: avoid silently inflating open affix slots
                return (None, None);
            }
            _ => {}
        }
    }
    (Some(cap.saturating_sub(pre)), Some(cap.saturating_sub(suf)))
}

fn stat_val(m: &HashMap<String, f64>, k: &str) -> f64 {
    m.get(k).copied().unwrap_or(0.0)
}

fn stat_pos_or(m: &HashMap<String, f64>, k: &str, default: f64) -> f64 {
    m.get(k)
        .copied()
        .filter(|&v| v.is_finite() && v > 0.0)
        .unwrap_or(default)
}

/// Ranks every modifier on an item by PoE 2 community slot priority + live build needs +
/// player-pinned stats + active guide goals, assigning PoE rarity importance colors:
/// - "unique" (Orange, >= 90): S-Tier / Chase / Build-Defining
/// - "rare"   (Gold,   72..89): A-Tier / Core Priority
/// - "magic"  (Blue,   45..71): B-Tier / Useful Secondary
/// - "normal" (White,  < 45):   C-Tier / Low Priority / Filler / Downside
pub fn rank_item_affixes(
    slot: &str,
    item_meta: &ItemMeta,
    base_stats: &HashMap<String, f64>,
    pinned_stats: &[String],
    guide_match: Option<&GuideItemMatch>,
    candidate_raw: &str,
) -> Vec<RankedAffix> {
    let item_type_low = item_meta.item_type.to_lowercase();
    let is_weapon = slot.starts_with("Weapon 1")
        || item_type_low.contains("mace")
        || item_type_low.contains("axe")
        || item_type_low.contains("sword")
        || item_type_low.contains("bow")
        || item_type_low.contains("crossbow")
        || item_type_low.contains("wand")
        || item_type_low.contains("staff")
        || item_type_low.contains("spear")
        || item_type_low.contains("quarterstaff")
        || item_type_low.contains("flail")
        || item_type_low.contains("dagger")
        || item_type_low.contains("claw")
        || item_type_low.contains("sceptre")
        || item_type_low.contains("talisman");
    let is_shield = slot.starts_with("Weapon 2")
        && (item_type_low.contains("shield")
            || item_type_low.contains("buckler")
            || item_meta.props.block_chance > 0.0);
    let is_boots = slot == "Boots";
    let is_gloves = slot == "Gloves";
    let is_amulet = slot == "Amulet";
    let is_ring = slot.starts_with("Ring");
    let is_body = slot == "Body Armour";
    let is_helm = slot == "Helmet";
    let is_belt = slot == "Belt";
    let is_unique_item = item_meta.rarity.eq_ignore_ascii_case("unique");

    let has_base_stats = !base_stats.is_empty();
    let hit_chance = stat_val(base_stats, "HitChance");
    let fire_res = stat_val(base_stats, "FireResist");
    let cold_res = stat_val(base_stats, "ColdResist");
    let light_res = stat_val(base_stats, "LightningResist");
    let chaos_res = stat_val(base_stats, "ChaosResist");
    let fire_cap = stat_pos_or(base_stats, "FireResistMax", 75.0);
    let cold_cap = stat_pos_or(base_stats, "ColdResistMax", 75.0);
    let light_cap = stat_pos_or(base_stats, "LightningResistMax", 75.0);

    let is_pinned = |key: &str| pinned_stats.iter().any(|p| p.eq_ignore_ascii_case(key));
    let guide_matched_low: Vec<String> = guide_match
        .map(|gm| {
            gm.matched_affixes
                .iter()
                .map(|ga| ga.to_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let adv_info = parse_advanced_mod_info(candidate_raw);

    let raw_list: Vec<RawMod> = if !item_meta.props.raw_mods.is_empty() {
        item_meta.props.raw_mods.clone()
    } else {
        item_meta
            .props
            .mods
            .iter()
            .map(|l| RawMod {
                line: l.clone(),
                kind: "explicit".to_string(),
            })
            .collect()
    };

    let mut ranked = Vec::with_capacity(raw_list.len());

    for raw in raw_list {
        let line = raw.line.trim().to_string();
        if is_property_line(&line) {
            continue;
        }
        let m = line.to_lowercase();
        let val = first_number(&line);
        let adv = if adv_info.is_empty() {
            None
        } else {
            let lookup_key = normalize_lookup_key(&line);
            adv_info.get(&lookup_key)
        };

        let affix_type = if raw.kind == "explicit" {
            match adv.and_then(|a| a.is_prefix) {
                Some(true) => "PRE".to_string(),
                Some(false) => "SUF".to_string(),
                None => classify_affix_type(&raw.kind, &m).to_string(),
            }
        } else {
            classify_affix_type(&raw.kind, &m).to_string()
        };
        let mod_tier = adv.and_then(|a| a.mod_tier);
        let roll_pct = adv.and_then(|a| a.roll_pct);

        let is_block_recovery =
            m.contains("stun and block recovery") || m.contains("block recovery");
        let is_armour_break = m.contains("armour break") || m.contains("break armour");
        let is_resist_line = m.contains("resistance")
            && !m.contains("penetrates")
            && !m.contains("enemies")
            && !m.contains("enemy");
        let grants_all_ele_res = is_resist_line && m.contains("all elemental resistances");
        let grants_fire_res = is_resist_line
            && (m.contains("fire resistance")
                || (m.contains("resistances") && m.contains("fire")));
        let grants_cold_res = is_resist_line
            && (m.contains("cold resistance")
                || (m.contains("resistances") && m.contains("cold")));
        let grants_light_res = is_resist_line
            && (m.contains("lightning resistance")
                || (m.contains("resistances") && m.contains("lightning")));
        let grants_chaos_res = is_resist_line
            && (m.contains("chaos resistance")
                || (m.contains("resistances") && m.contains("chaos")));
        let resist_elem_count = usize::from(grants_fire_res)
            + usize::from(grants_cold_res)
            + usize::from(grants_light_res)
            + usize::from(grants_chaos_res);
        let is_dual_res = !grants_all_ele_res && resist_elem_count >= 2;
        let downside = is_downside_mod(&m);
        let mut tag = String::new();
        let mut score: i32;

        if downside {
            score = 15;
            tag = "Downside".into();
        } else if m.contains("level of all") {
            score = 96;
            tag = "Chase".into();
        } else if m.contains("movement speed") {
            score = if is_boots {
                if val >= 20.0 { 98 } else { 92 }
            } else {
                86
            };
            if is_boots {
                tag = "Mandatory".into();
            }
        } else if m.contains("armour") && m.contains("elemental") && !is_armour_break {
            score = 94;
            tag = "Chase".into();
        } else if m.contains("spirit") && !m.contains("spirit reservation") {
            score = if is_body || is_amulet {
                if val >= 30.0 { 95 } else { 86 }
            } else {
                88
            };
            tag = "Core".into();
        } else if m.contains("spirit reservation") {
            score = 84;
            tag = "Core".into();
        } else if m.contains("charm slot") && is_belt {
            score = 94;
            tag = "Chase".into();
        } else if m.contains("increased physical damage") && is_weapon {
            score = if val >= 80.0 { 96 } else { 88 };
            tag = "Weapon Core".into();
        } else if m.contains("increased spell damage")
            || m.contains("increased elemental damage")
            || m.contains("increased fire damage")
            || m.contains("increased cold damage")
            || m.contains("increased lightning damage")
            || m.contains("increased chaos damage")
        {
            let is_caster_offhand = slot.starts_with("Weapon 2")
                && (item_type_low.contains("focus") || item_type_low.contains("foci"));
            if is_weapon || is_caster_offhand {
                score = if val >= 60.0 { 92 } else { 85 };
                tag = "Weapon Core".into();
            } else if is_ring || is_amulet || is_gloves {
                score = if val >= 25.0 { 84 } else { 78 };
                tag = "DPS Core".into();
            } else {
                score = 74;
            }
        } else if m.contains("adds ") && m.contains("damage") {
            if is_weapon {
                score = 93;
                tag = "Weapon Core".into();
            } else if is_gloves || is_ring {
                score = 86;
                tag = "DPS Core".into();
            } else {
                score = 78;
            }
        } else if m.contains("maximum life") {
            score = if is_body
                || is_belt
                || is_helm
                || is_shield
                || is_boots
                || is_gloves
                || is_amulet
                || is_ring
            {
                if val >= 70.0 { 91 } else { 84 }
            } else {
                76
            };
            tag = "Core".into();
        } else if m.contains("maximum energy shield")
            || m.contains("to energy shield")
            || m.contains("increased energy shield")
        {
            score = if is_body || is_helm || is_shield {
                82
            } else {
                74
            };
        } else if is_block_recovery {
            score = 38;
        } else if m.contains("block") {
            score = if is_shield { 93 } else { 82 };
            if is_shield {
                tag = "Shield Core".into();
            }
        } else if (m.contains("increased armour") || m.contains("to armour")) && !is_armour_break {
            score = if is_shield {
                92
            } else if is_body || is_helm {
                80
            } else {
                70
            };
            if is_shield {
                tag = "Shield Core".into();
            }
        } else if m.contains("increased evasion") || m.contains("to evasion") {
            score = if is_body || is_helm || is_boots {
                78
            } else {
                68
            };
        } else if grants_all_ele_res {
            score = 92;
            tag = "Res Core".into();
        } else if is_dual_res {
            score = if is_ring || is_belt || is_boots || is_body {
                86
            } else {
                82
            };
            let uncapped_ele_count = usize::from(has_base_stats && grants_fire_res && fire_res < fire_cap)
                + usize::from(has_base_stats && grants_cold_res && cold_res < cold_cap)
                + usize::from(has_base_stats && grants_light_res && light_res < light_cap);
            let fixes_chaos = has_base_stats && grants_chaos_res && chaos_res < 0.0;
            let total_uncapped = uncapped_ele_count + usize::from(fixes_chaos);
            if total_uncapped > 0 {
                let effective_gain = val * (total_uncapped as f64);
                score = (score + if effective_gain >= 25.0 { 12 } else { 7 }).min(98);
                tag = if uncapped_ele_count > 0 {
                    "Fixes Res".into()
                } else {
                    "Fixes Chaos".into()
                };
            } else {
                tag = "Res Core".into();
            }
        } else if grants_fire_res || grants_cold_res || grants_light_res {
            score = if is_ring || is_belt || is_boots || is_body {
                82
            } else {
                78
            };
            // Boost if player is uncapped in this exact element (using dynamic PoB max res!)
            let uncapped = has_base_stats
                && ((grants_fire_res && fire_res < fire_cap)
                    || (grants_cold_res && cold_res < cold_cap)
                    || (grants_light_res && light_res < light_cap));
            if uncapped {
                score += if val >= 25.0 { 12 } else { 7 };
                tag = "Fixes Res".into();
            }
        } else if grants_chaos_res {
            score = if has_base_stats && chaos_res < 0.0 {
                86
            } else {
                78
            };
            if has_base_stats && chaos_res < 0.0 {
                tag = "Fixes Chaos".into();
            }
        } else if m.contains("attack speed") || m.contains("cast speed") {
            score = if is_weapon || is_gloves {
                88
            } else if is_ring || is_amulet {
                82
            } else {
                75
            };
            tag = "DPS Core".into();
        } else if m.contains("critical") {
            score = if is_weapon || is_amulet {
                86
            } else if is_gloves || is_helm {
                80
            } else {
                74
            };
        } else if m.contains("rarity of items") {
            score = 78;
        } else if m.contains("all attributes") {
            score = if is_amulet || is_ring { 82 } else { 74 };
        } else if m.contains("accuracy") {
            if hit_chance > 0.0 && hit_chance < 88.0 {
                score = 86;
                tag = "Fixes Hit".into();
            } else {
                score = 54;
            }
        } else if m.contains("strength") || m.contains("dexterity") || m.contains("intelligence") {
            score = if is_amulet || is_ring { 64 } else { 56 };
        } else if m.contains("leech") || m.contains("life regeneration") || m.contains("regenerate") {
            score = 62;
        } else if m.contains("mana regeneration")
            || m.contains("maximum mana")
            || m.contains("on kill")
            || m.contains("on hit")
            || m.contains("recoup")
        {
            score = 58;
        } else if m.contains("area of effect") || m.contains("skill effect duration") {
            score = 66;
        } else if m.contains("stun threshold") || m.contains("ailment threshold") {
            score = 56;
        } else if m.contains("light radius") {
            score = 42;
        } else if m.contains("thorns")
            || m.contains("attribute requirements")
            || m.contains("stun duration")
        {
            score = 32;
        } else if is_unique_item {
            // Unique-exclusive special mechanics deserve Unique Orange!
            score = 93;
            tag = "Unique".into();
        } else {
            score = 50;
        }

        if !downside {
            // 2. Player-pinned build stats promotion
            if (is_pinned("light_radius") && m.contains("light radius"))
                || (is_pinned("spirit") && m.contains("spirit"))
                || (is_pinned("armour") && m.contains("armour") && !is_armour_break)
                || (is_pinned("ele_armour")
                    && m.contains("armour")
                    && m.contains("elemental")
                    && !is_armour_break)
                || (is_pinned("block") && m.contains("block") && !is_block_recovery)
                || (is_pinned("es") && m.contains("energy shield"))
                || (is_pinned("crit") && m.contains("critical"))
                || (is_pinned("leech") && m.contains("leech"))
                || (is_pinned("rarity") && m.contains("rarity"))
                || (is_pinned("thorns") && m.contains("thorns"))
            {
                score = (score + 18).min(99);
                if tag.is_empty() {
                    tag = "Pinned".into();
                }
            }

            // 3. Active Guide slot-goal boost
            if !guide_matched_low.is_empty() {
                let is_ele_res_mod =
                    grants_all_ele_res || grants_fire_res || grants_cold_res || grants_light_res;
                let hits_guide = guide_matched_low.iter().any(|gl| {
                    (gl.contains("life") && m.contains("maximum life"))
                        || (gl.contains("armour") && m.contains("armour") && !is_armour_break)
                        || (gl.contains("block") && m.contains("block") && !is_block_recovery)
                        || (gl.contains("movement") && m.contains("movement speed"))
                        || (gl.contains("fire") && grants_fire_res)
                        || (gl.contains("cold") && grants_cold_res)
                        || (gl.contains("lightning") && grants_light_res)
                        || (gl.contains("elemental res") && is_ele_res_mod)
                        || (gl.contains("chaos") && grants_chaos_res)
                        || (gl.contains("spirit") && m.contains("spirit"))
                        || (gl.contains("attack speed") && m.contains("attack speed"))
                        || (gl.contains("skill") && m.contains("level of all"))
                        || (gl.contains("physical") && m.contains("physical damage"))
                        || (gl.contains("strength") && m.contains("strength"))
                        || (gl.contains("light radius") && m.contains("light radius"))
                });
                if hits_guide {
                    score = (score + 10).min(99);
                    if tag.is_empty() || tag == "Core" {
                        tag = "Guide".into();
                    }
                }
            }
        }

        // Map priority score -> PoE rarity importance color tier
        let tier = if score >= 90 {
            "unique"
        } else if score >= 72 {
            "rare"
        } else if score >= 45 {
            "magic"
        } else {
            "normal"
        };

        ranked.push(RankedAffix {
            text: line,
            affix_type,
            tier: tier.to_string(),
            priority: score,
            tag,
            mod_tier,
            roll_pct,
        });
    }

    // Order highest importance first; tie-break: PRE -> SUF -> FRAC -> CRAFT -> IMP -> RUNE
    ranked.sort_by(|a, b| {
        b.priority.cmp(&a.priority).then_with(|| {
            let ord = |t: &str| match t {
                "PRE" => 0,
                "SUF" => 1,
                "FRAC" => 2,
                "CRAFT" => 3,
                "IMP" => 4,
                "RUNE" => 5,
                "ENC" => 6,
                _ => 7,
            };
            ord(&a.affix_type).cmp(&ord(&b.affix_type))
        })
    });

    ranked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ItemProps;

    #[test]
    fn first_number_handles_negative_and_decimal() {
        assert_eq!(first_number("-20% to Fire Resistance"), -20.0);
        assert_eq!(first_number("Adds 4.5 to 9 Physical Damage"), 4.5);
        assert_eq!(first_number("No numbers here"), 0.0);
    }

    #[test]
    fn downside_mods_are_penalized_not_promoted() {
        let meta = ItemMeta {
            rarity: "Unique".into(),
            props: ItemProps {
                raw_mods: vec![
                    RawMod {
                        line: "-20% to Fire Resistance".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "5% reduced Movement Speed".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "15% reduced Spirit Reservation".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut base = HashMap::new();
        base.insert("FireResist".into(), 40.0);
        let ranked = rank_item_affixes("Boots", &meta, &base, &[], None, "");
        let fire = ranked.iter().find(|r| r.text.contains("Fire")).unwrap();
        assert_eq!(fire.tag, "Downside");
        assert!(fire.priority <= 25);
        let ms = ranked.iter().find(|r| r.text.contains("Movement")).unwrap();
        assert_eq!(ms.tag, "Downside");
        assert!(ms.priority <= 25);
        let spirit = ranked.iter().find(|r| r.text.contains("Spirit")).unwrap();
        assert_ne!(spirit.tag, "Downside");
        assert!(spirit.priority >= 80);
    }

    #[test]
    fn parses_alt_ctrl_c_tiers_and_roll_pct() {
        let raw = r#"Item Class: Rings
Rarity: Rare
Storm Coil
Iron Ring
--------
{ Prefix Modifier "Vigorous" (Tier: 1) — Life }
+75(70-80) to maximum Life
{ Suffix Modifier "of the Volcano" (Tier: 2) — Elemental, Fire, Resistance }
+40(36-41)% to Fire Resistance
"#;
        let meta = ItemMeta {
            rarity: "Rare".into(),
            props: ItemProps {
                raw_mods: vec![
                    RawMod {
                        line: "+75 to maximum Life".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "+40% to Fire Resistance".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let ranked = rank_item_affixes("Ring 1", &meta, &HashMap::new(), &[], None, raw);
        let life = ranked.iter().find(|r| r.text.contains("Life")).unwrap();
        assert_eq!(life.affix_type, "PRE");
        assert_eq!(life.mod_tier, Some(1));
        assert_eq!(life.roll_pct, Some(50));
        let fire = ranked.iter().find(|r| r.text.contains("Fire")).unwrap();
        assert_eq!(fire.affix_type, "SUF");
        assert_eq!(fire.mod_tier, Some(2));
        assert_eq!(fire.roll_pct, Some(80));
        assert_eq!(
            count_open_affixes("Rare", "Ring", &ranked, raw),
            (Some(2), Some(2))
        );
    }

    #[test]
    fn count_open_affixes_handles_hybrid_two_line_prefix_and_unclassified_mods() {
        let raw_hybrid = r#"Item Class: Two Hand Maces
Rarity: Rare
Titan Maul
Cultist Greathammer
--------
{ Prefix Modifier "Dictator's" (Tier: 1) — Damage, Physical, Attack }
79(75-79)% increased Physical Damage
+195(175-200) to Accuracy Rating
{ Suffix Modifier "of the Furnace" (Tier: 1) — Elemental, Fire, Resistance }
+44(41-45)% to Fire Resistance
"#;
        let meta = ItemMeta {
            rarity: "Rare".into(),
            item_type: "Two Hand Mace".into(),
            props: ItemProps {
                raw_mods: vec![
                    RawMod {
                        line: "79% increased Physical Damage".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "+195 to Accuracy Rating".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "+44% to Fire Resistance".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let ranked = rank_item_affixes("Weapon 1", &meta, &HashMap::new(), &[], None, raw_hybrid);
        // 2-line hybrid prefix counts as 1 prefix (2 open), plus 1 suffix (2 open)
        assert_eq!(
            count_open_affixes("Rare", "Two Hand Mace", &ranked, raw_hybrid),
            (Some(2), Some(2))
        );

        // Non-advanced item with an unclassified "MOD" explicit line must not inflate open slots
        let unknown_meta = ItemMeta {
            rarity: "Rare".into(),
            props: ItemProps {
                raw_mods: vec![
                    RawMod {
                        line: "+60 to maximum Life".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "15% increased Projectile Speed".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let ranked_unknown = rank_item_affixes("Bow", &unknown_meta, &HashMap::new(), &[], None, "");
        assert!(ranked_unknown.iter().any(|r| r.affix_type == "MOD"));
        assert_eq!(
            count_open_affixes("Rare", "Bow", &ranked_unknown, ""),
            (None, None)
        );
    }

    #[test]
    fn property_line_filters_metadata_and_keeps_mods() {
        assert!(is_property_line("Corrupted"));
        assert!(is_property_line("Unidentified"));
        assert!(is_property_line("Sockets: S S"));
        assert!(is_property_line("Radius: Large"));
        assert!(is_property_line("Note: ~price 10 exalted"));
        assert!(!is_property_line("Grants Skill: Level 10 Herald of Ice"));
        assert!(!is_property_line("Weapon Set 1: +15% increased Damage"));
    }

    #[test]
    fn poe2_prefix_suffix_classification() {
        assert_eq!(
            classify_affix_type("explicit", "50% increased physical damage and +80 to accuracy rating"),
            "PRE"
        );
        assert_eq!(
            classify_affix_type("explicit", "24% increased block chance"),
            "PRE"
        );
        assert_eq!(classify_affix_type("crafted", "+20% to fire resistance"), "CRAFT");
        assert_eq!(
            classify_affix_type("explicit", "22% increased stun and block recovery"),
            "SUF"
        );
    }

    #[test]
    fn stun_and_block_recovery_armour_break_and_downside_refinements() {
        let shield_meta = ItemMeta {
            rarity: "Rare".into(),
            item_type: "Shield".into(),
            props: ItemProps {
                block_chance: 26.0,
                raw_mods: vec![
                    RawMod {
                        line: "22% increased Stun and Block Recovery".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "25% increased Armour Break".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "+40% to Fire Resistance".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        // Empty base_stats must NOT falsely tag "Fixes Res", and pinned block/armour must not promote
        // Stun & Block Recovery or Armour Break.
        let pinned = vec!["block".to_string(), "armour".to_string()];
        let ranked = rank_item_affixes("Weapon 2", &shield_meta, &HashMap::new(), &pinned, None, "");

        let sbr = ranked
            .iter()
            .find(|r| r.text.contains("Stun and Block Recovery"))
            .unwrap();
        assert_eq!(sbr.affix_type, "SUF");
        assert_eq!(sbr.priority, 38);
        assert_ne!(sbr.tag, "Shield Core");

        let ab = ranked
            .iter()
            .find(|r| r.text.contains("Armour Break"))
            .unwrap();
        assert_ne!(ab.tag, "Shield Core");
        assert!(ab.priority < 70);

        let fire = ranked
            .iter()
            .find(|r| r.text.contains("Fire Resistance"))
            .unwrap();
        assert_ne!(fire.tag, "Fixes Res");

        // Spell / Elemental damage scoring & Requires: property line
        assert!(is_property_line("Requires: Level 65, 120 Str"));
        let wand_meta = ItemMeta {
            rarity: "Rare".into(),
            item_type: "Wand".into(),
            props: ItemProps {
                raw_mods: vec![RawMod {
                    line: "85% increased Spell Damage".into(),
                    kind: "explicit".into(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let wand_ranked = rank_item_affixes("Weapon 1", &wand_meta, &HashMap::new(), &[], None, "");
        assert_eq!(wand_ranked[0].affix_type, "PRE");
        assert!(wand_ranked[0].priority >= 90);
        assert_eq!(wand_ranked[0].tag, "Weapon Core");

        // Tightened downside detection
        assert!(!is_downside_mod("15% reduced flask charges used"));
        assert!(!is_downside_mod("20% reduced charm charges used"));
        assert!(is_downside_mod("15% reduced cooldown recovery rate"));
        assert!(is_downside_mod(
            "25% less damage against rare and unique enemies"
        ));
    }

    #[test]
    fn dual_resist_lines_score_boost_uncapped_and_match_guide() {
        let meta = ItemMeta {
            rarity: "Rare".into(),
            props: ItemProps {
                raw_mods: vec![
                    RawMod {
                        line: "+18% to Fire and Cold Resistances".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "+18% to Fire and Chaos Resistances".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "+18% to Cold and Lightning Resistances".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };

        // 1. Uncapped Fire & Cold (50/75), negative Chaos (-20), capped Lightning (75/75)
        let mut base = HashMap::new();
        base.insert("FireResist".into(), 50.0);
        base.insert("ColdResist".into(), 50.0);
        base.insert("LightningResist".into(), 75.0);
        base.insert("ChaosResist".into(), -20.0);
        base.insert("FireResistMax".into(), 75.0);
        base.insert("ColdResistMax".into(), 75.0);
        base.insert("LightningResistMax".into(), 75.0);

        let ranked = rank_item_affixes("Ring 1", &meta, &base, &[], None, "");
        let fire_cold = ranked
            .iter()
            .find(|r| r.text.contains("Fire and Cold"))
            .unwrap();
        assert_eq!(fire_cold.affix_type, "SUF");
        assert_eq!(fire_cold.tag, "Fixes Res");
        assert!(
            fire_cold.priority >= 95,
            "dual uncapped res should reach S-tier, got {}",
            fire_cold.priority
        );

        let fire_chaos = ranked
            .iter()
            .find(|r| r.text.contains("Fire and Chaos"))
            .unwrap();
        assert_eq!(fire_chaos.affix_type, "SUF");
        assert_eq!(fire_chaos.tag, "Fixes Res");
        assert!(fire_chaos.priority >= 95);

        let cold_light = ranked
            .iter()
            .find(|r| r.text.contains("Cold and Lightning"))
            .unwrap();
        assert_eq!(cold_light.tag, "Fixes Res");
        assert!(cold_light.priority >= 90);

        // 2. When Fire is capped (75/75) and Chaos is negative (-20%), Fire+Chaos tags "Fixes Chaos"
        let mut chaos_only_base = base.clone();
        chaos_only_base.insert("FireResist".into(), 75.0);
        chaos_only_base.insert("ColdResist".into(), 75.0);
        let ranked_chaos = rank_item_affixes("Ring 1", &meta, &chaos_only_base, &[], None, "");
        let fc_chaos = ranked_chaos
            .iter()
            .find(|r| r.text.contains("Fire and Chaos"))
            .unwrap();
        assert_eq!(fc_chaos.tag, "Fixes Chaos");
        assert!(fc_chaos.priority >= 90);

        // 3. Guide matching boosts dual-resist lines when all resists are already capped
        let mut capped = chaos_only_base.clone();
        capped.insert("ChaosResist".into(), 30.0);
        let guide = GuideItemMatch {
            matched_affixes: vec!["Chaos Resistance".into(), "Elemental Resistances".into()],
            ..Default::default()
        };
        let ranked_no_guide = rank_item_affixes("Ring 1", &meta, &capped, &[], None, "");
        let ranked_guide = rank_item_affixes("Ring 1", &meta, &capped, &[], Some(&guide), "");
        let fc_no_g = ranked_no_guide
            .iter()
            .find(|r| r.text.contains("Fire and Chaos"))
            .unwrap();
        let fc_g = ranked_guide
            .iter()
            .find(|r| r.text.contains("Fire and Chaos"))
            .unwrap();
        assert!(
            fc_g.priority >= fc_no_g.priority + 10,
            "guide boost should raise dual-res priority: {} vs {}",
            fc_g.priority,
            fc_no_g.priority
        );
    }
}
