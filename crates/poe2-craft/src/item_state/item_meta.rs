//! Clipboard section classifiers, base/socket/quality caps, rune counting, and fallback tags.

use crate::data::{CraftBase, CraftPool, normalize_stat_skeleton};
use poe2_core::text::{ends_with_ascii_ci, starts_with_ascii_ci};

use super::ItemRarity;
use super::range_match::strip_advanced_value_ranges;

pub(super) fn strip_drop_tier_suffix(line: &str) -> (String, Option<u8>) {
    let trimmed = line.trim();
    if let Some(open) = trimmed.rfind("(Tier ")
        && let Some(close) = trimmed[open..].find(')')
    {
        let num_str = trimmed[open + 6..open + close].trim();
        if let Ok(tier) = num_str.parse::<u8>() {
            let clean = trimmed[..open].trim().to_string();
            return (clean, Some(tier));
        }
    }
    (trimmed.to_string(), None)
}

pub(super) fn parse_drop_tier_line(line: &str) -> Option<u8> {
    let low = line.to_ascii_lowercase();
    if let Some(pos) = low.find("tier ") {
        let rest = &low[pos + 5..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(v) = digits.parse::<u8>()
            && (1..=5).contains(&v)
        {
            return Some(v);
        }
    }
    None
}

pub(super) fn extract_magic_base_fallback(name: &str) -> String {
    let without_of = name
        .split_once(" of ")
        .map(|(h, _)| h.trim())
        .unwrap_or(name.trim());
    let words: Vec<&str> = without_of.split_whitespace().collect();
    if words.len() >= 3 {
        // Common pattern: "<Prefix> <Adj> <Base>" e.g. "Tyrannical Advanced Bombard Crossbow"
        words[1..].join(" ")
    } else if words.len() == 2 {
        words[1].to_string()
    } else {
        without_of.to_string()
    }
}

pub(super) fn parse_first_u8(s: &str) -> Option<u8> {
    let digits: String = s
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u8>().ok()
}

pub(super) fn parse_quality_line(line: &str) -> Option<(u8, Option<String>)> {
    let (lhs, after_colon) = line.split_once(':')?;
    let cat = if let Some(open) = lhs.find('(') {
        if let Some(close) = lhs[open + 1..].find(')') {
            let inner = lhs[open + 1..open + 1 + close].trim();
            if !inner.is_empty() {
                Some(inner.to_string())
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let q = parse_first_u8(after_colon)?;
    Some((q, cat))
}

pub(super) fn extract_allocates_notable(line: &str) -> Option<String> {
    let cleaned = clean_non_explicit_line(line);
    if cleaned
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("allocates "))
    {
        let notable = cleaned[10..].trim();
        if !notable.is_empty() {
            return Some(notable.to_string());
        }
    }
    None
}

pub(super) fn is_balanced_reminder_line(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
        return false;
    }
    let mut depth: i32 = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return idx == bytes.len() - 1;
            }
            if depth < 0 {
                return false;
            }
        }
    }
    false
}

/// Checks if `line` ends with `target_tag` (e.g. `"(implicit)"`, `"(rune)"`, `"(enchant)"`),
/// stripping trailing neutral modifier tags like `(unscalable)` or `(augmented)` first.
pub(super) fn has_trailing_source_tag(line: &str, target_tag: &str) -> bool {
    let mut s = line.trim();
    loop {
        if ends_with_ascii_ci(s, target_tag) {
            return true;
        }
        let mut stripped = false;
        for neutral in [
            "(unscalable)",
            "(augmented)",
            "(unmet)",
            "(scourged)",
            "(mutated)",
        ] {
            if ends_with_ascii_ci(s, neutral) {
                s = s[..s.len() - neutral.len()].trim_end();
                stripped = true;
                break;
            }
        }
        if !stripped {
            return false;
        }
    }
}

