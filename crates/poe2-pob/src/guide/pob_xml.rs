use super::affix_humanize::{
    humanize_pob_mod_lower_stack, infer_stage_level_range, merge_ring_affixes,
    normalize_pob_slot_str, push_unique_affix,
};
use super::{
    HttpClientError, ParsedGuide, ParsedGuideSkillGroup, ParsedGuideStage, guide_has_content,
};
use poe2_core::text::{contains_ascii_ci, lowercase_into, strip_ascii_prefix_ci};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;

fn xml_unescape_cow<'a>(s: &'a str) -> Cow<'a, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&#39;") {
            out.push('\'');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&#x27;") {
            out.push('\'');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Parses an XML attribute from an opening tag header with strict attribute-name boundaries
/// (so `id=` never matches `guid=`, and quoted values are skipped cleanly) and XML-unescapes it,
/// borrowing zero-copy when no XML `&` entities are present.
fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<Cow<'a, str>> {
    let bytes = tag.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let prev_i = i;
        while i < len
            && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/' || bytes[i] == b'<')
        {
            i += 1;
        }
        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        let name = &tag[name_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                if i < len {
                    let val = &tag[val_start..i];
                    i += 1;
                    if name == attr {
                        return Some(xml_unescape_cow(val));
                    }
                }
            }
        } else if i < len && bytes[i] == b'>' {
            i += 1;
        }
        if i == prev_i {
            i += 1;
        }
    }
    None
}

#[inline]
fn fast_is_property_line(trimmed: &str) -> bool {
    let Some(&b0) = trimmed.as_bytes().first() else {
        return true;
    };
    if (b0 == b'+' || b0.is_ascii_digit()) && !trimmed.ends_with(':') {
        return false;
    }
    if b0 == b'-' && !trimmed.starts_with("---") && !trimmed.contains(':') {
        return false;
    }
    // Zero-alloc fast checks for the most common PoB XML item property lines
    const PROP_PREFIXES: &[&str] = &[
        "Armour:",
        "Evasion",
        "Energy Shield:",
        "EnergyShield:",
        "Chance to Block:",
        "Block Chance:",
        "Block:",
        "Item Level:",
        "Quality:",
        "Sockets:",
        "Spirit:",
        "Physical Damage:",
        "Elemental Damage:",
        "Attacks per Second:",
        "Critical Hit Chance:",
        "Requirements:",
        "Requires ",
        "Rune:",
        "Charm Slots:",
        "ArmourData:",
        "Radius:",
        "Limited to:",
        "Note:",
    ];
    if PROP_PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
        return true;
    }
    poe2_core::affix::is_property_line(trimmed)
}

#[inline]
fn is_pob_xml_meta_line(line: &str) -> bool {
    if !line.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "prefix:",
        "suffix:",
        "variant:",
        "selected variant:",
        "selected alt variant",
        "has alt variant:",
        "alt variant",
        "league:",
        "source:",
        "armourbasepercentile:",
        "evasionbasepercentile:",
        "energyshieldbasepercentile:",
        "wardbasepercentile:",
        "catalystquality:",
        "crafted:",
        "unique id:",
        "levelreq:",
        "implicits:",
    ];
    if PREFIXES.iter().any(|p| strip_ascii_prefix_ci(line, p).is_some()) {
        return true;
    }
    line.eq_ignore_ascii_case("fractured item")
        || line.eq_ignore_ascii_case("synthesised item")
        || line.eq_ignore_ascii_case("shaper item")
        || line.eq_ignore_ascii_case("elder item")
}

fn looks_like_item_mod_line(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('+')
        || t.starts_with('-')
        || t.starts_with('{')
        || t.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
        || t.contains('%')
}

