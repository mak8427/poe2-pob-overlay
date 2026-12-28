use poe2_core::affix::is_property_line;
pub use poe2_core::item_text::parse_item_header;
use poe2_core::item_text::{clean_mod_line_fast, parse_item_header_slices, strip_ascii_suffix_ci};
use poe2_core::text::{
    contains_ascii_ci, ends_with_ascii_ci, lowercase_into, strip_ascii_prefix_ci,
};
#[cfg(test)]
use poe2_core::types::{ItemHeader, ItemRarity};
use poe2_core::types::{ItemMeta, ItemProps};
use std::borrow::Cow;

fn is_non_equippable_class(item_class: &str) -> bool {
    const NON_GEAR: &[&str] = &[
        "currency",
        "skill gem",
        "support gem",
        "spirit gem",
        "meta gem",
        "uncut",
        "tablet",
        "precursor",
        "rune",
        "soul core",
        "omen",
        "quest",
        "divination",
        "fragment",
        "logbook",
        "expedition",
        "relic",
        "barya",
        "ultimatum",
        "inscribed",
        "catalyst",
        "distilled",
        "essence",
        "splinter",
        "breach",
        "simulacrum",
        "pinnacle",
        "vault key",
        "misc map",
        "socketable",
        "idol",
        "liquid emotion",
        "abyssal bone",
        "forgemark",
        "delirium",
        "bloodmark",
        "bloodvial",
        "verisium",
        "alloy",
        "augment",
    ];
    NON_GEAR.iter().any(|k| contains_ascii_ci(item_class, k))
}

pub fn is_poe_item(text: &str) -> bool {
    let t = text
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim_start();
    if !(t.starts_with("Item Class:") || t.starts_with("Rarity:")) {
        return false;
    }
    for raw in t.lines() {
        let line = raw.trim();
        if line.starts_with("--------") {
            break;
        }
        if let Some(cls) = strip_ascii_prefix_ci(line, "Item Class:") {
            if is_non_equippable_class(cls.trim()) {
                return false;
            }
        } else if let Some(rarity) = strip_ascii_prefix_ci(line, "Rarity:") {
            let r = rarity.trim();
            if r.eq_ignore_ascii_case("currency")
                || r.eq_ignore_ascii_case("gem")
                || r.eq_ignore_ascii_case("divination card")
            {
                return false;
            }
        }
    }
    true
}

pub(crate) fn is_unidentified_item(item_text: &str) -> bool {
    for raw in item_text.lines() {
        let l = raw.trim();
        if strip_ascii_prefix_ci(l, "Note:").is_some() {
            break;
        }
        if l == "Unidentified" {
            return true;
        }
    }
    false
}

fn count_rune_sockets(rest: &str) -> i64 {
    rest.split(|c: char| c.is_whitespace() || c == '-')
        .filter(|tok| matches!(*tok, "S" | "A"))
        .count() as i64
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ClipboardItemExtras {
    pub corrupted: bool,
    pub item_level: i64,
    pub sockets: i64,
    pub est_runes: i64,
    pub req_level: i64,
    pub req_str: i64,
    pub req_dex: i64,
    pub req_int: i64,
}

fn parse_req_int(rest: &str) -> Option<i64> {
    parse_leading_f64(rest)
        .map(|v| v.round() as i64)
        .filter(|&v| v > 0)
}

fn skip_paren_tags(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix('(')
            && let Some(close) = rest.find(')')
        {
            s = &rest[close + 1..];
            continue;
        }
        return s;
    }
}

fn strip_req_keyword<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = strip_ascii_prefix_ci(s, kw)?;
    if let Some(after_colon) = rest.strip_prefix(':') {
        Some(after_colon)
    } else if rest.starts_with(char::is_whitespace) {
        Some(rest)
    } else {
        None
    }
}

fn parse_req_fragment(frag: &str, out: &mut ClipboardItemExtras) {
    let f = frag.trim();
    if f.is_empty() {
        return;
    }
    // Prefix forms: `Level: 65 (unmet)`, `Level 65`, `Str: 150 (augmented)`, `Strength 150`
    if let Some(rest) = strip_req_keyword(f, "Level") {
        if let Some(v) = parse_req_int(rest) {
            out.req_level = out.req_level.max(v);
        }
        return;
    }
    if let Some(rest) = strip_req_keyword(f, "Strength").or_else(|| strip_req_keyword(f, "Str")) {
        if let Some(v) = parse_req_int(rest) {
            out.req_str = out.req_str.max(v);
        }
        return;
    }
    if let Some(rest) = strip_req_keyword(f, "Dexterity").or_else(|| strip_req_keyword(f, "Dex")) {
        if let Some(v) = parse_req_int(rest) {
            out.req_dex = out.req_dex.max(v);
        }
        return;
    }
    if let Some(rest) = strip_req_keyword(f, "Intelligence").or_else(|| strip_req_keyword(f, "Int"))
    {
        if let Some(v) = parse_req_int(rest) {
            out.req_int = out.req_int.max(v);
        }
        return;
    }

    // Suffix forms: `120 Str`, `120 (unmet) Str`, `120 (augmented) (unmet) Strength`, `80 Dex (unmet)`
    if let Some(v) = parse_req_int(f) {
        let after_num_start = f.trim_start().trim_start_matches('+');
        let num_end = after_num_start
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(after_num_start.len());
        let tail = skip_paren_tags(&after_num_start[num_end..]);
        let word_end = tail
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(tail.len());
        let word = &tail[..word_end];
        if word.eq_ignore_ascii_case("str") || word.eq_ignore_ascii_case("strength") {
            out.req_str = out.req_str.max(v);
        } else if word.eq_ignore_ascii_case("dex") || word.eq_ignore_ascii_case("dexterity") {
            out.req_dex = out.req_dex.max(v);
        } else if word.eq_ignore_ascii_case("int") || word.eq_ignore_ascii_case("intelligence") {
            out.req_int = out.req_int.max(v);
        }
    }
}

pub(crate) fn parse_clipboard_item_extras(item_text: &str) -> ClipboardItemExtras {
    let mut out = ClipboardItemExtras::default();
    let mut rune_lines = 0i64;
    let mut in_requirements = false;
    let mut in_bonded = false;

    for raw in item_text.lines() {
        let l = raw.trim();
        if strip_ascii_prefix_ci(l, "Note:").is_some() {
            break;
        }
        if l.starts_with("--------") {
            in_requirements = false;
            in_bonded = false;
            continue;
        }
        if l.is_empty() {
            in_bonded = false;
            continue;
        }
        if strip_ascii_prefix_ci(l, "Bonded:").is_some() {
            in_bonded = !ends_with_ascii_ci(l, "(rune)");
            continue;
        }
        if in_bonded {
            if ends_with_ascii_ci(l, "(rune)") {
                in_bonded = false;
            }
            continue;
        }
        if l.eq_ignore_ascii_case("corrupted")
            || l.eq_ignore_ascii_case("twice corrupted")
            || l.eq_ignore_ascii_case("mirrored")
            || l.eq_ignore_ascii_case("sanctified")
        {
            out.corrupted = true;
        } else if let Some(rest) = strip_ascii_prefix_ci(l, "Requirements:")
            .or_else(|| strip_ascii_prefix_ci(l, "Requires:"))
            .or_else(|| strip_ascii_prefix_ci(l, "Requires "))
        {
            in_requirements = true;
            if !rest.trim().is_empty() {
                for frag in rest.split(',') {
                    parse_req_fragment(frag, &mut out);
                }
            }
        } else if in_requirements {
            for frag in l.split(',') {
                parse_req_fragment(frag, &mut out);
            }
        } else if let Some(rest) = strip_ascii_prefix_ci(l, "LevelReq:")
            && let Some(v) = parse_req_int(rest)
        {
            out.req_level = out.req_level.max(v);
        } else if let Some(rest) = strip_ascii_prefix_ci(l, "Item Level:")
            && let Some(ilvl) = parse_req_int(rest)
        {
            out.item_level = ilvl;
        } else if let Some(rest) = strip_ascii_prefix_ci(l, "Sockets:") {
            // Count ONLY 'S' (rune/soul core) and 'A' (abyssal/augment) tokens; never count 'J' jewel sockets!
            out.sockets = out.sockets.max(count_rune_sockets(rest));
        } else if ends_with_ascii_ci(l, "(rune)") {
            rune_lines += 1;
        }
    }
    out.est_runes = if out.sockets > 0 && rune_lines > 0 {
        estimate_used_rune_sockets(item_text, out.sockets)
    } else {
        rune_lines
    };
    out
}

