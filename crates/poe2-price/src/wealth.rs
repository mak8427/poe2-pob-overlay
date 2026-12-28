use crate::economy::EconomySnapshot;
use crate::estimator::ItemFeatures;
use poe2_core::config::PriceConfig;
use poe2_core::fmt::{format_price_ex, is_offline_estimate, is_rate_limited_price};
use poe2_core::item_text::strip_ascii_suffix_ci;
use poe2_core::text::{contains_ascii_ci, median_f64_in_place, strip_ascii_prefix_ci};
use poe2_core::types::{PriceEstimate, PriceSource, SlotDecision};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;

#[inline]
fn split_once_ascii_ci<'a>(haystack: &'a str, needle_lower: &str) -> Option<(&'a str, &'a str)> {
    let nb = needle_lower.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    let first = nb[0];
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return Some((&haystack[..i], &haystack[i + nb.len()..]));
        }
        i += 1;
    }
    None
}

/// Non-weapon PoE 2 character equipment slots evaluated for build gear wealth (including
/// Ritualist's `"Ring 3"`). Flasks, charms, inactive weapon sets, and empty slots are excluded.
const GEAR_SLOTS: &[&str] = &[
    "Helmet",
    "Body Armour",
    "Gloves",
    "Boots",
    "Amulet",
    "Ring 1",
    "Ring 2",
    "Ring 3",
    "Belt",
];

/// Fallback character wealth (in Exalts) used when no PoB build XML is available so
/// `Balanced` defaults seamlessly to the legacy `30 Ex` threshold (`2.5 * (457.5/10)^0.65 ≈ 30`).
const FALLBACK_NO_BUILD_WEALTH_EX: f64 = 457.5;

/// Configurable strictness multiplier governing how picky the dynamic `SELL!` callout is
/// relative to the character's equipped gear wealth.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum SellStrictness {
    Relaxed,
    #[default]
    Balanced,
    Strict,
    UberStrict,
    Custom(f64),
}

impl SellStrictness {
    pub const MIN_CUSTOM_MULT: f64 = 0.15;
    pub const MAX_CUSTOM_MULT: f64 = 20.0;

    /// Builds a [`SellStrictness`] from `config.toml` fields (`sell_strictness` and optional
    /// `sell_strictness_mult`). Any positive finite `custom_mult` takes precedence and is
    /// safely clamped into `0.15..=20.0`.
    pub fn from_config(preset: &str, custom_mult: Option<f64>) -> Self {
        if let Some(m) = custom_mult
            && m.is_finite()
            && m > 0.0
        {
            return Self::Custom(m.clamp(Self::MIN_CUSTOM_MULT, Self::MAX_CUSTOM_MULT));
        }
        let p = preset.trim();
        if p.eq_ignore_ascii_case("relaxed")
            || p.eq_ignore_ascii_case("loose")
            || p.eq_ignore_ascii_case("low")
        {
            Self::Relaxed
        } else if p.eq_ignore_ascii_case("strict") || p.eq_ignore_ascii_case("high") {
            Self::Strict
        } else if p.eq_ignore_ascii_case("uber_strict")
            || p.eq_ignore_ascii_case("uber-strict")
            || p.eq_ignore_ascii_case("uber strict")
            || p.eq_ignore_ascii_case("uberstrict")
            || p.eq_ignore_ascii_case("uber")
        {
            Self::UberStrict
        } else if p.eq_ignore_ascii_case("custom") {
            Self::Custom(1.0)
        } else {
            Self::Balanced
        }
    }

    pub fn multiplier(&self) -> f64 {
        match *self {
            Self::Relaxed => 0.50,
            Self::Balanced => 1.00,
            Self::Strict => 2.20,
            Self::UberStrict => 5.00,
            Self::Custom(m) => {
                if m.is_finite() && m > 0.0 {
                    m.clamp(Self::MIN_CUSTOM_MULT, Self::MAX_CUSTOM_MULT)
                } else {
                    1.00
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn preset_key(&self) -> &'static str {
        match *self {
            Self::Relaxed => "relaxed",
            Self::Balanced => "balanced",
            Self::Strict => "strict",
            Self::UberStrict => "uber_strict",
            Self::Custom(_) => "custom",
        }
    }

    pub fn label(&self) -> String {
        match *self {
            Self::Relaxed => "Relaxed".to_string(),
            Self::Balanced => "Balanced".to_string(),
            Self::Strict => "Strict".to_string(),
            Self::UberStrict => "Uber Strict".to_string(),
            Self::Custom(m) => {
                let clamped = if m.is_finite() && m > 0.0 {
                    m.clamp(Self::MIN_CUSTOM_MULT, Self::MAX_CUSTOM_MULT)
                } else {
                    1.0
                };
                format!("Custom ({}×)", format_compact_mult(clamped))
            }
        }
    }

    /// Cycles presets `relaxed -> balanced -> strict -> uber_strict -> relaxed` for 1-click UI cycling.
    pub fn next_preset(&self) -> &'static str {
        match *self {
            Self::Relaxed => "balanced",
            Self::Balanced => "strict",
            Self::Strict => "uber_strict",
            Self::UberStrict => "relaxed",
            Self::Custom(_) => "balanced",
        }
    }
}

fn format_compact_mult(m: f64) -> String {
    let s = format!("{m:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Normalized equipped gear item parsed from a Path of Building 2 `.xml` build file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EquippedSlotItem {
    pub slot: String,
    pub name: String,
    pub base: String,
    pub rarity: String,
    pub item_class: String,
    pub raw_text: String,
}

/// Aggregate character gear wealth summary estimated locally in `<1 ms` with zero network I/O.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CharacterWealth {
    pub total_gear_ex: f64,
    pub median_slot_ex: f64,
    pub effective_wealth_ex: f64,
    pub valued_slots: usize,
    pub unique_gear_ex: f64,
    pub rare_gear_ex: f64,
    pub divine_ex_rate: f64,
    pub stage_label: String,
    /// Per-slot `(slot, item_name, estimated_ex)` breakdown for diagnostics / tooltips.
    pub slot_estimates: Vec<(String, String, f64)>,
}

/// Result of evaluating whether a build downgrade/unusable item should trigger the `SELL!` callout.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SellDecision {
    pub should_sell: bool,
    pub threshold_ex: f64,
    pub item_fair_ex: f64,
    pub wealth_ex: f64,
    pub wealth_share_pct: f64,
    pub strictness_label: String,
    pub is_manual: bool,
    pub reason: String,
}

// =============================================================================
// 1. Lightweight PoB 2 Build XML Equipped Gear Extractor (Zero extra crates)
// =============================================================================

/// Extracts the active equipped gear items (active weapon set + gear slots including `"Ring 3"`)
/// from a Path of Building 2 `.xml` build document, converting each `<Item>` into clipboard-style
/// text ready for [`ItemFeatures::from_clipboard`] and economy lookup.
pub fn extract_equipped_items_from_pob_xml(xml: &str) -> Vec<EquippedSlotItem> {
    let Some((items_open_attrs, items_body)) = find_first_element(xml, "Items", "</Items>") else {
        return Vec::new();
    };
    let active_set_id = parse_xml_attr(items_open_attrs, "activeItemSet");
    let active_set_trim = active_set_id.as_deref().map(str::trim).unwrap_or("");

    // 1. Single-pass scan over `<Items>` body collecting both `<Item id="...">` slices and
    //    locating the active `<ItemSet id="...">` (zero duplicate scan over items_body!).
    let mut items_by_id: HashMap<Cow<'_, str>, &str> = HashMap::with_capacity(24);
    let mut first_set: Option<(&str, &str)> = None;
    let mut active_set: Option<(&str, &str)> = None;
    {
        let bytes = items_body.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let Some(rel_lt) = items_body[i..].find('<') else {
                break;
            };
            i += rel_lt;
            if items_body[i..].starts_with("<!--") {
                if let Some(end_c) = items_body[i + 4..].find("-->") {
                    i += 4 + end_c + 3;
                    continue;
                } else {
                    break;
                }
            }
            let after_lt = i + 1;
            if items_body[after_lt..].starts_with("Item") {
                let after_item = after_lt + 4;
                if after_item < bytes.len()
                    && matches!(
                        bytes[after_item],
                        b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/'
                    )
                {
                    if let Some(gt_rel) = find_tag_end(&items_body[after_item..]) {
                        let gt_idx = after_item + gt_rel;
                        let attrs = &items_body[after_item..gt_idx];
                        if attrs.trim_end().ends_with('/') {
                            i = gt_idx + 1;
                            continue;
                        }
                        let inner_start = gt_idx + 1;
                        if let Some(close_rel) = items_body[inner_start..].find("</Item>") {
                            let inner_end = inner_start + close_rel;
                            if let Some(id_cow) = parse_xml_attr(attrs, "id") {
                                let trimmed_cow: Cow<'_, str> = match id_cow {
                                    Cow::Borrowed(s) => Cow::Borrowed(s.trim()),
                                    Cow::Owned(s) => {
                                        let t = s.trim();
                                        if t.len() == s.len() {
                                            Cow::Owned(s)
                                        } else {
                                            Cow::Owned(t.to_string())
                                        }
                                    }
                                };
                                if !trimmed_cow.is_empty() {
                                    items_by_id
                                        .insert(trimmed_cow, &items_body[inner_start..inner_end]);
                                }
                            }
                            i = inner_end + "</Item>".len();
                            continue;
                        } else {
                            break;
                        }
                    }
                } else if items_body[after_item..].starts_with("Set") {
                    let after_set = after_item + 3;
                    if after_set < bytes.len()
                        && matches!(bytes[after_set], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
                        && let Some(gt_rel) = find_tag_end(&items_body[after_set..])
                    {
                        let gt_idx = after_set + gt_rel;
                        let attrs = &items_body[after_set..gt_idx];
                        if attrs.trim_end().ends_with('/') {
                            i = gt_idx + 1;
                            continue;
                        }
                        let inner_start = gt_idx + 1;
                        if let Some(close_rel) = items_body[inner_start..].find("</ItemSet>") {
                            let inner_end = inner_start + close_rel;
                            let body = &items_body[inner_start..inner_end];
                            if first_set.is_none() {
                                first_set = Some((attrs, body));
                            }
                            if active_set.is_none()
                                && !active_set_trim.is_empty()
                                && parse_xml_attr(attrs, "id")
                                    .is_some_and(|id| id.trim() == active_set_trim)
                            {
                                active_set = Some((attrs, body));
                            }
                            i = inner_end + "</ItemSet>".len();
                            continue;
                        } else {
                            break;
                        }
                    }
                }
            }
            i += 1;
        }
    }
    if items_by_id.is_empty() {
        return Vec::new();
    }
    let (active_set_attrs, slot_scope): (Option<&str>, &str) = match active_set.or(first_set) {
        Some((attrs, body)) => (Some(attrs), body),
        None => (None, items_body),
    };
    let active_weapon_set = parse_active_weapon_set(active_set_attrs, items_open_attrs);

    // 3. Read <Slot name="..." itemId="..."/> entries for GEAR_SLOTS + active weapon set slots,
    //    decoding ONLY the ~10 actually equipped items!
    let mut seen_slots_mask: u16 = 0;
    let mut out = Vec::with_capacity(12);
    for_each_opening_tag(slot_scope, "Slot", |attrs| {
        let Some(slot_raw) = parse_xml_attr(attrs, "name") else {
            return;
        };
        let Some((slot_bit, canonical_slot)) =
            canonical_active_slot_with_bit(&slot_raw, active_weapon_set)
        else {
            return;
        };
        let Some(item_id_raw) = parse_xml_attr(attrs, "itemId") else {
            return;
        };
        let item_id = item_id_raw.trim();
        let bit = 1u16 << slot_bit;
        if item_id.is_empty() || item_id == "0" || (seen_slots_mask & bit) != 0 {
            return;
        }
        seen_slots_mask |= bit;
        if let Some(&raw_inner) = items_by_id.get(item_id) {
            let stripped = strip_xml_tags_cow(raw_inner);
            let cleaned = unescape_xml_entities_cow(&stripped);
            if let Some(parsed) = parse_pob_item_block(canonical_slot, &cleaned) {
                out.push(parsed);
            }
        }
    });

