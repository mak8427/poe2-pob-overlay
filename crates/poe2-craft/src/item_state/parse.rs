//! Main PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard parser (`CraftItemState::parse`).

use crate::data::{AffixSlot, CraftBase, CraftPool, parse_base_affix_caps_detailed};
use poe2_core::item_text::has_trailing_source_tag;
use poe2_core::text::starts_with_ascii_ci;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::hybrid::detect_hybrid_ambiguity;
use super::item_meta::{
    clean_non_explicit_line, compute_max_artificer_sockets, compute_max_quality,
    count_distinct_socketed_runes, extract_allocates_notable, extract_magic_base_fallback,
    fallback_tags_for_item_type, has_mod_like_lines, infer_item_type_from_class,
    is_balanced_reminder_line, is_base_implicit_granted_skill, is_flavour_or_reminder_section,
    is_metadata_or_property_section, parse_drop_tier_line, parse_first_u8, parse_quality_line,
    strip_drop_tier_suffix,
};
use super::mods_advanced::{TierRankCache, parse_advanced_explicit_mods, parse_advanced_header};
use super::mods_plain::{parse_plain_explicit_mods, refine_magic_mods_from_title};
use super::{CraftItemState, HYBRID_ALT_CTRL_C_MSG, ItemRarity, ResolvedCraftMod};

struct ParsedHeader {
    item_class: String,
    rarity: ItemRarity,
    item_name: String,
    base_name: String,
    drop_tier: Option<u8>,
    is_exceptional: bool,
    unidentified: bool,
}

struct ScannedItemSections<'a> {
    ilvl: u8,
    drop_tier: Option<u8>,
    unidentified: bool,
    quality: u8,
    catalyst_kind: Option<String>,
    sockets: u8,
    runes: Vec<String>,
    advanced_rune_blocks: u8,
    anoint: Option<String>,
    corrupted: bool,
    mirrored: bool,
    sanctified: bool,
    implicit_lines: Vec<String>,
    enchant_lines: Vec<String>,
    raw_explicit_sections: Vec<Vec<&'a str>>,
}

struct AffixCapsAndAmbiguity {
    max_prefixes: u8,
    max_suffixes: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    hybrid_ambiguous: bool,
    hybrid_warning: Option<String>,
    hybrid_min_possible_ilvl: Option<u8>,
    hybrid_ambiguous_slot: Option<AffixSlot>,
}

struct SocketQualityMeta {
    open_prefixes: u8,
    open_suffixes: u8,
    max_quality: u8,
    max_sockets: u8,
    filled_rune_sockets: u8,
    empty_sockets: u8,
    runeforged: bool,
}

impl CraftItemState {
    /// Parses PoE 2 `Ctrl+C` or `Alt+Ctrl+C` clipboard text into a structured `CraftItemState`.
    pub fn parse(raw_text: &str, pool: Option<&CraftPool>) -> Self {
        let normalized: Cow<'_, str> = if raw_text.contains('\r') {
            Cow::Owned(raw_text.replace("\r\n", "\n"))
        } else {
            Cow::Borrowed(raw_text)
        };
        let sections = split_clipboard_sections(&normalized);
        let is_advanced_copy = detect_advanced_copy(&normalized);

        // 1. Header section + canonical base lookup
        let mut hdr = parse_header_section(&sections, pool);
        if let Some(p) = pool {
            hdr.base_name = p.normalize_base_name(&hdr.base_name).to_string();
        }
        let base_meta = pool.and_then(|p| p.find_base(&hdr.base_name));

        // 2. Scan post-header sections for properties, sockets, ilvl, flags, implicits, enchants, runes, explicits
        let mut scanned = scan_item_sections(
            &sections,
            hdr.rarity,
            hdr.drop_tier,
            hdr.unidentified,
            is_advanced_copy,
            base_meta,
        );