fn parse_active_weapon_set(item_set_hdr: Option<&str>, items_hdr: &str) -> u8 {
    let from_hdr = |hdr: &str| -> Option<u8> {
        if let Some(ws) = extract_xml_attr(hdr, "weaponSet") {
            match ws.trim() {
                "2" => return Some(2),
                "3" => return Some(3),
                "1" => return Some(1),
                _ => {}
            }
        }
        if let Some(use_second) = extract_xml_attr(hdr, "useSecondWeaponSet") {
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
    item_set_hdr
        .and_then(from_hdr)
        .or_else(|| from_hdr(items_hdr))
        .unwrap_or(1)
}

fn pob_xml_property_tag(line: &str) -> Option<&'static str> {
    let (key, val) = line.split_once(':')?;
    let v = val.trim_start();
    let num_len = v
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    let num = v[..num_len].parse::<f64>().unwrap_or(0.0);
    if num <= 0.0 {
        return None;
    }
    let k = key.trim();
    if k.eq_ignore_ascii_case("armour") {
        Some("Armour")
    } else if k.eq_ignore_ascii_case("evasion") || k.eq_ignore_ascii_case("evasion rating") {
        Some("Evasion")
    } else if k.eq_ignore_ascii_case("energy shield") || k.eq_ignore_ascii_case("energyshield") {
        Some("Energy Shield")
    } else if k.eq_ignore_ascii_case("chance to block")
        || k.eq_ignore_ascii_case("block chance")
        || k.eq_ignore_ascii_case("block")
    {
        Some("Block Chance")
    } else if k.eq_ignore_ascii_case("spirit") {
        Some("Spirit")
    } else {
        None
    }
}

pub(super) struct PobItemSetParsed {
    title: String,
    pub(super) slot_affixes: HashMap<String, Vec<String>>,
}

struct PobSkillSetParsed {
    title: String,
    skill_groups: Vec<ParsedGuideSkillGroup>,
}

fn parse_pob_xml_selected_variants(unescaped: &str) -> (Vec<u32>, bool) {
    let mut selected: Vec<u32> = Vec::new();
    let mut has_variant_decl = false;
    for raw_line in unescaped.lines() {
        let line = raw_line.trim();
        if strip_ascii_prefix_ci(line, "variant:").is_some() {
            has_variant_decl = true;
            continue;
        }
        let val_opt = strip_ascii_prefix_ci(line, "selected variant:")
            .or_else(|| strip_ascii_prefix_ci(line, "alt variant:"))
            .or_else(|| {
                if strip_ascii_prefix_ci(line, "selected alt variant").is_some()
                    || strip_ascii_prefix_ci(line, "alt variant ").is_some()
                {
                    line.split_once(':').map(|(_, v)| v)
                } else {
                    None
                }
            });
        if let Some(v) = val_opt
            && let Ok(n) = v.trim().parse::<u32>()
            && n > 0
            && !selected.contains(&n)
        {
            selected.push(n);
        }
    }
    (selected, has_variant_decl)
}

fn pob_xml_line_matches_variants(line: &str, selected: &[u32], has_variant_decl: bool) -> bool {
    let mut rest = line;
    while rest.starts_with('{') {
        let Some((tag, after)) = rest[1..].split_once('}') else {
            break;
        };
        if let Some(var_list) = strip_ascii_prefix_ci(tag.trim(), "variant:") {
            let mut matched = false;
            for part in var_list.split(',') {
                if let Ok(v) = part.trim().parse::<u32>() {
                    if selected.is_empty() {
                        if !has_variant_decl || v == 1 {
                            matched = true;
                            break;
                        }
                    } else if selected.contains(&v) {
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                return false;
            }
        }
        rest = after.trim_start();
    }
    true
}

pub(super) fn extract_pob_xml_slot_scope_affixes(
    slot_scope: &str,
    items_by_id: &HashMap<Cow<'_, str>, &str>,
    active_weapon_set: u8,
) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let mut ring_lists: Vec<Vec<String>> = Vec::new();
    let mut low_buf = String::with_capacity(96);

    for chunk in slot_scope.split("<Slot ").skip(1) {
        let stag = chunk.split_once('>').map(|(a, _)| a).unwrap_or(chunk);
        let Some(slot_name_cow) = extract_xml_attr(stag, "name") else {
            continue;
        };
        let slot_name = slot_name_cow.as_ref();
        let is_weapon_slot = matches!(
            slot_name,
            "Weapon 1"
                | "Weapon 2"
                | "Weapon 1 Swap"
                | "Weapon 2 Swap"
                | "Weapon 1 Set 3"
                | "Weapon 2 Set 3"
        );
        if is_weapon_slot {
            let active_weapon_match = match active_weapon_set {
                2 => matches!(slot_name, "Weapon 1 Swap" | "Weapon 2 Swap"),
                3 => matches!(slot_name, "Weapon 1 Set 3" | "Weapon 2 Set 3"),
                _ => matches!(slot_name, "Weapon 1" | "Weapon 2"),
            };
            if !active_weapon_match {
                continue;
            }
        } else if slot_name.contains("Flask")
            || slot_name.contains("Charm")
            || slot_name.contains("Swap")
            || slot_name.contains("Set 3")
            || slot_name.contains("Socket")
            || slot_name.starts_with("Jewel")
        {
            continue;
        }
        let Some(item_id) = extract_xml_attr(stag, "itemId") else {
            continue;
        };
        if item_id == "0" || item_id.is_empty() {
            continue;
        }
        let Some(&raw_item) = items_by_id.get(item_id.as_ref()) else {
            continue;
        };

        let norm_slot = normalize_pob_slot_str(slot_name);
        let mut item_affixes: Vec<String> = Vec::new();

        let unescaped = xml_unescape_cow(raw_item);
        let (selected_variants, has_variant_decl) = parse_pob_xml_selected_variants(&unescaped);
        let mut iter = unescaped
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .peekable();
        let mut is_unique = false;
        let mut name_line: Option<&str> = None;
        let mut base_line: Option<&str> = None;

        // Fast-path: 99.9% of PoB XML items start directly with `Rarity:` on the first non-empty line.
        let saw_rarity = iter.peek().is_some_and(|l| l.starts_with("Rarity:"))
            || unescaped.lines().any(|l| l.trim_start().starts_with("Rarity:"));
        if saw_rarity {
            while let Some(line) = iter.next() {
                if let Some(r) = line.strip_prefix("Rarity:") {
                    let r_t = r.trim();
                    let is_u =
                        r_t.eq_ignore_ascii_case("unique") || r_t.eq_ignore_ascii_case("relic");
                    let expected_titles = if is_u || r_t.eq_ignore_ascii_case("rare") {
                        2usize
                    } else {
                        1usize
                    };
                    if is_u && let Some(&next) = iter.peek() {
                        is_unique = true;
                        name_line = Some(next);
                    }
                    for _ in 0..expected_titles {
                        if let Some(&cand) = iter.peek()
                            && !cand.contains(':')
                            && !looks_like_item_mod_line(cand)
                        {
                            base_line = iter.next();
                        } else {
                            break;
                        }
                    }
                    break;
                }
            }
        }
        if is_unique
            && let Some(uname) = name_line
        {
            push_unique_affix(&mut item_affixes, &format!("Unique: {uname}"));
        }
        if let Some(base) = base_line
            && contains_ascii_ci(base, "sceptre")
        {
            push_unique_affix(&mut item_affixes, "Spirit");
        }

        for line in iter {
            if !pob_xml_line_matches_variants(line, &selected_variants, has_variant_decl) {
                continue;
            }
            // Strip leading PoB XML tag prefixes like "{tags:life}{range:0.5}"
            let mut clean = line;
            while clean.starts_with('{') {
                if let Some((_, rest)) = clean.split_once('}') {
                    clean = rest.trim();
                } else {
                    break;
                }
            }
            if clean.is_empty() || clean.starts_with('<') || is_pob_xml_meta_line(clean) {
                continue;
            }
            if let Some(prop_tag) = pob_xml_property_tag(clean) {
                push_unique_affix(&mut item_affixes, prop_tag);
                continue;
            }
            if fast_is_property_line(clean) {
                continue;
            }
            lowercase_into(clean, &mut low_buf);
            if poe2_core::affix::is_downside_mod(&low_buf) {
                continue;
            }
            let (tags, tag_len) = humanize_pob_mod_lower_stack(&low_buf);
            for &human in &tags[..tag_len] {
                push_unique_affix(&mut item_affixes, human);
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
    slot_affixes.shrink_to_fit();
    for v in slot_affixes.values_mut() {
        v.shrink_to_fit();
    }
    slot_affixes
}

pub(super) fn extract_pob_xml_item_sets(xml: &str) -> (Vec<PobItemSetParsed>, usize) {
    let Some((_, items_part)) = xml.split_once("<Items") else {
        return (Vec::new(), 0);
    };
    let items_sec = items_part
        .split_once("</Items>")
        .map(|(a, _)| a)
        .unwrap_or(items_part);
    let items_hdr = items_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
    let active_set_id = extract_xml_attr(items_hdr, "activeItemSet").unwrap_or(Cow::Borrowed("1"));

    let mut items_by_id: HashMap<Cow<'_, str>, &str> = HashMap::with_capacity(24);
    for chunk in items_sec.split("<Item ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let Some(id) = extract_xml_attr(hdr, "id") else {
            continue;
        };
        let body = rest.split_once("</Item>").map(|(a, _)| a).unwrap_or(rest);
        items_by_id.insert(id, body);
    }
    if items_by_id.is_empty() {
        return (Vec::new(), 0);
    }

    let mut sets = Vec::new();
    let mut active_idx: Option<usize> = None;
    for chunk in items_sec.split("<ItemSet ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let body = rest.split_once("</ItemSet>").map(|(a, _)| a).unwrap_or(rest);
        let id = extract_xml_attr(hdr, "id")
            .map(Cow::into_owned)
            .unwrap_or_else(|| (sets.len() + 1).to_string());
        let title = extract_xml_attr(hdr, "title")
            .map(Cow::into_owned)
            .unwrap_or_default();
        let active_ws = parse_active_weapon_set(Some(hdr), items_hdr);
        let slot_affixes = extract_pob_xml_slot_scope_affixes(body, &items_by_id, active_ws);
        if id == active_set_id.as_ref() {
            active_idx = Some(sets.len());
        }
        sets.push(PobItemSetParsed {
            title,
            slot_affixes,
        });
    }

    if sets.is_empty() {
        let active_ws = parse_active_weapon_set(None, items_hdr);
        let slot_affixes = extract_pob_xml_slot_scope_affixes(items_sec, &items_by_id, active_ws);
        sets.push(PobItemSetParsed {
            title: String::new(),
            slot_affixes,
        });
    }
    (sets, active_idx.unwrap_or(0))
}

fn parse_pob_skill_scope(skill_scope: &str) -> Vec<ParsedGuideSkillGroup> {
    let mut skill_groups = Vec::new();
    for chunk in skill_scope.split("<Skill ").skip(1) {
        let Some((skill_tag, rest)) = chunk.split_once('>') else {
            continue;
        };
        if skill_tag.trim_end().ends_with('/') {
            continue;
        }
        // Check enabled="false" ONLY on the opening <Skill ...> tag, not inner <Gem/> elements!
        if extract_xml_attr(skill_tag, "enabled").as_deref() == Some("false") {
            continue;
        }
        let skill_body = rest.split_once("</Skill>").map(|(a, _)| a).unwrap_or(rest);
        let mut active = String::new();
        let mut supports = Vec::new();
        for gem_chunk in skill_body.split("<Gem ").skip(1) {
            let gtag = gem_chunk
                .split_once('>')
                .map(|(a, _)| a)
                .unwrap_or(gem_chunk);
            if extract_xml_attr(gtag, "enabled").as_deref() == Some("false") {
                continue;
            }
            let Some(gname) = extract_xml_attr(gtag, "nameSpec")
                .or_else(|| extract_xml_attr(gtag, "gemId"))
            else {
                continue;
            };
            if gname.is_empty() {
                continue;
            }
            let is_sup = gtag.contains("SupportGem") || gname.ends_with("Support");
            if active.is_empty() && !is_sup {
                active = gname.into_owned();
            } else {
                supports.push(gname.into_owned());
            }
        }
        if !active.is_empty() {
            skill_groups.push(ParsedGuideSkillGroup {
                active_id: active,
                support_ids: supports,
            });
        }
    }
    skill_groups.shrink_to_fit();
    skill_groups
}

fn extract_pob_xml_skill_sets(xml: &str) -> (Vec<PobSkillSetParsed>, usize) {
    let Some((_, skills_part)) = xml.split_once("<Skills") else {
        return (Vec::new(), 0);
    };
    let skills_sec = skills_part
        .split_once("</Skills>")
        .map(|(a, _)| a)
        .unwrap_or(skills_part);
    let skills_hdr = skills_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
    let active_set_id =
        extract_xml_attr(skills_hdr, "activeSkillSet").unwrap_or(Cow::Borrowed("1"));

    let mut sets = Vec::new();
    let mut active_idx: Option<usize> = None;
    for chunk in skills_sec.split("<SkillSet ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let body = rest
            .split_once("</SkillSet>")
            .map(|(a, _)| a)
            .unwrap_or(rest);
        let id = extract_xml_attr(hdr, "id")
            .map(Cow::into_owned)
            .unwrap_or_else(|| (sets.len() + 1).to_string());
        let title = extract_xml_attr(hdr, "title")
            .map(Cow::into_owned)
            .unwrap_or_default();
        let skill_groups = parse_pob_skill_scope(body);
        if id == active_set_id.as_ref() {
            active_idx = Some(sets.len());
        }
        sets.push(PobSkillSetParsed {
            title,
            skill_groups,
        });
    }

    if sets.is_empty() {
        sets.push(PobSkillSetParsed {
            title: String::new(),
            skill_groups: parse_pob_skill_scope(skills_sec),
        });
    }
    (sets, active_idx.unwrap_or(0))
}

fn normalize_stage_match_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Pairs a `<Spec>` stage to its corresponding `<ItemSet>` or `<SkillSet>`:
/// 1. Exact normalized title match
/// 2. Unique substring title match (either direction, min 3 chars)
/// 3. Positional index match when set count aligns with spec count
/// 4. Fallback to the active set index
fn pick_matching_set_index(
    spec_title: &str,
    spec_idx: usize,
    total_specs: usize,
    set_titles: &[&str],
    active_set_idx: usize,
) -> Option<usize> {
    if set_titles.is_empty() {
        return None;
    }
    if set_titles.len() == 1 {
        return Some(0);
    }
    let spec_key = normalize_stage_match_key(spec_title);
    if !spec_key.is_empty() {
        // 1. Exact normalized title match
        if let Some(i) = set_titles
            .iter()
            .position(|t| !t.is_empty() && normalize_stage_match_key(t) == spec_key)
        {
            return Some(i);
        }
        // 2. Unique substring match
        if spec_key.len() >= 3 {
            let sub_matches: Vec<usize> = set_titles
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    let tk = normalize_stage_match_key(t);
                    (tk.len() >= 3 && (tk.contains(&spec_key) || spec_key.contains(&tk)))
                        .then_some(i)
                })
                .collect();
            if sub_matches.len() == 1 {
                return Some(sub_matches[0]);
            }
        }
    }
    // 3. Matching index when counts align
    if set_titles.len() == total_specs && spec_idx < set_titles.len() {
        return Some(spec_idx);
    }
    // 4. Fallback to active set
    Some(active_set_idx.min(set_titles.len() - 1))
}

fn strip_pob_color_codes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'^' && i + 1 < len {
            let next = bytes[i + 1];
            if (next == b'x' || next == b'X')
                && i + 7 < len
                && bytes[i + 2..i + 8].iter().all(u8::is_ascii_hexdigit)
            {
                i += 8;
                continue;
            }
            if next.is_ascii_digit() {
                i += 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_pob_xml_notes(xml: &str) -> Vec<String> {
    let Some((_, after_open)) = xml.split_once("<Notes") else {
        return Vec::new();
    };
    let Some((hdr, rest)) = after_open.split_once('>') else {
        return Vec::new();
    };
    if hdr.trim_end().ends_with('/') {
        return Vec::new();
    }
    let body = rest.split_once("</Notes>").map(|(a, _)| a).unwrap_or(rest);
    let unescaped = xml_unescape_cow(body);
    let mut notes = Vec::new();
    for raw_line in unescaped.lines() {
        let stripped = strip_pob_color_codes(raw_line);
        let trimmed = stripped.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|c| matches!(c, '-' | '=' | '_' | '*' | '~' | ' '))
        {
            continue;
        }
        let concise: String = if trimmed.chars().count() > 180 {
            let mut s: String = trimmed.chars().take(179).collect();
            s.push('…');
            s
        } else {
            trimmed.to_string()
        };
        notes.push(concise);
        if notes.len() >= 20 {
            break;
        }
    }
    notes
}

pub fn parse_pob_xml_guide(
    xml: &str,
    src: &str,
    provider: &str,
) -> Result<ParsedGuide, HttpClientError> {
    let build_hdr = xml
        .split_once("<Build ")
        .and_then(|(_, r)| r.split_once('>'))
        .map(|(h, _)| h)
        .unwrap_or(xml);
    let title = extract_xml_attr(build_hdr, "className")
        .map(|c| {
            let asc = extract_xml_attr(build_hdr, "ascendClassName");
            match asc.as_deref() {
                Some(a) if !a.is_empty() && a != "None" => format!("{c} ({a})"),
                _ => c.into_owned(),
            }
        })
        .unwrap_or_else(|| format!("{provider} Guide"));

    let (skill_sets, active_skill_idx) = extract_pob_xml_skill_sets(xml);
    let (item_sets, active_item_idx) = extract_pob_xml_item_sets(xml);
    let xml_notes = extract_pob_xml_notes(xml);

    let skill_titles: Vec<&str> = skill_sets.iter().map(|s| s.title.as_str()).collect();
    let item_titles: Vec<&str> = item_sets.iter().map(|s| s.title.as_str()).collect();

    let tree_scope = xml
        .split_once("<Tree")
        .map(|(_, rest)| rest.split_once("</Tree>").map(|(a, _)| a).unwrap_or(rest))
        .unwrap_or(xml);
    let spec_chunks: Vec<&str> = tree_scope.split("<Spec ").skip(1).collect();
    let total_specs = spec_chunks.len();
    let mut stages = Vec::with_capacity(total_specs.max(1));
    if total_specs == 0 {
        let sg = skill_sets
            .get(active_skill_idx)
            .map(|s| s.skill_groups.clone())
            .unwrap_or_default();
        let sa = item_sets
            .get(active_item_idx)
            .map(|s| s.slot_affixes.clone())
            .unwrap_or_default();
        stages.push(ParsedGuideStage {
            name: "Main".into(),
            min_level: 1,
            max_level: 100,
            passive_order: Vec::new(),
            skill_groups: sg,
            slot_affixes: sa,
            notes: xml_notes,
        });
    } else {
        for (idx, chunk) in spec_chunks.into_iter().enumerate() {
            let stag = chunk.split_once('>').map(|(a, _)| a).unwrap_or(chunk);
            let sname = extract_xml_attr(stag, "title")
                .filter(|s| !s.is_empty())
                .map(Cow::into_owned)
                .unwrap_or_else(|| "Main Tree".to_string());
            let passive_order: Vec<i64> = extract_xml_attr(stag, "nodes")
                .map(|nodes_str| {
                    nodes_str
                        .split(',')
                        .filter_map(|s| s.trim().parse::<i64>().ok())
                        .collect()
                })
                .unwrap_or_default();
            let (min_l, max_l) = infer_stage_level_range(&sname, idx, total_specs);

            let sg = pick_matching_set_index(
                &sname,
                idx,
                total_specs,
                &skill_titles,
                active_skill_idx,
            )
            .and_then(|i| skill_sets.get(i))
            .map(|s| s.skill_groups.clone())
            .unwrap_or_default();
            let sa = pick_matching_set_index(
                &sname,
                idx,
                total_specs,
                &item_titles,
                active_item_idx,
            )
            .and_then(|i| item_sets.get(i))
            .map(|s| s.slot_affixes.clone())
            .unwrap_or_default();

            stages.push(ParsedGuideStage {
                name: sname,
                min_level: min_l,
                max_level: max_l,
                passive_order,
                skill_groups: sg,
                slot_affixes: sa,
                notes: xml_notes.clone(),
            });
        }
    }

    Ok(ParsedGuide {
        title,
        provider: provider.to_string(),
        source_url: src.to_string(),
        stages,
    })
}

pub(super) fn try_parse_mobalytics_html(html: &str, src: &str) -> Option<ParsedGuide> {
    let (_, rest) = html.split_once("id=\"__NEXT_DATA__\"")?;
    let (_, after_gt) = rest.split_once('>')?;
    let (json_str, _) = after_gt.split_once("</script>")?;
    let val: Value = serde_json::from_str(json_str).ok()?;
    let title = val
        .pointer("/props/pageProps/title")
        .or_else(|| val.pointer("/props/pageProps/build/name"))
        .and_then(|v| v.as_str())
        .unwrap_or("Mobalytics Build")
        .to_string();

    let mut passive_order = Vec::new();
    if let Some(arr) = val
        .pointer("/props/pageProps/build/passives")
        .and_then(|v| v.as_array())
    {
        for p in arr {
            if let Some(id) = p
                .as_i64()
                .or_else(|| p.get("hash").and_then(|v| v.as_i64()))
            {
                passive_order.push(id);
            }
        }
    }

    let mut skill_groups = Vec::new();
    if let Some(arr) = val
        .pointer("/props/pageProps/build/skills")
        .and_then(|v| v.as_array())
    {
        for grp in arr {
            let active = grp
                .get("id")
                .or_else(|| grp.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let supports: Vec<String> = grp
                .get("supports")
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

    let guide = ParsedGuide {
        title: title.clone(),
        provider: "Mobalytics".to_string(),
        source_url: src.to_string(),
        stages: vec![ParsedGuideStage {
            name: title,
            min_level: 1,
            max_level: 100,
            passive_order,
            skill_groups,
            slot_affixes: HashMap::new(),
            notes: vec!["Loaded from Mobalytics page metadata.".into()],
        }],
    };
    if guide_has_content(&guide) {
        Some(guide)
    } else {
        None
    }
}