    out
}

fn active_weapon_slots(weapon_set: u8) -> [&'static str; 2] {
    match weapon_set {
        2 => ["Weapon 1 Swap", "Weapon 2 Swap"],
        3 => ["Weapon 1 Set 3", "Weapon 2 Set 3"],
        _ => ["Weapon 1", "Weapon 2"],
    }
}

fn parse_active_weapon_set(item_set_attrs: Option<&str>, items_attrs: &str) -> u8 {
    let from_attrs = |attrs: &str| -> Option<u8> {
        if let Some(ws) = parse_xml_attr(attrs, "weaponSet") {
            match ws.trim() {
                "2" => return Some(2),
                "3" => return Some(3),
                "1" => return Some(1),
                _ => {}
            }
        }
        if let Some(use_second) = parse_xml_attr(attrs, "useSecondWeaponSet") {
            let trimmed = use_second.trim();
            if trimmed.eq_ignore_ascii_case("true") {
                return Some(2);
            }
            if trimmed.eq_ignore_ascii_case("false") {
                return Some(1);
            }
        }
        None
    };
    item_set_attrs
        .and_then(from_attrs)
        .or_else(|| from_attrs(items_attrs))
        .unwrap_or(1)
}

fn canonical_active_slot_with_bit(name: &str, active_weapon_set: u8) -> Option<(u8, &'static str)> {
    let trimmed = name.trim();
    for (idx, &slot) in GEAR_SLOTS.iter().enumerate() {
        if slot.eq_ignore_ascii_case(trimmed) {
            return Some((idx as u8, slot));
        }
    }
    let weapon_slots = active_weapon_slots(active_weapon_set);
    for (idx, &slot) in weapon_slots.iter().enumerate() {
        if slot.eq_ignore_ascii_case(trimmed) {
            return Some(((GEAR_SLOTS.len() + idx) as u8, slot));
        }
    }
    None
}

/// Finds the first `<tag ...>inner</tag>` element without scanning past it or allocating a `Vec`.
fn find_first_element<'a>(xml: &'a str, tag: &str, close_pat: &str) -> Option<(&'a str, &'a str)> {
    let bytes = xml.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let rel_lt = xml[i..].find('<')?;
        i += rel_lt;
        if xml[i..].starts_with("<!--") {
            let end_c = xml[i + 4..].find("-->")?;
            i += 4 + end_c + 3;
            continue;
        }
        let after_lt = i + 1;
        if after_lt + tag_bytes.len() <= bytes.len()
            && &bytes[after_lt..after_lt + tag_bytes.len()] == tag_bytes
        {
            let next_pos = after_lt + tag_bytes.len();
            let boundary_ok = next_pos < bytes.len()
                && matches!(bytes[next_pos], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/');
            if boundary_ok && let Some(gt_rel) = find_tag_end(&xml[next_pos..]) {
                let gt_idx = next_pos + gt_rel;
                let attrs_raw = &xml[next_pos..gt_idx];
                if attrs_raw.trim_end().ends_with('/') {
                    i = gt_idx + 1;
                    continue;
                }
                let inner_start = gt_idx + 1;
                let close_rel = xml[inner_start..].find(close_pat)?;
                let inner_end = inner_start + close_rel;
                return Some((attrs_raw, &xml[inner_start..inner_end]));
            }
        }
        i += 1;
    }
    None
}

/// Visits the attribute slices of all `<tag .../>` or `<tag ...>` opening tags (skipping comments).
fn for_each_opening_tag<'a>(xml: &'a str, tag: &str, mut f: impl FnMut(&'a str)) {
    let bytes = xml.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let Some(rel_lt) = xml[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if xml[i..].starts_with("<!--") {
            if let Some(end_c) = xml[i + 4..].find("-->") {
                i += 4 + end_c + 3;
                continue;
            } else {
                break;
            }
        }
        let after_lt = i + 1;
        if after_lt + tag_bytes.len() <= bytes.len()
            && &bytes[after_lt..after_lt + tag_bytes.len()] == tag_bytes
        {
            let next_pos = after_lt + tag_bytes.len();
            let boundary_ok = next_pos < bytes.len()
                && matches!(bytes[next_pos], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/');
            if boundary_ok && let Some(gt_rel) = find_tag_end(&xml[next_pos..]) {
                let gt_idx = next_pos + gt_rel;
                let attrs = xml[next_pos..gt_idx].trim_end().trim_end_matches('/');
                f(attrs);
                i = gt_idx + 1;
                continue;
            }
        }
        i += 1;
    }
}

/// Finds the closing `>` of an XML opening tag while respecting single/double quoted attribute values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, &b) in s.as_bytes().iter().enumerate() {
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(idx),
                _ => {}
            },
        }
    }
    None
}

/// Extracts and XML-unescapes a named attribute value from an XML tag's attribute string,
/// borrowing zero-copy whenever no XML `&` entities are present.
fn parse_xml_attr<'a>(attrs: &'a str, name: &str) -> Option<Cow<'a, str>> {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let iter_start = i;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let key_start = i;
        while i < bytes.len()
            && !matches!(bytes[i], b'=' | b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>')
        {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        if bytes[i] != b'=' {
            if i == iter_start {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            let val_start = i;
            while i < bytes.len() && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'>') {
                i += 1;
            }
            if key == name {
                return Some(unescape_xml_entities_cow(&attrs[val_start..i]));
            }
            if i == iter_start {
                i += 1;
            }
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = &attrs[val_start..i];
        if i < bytes.len() {
            i += 1; // skip closing quote
        }
        if key == name {
            return Some(unescape_xml_entities_cow(val));
        }
    }
    None
}

/// Removes child XML tags (such as `<ModRange id="1" range="0.8"/>`) from inside an `<Item>` body,
/// borrowing zero-copy when no `<` is present.
fn strip_xml_tags_cow<'a>(s: &'a str) -> Cow<'a, str> {
    if !s.contains('<') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        if in_tag {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
            } else if ch == '"' || ch == '\'' {
                quote = Some(ch);
            } else if ch == '>' {
                in_tag = false;
            }
        } else if ch == '<' {
            in_tag = true;
            quote = None;
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

/// Unescapes standard XML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, and numeric refs),
/// borrowing zero-copy when no `&` is present.
fn unescape_xml_entities_cow<'a>(s: &'a str) -> Cow<'a, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';') {
            let entity = &after_amp[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[inline]
fn push_line_str(buf: &mut String, line: &str) {
    if !buf.is_empty() {
        buf.push('\n');
    }
    buf.push_str(line);
}

fn parse_pob_item_block(slot: &str, item_body: &str) -> Option<EquippedSlotItem> {
    let mut iter = item_body
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .peekable();

    let mut rarity = "Rare".to_string();
    while let Some(&peeked) = iter.peek() {
        if strip_ascii_prefix_ci(peeked, "item class:").is_some() {
            iter.next();
        } else if let Some(rest) = strip_ascii_prefix_ci(peeked, "rarity:") {
            rarity = normalize_rarity(rest);
            iter.next();
        } else {
            break;
        }
    }
    let name_str = iter.next()?;
    let name = name_str.to_string();

    let mut base = name.clone();
    if (rarity == "Rare" || rarity == "Unique")
        && let Some(&next_line) = iter.peek()
        && is_pob_base_type_line(next_line)
    {
        base = next_line.to_string();
        iter.next();
    }

    let mut props = String::new();
    let mut meta = String::new();
    let mut implicits = String::new();
    let mut explicits = String::new();
    let mut has_defense_props = false;
    let mut corrupted = false;
    let mut mirrored = false;
    let mut sanctified = false;
    let mut selected_variant: Option<u32> = None;
    let mut implicits_remaining: usize = 0;
    let mut in_mods_section = false;

    for line in iter {
        if line.eq_ignore_ascii_case("corrupted") || line.eq_ignore_ascii_case("twice corrupted") {
            corrupted = true;
            continue;
        }
        if line.eq_ignore_ascii_case("mirrored") {
            mirrored = true;
            continue;
        }
        if line.eq_ignore_ascii_case("sanctified") {
            sanctified = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("Selected Variant:") {
            selected_variant = rest.trim().parse::<u32>().ok();
            continue;
        }
        if let Some(rest) = line.strip_prefix("Implicits:") {
            implicits_remaining = rest.trim().parse::<usize>().unwrap_or(0);
            in_mods_section = true;
            continue;
        }

        if !in_mods_section {
            if let Some(rest) = line.strip_prefix("Armour:") {
                has_defense_props = true;
                if !props.is_empty() {
                    props.push('\n');
                }
                props.push_str("Armour: ");
                props.push_str(rest.trim());
                continue;
            }
            if let Some(rest) = line
                .strip_prefix("Evasion Rating:")
                .or_else(|| line.strip_prefix("Evasion:"))
            {
                has_defense_props = true;
                if !props.is_empty() {
                    props.push('\n');
                }
                props.push_str("Evasion Rating: ");
                props.push_str(rest.trim());
                continue;
            }
            if let Some(rest) = line
                .strip_prefix("Energy Shield:")
                .or_else(|| line.strip_prefix("EnergyShield:"))
            {
                has_defense_props = true;
                if !props.is_empty() {
                    props.push('\n');
                }
                props.push_str("Energy Shield: ");
                props.push_str(rest.trim());
                continue;
            }
            if let Some(rest) = strip_ascii_prefix_ci(line, "Chance to Block:")
                .or_else(|| strip_ascii_prefix_ci(line, "Block Chance:"))
                .or_else(|| strip_ascii_prefix_ci(line, "Block:"))
            {
                has_defense_props = true;
                if !props.is_empty() {
                    props.push('\n');
                }
                props.push_str("Chance to Block: ");
                props.push_str(rest.trim());
                continue;
            }
            if let Some(rest) = line.strip_prefix("Spirit:") {
                if !props.is_empty() {
                    props.push('\n');
                }
                props.push_str("Spirit: ");
                props.push_str(rest.trim());
                continue;
            }
            if line.starts_with("Physical Damage:")
                || line.starts_with("Elemental Damage:")
                || line.starts_with("Fire Damage:")
                || line.starts_with("Cold Damage:")
                || line.starts_with("Lightning Damage:")
                || line.starts_with("Chaos Damage:")
                || line.starts_with("Attacks per Second:")
            {
                push_line_str(&mut props, line);
                continue;
            }
            if line.starts_with("Item Level:")
                || line.starts_with("Quality:")
                || line.starts_with("Sockets:")
            {
                push_line_str(&mut meta, line);
                continue;
            }
            if is_pob_metadata_line(line) {
                continue;
            }
        } else if is_pob_metadata_line(line) && !line.starts_with('{') {
            continue;
        }

        let Some((cleaned_mod, is_rune)) = clean_pob_mod_line(line, selected_variant) else {
            continue;
        };
        if is_rune {
            if !implicits.is_empty() {
                implicits.push('\n');
            }
            implicits.push_str(&cleaned_mod);
            implicits.push_str(" (rune)");
        } else if implicits_remaining > 0 {
            implicits_remaining -= 1;
            if !implicits.is_empty() {
                implicits.push('\n');
            }
            implicits.push_str(&cleaned_mod);
            implicits.push_str(" (implicit)");
        } else {
            push_line_str(&mut explicits, &cleaned_mod);
        }
    }

    let item_class = infer_item_class(slot, &base, has_defense_props);

    let est_len = 64
        + item_class.len()
        + rarity.len()
        + name.len()
        + base.len()
        + props.len()
        + meta.len()
        + implicits.len()
        + explicits.len();
    let mut raw_text = String::with_capacity(est_len);
    raw_text.push_str("Item Class: ");
    raw_text.push_str(item_class);
    raw_text.push_str("\nRarity: ");
    raw_text.push_str(&rarity);
    raw_text.push('\n');
    raw_text.push_str(&name);
    if !base.is_empty() && !base.eq_ignore_ascii_case(&name) {
        raw_text.push('\n');
        raw_text.push_str(&base);
    }
    for sec in [&props, &meta, &implicits, &explicits] {
        if !sec.is_empty() {
            raw_text.push_str("\n--------\n");
            raw_text.push_str(sec);
        }
    }
    if corrupted {
        raw_text.push_str("\n--------\nCorrupted");
    }
    if mirrored {
        raw_text.push_str("\n--------\nMirrored");
    }
    if sanctified {
        raw_text.push_str("\n--------\nSanctified");
    }

    Some(EquippedSlotItem {
        slot: slot.to_string(),
        name,
        base,
        rarity,
        item_class: item_class.to_string(),
        raw_text,
    })
}

fn normalize_rarity(raw: &str) -> String {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("unique") || t.eq_ignore_ascii_case("relic") {
        "Unique".to_string()
    } else if t.eq_ignore_ascii_case("rare") {
        "Rare".to_string()
    } else if t.eq_ignore_ascii_case("magic") {
        "Magic".to_string()
    } else if t.eq_ignore_ascii_case("normal") {
        "Normal".to_string()
    } else {
        let low = t.to_ascii_lowercase();
        let mut chars = low.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => "Rare".to_string(),
        }
    }
}

fn is_pob_base_type_line(line: &str) -> bool {
    !(line.is_empty()
        || line.starts_with('{')
        || line.contains(':')
        || is_pob_metadata_line(line)
        || line.eq_ignore_ascii_case("corrupted")
        || line.eq_ignore_ascii_case("twice corrupted")
        || line.eq_ignore_ascii_case("mirrored")
        || line.eq_ignore_ascii_case("sanctified"))
}

#[inline]
fn is_pob_metadata_line(line: &str) -> bool {
    // Fast 1-byte reject: every PoB metadata prefix/exact label begins with an ASCII letter.
    if !line.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "Unique ID:",
        "Crafted:",
        "Prefix:",
        "Suffix:",
        "LevelReq:",
        "Rune:",
        "Charm Slots:",
        "ArmourData:",
        "ArmourBasePercentile:",
        "EvasionBasePercentile:",
        "EnergyShieldBasePercentile:",
        "Variant:",
        "Selected Variant:",
        "Has Alt Variant:",
        "Selected Alt Variant:",
        "Selected Alt Variant Two:",
        "League:",
        "Catalyst:",
        "CatalystQuality:",
        "Radius:",
        "Limited to:",
        "Cluster Jewel",
        "Item Class:",
        "Rarity:",
        "Note:",
    ];
    if PREFIXES.iter().any(|p| line.starts_with(p)) {
        return true;
    }
    const EXACT_META: &[&str] = &[
        "split",
        "unidentified",
        "shaper item",
        "elder item",
        "crusader item",
        "redeemer item",
        "hunter item",
        "warlord item",
        "synthesised item",
        "fractured item",
    ];
    EXACT_META.iter().any(|m| line.eq_ignore_ascii_case(m))
}