        // 3. Derive item_type, effective_tags, and default base implicits
        let (item_type, mut effective_tags) = resolve_item_type_and_tags(
            &hdr.item_class,
            &hdr.base_name,
            pool,
            base_meta,
            scanned.corrupted,
            &mut scanned.implicit_lines,
        );
        let active_catalyst = (scanned.quality > 0)
            .then(|| {
                scanned
                    .catalyst_kind
                    .as_deref()
                    .map(|k| (scanned.quality, k))
            })
            .flatten();

        // 4. Parse explicit modifiers + Magic title refinement + collect added_tags/anoint
        let (mut explicit_mods, plain_slot_ambiguous) = parse_all_explicit_mods(
            &scanned.raw_explicit_sections,
            hdr.rarity,
            &hdr.item_name,
            &hdr.base_name,
            pool,
            base_meta,
            &mut effective_tags,
            scanned.ilvl,
            is_advanced_copy,
            active_catalyst,
            &mut scanned.anoint,
        );

        // 5. Compute affix caps, hybrid ambiguity, and quality/socket metadata
        let caps = resolve_affix_caps_and_ambiguity(
            &hdr.base_name,
            &item_type,
            hdr.rarity,
            scanned.ilvl,
            scanned.corrupted,
            is_advanced_copy,
            plain_slot_ambiguous,
            pool,
            &effective_tags,
            &scanned.implicit_lines,
            &scanned.runes,
            &scanned.enchant_lines,
            active_catalyst,
            &mut explicit_mods,
        );
        let sq = compute_socket_quality_meta(
            &item_type,
            &hdr.base_name,
            &scanned,
            &caps,
            &explicit_mods,
            &effective_tags,
            pool,
            base_meta,
        );

        Self {
            item_class: hdr.item_class,
            item_type,
            rarity: hdr.rarity,
            item_name: hdr.item_name,
            base_name: hdr.base_name,
            ilvl: scanned.ilvl,
            drop_tier: scanned.drop_tier,
            unidentified: scanned.unidentified,
            max_prefixes: caps.max_prefixes,
            max_suffixes: caps.max_suffixes,
            rare_max_prefixes: caps.rare_max_prefixes,
            rare_max_suffixes: caps.rare_max_suffixes,
            open_prefixes: sq.open_prefixes,
            open_suffixes: sq.open_suffixes,
            quality: scanned.quality,
            max_quality: sq.max_quality,
            catalyst_kind: scanned.catalyst_kind,
            sockets: scanned.sockets,
            max_sockets: sq.max_sockets,
            filled_rune_sockets: sq.filled_rune_sockets,
            empty_sockets: sq.empty_sockets,
            runes: scanned.runes,
            anoint: scanned.anoint,
            corrupted: scanned.corrupted,
            mirrored: scanned.mirrored,
            sanctified: scanned.sanctified,
            runeforged: sq.runeforged,
            is_exceptional: hdr.is_exceptional,
            is_advanced_copy,
            implicit_lines: scanned.implicit_lines,
            enchant_lines: scanned.enchant_lines,
            explicit_mods,
            effective_tags,
            hybrid_ambiguous: caps.hybrid_ambiguous,
            hybrid_warning: caps.hybrid_warning,
            hybrid_min_possible_ilvl: caps.hybrid_min_possible_ilvl,
            hybrid_ambiguous_slot: caps.hybrid_ambiguous_slot,
        }
    }
}