fn is_pure_prose_unique_flavor_section(raw_sec: &str) -> bool {
    let mut saw_line = false;
    for l in raw_sec.lines().map(str::trim).filter(|l| !l.is_empty()) {
        saw_line = true;
        if l.as_bytes().iter().any(u8::is_ascii_digit)
            || l.starts_with('{')
            || (l.starts_with('(') && l.ends_with(')'))
            || is_property_line(l)
            || strip_ascii_prefix_ci(l, "Grants Skill:").is_some()
            || strip_ascii_prefix_ci(l, "Allocates").is_some()
            || strip_ascii_prefix_ci(l, "Bonded:").is_some()
            || ends_with_ascii_ci(l, "(implicit)")
            || ends_with_ascii_ci(l, "(enchant)")
            || ends_with_ascii_ci(l, "(rune)")
            || ends_with_ascii_ci(l, "(fractured)")
            || ends_with_ascii_ci(l, "(desecrated)")
            || ends_with_ascii_ci(l, "(crafted)")
            || ends_with_ascii_ci(l, "(mutated)")
            || ends_with_ascii_ci(l, "(augmented)")
        {
            return false;
        }
    }
    saw_line
}

pub(crate) fn parse_lightweight_item_meta(raw_item: &str) -> ItemMeta {
    let hdr = parse_item_header(raw_item);
    let is_unique = hdr.rarity.is_unique_like();
    let mut props = ItemProps::default();
    let mut mods = Vec::new();
    let mut b_stack = [0u8; 256];
    let mut c_stack = [0u8; 256];
    let mut bracket_buf = String::new();
    let mut clean_buf = String::new();
    let mut non_empty_sec_idx = 0usize;

    'sections: for raw_sec in raw_item.split("--------") {
        let has_any = raw_sec.lines().any(|l| !l.trim().is_empty());
        if !has_any {
            continue;
        }
        let sec_idx = non_empty_sec_idx;
        non_empty_sec_idx += 1;

        if is_unique && sec_idx > 0 && is_pure_prose_unique_flavor_section(raw_sec) {
            continue;
        }

        for raw in raw_sec.lines() {
            let l = raw.trim();
            if l.is_empty() {
                continue;
            }
            if strip_ascii_prefix_ci(l, "Note:").is_some() {
                break 'sections;
            }
            if l.starts_with('{') || (l.starts_with('(') && l.ends_with(')')) {
                continue;
            }
            if let Some(rest) = strip_ascii_prefix_ci(l, "Armour:") {
                if let Some(v) = parse_leading_f64(rest) {
                    props.armour = v;
                }
                continue;
            }
            if let Some(rest) = strip_ascii_prefix_ci(l, "Evasion Rating:")
                .or_else(|| strip_ascii_prefix_ci(l, "Evasion:"))
            {
                if let Some(v) = parse_leading_f64(rest) {
                    props.evasion = v;
                }
                continue;
            }
            if let Some(rest) = strip_ascii_prefix_ci(l, "Energy Shield:") {
                if let Some(v) = parse_leading_f64(rest) {
                    props.energy_shield = v;
                }
                continue;
            }
            if let Some(rest) = strip_ascii_prefix_ci(l, "Block Chance:")
                .or_else(|| strip_ascii_prefix_ci(l, "Chance to Block:"))
            {
                if let Some(v) = parse_leading_f64(rest) {
                    props.block_chance = v;
                }
                continue;
            }
            if strip_ascii_prefix_ci(l, "Physical Damage:").is_some() {
                props.phys_dps = 1.0;
                continue;
            }
            if strip_ascii_prefix_ci(l, "Elemental Damage:").is_some()
                || strip_ascii_prefix_ci(l, "Fire Damage:").is_some()
                || strip_ascii_prefix_ci(l, "Cold Damage:").is_some()
                || strip_ascii_prefix_ci(l, "Lightning Damage:").is_some()
            {
                props.ele_dps = 1.0;
                continue;
            }
            if strip_ascii_prefix_ci(l, "Chaos Damage:").is_some() {
                props.chaos_dps = 1.0;
                continue;
            }
            if !is_property_line(l) && l != hdr.name && l != hdr.base {
                let cleaned = clean_mod_line_fast(
                    l,
                    &mut b_stack,
                    &mut c_stack,
                    &mut bracket_buf,
                    &mut clean_buf,
                );
                if !cleaned.is_empty() {
                    mods.push(cleaned.to_string());
                }
            }
        }
    }
    props.mods = mods;
    ItemMeta {
        item_name: if !hdr.name.is_empty() {
            hdr.name
        } else {
            hdr.base.clone()
        },
        base_name: hdr.base,
        item_type: hdr.item_class,
        rarity: hdr.rarity,
        props,
        ..Default::default()
    }
}

pub(crate) fn parse_leading_f64(s: &str) -> Option<f64> {
    let t = s.trim_start().trim_start_matches('+');
    let end = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    if end == 0 {
        return None;
    }
    t[..end].parse::<f64>().ok().filter(|v| v.is_finite())
}

