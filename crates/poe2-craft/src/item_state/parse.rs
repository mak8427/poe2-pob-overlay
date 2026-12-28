//! Main PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard parser (`CraftItemState::parse`).

use crate::data::{AffixSlot, CraftPool, parse_base_affix_caps_detailed};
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
use super::{CraftItemState, HYBRID_ALT_CTRL_C_MSG, ItemRarity};

impl CraftItemState {
    /// Parses PoE 2 `Ctrl+C` or `Alt+Ctrl+C` clipboard text into a structured `CraftItemState`.
    pub fn parse(raw_text: &str, pool: Option<&CraftPool>) -> Self {
        let normalized: Cow<'_, str> = if raw_text.contains('\r') {
            Cow::Owned(raw_text.replace("\r\n", "\n"))
        } else {
            Cow::Borrowed(raw_text)
        };
        let sections: Vec<Vec<&str>> = normalized
            .split("--------")
            .map(|sec| {
                sec.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|sec| !sec.is_empty())
            .collect();

        let mut item_class = String::new();
        let mut rarity = ItemRarity::Unknown;
        let mut item_name = String::new();
        let mut base_name = String::new();
        let mut ilvl: u8 = 0;
        let mut drop_tier: Option<u8> = None;
        let mut unidentified = false;
        let mut quality: u8 = 0;
        let mut catalyst_kind: Option<String> = None;
        let mut sockets: u8 = 0;
        let mut runes: Vec<String> = Vec::new();
        let mut advanced_rune_blocks: u8 = 0;
        let mut anoint: Option<String> = None;
        let mut corrupted = false;
        let mut mirrored = false;
        let mut sanctified = false;
        let mut is_exceptional = false;
        let mut implicit_lines: Vec<String> = Vec::new();
        let mut enchant_lines: Vec<String> = Vec::new();

        let is_advanced_copy = normalized.contains("{ Prefix Modifier")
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
            || normalized.contains("{ Augment");

        // 1. Header section (Item Class, Rarity, Name, Base)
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
            let has_unid = sections
                .iter()
                .any(|sec| sec.iter().any(|&l| l.eq_ignore_ascii_case("Unidentified")));
            unidentified = has_unid;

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

        // Canonicalize renamed pre-1.0 base names and look up base_meta early so base-implicit
        // `Grants Skill:` lines (Raise Shield, Parry, Spear Throw, Shrapnel Trap) are recognized.
        if let Some(p) = pool {
            base_name = p.normalize_base_name(&base_name).to_string();
        }
        let base_meta = pool.and_then(|p| p.find_base(&base_name));

        // 2. Scan remaining sections for properties, sockets, ilvl, flags, implicits, enchants, runes, explicits.
        let mut raw_explicit_sections: Vec<Vec<&str>> = Vec::new();
        let mut saw_item_level = false;

        for sec in sections.iter().skip(1) {
            // Strip single-line status / metadata lines from EVERY post-header section
            // (regardless of `sec.len()`) so multi-line status blocks like `Corrupted\nMirrored`
            // or `Split\nNote: ...` never leak into `raw_explicit_sections`.
            let mut remaining: Vec<&str> = Vec::with_capacity(sec.len());
            for &line in sec {
                if line.eq_ignore_ascii_case("Corrupted")
                    || line.eq_ignore_ascii_case("Twice Corrupted")
                {
                    corrupted = true;
                } else if line.eq_ignore_ascii_case("Mirrored") {
                    mirrored = true;
                } else if line.eq_ignore_ascii_case("Sanctified") {
                    sanctified = true;
                } else if line.eq_ignore_ascii_case("Unidentified") {
                    unidentified = true;
                } else if line.eq_ignore_ascii_case("Split")
                    || line.eq_ignore_ascii_case("Forgemarked")
                    || line.eq_ignore_ascii_case("Fractured Item")
                    || line.eq_ignore_ascii_case("Desecrated")
                {
                    // Metadata flag — strip so it never enters explicit_mods.
                } else if let Some(rest) = line.strip_prefix("Item Level:") {
                    ilvl = parse_first_u8(rest).unwrap_or(ilvl);
                    saw_item_level = true;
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
            if remaining.is_empty() {
                continue;
            }

            // Requirements / Properties / Sockets sections
            if is_metadata_or_property_section(&remaining) {
                for &line in &remaining {
                    if starts_with_ascii_ci(line, "Quality") {
                        if let Some(q) = parse_quality_line(line) {
                            quality = q.0;
                            if q.1.is_some() {
                                catalyst_kind = q.1;
                            }
                        }
                    } else if starts_with_ascii_ci(line, "Catalyst:") {
                        if catalyst_kind.is_none()
                            && let Some((_, rhs)) = line.split_once(':')
                        {
                            let c = rhs.trim();
                            if !c.is_empty() {
                                catalyst_kind = Some(c.to_string());
                            }
                        }
                    } else if let Some(rest) = line.strip_prefix("Sockets:") {
                        sockets = rest
                            .split(|c: char| c.is_whitespace() || c == '-')
                            .filter(|tok| {
                                tok.eq_ignore_ascii_case("S") || tok.eq_ignore_ascii_case("A")
                            })
                            .count()
                            .min(u8::MAX as usize) as u8;
                    } else if let Some(dt) = parse_drop_tier_line(line) {
                        drop_tier = Some(dt);
                    }
                }
                continue;
            }

            // Rune / Enchant / Implicit / Granted Skill sections
            // Allow Alt+Ctrl+C parenthesized keyword reminder lines inside these sections,
            // requiring at least one real matching line so pure reminder blocks aren't misclassified.
            let is_reminder_line = |l: &&str| is_balanced_reminder_line(l);
            let is_rune_line = |l: &&str| {
                has_trailing_source_tag(l, "(rune)")
                    || l.starts_with("Bonded:")
                    || l.starts_with("{ Rune")
                    || l.starts_with("{ Soul Core")
                    || l.starts_with("{ Idol")
                    || l.starts_with("{ Augment")
            };
            let all_runes = remaining.iter().any(is_rune_line)
                && remaining
                    .iter()
                    .all(|l| is_rune_line(l) || is_reminder_line(l));
            if all_runes {
                for &l in &remaining {
                    if is_reminder_line(&l) {
                        continue;
                    }
                    if l.starts_with("{ Rune")
                        || l.starts_with("{ Soul Core")
                        || l.starts_with("{ Idol")
                        || l.starts_with("{ Augment")
                    {
                        advanced_rune_blocks = advanced_rune_blocks.saturating_add(1);
                    } else if has_trailing_source_tag(l, "(rune)") {
                        let clean = clean_non_explicit_line(l);
                        if !clean.is_empty() {
                            runes.push(clean);
                        }
                    }
                }
                continue;
            }

            let is_enchant_line =
                |l: &&str| has_trailing_source_tag(l, "(enchant)") || l.starts_with("{ Enchant");
            let all_enchants = remaining.iter().any(is_enchant_line)
                && remaining
                    .iter()
                    .all(|l| is_enchant_line(l) || is_reminder_line(l));
            if all_enchants {
                for &l in &remaining {
                    if !l.starts_with('{') && !is_reminder_line(&l) {
                        let clean = clean_non_explicit_line(l);
                        if let Some(notable) = extract_allocates_notable(&clean) {
                            anoint = Some(notable);
                        }
                        if !clean.is_empty() {
                            enchant_lines.push(clean);
                        }
                    }
                }
                continue;
            }

            let is_implicit_line = |l: &&str| {
                has_trailing_source_tag(l, "(implicit)")
                    || l.starts_with("{ Implicit")
                    || l.starts_with("{ Corrupted Implicit")
                    || is_base_implicit_granted_skill(l, base_meta)
            };
            let all_implicits = remaining.iter().any(is_implicit_line)
                && remaining
                    .iter()
                    .all(|l| is_implicit_line(l) || is_reminder_line(l));
            if all_implicits {
                for &l in &remaining {
                    if !l.starts_with('{') && !is_reminder_line(&l) {
                        let clean = clean_non_explicit_line(l);
                        if let Some(notable) = extract_allocates_notable(&clean) {
                            anoint = Some(notable);
                        }
                        if !clean.is_empty() {
                            implicit_lines.push(clean);
                        }
                    }
                }
                continue;
            }

            // Pre-Item-Level base Granted Skill section (defensive fallback when base_meta is absent).
            if !saw_item_level
                && remaining
                    .iter()
                    .any(|l| starts_with_ascii_ci(l, "Grants Skill:"))
                && remaining.iter().all(|l| {
                    starts_with_ascii_ci(l, "Grants Skill:")
                        || is_reminder_line(l)
                        || l.starts_with('{')
                })
            {
                for &l in &remaining {
                    if starts_with_ascii_ci(l, "Grants Skill:") {
                        let clean = clean_non_explicit_line(l);
                        if !clean.is_empty() {
                            implicit_lines.push(clean);
                        }
                    }
                }
                continue;
            }

            // Flavour / reminder / currency instruction sections (including Unique prose flavor blocks)
            if is_flavour_or_reminder_section(
                &remaining,
                rarity,
                !raw_explicit_sections.is_empty(),
                unidentified,
            ) {
                continue;
            }

            // After Item Level (or any mod-bearing section containing explicit/fractured/desecrated lines)
            if !unidentified
                && (saw_item_level || is_advanced_copy || has_mod_like_lines(&remaining))
            {
                raw_explicit_sections.push(remaining);
            }
        }

        // Derive item_type & base metadata from pool or Item Class fallback.
        // Normalize PoB 2's `Staff` + `sub_type == "Warstaff"` (or `"warstaff"` tag) to `"Quarterstaff"`
        // so downstream weapon/caster weight buckets and rules never confuse Quarterstaves with Caster Staves.
        let item_type = base_meta
            .map(|b| {
                let is_warstaff = b.item_type == "Staff"
                    && (b.sub_type.eq_ignore_ascii_case("Warstaff")
                        || pool.map_or_else(
                            || b.has_tag("warstaff"),
                            |p| p.base_has_tag(b, "warstaff"),
                        ));
                if is_warstaff {
                    "Quarterstaff".to_string()
                } else {
                    b.item_type.clone()
                }
            })
            .unwrap_or_else(|| infer_item_type_from_class(&item_class, &base_name));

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
            for tag in fallback_tags_for_item_type(&item_type, &base_name) {
                effective_tags.insert(tag.to_string());
            }
        }

        let active_catalyst: Option<(u8, &str)> = if quality > 0 {
            catalyst_kind.as_deref().map(|k| (quality, k))
        } else {
            None
        };

        // 3. Parse explicit modifiers per-section (sections with `{ ... Modifier ... }` headers use
        //    advanced block parsing; headerless sections such as Alt+Ctrl+C Uniques fall back to
        //    plain parsing with advanced roll-range stripping so explicit mods are never dropped!).
        let mut explicit_mods = Vec::new();
        let mut plain_slot_ambiguous = false;
        let mut tier_cache: TierRankCache<'_> = HashMap::new();
        let allow_multiline_merge =
            !(rarity == ItemRarity::Magic && !is_advanced_copy && pool.is_some());
        for sec in &raw_explicit_sections {
            let sec_has_adv_hdr = sec.iter().any(|l| parse_advanced_header(l).is_some());
            if sec_has_adv_hdr {
                explicit_mods.extend(parse_advanced_explicit_mods(
                    std::slice::from_ref(sec),
                    pool,
                    &effective_tags,
                    ilvl,
                    active_catalyst,
                    &mut tier_cache,
                ));
            } else {
                let (parsed, slot_ambig) = parse_plain_explicit_mods(
                    std::slice::from_ref(sec),
                    pool,
                    base_meta,
                    &effective_tags,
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

        // Magic items carry their exact Prefix & Suffix names right in the item title
        // (e.g. "Bully's Vagabond Armour of the Lizard"), so plain Ctrl+C resolves exact
        // tiers and mod levels without ever needing Alt+Ctrl+C!
        if rarity == ItemRarity::Magic
            && !is_advanced_copy
            && let Some(p) = pool
        {
            refine_magic_mods_from_title(
                &item_name,
                &base_name,
                &mut explicit_mods,
                p,
                &effective_tags,
                ilvl,
                active_catalyst,
                &mut tier_cache,
            );
        }

        // Also inspect explicit lines for Allocates (rare/unique edge cases) & check Bloodmark skills.
        for m in &explicit_mods {
            for tag in &m.added_tags {
                effective_tags.insert(tag.clone());
            }
            if anoint.is_none()
                && let Some(notable) = extract_allocates_notable(&m.line)
            {
                anoint = Some(notable);
            }
        }

        // Re-index explicit mods sequentially.
        for (i, m) in explicit_mods.iter_mut().enumerate() {
            m.index = i;
        }

        // 4. True (max_prefixes, max_suffixes) and underlying Rare caps (before Magic clamping),
        //    layering rune/enchant/explicit cap modifiers (e.g., Serle's Triumph, Potent Liquid Contempt)
        //    and refusing base-name fallback on corrupted items whose implicit was overwritten.
        let mut extra_cap_lines: Vec<String> =
            Vec::with_capacity(runes.len() + enchant_lines.len() + explicit_mods.len());
        extra_cap_lines.extend(runes.iter().cloned());
        extra_cap_lines.extend(enchant_lines.iter().cloned());
        for m in &explicit_mods {
            if m.line.to_ascii_lowercase().contains("modifier") {
                extra_cap_lines.push(m.line.clone());
            }
        }

        let (rare_max_prefixes, rare_max_suffixes) = if let Some(p) = pool {
            p.max_affix_caps_detailed(
                &base_name,
                &item_type,
                "Rare",
                &implicit_lines,
                &extra_cap_lines,
                corrupted,
            )
        } else {
            parse_base_affix_caps_detailed(
                &base_name,
                &item_type,
                "Rare",
                &implicit_lines,
                &extra_cap_lines,
                corrupted,
            )
        };
        let (max_prefixes, max_suffixes) = if let Some(p) = pool {
            p.max_affix_caps_detailed(
                &base_name,
                &item_type,
                rarity.as_str(),
                &implicit_lines,
                &extra_cap_lines,
                corrupted,
            )
        } else {
            parse_base_affix_caps_detailed(
                &base_name,
                &item_type,
                rarity.as_str(),
                &implicit_lines,
                &extra_cap_lines,
                corrupted,
            )
        };

        // 5. Hybrid & slot ambiguity check — ONLY on plain Ctrl+C Rare items (Magic/Normal items
        //    cannot stack hybrid + standalone prefixes and cannot be Whittled or Fractured), using
        //    an exact pool decomposition solver so unambiguous Rares never nag for Alt+Ctrl+C!
        let (
            mut hybrid_ambiguous,
            mut hybrid_warning,
            mut hybrid_min_possible_ilvl,
            mut hybrid_ambiguous_slot,
            hybrid_bounded_indices,
        ) = if !is_advanced_copy && rarity == ItemRarity::Rare {
            detect_hybrid_ambiguity(
                &explicit_mods,
                pool,
                &effective_tags,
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
            // For mods whose only ambiguity is a bounded hybrid decomposition (all valid splits
            // have level >= h_min), record `h_min` so Whittling can still prove strict dominance
            // when an unrelated mod has `ilvl < h_min` (while `min_lvl >= h_min` stays ambiguous
            // via `hybrid_affects_whittle`!).
            for idx in hybrid_bounded_indices {
                if let Some(rm) = explicit_mods.get_mut(idx)
                    && rm.tier_ilvl.is_none()
                {
                    rm.tier_ilvl = Some(h_min);
                }
            }
        }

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
        let open_prefixes = max_prefixes.saturating_sub(used_prefixes);
        let open_suffixes = max_suffixes.saturating_sub(used_suffixes);

        // 6. Max Quality & Max Artificer Sockets in PoE 2 1.0 (honoring multi-line Runes & 3-socket bases).
        let max_quality = compute_max_quality(&item_type, &base_name, &implicit_lines);
        let max_sockets =
            compute_max_artificer_sockets(&item_type, &base_name, &implicit_lines, base_meta);
        let filled_rune_sockets = count_distinct_socketed_runes(&runes, advanced_rune_blocks, pool);
        let empty_sockets = sockets.saturating_sub(filled_rune_sockets);
        let runeforged = base_name.starts_with("Runeforged ")
            || base_name.starts_with("Runemastered ")
            || effective_tags.contains("runeforged");

        Self {
            item_class,
            item_type,
            rarity,
            item_name,
            base_name,
            ilvl,
            drop_tier,
            unidentified,
            max_prefixes,
            max_suffixes,
            rare_max_prefixes,
            rare_max_suffixes,
            open_prefixes,
            open_suffixes,
            quality,
            max_quality,
            catalyst_kind,
            sockets,
            max_sockets,
            filled_rune_sockets,
            empty_sockets,
            runes,
            anoint,
            corrupted,
            mirrored,
            sanctified,
            runeforged,
            is_exceptional,
            is_advanced_copy,
            implicit_lines,
            enchant_lines,
            explicit_mods,
            effective_tags,
            hybrid_ambiguous,
            hybrid_warning,
            hybrid_min_possible_ilvl,
            hybrid_ambiguous_slot,
        }
    }
}