fn split_clipboard_sections(normalized: &str) -> Vec<Vec<&str>> {
    normalized
        .split("--------")
        .map(|sec| {
            sec.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|sec| !sec.is_empty())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn compute_socket_quality_meta(
    item_type: &str,
    base_name: &str,
    scanned: &ScannedItemSections<'_>,
    caps: &AffixCapsAndAmbiguity,
    explicit_mods: &[ResolvedCraftMod],
    effective_tags: &HashSet<String>,
    pool: Option<&CraftPool>,
    base_meta: Option<&CraftBase>,
) -> SocketQualityMeta {
    let used_prefixes = explicit_mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Prefix)
        .count()
        .min(u8::MAX as usize) as u8;
    let used_suffixes = explicit_mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Suffix)
        .count()
        .min(u8::MAX as usize) as u8;
    let filled_rune_sockets =
        count_distinct_socketed_runes(&scanned.runes, scanned.advanced_rune_blocks, pool);
    SocketQualityMeta {
        open_prefixes: caps.max_prefixes.saturating_sub(used_prefixes),
        open_suffixes: caps.max_suffixes.saturating_sub(used_suffixes),
        max_quality: compute_max_quality(item_type, base_name, &scanned.implicit_lines),
        max_sockets: compute_max_artificer_sockets(
            item_type,
            base_name,
            &scanned.implicit_lines,
            base_meta,
        ),
        filled_rune_sockets,
        empty_sockets: scanned.sockets.saturating_sub(filled_rune_sockets),
        runeforged: base_name.starts_with("Runeforged ")
            || base_name.starts_with("Runemastered ")
            || effective_tags.contains("runeforged"),
    }
}

fn detect_advanced_copy(normalized: &str) -> bool {
    normalized.contains("{ Prefix Modifier")
        || normalized.contains("{ Suffix Modifier")
        || normalized.contains("{ Fractured ")
        || normalized.contains("{ Desecrated ")
        || normalized.contains("{ Bloodmarked ")
        || normalized.contains("{ Implicit Modifier")
        || normalized.contains("{ Corrupted Implicit")
        || normalized.contains("{ Corrupted ")
        || normalized.contains("{ Enchant Modifier")
        || normalized.contains("{ Unique Modifier")
        || normalized.contains("{ Rune")
        || normalized.contains("{ Soul Core")
        || normalized.contains("{ Idol")
        || normalized.contains("{ Augment")
}

fn parse_header_section(sections: &[Vec<&str>], pool: Option<&CraftPool>) -> ParsedHeader {
    let mut item_class = String::new();
    let mut rarity = ItemRarity::Unknown;
    let mut item_name = String::new();
    let mut base_name = String::new();
    let mut drop_tier: Option<u8> = None;
    let mut is_exceptional = false;
    let mut unidentified = false;

    if let Some(hdr) = sections.first() {
        let mut title_lines: Vec<&str> = Vec::new();
        for &line in hdr {
            if let Some(rest) = line.strip_prefix("Item Class:") {
                item_class = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("Rarity:") {
                rarity = ItemRarity::from_str_lossy(rest);
            } else if !line.starts_with('{') {
                title_lines.push(line);
            }
        }
        // Check for Unidentified early so single-line Rare/Unique headers map straight to base_name.
        unidentified = sections
            .iter()
            .any(|sec| sec.iter().any(|&l| l.eq_ignore_ascii_case("Unidentified")));

        match title_lines.len() {
            0 => {}
            1 => {
                let (clean, dt) = strip_drop_tier_suffix(title_lines[0]);
                drop_tier = dt;
                is_exceptional = starts_with_ascii_ci(&clean, "Exceptional ");
                item_name = clean.clone();
                if rarity == ItemRarity::Magic {
                    if let Some(p) = pool {
                        if let Some(b) = p.find_base_in_magic_name(&clean) {
                            base_name = b.name.clone();
                        } else {
                            base_name = extract_magic_base_fallback(&clean);
                        }
                    } else {
                        base_name = extract_magic_base_fallback(&clean);
                    }
                } else {
                    let (stripped, _) = CraftPool::strip_leading_qualifiers(&clean);
                    base_name = stripped.to_string();
                }
            }
            _ => {
                let (clean_first, dt1) = strip_drop_tier_suffix(title_lines[0]);
                let (clean_second, dt2) = strip_drop_tier_suffix(title_lines[1]);
                drop_tier = dt1.or(dt2);
                is_exceptional = starts_with_ascii_ci(&clean_second, "Exceptional ")
                    || starts_with_ascii_ci(&clean_first, "Exceptional ");
                item_name = clean_first;
                let (stripped, _) = CraftPool::strip_leading_qualifiers(&clean_second);
                base_name = stripped.to_string();
            }
        }
    }

    ParsedHeader {
        item_class,
        rarity,
        item_name,
        base_name,
        drop_tier,
        is_exceptional,
        unidentified,
    }
}

fn scan_item_sections<'a>(
    sections: &[Vec<&'a str>],
    rarity: ItemRarity,
    initial_drop_tier: Option<u8>,
    initial_unidentified: bool,
    is_advanced_copy: bool,
    base_meta: Option<&CraftBase>,
) -> ScannedItemSections<'a> {
    let mut out = ScannedItemSections {
        ilvl: 0,
        drop_tier: initial_drop_tier,
        unidentified: initial_unidentified,
        quality: 0,
        catalyst_kind: None,
        sockets: 0,
        runes: Vec::new(),
        advanced_rune_blocks: 0,
        anoint: None,
        corrupted: false,
        mirrored: false,
        sanctified: false,
        implicit_lines: Vec::new(),
        enchant_lines: Vec::new(),
        raw_explicit_sections: Vec::new(),
    };
    let mut saw_item_level = false;

    for sec in sections.iter().skip(1) {
        let remaining = strip_status_and_metadata_lines(sec, &mut out, &mut saw_item_level);
        if remaining.is_empty() {
            continue;
        }
        if is_metadata_or_property_section(&remaining) {
            parse_property_section(&remaining, &mut out);
            continue;
        }
        if try_consume_non_explicit_section(&remaining, base_meta, saw_item_level, &mut out) {
            continue;
        }
        if is_flavour_or_reminder_section(
            &remaining,
            rarity,
            !out.raw_explicit_sections.is_empty(),
            out.unidentified,
        ) {
            continue;
        }
        if !out.unidentified
            && (saw_item_level || is_advanced_copy || has_mod_like_lines(&remaining))
        {
            out.raw_explicit_sections.push(remaining);
        }
    }

    out
}