pub(crate) fn is_two_hand_type(item_type: &str) -> bool {
    contains_ascii_ci(item_type, "two hand")
        || contains_ascii_ci(item_type, "bow")
        || contains_ascii_ci(item_type, "crossbow")
        || contains_ascii_ci(item_type, "quartersta")
        || contains_ascii_ci(item_type, "warsta")
        || contains_ascii_ci(item_type, "staff")
        || contains_ascii_ci(item_type, "staves")
        || contains_ascii_ci(item_type, "talisman")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PotentialClass {
    MartialWeapon,
    ArmourOrOffhand,
}

fn classify_potential_item(item_class: &str) -> Option<PotentialClass> {
    if item_class.is_empty() {
        return None;
    }
    if contains_ascii_ci(item_class, "mace")
        || contains_ascii_ci(item_class, "axe")
        || contains_ascii_ci(item_class, "sword")
        || contains_ascii_ci(item_class, "bow")
        || contains_ascii_ci(item_class, "crossbow")
        || contains_ascii_ci(item_class, "quartersta")
        || contains_ascii_ci(item_class, "warsta")
        || contains_ascii_ci(item_class, "spear")
        || contains_ascii_ci(item_class, "flail")
        || contains_ascii_ci(item_class, "dagger")
        || contains_ascii_ci(item_class, "claw")
        || contains_ascii_ci(item_class, "talisman")
    {
        return Some(PotentialClass::MartialWeapon);
    }
    if contains_ascii_ci(item_class, "body armour")
        || contains_ascii_ci(item_class, "helmet")
        || contains_ascii_ci(item_class, "gloves")
        || contains_ascii_ci(item_class, "boots")
        || contains_ascii_ci(item_class, "shield")
        || contains_ascii_ci(item_class, "buckler")
        || contains_ascii_ci(item_class, "focus")
        || contains_ascii_ci(item_class, "foci")
    {
        return Some(PotentialClass::ArmourOrOffhand);
    }
    None
}

fn has_whole_phrase_ci(haystack: &str, phrase_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let p = phrase_lower.as_bytes();
    let plen = p.len();
    if plen == 0 || plen > h.len() {
        return false;
    }
    let first = p[0];
    let first_upper = first.to_ascii_uppercase();
    let limit = h.len() - plen;
    let mut i = 0;
    while i <= limit {
        let b = h[i];
        if (b == first || b == first_upper) && h[i..i + plen].eq_ignore_ascii_case(p) {
            let left_ok = i == 0 || !h[i - 1].is_ascii_alphanumeric();
            let right_idx = i + plen;
            let right_ok = right_idx == h.len() || !h[right_idx].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn infer_potential_class_from_parts(
    item_class: &str,
    name: &str,
    base: &str,
    has_phys_dmg: bool,
    has_weapon_prop: bool,
    has_armour_prop: bool,
) -> Option<PotentialClass> {
    if !item_class.is_empty() {
        return classify_potential_item(item_class);
    }

    // Fallback when `Item Class:` is absent (e.g., Trade Page Ranker scrapes):
    // inspect base name and native property lines using whole-word exclusion matching
    // so names like "Dualstring Bow", "Ringmail", "Flaring", or "Wandering" are never
    // falsely rejected as Rings/Wands.
    let base_src = if !base.is_empty() { base } else { name };
    const EXCLUDED_BASE_PHRASES: &[&str] = &[
        "staff",
        "staves",
        "ring",
        "rings",
        "amulet",
        "amulets",
        "belt",
        "belts",
        "wand",
        "wands",
        "sceptre",
        "sceptres",
        "quiver",
        "quivers",
        "flask",
        "flasks",
        "charm",
        "charms",
        "jewel",
        "jewels",
        "waystone",
        "waystones",
        "tablet",
        "tablets",
        "rune",
        "runes",
        "soul core",
        "soul cores",
        "idol",
        "idols",
    ];
    if EXCLUDED_BASE_PHRASES
        .iter()
        .any(|p| has_whole_phrase_ci(base_src, p))
    {
        return None;
    }

    if let Some(cls) = classify_potential_item(base_src) {
        return Some(cls);
    }

    if has_phys_dmg && has_weapon_prop {
        return Some(PotentialClass::MartialWeapon);
    }
    if has_armour_prop {
        return Some(PotentialClass::ArmourOrOffhand);
    }

    if contains_ascii_ci(base_src, "hammer")
        || contains_ascii_ci(base_src, "maul")
        || contains_ascii_ci(base_src, "club")
        || contains_ascii_ci(base_src, "cleaver")
        || contains_ascii_ci(base_src, "blade")
        || contains_ascii_ci(base_src, "sabre")
        || contains_ascii_ci(base_src, "rapier")
        || contains_ascii_ci(base_src, "pike")
        || contains_ascii_ci(base_src, "lance")
    {
        return Some(PotentialClass::MartialWeapon);
    }
    if contains_ascii_ci(base_src, "plate")
        || contains_ascii_ci(base_src, "mail")
        || contains_ascii_ci(base_src, "vestment")
        || contains_ascii_ci(base_src, "robe")
        || contains_ascii_ci(base_src, "brigandine")
        || contains_ascii_ci(base_src, "garb")
        || contains_ascii_ci(base_src, "jacket")
        || contains_ascii_ci(base_src, "helm")
        || contains_ascii_ci(base_src, "crown")
        || contains_ascii_ci(base_src, "mask")
        || contains_ascii_ci(base_src, "hood")
        || contains_ascii_ci(base_src, "cap")
        || contains_ascii_ci(base_src, "circlet")
        || contains_ascii_ci(base_src, "gauntlets")
        || contains_ascii_ci(base_src, "mitts")
        || contains_ascii_ci(base_src, "bracers")
        || contains_ascii_ci(base_src, "wraps")
        || contains_ascii_ci(base_src, "greaves")
        || contains_ascii_ci(base_src, "sabatons")
        || contains_ascii_ci(base_src, "shoes")
        || contains_ascii_ci(base_src, "slippers")
        || contains_ascii_ci(base_src, "sandals")
    {
        return Some(PotentialClass::ArmourOrOffhand);
    }
    None
}

#[cfg(test)]
fn infer_potential_class(raw_text: &str, header: &ItemHeader) -> Option<PotentialClass> {
    let mut has_phys_dmg = false;
    let mut has_weapon_prop = false;
    let mut has_armour_prop = false;
    if header.item_class.is_empty() {
        for raw in raw_text.lines() {
            let l = raw.trim();
            if strip_ascii_prefix_ci(l, "Physical Damage:").is_some() {
                has_phys_dmg = true;
            } else if strip_ascii_prefix_ci(l, "Attacks per Second:").is_some()
                || strip_ascii_prefix_ci(l, "Critical Hit Chance:").is_some()
                || strip_ascii_prefix_ci(l, "Weapon Range:").is_some()
            {
                has_weapon_prop = true;
            } else if strip_ascii_prefix_ci(l, "Armour:").is_some()
                || strip_ascii_prefix_ci(l, "Evasion Rating:").is_some()
                || strip_ascii_prefix_ci(l, "Evasion:").is_some()
                || strip_ascii_prefix_ci(l, "Energy Shield:").is_some()
                || strip_ascii_prefix_ci(l, "Block Chance:").is_some()
                || strip_ascii_prefix_ci(l, "Chance to Block:").is_some()
            {
                has_armour_prop = true;
            }
        }
    }
    infer_potential_class_from_parts(
        &header.item_class,
        &header.name,
        &header.base,
        has_phys_dmg,
        has_weapon_prop,
        has_armour_prop,
    )
}

fn parse_range_upper_f64(s: &str) -> Option<f64> {
    let (_, rest) = s.split_once(" to ")?;
    parse_leading_f64(rest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuneSlotContext {
    Armour,
    CasterWeapon,
    MartialWeapon,
    Unknown,
}

fn infer_rune_slot_context_from_parts(
    cls: &str,
    name: &str,
    base: &str,
    pot_class: Option<PotentialClass>,
) -> RuneSlotContext {
    let base_src = if !base.is_empty() { base } else { name };

    if !cls.is_empty() {
        if contains_ascii_ci(cls, "quartersta") || contains_ascii_ci(cls, "warsta") {
            return RuneSlotContext::MartialWeapon;
        }
        if contains_ascii_ci(cls, "wand")
            || contains_ascii_ci(cls, "staff")
            || contains_ascii_ci(cls, "staves")
            || contains_ascii_ci(cls, "sceptre")
        {
            return RuneSlotContext::CasterWeapon;
        }
    } else if contains_ascii_ci(base_src, "quartersta") || contains_ascii_ci(base_src, "warsta") {
        return RuneSlotContext::MartialWeapon;
    } else if has_whole_phrase_ci(base_src, "wand")
        || has_whole_phrase_ci(base_src, "wands")
        || has_whole_phrase_ci(base_src, "staff")
        || has_whole_phrase_ci(base_src, "staves")
        || has_whole_phrase_ci(base_src, "sceptre")
        || has_whole_phrase_ci(base_src, "sceptres")
    {
        return RuneSlotContext::CasterWeapon;
    }

    match pot_class {
        Some(PotentialClass::ArmourOrOffhand) => RuneSlotContext::Armour,
        Some(PotentialClass::MartialWeapon) => RuneSlotContext::MartialWeapon,
        None => RuneSlotContext::Unknown,
    }
}

/// Returns `(single_rune_max, use_upper_range)` for common PoE 2 socketable runes / soul cores
/// matching current PoB 2 `Data/ModRunes.lua` maximums so identical runes summed onto a single
/// `(rune)` clipboard line are counted accurately.
fn single_rune_cap(low: &str, ctx: RuneSlotContext) -> Option<(f64, bool)> {
    if low.contains("increased physical damage")
        || low.contains("increased armour, evasion and energy shield")
    {
        return Some((20.0, false));
    }
    if low.contains("to all elemental resistances") {
        // Soul Core of Citaqualotl on armour is +6% all res (unlimited -> 2x = +12%).
        let cap = match ctx {
            RuneSlotContext::Armour | RuneSlotContext::Unknown => 6.0,
            RuneSlotContext::CasterWeapon | RuneSlotContext::MartialWeapon => 20.0,
        };
        return Some((cap, false));
    }
    if low.contains("to fire resistance")
        || low.contains("to cold resistance")
        || low.contains("to lightning resistance")
    {
        return Some((22.0, false));
    }
    if low.contains("to chaos resistance") {
        // Soul Core of Tacati is +13% Chaos Resistance on armour.
        return Some((13.0, false));
    }
    if low.contains("increased maximum life") || low.contains("increased maximum mana") {
        return Some((5.0, false));
    }
    if low.contains("to maximum life") {
        return Some((90.0, false));
    }
    if low.contains("to maximum mana") {
        // Perfect Mind Rune: +90 Mana on wand/staff, +50 Mana on armour.
        let cap = match ctx {
            RuneSlotContext::Armour => 50.0,
            RuneSlotContext::CasterWeapon
            | RuneSlotContext::MartialWeapon
            | RuneSlotContext::Unknown => 90.0,
        };
        return Some((cap, false));
    }
    if low.contains("increased maximum energy shield") {
        return Some((20.0, false));
    }
    if low.contains("to maximum energy shield") {
        return Some((75.0, false));
    }
    if low.contains("adds ") && low.contains("damage") {
        let cap = if low.contains("lightning") {
            40.0
        } else {
            20.0
        };
        return Some((cap, true));
    }
    if low.contains("increased attack speed") || low.contains("increased cast speed") {
        return Some((10.0, false));
    }
    if low.contains("increased critical") {
        let cap = if low.contains("damage") { 20.0 } else { 28.0 };
        return Some((cap, false));
    }
    if low.contains("increased rarity") {
        return Some((12.0, false));
    }
    if low.contains("to all attributes") {
        return Some((10.0, false));
    }
    if low.contains("to strength")
        || low.contains("to dexterity")
        || low.contains("to intelligence")
    {
        return Some((15.0, false));
    }
    if low.contains("increased movement speed") {
        return Some((5.0, false));
    }
    if low.contains("increased armour")
        || low.contains("increased evasion")
        || low.contains("increased energy shield")
    {
        return Some((20.0, false));
    }
    None
}

#[cfg(test)]
fn infer_rune_slot_context(raw_text: &str, header_opt: Option<&ItemHeader>) -> RuneSlotContext {
    let owned_header;
    let header = match header_opt {
        Some(h) => h,
        None => {
            owned_header = parse_item_header(raw_text);
            &owned_header
        }
    };
    let pot_class = infer_potential_class(raw_text, header);
    infer_rune_slot_context_from_parts(&header.item_class, &header.name, &header.base, pot_class)
}

fn infer_potential_class_slices(
    raw_text: &str,
    item_class: &str,
    name: &str,
    base: &str,
) -> Option<PotentialClass> {
    let mut has_phys_dmg = false;
    let mut has_weapon_prop = false;
    let mut has_armour_prop = false;
    if item_class.is_empty() {
        for raw in raw_text.lines() {
            let l = raw.trim();
            if strip_ascii_prefix_ci(l, "Physical Damage:").is_some() {
                has_phys_dmg = true;
            } else if strip_ascii_prefix_ci(l, "Attacks per Second:").is_some()
                || strip_ascii_prefix_ci(l, "Critical Hit Chance:").is_some()
                || strip_ascii_prefix_ci(l, "Weapon Range:").is_some()
            {
                has_weapon_prop = true;
            } else if strip_ascii_prefix_ci(l, "Armour:").is_some()
                || strip_ascii_prefix_ci(l, "Evasion Rating:").is_some()
                || strip_ascii_prefix_ci(l, "Evasion:").is_some()
                || strip_ascii_prefix_ci(l, "Energy Shield:").is_some()
                || strip_ascii_prefix_ci(l, "Block Chance:").is_some()
                || strip_ascii_prefix_ci(l, "Chance to Block:").is_some()
            {
                has_armour_prop = true;
            }
        }
    }
    infer_potential_class_from_parts(
        item_class,
        name,
        base,
        has_phys_dmg,
        has_weapon_prop,
        has_armour_prop,
    )
}

fn count_used_runes_from_lines(
    rune_lines: &[&str],
    total_sockets: i64,
    ctx: RuneSlotContext,
) -> i64 {
    if total_sockets <= 0 || rune_lines.is_empty() {
        return 0;
    }
    let mut low_buf = String::with_capacity(64);
    let mut used = 0i64;
    for &l in rune_lines {
        lowercase_into(l, &mut low_buf);
        let count = if let Some((cap, use_upper)) = single_rune_cap(&low_buf, ctx) {
            let val = if use_upper {
                parse_range_upper_f64(l)
                    .or_else(|| parse_leading_f64(l))
                    .unwrap_or(0.0)
            } else {
                parse_leading_f64(l).unwrap_or(0.0)
            };
            if val > cap {
                ((val / cap).ceil() as i64).clamp(2, total_sockets.max(2))
            } else {
                1
            }
        } else {
            1
        };
        used = used.saturating_add(count).min(total_sockets);
    }
    used.min(total_sockets)
}

/// Estimates how many sockets are currently occupied by `(rune)` lines.
/// Accounts for PoE 2 combining identical runes onto a single summed line
/// (e.g. `40% increased Physical Damage (rune)` or `24% to Fire Resistance (rune)` occupies 2 sockets).
fn estimate_used_rune_sockets(raw_text: &str, total_sockets: i64) -> i64 {
    if total_sockets <= 0 {
        return 0;
    }
    let (item_class, _, name, base) = parse_item_header_slices(raw_text);
    let pot_class = infer_potential_class_slices(raw_text, item_class, name, base);
    let ctx = infer_rune_slot_context_from_parts(item_class, name, base, pot_class);
    let mut rune_lines = Vec::new();
    let mut in_bonded = false;
    for raw in raw_text.lines() {
        let l = raw.trim();
        if strip_ascii_prefix_ci(l, "Note:").is_some() {
            break;
        }
        if l.starts_with("--------") || l.is_empty() {
            in_bonded = false;
            continue;
        }
        if strip_ascii_prefix_ci(l, "Bonded:").is_some() {
            in_bonded = !ends_with_ascii_ci(l, "(rune)");
            continue;
        }
        if in_bonded {
            if ends_with_ascii_ci(l, "(rune)") {
                in_bonded = false;
            }
            continue;
        }
        if ends_with_ascii_ci(l, "(rune)") {
            rune_lines.push(l);
        }
    }
    count_used_runes_from_lines(&rune_lines, total_sockets, ctx)
}

/// Normalizes an uncorrupted weapon, shield, buckler, focus, or armour piece to its
/// Q20 + level-appropriate Iron Rune potential (20% Quality + 1 Iron Rune per empty rune socket).
///
/// Scales Iron Rune tier by `char_level` (`<15 -> 14%` Lesser, `15..30 -> 16%` Iron,
/// `30..50 -> 18%` Greater, `>=50 -> 20%` Perfect; `None -> 16%` safe default) so builds
/// below Lv 50 never hit a spurious `Req Lv 50` blocker from Perfect Iron Runes.
///
/// Returns `Some((normalized_raw_text, label))` (e.g. `"Q20 + 2× Iron Rune"` or `"Q20"`),
/// or `None` if the item is corrupted/mirrored/sanctified/unidentified, not an eligible
/// equipment class, or already at `>= 20%` quality with `0` empty sockets.
pub fn normalize_item_potential_for_level(
    raw_text: &str,
    char_level: Option<u32>,
) -> Option<(String, String)> {
    normalize_item_potential_with_runes(raw_text, char_level, None)
}

fn is_exact_plain_iron_rune_line(line: &str, rune_stat_needle: &str) -> bool {
    let t = line.trim();
    let Some(body) = strip_ascii_suffix_ci(t, "(rune)") else {
        return false;
    };
    let body = body.trim_end();
    let after_plus = body.trim_start_matches('+');
    let num_end = after_plus
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(after_plus.len());
    if num_end == 0 {
        return false;
    }
    let rest = after_plus[num_end..].trim_start();
    let Some(after_pct) = rest.strip_prefix('%') else {
        return false;
    };
    after_pct.trim().eq_ignore_ascii_case(rune_stat_needle)
}

/// Same as [`normalize_item_potential_for_level`], but trusts `known_used_runes` (e.g. PoB 2's
/// exact Lua `runeCount`) when provided instead of heuristically estimating socket occupancy.
pub(crate) fn normalize_item_potential_with_runes(
    raw_text: &str,
    char_level: Option<u32>,
    known_used_runes: Option<i64>,
) -> Option<(String, String)> {
    normalize_item_potential_with_runes_detailed(raw_text, char_level, known_used_runes)
        .map(|(text, label, _)| (text, label))
}

/// Single-pass potential normalizer that also returns the assumed `used_runes` count so
/// `compare_item_raw` can evaluate Q0 + Q20 in a single Lua RPC and verify exact runeCount match.
pub(crate) fn normalize_item_potential_with_runes_detailed(
    raw_text: &str,
    char_level: Option<u32>,
    known_used_runes: Option<i64>,
) -> Option<(String, String, i64)> {
    let (item_class, _rarity, name, base) = parse_item_header_slices(raw_text);
    if !item_class.is_empty() && classify_potential_item(item_class).is_none() {
        return None;
    }

    let need_prop_scan = item_class.is_empty();
    let need_rune_scan = known_used_runes.is_none();
    let mut quality: i64 = 0;
    let mut sockets: i64 = 0;
    let mut has_phys_dmg = false;
    let mut has_weapon_prop = false;
    let mut has_armour_prop = false;
    let mut in_bonded = false;
    let mut rune_lines: Vec<&str> = Vec::new();

    for raw in raw_text.lines() {
        let l = raw.trim();
        if strip_ascii_prefix_ci(l, "Note:").is_some() {
            break;
        }
        if l.starts_with("--------") || l.is_empty() {
            in_bonded = false;
            continue;
        }
        if l == "Unidentified"
            || l.eq_ignore_ascii_case("corrupted")
            || l.eq_ignore_ascii_case("twice corrupted")
            || l.eq_ignore_ascii_case("mirrored")
            || l.eq_ignore_ascii_case("sanctified")
        {
            return None;
        }
        if let Some(rest) = strip_ascii_prefix_ci(l, "Quality:") {
            if let Some(q) = parse_leading_f64(rest) {
                quality = q.round() as i64;
            }
            continue;
        }
        if let Some(rest) = strip_ascii_prefix_ci(l, "Sockets:") {
            sockets = sockets.max(count_rune_sockets(rest));
            continue;
        }
        if need_prop_scan {
            if strip_ascii_prefix_ci(l, "Physical Damage:").is_some() {
                has_phys_dmg = true;
            } else if strip_ascii_prefix_ci(l, "Attacks per Second:").is_some()
                || strip_ascii_prefix_ci(l, "Critical Hit Chance:").is_some()
                || strip_ascii_prefix_ci(l, "Weapon Range:").is_some()
            {
                has_weapon_prop = true;
            } else if strip_ascii_prefix_ci(l, "Armour:").is_some()
                || strip_ascii_prefix_ci(l, "Evasion Rating:").is_some()
                || strip_ascii_prefix_ci(l, "Evasion:").is_some()
                || strip_ascii_prefix_ci(l, "Energy Shield:").is_some()
                || strip_ascii_prefix_ci(l, "Block Chance:").is_some()
                || strip_ascii_prefix_ci(l, "Chance to Block:").is_some()
            {
                has_armour_prop = true;
            }
        }
        if need_rune_scan {
            if strip_ascii_prefix_ci(l, "Bonded:").is_some() {
                in_bonded = !ends_with_ascii_ci(l, "(rune)");
                continue;
            }
            if in_bonded {
                if ends_with_ascii_ci(l, "(rune)") {
                    in_bonded = false;
                }
                continue;
            }
            if ends_with_ascii_ci(l, "(rune)") {
                rune_lines.push(l);
            }
        }
    }

    let pot_class = infer_potential_class_from_parts(
        item_class,
        name,
        base,
        has_phys_dmg,
        has_weapon_prop,
        has_armour_prop,
    )?;

    let used_runes = known_used_runes
        .map(|u| u.clamp(0, sockets))
        .unwrap_or_else(|| {
            let ctx = infer_rune_slot_context_from_parts(item_class, name, base, Some(pot_class));
            count_used_runes_from_lines(&rune_lines, sockets, ctx)
        });
    let empty_sockets = (sockets - used_runes).max(0);
    let needs_q20 = quality < 20;

    if !needs_q20 && empty_sockets == 0 {
        return None;
    }

    let label = match (needs_q20, empty_sockets) {
        (true, n) if n > 0 => format!("Q20 + {n}× Iron Rune"),
        (true, _) => "Q20".to_string(),
        (false, n) => format!("+{n}× Iron Rune"),
    };

    let mut lines: Vec<Cow<'_, str>> = raw_text.lines().map(Cow::Borrowed).collect();

    // 1. Set Quality: +20% in the properties section (before explicit mods)
    if needs_q20 {
        let mut seen_note = false;
        lines.retain(|l| {
            let t = l.trim();
            if strip_ascii_prefix_ci(t, "Note:").is_some() {
                seen_note = true;
            }
            seen_note || strip_ascii_prefix_ci(t, "Quality:").is_none()
        });
        if let Some(first_sep) = lines.iter().position(|l| l.trim() == "--------") {
            lines.insert(first_sep + 1, Cow::Borrowed("Quality: +20% (augmented)"));
        } else {
            let insert_at = lines.len().min(4);
            lines.insert(insert_at, Cow::Borrowed("--------"));
            lines.insert(insert_at + 1, Cow::Borrowed("Quality: +20% (augmented)"));
        }
    }

    // 2. Fill empty sockets with level-appropriate Iron Runes (+14%/+16%/+18%/+20% local phys
    // or local defences). PoB 2's Item:ParseRaw infers socketed runes by matching each summed
    // `(rune)` line against data.itemMods.Runes via findRuneCombination(), so we combine
    // identical Iron Rune lines into a single summed percentage line just like PoE 2's clipboard.
    if empty_sockets > 0 {
        let (rune_stat_needle, rune_stat_text) = match pot_class {
            PotentialClass::MartialWeapon => {
                ("increased physical damage", "increased Physical Damage")
            }
            PotentialClass::ArmourOrOffhand => (
                "increased armour, evasion and energy shield",
                "increased Armour, Evasion and Energy Shield",
            ),
        };
        let iron_pct: i64 = match char_level {
            Some(lv) if lv < 15 => 14,
            Some(lv) if lv < 30 => 16,
            Some(lv) if lv < 50 => 18,
            Some(_) => 20,
            None => 16,
        };
        let bonus_pct = empty_sockets.saturating_mul(iron_pct);

        // If an exact plain Iron Rune line already exists (before Note: and outside Bonded:),
        // add bonus_pct into it in-place.
        let note_limit = lines
            .iter()
            .position(|l| strip_ascii_prefix_ci(l.trim(), "Note:").is_some())
            .unwrap_or(lines.len());
        let mut existing_idx = None;
        let mut in_bonded = false;
        for (idx, l) in lines[..note_limit].iter().enumerate() {
            let t = l.trim();
            if t.starts_with("--------") || t.is_empty() {
                in_bonded = false;
                continue;
            }
            if strip_ascii_prefix_ci(t, "Bonded:").is_some() {
                in_bonded = !ends_with_ascii_ci(t, "(rune)");
                continue;
            }
            if in_bonded {
                if ends_with_ascii_ci(t, "(rune)") {
                    in_bonded = false;
                }
                continue;
            }
            if is_exact_plain_iron_rune_line(t, rune_stat_needle) {
                existing_idx = Some(idx);
                break;
            }
        }

        if let Some(idx) = existing_idx {
            let cur_val = parse_leading_f64(lines[idx].trim()).unwrap_or(0.0).round() as i64;
            lines[idx] = Cow::Owned(format!(
                "{}% {} (rune)",
                cur_val.saturating_add(bonus_pct),
                rune_stat_text
            ));
        } else {
            let new_rune_line = Cow::Owned(format!("{bonus_pct}% {rune_stat_text} (rune)"));
            if let Some(last_rune_idx) = lines[..note_limit]
                .iter()
                .rposition(|l| ends_with_ascii_ci(l.trim(), "(rune)"))
            {
                lines.insert(last_rune_idx + 1, new_rune_line);
            } else {
                // Insert a dedicated rune section right after Item Level (or Sockets) section,
                // matching PoE 2's native clipboard section order so PoB 2's gameModeStage stays exact.
                let anchor = lines[..note_limit]
                    .iter()
                    .position(|l| strip_ascii_prefix_ci(l.trim(), "Item Level:").is_some())
                    .or_else(|| {
                        lines[..note_limit]
                            .iter()
                            .position(|l| strip_ascii_prefix_ci(l.trim(), "Sockets:").is_some())
                    });
                if let Some(anchor_idx) = anchor {
                    if let Some(rel_sep) = lines[anchor_idx + 1..note_limit]
                        .iter()
                        .position(|l| l.trim() == "--------")
                    {
                        let sep_idx = anchor_idx + 1 + rel_sep;
                        lines.insert(sep_idx + 1, new_rune_line);
                        lines.insert(sep_idx + 2, Cow::Borrowed("--------"));
                    } else {
                        lines.insert(note_limit, Cow::Borrowed("--------"));
                        lines.insert(note_limit + 1, new_rune_line);
                    }
                } else {
                    lines.insert(note_limit, Cow::Borrowed("--------"));
                    lines.insert(note_limit + 1, new_rune_line);
                }
            }
        }
    }

    let mut out = String::with_capacity(raw_text.len() + 96);
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    Some((out, label, used_runes))
}

#[cfg(test)]
pub fn normalize_item_potential(raw_text: &str) -> Option<(String, String)> {
    normalize_item_potential_for_level(raw_text, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_poe_item_filters_non_equippable_classes_and_allows_waystones() {
        assert!(!is_poe_item(
            "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n"
        ));
        assert!(!is_poe_item(
            "Item Class: Skill Gems\nRarity: Gem\nShield Wall\n"
        ));
        assert!(is_poe_item(
            "Item Class: Waystones\nRarity: Rare\nDoom Waystone\nWaystone (Tier 15)\n"
        ));
        assert!(is_poe_item(
            "Item Class: Talismans\nRarity: Rare\nFeral Talisman\n"
        ));
        assert!(is_poe_item(
            "Item Class: Shields\nRarity: Rare\nBraced Tower Shield\n"
        ));
    }

    #[test]
    fn normalize_item_potential_weapon_q20_and_two_iron_runes() {
        let raw = r#"Item Class: Two Hand Maces
Rarity: Rare
Doom Maul
Cultist Greathammer
--------
Physical Damage: 120-210
Attacks per Second: 1.15
--------
Requirements:
Level: 65
Str: 150
--------
Sockets: S S
--------
Item Level: 75
--------
120% increased Physical Damage
+30 to Strength"#;

        let (norm, label) =
            normalize_item_potential_for_level(raw, Some(65)).expect("should normalize");
        assert_eq!(label, "Q20 + 2× Iron Rune");
        assert!(norm.contains("Quality: +20% (augmented)"));
        assert!(norm.contains("40% increased Physical Damage (rune)"));
        // Rune section must come after Item Level and before explicit mods
        let ilvl_pos = norm.find("Item Level: 75").unwrap();
        let rune_pos = norm.find("40% increased Physical Damage (rune)").unwrap();
        let exp_pos = norm.find("120% increased Physical Damage").unwrap();
        assert!(ilvl_pos < rune_pos && rune_pos < exp_pos);

        // Default (None level) uses safe 16% Iron Runes -> 32% across 2 sockets
        let (norm_default, _) = normalize_item_potential(raw).expect("default normalize");
        assert!(norm_default.contains("32% increased Physical Damage (rune)"));
    }

    #[test]
    fn normalize_item_potential_merges_existing_iron_rune_and_skips_full() {
        let one_rune = r#"Item Class: One Hand Maces
Rarity: Rare
Iron Fist
Warpick
--------
Quality: +20% (augmented)
Physical Damage: 80-120
--------
Sockets: S S
--------
Item Level: 70
--------
20% increased Physical Damage (rune)
--------
80% increased Physical Damage"#;

        let (norm, label) = normalize_item_potential_for_level(one_rune, Some(70))
            .expect("should fill 1 empty socket");
        assert_eq!(label, "+1× Iron Rune");
        assert!(norm.contains("40% increased Physical Damage (rune)"));
        // Re-running on already Q20 + 2x Iron Rune returns None
        assert!(normalize_item_potential_for_level(&norm, Some(70)).is_none());
    }

    #[test]
    fn normalize_item_potential_shield_q20_and_skips_corrupted_or_jewelry() {
        let shield = r#"Item Class: Shields
Rarity: Rare
Bastion Wall
Tower Shield
--------
Armour: 300
--------
Item Level: 72
--------
+90 to maximum Life"#;
        let (norm, label) = normalize_item_potential(shield).expect("should add Q20");
        assert_eq!(label, "Q20");
        assert!(norm.contains("Quality: +20% (augmented)"));

        let corrupted_shield = format!("{shield}\n--------\nCorrupted");
        assert!(normalize_item_potential(&corrupted_shield).is_none());

        let unid_shield = format!("{shield}\n--------\nUnidentified");
        assert!(normalize_item_potential(&unid_shield).is_none());

        let ring =
            "Item Class: Rings\nRarity: Rare\nBand\nIron Ring\n--------\n+50 to maximum Life";
        assert!(normalize_item_potential(ring).is_none());

        let waystone =
            "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\nWaystone Tier: 15";
        assert!(normalize_item_potential(waystone).is_none());
    }

    #[test]
    fn estimate_used_rune_sockets_counts_summed_non_iron_runes() {
        let armour_two_fire = r#"Item Class: Body Armours
Rarity: Rare
Ember Plate
Steel Plate
--------
Quality: +20% (augmented)
Armour: 420
--------
Sockets: S S
--------
Item Level: 75
--------
+24% to Fire Resistance (rune)
--------
+100 to maximum Life"#;

        assert_eq!(estimate_used_rune_sockets(armour_two_fire, 2), 2);
        // Already Q20 with 2/2 sockets filled by 2x Fire Resistance runes -> no phantom Iron Rune!
        assert!(normalize_item_potential(armour_two_fire).is_none());

        // Same item at Q0 should only normalize Q20, NOT inject "+1x Iron Rune"
        let armour_q0 = armour_two_fire.replace("Quality: +20% (augmented)\n", "");
        let (norm, label) = normalize_item_potential(&armour_q0).expect("should add Q20 only");
        assert_eq!(label, "Q20");
        assert!(!norm.contains("increased Armour, Evasion and Energy Shield (rune)"));

        // Summed life/chaos/flat damage runes (PoE 2 ModRunes.lua maximums) count as 2 sockets
        let two_life = "Sockets: S S\n+120 to maximum Life (rune)";
        assert_eq!(estimate_used_rune_sockets(two_life, 2), 2);
        let one_perfect_life = "Sockets: S S\n+90 to maximum Life (rune)";
        assert_eq!(estimate_used_rune_sockets(one_perfect_life, 2), 1);
        let two_chaos = "Sockets: S S\n+26% to Chaos Resistance (rune)";
        assert_eq!(estimate_used_rune_sockets(two_chaos, 2), 2);
        let two_fire_dmg = "Sockets: S S\nAdds 14 to 22 Fire Damage (rune)";
        assert_eq!(estimate_used_rune_sockets(two_fire_dmg, 2), 2);
        // Single 22% Fire Res Perfect Desert Rune only occupies 1 socket
        let one_fire = "Sockets: S S\n+22% to Fire Resistance (rune)";
        assert_eq!(estimate_used_rune_sockets(one_fire, 2), 1);
    }

    #[test]
    fn jewel_sockets_not_counted_as_runes_sanctified_excluded_and_iron_rune_scales_by_level() {
        // Darkness Enthroned-style 'J' jewel sockets must NOT count as rune sockets!
        let jewel_belt = "Item Class: Belts\nRarity: Unique\nDarkness Enthroned\nFine Belt\n--------\nSockets: J J\n--------\nItem Level: 75";
        let ex_belt = parse_clipboard_item_extras(jewel_belt);
        assert_eq!(ex_belt.sockets, 0);
        assert_eq!(ex_belt.est_runes, 0);

        // 'S' and 'A' tokens ARE counted as rune/augment sockets
        let mix_socks = "Sockets: S A J";
        let ex_mix = parse_clipboard_item_extras(mix_socks);
        assert_eq!(ex_mix.sockets, 2);

        // Sanctified and Mirrored items are excluded from potential normalization
        let base_weapon = r#"Rarity: Rare
Doom Maul
Cultist Greathammer
--------
Physical Damage: 120-210
Attacks per Second: 1.15
--------
Sockets: S
--------
Item Level: 60
--------
100% increased Physical Damage"#;
        // Also tests fallback PotentialClass inference when `Item Class:` is absent!
        assert!(
            normalize_item_potential(&format!("{base_weapon}\n--------\nSanctified")).is_none()
        );
        assert!(normalize_item_potential(&format!("{base_weapon}\n--------\nMirrored")).is_none());
        let ex_sanc = parse_clipboard_item_extras(&format!("{base_weapon}\n--------\nSanctified"));
        assert!(ex_sanc.corrupted);

        // Iron Rune scaling across character level brackets
        let (lv10, _) = normalize_item_potential_for_level(base_weapon, Some(10)).unwrap();
        assert!(lv10.contains("14% increased Physical Damage (rune)"));
        let (lv20, _) = normalize_item_potential_for_level(base_weapon, Some(20)).unwrap();
        assert!(lv20.contains("16% increased Physical Damage (rune)"));
        let (lv40, _) = normalize_item_potential_for_level(base_weapon, Some(40)).unwrap();
        assert!(lv40.contains("18% increased Physical Damage (rune)"));
        let (lv55, _) = normalize_item_potential_for_level(base_weapon, Some(55)).unwrap();
        assert!(lv55.contains("20% increased Physical Damage (rune)"));
    }

    #[test]
    fn infer_potential_class_whole_word_does_not_exclude_dualstring_bow_or_ringmail() {
        let dualstring = r#"Rarity: Rare
Storm Volley
Dualstring Bow
--------
Physical Damage: 85-160
Attacks per Second: 1.20
--------
Sockets: S S
--------
Item Level: 70
--------
110% increased Physical Damage"#;
        let (norm_bow, label_bow) = normalize_item_potential_for_level(dualstring, Some(70))
            .expect("Dualstring Bow must normalize");
        assert_eq!(label_bow, "Q20 + 2× Iron Rune");
        assert!(norm_bow.contains("Quality: +20% (augmented)"));
        assert!(norm_bow.contains("40% increased Physical Damage (rune)"));

        let ringmail = r#"Rarity: Rare
Iron Guard
Ringmail Armour
--------
Armour: 240
--------
Sockets: S
--------
Item Level: 60
--------
+85 to maximum Life"#;
        let (norm_arm, label_arm) = normalize_item_potential_for_level(ringmail, Some(60))
            .expect("Ringmail must normalize");
        assert_eq!(label_arm, "Q20 + 1× Iron Rune");
        assert!(norm_arm.contains("20% increased Armour, Evasion and Energy Shield (rune)"));

        let wandering_plate = r#"Rarity: Rare
Wandering Shell
Flaring Plate
--------
Armour: 300
--------
Item Level: 65
--------
+90 to maximum Life"#;
        let (_, label_plate) = normalize_item_potential_for_level(wandering_plate, Some(65))
            .expect("Wandering/Flaring armour must normalize");
        assert_eq!(label_plate, "Q20");

        // Actual Rings, Wands, and Caster Staves without Item Class must still be excluded
        let real_ring = "Rarity: Rare\nDoom Band\nIron Ring\n--------\n+50 to maximum Life";
        assert!(normalize_item_potential(real_ring).is_none());
        let real_wand =
            "Rarity: Rare\nBlight Branch\nAttuned Wand\n--------\n+50% increased Spell Damage";
        assert!(normalize_item_potential(real_wand).is_none());
        let caster_staff =
            "Rarity: Rare\nRuin Pillar\nChiming Staff\n--------\n+80% increased Spell Damage";
        assert!(normalize_item_potential(caster_staff).is_none());
    }

    #[test]
    fn single_rune_cap_matches_mod_runes_for_citaqualotl_and_perfect_mind_rune() {
        // 2x Soul Core of Citaqualotl (+6% all ele res each = +12%) on 2-socket armour -> 2 runes, NO phantom 3rd rune!
        let armour_two_cita = r#"Item Class: Body Armours
Rarity: Rare
Prismatic Plate
Steel Plate
--------
Quality: +20% (augmented)
Armour: 420
--------
Sockets: S S
--------
Item Level: 75
--------
+12% to all Elemental Resistances (rune)
--------
+100 to maximum Life"#;
        assert_eq!(estimate_used_rune_sockets(armour_two_cita, 2), 2);
        assert!(
            normalize_item_potential_for_level(armour_two_cita, Some(75)).is_none(),
            "2x Soul Core of Citaqualotl must occupy both sockets and never inject a phantom 3rd rune"
        );

        // Single Soul Core of Citaqualotl (+6%) on 2-socket armour -> 1 rune, 1 empty socket
        let armour_one_cita = armour_two_cita.replace("+12% to all", "+6% to all");
        assert_eq!(estimate_used_rune_sockets(&armour_one_cita, 2), 1);
        let (_, label) = normalize_item_potential_for_level(&armour_one_cita, Some(75))
            .expect("1x Citaqualotl leaves 1 open socket");
        assert_eq!(label, "+1× Iron Rune");

        // Perfect Mind Rune on Wand / Staff (+90 Mana) -> counts as 1 rune, NOT 2!
        let wand_one_mind = r#"Item Class: Wands
Rarity: Rare
Arcane Branch
Attuned Wand
--------
Sockets: S S
--------
Item Level: 75
--------
+90 to maximum Mana (rune)
--------
+60% increased Spell Damage"#;
        assert_eq!(estimate_used_rune_sockets(wand_one_mind, 2), 1);
        let staff_two_mind = r#"Item Class: Staves
Rarity: Rare
Arcane Spire
Chiming Staff
--------
Sockets: S S
--------
Item Level: 75
--------
+180 to maximum Mana (rune)"#;
        assert_eq!(estimate_used_rune_sockets(staff_two_mind, 2), 2);

        // Perfect Mind Rune on Armour (+50 Mana) -> 1x=+50 is 1 rune, 2x=+100 is 2 runes
        let armour_two_mind = r#"Item Class: Helmets
Rarity: Rare
Sage Crown
Greathelm
--------
Quality: +20% (augmented)
Armour: 200
--------
Sockets: S S
--------
Item Level: 75
--------
+100 to maximum Mana (rune)"#;
        assert_eq!(estimate_used_rune_sockets(armour_two_mind, 2), 2);
        assert!(normalize_item_potential_for_level(armour_two_mind, Some(75)).is_none());

        // Explicit known_used_runes from PoB 2 Lua overrides clipboard heuristic cleanly
        let multiline_soul_core = r#"Item Class: Body Armours
Rarity: Rare
Vaal Plate
Steel Plate
--------
Quality: +20% (augmented)
Armour: 400
--------
Sockets: S S
--------
Item Level: 75
--------
1% increased Maximum Life for each Corrupted Item Equipped (rune)
Corrupting will always result in change (rune)
--------
+100 to maximum Life"#;
        // Heuristic sees 2 (rune) lines -> thinks 2 sockets used; Lua knows 1 socket used!
        assert_eq!(estimate_used_rune_sockets(multiline_soul_core, 2), 2);
        let (_, pot_label) =
            normalize_item_potential_with_runes(multiline_soul_core, Some(75), Some(1))
                .expect("Lua exact runeCount=1 must expose 1 open socket");
        assert_eq!(pot_label, "+1× Iron Rune");
    }

    #[test]
    fn property_parsing_matches_block_chance_and_evasion_case_insensitively() {
        let shield_cap_c = r#"Rarity: Rare
Aegis Wall
Tower Shield
--------
Block Chance: 28%
Armour: 320
--------
Sockets: S
--------
Item Level: 70
--------
+80 to maximum Life"#;
        let meta = parse_lightweight_item_meta(shield_cap_c);
        assert_eq!(meta.props.block_chance, 28.0);
        assert_eq!(meta.props.armour, 320.0);
        // Without Item Class, Block Chance: / Evasion: must still infer ArmourOrOffhand!
        let (_, label) = normalize_item_potential_for_level(shield_cap_c, Some(70))
            .expect("Block Chance: shield should normalize");
        assert_eq!(label, "Q20 + 1× Iron Rune");

        let evasion_short = r#"Rarity: Rare
Wind Stride
Sleek Coat
--------
Evasion: 450
--------
Item Level: 70
--------
+70 to maximum Life"#;
        let ev_meta = parse_lightweight_item_meta(evasion_short);
        assert_eq!(ev_meta.props.evasion, 450.0);
        let (_, ev_label) = normalize_item_potential_for_level(evasion_short, Some(70))
            .expect("Evasion: armour without Item Class should normalize");
        assert_eq!(ev_label, "Q20");
    }

    #[test]
    fn is_poe_item_rejects_poe2_1_0_non_gear_and_headerless_currency() {
        for cls in [
            "Delirium Orbs",
            "Bloodmarks",
            "Bloodvials",
            "Verisium Ingots",
            "Alloys",
            "Augments",
        ] {
            let txt = format!("Item Class: {cls}\nRarity: Currency\nSample Item\n");
            assert!(!is_poe_item(&txt), "{cls} must be rejected as non-gear");
        }
        assert!(
            !is_poe_item("Rarity: Currency\nDivine Orb\n--------\nStack Size: 1/20\n"),
            "headerless Rarity: Currency must be rejected"
        );
        assert!(
            is_poe_item("Rarity: Rare\nDoom Band\nIron Ring\n--------\n+50 to maximum Life"),
            "headerless Rare gear must remain accepted"
        );
    }

    #[test]
    fn parse_clipboard_item_extras_parses_requirements_with_unmet_and_augmented() {
        let raw = r#"Item Class: Body Armours
Rarity: Rare
Titan Shell
Expert Steel Plate
--------
Armour: 680 (augmented)
--------
Requirements:
Level: 78 (unmet)
Str: 162 (augmented) (unmet)
Dex: 84 (unmet)
Int: 42 (augmented)
--------
Sockets: S S
--------
Item Level: 82
--------
+110 to maximum Life"#;
        let ex = parse_clipboard_item_extras(raw);
        assert_eq!(ex.req_level, 78);
        assert_eq!(ex.req_str, 162);
        assert_eq!(ex.req_dex, 84);
        assert_eq!(ex.req_int, 42);
        assert_eq!(ex.item_level, 82);
        assert_eq!(ex.sockets, 2);
        assert!(!ex.corrupted);
    }

    #[test]
    fn huge_numeric_inputs_never_overflow_or_accept_infinity() {
        let huge_f = format!("{}.0", "9".repeat(400));
        assert!(
            parse_leading_f64(&huge_f).is_none(),
            "non-finite f64 must return None"
        );

        let huge_runes = "\
Item Class: Body Armours
Rarity: Rare
Test Plate
Steel Plate
--------
Quality: +20%
Sockets: S S
--------
99999999999999999999% increased Physical Damage (rune)
99999999999999999999% increased Physical Damage (rune)";
        assert_eq!(estimate_used_rune_sockets(huge_runes, 2), 2);
        assert!(
            normalize_item_potential_for_level(huge_runes, Some(80)).is_none(),
            "full 2-socket Q20 item with huge rune values must not wrap negative and inject phantom runes"
        );

        let huge_existing = "\
Item Class: Body Armours
Rarity: Rare
Test Plate
Steel Plate
--------
Sockets: S S
--------
99999999999999999999% increased Armour, Evasion and Energy Shield (rune)";
        let (norm, _) = normalize_item_potential_with_runes(huge_existing, Some(80), Some(1))
            .expect("normalizing with 1 empty socket must saturate without overflow panic");
        assert!(norm.contains("(rune)"));
    }

    #[test]
    fn r01_requires_single_line_bonded_multiline_iron_rune_guard_and_lightweight_meta() {
        // R01-02 (P1): Requires: and Requires <comma fragments>, Level <N>, <N> Str/Dex/Int w/ tags
        let req_item = "\
Item Class: Warstaves
Rarity: Rare
Storm Pillar
Gothic Quarterstaff
--------
Requires Level 68 (unmet), 115 (augmented) (unmet) Str, 88 Dex (unmet), 42 (unmet) Intelligence
--------
Sockets: S S
--------
Item Level: 82 (augmented)
--------
Minions deal 20% increased Physical Damage (rune)
Bonded: Hits against you have 20% reduced
Critical Damage Bonus (rune)
--------
120% increased Physical Damage
--------
Note: ~price 5 div corrupted";

        let ex = parse_clipboard_item_extras(req_item);
        assert_eq!(ex.req_level, 68);
        assert_eq!(ex.req_str, 115);
        assert_eq!(ex.req_dex, 88);
        assert_eq!(ex.req_int, 42);
        assert_eq!(ex.item_level, 82);
        assert!(
            !ex.corrupted,
            "Note: line containing 'corrupted' must not mark item corrupted"
        );
        // R01-11: Wrapped Bonded: continuation ending in (rune) must NOT be counted as 2nd socket
        assert_eq!(ex.est_runes, 1);

        // R01-07: Plural Warstaves / Quarterstaves / Staves
        assert!(is_two_hand_type("Staves"));
        assert!(is_two_hand_type("Warstaves"));
        assert!(is_two_hand_type("Quarterstaves"));
        assert_eq!(
            classify_potential_item("Warstaves"),
            Some(PotentialClass::MartialWeapon)
        );
        assert_eq!(
            infer_rune_slot_context(req_item, None),
            RuneSlotContext::MartialWeapon
        );

        // R01-10: Minion Phys rune must NOT be merged in-place into a plain Iron Rune!
        let (norm, label) = normalize_item_potential_for_level(req_item, Some(70))
            .expect("Warstaves with 1 open socket should normalize");
        assert_eq!(label, "Q20 + 1× Iron Rune");
        assert!(norm.contains("Minions deal 20% increased Physical Damage (rune)"));
        assert!(norm.contains("20% increased Physical Damage (rune)"));

        // R01-14: Reject Rarity: Currency|Gem|Divination Card even with new/omitted Item Class
        assert!(!is_poe_item(
            "Item Class: Brand New Currency\nRarity: Currency\nOrb\n"
        ));
        assert!(!is_poe_item("Rarity: Gem\nSpark\n"));
        assert!(!is_poe_item("Rarity: Divination Card\nThe Doctor\n"));

        // R01-12: parse_lightweight_item_meta stops at Note:, skips reminders/{...}/Unique flavor,
        // cleans Alt+Ctrl+C ranges, and parses Fire/Cold/Lightning/Chaos Damage properties
        let unique_adv = "\
Item Class: Wands
Rarity: Unique
Lifesprig
Attuned Wand
--------
Fire Damage: 10-20
Chaos Damage: 5-12
--------
{ Explicit Modifier \"of the Storm\" (Tier: 1) }
+25(20-30)% to Lightning Resistance
(Lightning Resistance reduces Lightning Damage taken)
--------
A branch that remembers the first flame.
--------
Note: ~b/o 10 ex";
        let meta = parse_lightweight_item_meta(unique_adv);
        assert_eq!(meta.props.ele_dps, 1.0);
        assert_eq!(meta.props.chaos_dps, 1.0);
        assert_eq!(
            meta.props.mods,
            vec!["+25% to Lightning Resistance".to_string()]
        );
    }

    #[test]
    fn parse_item_header_and_is_poe_item_strip_leading_utf8_bom() {
        let bom_item = "\u{feff}Item Class: Rings\nRarity: Rare\nBom Band\nGold Ring\n--------\nItem Level: 80\n--------\n+70 to maximum Life";
        assert!(is_poe_item(bom_item));
        let hdr = parse_item_header(bom_item);
        assert_eq!(hdr.item_class, "Rings");
        assert_eq!(hdr.rarity, ItemRarity::Rare);
        assert_eq!(hdr.name, "Bom Band");
        assert_eq!(hdr.base, "Gold Ring");

        let bom_headerless =
            " \n\u{feff}Rarity: Unique\nHeadhunter\nHeavy Belt\n--------\nItem Level: 82";
        assert!(is_poe_item(bom_headerless));
        let hdr2 = parse_item_header(bom_headerless);
        assert_eq!(hdr2.item_class, "");
        assert_eq!(hdr2.rarity, ItemRarity::Unique);
        assert_eq!(hdr2.name, "Headhunter");
        assert_eq!(hdr2.base, "Heavy Belt");
    }
}