/// Cleans an implicit/enchant/rune/granted-skill line by stripping `Alt+Ctrl+C` numeric roll
/// annotations like `+1(1)` / `3(3)`, `(unscalable)`, and trailing source tags.
pub(super) fn clean_non_explicit_line(line: &str) -> String {
    let stripped = strip_advanced_value_ranges(line);
    let mut s = stripped.trim();
    loop {
        let mut changed = false;
        for suf in [
            "(implicit)",
            "(enchant)",
            "(rune)",
            "(unscalable)",
            "(augmented)",
            "(unmet)",
            "(scourged)",
            "(mutated)",
        ] {
            if ends_with_ascii_ci(s, suf) {
                s = s[..s.len() - suf.len()].trim_end();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    s.to_string()
}

/// Returns `true` if `line` is a PoE 2 base-implicit `Grants Skill:` line (e.g. `Grants Skill: Raise Shield`,
/// `Grants Skill: Parry`, `Grants Skill: Spear Throw`, `Grants Skill: Shrapnel Trap`,
/// `Grants Skill: Level 12 Bone Blast`, or any `Grants Skill:` implicit present on `base_meta`),
/// ensuring base implicits NEVER leak into `explicit_mods` as phantom Bloodmarked Suffixes.
pub(super) fn is_base_implicit_granted_skill(line: &str, base_meta: Option<&CraftBase>) -> bool {
    let cleaned = clean_non_explicit_line(line);
    let Some(rest) = cleaned
        .get(..13)
        .is_some_and(|p| p.eq_ignore_ascii_case("grants skill:"))
        .then(|| cleaned[13..].trim())
    else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    // Leveled `Grants Skill: Level N ...` lines are base implicits on Wands/Staves/Sceptres/Amulets/Traps.
    if starts_with_ascii_ci(rest, "level ") {
        return true;
    }
    // Known unleveled PoE 2 base-implicit granted skills (Shields, Bucklers, Swords, Daggers, Spears, Traps).
    if rest.eq_ignore_ascii_case("raise shield")
        || rest.eq_ignore_ascii_case("parry")
        || rest.eq_ignore_ascii_case("spear throw")
        || rest.eq_ignore_ascii_case("shrapnel trap")
    {
        return true;
    }
    // Also check `base_meta.implicit` for any unleveled `Grants Skill: <Name>` belonging to this base.
    if let Some(b) = base_meta {
        for raw_imp in b.implicit.lines() {
            let mut imp = raw_imp.trim();
            while imp.starts_with('{')
                && let Some(close) = imp.find('}')
            {
                imp = imp[close + 1..].trim_start();
            }
            if let Some(imp_rest) = imp
                .get(..13)
                .is_some_and(|p| p.eq_ignore_ascii_case("grants skill:"))
                .then(|| imp[13..].trim())
                && !starts_with_ascii_ci(imp_rest, "level ")
                && imp_rest.eq_ignore_ascii_case(rest)
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn is_metadata_or_property_section(sec: &[&str]) -> bool {
    sec.iter().any(|&l| {
        starts_with_ascii_ci(l, "Requirements:")
            || starts_with_ascii_ci(l, "Requires:")
            || starts_with_ascii_ci(l, "Requires ")
            || starts_with_ascii_ci(l, "Level:")
            || starts_with_ascii_ci(l, "Str:")
            || starts_with_ascii_ci(l, "Dex:")
            || starts_with_ascii_ci(l, "Int:")
            || starts_with_ascii_ci(l, "Strength:")
            || starts_with_ascii_ci(l, "Dexterity:")
            || starts_with_ascii_ci(l, "Intelligence:")
            || starts_with_ascii_ci(l, "Quality")
            || starts_with_ascii_ci(l, "Catalyst:")
            || starts_with_ascii_ci(l, "Sockets:")
            || starts_with_ascii_ci(l, "Armour:")
            || starts_with_ascii_ci(l, "Evasion Rating:")
            || starts_with_ascii_ci(l, "Evasion:")
            || starts_with_ascii_ci(l, "Energy Shield:")
            || starts_with_ascii_ci(l, "Runic Ward:")
            || starts_with_ascii_ci(l, "Block Chance:")
            || starts_with_ascii_ci(l, "Chance to Block:")
            || starts_with_ascii_ci(l, "Physical Damage:")
            || starts_with_ascii_ci(l, "Elemental Damage:")
            || starts_with_ascii_ci(l, "Chaos Damage:")
            || starts_with_ascii_ci(l, "Critical Hit Chance:")
            || starts_with_ascii_ci(l, "Attacks per Second:")
            || starts_with_ascii_ci(l, "Weapon Range:")
            || starts_with_ascii_ci(l, "Reload Time:")
            || starts_with_ascii_ci(l, "Radius:")
            || starts_with_ascii_ci(l, "Limited to:")
            || starts_with_ascii_ci(l, "Spirit:")
            || starts_with_ascii_ci(l, "Stack Size:")
            || starts_with_ascii_ci(l, "Charm Slots:")
            || starts_with_ascii_ci(l, "Recovers ")
            || starts_with_ascii_ci(l, "Consumes ")
            || starts_with_ascii_ci(l, "Currently has ")
            || starts_with_ascii_ci(l, "Lasts ")
    })
}

pub(super) fn is_flavour_or_reminder_section(
    sec: &[&str],
    rarity: ItemRarity,
    saw_explicit_section: bool,
    unidentified: bool,
) -> bool {
    if sec.is_empty() {
        return true;
    }
    if sec.iter().all(|l| l.starts_with('(') && l.ends_with(')')) {
        return true;
    }
    if rarity == ItemRarity::Currency {
        return true;
    }
    if sec.iter().all(|l| {
        l.starts_with("Right click")
            || l.starts_with("Shift click")
            || l.starts_with("Hold Alt")
            || l.starts_with("Note:")
    }) {
        return true;
    }
    if rarity.is_unique_like()
        && (unidentified
            || (saw_explicit_section
                && !has_mod_like_lines(sec)
                && !sec.iter().any(|l| l.bytes().any(|b| b.is_ascii_digit()))))
    {
        return true;
    }
    false
}

pub(super) fn has_mod_like_lines(sec: &[&str]) -> bool {
    sec.iter().any(|l| {
        l.starts_with('{')
            || l.starts_with('+')
            || l.starts_with('-')
            || l.contains('%')
            || l.starts_with("Adds ")
            || l.starts_with("Grants Skill:")
            || l.starts_with("Trigger ")
            || l.contains(" to Trigger ")
            || l.contains("Desecrated")
            || l.ends_with("(fractured)")
            || l.ends_with("(desecrated)")
    })
}

pub(super) fn infer_item_type_from_class(item_class: &str, base_name: &str) -> String {
    let low = item_class.to_ascii_lowercase();
    let low_base = base_name.to_ascii_lowercase();
    if low.contains("ring") || low_base.ends_with(" ring") {
        "Ring".into()
    } else if low.contains("amulet") || low_base.ends_with(" amulet") {
        "Amulet".into()
    } else if low.contains("belt") || low_base.ends_with(" belt") {
        "Belt".into()
    } else if low.contains("body armour") {
        "Body Armour".into()
    } else if low.contains("helmet") {
        "Helmet".into()
    } else if low.contains("glove") {
        "Gloves".into()
    } else if low.contains("boot") {
        "Boots".into()
    } else if low.contains("shield") || low.contains("buckler") {
        "Shield".into()
    } else if low.contains("foci") || low.contains("focus") {
        "Focus".into()
    } else if low.contains("wand") || low_base.ends_with(" wand") {
        "Wand".into()
    } else if low.contains("quartersta") || low_base.contains("quarterstaff") {
        "Quarterstaff".into()
    } else if low.contains("staves") || low.contains("staff") {
        "Staff".into()
    } else if low.contains("sceptre") {
        "Sceptre".into()
    } else if low.contains("crossbow") {
        "Crossbow".into()
    } else if low.contains("bow") {
        "Bow".into()
    } else if low.contains("quiver") {
        "Quiver".into()
    } else if low.contains("two hand mace") {
        "Two Hand Mace".into()
    } else if low.contains("one hand mace") {
        "One Hand Mace".into()
    } else if low.contains("two hand sword") {
        "Two Hand Sword".into()
    } else if low.contains("one hand sword") {
        "One Hand Sword".into()
    } else if low.contains("two hand axe") {
        "Two Hand Axe".into()
    } else if low.contains("one hand axe") {
        "One Hand Axe".into()
    } else if low.contains("spear") {
        "Spear".into()
    } else if low.contains("dagger") {
        "Dagger".into()
    } else if low.contains("claw") {
        "Claw".into()
    } else if low.contains("flail") {
        "Flail".into()
    } else if low.contains("talisman") {
        "Talisman".into()
    } else if low.contains("jewel") {
        "Jewel".into()
    } else if low.contains("flask") {
        "Flask".into()
    } else if low.contains("charm") {
        "Charm".into()
    } else {
        item_class.to_string()
    }
}

pub(super) fn fallback_tags_for_item_type(item_type: &str, base_name: &str) -> Vec<&'static str> {
    let mut tags = Vec::new();
    match item_type {
        "Ring" => tags.push("ring"),
        "Amulet" => tags.push("amulet"),
        "Belt" => tags.push("belt"),
        "Body Armour" => {
            tags.push("armour");
            tags.push("body_armour");
        }
        "Helmet" => {
            tags.push("armour");
            tags.push("helmet");
        }
        "Gloves" => {
            tags.push("armour");
            tags.push("gloves");
        }
        "Boots" => {
            tags.push("armour");
            tags.push("boots");
        }
        "Shield" => {
            tags.push("armour");
            tags.push("shield");
        }
        "Focus" => {
            tags.push("armour");
            tags.push("focus");
            tags.push("int_armour");
        }
        "Wand" => {
            tags.push("wand");
            tags.push("onehand");
            let lb = base_name.to_ascii_lowercase();
            if lb == "withered wand" || lb == "primordial wand" {
                tags.extend([
                    "no_fire_spell_mods",
                    "no_cold_spell_mods",
                    "no_lightning_spell_mods",
                    "no_physical_spell_mods",
                ]);
            } else if lb == "volatile wand" || lb == "searing wand" {
                tags.extend([
                    "no_chaos_spell_mods",
                    "no_cold_spell_mods",
                    "no_lightning_spell_mods",
                    "no_physical_spell_mods",
                ]);
            } else if lb == "frigid wand" {
                tags.extend([
                    "no_chaos_spell_mods",
                    "no_fire_spell_mods",
                    "no_lightning_spell_mods",
                    "no_physical_spell_mods",
                ]);
            } else if lb == "galvanic wand" {
                tags.extend([
                    "no_chaos_spell_mods",
                    "no_fire_spell_mods",
                    "no_cold_spell_mods",
                    "no_physical_spell_mods",
                ]);
            } else if lb == "bone wand" || lb == "offering wand" {
                tags.extend([
                    "no_chaos_spell_mods",
                    "no_fire_spell_mods",
                    "no_cold_spell_mods",
                    "no_lightning_spell_mods",
                ]);
            }
        }
        "Staff" => {
            tags.push("staff");
            tags.push("twohand");
        }
        "Quarterstaff" => {
            tags.push("warstaff");
            tags.push("weapon");
            tags.push("two_hand_weapon");
        }
        "Sceptre" => {
            tags.push("sceptre");
            tags.push("onehand");
        }
        "Bow" => {
            tags.push("bow");
            tags.push("weapon");
            tags.push("ranged");
            tags.push("two_hand_weapon");
        }
        "Crossbow" => {
            tags.push("crossbow");
            tags.push("weapon");
            tags.push("ranged");
            tags.push("two_hand_weapon");
        }
        "Quiver" => tags.push("quiver"),
        "One Hand Mace" => tags.extend(["mace", "weapon", "one_hand_weapon", "onehand"]),
        "Two Hand Mace" => tags.extend(["mace", "weapon", "two_hand_weapon", "twohand"]),
        "One Hand Sword" => tags.extend(["sword", "weapon", "one_hand_weapon", "onehand"]),
        "Two Hand Sword" => tags.extend(["sword", "weapon", "two_hand_weapon", "twohand"]),
        "One Hand Axe" => tags.extend(["axe", "weapon", "one_hand_weapon", "onehand"]),
        "Two Hand Axe" => tags.extend(["axe", "weapon", "two_hand_weapon", "twohand"]),
        "Spear" => tags.extend(["spear", "weapon", "one_hand_weapon", "onehand"]),
        "Dagger" => tags.extend(["dagger", "weapon", "one_hand_weapon", "onehand"]),
        "Claw" => tags.extend(["claw", "weapon", "one_hand_weapon", "onehand"]),
        "Flail" => tags.extend(["flail", "weapon", "one_hand_weapon", "onehand"]),
        "Talisman" => tags.extend(["talisman", "weapon", "two_hand_weapon", "twohand"]),
        "Jewel" => tags.push("jewel"),
        _ => {}
    }
    tags
}

pub(super) fn compute_max_quality(item_type: &str, base_name: &str, implicit_lines: &[String]) -> u8 {
    let lb = base_name.to_ascii_lowercase();
    if item_type.eq_ignore_ascii_case("Quiver") || lb.contains("quiver") {
        return 0;
    }
    if lb == "refined breach ring" {
        return 45;
    }
    if lb == "breach ring" {
        return 40;
    }
    for line in implicit_lines {
        let low = line.to_ascii_lowercase();
        if low.contains("to maximum quality")
            && let Some(bonus) = parse_first_u8(&low)
        {
            return 20u8.saturating_add(bonus);
        }
    }
    20
}

pub(super) fn compute_max_artificer_sockets(
    item_type: &str,
    base_name: &str,
    implicit_lines: &[String],
    base_meta: Option<&CraftBase>,
) -> u8 {
    let lb = base_name.to_ascii_lowercase();
    let mut cap: u8 = if lb == "grasping ring"
        || lb == "corona amulet"
        || lb == "stalking belt"
        || implicit_lines
            .iter()
            .any(|l| l.to_ascii_lowercase().contains("socketed items"))
    {
        1
    } else {
        match item_type {
            "Body Armour"
            | "Bow"
            | "Crossbow"
            | "Staff"
            | "Quarterstaff"
            | "Two Hand Mace"
            | "Two Hand Sword"
            | "Two Hand Axe"
            | "Talisman" => 2,
            "Helmet"
            | "Gloves"
            | "Boots"
            | "Shield"
            | "Focus"
            | "Wand"
            | "Sceptre"
            | "One Hand Mace"
            | "One Hand Sword"
            | "One Hand Axe"
            | "Spear"
            | "Dagger"
            | "Claw"
            | "Flail" => 1,
            _ => 0,
        }
    };

    // Inspect `"Has N Sockets"` and `"+N to maximum Sockets"` implicits (e.g. Kalguuran Forgehammer,
    // Runemastered Spiritbone Crown, Runic Shortsword).
    let mut implicit_bonus: u8 = 0;
    let mut implicit_has_n: u8 = 0;
    for line in implicit_lines {
        let low = line.to_ascii_lowercase();
        if let Some(n) = parse_has_n_sockets(&low) {
            implicit_has_n = implicit_has_n.max(n);
        }
        if let Some(bonus) = parse_plus_max_sockets(&low) {
            implicit_bonus = implicit_bonus.saturating_add(bonus);
        }
    }
    if implicit_bonus > 0 {
        cap = cap.saturating_add(implicit_bonus);
    }
    if implicit_has_n > 0 {
        cap = cap.max(implicit_has_n);
    }

    if let Some(b) = base_meta
        && b.socket_limit > 0
    {
        if cap == 0 {
            cap = b.socket_limit.min(2);
        } else {
            cap = cap.min(b.socket_limit);
        }
    }

    cap
}

fn parse_has_n_sockets(low: &str) -> Option<u8> {
    let idx = low.find("has ")?;
    let rest = &low[idx + 4..];
    let mut parts = rest.split_whitespace();
    let num_tok = parts.next()?.split('(').next()?;
    let num: u8 = num_tok.parse().ok()?;
    let word = parts.next()?;
    if word.starts_with("socket") {
        Some(num)
    } else {
        None
    }
}

fn parse_plus_max_sockets(low: &str) -> Option<u8> {
    let idx = low.find("to maximum socket")?;
    let prefix = low[..idx].trim_end();
    let tok = prefix.split_whitespace().last()?;
    let num_tok = tok.split('(').next()?;
    let digits = num_tok.trim_start_matches('+');
    digits.parse::<u8>().ok()
}

/// Counts distinct socketed Runes / Soul Cores / Idols without over-counting multi-line `(rune)` stats.
///
/// - On `Alt+Ctrl+C`, each `{ Rune ... }` / `{ Soul Core ... }` block is counted directly.
/// - On plain `Ctrl+C`, multi-line `(rune)` stat lines are grouped against `pool.runes` slot templates.
pub(super) fn count_distinct_socketed_runes(
    runes: &[String],
    advanced_rune_blocks: u8,
    pool: Option<&CraftPool>,
) -> u8 {
    if advanced_rune_blocks > 0 {
        return advanced_rune_blocks;
    }
    if runes.is_empty() {
        return 0;
    }
    let Some(p) = pool else {
        return runes.len().min(u8::MAX as usize) as u8;
    };
    let multi_patterns = p.rune_multi_patterns();
    if multi_patterns.is_empty() || runes.len() == 1 {
        return runes.len().min(u8::MAX as usize) as u8;
    }

    let line_skels: Vec<String> = runes.iter().map(|r| normalize_stat_skeleton(r)).collect();

    let mut used = vec![false; line_skels.len()];
    let mut count: usize = 0;

    for i in 0..line_skels.len() {
        if used[i] {
            continue;
        }
        let mut matched_multi = false;
        // Prefer contiguous multi-line rune match starting at i.
        for pat in multi_patterns {
            let k = pat.len();
            if i + k <= line_skels.len()
                && (0..k).all(|off| !used[i + off] && line_skels[i + off] == pat[off].as_ref())
            {
                used[i..i + k].fill(true);
                count += 1;
                matched_multi = true;
                break;
            }
        }
        if !matched_multi {
            // Also allow non-contiguous match if all pattern lines remain unmatched.
            for pat in multi_patterns {
                if pat[0].as_ref() != line_skels[i] {
                    continue;
                }
                let mut indices = Vec::with_capacity(pat.len());
                indices.push(i);
                let mut ok = true;
                for want in pat.iter().skip(1) {
                    if let Some(pos) = (0..line_skels.len()).find(|&j| {
                        !used[j] && !indices.contains(&j) && line_skels[j] == want.as_ref()
                    }) {
                        indices.push(pos);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    for idx in indices {
                        used[idx] = true;
                    }
                    count += 1;
                    matched_multi = true;
                    break;
                }
            }
        }
        if !matched_multi {
            used[i] = true;
            count += 1;
        }
    }

    count.min(u8::MAX as usize) as u8
}