fn strip_status_and_metadata_lines<'a>(
    sec: &[&'a str],
    out: &mut ScannedItemSections<'a>,
    saw_item_level: &mut bool,
) -> Vec<&'a str> {
    let mut remaining: Vec<&'a str> = Vec::with_capacity(sec.len());
    for &line in sec {
        if line.eq_ignore_ascii_case("Corrupted") || line.eq_ignore_ascii_case("Twice Corrupted") {
            out.corrupted = true;
        } else if line.eq_ignore_ascii_case("Mirrored") {
            out.mirrored = true;
        } else if line.eq_ignore_ascii_case("Sanctified") {
            out.sanctified = true;
        } else if line.eq_ignore_ascii_case("Unidentified") {
            out.unidentified = true;
        } else if line.eq_ignore_ascii_case("Split")
            || line.eq_ignore_ascii_case("Forgemarked")
            || line.eq_ignore_ascii_case("Fractured Item")
            || line.eq_ignore_ascii_case("Desecrated")
        {
            // Metadata flag — strip so it never enters explicit_mods.
        } else if let Some(rest) = line.strip_prefix("Item Level:") {
            out.ilvl = parse_first_u8(rest).unwrap_or(out.ilvl);
            *saw_item_level = true;
        } else if line.starts_with("Note:")
            || starts_with_ascii_ci(line, "Place into ")
            || starts_with_ascii_ci(line, "Place in a Map Device")
            || starts_with_ascii_ci(line, "Can be used in a Map Device")
        {
            // Stash note / socket / map device instruction — strip.
        } else {
            remaining.push(line);
        }
    }
    remaining
}