/// Parses PoB `{tags:...}{prefix}{range:...}` mod lines into resolved PoE 2 clipboard mod text.
/// Returns `None` for lines excluded by `selected_variant` or PoE 2 `Bonded:` / skill-grant lines.
fn clean_pob_mod_line<'a>(
    line: &'a str,
    selected_variant: Option<u32>,
) -> Option<(Cow<'a, str>, bool)> {
    let mut rest = line.trim();
    let mut ranges_stack = [0.0f64; 4];
    let mut ranges_len = 0usize;
    let mut ranges_extra: Option<Vec<f64>> = None;
    let mut is_rune = false;
    let mut variant_allowed = true;

    while rest.starts_with('{') {
        let Some(close) = rest.find('}') else {
            break;
        };
        let tag = &rest[1..close];
        if let Some(r_str) = tag.strip_prefix("range:") {
            for tok in r_str.split(',') {
                if let Ok(v) = tok.trim().parse::<f64>()
                    && v.is_finite()
                {
                    let clamped = v.clamp(0.0, 1.0);
                    if let Some(ref mut vec) = ranges_extra {
                        vec.push(clamped);
                    } else if ranges_len < ranges_stack.len() {
                        ranges_stack[ranges_len] = clamped;
                        ranges_len += 1;
                    } else {
                        let mut v = Vec::with_capacity(8);
                        v.extend_from_slice(&ranges_stack);
                        v.push(clamped);
                        ranges_extra = Some(v);
                    }
                }
            }
        } else if let Some(v_str) = tag.strip_prefix("variant:") {
            if let Some(sv) = selected_variant {
                variant_allowed = v_str
                    .split(',')
                    .any(|tok| tok.trim().parse::<u32>().ok() == Some(sv));
            }
        } else if tag.eq_ignore_ascii_case("rune") {
            is_rune = true;
        }
        rest = rest[close + 1..].trim_start();
    }

    if !variant_allowed || rest.is_empty() {
        return None;
    }
    // PoE 2 Bonded rune mods only apply to Shaman Bonded passives; skip to avoid inflating life/mana.
    if rest.starts_with("Bonded:") || rest.starts_with("Grants Skill:") {
        return None;
    }

    let ranges_slice: &[f64] = match ranges_extra.as_deref() {
        Some(v) => v,
        None => &ranges_stack[..ranges_len],
    };
    let resolved = resolve_pob_ranges_cow(rest, ranges_slice);
    if resolved.is_empty() {
        None
    } else {
        Some((resolved, is_rune))
    }
}

/// Replaces PoB roll ranges like `(60-79)` or `(2.1-3)` with the actual rolled value using `{range:r}`.
fn resolve_pob_ranges_cow<'a>(text: &'a str, ranges: &[f64]) -> Cow<'a, str> {
    if !text.contains('(') {
        return Cow::Borrowed(text.trim());
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut range_idx = 0usize;
    let mut num_buf = String::new();

    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_close) = text[i + 1..].find(')')
        {
            let inside = &text[i + 1..i + 1 + rel_close];
            if let Some((lo, hi, is_float)) = parse_pob_range_pair(inside) {
                let r = ranges
                    .get(range_idx)
                    .or_else(|| ranges.last())
                    .copied()
                    .unwrap_or(0.5);
                range_idx += 1;
                let val = lo + r * (hi - lo);
                if is_float {
                    num_buf.clear();
                    let _ = write!(num_buf, "{val:.2}");
                    out.push_str(num_buf.trim_end_matches('0').trim_end_matches('.'));
                } else {
                    let _ = write!(out, "{:.0}", val.round());
                }
                i += rel_close + 2;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    let lead = out.len() - out.trim_start().len();
    if lead > 0 {
        out.drain(..lead);
    }
    Cow::Owned(out)
}

fn parse_pob_range_pair(inside: &str) -> Option<(f64, f64, bool)> {
    let trimmed = inside.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Find separator '-' after index 0 so negative lower bounds like "-10--5" work cleanly.
    let mut split_at = None;
    for (idx, b) in trimmed.bytes().enumerate().skip(1) {
        if b == b'-' {
            split_at = Some(idx);
            break;
        }
    }
    let sep = split_at?;
    let lo_s = trimmed[..sep].trim();
    let hi_s = trimmed[sep + 1..].trim();
    let lo = lo_s.parse::<f64>().ok()?;
    let hi = hi_s.parse::<f64>().ok()?;
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let is_float = lo_s.contains('.') || hi_s.contains('.');
    Some((lo, hi, is_float))
}

fn infer_item_class(slot: &str, base: &str, has_defense_props: bool) -> &'static str {
    match slot {
        "Helmet" => "Helmets",
        "Body Armour" => "Body Armours",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Amulet" => "Amulets",
        "Ring 1" | "Ring 2" | "Ring 3" => "Rings",
        "Belt" => "Belts",
        _ => {
            // Check explicit weapon keywords BEFORE shield keywords ("aegis", "bulwark", etc.)
            // so PoE 2 bases like "Aegis Quarterstaff" are never misclassified as Shields.
            if contains_ascii_ci(base, "quarterstaff") || contains_ascii_ci(base, "warstaff") {
                "Quarterstaves"
            } else if contains_ascii_ci(base, "sceptre") {
                "Sceptres"
            } else if contains_ascii_ci(base, "wand") {
                "Wands"
            } else if contains_ascii_ci(base, "staff") {
                "Staves"
            } else if contains_ascii_ci(base, "crossbow") {
                "Crossbows"
            } else if contains_ascii_ci(base, "bow") {
                "Bows"
            } else if contains_ascii_ci(base, "spear")
                || contains_ascii_ci(base, "pike")
                || contains_ascii_ci(base, "glaive")
                || contains_ascii_ci(base, "lance")
                || contains_ascii_ci(base, "halberd")
                || contains_ascii_ci(base, "trident")
            {
                "Spears"
            } else if contains_ascii_ci(base, "flail") {
                "Flails"
            } else if contains_ascii_ci(base, "dagger") {
                "Daggers"
            } else if contains_ascii_ci(base, "claw") {
                "Claws"
            } else if contains_ascii_ci(base, "talisman") {
                "Talismans"
            } else if contains_ascii_ci(base, "greathammer")
                || contains_ascii_ci(base, "maul")
                || contains_ascii_ci(base, "greatclub")
                || contains_ascii_ci(base, "sledgehammer")
            {
                "Two Hand Maces"
            } else if contains_ascii_ci(base, "mace")
                || contains_ascii_ci(base, "hammer")
                || contains_ascii_ci(base, "club")
                || contains_ascii_ci(base, "warpick")
            {
                "One Hand Maces"
            } else if contains_ascii_ci(base, "greataxe") {
                "Two Hand Axes"
            } else if contains_ascii_ci(base, "axe")
                || contains_ascii_ci(base, "cleaver")
                || contains_ascii_ci(base, "hatchet")
            {
                "One Hand Axes"
            } else if contains_ascii_ci(base, "greatsword") {
                "Two Hand Swords"
            } else if contains_ascii_ci(base, "sword")
                || contains_ascii_ci(base, "blade")
                || contains_ascii_ci(base, "sabre")
                || contains_ascii_ci(base, "rapier")
            {
                "One Hand Swords"
            } else if contains_ascii_ci(base, "quiver") {
                "Quivers"
            } else if contains_ascii_ci(base, "focus") || contains_ascii_ci(base, "foci") {
                "Foci"
            } else if contains_ascii_ci(base, "buckler") {
                "Bucklers"
            } else if contains_ascii_ci(base, "shield")
                || contains_ascii_ci(base, "targe")
                || contains_ascii_ci(base, "crest")
                || contains_ascii_ci(base, "aegis")
                || contains_ascii_ci(base, "bulwark")
                || (matches!(slot, "Weapon 2" | "Weapon 2 Swap" | "Weapon 2 Set 3")
                    && has_defense_props)
            {
                "Shields"
            } else {
                "One Hand Maces"
            }
        }
    }
}

// =============================================================================
// 2. Instant (<1 ms) Zero-API Character Gear Valuation
// =============================================================================

