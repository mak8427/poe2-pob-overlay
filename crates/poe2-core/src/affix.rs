use crate::text::find_ascii_ci;
pub use crate::text::{
    contains_ascii_ci, ends_with_ascii_ci, lowercase_into, starts_with_ascii_ci,
};
use crate::types::{AffixTier, AffixType, GuideItemMatch, ItemMeta, ModKind, RankedAffix};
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

/// Returns `true` if `s` is enclosed by a single matching `(...)` pair (e.g. a PoE 2
/// `Alt+Ctrl+C` keyword reminder line like `(Resists Fire Damage)`), while returning `false`
/// for template lines like `(10-20)% increased Fire Damage (implicit)`.
fn is_balanced_parenthesized_reminder(s: &str) -> bool {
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

/// Returns true for clipboard lines that are item *properties / requirements / metadata*, not modifiers
/// (e.g. `Strength: 20`, `Str: 20`, `Level: 16`, `Requirements:`, `Requires Level 16, 20 Str`,
/// `Armour: 89 (augmented)`, `Item Level: 70`, `Sockets: S S`, `Corrupted`, `Unidentified`).
pub fn is_property_line(line: &str) -> bool {
    let l = line.trim();
    let Some(&b0) = l.as_bytes().first() else {
        return true;
    };
    // Zero-alloc byte-0 fast rejection for numeric/signed modifier lines (`+75 to maximum Life`,
    // `15% increased Attack Speed`, `-20% to Fire Resistance`).
    if (b0 == b'+' || b0.is_ascii_digit()) && !l.ends_with(':') {
        return false;
    }
    if b0 == b'-' && !l.starts_with("---") && !l.contains(':') {
        return false;
    }
    if l.starts_with("---")
        || l.starts_with("{ ")
        || (l.starts_with('{') && l.ends_with('}'))
        || is_balanced_parenthesized_reminder(l)
    {
        return true;
    }
    if l.eq_ignore_ascii_case("corrupted")
        || l.eq_ignore_ascii_case("twice corrupted")
        || l.eq_ignore_ascii_case("mirrored")
        || l.eq_ignore_ascii_case("unidentified")
        || l.eq_ignore_ascii_case("sanctified")
        || l.eq_ignore_ascii_case("split")
        || l.eq_ignore_ascii_case("synthesised")
        || l.eq_ignore_ascii_case("relic")
        || l.eq_ignore_ascii_case("forgemarked")
        || l.eq_ignore_ascii_case("fractured item")
        || l.eq_ignore_ascii_case("desecrated")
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
        || starts_with_ascii_ci(l, "quality (")
        || starts_with_ascii_ci(l, "catalyst:")
        || starts_with_ascii_ci(l, "charm slots:")
        || starts_with_ascii_ci(l, "radius:")
        || starts_with_ascii_ci(l, "place into an allocated")
        || starts_with_ascii_ci(l, "place into a charm slot")
        || starts_with_ascii_ci(l, "can be used in a map device")
        || starts_with_ascii_ci(l, "place in a map device")
        || starts_with_ascii_ci(l, "right click to")
        || starts_with_ascii_ci(l, "recovers ")
        || starts_with_ascii_ci(l, "consumes ")
        || starts_with_ascii_ci(l, "currently has ")
        || starts_with_ascii_ci(l, "lasts ")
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

/// Detects negative / downside modifiers (e.g. `-20% to Fire Resistance`, `5% reduced Movement Speed`,
/// `Cannot Regenerate Life`, `Deal no Physical Damage`, `20% increased Damage taken`)
/// while preserving beneficial reductions and immunities (`reduced Attribute Requirements`,
/// `reduced Mana Cost`, `reduced Spirit Reservation`, `reduced Damage taken`, `Cannot be Frozen`, etc.).
pub fn is_downside_mod(m: &str) -> bool {
    let t = m.trim_start();
    let beneficial_negative = m.contains("cost -")
        || m.contains("mana cost")
        || m.contains("life cost")
        || m.contains("delay");
    if t.starts_with('-') && !beneficial_negative {
        return true;
    }
    let has_enemy = m.contains("enemy") || m.contains("enemies");
    // Mid-line negative value like `You have -15% to Fire Resistance` (not enemy debuffs
    // or beneficial cost/delay reductions like `Non-Channelling Skills Cost -8 Mana`).
    if !has_enemy
        && !beneficial_negative
        && t.as_bytes()
            .windows(3)
            .any(|w| w[0] == b' ' && w[1] == b'-' && w[2].is_ascii_digit())
    {
        return true;
    }
    if m.contains("cannot ") {
        let beneficial_cannot = m.contains("cannot be frozen")
            || m.contains("cannot be shocked")
            || m.contains("cannot be chilled")
            || m.contains("cannot be ignited")
            || m.contains("cannot be bleeding")
            || m.contains("cannot be poisoned")
            || m.contains("cannot be stunned")
            || m.contains("cannot be light stunned")
            || m.contains("cannot be heavy stunned")
            || m.contains("cannot be knocked back")
            || m.contains("cannot be slowed")
            || m.contains("cannot be cursed")
            || m.contains("cannot be blinded")
            || m.contains("cannot be maimed")
            || m.contains("cannot be hindered")
            || m.contains("cannot be pinned")
            || m.contains("cannot be electrocuted")
            || m.contains("cannot be reflected")
            || m.contains("cannot be evaded")
            || m.contains("cannot be inflicted")
            || m.contains("cannot be broken")
            || m.contains("cannot bypass")
            || m.contains("enemies cannot ")
            || m.contains("enemy cannot ");
        if !beneficial_cannot {
            return true;
        }
    }
    if !has_enemy && m.contains("deal no ") {
        return true;
    }
    if !has_enemy && m.contains("slower ") && !m.contains("buffs on you") {
        return true;
    }
    if !has_enemy
        && m.contains("damage taken")
        && !m.contains("recoup")
        && !m.contains("gained as")
        && (m.contains("increased ") || m.contains("more ") || m.contains("take "))
    {
        return true;
    }
    if !has_enemy
        && m.contains("take ")
        && m.contains("damage")
        && !m.contains("reduced ")
        && !m.contains("less ")
        && !m.contains("no extra")
        && (m.contains("increased ") || m.contains("more "))
    {
        return true;
    }
    if m.contains("reduced ") || m.contains("less ") {
        let explicit_downside =
            m.contains("cooldown recovery") || (has_enemy && m.contains("against "));
        if explicit_downside {
            return true;
        }
        let reduces_harmful_effect = m.contains("effect of ")
            && (m.contains("ailment")
                || m.contains("curse")
                || m.contains("debuff")
                || m.contains("chill")
                || m.contains("shock")
                || m.contains("ignite")
                || m.contains("freeze")
                || m.contains("electrocute")
                || m.contains("bleed")
                || m.contains("poison")
                || m.contains("slow")
                || m.contains("hinder")
                || m.contains("maim")
                || m.contains("blind")
                || m.contains("wither")
                || m.contains("exposure")
                || m.contains("scorch")
                || m.contains("brittle")
                || m.contains("sap")
                || m.contains("stun"));
        let reduces_duration_on_you = m.contains("duration of ")
            && m.contains(" on you")
            && !m.contains("buff")
            && !m.contains("flask")
            && !m.contains("charm")
            && !m.contains("aura");
        let beneficial = m.contains("attribute requirement")
            || m.contains("requirements")
            || m.contains("mana cost")
            || m.contains("life cost")
            || m.contains("cost of skills")
            || m.contains("cost of attacks")
            || m.contains("reload time")
            || m.contains("charges used")
            || m.contains("spirit reservation")
            || m.contains("reservation")
            || m.contains("damage taken")
            || m.contains("extra damage from critical")
            || has_enemy
            || m.contains("duration on you")
            || m.contains("duration of ailments on you")
            || reduces_duration_on_you
            || reduces_harmful_effect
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

fn is_caster_or_minion_skill_prefix_class(item_class: &str) -> bool {
    let c = item_class.trim();
    if c.is_empty() {
        return false;
    }
    if contains_ascii_ci(c, "quartersta") || contains_ascii_ci(c, "warsta") {
        return false;
    }
    contains_ascii_ci(c, "wand")
        || contains_ascii_ci(c, "staff")
        || contains_ascii_ci(c, "staves")
        || contains_ascii_ci(c, "focus")
        || contains_ascii_ci(c, "foci")
        || contains_ascii_ci(c, "sceptre")
}

/// Classifies an explicit PoE 2 modifier line into Prefix (`PRE`), Suffix (`SUF`), or `MOD`.
pub fn classify_affix_type(line: &str) -> AffixType {
    let mut low = String::with_capacity(line.len());
    lowercase_into(line.trim(), &mut low);
    classify_affix_type_with_kind(ModKind::Explicit, &low, "")
}

/// Classifies an explicit PoE 2 modifier line into Prefix (`PRE`), Suffix (`SUF`), or `MOD`,
/// accounting for item class rules (e.g., caster/minion `+Level of all ... Skills` on
/// Wand / Staff / Focus / Sceptre are Prefixes `PRE`).
pub fn classify_affix_type_for_class(line: &str, item_class: &str) -> AffixType {
    let mut low = String::with_capacity(line.len());
    lowercase_into(line.trim(), &mut low);
    classify_affix_type_with_kind(ModKind::Explicit, &low, item_class)
}

#[inline]
fn is_unrevealed_desecrated_prefix_ci(l: &str) -> bool {
    l.eq_ignore_ascii_case("desecrated prefix")
        || starts_with_ascii_ci(l, "desecrated prefix ")
        || l.eq_ignore_ascii_case("unrevealed desecrated prefix")
        || starts_with_ascii_ci(l, "unrevealed desecrated prefix ")
}

#[inline]
fn is_unrevealed_desecrated_suffix_ci(l: &str) -> bool {
    l.eq_ignore_ascii_case("desecrated suffix")
        || starts_with_ascii_ci(l, "desecrated suffix ")
        || l.eq_ignore_ascii_case("unrevealed desecrated suffix")
        || starts_with_ascii_ci(l, "unrevealed desecrated suffix ")
}

fn infer_kind_from_trailing_tags(line: &str) -> Option<ModKind> {
    let mut s = line.trim();
    loop {
        if ends_with_ascii_ci(s, "(implicit)") {
            return Some(ModKind::Implicit);
        }
        if ends_with_ascii_ci(s, "(rune)") {
            return Some(ModKind::Rune);
        }
        if ends_with_ascii_ci(s, "(enchant)") {
            return Some(ModKind::Enchant);
        }
        if ends_with_ascii_ci(s, "(fractured)") {
            return Some(ModKind::Fractured);
        }
        if ends_with_ascii_ci(s, "(forgemarked)") {
            return Some(ModKind::Forgemarked);
        }
        if ends_with_ascii_ci(s, "(crafted)") {
            return Some(ModKind::Crafted);
        }
        let mut stripped = false;
        for neutral in [
            "(unscalable)",
            "(augmented)",
            "(desecrated)",
            "(unmet)",
            "(scourged)",
            "(mutated)",
        ] {
            if ends_with_ascii_ci(s, neutral) {
                let new_len = s.len().saturating_sub(neutral.len());
                if s.is_char_boundary(new_len) {
                    s = s[..new_len].trim_end();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    None
}

/// Classifies a PoE 2 modifier line (already lowercased) with its mod kind and item class.
/// Implicits, Runes, Enchants, Fractured, Forgemarked, Crafted keep their tag.
fn classify_affix_type_with_kind(kind: ModKind, m: &str, item_class: &str) -> AffixType {
    match kind {
        ModKind::Implicit => return AffixType::Implicit,
        ModKind::Rune => return AffixType::Rune,
        ModKind::Enchant => return AffixType::Enchant,
        ModKind::Fractured | ModKind::Forgemarked => return AffixType::Fractured,
        ModKind::Crafted => return AffixType::Crafted,
        ModKind::Explicit => {}
    }

    // Unrevealed Desecrated Prefix / Suffix lines occupy a real Prefix / Suffix slot.
    if is_unrevealed_desecrated_prefix_ci(m) {
        return AffixType::Prefix;
    }
    if is_unrevealed_desecrated_suffix_ci(m) {
        return AffixType::Suffix;
    }

    // Stun and Block Recovery is always a utility Suffix, never a Shield Block Prefix
    if m.contains("stun and block recovery") || m.contains("block recovery") {
        return AffixType::Suffix;
    }

    // On Wand, Caster Staff, Focus, and Sceptre, caster/minion +Level of all ... Skills are Prefixes.
    let is_skill_level = m.contains("level of all")
        || (m.contains("to level of") && (m.contains("skill") || m.contains("gem")));
    if is_skill_level
        && is_caster_or_minion_skill_prefix_class(item_class)
        && (m.contains("spell")
            || m.contains("minion")
            || m.contains("all skills")
            || m.contains("all skill gems"))
        && !m.contains("melee")
        && !m.contains("projectile")
        && !m.contains("attack")
    {
        return AffixType::Prefix;
    }

    // Check PoE 2 Prefixes that could otherwise collide with suffix substrings
    // (e.g. hybrid "% increased Physical Damage + Accuracy", Shield Block Chance)
    if m.contains("increased physical damage") || m.contains("block") || m.contains("charm slot") {
        return AffixType::Prefix;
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
        || is_skill_level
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
        return AffixType::Suffix;
    }

    // Clear PoE 2 Prefixes
    if m.contains("maximum life")
        || m.contains("maximum energy shield")
        || m.contains("maximum mana")
        || m.contains("movement speed")
        || m.contains("spirit")
        || m.contains("adds ")
        || (m.contains("gain ") && m.contains("as extra ") && m.contains("damage"))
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
        return AffixType::Prefix;
    }

    AffixType::Mod
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum AdvKindBucket {
    Explicit = 0,
    Implicit = 1,
    Enchant = 2,
    Rune = 3,
}

impl AdvKindBucket {
    #[inline]
    fn from_kind(kind: ModKind) -> Self {
        match kind {
            ModKind::Implicit => Self::Implicit,
            ModKind::Enchant => Self::Enchant,
            ModKind::Rune => Self::Rune,
            ModKind::Explicit | ModKind::Fractured | ModKind::Forgemarked | ModKind::Crafted => {
                Self::Explicit
            }
        }
    }

    #[inline]
    fn as_index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Default)]
struct AdvancedModInfo {
    is_prefix: Option<bool>,
    mod_tier: Option<u8>,
    roll_pct: Option<u8>,
}

/// Returns `true` iff `s` contains an `Alt+Ctrl+C` parenthesized numeric roll range `(lo-hi)`
/// (zero heap allocations). Used to avoid allocating lookup strings on plain `Ctrl+C` items that
/// only contain tag parens like `(implicit)` or `(augmented)`.
fn has_numeric_paren_range(s: &str) -> bool {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'('
            && let Some(rel_end) = s[i + 1..].find(')')
        {
            let inner = &s[i + 1..i + 1 + rel_end];
            if let Some((lo_s, hi_s)) = split_numeric_range(inner)
                && lo_s.parse::<f64>().is_ok()
                && hi_s.parse::<f64>().is_ok()
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Strips `Alt+Ctrl+C` range annotations like `45(40-49)` -> `45` and trailing `(fractured)` / `(implicit)`
/// into `out` (zero heap allocations once `out` has capacity), returning `average_roll_pct`.
fn strip_ranges_and_compute_roll_into(line: &str, out: &mut String) -> Option<u8> {
    out.clear();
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
                    if let Some(val) = trailing_number(out) {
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
            } else if inner.parse::<f64>().is_ok_and(f64::is_finite)
                || inner.eq_ignore_ascii_case("implicit")
                || inner.eq_ignore_ascii_case("fractured")
                || inner.eq_ignore_ascii_case("forgemarked")
                || inner.eq_ignore_ascii_case("crafted")
                || inner.eq_ignore_ascii_case("enchant")
                || inner.eq_ignore_ascii_case("rune")
                || inner.eq_ignore_ascii_case("desecrated")
                || inner.eq_ignore_ascii_case("augmented")
                || inner.eq_ignore_ascii_case("mutated")
                || inner.eq_ignore_ascii_case("scourged")
                || inner.eq_ignore_ascii_case("unmet")
                || inner.eq_ignore_ascii_case("unscalable")
            {
                i += rel_end + 2;
                continue;
            }
        }
        let b = bytes[i];
        if b < 128 {
            if b.is_ascii_whitespace() {
                if !out.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                out.push(b.to_ascii_lowercase() as char);
            }
            i += 1;
        } else {
            let ch = line[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                if !out.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            i += ch.len_utf8();
        }
    }

    if pct_count > 0 {
        Some((pct_sum / pct_count as f64).round().clamp(0.0, 100.0) as u8)
    } else {
        None
    }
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
/// and roll ranges `val(min-max)` into a lookup table partitioned by `(kind_bucket, norm)`
/// (stored as `norm -> [Explicit, Implicit, Enchant, Rune]`) so explicit rows never overwrite
/// identical implicit/rune/enchant rows and non-explicit rows never carry `mod_tier`.
fn parse_advanced_mod_info(candidate_raw: &str) -> HashMap<String, [Option<AdvancedModInfo>; 4]> {
    let mut map: HashMap<String, [Option<AdvancedModInfo>; 4]> = HashMap::new();
    if candidate_raw.is_empty()
        || (!candidate_raw.contains('{') && !has_numeric_paren_range(candidate_raw))
    {
        return map;
    }
    let mut cur_bucket = AdvKindBucket::Explicit;
    let mut cur_prefix: Option<bool> = None;
    let mut cur_tier: Option<u8> = None;
    let mut scratch = String::new();

    for raw_line in candidate_raw.lines() {
        let l = raw_line.trim();
        if l.is_empty() {
            continue;
        }
        if starts_with_ascii_ci(l, "note:") {
            break;
        }
        if l.starts_with("--------") {
            cur_bucket = AdvKindBucket::Explicit;
            cur_prefix = None;
            cur_tier = None;
            continue;
        }
        if l.starts_with('{') && l.ends_with('}') {
            let inner = l[1..l.len() - 1].trim();
            let parse_tier = |s: &str| {
                find_ascii_ci(s, "(tier:").and_then(|pos| {
                    let rest = s[pos + 6..].trim_start();
                    let end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                    rest[..end].parse::<u8>().ok()
                })
            };
            // Classify explicit headers FIRST so quoted affix names like "Enchanter's",
            // "Trenchant", "Eidolon's", or "of Enchanting" are never misclassified as Enchant/Rune.
            if contains_ascii_ci(inner, "prefix modifier")
                || contains_ascii_ci(inner, "desecrated prefix")
            {
                cur_bucket = AdvKindBucket::Explicit;
                cur_prefix = Some(true);
                cur_tier = parse_tier(l);
            } else if contains_ascii_ci(inner, "suffix modifier")
                || contains_ascii_ci(inner, "desecrated suffix")
            {
                cur_bucket = AdvKindBucket::Explicit;
                cur_prefix = Some(false);
                cur_tier = parse_tier(l);
            } else if contains_ascii_ci(inner, "implicit modifier")
                || starts_with_ascii_ci(inner, "implicit")
                || starts_with_ascii_ci(inner, "corrupted implicit")
            {
                cur_bucket = AdvKindBucket::Implicit;
                cur_prefix = None;
                cur_tier = None;
            } else if contains_ascii_ci(inner, "enchant modifier")
                || starts_with_ascii_ci(inner, "enchant")
            {
                cur_bucket = AdvKindBucket::Enchant;
                cur_prefix = None;
                cur_tier = None;
            } else if starts_with_ascii_ci(inner, "rune")
                || starts_with_ascii_ci(inner, "soul core")
                || starts_with_ascii_ci(inner, "idol")
                || starts_with_ascii_ci(inner, "augment")
            {
                cur_bucket = AdvKindBucket::Rune;
                cur_prefix = None;
                cur_tier = None;
            } else {
                cur_bucket = AdvKindBucket::Explicit;
                cur_prefix = None;
                cur_tier = parse_tier(l);
            }
            continue;
        }
        if is_balanced_parenthesized_reminder(l) {
            continue;
        }

        let line_bucket = match infer_kind_from_trailing_tags(l) {
            Some(ModKind::Implicit) => AdvKindBucket::Implicit,
            Some(ModKind::Enchant) => AdvKindBucket::Enchant,
            Some(ModKind::Rune) => AdvKindBucket::Rune,
            _ => cur_bucket,
        };
        let eff_prefix = if line_bucket == AdvKindBucket::Explicit {
            cur_prefix
        } else {
            None
        };
        let eff_tier = if line_bucket == AdvKindBucket::Explicit {
            cur_tier
        } else {
            None
        };

        if eff_prefix.is_some() || eff_tier.is_some() || has_numeric_paren_range(l) {
            let roll_pct = strip_ranges_and_compute_roll_into(l, &mut scratch);
            if !scratch.is_empty()
                && (eff_prefix.is_some() || eff_tier.is_some() || roll_pct.is_some())
            {
                let info = Some(AdvancedModInfo {
                    is_prefix: eff_prefix,
                    mod_tier: eff_tier,
                    roll_pct,
                });
                if let Some(slots) = map.get_mut(&scratch) {
                    slots[line_bucket.as_index()] = info;
                } else {
                    let mut slots = [None, None, None, None];
                    slots[line_bucket.as_index()] = info;
                    map.insert(scratch.clone(), slots);
                }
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
    let _ = strip_ranges_and_compute_roll_into(line, out);
}

/// Counts `{ Prefix Modifier ... }` and `{ Suffix Modifier ... }` header blocks (plus plain
/// unrevealed Desecrated Prefix/Suffix lines) in `Alt+Ctrl+C` advanced clipboard text so
/// multi-line hybrid modifiers count as 1 slot each. Stops at `Note:`.
fn count_advanced_modifier_blocks(candidate_raw: &str) -> Option<(u8, u8)> {
    if candidate_raw.is_empty() || !candidate_raw.contains('{') {
        return None;
    }
    let mut pre: u8 = 0;
    let mut suf: u8 = 0;
    let mut found_any = false;
    let mut saw_brace_header = false;
    let mut prev_was_desecrated_hdr = false;
    for raw_line in candidate_raw.lines() {
        let l = raw_line.trim();
        if l.is_empty() {
            continue;
        }
        if starts_with_ascii_ci(l, "note:") {
            break;
        }
        if l.starts_with("--------") {
            prev_was_desecrated_hdr = false;
            continue;
        }
        if l.starts_with('{') && l.ends_with('}') {
            saw_brace_header = true;
            if contains_ascii_ci(l, "prefix modifier") || contains_ascii_ci(l, "desecrated prefix")
            {
                pre = pre.saturating_add(1);
                found_any = true;
                prev_was_desecrated_hdr = contains_ascii_ci(l, "desecrated");
            } else if contains_ascii_ci(l, "suffix modifier")
                || contains_ascii_ci(l, "desecrated suffix")
            {
                suf = suf.saturating_add(1);
                found_any = true;
                prev_was_desecrated_hdr = contains_ascii_ci(l, "desecrated");
            } else {
                prev_was_desecrated_hdr = false;
            }
            continue;
        }
        if !prev_was_desecrated_hdr {
            if is_unrevealed_desecrated_prefix_ci(l) {
                pre = pre.saturating_add(1);
                found_any = true;
            } else if is_unrevealed_desecrated_suffix_ci(l) {
                suf = suf.saturating_add(1);
                found_any = true;
            }
        }
        prev_was_desecrated_hdr = false;
    }
    if saw_brace_header && found_any {
        Some((pre, suf))
    } else {
        None
    }
}

/// Parses a PoE 2 modifier line that changes maximum allowed Prefix or Suffix modifiers,
/// returning `(delta_prefixes, delta_suffixes)`.
///
/// Supports both live PoE 2 1.0 wording (`"+1 Prefix Modifier allowed"`, `"-2 Suffix Modifiers allowed"`)
/// and explicit maximum wording (`"+1 to Maximum Prefix Modifiers"`, `"-1 to Maximum Suffix Modifiers"`),
/// case-insensitively with arbitrary signed integers (`±N`) and optional `Alt+Ctrl+C` range/tag suffixes.
fn parse_affix_cap_mod_line(line: &str) -> Option<(i32, i32)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('{') {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let sign = match *bytes.first()? {
        b'+' => 1i32,
        b'-' => -1i32,
        _ => return None,
    };
    let mut i = 1usize;
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return None;
    }
    let mag: i32 = trimmed[digit_start..i].parse().ok()?;
    let delta = sign.checked_mul(mag)?;

    let mut rest_norm = String::with_capacity(trimmed.len() - i);
    let _ = strip_ranges_and_compute_roll_into(&trimmed[i..], &mut rest_norm);
    let rest = rest_norm.trim();
    if rest == "prefix modifier allowed"
        || rest == "prefix modifiers allowed"
        || rest == "to maximum prefix modifier"
        || rest == "to maximum prefix modifiers"
    {
        Some((delta, 0))
    } else if rest == "suffix modifier allowed"
        || rest == "suffix modifiers allowed"
        || rest == "to maximum suffix modifier"
        || rest == "to maximum suffix modifiers"
    {
        Some((0, delta))
    } else {
        None
    }
}

/// Known PoE 2 1.0 special Ring/Amulet base types whose implicit alters prefix/suffix caps
/// (verified from PoB 2 `Data/Bases/ring.lua` and `Data/Bases/amulet.lua`).
fn special_base_affix_delta(text: &str) -> Option<(i32, i32)> {
    const SPECIAL_BASES: &[(&str, (i32, i32))] = &[
        // Ring bases (Data/Bases/ring.lua)
        ("dusk ring", (1, -1)),      // 4P / 2S
        ("gloam ring", (-1, 1)),     // 2P / 4S
        ("penumbra ring", (2, -2)),  // 5P / 1S
        ("tenebrous ring", (-2, 2)), // 1P / 5S
        // Amulet bases (Data/Bases/amulet.lua)
        ("dusk amulet", (1, -1)),      // 4P / 2S
        ("gloam amulet", (-1, 1)),     // 2P / 4S
        ("penumbra amulet", (2, -2)),  // 5P / 1S
        ("tenebrous amulet", (-2, 2)), // 1P / 5S
        ("absent amulet", (-1, -1)),   // 2P / 2S
        ("lament amulet", (-1, 0)),    // 2P / 3S
        ("twisted amulet", (-1, 0)),   // 2P / 3S
        ("portent amulet", (0, -1)),   // 3P / 2S
        ("distorted amulet", (0, -1)), // 3P / 2S
    ];
    for &(base_lower, delta) in SPECIAL_BASES {
        if contains_ascii_ci(text, base_lower) {
            return Some(delta);
        }
    }
    None
}

fn is_jewel_base_name(name: &str) -> bool {
    let t = name.trim();
    contains_ascii_ci(t, "jewel")
        || t.eq_ignore_ascii_case("ruby")
        || t.eq_ignore_ascii_case("emerald")
        || t.eq_ignore_ascii_case("sapphire")
        || t.eq_ignore_ascii_case("diamond")
        || t.eq_ignore_ascii_case("time-lost ruby")
        || t.eq_ignore_ascii_case("time-lost emerald")
        || t.eq_ignore_ascii_case("time-lost sapphire")
        || t.eq_ignore_ascii_case("time-lost diamond")
}

/// Returns `(max_prefixes, max_suffixes)` for a PoE 2 item base, handling:
/// - Magic items (`(1, 1)` + base `±N` deltas clamped to `(0..=2)`, e.g. Magic Dusk `2P/0S`,
///   Magic Gloam `0P/2S`, Magic Absent `0P/0S`, plus rune/enchant cap deltas on top)
/// - Rare Jewels (`2P/2S`, plus explicit/implicit cap modifiers such as Potent Liquid Contempt)
/// - Standard Rare gear (`3P/3S`, plus rune/enchant cap modifiers such as Serle's Triumph)
/// - Corrupted items whose implicit lines lack `Modifier allowed` (never falls back to non-3/3
///   base-name caps)
/// - Special PoE 2 1.0 Ring/Amulet base names (`Dusk`, `Gloam`, `Penumbra`, `Tenebrous`, `Absent`,
///   `Lament`, `Portent`, `Twisted`, `Distorted`) when `raw_text` lacks explicit implicit lines.
pub fn base_affix_caps(item_type: &str, raw_text: &str) -> (usize, usize) {
    base_affix_caps_inner(None, item_type, raw_text, false)
}

/// Computes `(max_prefixes, max_suffixes)` directly from raw PoE 2 clipboard text (or synthesized
/// Trade2 header/mod lines) and base name. Returns `(0, 0)` for Unique / Normal / Currency / Gem
/// rarities when explicitly specified in `raw_text`.
pub fn max_affix_caps_from_raw(raw_text: &str, base_name: &str) -> (u8, u8) {
    let (p, s) = base_affix_caps_inner(None, base_name, raw_text, true);
    (p.min(u8::MAX as usize) as u8, s.min(u8::MAX as usize) as u8)
}

fn base_affix_caps_inner(
    rarity_override: Option<&str>,
    item_type_or_base: &str,
    raw_text: &str,
    zero_non_magic_rare: bool,
) -> (usize, usize) {
    let mut is_magic = rarity_override.is_some_and(|r| r.eq_ignore_ascii_case("magic"))
        || contains_ascii_ci(item_type_or_base, "magic");
    let mut is_non_craft_rarity = rarity_override.is_some_and(|r| {
        !r.eq_ignore_ascii_case("magic") && !r.eq_ignore_ascii_case("rare") && !r.is_empty()
    });
    let mut is_jewel = is_jewel_base_name(item_type_or_base);
    let mut is_flask_or_charm = contains_ascii_ci(item_type_or_base, "flask")
        || contains_ascii_ci(item_type_or_base, "charm");

    for raw_line in raw_text.lines() {
        let l = raw_line.trim();
        if l.starts_with("--------") {
            break;
        }
        if let Some(rest) = l
            .strip_prefix("Rarity:")
            .or_else(|| starts_with_ascii_ci(l, "rarity:").then(|| &l["rarity:".len()..]))
        {
            let r = rest.trim();
            if r.eq_ignore_ascii_case("magic") {
                is_magic = true;
                is_non_craft_rarity = false;
            } else if r.eq_ignore_ascii_case("rare") {
                is_magic = false;
                is_non_craft_rarity = false;
            } else if !r.is_empty() {
                is_non_craft_rarity = true;
            }
        } else if let Some(rest) = l
            .strip_prefix("Item Class:")
            .or_else(|| starts_with_ascii_ci(l, "item class:").then(|| &l["item class:".len()..]))
        {
            if contains_ascii_ci(rest, "jewel") {
                is_jewel = true;
            }
            if contains_ascii_ci(rest, "flask") || contains_ascii_ci(rest, "charm") {
                is_flask_or_charm = true;
            }
        }
    }

    if zero_non_magic_rare && is_non_craft_rarity {
        return (0, 0);
    }

    let (default_p, default_s): (i32, i32) = if is_jewel {
        (2, 2)
    } else if is_flask_or_charm {
        (1, 1)
    } else {
        (3, 3)
    };

    let mut is_corrupted = false;
    let mut imp_dp: i32 = 0;
    let mut imp_ds: i32 = 0;
    let mut found_implicit_cap = false;
    let mut extra_dp: i32 = 0;
    let mut extra_ds: i32 = 0;

    for raw_line in raw_text.lines() {
        let l = raw_line.trim();
        if starts_with_ascii_ci(l, "note:") {
            break;
        }
        if l.eq_ignore_ascii_case("corrupted") || l.eq_ignore_ascii_case("twice corrupted") {
            is_corrupted = true;
            continue;
        }
        if let Some((dp, ds)) = parse_affix_cap_mod_line(l) {
            if matches!(
                infer_kind_from_trailing_tags(l),
                Some(ModKind::Rune | ModKind::Enchant)
            ) {
                extra_dp = extra_dp.saturating_add(dp);
                extra_ds = extra_ds.saturating_add(ds);
            } else {
                imp_dp = imp_dp.saturating_add(dp);
                imp_ds = imp_ds.saturating_add(ds);
                found_implicit_cap = true;
            }
        }
    }

    // Fallback to known PoE 2 1.0 base names ONLY when implicit cap lines aren't in `raw_text`
    // AND the item is NOT corrupted (corrupted implicits can overwrite the base's Modifier allowed implicit!).
    let (base_dp, base_ds) = if found_implicit_cap {
        (imp_dp, imp_ds)
    } else if is_corrupted {
        (0, 0)
    } else {
        let mut base_delta = special_base_affix_delta(item_type_or_base);
        if base_delta.is_none() {
            for raw_line in raw_text.lines() {
                let l = raw_line.trim();
                if l.starts_with("--------") {
                    break;
                }
                if let Some(d) = special_base_affix_delta(l) {
                    base_delta = Some(d);
                    break;
                }
            }
        }
        base_delta.unwrap_or((0, 0))
    };

    if is_magic {
        let magic_p = 1i32.saturating_add(base_dp).clamp(0, 2);
        let magic_s = 1i32.saturating_add(base_ds).clamp(0, 2);
        (
            magic_p.saturating_add(extra_dp).clamp(0, 6) as usize,
            magic_s.saturating_add(extra_ds).clamp(0, 6) as usize,
        )
    } else {
        let rare_p = default_p.saturating_add(base_dp).clamp(0, 6);
        let rare_s = default_s.saturating_add(base_ds).clamp(0, 6);
        (
            rare_p.saturating_add(extra_dp).clamp(0, 6) as usize,
            rare_s.saturating_add(extra_ds).clamp(0, 6) as usize,
        )
    }
}

/// Counts remaining open prefix/suffix slots for Magic or Rare items (using [`base_affix_caps`]
/// to support non-3/3 PoE 2 bases such as Dusk Ring 4P/2S Rare / 2P/0S Magic, Gloam Ring
/// 2P/4S Rare / 0P/2S Magic, Absent Amulet 2P/2S Rare / 0P/0S Magic, and Rare Jewels 2P/2S).
/// Prefers `Alt+Ctrl+C` modifier header blocks when present so multi-line hybrid modifiers count as 1 slot.
/// Returns `(None, None)` if non-advanced explicit modifiers contain unclassified `"MOD"` lines.
pub fn count_open_affixes(
    rarity: &str,
    item_type: &str,
    ranked: &[RankedAffix],
    candidate_raw: &str,
) -> (Option<u8>, Option<u8>) {
    let (max_p, max_s): (u8, u8) =
        if rarity.eq_ignore_ascii_case("rare") || rarity.eq_ignore_ascii_case("magic") {
            let (p, s) = base_affix_caps_inner(Some(rarity), item_type, candidate_raw, false);
            (p.min(u8::MAX as usize) as u8, s.min(u8::MAX as usize) as u8)
        } else {
            return (None, None);
        };

    if let Some((pre, suf)) = count_advanced_modifier_blocks(candidate_raw) {
        return (
            Some(max_p.saturating_sub(pre)),
            Some(max_s.saturating_sub(suf)),
        );
    }

    let mut pre: u8 = 0;
    let mut suf: u8 = 0;
    let mut low_buf = String::new();
    for af in ranked {
        match af.affix_type {
            AffixType::Prefix => pre = pre.saturating_add(1),
            AffixType::Suffix => suf = suf.saturating_add(1),
            AffixType::Fractured | AffixType::Crafted => {
                // Fractured/crafted affixes still occupy a prefix or suffix slot!
                lowercase_into(&af.text, &mut low_buf);
                match classify_affix_type_with_kind(ModKind::Explicit, &low_buf, item_type) {
                    AffixType::Prefix => pre = pre.saturating_add(1),
                    AffixType::Suffix => suf = suf.saturating_add(1),
                    _ => return (None, None),
                }
            }
            AffixType::Mod => {
                // Unclassified explicit modifier: avoid silently inflating open affix slots
                return (None, None);
            }
            AffixType::Implicit | AffixType::Rune | AffixType::Enchant => {}
        }
    }
    (
        Some(max_p.saturating_sub(pre)),
        Some(max_s.saturating_sub(suf)),
    )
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

struct AffixRankingContext<'a> {
    itype: &'a str,
    is_weapon: bool,
    is_shield: bool,
    is_caster_offhand: bool,
    is_boots: bool,
    is_gloves: bool,
    is_amulet: bool,
    is_ring: bool,
    is_body: bool,
    is_helm: bool,
    is_belt: bool,
    is_unique_item: bool,
    has_base_stats: bool,
    hit_chance: f64,
    fire_res: f64,
    cold_res: f64,
    light_res: f64,
    chaos_res: f64,
    fire_cap: f64,
    cold_cap: f64,
    light_cap: f64,
    pinned_stats: &'a [String],
    guide_kinds: Vec<GuideTagKind<'a>>,
}

impl<'a> AffixRankingContext<'a> {
    fn new(
        slot: &str,
        item_meta: &'a ItemMeta,
        base_stats: &HashMap<String, f64>,
        pinned_stats: &'a [String],
        guide_match: Option<&'a GuideItemMatch>,
    ) -> Self {
        let itype = item_meta.item_type.as_str();
        let is_weapon = slot.starts_with("Weapon 1")
            || contains_ascii_ci(itype, "mace")
            || contains_ascii_ci(itype, "axe")
            || contains_ascii_ci(itype, "sword")
            || contains_ascii_ci(itype, "bow")
            || contains_ascii_ci(itype, "crossbow")
            || contains_ascii_ci(itype, "wand")
            || contains_ascii_ci(itype, "staff")
            || contains_ascii_ci(itype, "staves")
            || contains_ascii_ci(itype, "spear")
            || contains_ascii_ci(itype, "quartersta")
            || contains_ascii_ci(itype, "warsta")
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

        let guide_matched: &[String] = guide_match
            .map(|gm| gm.matched_affixes.as_slice())
            .unwrap_or(&[]);
        let mut guide_kinds = Vec::with_capacity(guide_matched.len());
        for ga in guide_matched {
            guide_kinds.push(GuideTagKind::classify(ga));
        }

        Self {
            itype,
            is_weapon,
            is_shield,
            is_caster_offhand,
            is_boots: slot == "Boots",
            is_gloves: slot == "Gloves",
            is_amulet: slot == "Amulet",
            is_ring: slot.starts_with("Ring"),
            is_body: slot == "Body Armour",
            is_helm: slot == "Helmet",
            is_belt: slot == "Belt",
            is_unique_item: item_meta.rarity.is_unique_like(),
            has_base_stats: !base_stats.is_empty(),
            hit_chance: stat_val(base_stats, "HitChance"),
            fire_res: stat_val(base_stats, "FireResist"),
            cold_res: stat_val(base_stats, "ColdResist"),
            light_res: stat_val(base_stats, "LightningResist"),
            chaos_res: stat_val(base_stats, "ChaosResist"),
            fire_cap: stat_pos_or(base_stats, "FireResistMax", 75.0),
            cold_cap: stat_pos_or(base_stats, "ColdResistMax", 75.0),
            light_cap: stat_pos_or(base_stats, "LightningResistMax", 75.0),
            pinned_stats,
            guide_kinds,
        }
    }

    #[inline]
    fn is_pinned(&self, key: &str) -> bool {
        self.pinned_stats
            .iter()
            .any(|p| p.eq_ignore_ascii_case(key))
    }
}

struct ModLineFeatures {
    is_block_recovery: bool,
    is_armour_break: bool,
    is_minion_line: bool,
    is_skill_level_mod: bool,
    grants_all_ele_res: bool,
    grants_fire_res: bool,
    grants_cold_res: bool,
    grants_light_res: bool,
    grants_chaos_res: bool,
    is_dual_res: bool,
    is_ele_res_mod: bool,
    downside: bool,
}

fn extract_mod_features(m: &str) -> ModLineFeatures {
    let is_block_recovery = m.contains("stun and block recovery") || m.contains("block recovery");
    let is_armour_break = m.contains("armour break") || m.contains("break armour");
    let is_minion_line = m.starts_with("minions ")
        || m.contains("minions have ")
        || m.contains("minions gain ")
        || m.contains("minions deal ")
        || m.contains("minions regenerate ");
    let is_skill_level_mod = m.contains("level of all")
        || (m.contains("to level of") && (m.contains("skill") || m.contains("gem")));
    let is_resist_line = m.contains("resistance")
        && !is_minion_line
        && !m.contains("penetrates")
        && !m.contains("enemies")
        && !m.contains("enemy");
    let grants_all_ele_res = is_resist_line && m.contains("all elemental resistances");
    let grants_fire_res = is_resist_line
        && (m.contains("fire resistance") || (m.contains("resistances") && m.contains("fire")));
    let grants_cold_res = is_resist_line
        && (m.contains("cold resistance") || (m.contains("resistances") && m.contains("cold")));
    let grants_light_res = is_resist_line
        && (m.contains("lightning resistance")
            || (m.contains("resistances") && m.contains("lightning")));
    let grants_chaos_res = is_resist_line
        && (m.contains("chaos resistance") || (m.contains("resistances") && m.contains("chaos")));
    let resist_elem_count = usize::from(grants_fire_res)
        + usize::from(grants_cold_res)
        + usize::from(grants_light_res)
        + usize::from(grants_chaos_res);
    let is_dual_res = !grants_all_ele_res && resist_elem_count >= 2;
    let is_ele_res_mod =
        grants_all_ele_res || grants_fire_res || grants_cold_res || grants_light_res;

    ModLineFeatures {
        is_block_recovery,
        is_armour_break,
        is_minion_line,
        is_skill_level_mod,
        grants_all_ele_res,
        grants_fire_res,
        grants_cold_res,
        grants_light_res,
        grants_chaos_res,
        is_dual_res,
        is_ele_res_mod,
        downside: is_downside_mod(m),
    }
}

fn score_chase_and_offense_mod(
    m: &str,
    val: f64,
    feat: &ModLineFeatures,
    ctx: &AffixRankingContext<'_>,
) -> Option<(i32, &'static str)> {
    if is_unrevealed_desecrated_prefix_ci(m) || is_unrevealed_desecrated_suffix_ci(m) {
        return Some((55, "Unrevealed"));
    }
    if feat.downside {
        return Some((15, "Downside"));
    }
    if feat.is_skill_level_mod {
        return Some((96, "Chase"));
    }
    if feat.is_minion_line {
        return None;
    }

    if m.contains("movement speed") {
        let score = if ctx.is_boots {
            if val >= 20.0 { 98 } else { 92 }
        } else {
            86
        };
        let tag = if ctx.is_boots { "Mandatory" } else { "" };
        Some((score, tag))
    } else if m.contains("armour") && m.contains("elemental") && !feat.is_armour_break {
        Some((94, "Chase"))
    } else if m.contains("spirit") && !m.contains("spirit reservation") {
        let score = if ctx.is_body || ctx.is_amulet {
            if val >= 30.0 { 95 } else { 86 }
        } else {
            88
        };
        Some((score, "Core"))
    } else if m.contains("spirit reservation") {
        Some((84, "Core"))
    } else if m.contains("charm slot") && ctx.is_belt {
        Some((94, "Chase"))
    } else if m.contains("increased physical damage") && ctx.is_weapon {
        Some((if val >= 80.0 { 96 } else { 88 }, "Weapon Core"))
    } else if m.contains("increased spell damage")
        || m.contains("increased elemental damage")
        || m.contains("increased fire damage")
        || m.contains("increased cold damage")
        || m.contains("increased lightning damage")
        || m.contains("increased chaos damage")
    {
        if ctx.is_weapon || ctx.is_caster_offhand {
            Some((if val >= 60.0 { 92 } else { 85 }, "Weapon Core"))
        } else if ctx.is_ring || ctx.is_amulet || ctx.is_gloves {
            Some((if val >= 25.0 { 84 } else { 78 }, "DPS Core"))
        } else {
            Some((74, ""))
        }
    } else if m.contains("adds ") && m.contains("damage") {
        if ctx.is_weapon {
            Some((93, "Weapon Core"))
        } else if ctx.is_gloves || ctx.is_ring {
            Some((86, "DPS Core"))
        } else {
            Some((78, ""))
        }
    } else if m.contains("gain ") && m.contains("as extra ") && m.contains("damage") {
        let score = if ctx.is_weapon || ctx.is_caster_offhand {
            if val >= 20.0 { 92 } else { 88 }
        } else if ctx.is_ring || ctx.is_amulet || ctx.is_gloves {
            84
        } else {
            80
        };
        Some((score, "DPS Core"))
    } else {
        None
    }
}

fn score_defence_mod(
    m: &str,
    val: f64,
    feat: &ModLineFeatures,
    ctx: &AffixRankingContext<'_>,
) -> Option<(i32, &'static str)> {
    if feat.is_minion_line {
        return None;
    }
    if m.contains("maximum life") {
        let score = if ctx.is_body
            || ctx.is_belt
            || ctx.is_helm
            || ctx.is_shield
            || ctx.is_boots
            || ctx.is_gloves
            || ctx.is_amulet
            || ctx.is_ring
        {
            if val >= 70.0 { 91 } else { 84 }
        } else {
            76
        };
        return Some((score, "Core"));
    }
    if m.contains("maximum energy shield")
        || m.contains("to energy shield")
        || m.contains("increased energy shield")
    {
        let score = if ctx.is_body || ctx.is_helm || ctx.is_shield {
            82
        } else {
            74
        };
        return Some((score, ""));
    }
    if feat.is_block_recovery {
        return Some((38, ""));
    }
    if m.contains("block") {
        return Some((
            if ctx.is_shield { 93 } else { 82 },
            if ctx.is_shield { "Shield Core" } else { "" },
        ));
    }
    if (m.contains("increased armour") || m.contains("to armour")) && !feat.is_armour_break {
        let score = if ctx.is_shield {
            92
        } else if ctx.is_body || ctx.is_helm {
            80
        } else {
            70
        };
        return Some((score, if ctx.is_shield { "Shield Core" } else { "" }));
    }
    if m.contains("increased evasion") || m.contains("to evasion") {
        let score = if ctx.is_body || ctx.is_helm || ctx.is_boots {
            78
        } else {
            68
        };
        return Some((score, ""));
    }
    None
}

fn score_resist_mod(
    val: f64,
    feat: &ModLineFeatures,
    ctx: &AffixRankingContext<'_>,
) -> Option<(i32, &'static str)> {
    if feat.grants_all_ele_res {
        return Some((92, "Res Core"));
    }
    if feat.is_dual_res {
        let mut score = if ctx.is_ring || ctx.is_belt || ctx.is_boots || ctx.is_body {
            86
        } else {
            82
        };
        let uncapped_ele_count =
            usize::from(ctx.has_base_stats && feat.grants_fire_res && ctx.fire_res < ctx.fire_cap)
                + usize::from(
                    ctx.has_base_stats && feat.grants_cold_res && ctx.cold_res < ctx.cold_cap,
                )
                + usize::from(
                    ctx.has_base_stats && feat.grants_light_res && ctx.light_res < ctx.light_cap,
                );
        let fixes_chaos = ctx.has_base_stats && feat.grants_chaos_res && ctx.chaos_res < 0.0;
        let total_uncapped = uncapped_ele_count + usize::from(fixes_chaos);
        let tag = if total_uncapped > 0 {
            let effective_gain = val * (total_uncapped as f64);
            score = (score + if effective_gain >= 25.0 { 12 } else { 7 }).min(98);
            if uncapped_ele_count > 0 {
                "Fixes Res"
            } else {
                "Fixes Chaos"
            }
        } else {
            "Res Core"
        };
        return Some((score, tag));
    }
    if feat.grants_fire_res || feat.grants_cold_res || feat.grants_light_res {
        let mut score = if ctx.is_ring || ctx.is_belt || ctx.is_boots || ctx.is_body {
            82
        } else {
            78
        };
        // Boost if player is uncapped in this exact element (using dynamic PoB max res!)
        let uncapped = ctx.has_base_stats
            && ((feat.grants_fire_res && ctx.fire_res < ctx.fire_cap)
                || (feat.grants_cold_res && ctx.cold_res < ctx.cold_cap)
                || (feat.grants_light_res && ctx.light_res < ctx.light_cap));
        let tag = if uncapped {
            score += if val >= 25.0 { 12 } else { 7 };
            "Fixes Res"
        } else {
            ""
        };
        return Some((score, tag));
    }
    if feat.grants_chaos_res {
        return if ctx.has_base_stats && ctx.chaos_res < 0.0 {
            Some((86, "Fixes Chaos"))
        } else {
            Some((78, ""))
        };
    }
    None
}

fn score_secondary_and_utility_mod(
    m: &str,
    feat: &ModLineFeatures,
    ctx: &AffixRankingContext<'_>,
) -> (i32, &'static str) {
    if !feat.is_minion_line {
        if m.contains("attack speed") || m.contains("cast speed") {
            let score = if ctx.is_weapon || ctx.is_gloves {
                88
            } else if ctx.is_ring || ctx.is_amulet {
                82
            } else {
                75
            };
            return (score, "DPS Core");
        }
        if m.contains("critical") {
            let score = if ctx.is_weapon || ctx.is_amulet {
                86
            } else if ctx.is_gloves || ctx.is_helm {
                80
            } else {
                74
            };
            return (score, "");
        }
        if m.contains("rarity of items") {
            return (78, "");
        }
        if m.contains("all attributes") {
            return (if ctx.is_amulet || ctx.is_ring { 82 } else { 74 }, "");
        }
        if m.contains("accuracy") {
            return if ctx.hit_chance > 0.0 && ctx.hit_chance < 88.0 {
                (86, "Fixes Hit")
            } else {
                (54, "")
            };
        }
        if m.contains("strength") || m.contains("dexterity") || m.contains("intelligence") {
            return (if ctx.is_amulet || ctx.is_ring { 64 } else { 56 }, "");
        }
        if m.contains("leech") || m.contains("life regeneration") || m.contains("regenerate") {
            return (62, "");
        }
        if m.contains("mana regeneration")
            || m.contains("maximum mana")
            || m.contains("on kill")
            || m.contains("on hit")
            || m.contains("recoup")
        {
            return (58, "");
        }
        if m.contains("area of effect") || m.contains("skill effect duration") {
            return (66, "");
        }
        if m.contains("stun threshold") || m.contains("ailment threshold") {
            return (56, "");
        }
        if m.contains("light radius") {
            return (42, "");
        }
        if m.contains("thorns")
            || m.contains("attribute requirements")
            || m.contains("stun duration")
        {
            return (32, "");
        }
    }

    if feat.is_minion_line {
        let score = if m.contains("damage")
            || m.contains("attack and cast speed")
            || m.contains("attack speed")
            || m.contains("cast speed")
        {
            68
        } else {
            56
        };
        (score, "")
    } else if ctx.is_unique_item {
        // Unique/Relic special mechanics deserve Unique Orange!
        (93, "Unique")
    } else {
        (50, "")
    }
}

fn apply_pinned_and_guide_boosts(
    m: &str,
    feat: &ModLineFeatures,
    ctx: &AffixRankingContext<'_>,
    score: &mut i32,
    tag: &mut &'static str,
) {
    if feat.downside {
        return;
    }

    // Player-pinned build stats promotion (player-only; never promote minion lines)
    if !feat.is_minion_line
        && ((ctx.is_pinned("light_radius") && m.contains("light radius"))
            || (ctx.is_pinned("spirit") && m.contains("spirit"))
            || (ctx.is_pinned("armour") && m.contains("armour") && !feat.is_armour_break)
            || (ctx.is_pinned("ele_armour")
                && m.contains("armour")
                && m.contains("elemental")
                && !feat.is_armour_break)
            || (ctx.is_pinned("block") && m.contains("block") && !feat.is_block_recovery)
            || (ctx.is_pinned("es") && m.contains("energy shield"))
            || (ctx.is_pinned("crit") && m.contains("critical"))
            || (ctx.is_pinned("leech") && m.contains("leech"))
            || (ctx.is_pinned("rarity") && m.contains("rarity"))
            || (ctx.is_pinned("thorns") && m.contains("thorns")))
    {
        *score = (*score + 18).min(99);
        if tag.is_empty() {
            *tag = "Pinned";
        }
    }

    // Active Guide slot-goal boost (pre-classified once before the mod loop)
    if !ctx.guide_kinds.is_empty()
        && ctx
            .guide_kinds
            .iter()
            .any(|&gk| guide_affix_matches_mod(gk, m, feat))
    {
        *score = (*score + 10).min(99);
        if tag.is_empty() || *tag == "Core" {
            *tag = "Guide";
        }
    }
}

fn resolve_affix_metadata(
    line_trimmed: &str,
    raw_kind: ModKind,
    m: &str,
    itype: &str,
    adv_info: &HashMap<String, [Option<AdvancedModInfo>; 4]>,
    lookup_buf: &mut String,
) -> (AffixType, Option<u8>, Option<u8>) {
    let effective_kind = if raw_kind == ModKind::Explicit {
        infer_kind_from_trailing_tags(line_trimmed).unwrap_or(ModKind::Explicit)
    } else {
        raw_kind
    };
    let adv_bucket = AdvKindBucket::from_kind(effective_kind);
    let adv = if adv_info.is_empty() {
        None
    } else {
        normalize_lookup_key_into(line_trimmed, lookup_buf);
        adv_info
            .get(lookup_buf)
            .and_then(|slots| slots[adv_bucket.as_index()].as_ref())
    };
    let affix_type = if effective_kind == ModKind::Explicit {
        match adv.and_then(|a| a.is_prefix) {
            Some(true) => AffixType::Prefix,
            Some(false) => AffixType::Suffix,
            None => classify_affix_type_with_kind(effective_kind, m, itype),
        }
    } else {
        classify_affix_type_with_kind(effective_kind, m, itype)
    };
    let mod_tier = if adv_bucket == AdvKindBucket::Explicit {
        adv.and_then(|a| a.mod_tier)
    } else {
        None
    };
    let roll_pct = adv.and_then(|a| a.roll_pct);
    (affix_type, mod_tier, roll_pct)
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
    let ctx = AffixRankingContext::new(slot, item_meta, base_stats, pinned_stats, guide_match);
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
        let (raw_line, raw_kind): (&str, ModKind) = if use_raw_mods {
            let rm = &item_meta.props.raw_mods[idx];
            (rm.line.as_str(), rm.kind)
        } else {
            (item_meta.props.mods[idx].as_str(), ModKind::Explicit)
        };
        let line_trimmed = raw_line.trim();
        if is_property_line(line_trimmed) {
            continue;
        }

        lowercase_into(line_trimmed, &mut m_buf);
        let m = m_buf.as_str();
        let val = first_number(line_trimmed);
        let (affix_type, mod_tier, roll_pct) = resolve_affix_metadata(
            line_trimmed,
            raw_kind,
            m,
            ctx.itype,
            &adv_info,
            &mut lookup_buf,
        );

        let feat = extract_mod_features(m);
        let (mut score, mut tag) = score_chase_and_offense_mod(m, val, &feat, &ctx)
            .or_else(|| score_defence_mod(m, val, &feat, &ctx))
            .or_else(|| score_resist_mod(val, &feat, &ctx))
            .unwrap_or_else(|| score_secondary_and_utility_mod(m, &feat, &ctx));
        apply_pinned_and_guide_boosts(m, &feat, &ctx, &mut score, &mut tag);

        let tier = if score >= 90 {
            AffixTier::Unique
        } else if score >= 72 {
            AffixTier::Rare
        } else if score >= 45 {
            AffixTier::Magic
        } else {
            AffixTier::Normal
        };

        ranked.push(RankedAffix {
            text: line_trimmed.to_string(),
            affix_type,
            tier,
            priority: score,
            tag: tag.to_string(),
            mod_tier,
            roll_pct,
        });
    }

    // Order highest importance first; tie-break: PRE -> SUF -> FRAC -> CRAFT -> IMP -> RUNE
    ranked.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.affix_type.sort_order().cmp(&b.affix_type.sort_order()))
    });

    ranked
}

#[derive(Clone, Copy)]
enum GuideTagKind<'a> {
    ArmourAppliesToEle,
    Armour,
    MaximumLife,
    MaximumMana,
    EnergyShield,
    Evasion,
    BlockChance,
    Deflection,
    MovementSpeed,
    Spirit,
    CharmSlots,
    FireResistance,
    ColdResistance,
    LightningResistance,
    ChaosResistance,
    ElementalResistances,
    AttackSpeed,
    CastSpeed,
    CooldownRecovery,
    ProjectileSpeed,
    CriticalChance,
    CriticalDamage,
    Accuracy,
    PhysicalDamage,
    ElementalDamage,
    SpellDamage,
    MinionDamage,
    DamageOverTime,
    GainExtraDamage,
    MeleeSkillLevels,
    SpellSkillLevels,
    MinionSkillLevels,
    ProjectileSkillLevels,
    SkillLevels,
    AllAttributes,
    Strength,
    Dexterity,
    Intelligence,
    LightRadius,
    LifeRegen,
    LifeLeech,
    ManaRegen,
    ManaLeech,
    Recoup,
    ItemRarity,
    AreaOfEffect,
    Thorns,
    Stun,
    Custom(&'a str),
}

impl<'a> GuideTagKind<'a> {
    fn classify(guide_tag: &'a str) -> Self {
        let g = guide_tag.trim();
        if g.eq_ignore_ascii_case("Armour applies to Ele") {
            Self::ArmourAppliesToEle
        } else if g.eq_ignore_ascii_case("Armour") {
            Self::Armour
        } else if g.eq_ignore_ascii_case("Maximum Life") {
            Self::MaximumLife
        } else if g.eq_ignore_ascii_case("Maximum Mana") {
            Self::MaximumMana
        } else if g.eq_ignore_ascii_case("Energy Shield") {
            Self::EnergyShield
        } else if g.eq_ignore_ascii_case("Evasion") {
            Self::Evasion
        } else if g.eq_ignore_ascii_case("Block Chance") {
            Self::BlockChance
        } else if g.eq_ignore_ascii_case("Deflection") {
            Self::Deflection
        } else if g.eq_ignore_ascii_case("Movement Speed") {
            Self::MovementSpeed
        } else if g.eq_ignore_ascii_case("Spirit") {
            Self::Spirit
        } else if g.eq_ignore_ascii_case("Charm Slots") {
            Self::CharmSlots
        } else if g.eq_ignore_ascii_case("Fire Resistance") {
            Self::FireResistance
        } else if g.eq_ignore_ascii_case("Cold Resistance") {
            Self::ColdResistance
        } else if g.eq_ignore_ascii_case("Lightning Resistance") {
            Self::LightningResistance
        } else if g.eq_ignore_ascii_case("Chaos Resistance") {
            Self::ChaosResistance
        } else if g.eq_ignore_ascii_case("Elemental Resistances") {
            Self::ElementalResistances
        } else if g.eq_ignore_ascii_case("Attack Speed") {
            Self::AttackSpeed
        } else if g.eq_ignore_ascii_case("Cast Speed") {
            Self::CastSpeed
        } else if g.eq_ignore_ascii_case("Cooldown Recovery") {
            Self::CooldownRecovery
        } else if g.eq_ignore_ascii_case("Projectile Speed") {
            Self::ProjectileSpeed
        } else if g.eq_ignore_ascii_case("Critical Chance") {
            Self::CriticalChance
        } else if g.eq_ignore_ascii_case("Critical Damage") {
            Self::CriticalDamage
        } else if g.eq_ignore_ascii_case("Accuracy") {
            Self::Accuracy
        } else if g.eq_ignore_ascii_case("Physical Damage") {
            Self::PhysicalDamage
        } else if g.eq_ignore_ascii_case("Elemental Damage") {
            Self::ElementalDamage
        } else if g.eq_ignore_ascii_case("Spell Damage") {
            Self::SpellDamage
        } else if g.eq_ignore_ascii_case("Minion Damage") {
            Self::MinionDamage
        } else if g.eq_ignore_ascii_case("Damage over Time") {
            Self::DamageOverTime
        } else if g.eq_ignore_ascii_case("Gain Extra Damage") {
            Self::GainExtraDamage
        } else if g.eq_ignore_ascii_case("+Melee Skill Levels") {
            Self::MeleeSkillLevels
        } else if g.eq_ignore_ascii_case("+Spell Skill Levels") {
            Self::SpellSkillLevels
        } else if g.eq_ignore_ascii_case("+Minion Skill Levels") {
            Self::MinionSkillLevels
        } else if g.eq_ignore_ascii_case("+Projectile Skill Levels") {
            Self::ProjectileSkillLevels
        } else if g.eq_ignore_ascii_case("+Skill Levels") {
            Self::SkillLevels
        } else if g.eq_ignore_ascii_case("All Attributes") {
            Self::AllAttributes
        } else if g.eq_ignore_ascii_case("Strength") {
            Self::Strength
        } else if g.eq_ignore_ascii_case("Dexterity") {
            Self::Dexterity
        } else if g.eq_ignore_ascii_case("Intelligence") {
            Self::Intelligence
        } else if g.eq_ignore_ascii_case("Light Radius") {
            Self::LightRadius
        } else if g.eq_ignore_ascii_case("Life Regen") {
            Self::LifeRegen
        } else if g.eq_ignore_ascii_case("Life Leech") {
            Self::LifeLeech
        } else if g.eq_ignore_ascii_case("Mana Regen") {
            Self::ManaRegen
        } else if g.eq_ignore_ascii_case("Mana Leech") {
            Self::ManaLeech
        } else if g.eq_ignore_ascii_case("Recoup") {
            Self::Recoup
        } else if g.eq_ignore_ascii_case("Item Rarity") {
            Self::ItemRarity
        } else if g.eq_ignore_ascii_case("Area of Effect") {
            Self::AreaOfEffect
        } else if g.eq_ignore_ascii_case("Thorns") {
            Self::Thorns
        } else if g.eq_ignore_ascii_case("Stun") {
            Self::Stun
        } else {
            Self::Custom(g)
        }
    }
}

fn guide_affix_matches_mod(kind: GuideTagKind<'_>, m: &str, feat: &ModLineFeatures) -> bool {
    if feat.is_minion_line
        && !matches!(
            kind,
            GuideTagKind::MinionDamage
                | GuideTagKind::MinionSkillLevels
                | GuideTagKind::SkillLevels
        )
    {
        return false;
    }
    match kind {
        GuideTagKind::ArmourAppliesToEle => {
            m.contains("armour") && m.contains("elemental") && !feat.is_armour_break
        }
        GuideTagKind::Armour => m.contains("armour") && !feat.is_armour_break,
        GuideTagKind::MaximumLife => m.contains("maximum life"),
        GuideTagKind::MaximumMana => m.contains("maximum mana"),
        GuideTagKind::EnergyShield => m.contains("energy shield"),
        GuideTagKind::Evasion => m.contains("evasion"),
        GuideTagKind::BlockChance => m.contains("block") && !feat.is_block_recovery,
        GuideTagKind::Deflection => m.contains("deflect"),
        GuideTagKind::MovementSpeed => m.contains("movement speed"),
        GuideTagKind::Spirit => m.contains("spirit"),
        GuideTagKind::CharmSlots => m.contains("charm slot"),
        GuideTagKind::FireResistance => feat.grants_fire_res || feat.grants_all_ele_res,
        GuideTagKind::ColdResistance => feat.grants_cold_res || feat.grants_all_ele_res,
        GuideTagKind::LightningResistance => feat.grants_light_res || feat.grants_all_ele_res,
        GuideTagKind::ChaosResistance => feat.grants_chaos_res,
        GuideTagKind::ElementalResistances => feat.is_ele_res_mod,
        GuideTagKind::AttackSpeed => m.contains("attack speed") || m.contains("skill speed"),
        GuideTagKind::CastSpeed => m.contains("cast speed") || m.contains("skill speed"),
        GuideTagKind::CooldownRecovery => m.contains("cooldown recovery"),
        GuideTagKind::ProjectileSpeed => m.contains("projectile speed"),
        GuideTagKind::CriticalChance => {
            (m.contains("critical hit chance")
                || m.contains("critical strike chance")
                || m.contains("critical spell chance"))
                && !m.contains("enemies")
                && !m.contains("enemy")
        }
        GuideTagKind::CriticalDamage => {
            (m.contains("critical damage") || m.contains("critical strike multiplier"))
                && !m.contains("damage from critical")
                && !m.contains("enemies")
                && !m.contains("enemy")
        }
        GuideTagKind::Accuracy => m.contains("accuracy"),
        GuideTagKind::PhysicalDamage => m.contains("physical damage"),
        GuideTagKind::ElementalDamage => {
            m.contains("elemental damage")
                || m.contains("fire damage")
                || m.contains("cold damage")
                || m.contains("lightning damage")
        }
        GuideTagKind::SpellDamage => m.contains("spell damage"),
        GuideTagKind::MinionDamage => {
            m.contains("minion") && (m.contains("damage") || m.contains("attack and cast speed"))
        }
        GuideTagKind::DamageOverTime => {
            m.contains("damage over time")
                || (m.contains("bleed") && m.contains("damage"))
                || (m.contains("bleeding") && m.contains("damage"))
                || (m.contains("poison") && m.contains("damage"))
                || (m.contains("ignite") && m.contains("damage"))
                || (m.contains("magnitude of")
                    && (m.contains("bleed")
                        || m.contains("poison")
                        || m.contains("ignite")
                        || m.contains("ailment")))
        }
        GuideTagKind::GainExtraDamage => {
            m.contains("gain ") && m.contains("as extra ") && m.contains("damage")
        }
        GuideTagKind::MeleeSkillLevels => {
            feat.is_skill_level_mod
                && (m.contains("melee") || m.contains("all skills") || m.contains("all skill gems"))
        }
        GuideTagKind::SpellSkillLevels => {
            feat.is_skill_level_mod
                && (m.contains("spell") || m.contains("all skills") || m.contains("all skill gems"))
        }
        GuideTagKind::MinionSkillLevels => {
            feat.is_skill_level_mod
                && (m.contains("minion")
                    || m.contains("all skills")
                    || m.contains("all skill gems"))
        }
        GuideTagKind::ProjectileSkillLevels => {
            feat.is_skill_level_mod
                && (m.contains("projectile")
                    || m.contains("all skills")
                    || m.contains("all skill gems"))
        }
        GuideTagKind::SkillLevels => feat.is_skill_level_mod,
        GuideTagKind::AllAttributes => m.contains("all attributes"),
        GuideTagKind::Strength => m.contains("strength") || m.contains("all attributes"),
        GuideTagKind::Dexterity => m.contains("dexterity") || m.contains("all attributes"),
        GuideTagKind::Intelligence => m.contains("intelligence") || m.contains("all attributes"),
        GuideTagKind::LightRadius => m.contains("light radius"),
        GuideTagKind::LifeRegen => {
            (m.contains("regenerate") || m.contains("life regeneration")) && m.contains("life")
        }
        GuideTagKind::LifeLeech => m.contains("leech") && m.contains("life"),
        GuideTagKind::ManaRegen => {
            m.contains("mana regeneration") || (m.contains("regenerate") && m.contains("mana"))
        }
        GuideTagKind::ManaLeech => m.contains("leech") && m.contains("mana"),
        GuideTagKind::Recoup => m.contains("recoup"),
        GuideTagKind::ItemRarity => m.contains("rarity of items"),
        GuideTagKind::AreaOfEffect => m.contains("area of effect"),
        GuideTagKind::Thorns => m.contains("thorns"),
        GuideTagKind::Stun => m.contains("stun") && !feat.is_block_recovery,
        GuideTagKind::Custom(g) => {
            // Fallback substring matches for custom / legacy guide tags
            (contains_ascii_ci(g, "life") && m.contains("maximum life"))
                || (contains_ascii_ci(g, "armour") && m.contains("armour") && !feat.is_armour_break)
                || (contains_ascii_ci(g, "block") && m.contains("block") && !feat.is_block_recovery)
                || (contains_ascii_ci(g, "movement") && m.contains("movement speed"))
                || (contains_ascii_ci(g, "skill") && feat.is_skill_level_mod)
        }
    }
}

#[cfg(test)]
mod tests;
