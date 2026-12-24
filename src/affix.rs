use crate::types::{GuideItemMatch, ItemMeta, RankedAffix};
use std::collections::HashMap;

#[inline]
pub(crate) fn starts_with_ascii_ci(haystack: &str, prefix_lower: &str) -> bool {
    haystack
        .as_bytes()
        .get(..prefix_lower.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix_lower.as_bytes()))
}

#[inline]
pub(crate) fn ends_with_ascii_ci(haystack: &str, suffix_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let s = suffix_lower.as_bytes();
    h.len() >= s.len() && h[h.len() - s.len()..].eq_ignore_ascii_case(s)
}

#[inline]
pub(crate) fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let n = needle_lower.as_bytes();
    let h = haystack.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    let first = n[0];
    let first_upper = first.to_ascii_uppercase();
    let limit = h.len() - n.len();
    let mut i = 0;
    while i <= limit {
        let b = h[i];
        if (b == first || b == first_upper) && h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return true;
        }
        i += 1;
    }
    false
}

#[inline]
fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let n = needle_lower.as_bytes();
    let h = haystack.as_bytes();
    if n.is_empty() {
        return Some(0);
    }
    if n.len() > h.len() {
        return None;
    }
    let first = n[0];
    let first_upper = first.to_ascii_uppercase();
    let limit = h.len() - n.len();
    let mut i = 0;
    while i <= limit {
        let b = h[i];
        if (b == first || b == first_upper) && h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[inline]
pub(crate) fn lowercase_into(src: &str, dst: &mut String) {
    dst.clear();
    if src.is_ascii() {
        dst.push_str(src);
        dst.make_ascii_lowercase();
    } else {
        for ch in src.chars() {
            for lc in ch.to_lowercase() {
                dst.push(lc);
            }
        }
    }
}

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
    if l.eq_ignore_ascii_case("corrupted")
        || l.eq_ignore_ascii_case("twice corrupted")
        || l.eq_ignore_ascii_case("mirrored")
        || l.eq_ignore_ascii_case("unidentified")
        || l.eq_ignore_ascii_case("sanctified")
        || l.eq_ignore_ascii_case("desecrated prefix")
        || l.eq_ignore_ascii_case("desecrated suffix")
        || l.eq_ignore_ascii_case("split")
        || l.eq_ignore_ascii_case("synthesised")
        || l.eq_ignore_ascii_case("relic")
    {
        return true;
    }
    if l.ends_with(':')
        || starts_with_ascii_ci(l, "requires ")
        || starts_with_ascii_ci(l, "requires:")
        || starts_with_ascii_ci(l, "requirements")
        || starts_with_ascii_ci(l, "item level")
        || starts_with_ascii_ci(l, "item class")
        || starts_with_ascii_ci(l, "rarity:")
        || starts_with_ascii_ci(l, "sockets:")
        || starts_with_ascii_ci(l, "note:")
        || starts_with_ascii_ci(l, "limited to:")
        || starts_with_ascii_ci(l, "quality:")
        || starts_with_ascii_ci(l, "catalyst:")
        || starts_with_ascii_ci(l, "charm slots:")
        || starts_with_ascii_ci(l, "radius:")
        || starts_with_ascii_ci(l, "place into an allocated")
        || starts_with_ascii_ci(l, "right click to")
    {
        return true;
    }
    if let Some((key, val)) = l.split_once(':') {
        let key_t = key.trim();
        // Genuine modifier prefixes with colons
        if starts_with_ascii_ci(key_t, "grants")
            || starts_with_ascii_ci(key_t, "allocates")
            || starts_with_ascii_ci(key_t, "bonded")
            || starts_with_ascii_ci(key_t, "weapon set")
            || starts_with_ascii_ci(key_t, "while ")
            || starts_with_ascii_ci(key_t, "on ")
            || starts_with_ascii_ci(key_t, "when ")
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
        || (m.contains("to level of") && (m.contains("skill") || m.contains("gem")))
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
/// returning `(cleaned_lowercase_line, average_roll_pct)` in a single pass with minimal allocation.
fn strip_ranges_and_compute_roll(line: &str) -> (String, Option<u8>) {
    let mut norm = String::with_capacity(line.len());
    let mut pct_sum = 0.0f64;
    let mut pct_count = 0u32;

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut pending_space = false;

    while i < len {
        if bytes[i] == b'('
            && let Some(rel_end) = line[i + 1..].find(')')
        {
            let inner = &line[i + 1..i + 1 + rel_end];
            if let Some((lo_s, hi_s)) = split_numeric_range(inner) {
                if let (Ok(lo), Ok(hi)) = (lo_s.parse::<f64>(), hi_s.parse::<f64>()) {
                    if let Some(val) = trailing_number(&norm) {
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
            } else if inner.parse::<f64>().is_ok()
                || inner.eq_ignore_ascii_case("implicit")
                || inner.eq_ignore_ascii_case("fractured")
                || inner.eq_ignore_ascii_case("crafted")
                || inner.eq_ignore_ascii_case("enchant")
                || inner.eq_ignore_ascii_case("rune")
                || inner.eq_ignore_ascii_case("desecrated")
                || inner.eq_ignore_ascii_case("augmented")
                || inner.eq_ignore_ascii_case("unscalable")
            {
                i += rel_end + 2;
                continue;
            }
        }
        let b = bytes[i];
        if b < 128 {
            if b.is_ascii_whitespace() {
                if !norm.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    norm.push(' ');
                    pending_space = false;
                }
                norm.push(b.to_ascii_lowercase() as char);
            }
            i += 1;
        } else {
            let ch = line[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                if !norm.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    norm.push(' ');
                    pending_space = false;
                }
                for lc in ch.to_lowercase() {
                    norm.push(lc);
                }
            }
            i += ch.len_utf8();
        }
    }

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
            cur_prefix = if contains_ascii_ci(l, "prefix modifier") {
                Some(true)
            } else if contains_ascii_ci(l, "suffix modifier") {
                Some(false)
            } else {
                None
            };
            cur_tier = find_ascii_ci(l, "(tier:").and_then(|pos| {
                let rest = l[pos + 6..].trim_start();
                let end = rest
                    .bytes()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                rest[..end].parse::<u8>().ok()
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

fn normalize_lookup_key_into(line: &str, out: &mut String) {
    out.clear();
    if !line.contains('(') && !line.contains("  ") && !line.contains('\t') {
        lowercase_into(line, out);
        return;
    }
    let (norm, _) = strip_ranges_and_compute_roll(line);
    out.push_str(&norm);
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
            if contains_ascii_ci(l, "prefix modifier") {
                pre = pre.saturating_add(1);
                found_any = true;
            } else if contains_ascii_ci(l, "suffix modifier") {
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
        if contains_ascii_ci(item_type, "jewel") {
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
    let mut low_buf = String::new();
    for af in ranked {
        match af.affix_type.as_str() {
            "PRE" => pre = pre.saturating_add(1),
            "SUF" => suf = suf.saturating_add(1),
            "FRAC" | "CRAFT" => {
                // Fractured/crafted affixes still occupy a prefix or suffix slot!
                lowercase_into(&af.text, &mut low_buf);
                match classify_affix_type("explicit", &low_buf) {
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
    let itype = item_meta.item_type.as_str();
    let is_weapon = slot.starts_with("Weapon 1")
        || contains_ascii_ci(itype, "mace")
        || contains_ascii_ci(itype, "axe")
        || contains_ascii_ci(itype, "sword")
        || contains_ascii_ci(itype, "bow")
        || contains_ascii_ci(itype, "crossbow")
        || contains_ascii_ci(itype, "wand")
        || contains_ascii_ci(itype, "staff")
        || contains_ascii_ci(itype, "spear")
        || contains_ascii_ci(itype, "quarterstaff")
        || contains_ascii_ci(itype, "flail")
        || contains_ascii_ci(itype, "dagger")
        || contains_ascii_ci(itype, "claw")
        || contains_ascii_ci(itype, "sceptre")
        || contains_ascii_ci(itype, "talisman");
    let is_shield = slot.starts_with("Weapon 2")
        && (contains_ascii_ci(itype, "shield")
            || contains_ascii_ci(itype, "buckler")
            || item_meta.props.block_chance > 0.0);
    let is_caster_offhand = slot.starts_with("Weapon 2")
        && (contains_ascii_ci(itype, "focus") || contains_ascii_ci(itype, "foci"));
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
    let guide_matched: &[String] = guide_match
        .map(|gm| gm.matched_affixes.as_slice())
        .unwrap_or(&[]);

    let adv_info = parse_advanced_mod_info(candidate_raw);

    let use_raw_mods = !item_meta.props.raw_mods.is_empty();
    let total_mods = if use_raw_mods {
        item_meta.props.raw_mods.len()
    } else {
        item_meta.props.mods.len()
    };

    let mut ranked = Vec::with_capacity(total_mods);
    let mut m_buf = String::with_capacity(64);
    let mut lookup_buf = String::new();

    for idx in 0..total_mods {
        let (raw_line, raw_kind): (&str, &str) = if use_raw_mods {
            let rm = &item_meta.props.raw_mods[idx];
            (rm.line.as_str(), rm.kind.as_str())
        } else {
            (item_meta.props.mods[idx].as_str(), "explicit")
        };
        let line_trimmed = raw_line.trim();
        if is_property_line(line_trimmed) {
            continue;
        }
        lowercase_into(line_trimmed, &mut m_buf);
        let m = m_buf.as_str();
        let val = first_number(line_trimmed);
        let adv = if adv_info.is_empty() {
            None
        } else {
            normalize_lookup_key_into(line_trimmed, &mut lookup_buf);
            adv_info.get(&lookup_buf)
        };

        let affix_type_str: &'static str = if raw_kind == "explicit" {
            match adv.and_then(|a| a.is_prefix) {
                Some(true) => "PRE",
                Some(false) => "SUF",
                None => classify_affix_type(raw_kind, m),
            }
        } else {
            classify_affix_type(raw_kind, m)
        };
        let mod_tier = adv.and_then(|a| a.mod_tier);
        let roll_pct = adv.and_then(|a| a.roll_pct);

        let is_block_recovery =
            m.contains("stun and block recovery") || m.contains("block recovery");
        let is_armour_break = m.contains("armour break") || m.contains("break armour");
        let is_minion_line = m.starts_with("minions ")
            || m.contains("minions have ")
            || m.contains("minions gain ")
            || m.contains("minions deal ");
        let is_skill_level_mod = m.contains("level of all")
            || (m.contains("to level of") && (m.contains("skill") || m.contains("gem")));
        let is_resist_line = m.contains("resistance")
            && !is_minion_line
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
        let downside = is_downside_mod(m);
        let mut tag: &'static str = "";
        let mut score: i32;

        if downside {
            score = 15;
            tag = "Downside";
        } else if is_skill_level_mod {
            score = 96;
            tag = "Chase";
        } else if m.contains("movement speed") {
            score = if is_boots {
                if val >= 20.0 { 98 } else { 92 }
            } else {
                86
            };
            if is_boots {
                tag = "Mandatory";
            }
        } else if m.contains("armour") && m.contains("elemental") && !is_armour_break {
            score = 94;
            tag = "Chase";
        } else if m.contains("spirit") && !m.contains("spirit reservation") {
            score = if is_body || is_amulet {
                if val >= 30.0 { 95 } else { 86 }
            } else {
                88
            };
            tag = "Core";
        } else if m.contains("spirit reservation") {
            score = 84;
            tag = "Core";
        } else if m.contains("charm slot") && is_belt {
            score = 94;
            tag = "Chase";
        } else if m.contains("increased physical damage") && is_weapon {
            score = if val >= 80.0 { 96 } else { 88 };
            tag = "Weapon Core";
        } else if m.contains("increased spell damage")
            || m.contains("increased elemental damage")
            || m.contains("increased fire damage")
            || m.contains("increased cold damage")
            || m.contains("increased lightning damage")
            || m.contains("increased chaos damage")
        {
            if is_weapon || is_caster_offhand {
                score = if val >= 60.0 { 92 } else { 85 };
                tag = "Weapon Core";
            } else if is_ring || is_amulet || is_gloves {
                score = if val >= 25.0 { 84 } else { 78 };
                tag = "DPS Core";
            } else {
                score = 74;
            }
        } else if m.contains("adds ") && m.contains("damage") {
            if is_weapon {
                score = 93;
                tag = "Weapon Core";
            } else if is_gloves || is_ring {
                score = 86;
                tag = "DPS Core";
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
            tag = "Core";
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
                tag = "Shield Core";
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
                tag = "Shield Core";
            }
        } else if m.contains("increased evasion") || m.contains("to evasion") {
            score = if is_body || is_helm || is_boots {
                78
            } else {
                68
            };
        } else if grants_all_ele_res {
            score = 92;
            tag = "Res Core";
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
                    "Fixes Res"
                } else {
                    "Fixes Chaos"
                };
            } else {
                tag = "Res Core";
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
                tag = "Fixes Res";
            }
        } else if grants_chaos_res {
            score = if has_base_stats && chaos_res < 0.0 {
                86
            } else {
                78
            };
            if has_base_stats && chaos_res < 0.0 {
                tag = "Fixes Chaos";
            }
        } else if m.contains("attack speed") || m.contains("cast speed") {
            score = if is_weapon || is_gloves {
                88
            } else if is_ring || is_amulet {
                82
            } else {
                75
            };
            tag = "DPS Core";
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
                tag = "Fixes Hit";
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
            tag = "Unique";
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
                    tag = "Pinned";
                }
            }

            // 3. Active Guide slot-goal boost (covers all humanized PoE 2 guide affix tags)
            if !guide_matched.is_empty() {
                let is_ele_res_mod =
                    grants_all_ele_res || grants_fire_res || grants_cold_res || grants_light_res;
                let hits_guide = guide_matched.iter().any(|ga| {
                    guide_affix_matches_mod(
                        ga,
                        m,
                        is_minion_line,
                        is_armour_break,
                        is_block_recovery,
                        is_skill_level_mod,
                        grants_all_ele_res,
                        grants_fire_res,
                        grants_cold_res,
                        grants_light_res,
                        grants_chaos_res,
                        is_ele_res_mod,
                    )
                });
                if hits_guide {
                    score = (score + 10).min(99);
                    if tag.is_empty() || tag == "Core" {
                        tag = "Guide";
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
            text: line_trimmed.to_string(),
            affix_type: affix_type_str.to_string(),
            tier: tier.to_string(),
            priority: score,
            tag: tag.to_string(),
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

#[allow(clippy::too_many_arguments)]
fn guide_affix_matches_mod(
    guide_tag: &str,
    m: &str,
    is_minion_line: bool,
    is_armour_break: bool,
    is_block_recovery: bool,
    is_skill_level_mod: bool,
    grants_all_ele_res: bool,
    grants_fire_res: bool,
    grants_cold_res: bool,
    grants_light_res: bool,
    grants_chaos_res: bool,
    is_ele_res_mod: bool,
) -> bool {
    let g = guide_tag.trim();
    if is_minion_line
        && !g.eq_ignore_ascii_case("Minion Damage")
        && !g.eq_ignore_ascii_case("+Minion Skill Levels")
        && !g.eq_ignore_ascii_case("+Skill Levels")
    {
        return false;
    }
    if g.eq_ignore_ascii_case("Armour applies to Ele") {
        return m.contains("armour") && m.contains("elemental") && !is_armour_break;
    }
    if g.eq_ignore_ascii_case("Armour") {
        return m.contains("armour") && !is_armour_break;
    }
    if g.eq_ignore_ascii_case("Maximum Life") {
        return m.contains("maximum life");
    }
    if g.eq_ignore_ascii_case("Maximum Mana") {
        return m.contains("maximum mana");
    }
    if g.eq_ignore_ascii_case("Energy Shield") {
        return m.contains("energy shield");
    }
    if g.eq_ignore_ascii_case("Evasion") {
        return m.contains("evasion");
    }
    if g.eq_ignore_ascii_case("Block Chance") {
        return m.contains("block") && !is_block_recovery;
    }
    if g.eq_ignore_ascii_case("Deflection") {
        return m.contains("deflect");
    }
    if g.eq_ignore_ascii_case("Movement Speed") {
        return m.contains("movement speed");
    }
    if g.eq_ignore_ascii_case("Spirit") {
        return m.contains("spirit");
    }
    if g.eq_ignore_ascii_case("Charm Slots") {
        return m.contains("charm slot");
    }
    if g.eq_ignore_ascii_case("Fire Resistance") {
        return grants_fire_res || grants_all_ele_res;
    }
    if g.eq_ignore_ascii_case("Cold Resistance") {
        return grants_cold_res || grants_all_ele_res;
    }
    if g.eq_ignore_ascii_case("Lightning Resistance") {
        return grants_light_res || grants_all_ele_res;
    }
    if g.eq_ignore_ascii_case("Chaos Resistance") {
        return grants_chaos_res;
    }
    if g.eq_ignore_ascii_case("Elemental Resistances") {
        return is_ele_res_mod;
    }
    if g.eq_ignore_ascii_case("Attack Speed") {
        return m.contains("attack speed") || m.contains("skill speed");
    }
    if g.eq_ignore_ascii_case("Cast Speed") {
        return m.contains("cast speed") || m.contains("skill speed");
    }
    if g.eq_ignore_ascii_case("Cooldown Recovery") {
        return m.contains("cooldown recovery");
    }
    if g.eq_ignore_ascii_case("Projectile Speed") {
        return m.contains("projectile speed");
    }
    if g.eq_ignore_ascii_case("Critical Chance") {
        return (m.contains("critical hit chance")
            || m.contains("critical strike chance")
            || m.contains("critical spell chance"))
            && !m.contains("enemies")
            && !m.contains("enemy");
    }
    if g.eq_ignore_ascii_case("Critical Damage") {
        return (m.contains("critical damage") || m.contains("critical strike multiplier"))
            && !m.contains("damage from critical")
            && !m.contains("enemies")
            && !m.contains("enemy");
    }
    if g.eq_ignore_ascii_case("Accuracy") {
        return m.contains("accuracy");
    }
    if g.eq_ignore_ascii_case("Physical Damage") {
        return m.contains("physical damage");
    }
    if g.eq_ignore_ascii_case("Elemental Damage") {
        return m.contains("elemental damage")
            || m.contains("fire damage")
            || m.contains("cold damage")
            || m.contains("lightning damage");
    }
    if g.eq_ignore_ascii_case("Spell Damage") {
        return m.contains("spell damage");
    }
    if g.eq_ignore_ascii_case("Minion Damage") {
        return m.contains("minion")
            && (m.contains("damage") || m.contains("attack and cast speed"));
    }
    if g.eq_ignore_ascii_case("Damage over Time") {
        return m.contains("damage over time")
            || (m.contains("bleed") && m.contains("damage"))
            || (m.contains("bleeding") && m.contains("damage"))
            || (m.contains("poison") && m.contains("damage"))
            || (m.contains("ignite") && m.contains("damage"))
            || (m.contains("magnitude of")
                && (m.contains("bleed")
                    || m.contains("poison")
                    || m.contains("ignite")
                    || m.contains("ailment")));
    }
    if g.eq_ignore_ascii_case("Gain Extra Damage") {
        return m.contains("gain ") && m.contains("as extra ") && m.contains("damage");
    }
    let is_all_skills = m.contains("all skills") || m.contains("all skill gems");
    if g.eq_ignore_ascii_case("+Melee Skill Levels") {
        return is_skill_level_mod && (m.contains("melee") || is_all_skills);
    }
    if g.eq_ignore_ascii_case("+Spell Skill Levels") {
        return is_skill_level_mod && (m.contains("spell") || is_all_skills);
    }
    if g.eq_ignore_ascii_case("+Minion Skill Levels") {
        return is_skill_level_mod && (m.contains("minion") || is_all_skills);
    }
    if g.eq_ignore_ascii_case("+Projectile Skill Levels") {
        return is_skill_level_mod && (m.contains("projectile") || is_all_skills);
    }
    if g.eq_ignore_ascii_case("+Skill Levels") {
        return is_skill_level_mod;
    }
    if g.eq_ignore_ascii_case("All Attributes") {
        return m.contains("all attributes");
    }
    if g.eq_ignore_ascii_case("Strength") {
        return m.contains("strength") || m.contains("all attributes");
    }
    if g.eq_ignore_ascii_case("Dexterity") {
        return m.contains("dexterity") || m.contains("all attributes");
    }
    if g.eq_ignore_ascii_case("Intelligence") {
        return m.contains("intelligence") || m.contains("all attributes");
    }
    if g.eq_ignore_ascii_case("Light Radius") {
        return m.contains("light radius");
    }
    if g.eq_ignore_ascii_case("Life Regen") {
        return (m.contains("regenerate") || m.contains("life regeneration")) && m.contains("life");
    }
    if g.eq_ignore_ascii_case("Life Leech") {
        return m.contains("leech") && m.contains("life");
    }
    if g.eq_ignore_ascii_case("Mana Regen") {
        return m.contains("mana regeneration")
            || (m.contains("regenerate") && m.contains("mana"));
    }
    if g.eq_ignore_ascii_case("Mana Leech") {
        return m.contains("leech") && m.contains("mana");
    }
    if g.eq_ignore_ascii_case("Recoup") {
        return m.contains("recoup");
    }
    if g.eq_ignore_ascii_case("Item Rarity") {
        return m.contains("rarity of items");
    }
    if g.eq_ignore_ascii_case("Area of Effect") {
        return m.contains("area of effect");
    }
    if g.eq_ignore_ascii_case("Thorns") {
        return m.contains("thorns");
    }
    if g.eq_ignore_ascii_case("Stun") {
        return m.contains("stun") && !is_block_recovery;
    }

    // Fallback substring matches for custom / legacy guide tags
    (contains_ascii_ci(g, "life") && m.contains("maximum life"))
        || (contains_ascii_ci(g, "armour") && m.contains("armour") && !is_armour_break)
        || (contains_ascii_ci(g, "block") && m.contains("block") && !is_block_recovery)
        || (contains_ascii_ci(g, "movement") && m.contains("movement speed"))
        || (contains_ascii_ci(g, "skill") && is_skill_level_mod)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RawMod;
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

    #[test]
    fn guide_highlighting_covers_all_expanded_poe2_affix_tags() {
        let cases: &[(&str, &str)] = &[
            ("Energy Shield", "+85 to maximum Energy Shield"),
            ("Evasion", "45% increased Evasion Rating"),
            ("Cast Speed", "16% increased Cast Speed"),
            ("Critical Chance", "25% increased Critical Hit Chance"),
            ("Critical Damage", "+28% to Critical Damage Bonus"),
            ("Accuracy", "+180 to Accuracy Rating"),
            ("Elemental Damage", "32% increased Elemental Damage with Attacks"),
            ("Spell Damage", "48% increased Spell Damage"),
            ("Minion Damage", "Minions deal 30% increased Damage"),
            ("Damage over Time", "24% increased Bleed Damage"),
            ("Gain Extra Damage", "Gain 12% of Damage as Extra Lightning Damage"),
            ("Dexterity", "+32 to Dexterity"),
            ("Intelligence", "+34 to Intelligence"),
            ("All Attributes", "+16 to all Attributes"),
            ("Maximum Mana", "+72 to maximum Mana"),
            ("Life Regen", "Regenerate 25 Life per second"),
            ("Life Leech", "Leech 4% of Physical Attack Damage as Life"),
            ("Mana Regen", "35% increased Mana Regeneration Rate"),
            ("Mana Leech", "Leech 3% of Physical Attack Damage as Mana"),
            ("Recoup", "12% of Damage Taken Recouped as Life"),
            ("Item Rarity", "28% increased Rarity of Items found"),
            ("Area of Effect", "18% increased Area of Effect"),
            ("Thorns", "45 Physical Thorns damage"),
            ("Stun", "+120 to Stun Threshold"),
            ("Spirit", "+42 to Spirit"),
            ("Deflection", "+210 to Deflection Rating"),
            ("Charm Slots", "+1 Charm Slot"),
            ("Cooldown Recovery", "15% increased Cooldown Recovery Rate"),
            ("Projectile Speed", "20% increased Projectile Speed"),
            ("+Melee Skill Levels", "+2 to Level of all Melee Skills"),
            ("+Spell Skill Levels", "+3 to Level of Spell Skills"),
            ("+Minion Skill Levels", "+2 to Level of Minion Skills"),
            ("+Projectile Skill Levels", "+2 to Level of Projectile Skills"),
            ("Armour applies to Ele", "25% of Armour also applies to Elemental Damage"),
        ];

        for &(guide_tag, mod_line) in cases {
            let meta = ItemMeta {
                rarity: "Rare".into(),
                props: ItemProps {
                    raw_mods: vec![RawMod {
                        line: mod_line.into(),
                        kind: "explicit".into(),
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let guide = GuideItemMatch {
                matched_affixes: vec![guide_tag.into()],
                ..Default::default()
            };
            let base = rank_item_affixes("Amulet", &meta, &HashMap::new(), &[], None, "");
            let boosted = rank_item_affixes("Amulet", &meta, &HashMap::new(), &[], Some(&guide), "");
            assert_eq!(base.len(), 1);
            assert_eq!(boosted.len(), 1);
            let expected = (base[0].priority + 10).min(99);
            assert_eq!(
                boosted[0].priority, expected,
                "guide tag '{guide_tag}' must boost mod '{mod_line}' from {} to {}",
                base[0].priority, expected
            );
        }

        // Negative guard: regular Armour must NOT match "Armour applies to Ele", and Minion mods must NOT match player Life/AtkSpd/Res!
        let neg_meta = ItemMeta {
            rarity: "Rare".into(),
            props: ItemProps {
                raw_mods: vec![
                    RawMod {
                        line: "+120 to Armour".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "Minions have +25% to Fire Resistance".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "Minions have +120 to maximum Life".into(),
                        kind: "explicit".into(),
                    },
                    RawMod {
                        line: "Minions have 15% increased Attack Speed".into(),
                        kind: "explicit".into(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let neg_guide = GuideItemMatch {
            matched_affixes: vec![
                "Armour applies to Ele".into(),
                "Fire Resistance".into(),
                "Maximum Life".into(),
                "Attack Speed".into(),
            ],
            ..Default::default()
        };
        let base_neg = rank_item_affixes("Helmet", &neg_meta, &HashMap::new(), &[], None, "");
        let with_neg = rank_item_affixes("Helmet", &neg_meta, &HashMap::new(), &[], Some(&neg_guide), "");
        for i in 0..base_neg.len() {
            assert_eq!(base_neg[i].priority, with_neg[i].priority);
        }

        // Positive guard: "+3 to Level of all Skill Gems" matches specific "+Spell Skill Levels"
        let all_gems_meta = ItemMeta {
            rarity: "Rare".into(),
            props: ItemProps {
                raw_mods: vec![RawMod {
                    line: "+3 to Level of all Skill Gems".into(),
                    kind: "explicit".into(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let spell_guide = GuideItemMatch {
            matched_affixes: vec!["+Spell Skill Levels".into()],
            ..Default::default()
        };
        let g0 = rank_item_affixes("Amulet", &all_gems_meta, &HashMap::new(), &[], None, "");
        let g1 = rank_item_affixes("Amulet", &all_gems_meta, &HashMap::new(), &[], Some(&spell_guide), "");
        assert_eq!(g1[0].priority, (g0[0].priority + 10).min(99));
    }
}