/// Estimates equipped character gear wealth locally in `<1 ms` with zero network I/O.
///
/// - **Uniques** use live `poe2scout` values from `eco` when available (with a conservative
///   ilvl-aware fallback when offline).
/// - **Rares / Magic / Normal** use a calibrated log-price gear wealth prior driven by
///   [`ItemFeatures::from_clipboard`] signals (`ilvl`, `quality_score()`, `sockets`, `pdps/edps`,
///   defenses, `move_speed`, `plus_skills`, `spirit`, `life`, resistances, `rarity`), scaled
///   smoothly by `(divine_ex_rate / 100.0).powf(0.45)`.
pub fn estimate_character_wealth(
    items: &[EquippedSlotItem],
    eco: Option<&EconomySnapshot>,
    fallback_div_ex: f64,
) -> CharacterWealth {
    let divine_ex_rate = eco
        .map(|s| s.divine_ex_rate)
        .filter(|&r| r.is_finite() && r > 0.0)
        .or_else(|| {
            (fallback_div_ex.is_finite() && fallback_div_ex > 0.0).then_some(fallback_div_ex)
        })
        .unwrap_or(100.0);

    if items.is_empty() {
        return CharacterWealth {
            divine_ex_rate,
            ..Default::default()
        };
    }

    let econ_scale = (divine_ex_rate / 100.0).clamp(0.25, 10.0).powf(0.45);
    let mut total_gear_ex = 0.0f64;
    let mut unique_gear_ex = 0.0f64;
    let mut rare_gear_ex = 0.0f64;
    let mut per_slot_values: Vec<f64> = Vec::with_capacity(items.len());
    let mut slot_estimates: Vec<(String, String, f64)> = Vec::with_capacity(items.len());

    for item in items {
        let is_unique =
            item.rarity.eq_ignore_ascii_case("unique") || item.rarity.eq_ignore_ascii_case("relic");
        let est_ex = if is_unique {
            estimate_unique_item_ex(item, eco, econ_scale)
        } else {
            estimate_non_unique_item_ex(item, econ_scale)
        };
        let clean_ex = if est_ex.is_finite() && est_ex > 0.0 {
            est_ex
        } else {
            0.5
        };

        total_gear_ex += clean_ex;
        if is_unique {
            unique_gear_ex += clean_ex;
        } else {
            rare_gear_ex += clean_ex;
        }
        per_slot_values.push(clean_ex);
        let display_name = if !item.name.is_empty() {
            item.name.clone()
        } else {
            item.base.clone()
        };
        slot_estimates.push((item.slot.clone(), display_name, clean_ex));
    }

    let valued_slots = per_slot_values.len();
    let median_slot_ex = median_f64_in_place(&mut per_slot_values);
    let effective_wealth_ex =
        0.70 * total_gear_ex + 0.30 * (median_slot_ex * (valued_slots.max(1) as f64));
    let stage_label = wealth_stage_label(effective_wealth_ex, divine_ex_rate).to_string();

    CharacterWealth {
        total_gear_ex,
        median_slot_ex,
        effective_wealth_ex,
        valued_slots,
        unique_gear_ex,
        rare_gear_ex,
        divine_ex_rate,
        stage_label,
        slot_estimates,
    }
}

fn estimate_unique_item_ex(
    item: &EquippedSlotItem,
    eco: Option<&EconomySnapshot>,
    econ_scale: f64,
) -> f64 {
    if let Some(hit) =
        eco.and_then(|s| s.lookup_item(&item.name, &item.base, "Unique", &item.item_class))
        && hit.unit_price_ex.is_finite()
        && hit.unit_price_ex > 0.0
    {
        return hit.unit_price_ex;
    }

    // Conservative offline fallback when the unique is absent from the cached economy snapshot.
    let feat = ItemFeatures::from_clipboard_light(&item.raw_text);
    let base_fallback = if feat.ilvl <= 0 {
        3.0
    } else if feat.ilvl < 55 {
        2.0
    } else if feat.ilvl < 70 {
        5.0
    } else {
        10.0
    };
    base_fallback * econ_scale
}

fn estimate_non_unique_item_ex(item: &EquippedSlotItem, econ_scale: f64) -> f64 {
    let mut feat = ItemFeatures::from_clipboard_light(&item.raw_text);
    // PoB XML weapons frequently omit computed `Physical Damage:` lines; synthesize a conservative
    // weapon DPS estimate from ilvl + local % phys / flat damage / attack speed so martial weapons
    // receive realistic quality scores.
    if feat.category.starts_with("weapon")
        && !matches!(
            feat.category.as_str(),
            "weapon.wand" | "weapon.staff" | "weapon.sceptre"
        )
        && feat.pdps <= 0.0
        && feat.edps <= 0.0
    {
        let (syn_pdps, syn_edps) =
            synthesize_pob_weapon_dps(&item.raw_text, &feat.category, feat.ilvl);
        feat.pdps = syn_pdps;
        feat.edps = syn_edps;
    }

    let q = feat.quality_score().clamp(0.0, 3.8);
    let ilvl_eff = if feat.ilvl > 0 {
        feat.ilvl as f64
    } else {
        (20.0 + q * 30.0).clamp(15.0, 82.0)
    };

    // Smooth piecewise-linear ilvl base term (campaign -> maps -> ilvl 82+ crafting bases).
    let ilvl_term = if ilvl_eff <= 45.0 {
        -1.10 + 0.0167 * ilvl_eff
    } else if ilvl_eff <= 65.0 {
        -0.35 + 0.025 * (ilvl_eff - 45.0)
    } else if ilvl_eff <= 82.0 {
        0.15 + 0.0588 * (ilvl_eff - 65.0)
    } else {
        1.15 + 0.08 * (ilvl_eff - 82.0).min(4.0)
    };

    // Super-linear quality term capturing PoE 2 exponential pricing of multi-T1 rares.
    let q_term = 1.72 * q + 0.16 * q * q;

    // Chase-mod synergies gated smoothly by ilvl so early campaign +1 skills stays ~1-3 Ex
    // while endgame ilvl 82+ chase combos scale cleanly into 1-15+ Div.
    let endgame_gate = ((ilvl_eff - 55.0) / 25.0).clamp(0.0, 1.0);
    let mut chase = 0.0f64;

    if feat.plus_skills >= 3.0 {
        chase += (0.35 + 0.22 * (feat.plus_skills - 3.0).min(3.0)) * endgame_gate;
    } else if feat.plus_skills >= 2.0 {
        chase += 0.18 * endgame_gate;
    } else if feat.plus_skills >= 1.0 {
        chase += 0.08 * (0.30 + 0.70 * endgame_gate);
    }

    if feat.move_speed >= 34.5 {
        chase += 0.50 * endgame_gate;
    } else if feat.move_speed >= 29.5 {
        chase += 0.22 * endgame_gate;
    }

    if feat.spirit >= 50.0 {
        chase += 0.35 * endgame_gate;
    } else if feat.spirit >= 30.0 {
        chase += 0.15 * endgame_gate;
    }

    // High local defenses on endgame armour/shield bases
    let high_es = (feat.category == "armour.chest" && feat.es >= 500.0)
        || (feat.category != "armour.chest" && feat.es >= 240.0);
    let high_ar_ev = (feat.category == "armour.chest"
        && (feat.armour >= 1400.0 || feat.evasion >= 1400.0))
        || (feat.category != "armour.chest" && (feat.armour >= 600.0 || feat.evasion >= 600.0));
    if high_es {
        chase += 0.25 * endgame_gate;
    } else if high_ar_ev {
        chase += 0.18 * endgame_gate;
    }

    // High martial weapon DPS
    let total_dps = feat.pdps + feat.edps;
    if feat.category.starts_with("weapon") && total_dps >= 500.0 {
        chase += 0.40 * endgame_gate * ((total_dps - 500.0) / 400.0).clamp(0.0, 1.5);
    }

    // Extra rune sockets
    if feat.sockets >= 2 {
        let extra = (feat.sockets - 1).min(2) as f64;
        chase += 0.10 * extra * (0.40 + 0.60 * endgame_gate);
    }

    // High life + resistance density or chaos + ele res combo
    if feat.chaos_res >= 20.0 && feat.total_ele_res >= 60.0 {
        chase += 0.20 * endgame_gate;
    } else if feat.life >= 100.0 && feat.total_ele_res >= 80.0 {
        chase += 0.12 * endgame_gate;
    }

    if feat.rarity_pct >= 25.0 {
        chase += 0.14 * endgame_gate;
    }

    let rarity_adj = if item.rarity.eq_ignore_ascii_case("magic") {
        -0.85
    } else if item.rarity.eq_ignore_ascii_case("normal") {
        -1.50
    } else {
        0.0
    };

    let corrupt_adj = if feat.is_uncraftable() {
        if q >= 1.8 && feat.sockets >= 2 {
            0.12
        } else if q < 1.2 {
            -0.15
        } else {
            0.0
        }
    } else {
        0.0
    };

    let raw_ex = (ilvl_term + q_term + chase + rarity_adj + corrupt_adj).exp() * econ_scale;
    raw_ex.clamp(0.25, 250_000.0)
}

fn synthesize_pob_weapon_dps(raw_text: &str, category: &str, ilvl: i64) -> (f64, f64) {
    let mut inc_phys = 0.0f64;
    let mut inc_as = 0.0f64;
    let mut flat_phys = 0.0f64;
    let mut flat_ele = 0.0f64;

    for line in raw_text.lines().map(str::trim) {
        if strip_ascii_suffix_ci(line, "(rune)").is_some()
            || strip_ascii_prefix_ci(line, "bonded:").is_some()
            || contains_ascii_ci(line, "minion")
        {
            continue;
        }
        if contains_ascii_ci(line, "increased physical damage")
            && let Some(v) = first_number(line)
        {
            inc_phys += v.clamp(0.0, 300.0);
        } else if contains_ascii_ci(line, "increased attack speed")
            && let Some(v) = first_number(line)
        {
            inc_as += v.clamp(0.0, 60.0);
        } else if strip_ascii_prefix_ci(line, "adds ").is_some()
            && contains_ascii_ci(line, "damage")
            && !contains_ascii_ci(line, "spell")
            && let Some((left, right)) = split_once_ascii_ci(line, " to ")
            && let (Some(a), Some(b)) = (first_number(left), first_number(right))
        {
            let avg = 0.5 * (a + b);
            if contains_ascii_ci(line, "physical") {
                flat_phys += avg;
            } else if contains_ascii_ci(line, "fire")
                || contains_ascii_ci(line, "cold")
                || contains_ascii_ci(line, "lightning")
            {
                flat_ele += avg;
            }
        }
    }

    let lvl = (if ilvl > 0 { ilvl } else { 30 }).clamp(1, 84) as f64;
    let is_2h = matches!(
        category,
        "weapon.twomace"
            | "weapon.twoaxe"
            | "weapon.twosword"
            | "weapon.bow"
            | "weapon.crossbow"
            | "weapon.warstaff"
            | "weapon.talisman"
    );
    let base_aps = if is_2h { 1.25 } else { 1.40 };
    let base_phys_dps = if is_2h {
        15.0 + 1.50 * lvl
    } else {
        10.0 + 0.90 * lvl
    };
    let speed_mult = 1.0 + inc_as / 100.0;
    let pdps = (base_phys_dps + flat_phys * base_aps) * (1.0 + inc_phys / 100.0) * speed_mult;
    let edps = flat_ele * base_aps * speed_mult;
    (pdps.max(0.0), edps.max(0.0))
}

fn first_number(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut end = i + 1;
            let mut dot = false;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.'
                    && !dot
                    && end + 1 < bytes.len()
                    && bytes[end + 1].is_ascii_digit()
                {
                    dot = true;
                    end += 1;
                } else {
                    break;
                }
            }
            return s[start..end].parse::<f64>().ok();
        }
        i += 1;
    }
    None
}

/// True when an equippable item is bad/unusable for the user's build yet valuable
/// (`>= threshold_ex`), triggering the prominent `💰 SELL!` callout.
///
/// For offline-only model estimates (`source == "offline-model"`), requires the conservative
/// Q25 lower bound (`quick_sell_ex`) to clear `threshold_ex` so noisy borderline guesses do not
/// flash false `SELL!` alerts while genuinely high-value drops still warn the player.
pub fn is_sell_callout_threshold(
    price_only: bool,
    decision: Option<SlotDecision>,
    p: &PriceEstimate,
    threshold_ex: f64,
) -> bool {
    let thresh = if threshold_ex.is_finite() && threshold_ex > 0.0 {
        threshold_ex
    } else {
        30.0
    };
    if is_rate_limited_price(p) {
        return false;
    }
    if p.comp_count > 0 && p.comp_count < 3 {
        return false;
    }
    if p.sellability
        .as_ref()
        .is_some_and(|s| s.below_trade_friction)
    {
        return false;
    }
    let effective_ex = if is_offline_estimate(p) {
        p.quick_sell_ex
    } else if let Some(s) = p.sellability.as_ref().filter(|s| s.sell_prob_24h < 0.25) {
        // Stalled asking pools must clear the SELL! threshold at their realistic clearing price.
        s.clear_price_ex.min(p.fair_ex)
    } else {
        p.fair_ex
    };
    !price_only
        && matches!(decision, Some(SlotDecision::Bad | SlotDecision::Unusable))
        && p.ok
        && !p.loading
        && effective_ex.is_finite()
        && effective_ex >= thresh
}