fn parse_property_section(remaining: &[&str], out: &mut ScannedItemSections<'_>) {
    for &line in remaining {
        if starts_with_ascii_ci(line, "Quality") {
            if let Some(q) = parse_quality_line(line) {
                out.quality = q.0;
                if q.1.is_some() {
                    out.catalyst_kind = q.1;
                }
            }
        } else if starts_with_ascii_ci(line, "Catalyst:") {
            if out.catalyst_kind.is_none()
                && let Some((_, rhs)) = line.split_once(':')
            {
                let c = rhs.trim();
                if !c.is_empty() {
                    out.catalyst_kind = Some(c.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("Sockets:") {
            out.sockets = rest
                .split(|c: char| c.is_whitespace() || c == '-')
                .filter(|tok| tok.eq_ignore_ascii_case("S") || tok.eq_ignore_ascii_case("A"))
                .count()
                .min(u8::MAX as usize) as u8;
        } else if let Some(dt) = parse_drop_tier_line(line) {
            out.drop_tier = Some(dt);
        }
    }
}

fn try_consume_non_explicit_section(
    remaining: &[&str],
    base_meta: Option<&CraftBase>,
    saw_item_level: bool,
    out: &mut ScannedItemSections<'_>,
) -> bool {
    let is_reminder_line = |l: &&str| is_balanced_reminder_line(l);
    let is_rune_line = |l: &&str| {
        has_trailing_source_tag(l, "(rune)")
            || l.starts_with("Bonded:")
            || l.starts_with("{ Rune")
            || l.starts_with("{ Soul Core")
            || l.starts_with("{ Idol")
            || l.starts_with("{ Augment")
    };
    if remaining.iter().any(is_rune_line)
        && remaining
            .iter()
            .all(|l| is_rune_line(l) || is_reminder_line(l))
    {
        for &l in remaining {
            if is_reminder_line(&l) {
                continue;
            }
            if l.starts_with("{ Rune")
                || l.starts_with("{ Soul Core")
                || l.starts_with("{ Idol")
                || l.starts_with("{ Augment")
            {
                out.advanced_rune_blocks = out.advanced_rune_blocks.saturating_add(1);
            } else if has_trailing_source_tag(l, "(rune)") {
                let clean = clean_non_explicit_line(l);
                if !clean.is_empty() {
                    out.runes.push(clean);
                }
            }
        }
        return true;
    }

    let is_enchant_line =
        |l: &&str| has_trailing_source_tag(l, "(enchant)") || l.starts_with("{ Enchant");
    if remaining.iter().any(is_enchant_line)
        && remaining
            .iter()
            .all(|l| is_enchant_line(l) || is_reminder_line(l))
    {
        for &l in remaining {
            if !l.starts_with('{') && !is_reminder_line(&l) {
                let clean = clean_non_explicit_line(l);
                if let Some(notable) = extract_allocates_notable(&clean) {
                    out.anoint = Some(notable);
                }
                if !clean.is_empty() {
                    out.enchant_lines.push(clean);
                }
            }
        }
        return true;
    }

    let is_implicit_line = |l: &&str| {
        has_trailing_source_tag(l, "(implicit)")
            || l.starts_with("{ Implicit")
            || l.starts_with("{ Corrupted Implicit")
            || is_base_implicit_granted_skill(l, base_meta)
    };
    if remaining.iter().any(is_implicit_line)
        && remaining
            .iter()
            .all(|l| is_implicit_line(l) || is_reminder_line(l))
    {
        for &l in remaining {
            if !l.starts_with('{') && !is_reminder_line(&l) {
                let clean = clean_non_explicit_line(l);
                if let Some(notable) = extract_allocates_notable(&clean) {
                    out.anoint = Some(notable);
                }
                if !clean.is_empty() {
                    out.implicit_lines.push(clean);
                }
            }
        }
        return true;
    }

    // Pre-Item-Level base Granted Skill section (defensive fallback when base_meta is absent).
    if !saw_item_level
        && remaining
            .iter()
            .any(|l| starts_with_ascii_ci(l, "Grants Skill:"))
        && remaining.iter().all(|l| {
            starts_with_ascii_ci(l, "Grants Skill:") || is_reminder_line(l) || l.starts_with('{')
        })
    {
        for &l in remaining {
            if starts_with_ascii_ci(l, "Grants Skill:") {
                let clean = clean_non_explicit_line(l);
                if !clean.is_empty() {
                    out.implicit_lines.push(clean);
                }
            }
        }
        return true;
    }

    false
}

fn resolve_item_type_and_tags(
    item_class: &str,
    base_name: &str,
    pool: Option<&CraftPool>,
    base_meta: Option<&CraftBase>,
    corrupted: bool,
    implicit_lines: &mut Vec<String>,
) -> (String, HashSet<String>) {
    // Normalize PoB 2's `Staff` + `sub_type == "Warstaff"` (or `"warstaff"` tag) to `"Quarterstaff"`
    // so downstream weapon/caster weight buckets and rules never confuse Quarterstaves with Caster Staves.
    let item_type = base_meta
        .map(|b| {
            let is_warstaff = b.item_type == "Staff"
                && (b.sub_type.eq_ignore_ascii_case("Warstaff")
                    || pool
                        .map_or_else(|| b.has_tag("warstaff"), |p| p.base_has_tag(b, "warstaff")));
            if is_warstaff {
                "Quarterstaff".to_string()
            } else {
                b.item_type.clone()
            }
        })
        .unwrap_or_else(|| infer_item_type_from_class(item_class, base_name));

    let mut effective_tags: HashSet<String> = HashSet::new();
    if let Some(b) = base_meta {
        if let Some(p) = pool {
            for t in p.base_tags_iter(b) {
                effective_tags.insert(t.to_string());
            }
        } else {
            for t in &b.tags {
                effective_tags.insert(t.clone());
            }
        }
        if !corrupted && implicit_lines.is_empty() && !b.implicit.is_empty() {
            for il in b.implicit.lines() {
                let mut rest = il.trim();
                let mut is_variant = false;
                while rest.starts_with('{') {
                    let Some(close) = rest.find('}') else {
                        break;
                    };
                    let tag = rest[1..close].trim();
                    if starts_with_ascii_ci(tag, "variant:") {
                        is_variant = true;
                        break;
                    }
                    rest = rest[close + 1..].trim_start();
                }
                if !is_variant && !rest.is_empty() {
                    implicit_lines.push(rest.to_string());
                }
            }
        }
    } else {
        effective_tags.insert("default".to_string());
        for tag in fallback_tags_for_item_type(&item_type, base_name) {
            effective_tags.insert(tag.to_string());
        }
    }

    (item_type, effective_tags)
}

#[allow(clippy::too_many_arguments)]
fn parse_all_explicit_mods(
    raw_explicit_sections: &[Vec<&str>],
    rarity: ItemRarity,
    item_name: &str,
    base_name: &str,
    pool: Option<&CraftPool>,
    base_meta: Option<&CraftBase>,
    effective_tags: &mut HashSet<String>,
    ilvl: u8,
    is_advanced_copy: bool,
    active_catalyst: Option<(u8, &str)>,
    anoint: &mut Option<String>,
) -> (Vec<ResolvedCraftMod>, bool) {
    let mut explicit_mods = Vec::new();
    let mut plain_slot_ambiguous = false;
    let mut tier_cache: TierRankCache<'_> = HashMap::new();
    let allow_multiline_merge =
        !(rarity == ItemRarity::Magic && !is_advanced_copy && pool.is_some());

    for sec in raw_explicit_sections {
        let sec_has_adv_hdr = sec.iter().any(|l| parse_advanced_header(l).is_some());
        if sec_has_adv_hdr {
            explicit_mods.extend(parse_advanced_explicit_mods(
                std::slice::from_ref(sec),
                pool,
                effective_tags,
                ilvl,
                active_catalyst,
                &mut tier_cache,
            ));
        } else {
            let (parsed, slot_ambig) = parse_plain_explicit_mods(
                std::slice::from_ref(sec),
                pool,
                base_meta,
                effective_tags,
                ilvl,
                is_advanced_copy,
                allow_multiline_merge,
                active_catalyst,
                &mut tier_cache,
            );
            if slot_ambig {
                plain_slot_ambiguous = true;
            }
            explicit_mods.extend(parsed);
        }
    }

    // Magic items carry their exact Prefix & Suffix names right in the item title.
    if rarity == ItemRarity::Magic
        && !is_advanced_copy
        && let Some(p) = pool
    {
        refine_magic_mods_from_title(
            item_name,
            base_name,
            &mut explicit_mods,
            p,
            effective_tags,
            ilvl,
            active_catalyst,
            &mut tier_cache,
        );
    }

    for m in &explicit_mods {
        for tag in &m.added_tags {
            effective_tags.insert(tag.clone());
        }
        if anoint.is_none()
            && let Some(notable) = extract_allocates_notable(&m.line)
        {
            *anoint = Some(notable);
        }
    }

    for (i, m) in explicit_mods.iter_mut().enumerate() {
        m.index = i;
    }

    (explicit_mods, plain_slot_ambiguous)
}

#[allow(clippy::too_many_arguments)]
fn resolve_affix_caps_and_ambiguity(
    base_name: &str,
    item_type: &str,
    rarity: ItemRarity,
    ilvl: u8,
    corrupted: bool,
    is_advanced_copy: bool,
    plain_slot_ambiguous: bool,
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    implicit_lines: &[String],
    runes: &[String],
    enchant_lines: &[String],
    active_catalyst: Option<(u8, &str)>,
    explicit_mods: &mut [ResolvedCraftMod],
) -> AffixCapsAndAmbiguity {
    let mut extra_cap_lines: Vec<String> =
        Vec::with_capacity(runes.len() + enchant_lines.len() + explicit_mods.len());
    extra_cap_lines.extend(runes.iter().cloned());
    extra_cap_lines.extend(enchant_lines.iter().cloned());
    for m in explicit_mods.iter() {
        if m.line.to_ascii_lowercase().contains("modifier") {
            extra_cap_lines.push(m.line.clone());
        }
    }

    let (rare_max_prefixes, rare_max_suffixes) = if let Some(p) = pool {
        p.max_affix_caps_detailed(
            base_name,
            item_type,
            "Rare",
            implicit_lines,
            &extra_cap_lines,
            corrupted,
        )
    } else {
        parse_base_affix_caps_detailed(
            base_name,
            item_type,
            "Rare",
            implicit_lines,
            &extra_cap_lines,
            corrupted,
        )
    };
    let (max_prefixes, max_suffixes) = if let Some(p) = pool {
        p.max_affix_caps_detailed(
            base_name,
            item_type,
            rarity.as_str(),
            implicit_lines,
            &extra_cap_lines,
            corrupted,
        )
    } else {
        parse_base_affix_caps_detailed(
            base_name,
            item_type,
            rarity.as_str(),
            implicit_lines,
            &extra_cap_lines,
            corrupted,
        )
    };

    let (
        mut hybrid_ambiguous,
        mut hybrid_warning,
        mut hybrid_min_possible_ilvl,
        mut hybrid_ambiguous_slot,
        hybrid_bounded_indices,
    ) = if !is_advanced_copy && rarity == ItemRarity::Rare {
        detect_hybrid_ambiguity(
            explicit_mods,
            pool,
            effective_tags,
            ilvl,
            rare_max_prefixes,
            rare_max_suffixes,
            active_catalyst,
        )
    } else {
        (false, None, None, None, Vec::new())
    };
    if !is_advanced_copy && rarity == ItemRarity::Rare && plain_slot_ambiguous {
        hybrid_ambiguous = true;
        if hybrid_warning.is_none() {
            hybrid_warning = Some(HYBRID_ALT_CTRL_C_MSG.to_string());
        }
        hybrid_min_possible_ilvl = None;
        hybrid_ambiguous_slot = None;
    } else if hybrid_ambiguous && let Some(h_min) = hybrid_min_possible_ilvl {
        for idx in hybrid_bounded_indices {
            if let Some(rm) = explicit_mods.get_mut(idx)
                && rm.tier_ilvl.is_none()
            {
                rm.tier_ilvl = Some(h_min);
            }
        }
    }

    AffixCapsAndAmbiguity {
        max_prefixes,
        max_suffixes,
        rare_max_prefixes,
        rare_max_suffixes,
        hybrid_ambiguous,
        hybrid_warning,
        hybrid_min_possible_ilvl,
        hybrid_ambiguous_slot,
    }
}