/// Concise UI hint explaining the active dynamic `SELL!` threshold
/// (e.g. `"Gear ~12 Div · Balanced ≥115 Ex"` or `"Manual ≥50 Ex"`).
pub fn format_sell_threshold_hint(sd: &SellDecision, divine_ex_rate: f64) -> String {
    let thresh_str = format_price_ex(sd.threshold_ex, divine_ex_rate);
    if sd.wealth_ex.is_finite() && sd.wealth_ex > 0.0 {
        let gear_str = format_price_ex(sd.wealth_ex, divine_ex_rate);
        format!("Gear ~{gear_str} · {} ≥{thresh_str}", sd.strictness_label)
    } else {
        format!("{} ≥{thresh_str}", sd.strictness_label)
    }
}

fn wealth_stage_label(effective_wealth_ex: f64, divine_ex_rate: f64) -> &'static str {
    if !effective_wealth_ex.is_finite() || effective_wealth_ex <= 0.0 {
        return "Campaign";
    }
    let div = if divine_ex_rate.is_finite() && divine_ex_rate > 0.0 {
        divine_ex_rate
    } else {
        100.0
    };
    let econ_scale = (div / 100.0).clamp(0.25, 10.0).powf(0.45);
    let norm_ex = effective_wealth_ex / econ_scale;
    if norm_ex < 30.0 {
        "Campaign"
    } else if norm_ex < 150.0 {
        "Early Maps"
    } else if norm_ex < 1_000.0 {
        "Mid Maps"
    } else if norm_ex < 8_000.0 {
        "Endgame"
    } else {
        "Pinnacle"
    }
}

// =============================================================================
// 3. Smooth Sub-Linear Wealth-Calibrated `SELL!` Threshold & Decision Engine
// =============================================================================

/// Computes the dynamic `SELL!` threshold in Exalted Orbs using the smooth concave wealth curve:
///
/// $$T_{\text{base}}(W) = 2.5 \cdot \left(\frac{\max(W, 1.0)}{10.0}\right)^{0.65}$$
/// $$T_{\text{sell}} = T_{\text{base}}(W) \cdot k_{\text{strictness}} \cdot k_{\text{tts}}$$
///
/// - If `fixed_sell_threshold_ex` is `Some(v)` (`v > 0`), returns `v` directly (manual override).
/// - Optional `min_sell_ex` / `max_sell_ex` bounds are applied **only** when explicitly configured
///   (zero artificial hard cap when `max_sell_ex` is `None`). Inverted bounds are safely swapped.
/// - Optional `estimated_tts_hours` nudges fast-selling items (`<= 2h`) by `0.85×` and slow-moving
///   items (`>= 72h`) by `1.25×` smoothly in log-time.
pub fn compute_sell_threshold_ex(
    wealth_ex: f64,
    strictness: SellStrictness,
    min_sell_ex: Option<f64>,
    max_sell_ex: Option<f64>,
    fixed_sell_threshold_ex: Option<f64>,
    estimated_tts_hours: Option<f64>,
) -> f64 {
    if let Some(fixed) = fixed_sell_threshold_ex
        && fixed.is_finite()
        && fixed > 0.0
    {
        return fixed;
    }

    let w = if wealth_ex.is_finite() {
        wealth_ex.max(1.0)
    } else {
        FALLBACK_NO_BUILD_WEALTH_EX
    };

    let base = 2.5 * (w / 10.0).powf(0.65);
    let tts_mult = tts_threshold_multiplier(estimated_tts_hours);
    let mut threshold = base * strictness.multiplier() * tts_mult;

    let mut lo = min_sell_ex.filter(|v| v.is_finite() && *v > 0.0);
    let mut hi = max_sell_ex.filter(|v| v.is_finite() && *v > 0.0);
    if let (Some(a), Some(b)) = (lo, hi)
        && a > b
    {
        lo = Some(b);
        hi = Some(a);
    }
    if let Some(floor) = lo {
        threshold = threshold.max(floor);
    }
    if let Some(cap) = hi {
        threshold = threshold.min(cap);
    }
    threshold
}

fn tts_threshold_multiplier(estimated_tts_hours: Option<f64>) -> f64 {
    let Some(tts) = estimated_tts_hours else {
        return 1.0;
    };
    if !tts.is_finite() || tts < 0.0 {
        return 1.0;
    }
    if tts <= 2.0 {
        0.85
    } else if tts >= 72.0 {
        1.25
    } else if tts <= 12.0 {
        // Log-linear from (2h -> 0.85) to (12h -> 1.00)
        let t = (tts / 2.0).ln() / (12.0_f64 / 2.0).ln();
        0.85 + 0.15 * t
    } else {
        // Log-linear from (12h -> 1.00) to (72h -> 1.25)
        let t = (tts / 12.0).ln() / (72.0_f64 / 12.0).ln();
        1.00 + 0.25 * t
    }
}

/// Evaluates whether an item should trigger the wealth-calibrated `SELL!` callout.
pub fn evaluate_sell_decision(
    price_only: bool,
    decision: Option<SlotDecision>,
    estimate: &PriceEstimate,
    wealth: Option<&CharacterWealth>,
    cfg: &PriceConfig,
    estimated_tts_hours: Option<f64>,
) -> SellDecision {
    let strictness = SellStrictness::from_config(&cfg.sell_strictness, cfg.sell_strictness_mult);
    let is_manual = cfg
        .fixed_sell_threshold_ex
        .is_some_and(|v| v.is_finite() && v > 0.0);

    let active_wealth = wealth.filter(|w| {
        w.valued_slots > 0 && w.effective_wealth_ex.is_finite() && w.effective_wealth_ex > 0.0
    });
    let wealth_ex = active_wealth.map(|w| w.effective_wealth_ex).unwrap_or(0.0);
    let calc_wealth_ex = if wealth_ex > 0.0 {
        wealth_ex
    } else {
        FALLBACK_NO_BUILD_WEALTH_EX
    };

    let threshold_ex = compute_sell_threshold_ex(
        calc_wealth_ex,
        strictness,
        cfg.min_sell_ex,
        cfg.max_sell_ex,
        cfg.fixed_sell_threshold_ex,
        estimated_tts_hours,
    );

    let item_fair_ex = if estimate.fair_ex.is_finite() && estimate.fair_ex > 0.0 {
        estimate.fair_ex
    } else {
        0.0
    };
    let is_offline = estimate.source == PriceSource::OfflineModel;
    let is_rate_limited = estimate
        .error
        .as_deref()
        .is_some_and(|e| contains_ascii_ci(e, "rate limit") || contains_ascii_ci(e, "429"));
    let is_barren_live = estimate.comp_count > 0 && estimate.comp_count < 3;
    let below_friction = estimate
        .sellability
        .as_ref()
        .is_some_and(|s| s.below_trade_friction);
    let effective_ex = if is_offline {
        if estimate.quick_sell_ex.is_finite() && estimate.quick_sell_ex > 0.0 {
            estimate.quick_sell_ex
        } else {
            0.0
        }
    } else if let Some(s) = estimate.sellability.as_ref().filter(|s| {
        s.sell_prob_24h < 0.25 && s.clear_price_ex.is_finite() && s.clear_price_ex > 0.0
    }) {
        s.clear_price_ex.min(item_fair_ex)
    } else {
        item_fair_ex
    };

    let should_sell = !price_only
        && matches!(decision, Some(SlotDecision::Bad | SlotDecision::Unusable))
        && estimate.ok
        && !estimate.loading
        && !is_rate_limited
        && !is_barren_live
        && !below_friction
        && effective_ex >= threshold_ex;

    let wealth_share_pct = if wealth_ex > 0.0 && item_fair_ex > 0.0 {
        (item_fair_ex / wealth_ex) * 100.0
    } else {
        0.0
    };

    let strictness_label = if is_manual {
        "Manual".to_string()
    } else {
        strictness.label()
    };

    let div_rate = if estimate.divine_ex_rate.is_finite() && estimate.divine_ex_rate > 0.0 {
        estimate.divine_ex_rate
    } else {
        active_wealth
            .map(|w| w.divine_ex_rate)
            .filter(|&r| r.is_finite() && r > 0.0)
            .unwrap_or(100.0)
    };
    let thresh_disp = format_price_ex(threshold_ex, div_rate);

    let reason = if should_sell {
        if is_offline {
            let q25_disp = format_price_ex(effective_ex, div_rate);
            if is_manual {
                format!(
                    "Offline estimate Q25 ({q25_disp}) meets manual ≥{thresh_disp} sell threshold"
                )
            } else if wealth_ex > 0.0 {
                format!(
                    "Offline estimate Q25 ({q25_disp}) meets ≥{thresh_disp} {strictness_label} threshold (~{wealth_share_pct:.1}% of gear)"
                )
            } else {
                format!(
                    "Offline estimate Q25 ({q25_disp}) meets ≥{thresh_disp} {strictness_label} threshold"
                )
            }
        } else if is_manual {
            format!("Meets manual ≥{thresh_disp} sell threshold")
        } else if wealth_ex > 0.0 {
            format!(
                "Worth {wealth_share_pct:.1}% of your gear (≥{thresh_disp} {strictness_label} threshold)"
            )
        } else {
            format!("Meets ≥{thresh_disp} {strictness_label} threshold")
        }
    } else if price_only {
        "Price-check only item".to_string()
    } else if !matches!(decision, Some(SlotDecision::Bad | SlotDecision::Unusable)) {
        "Keep/evaluate for build (not a downgrade)".to_string()
    } else if !estimate.ok || estimate.loading {
        "Price estimate unavailable or loading".to_string()
    } else if is_offline {
        let q25_disp = format_price_ex(effective_ex, div_rate);
        format!(
            "Offline estimate Q25 ({q25_disp}) below ≥{thresh_disp} {strictness_label} threshold"
        )
    } else {
        format!("Below ≥{thresh_disp} {strictness_label} threshold")
    };

    SellDecision {
        should_sell,
        threshold_ex,
        item_fair_ex,
        wealth_ex,
        wealth_share_pct,
        strictness_label,
        is_manual,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::economy::UniqueItemEntry;

    const SAMPLE_POB_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="2" weaponSet="1">
    <Item id="1">
      Rarity: RARE
      Morbid Blow
      Warpick
      Unique ID: abc123
      Crafted: true
      Item Level: 29
      Quality: 0
      Implicits: 1
      {tags:critical}{range:0.8}+(5-10)% to Critical Damage Bonus
      {tags:physical_damage}{prefix}{range:0.888889}(40-49)% increased Physical Damage
      {tags:attack}{suffix}+1 to Level of all Melee Skills
      {tags:attribute}{suffix}{range:1}+(13-16) to Strength
      <ModRange id="1" range="0.8"/>
    </Item>
    <Item id="2">
      Rarity: UNIQUE
      Ezomyte Peak &amp; Crown
      Soldier Greathelm
      Armour: 138
      Item Level: 17
      Implicits: 0
      {range:0.5}+(50-80) to maximum Life
    </Item>
    <Item id="3">
      Rarity: RARE
      Armageddon Salvation
      Vagabond Armour
      Armour: 111
      Evasion: 95
      Item Level: 32
      Sockets: S S
      Implicits: 3
      {enchant}{rune}Bonded: +40 to maximum Life
      {enchant}{rune}+10% to Fire Resistance
      {enchant}{rune}+10% to Lightning Resistance
      {prefix}{range:0.052632}+(60-79) to maximum Life
      {suffix}{range:0}+(11-15)% to Fire Resistance
    </Item>
    <Item id="4">
      Rarity: MAGIC
      Simmering Grand Life Flask of the Apprentice
      Item Level: 18
      Implicits: 0
      {prefix}{range:0.5}(20-24)% of Recovery applied Instantly
    </Item>
    <Item id="5">
      Rarity: RARE
      Swap Stick
      Oak Greathammer
      Item Level: 50
      Implicits: 0
      (100-120)% increased Physical Damage
    </Item>
    <ItemSet id="1" title="Old Set">
      <Slot name="Weapon 1" itemId="5"/>
    </ItemSet>
    <ItemSet id="2" title="Active Set">
      <Slot itemId="1" itemPbURL="" name="Weapon 1"/>
      <Slot itemId="5" itemPbURL="" name="Weapon 1 Swap"/>
      <Slot itemId="0" itemPbURL="" name="Weapon 2"/>
      <Slot itemId="2" itemPbURL="" name="Helmet"/>
      <Slot itemId="3" itemPbURL="" name="Body Armour"/>
      <Slot itemId="4" itemPbURL="" name="Flask 1"/>
      <RuneSlot runeName="None" slotName="Helmet Rune #1"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;

    #[test]
    fn strictness_presets_multipliers_labels_and_cycle() {
        assert_eq!(
            SellStrictness::from_config("relaxed", None),
            SellStrictness::Relaxed
        );
        assert_eq!(
            SellStrictness::from_config("balanced", None),
            SellStrictness::Balanced
        );
        assert_eq!(
            SellStrictness::from_config("strict", None),
            SellStrictness::Strict
        );
        assert_eq!(
            SellStrictness::from_config("uber_strict", None),
            SellStrictness::UberStrict
        );
        assert_eq!(
            SellStrictness::from_config("UBER-STRICT", None),
            SellStrictness::UberStrict
        );
        assert_eq!(
            SellStrictness::from_config("unknown", None),
            SellStrictness::Balanced
        );

        assert!((SellStrictness::Relaxed.multiplier() - 0.50).abs() < 1e-9);
        assert!((SellStrictness::Balanced.multiplier() - 1.00).abs() < 1e-9);
        assert!((SellStrictness::Strict.multiplier() - 2.20).abs() < 1e-9);
        assert!((SellStrictness::UberStrict.multiplier() - 5.00).abs() < 1e-9);

        // Custom clamping 0.15..=20.0
        assert!(
            (SellStrictness::from_config("custom", Some(0.01)).multiplier() - 0.15).abs() < 1e-9
        );
        assert!(
            (SellStrictness::from_config("custom", Some(99.0)).multiplier() - 20.0).abs() < 1e-9
        );
        assert!(
            (SellStrictness::from_config("balanced", Some(1.75)).multiplier() - 1.75).abs() < 1e-9
        );
        assert_eq!(
            SellStrictness::from_config("custom", Some(1.5)).label(),
            "Custom (1.5×)"
        );

        // 1-click cycle: relaxed -> balanced -> strict -> uber_strict -> relaxed
        assert_eq!(SellStrictness::Relaxed.preset_key(), "relaxed");
        assert_eq!(SellStrictness::Balanced.preset_key(), "balanced");
        assert_eq!(SellStrictness::Strict.preset_key(), "strict");
        assert_eq!(SellStrictness::UberStrict.preset_key(), "uber_strict");
        assert_eq!(SellStrictness::Custom(1.5).preset_key(), "custom");
        assert_eq!(SellStrictness::Relaxed.next_preset(), "balanced");
        assert_eq!(SellStrictness::Balanced.next_preset(), "strict");
        assert_eq!(SellStrictness::Strict.next_preset(), "uber_strict");
        assert_eq!(SellStrictness::UberStrict.next_preset(), "relaxed");
    }

    #[test]
    fn pob_xml_extractor_parses_active_set_entities_and_ranges() {
        let items = extract_equipped_items_from_pob_xml(SAMPLE_POB_XML);
        // Active set 2 has Weapon 1, Helmet, Body Armour (skips Swap, empty Weapon 2, Flask 1, RuneSlot)
        assert_eq!(items.len(), 3);

        assert_eq!(items[0].slot, "Weapon 1");
        assert_eq!(items[0].name, "Morbid Blow");
        assert_eq!(items[0].base, "Warpick");
        assert_eq!(items[0].rarity, "Rare");
        assert_eq!(items[0].item_class, "One Hand Maces");
        assert!(items[0].raw_text.contains("48% increased Physical Damage"));
        assert!(items[0].raw_text.contains("+16 to Strength"));

        assert_eq!(items[1].slot, "Helmet");
        assert_eq!(items[1].name, "Ezomyte Peak & Crown");
        assert_eq!(items[1].rarity, "Unique");
        assert_eq!(items[1].item_class, "Helmets");

        assert_eq!(items[2].slot, "Body Armour");
        assert_eq!(items[2].name, "Armageddon Salvation");
        let chest_feat = ItemFeatures::from_clipboard(&items[2].raw_text);
        assert_eq!(chest_feat.ilvl, 32);
        assert_eq!(chest_feat.sockets, 2);
        assert!((chest_feat.armour - 111.0).abs() < 1e-6);
        assert!((chest_feat.evasion - 95.0).abs() < 1e-6);
        // Bonded: +40 life and removable `(rune)` resists are skipped; only native explicit mods
        // count in `ItemFeatures` so cheap socketed runes never inflate Trade2 queries or comps.
        // Explicit +(60-79) @ 0.052632 -> +61 life, explicit +11% Fire -> 11% total_ele_res.
        assert!(
            (chest_feat.life - 61.0).abs() < 1e-6,
            "life={}",
            chest_feat.life
        );
        assert!(
            (chest_feat.total_ele_res - 11.0).abs() < 1e-6,
            "ele_res={}",
            chest_feat.total_ele_res
        );
    }

    #[test]
    fn wealth_calibration_curve_hits_all_five_checkpoints_and_all_presets() {
        let checkpoints: &[(f64, f64)] = &[
            (10.0, 2.50),
            (50.0, 7.12),
            (300.0, 22.80),
            (3_000.0, 101.90),
            (30_000.0, 455.06),
        ];

        for &(wealth_ex, expected_balanced) in checkpoints {
            let bal = compute_sell_threshold_ex(
                wealth_ex,
                SellStrictness::Balanced,
                None,
                None,
                None,
                None,
            );
            assert!(
                (bal - expected_balanced).abs() < 0.25,
                "W={wealth_ex}: balanced={bal:.3}, expected={expected_balanced:.2}"
            );

            let rel = compute_sell_threshold_ex(
                wealth_ex,
                SellStrictness::Relaxed,
                None,
                None,
                None,
                None,
            );
            let strc = compute_sell_threshold_ex(
                wealth_ex,
                SellStrictness::Strict,
                None,
                None,
                None,
                None,
            );
            let uber = compute_sell_threshold_ex(
                wealth_ex,
                SellStrictness::UberStrict,
                None,
                None,
                None,
                None,
            );
            assert!((rel - bal * 0.50).abs() < 1e-6);
            assert!((strc - bal * 2.20).abs() < 1e-6);
            assert!((uber - bal * 5.00).abs() < 1e-6);
        }
    }

    #[test]
    fn bounds_manual_override_tts_and_no_artificial_hard_cap() {
        // No artificial hard cap when max_sell_ex == None (even at 500,000 Ex Pinnacle UberStrict!)
        let uncapped = compute_sell_threshold_ex(
            500_000.0,
            SellStrictness::UberStrict,
            None,
            None,
            None,
            None,
        );
        assert!(
            uncapped > 10_000.0,
            "expected uncapped > 10k Ex, got {uncapped}"
        );

        // Floor bound (min_sell_ex)
        let floored =
            compute_sell_threshold_ex(10.0, SellStrictness::Balanced, Some(15.0), None, None, None);
        assert!((floored - 15.0).abs() < 1e-9);

        // Cap bound (max_sell_ex)
        let capped = compute_sell_threshold_ex(
            30_000.0,
            SellStrictness::UberStrict,
            None,
            Some(250.0),
            None,
            None,
        );
        assert!((capped - 250.0).abs() < 1e-9);

        // Inverted bounds (min > max) are swapped safely
        let swapped = compute_sell_threshold_ex(
            30_000.0,
            SellStrictness::Balanced,
            Some(150.0),
            Some(40.0),
            None,
            None,
        );
        assert!((swapped - 150.0).abs() < 1e-9);

        // Manual fixed override bypasses wealth, strictness, bounds, and TTS
        let manual = compute_sell_threshold_ex(
            30_000.0,
            SellStrictness::UberStrict,
            Some(10.0),
            Some(20.0),
            Some(77.0),
            Some(96.0),
        );
        assert!((manual - 77.0).abs() < 1e-9);

        // TTS liquidity adjustment: <= 2h gets 0.85x, >= 72h gets 1.25x
        let base =
            compute_sell_threshold_ex(300.0, SellStrictness::Balanced, None, None, None, None);
        let fast =
            compute_sell_threshold_ex(300.0, SellStrictness::Balanced, None, None, None, Some(1.5));
        let neutral = compute_sell_threshold_ex(
            300.0,
            SellStrictness::Balanced,
            None,
            None,
            None,
            Some(12.0),
        );
        let slow = compute_sell_threshold_ex(
            300.0,
            SellStrictness::Balanced,
            None,
            None,
            None,
            Some(96.0),
        );
        assert!((fast - base * 0.85).abs() < 1e-6);
        assert!((neutral - base).abs() < 1e-6);
        assert!((slow - base * 1.25).abs() < 1e-6);
    }

    #[test]
    fn rare_gear_prior_scales_from_campaign_to_t10_to_endgame() {
        let campaign_rare = EquippedSlotItem {
            slot: "Boots".into(),
            name: "Rust Tread".into(),
            base: "Bronze Greaves".into(),
            rarity: "Rare".into(),
            item_class: "Boots".into(),
            raw_text: "Item Class: Boots\nRarity: Rare\nRust Tread\nBronze Greaves\n--------\nArmour: 48\n--------\nItem Level: 22\n--------\n10% increased Movement Speed\n+28 to maximum Life\n+14% to Fire Resistance\n".into(),
        };
        let t10_rare = EquippedSlotItem {
            slot: "Boots".into(),
            name: "Gale Stride".into(),
            base: "Expert Silk Slippers".into(),
            rarity: "Rare".into(),
            item_class: "Boots".into(),
            raw_text: "Item Class: Boots\nRarity: Rare\nGale Stride\nExpert Silk Slippers\n--------\nEnergy Shield: 120\n--------\nItem Level: 75\n--------\n25% increased Movement Speed\n+85 to maximum Life\n+35% to Fire Resistance\n+32% to Cold Resistance\n+16% to Chaos Resistance\n".into(),
        };
        let endgame_rare = EquippedSlotItem {
            slot: "Boots".into(),
            name: "Mirror Stride".into(),
            base: "Expert Silk Slippers".into(),
            rarity: "Rare".into(),
            item_class: "Boots".into(),
            raw_text: "Item Class: Boots\nRarity: Rare\nMirror Stride\nExpert Silk Slippers\n--------\nEnergy Shield: 260\n--------\nItem Level: 82\nSockets: S S\n--------\n35% increased Movement Speed\n+125 to maximum Life\n+42% to Fire Resistance\n+42% to Cold Resistance\n+26% to Chaos Resistance\n".into(),
        };

        let w_camp = estimate_character_wealth(&[campaign_rare], None, 100.0);
        let w_t10 = estimate_character_wealth(&[t10_rare], None, 100.0);
        let w_end = estimate_character_wealth(&[endgame_rare], None, 100.0);

        let camp_ex = w_camp.slot_estimates[0].2;
        let t10_ex = w_t10.slot_estimates[0].2;
        let end_ex = w_end.slot_estimates[0].2;

        assert!(
            (0.4..=3.5).contains(&camp_ex),
            "campaign rare={camp_ex:.2} Ex"
        );
        assert!((15.0..=65.0).contains(&t10_ex), "t10 rare={t10_ex:.2} Ex");
        assert!(
            (100.0..=1_600.0).contains(&end_ex),
            "endgame rare={end_ex:.2} Ex"
        );
        assert!(camp_ex < t10_ex && t10_ex < end_ex);
    }

    #[test]
    fn unique_lookup_and_robust_effective_wealth_resist_single_slot_outlier() {
        let mut eco = EconomySnapshot {
            divine_ex_rate: 100.0,
            ..Default::default()
        };
        eco.uniques.insert(
            "astramentis".to_string(),
            vec![UniqueItemEntry {
                name: "Astramentis".to_string(),
                base_type: "Stellar Amulet".to_string(),
                price_ex: 5_000.0,
                trend_7d_pct: None,
                quantity: 50,
                image_url: None,
            }],
        );

        // 9 modest ~2 Ex slots + 1 lucky 5,000 Ex Unique -> effective_wealth is pulled down by 30% median blend
        let mut items = Vec::new();
        for slot in [
            "Weapon 1",
            "Weapon 2",
            "Helmet",
            "Body Armour",
            "Gloves",
            "Boots",
            "Ring 1",
            "Ring 2",
            "Belt",
        ] {
            items.push(EquippedSlotItem {
                slot: slot.into(),
                name: format!("Campaign {slot}"),
                base: "Ruby Ring".into(),
                rarity: "Rare".into(),
                item_class: "Rings".into(),
                raw_text: "Item Class: Rings\nRarity: Rare\nTest\nRuby Ring\n--------\nItem Level: 25\n--------\n+40 to maximum Life\n+25% to Fire Resistance\n".into(),
            });
        }
        items.push(EquippedSlotItem {
            slot: "Amulet".into(),
            name: "Astramentis".into(),
            base: "Stellar Amulet".into(),
            rarity: "Unique".into(),
            item_class: "Amulets".into(),
            raw_text: "Item Class: Amulets\nRarity: Unique\nAstramentis\nStellar Amulet\n".into(),
        });

        let w = estimate_character_wealth(&items, Some(&eco), 100.0);
        assert_eq!(w.valued_slots, 10);
        assert!((w.unique_gear_ex - 5_000.0).abs() < 1e-6);
        assert!(w.median_slot_ex < 5.0);
        assert!(w.effective_wealth_ex < w.total_gear_ex * 0.75);
    }

    #[test]
    fn evaluate_sell_decision_triggers_only_on_valuable_downgrades() {
        let wealth = CharacterWealth {
            total_gear_ex: 10.0,
            median_slot_ex: 1.0,
            effective_wealth_ex: 10.0,
            valued_slots: 10,
            divine_ex_rate: 100.0,
            stage_label: "Campaign".into(),
            ..Default::default()
        };
        let cfg = PriceConfig::default(); // balanced -> 2.5 Ex at W=10 Ex
        let est = PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 4.0,
            divine_ex_rate: 100.0,
            ..Default::default()
        };

        let sd_bad = evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &est,
            Some(&wealth),
            &cfg,
            None,
        );
        assert!(sd_bad.should_sell);
        assert!((sd_bad.threshold_ex - 2.5).abs() < 1e-6);
        assert!((sd_bad.wealth_share_pct - 40.0).abs() < 1e-6);

        let sd_unusable = evaluate_sell_decision(
            false,
            Some(SlotDecision::Unusable),
            &est,
            Some(&wealth),
            &cfg,
            None,
        );
        assert!(sd_unusable.should_sell);

        let sd_good = evaluate_sell_decision(
            false,
            Some(SlotDecision::Good),
            &est,
            Some(&wealth),
            &cfg,
            None,
        );
        assert!(!sd_good.should_sell);

        let sd_price_only = evaluate_sell_decision(
            true,
            Some(SlotDecision::Bad),
            &est,
            Some(&wealth),
            &cfg,
            None,
        );
        assert!(!sd_price_only.should_sell);

        // Strict preset (2.2x -> 5.5 Ex) suppresses a 4 Ex downgrade
        let strict_cfg = PriceConfig {
            sell_strictness: "strict".to_string(),
            ..Default::default()
        };
        let sd_strict = evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &est,
            Some(&wealth),
            &strict_cfg,
            None,
        );
        assert!(!sd_strict.should_sell);
        assert!((sd_strict.threshold_ex - 5.5).abs() < 1e-6);
    }

    const STATIC_CAMPAIGN_10_SLOT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="1">
    <Item id="1">
      Rarity: RARE
      Iron Smash
      Warpick
      Item Level: 24
      Implicits: 0
      (35-45)% increased Physical Damage
      +12 to Strength
    </Item>
    <Item id="2">
      Rarity: RARE
      Stone Ward
      Tower Shield
      Armour: 140
      Block: 25
      Item Level: 24
      Implicits: 0
      +35 to maximum Life
      +15% to Fire Resistance
    </Item>
    <Item id="3">
      Rarity: RARE
      Dusk Crown
      Soldier Greathelm
      Armour: 92
      EnergyShield: 42
      Item Level: 23
      Implicits: 0
      +32 to maximum Life
      +14% to Cold Resistance
    </Item>
    <Item id="4">
      Rarity: RARE
      Forge Coat
      Vagabond Armour
      Armour: 120
      Evasion: 90
      Item Level: 25
      Sockets: S
      Implicits: 0
      +55 to maximum Life
      +18% to Fire Resistance
    </Item>
    <Item id="5">
      Rarity: RARE
      Grip Mitts
      Suede Bracers
      Evasion: 45
      Item Level: 22
      Implicits: 0
      +22 to maximum Life
      +12% to Lightning Resistance
    </Item>
    <Item id="6">
      Rarity: RARE
      Rust Tread
      Bronze Greaves
      Armour: 48
      Item Level: 22
      Implicits: 0
      10% increased Movement Speed
      +28 to maximum Life
      +14% to Fire Resistance
    </Item>
    <Item id="7">
      Rarity: RARE
      Amber Charm
      Amber Amulet
      Item Level: 24
      Implicits: 1
      +14 to Strength
      +30 to maximum Life
      +12% to Cold Resistance
    </Item>
    <Item id="8">
      Rarity: RARE
      Ember Band
      Ruby Ring
      Item Level: 23
      Implicits: 1
      +18% to Fire Resistance
      +26 to maximum Life
    </Item>
    <Item id="9">
      Rarity: RARE
      Frost Band
      Sapphire Ring
      Item Level: 23
      Implicits: 1
      +18% to Cold Resistance
      +24 to maximum Life
    </Item>
    <Item id="10">
      Rarity: RARE
      Stout Sash
      Rawhide Belt
      Item Level: 24
      Implicits: 1
      +20 to maximum Life
      +35 to maximum Life
      +15% to Lightning Resistance
    </Item>
    <ItemSet id="1" title="Default">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 2" itemId="2"/>
      <Slot name="Helmet" itemId="3"/>
      <Slot name="Body Armour" itemId="4"/>
      <Slot name="Gloves" itemId="5"/>
      <Slot name="Boots" itemId="6"/>
      <Slot name="Amulet" itemId="7"/>
      <Slot name="Ring 1" itemId="8"/>
      <Slot name="Ring 2" itemId="9"/>
      <Slot name="Belt" itemId="10"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;

    #[test]
    fn static_campaign_10_slot_pob_xml_parses_and_estimates_campaign_wealth() {
        let items = extract_equipped_items_from_pob_xml(STATIC_CAMPAIGN_10_SLOT_XML);
        assert_eq!(items.len(), 10, "fixture has 10 active equipped slots");

        // Verify PoB `EnergyShield:` (no space) was normalized into `Energy Shield:`
        let helm = items.iter().find(|i| i.slot == "Helmet").expect("helmet");
        let helm_feat = ItemFeatures::from_clipboard(&helm.raw_text);
        assert!((helm_feat.es - 42.0).abs() < 1e-6, "es={}", helm_feat.es);

        let wealth = estimate_character_wealth(&items, None, 100.0);
        assert_eq!(wealth.valued_slots, 10);
        assert_eq!(wealth.stage_label, "Campaign");
        assert!(
            (4.0..=30.0).contains(&wealth.effective_wealth_ex),
            "unexpected campaign wealth: {:.2} Ex ({:?})",
            wealth.effective_wealth_ex,
            wealth.slot_estimates
        );

        let bal_thresh = compute_sell_threshold_ex(
            wealth.effective_wealth_ex,
            SellStrictness::Balanced,
            None,
            None,
            None,
            None,
        );
        assert!(
            (1.5..=6.0).contains(&bal_thresh),
            "unexpected campaign Balanced SELL threshold: {bal_thresh:.2} Ex"
        );
    }

    #[test]
    fn parse_xml_attr_terminates_on_malformed_gt_and_tokens() {
        assert_eq!(parse_xml_attr(r#"foo> bar="1""#, "bar"), None);
        assert_eq!(
            parse_xml_attr(r#"id="7" > trailing"#, "id").as_deref(),
            Some("7")
        );
        assert_eq!(parse_xml_attr("=== > ???", "id"), None);
        assert_eq!(parse_xml_attr("foo bar baz", "id"), None);
    }

    #[test]
    fn infer_item_class_prioritizes_weapons_over_shield_keywords() {
        assert_eq!(
            infer_item_class("Weapon 1", "Aegis Quarterstaff", false),
            "Quarterstaves"
        );
        assert_eq!(
            infer_item_class("Weapon 1", "Bulwark Mace", false),
            "One Hand Maces"
        );
        assert_eq!(
            infer_item_class("Weapon 2", "Omen Crest Shield", true),
            "Shields"
        );
        assert_eq!(
            infer_item_class("Weapon 2", "Vaal Buckler", true),
            "Bucklers"
        );
    }

    #[test]
    fn wealth_stage_label_reaches_early_maps_across_all_divine_rates_and_handles_nan() {
        assert_eq!(wealth_stage_label(f64::NAN, 100.0), "Campaign");
        assert_eq!(wealth_stage_label(-5.0, 100.0), "Campaign");
        for div_rate in [20.0, 30.0, 100.0, 300.0, 600.0] {
            let scale = (div_rate / 100.0_f64).clamp(0.25, 10.0).powf(0.45);
            assert_eq!(wealth_stage_label(15.0 * scale, div_rate), "Campaign");
            assert_eq!(
                wealth_stage_label(75.0 * scale, div_rate),
                "Early Maps",
                "Early Maps unreachable at div_rate={div_rate}"
            );
            assert_eq!(wealth_stage_label(400.0 * scale, div_rate), "Mid Maps");
            assert_eq!(wealth_stage_label(3_000.0 * scale, div_rate), "Endgame");
            assert_eq!(wealth_stage_label(15_000.0 * scale, div_rate), "Pinnacle");
        }
    }

    #[test]
    fn pob_xml_extractor_supports_ring_3_and_active_weapon_sets_2_and_3() {
        let xml_ws2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
      Rarity: RARE
      Set One Mace
      Warpick
      Item Level: 75
      Implicits: 0
      80% increased Physical Damage
    </Item>
    <Item id="2">
      Rarity: RARE
      Set Two Bow
      Dualstring Bow
      Item Level: 80
      Implicits: 0
      120% increased Physical Damage
    </Item>
    <Item id="3">
      Rarity: RARE
      Set Two Offhand
      Unknown Bastion
      Armour: 320
      Block: 28
      Item Level: 80
      Implicits: 0
      +75 to maximum Life
    </Item>
    <Item id="4">
      Rarity: RARE
      Ritualist Third Band
      Breach Ring
      Item Level: 82
      Implicits: 0
      +85 to maximum Life
      +35% to Fire Resistance
    </Item>
    <Item id="5">
      Rarity: RARE
      Set Three Staff
      Gothic Quarterstaff
      Item Level: 82
      Implicits: 0
      140% increased Physical Damage
    </Item>
    <ItemSet id="1" title="Weapon Set 2" weaponSet="2">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
      <Slot name="Weapon 2 Swap" itemId="3"/>
      <Slot name="Weapon 1 Set 3" itemId="5"/>
      <Slot name="Ring 3" itemId="4"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;

        let items = extract_equipped_items_from_pob_xml(xml_ws2);
        assert_eq!(
            items.len(),
            3,
            "expected Weapon 1 Swap + Weapon 2 Swap + Ring 3"
        );
        assert!(
            items
                .iter()
                .all(|i| i.slot != "Weapon 1" && i.slot != "Weapon 1 Set 3")
        );

        let w1 = items
            .iter()
            .find(|i| i.slot == "Weapon 1 Swap")
            .expect("Weapon 1 Swap");
        assert_eq!(w1.name, "Set Two Bow");
        assert_eq!(w1.item_class, "Bows");

        let w2 = items
            .iter()
            .find(|i| i.slot == "Weapon 2 Swap")
            .expect("Weapon 2 Swap");
        assert_eq!(w2.name, "Set Two Offhand");
        assert_eq!(w2.item_class, "Shields");

        let r3 = items.iter().find(|i| i.slot == "Ring 3").expect("Ring 3");
        assert_eq!(r3.name, "Ritualist Third Band");
        assert_eq!(r3.item_class, "Rings");

        // Weapon Set 3 in <ItemSet weaponSet="3"> picks Weapon 1 Set 3 and ignores Set 1 / Swap
        let xml_ws3 = xml_ws2.replace(r#"weaponSet="2""#, r#"weaponSet="3""#);
        let items3 = extract_equipped_items_from_pob_xml(&xml_ws3);
        assert_eq!(items3.len(), 2, "expected Weapon 1 Set 3 + Ring 3");
        assert!(
            items3
                .iter()
                .any(|i| i.slot == "Weapon 1 Set 3" && i.name == "Set Three Staff")
        );
        assert!(items3.iter().any(|i| i.slot == "Ring 3"));
    }

    #[test]
    fn parse_active_weapon_set_respects_explicit_false_over_items_parent() {
        assert_eq!(
            parse_active_weapon_set(
                Some(r#"id="1" useSecondWeaponSet="false""#),
                r#"activeItemSet="1" useSecondWeaponSet="true""#
            ),
            1,
            "explicit useSecondWeaponSet=\"false\" on active ItemSet must NOT fall through to Items"
        );
        assert_eq!(
            parse_active_weapon_set(
                Some(r#"id="1" useSecondWeaponSet="FALSE""#),
                r#"activeItemSet="1" weaponSet="2""#
            ),
            1
        );
        assert_eq!(
            parse_active_weapon_set(
                Some(r#"id="1""#),
                r#"activeItemSet="1" useSecondWeaponSet="true""#
            ),
            2,
            "absent attribute on ItemSet still inherits from Items"
        );

        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="1" useSecondWeaponSet="true">
    <Item id="1">
      Rarity: RARE
      Primary Mace
      Warpick
      Item Level: 75
      Implicits: 0
      80% increased Physical Damage
    </Item>
    <Item id="2">
      Rarity: RARE
      Swap Bow
      Dualstring Bow
      Item Level: 80
      Implicits: 0
      120% increased Physical Damage
    </Item>
    <ItemSet id="1" title="Primary" useSecondWeaponSet="false">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
        let items = extract_equipped_items_from_pob_xml(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slot, "Weapon 1");
        assert_eq!(items[0].name, "Primary Mace");
    }

    #[test]
    fn pob_xml_extractor_preserves_mirrored_and_sanctified_for_uncraftable_features() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="1">
    <Item id="1">
      Rarity: RARE
      Mirror Stride
      Expert Silk Slippers
      Energy Shield: 180
      Item Level: 82
      Implicits: 0
      35% increased Movement Speed
      +95 to maximum Life
      Mirrored
    </Item>
    <Item id="2">
      Rarity: RARE
      Sacred Crown
      Soldier Greathelm
      Armour: 420
      Item Level: 82
      Implicits: 0
      +110 to maximum Life
      +40% to Fire Resistance
      Sanctified
    </Item>
    <ItemSet id="1" title="Default">
      <Slot name="Boots" itemId="1"/>
      <Slot name="Helmet" itemId="2"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;

        let items = extract_equipped_items_from_pob_xml(xml);
        assert_eq!(items.len(), 2);

        let boots = items.iter().find(|i| i.slot == "Boots").expect("Boots");
        assert!(
            boots.raw_text.contains("\n--------\nMirrored"),
            "Mirrored must be preserved in reconstructed clipboard text: {}",
            boots.raw_text
        );
        let b_feat = ItemFeatures::from_clipboard(&boots.raw_text);
        assert!(b_feat.mirrored);
        assert!(!b_feat.corrupted);
        assert!(b_feat.is_uncraftable());

        let helm = items.iter().find(|i| i.slot == "Helmet").expect("Helmet");
        assert!(
            helm.raw_text.contains("\n--------\nSanctified"),
            "Sanctified must be preserved in reconstructed clipboard text: {}",
            helm.raw_text
        );
        let h_feat = ItemFeatures::from_clipboard(&helm.raw_text);
        assert!(h_feat.sanctified);
        assert!(!h_feat.corrupted);
        assert!(h_feat.is_uncraftable());
    }

    #[test]
    fn pob_xml_matches_block_chance_case_insensitively_and_handles_relic_rarity() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="1">
    <Item id="1">
      Rarity: RARE
      Aegis Bulwark
      Expert Stone Tower Shield
      Armour: 480
      Block Chance: 27%
      Item Level: 81
      Implicits: 0
      +90 to maximum Life
    </Item>
    <Item id="2">
      Rarity: RELIC
      Headhunter
      Heavy Belt
      Item Level: 82
      Implicits: 0
      +45 to Strength
    </Item>
    <ItemSet id="1" title="Default">
      <Slot name="Weapon 2" itemId="1"/>
      <Slot name="Belt" itemId="2"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
        let items = extract_equipped_items_from_pob_xml(xml);
        assert_eq!(items.len(), 2);

        let shield = items.iter().find(|i| i.slot == "Weapon 2").expect("Shield");
        assert!(
            shield.raw_text.contains("Chance to Block: 27%"),
            "Block Chance: must be matched case-insensitively: {}",
            shield.raw_text
        );
        let s_feat = ItemFeatures::from_clipboard(&shield.raw_text);
        assert!((s_feat.block - 27.0).abs() < 1e-6);

        let belt = items.iter().find(|i| i.slot == "Belt").expect("Belt");
        assert_eq!(belt.rarity, "Unique");

        // Direct `EquippedSlotItem` with `rarity: "Relic"` also routes to unique wealth valuation.
        let mut eco = EconomySnapshot::default();
        eco.uniques.insert(
            "headhunter".to_string(),
            vec![crate::economy::UniqueItemEntry {
                name: "Headhunter".to_string(),
                base_type: "Heavy Belt".to_string(),
                price_ex: 10000.0,
                trend_7d_pct: None,
                quantity: 50,
                image_url: None,
            }],
        );
        let direct_relic = EquippedSlotItem {
            slot: "Belt".to_string(),
            name: "Headhunter".to_string(),
            base: "Heavy Belt".to_string(),
            rarity: "Relic".to_string(),
            item_class: "Belts".to_string(),
            raw_text: "Item Class: Belts\nRarity: Relic\nHeadhunter\nHeavy Belt\n".to_string(),
        };
        let w = estimate_character_wealth(&[direct_relic], Some(&eco), 100.0);
        assert!((w.unique_gear_ex - 10000.0).abs() < 1e-6);
        assert_eq!(w.rare_gear_ex, 0.0);
    }

    #[test]
    fn evaluate_sell_decision_offline_q25_matches_ui_sell_callout_parity() {
        let offline_est = PriceEstimate {
            ok: true,
            loading: false,
            source: PriceSource::OfflineModel,
            divine_ex_rate: 100.0,
            quick_sell_ex: 80.0,
            fair_ex: 140.0,
            patient_ex: 240.0,
            ..Default::default()
        };

        // Threshold 30 Ex: Q25=80 >= 30 -> should_sell = true, reason mentions offline Q25
        let cfg_30 = PriceConfig {
            fixed_sell_threshold_ex: Some(30.0),
            ..Default::default()
        };
        let sd_pass = evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &offline_est,
            None,
            &cfg_30,
            None,
        );
        assert!(sd_pass.should_sell);
        assert!(
            sd_pass.reason.contains("Offline estimate Q25"),
            "unexpected offline pass reason: {}",
            sd_pass.reason
        );
        assert_eq!(
            sd_pass.should_sell,
            is_sell_callout_threshold(
                false,
                Some(SlotDecision::Bad),
                &offline_est,
                sd_pass.threshold_ex
            )
        );

        // Threshold 100 Ex: fair=140 >= 100, BUT conservative Q25=80 < 100 -> should_sell = false!
        let cfg_100 = PriceConfig {
            fixed_sell_threshold_ex: Some(100.0),
            ..Default::default()
        };
        let sd_fail = evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &offline_est,
            None,
            &cfg_100,
            None,
        );
        assert!(
            !sd_fail.should_sell,
            "offline model must gate SELL! on Q25 (80 < 100), not fair (140)"
        );
        assert!(
            sd_fail.reason.contains("Offline estimate Q25") && sd_fail.reason.contains("below"),
            "unexpected offline fail reason: {}",
            sd_fail.reason
        );
        assert_eq!(
            sd_fail.should_sell,
            is_sell_callout_threshold(
                false,
                Some(SlotDecision::Bad),
                &offline_est,
                sd_fail.threshold_ex
            )
        );

        // Same item priced by live Trade2 comps uses fair_ex (140 >= 100) -> should_sell = true!
        let mut live_est = offline_est.clone();
        live_est.source = PriceSource::Trade2Comps;
        let sd_live = evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &live_est,
            None,
            &cfg_100,
            None,
        );
        assert!(sd_live.should_sell);
        assert_eq!(
            sd_live.should_sell,
            is_sell_callout_threshold(
                false,
                Some(SlotDecision::Bad),
                &live_est,
                sd_live.threshold_ex
            )
        );

        // Exhaustive parity matrix locking evaluate_sell_decision == is_sell_callout_threshold
        let wealth = CharacterWealth {
            total_gear_ex: 3_000.0,
            median_slot_ex: 300.0,
            effective_wealth_ex: 3_000.0,
            valued_slots: 10,
            divine_ex_rate: 100.0,
            stage_label: "Endgame".to_string(),
            ..Default::default()
        };
        let cfg_bal = PriceConfig::default();
        for &price_only in &[false, true] {
            for &decision in &[
                Some(SlotDecision::Bad),
                Some(SlotDecision::Unusable),
                Some(SlotDecision::Good),
                Some(SlotDecision::Analyze),
                None,
            ] {
                for &source in &[
                    PriceSource::OfflineModel,
                    PriceSource::Trade2Comps,
                    PriceSource::Poe2Scout,
                ] {
                    for &loading in &[false, true] {
                        for &ok in &[true, false] {
                            for &(q25, fair) in &[
                                (20.0, 60.0),
                                (80.0, 140.0),
                                (150.0, 220.0),
                                (0.0, 120.0),
                                (f64::NAN, 120.0),
                            ] {
                                let est = PriceEstimate {
                                    ok,
                                    loading,
                                    source,
                                    divine_ex_rate: 100.0,
                                    quick_sell_ex: q25,
                                    fair_ex: fair,
                                    patient_ex: fair * 1.4,
                                    ..Default::default()
                                };
                                let sd = evaluate_sell_decision(
                                    price_only,
                                    decision,
                                    &est,
                                    Some(&wealth),
                                    &cfg_bal,
                                    None,
                                );
                                let ui_sell = is_sell_callout_threshold(
                                    price_only,
                                    decision,
                                    &est,
                                    sd.threshold_ex,
                                );
                                assert_eq!(
                                    sd.should_sell, ui_sell,
                                    "parity mismatch: price_only={price_only}, dec={decision:?}, src={source}, loading={loading}, ok={ok}, q25={q25}, fair={fair}, thresh={}",
                                    sd.threshold_ex
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn r05_08_12_leading_item_class_and_talisman_2h_dps() {
        // R05-08: PoB item block with leading BOM + `Item Class:` parses rarity, name, and base
        let pob_block =
            "\u{feff}Item Class: Belts\nRarity: UNIQUE\nHeadhunter\nHeavy Belt\nItem Level: 82\n";
        let parsed =
            parse_pob_item_block("Belt", pob_block).expect("must parse block with Item Class");
        assert_eq!(parsed.rarity, "Unique");
        assert_eq!(parsed.name, "Headhunter");
        assert_eq!(parsed.base, "Heavy Belt");

        // R05-12: `weapon.talisman` uses 2H DPS scaling (same as weapon.warstaff, > 1H weapon.claw)
        let mod_text = "120% increased Physical Damage\nAdds 20 to 40 Physical Damage\n15% increased Attack Speed\n";
        let (tal_pdps, _) = synthesize_pob_weapon_dps(mod_text, "weapon.talisman", 80);
        let (qs_pdps, _) = synthesize_pob_weapon_dps(mod_text, "weapon.warstaff", 80);
        let (claw_pdps, _) = synthesize_pob_weapon_dps(mod_text, "weapon.claw", 80);
        assert!(
            (tal_pdps - qs_pdps).abs() < 1e-6 && tal_pdps > claw_pdps * 1.25,
            "talisman must use 2H DPS scaling: talisman={tal_pdps:.1} qs={qs_pdps:.1} claw={claw_pdps:.1}"
        );
    }
}
