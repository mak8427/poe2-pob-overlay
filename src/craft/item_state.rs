//! PoE 2 1.0 item clipboard state parser (`Ctrl+C` & `Alt+Ctrl+C`), deterministic
//! Whittling / Erasure targeting, hybrid ambiguity detector, Bloodmark + Runeforging
//! hazard guard, and 4-point Pre-Sanctify / Pre-Vaal lock checklist.

use crate::craft::data::{
    AffixSlot, CraftBase, CraftMod, CraftPool, ModPoolKind, is_mod_eligible_ordered,
    normalize_stat_skeleton, parse_base_affix_caps_detailed,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemRarity {
    Normal,
    Magic,
    Rare,
    Unique,
    Currency,
    Unknown,
}

impl ItemRarity {
    pub fn from_str_lossy(s: &str) -> Self {
        let t = s.trim();
        if t.eq_ignore_ascii_case("normal") {
            Self::Normal
        } else if t.eq_ignore_ascii_case("magic") {
            Self::Magic
        } else if t.eq_ignore_ascii_case("rare") {
            Self::Rare
        } else if t.eq_ignore_ascii_case("unique") {
            Self::Unique
        } else if t.eq_ignore_ascii_case("currency") {
            Self::Currency
        } else {
            Self::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Magic => "Magic",
            Self::Rare => "Rare",
            Self::Unique => "Unique",
            Self::Currency => "Currency",
            Self::Unknown => "Unknown",
        }
    }
}

/// Resolved explicit modifier on an item being evaluated for crafting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedCraftMod {
    pub index: usize,
    pub mod_id: Option<String>,
    pub group: String,
    pub slot: AffixSlot,
    pub affix_name: Option<String>,
    pub tier_rank: Option<u8>,
    pub tier_ilvl: Option<u8>,
    pub is_fractured: bool,
    pub is_desecrated: bool,
    pub is_unrevealed_desecrated: bool,
    pub is_bloodmarked: bool,
    pub grants_skill: bool,
    pub mod_tags: Vec<String>,
    pub added_tags: Vec<String>,
    pub line: String,
}

/// Result of deterministic `Omen of Whittling` (or `Whittling + Sinistral/Dextral Erasure`) analysis.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WhittlingAssessment {
    pub target_indices: Vec<usize>,
    pub target_ilvl: Option<u8>,
    pub target_lines: Vec<String>,
    pub is_tie: bool,
    pub is_ambiguous: bool,
    pub blocked_by_unrevealed_desecrated: bool,
    pub warning: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SafetySeverity {
    Critical,
    Warn,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyWarning {
    pub severity: SafetySeverity,
    pub code: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreLockCheckItem {
    pub label: String,
    pub passed: bool,
    pub applicable: bool,
    pub detail: String,
}

/// Complete crafting state parsed from PoE 2 `Ctrl+C` or `Alt+Ctrl+C` clipboard text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftItemState {
    pub item_class: String,
    pub item_type: String,
    pub rarity: ItemRarity,
    pub item_name: String,
    pub base_name: String,
    pub ilvl: u8,
    pub drop_tier: Option<u8>,
    pub unidentified: bool,
    pub max_prefixes: u8,
    pub max_suffixes: u8,
    /// Underlying Rare affix caps before Magic `(1, 1) ± delta` clamping (used by Regal / Magic Essence).
    #[serde(default)]
    pub rare_max_prefixes: u8,
    #[serde(default)]
    pub rare_max_suffixes: u8,
    pub open_prefixes: u8,
    pub open_suffixes: u8,
    pub quality: u8,
    pub max_quality: u8,
    pub catalyst_kind: Option<String>,
    pub sockets: u8,
    pub max_sockets: u8,
    pub filled_rune_sockets: u8,
    pub empty_sockets: u8,
    pub runes: Vec<String>,
    pub anoint: Option<String>,
    pub corrupted: bool,
    pub mirrored: bool,
    pub sanctified: bool,
    pub runeforged: bool,
    /// True when the item dropped with PoE 2's `"Exceptional "` prefix (over-cap quality or extra socket).
    #[serde(default)]
    pub is_exceptional: bool,
    pub is_advanced_copy: bool,
    pub implicit_lines: Vec<String>,
    pub enchant_lines: Vec<String>,
    pub explicit_mods: Vec<ResolvedCraftMod>,
    pub effective_tags: HashSet<String>,
    pub hybrid_ambiguous: bool,
    pub hybrid_warning: Option<String>,
    #[serde(default)]
    pub hybrid_min_possible_ilvl: Option<u8>,
    #[serde(default)]
    pub hybrid_ambiguous_slot: Option<AffixSlot>,
}

const HYBRID_ALT_CTRL_C_MSG: &str =
    "Press Alt+Ctrl+C so Whittling checks the exact mod level instead of guessing merged hybrid lines.";

const BLOODMARK_RUNEFORGE_MSG: &str =
    "Do NOT Runeforge this item: Runeforging silently deletes Bloodmark-granted skills.";

impl CraftItemState {
    /// Parses PoE 2 `Ctrl+C` or `Alt+Ctrl+C` clipboard text into a structured `CraftItemState`.
    pub fn parse(raw_text: &str, pool: Option<&CraftPool>) -> Self {
        let normalized = raw_text.replace("\r\n", "\n");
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
                && remaining
                    .iter()
                    .all(|l| starts_with_ascii_ci(l, "Grants Skill:") || is_reminder_line(l) || l.starts_with('{'))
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
            if !unidentified && (saw_item_level || is_advanced_copy || has_mod_like_lines(&remaining)) {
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
            if implicit_lines.is_empty() && !b.implicit.is_empty() {
                for il in b.implicit.lines() {
                    let il = il.trim();
                    if !il.is_empty() && !il.starts_with('{') {
                        implicit_lines.push(il.to_string());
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
        let allow_multiline_merge = !(rarity == ItemRarity::Magic && !is_advanced_copy && pool.is_some());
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
        } else if hybrid_ambiguous
            && let Some(h_min) = hybrid_min_possible_ilvl
        {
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

    pub fn effective_tag_refs(&self) -> HashSet<&str> {
        self.effective_tags.iter().map(String::as_str).collect()
    }

    /// Open Prefix slots once upgraded to Rare (uses `rare_max_prefixes`, falling back to `max_prefixes`).
    pub fn rare_open_prefixes(&self) -> u8 {
        let used_p = self
            .explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Prefix)
            .count()
            .min(u8::MAX as usize) as u8;
        let cap = if self.rare_max_prefixes > 0 || self.rare_max_suffixes > 0 {
            self.rare_max_prefixes
        } else {
            self.max_prefixes
        };
        cap.saturating_sub(used_p)
    }

    /// Open Suffix slots once upgraded to Rare (uses `rare_max_suffixes`, falling back to `max_suffixes`).
    pub fn rare_open_suffixes(&self) -> u8 {
        let used_s = self
            .explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Suffix)
            .count()
            .min(u8::MAX as usize) as u8;
        let cap = if self.rare_max_prefixes > 0 || self.rare_max_suffixes > 0 {
            self.rare_max_suffixes
        } else {
            self.max_suffixes
        };
        cap.saturating_sub(used_s)
    }

    pub fn is_craftable(&self) -> bool {
        !self.corrupted
            && !self.mirrored
            && !self.sanctified
            && !self.unidentified
            && matches!(
                self.rarity,
                ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Rare
            )
    }

    pub fn lock_reason(&self) -> Option<&'static str> {
        if self.corrupted {
            Some("Corrupted (permanently locked)")
        } else if self.sanctified {
            Some("Sanctified (permanently locked)")
        } else if self.mirrored {
            Some("Mirrored (cannot be modified)")
        } else if self.unidentified {
            Some("Unidentified (identify with Scroll of Wisdom first)")
        } else if self.rarity == ItemRarity::Unique {
            Some("Unique item (standard orbs do not apply)")
        } else {
            None
        }
    }

    pub fn has_unrevealed_desecrated(&self) -> bool {
        self.explicit_mods.iter().any(|m| m.is_unrevealed_desecrated)
    }

    pub fn has_desecrated(&self) -> bool {
        self.explicit_mods
            .iter()
            .any(|m| m.is_desecrated || m.is_unrevealed_desecrated)
    }

    pub fn has_fractured(&self) -> bool {
        self.explicit_mods.iter().any(|m| m.is_fractured)
    }

    pub fn has_bloodmarked_skill(&self) -> bool {
        self.explicit_mods
            .iter()
            .any(|m| m.is_bloodmarked && m.grants_skill)
    }

    pub fn non_fractured_count(&self, side: Option<AffixSlot>) -> usize {
        self.explicit_mods
            .iter()
            .filter(|m| {
                !m.is_fractured && side.map(|s| m.slot == s).unwrap_or(true)
            })
            .count()
    }

    /// 100% deterministic `Omen of Whittling` removal target (all non-fractured explicit mods).
    pub fn whittling_target(&self) -> WhittlingAssessment {
        self.compute_whittling(None)
    }

    /// 100% deterministic `Omen of Whittling` + `Omen of Sinistral/Dextral Erasure` removal target.
    ///
    /// - `AffixSlot::Prefix` = `Whittling + Sinistral Erasure` (lowest-iLvl non-fractured Prefix)
    /// - `AffixSlot::Suffix` = `Whittling + Dextral Erasure` (lowest-iLvl non-fractured Suffix)
    pub fn whittling_with_erasure_target(&self, side: AffixSlot) -> WhittlingAssessment {
        self.compute_whittling(Some(side))
    }

    fn compute_whittling(&self, side_filter: Option<AffixSlot>) -> WhittlingAssessment {
        let label = match side_filter {
            Some(AffixSlot::Prefix) => "Whittling + Sinistral Erasure",
            Some(AffixSlot::Suffix) => "Whittling + Dextral Erasure",
            _ => "Omen of Whittling",
        };

        if self.has_unrevealed_desecrated() {
            return WhittlingAssessment {
                blocked_by_unrevealed_desecrated: true,
                is_ambiguous: true,
                warning: Some(
                    "Unrevealed Desecrated mod present. Reveal it at the Well of Souls before Whittling, because unrevealed mods desync the preview and cause unpredictable removals."
                        .to_string(),
                ),
                summary: format!("{label}: Blocked by unrevealed Desecrated mod"),
                ..Default::default()
            };
        }

        let candidates: Vec<&ResolvedCraftMod> = self
            .explicit_mods
            .iter()
            .filter(|m| !m.is_fractured)
            .filter(|m| side_filter.map(|s| m.slot == s).unwrap_or(true))
            .collect();

        if candidates.is_empty() {
            let side_txt = match side_filter {
                Some(AffixSlot::Prefix) => "non-fractured Prefixes",
                Some(AffixSlot::Suffix) => "non-fractured Suffixes",
                _ => "non-fractured mods",
            };
            return WhittlingAssessment {
                summary: format!("{label}: No eligible {side_txt} to remove"),
                ..Default::default()
            };
        }

        let any_unknown_ilvl = candidates.iter().any(|m| m.tier_ilvl.is_none());
        let known: Vec<(&ResolvedCraftMod, u8)> = candidates
            .iter()
            .filter_map(|m| m.tier_ilvl.map(|lvl| (*m, lvl)))
            .collect();

        if known.is_empty() {
            return WhittlingAssessment {
                is_ambiguous: true,
                warning: Some(
                    self.hybrid_warning
                        .clone()
                        .unwrap_or_else(|| HYBRID_ALT_CTRL_C_MSG.to_string()),
                ),
                summary: format!("{label}: Press Alt+Ctrl+C to resolve exact mod levels"),
                ..Default::default()
            };
        }

        let min_lvl = known.iter().map(|(_, lvl)| *lvl).min().unwrap();
        let tied: Vec<&ResolvedCraftMod> = known
            .into_iter()
            .filter(|(_, lvl)| *lvl == min_lvl)
            .map(|(m, _)| m)
            .collect();

        let target_indices: Vec<usize> = tied.iter().map(|m| m.index).collect();
        let target_lines: Vec<String> = tied.iter().map(|m| m.line.clone()).collect();
        let is_tie = target_indices.len() > 1;

        // Hybrid ambiguity only makes THIS Whittling check uncertain when:
        // 1) it is on the same affix side (Prefix hybrid ambiguity NEVER affects Suffix Dextral Erasure!), AND
        // 2) an unambiguous lower-iLvl mod does NOT already strictly dominate every possible hybrid decomposition.
        let hybrid_affects_whittle = if !self.hybrid_ambiguous {
            false
        } else if let (Some(req_side), Some(ambig_side)) = (side_filter, self.hybrid_ambiguous_slot)
            && req_side != ambig_side
        {
            false
        } else if let Some(h_min) = self.hybrid_min_possible_ilvl
            && min_lvl < h_min
            && tied.iter().all(|m| {
                m.slot != AffixSlot::Unknown
                    && self.hybrid_ambiguous_slot.is_some_and(|s| m.slot != s)
            })
        {
            false
        } else {
            true
        };

        let is_ambiguous = any_unknown_ilvl || hybrid_affects_whittle;

        let warning = if hybrid_affects_whittle {
            self.hybrid_warning.clone()
        } else if any_unknown_ilvl {
            Some(
                "One or more mods did not resolve an exact level. Press Alt+Ctrl+C for 100% certainty."
                    .to_string(),
            )
        } else if is_tie {
            Some(format!(
                "Tied at iLv {min_lvl}: {label} picks randomly among {} mods.",
                target_indices.len()
            ))
        } else {
            None
        };

        let summary = if is_ambiguous {
            format!(
                "{label}: Ambiguous (tentative iLv {min_lvl}; press Alt+Ctrl+C to verify exact mod levels)"
            )
        } else if is_tie {
            format!(
                "{label} removes 1 of {} tied iLv {min_lvl} mods: {}",
                target_indices.len(),
                target_lines.join(" | ")
            )
        } else {
            format!(
                "{label} removes iLv {min_lvl} {}: {}",
                tied[0].slot.short_label(),
                target_lines[0]
            )
        };

        WhittlingAssessment {
            target_indices,
            target_ilvl: Some(min_lvl),
            target_lines,
            is_tie,
            is_ambiguous,
            blocked_by_unrevealed_desecrated: false,
            warning,
            summary,
        }
    }

    /// Destructive 1.0 crafting safety warnings.
    pub fn safety_warnings(&self) -> Vec<SafetyWarning> {
        let mut warnings = Vec::new();

        if self.has_bloodmarked_skill() {
            warnings.push(SafetyWarning {
                severity: SafetySeverity::Critical,
                code: "BLOODMARK_RUNEFORGE_HAZARD".to_string(),
                title: "Bloodmark Skill Runeforge Hazard".to_string(),
                detail: BLOODMARK_RUNEFORGE_MSG.to_string(),
            });
        }

        if self.has_unrevealed_desecrated() {
            warnings.push(SafetyWarning {
                severity: SafetySeverity::Critical,
                code: "UNREVEALED_DESECRATED_WHITTLE".to_string(),
                title: "Unrevealed Desecrated Mod".to_string(),
                detail: "Reveal this Desecrated mod at the Well of Souls before Whittling, as unrevealed mods desync the preview highlight. Keeping it unrevealed is still safe for the 1-in-3 Fracturing Orb trick.".to_string(),
            });
        }

        if let Some(reason) = self.lock_reason() {
            warnings.push(SafetyWarning {
                severity: SafetySeverity::Warn,
                code: "ITEM_LOCKED".to_string(),
                title: "Item Locked".to_string(),
                detail: reason.to_string(),
            });
        }

        if let Some(ref hw) = self.hybrid_warning {
            warnings.push(SafetyWarning {
                severity: SafetySeverity::Warn,
                code: "HYBRID_AMBIGUITY".to_string(),
                title: "Merged Hybrid Mod (Press Alt+Ctrl+C)".to_string(),
                detail: hw.clone(),
            });
        }

        warnings
    }

    /// 4-Point Pre-Sanctify / Pre-Vaal Lock Checklist.
    ///
    /// Checks every permanent pre-lock step before risking a Vaal Orb or Omen of Sanctification:
    /// 1. Quality == 20% (or 40%/45% on Breach Rings)
    /// 2. Max Artificer Sockets punched
    /// 3. Amulet Anointed (`Allocates <Notable>`)
    /// 4. Runes / Soul Cores socketed in every open socket
    pub fn pre_lock_checklist(&self) -> Vec<PreLockCheckItem> {
        let mut items = Vec::with_capacity(4);

        // 1. Quality
        let quality_applicable = !matches!(
            self.item_type.as_str(),
            "Jewel" | "Quiver" | "Belt" | "Charm"
        );
        let q_passed = !quality_applicable || self.quality >= self.max_quality;
        items.push(PreLockCheckItem {
            label: format!("Quality ({}%)", self.max_quality),
            passed: q_passed,
            applicable: quality_applicable,
            detail: if !quality_applicable {
                "Not applicable for this item type".to_string()
            } else if q_passed {
                format!("Quality is {}%/{}%", self.quality, self.max_quality)
            } else {
                format!(
                    "Quality is {}%/{}%: max quality before locking",
                    self.quality, self.max_quality
                )
            },
        });

        // 2. Max Sockets
        let sockets_applicable = self.max_sockets > 0;
        let s_passed = !sockets_applicable || self.sockets >= self.max_sockets;
        items.push(PreLockCheckItem {
            label: format!("Max Sockets ({})", self.max_sockets),
            passed: s_passed,
            applicable: sockets_applicable,
            detail: if !sockets_applicable {
                "No standard rune sockets on this slot".to_string()
            } else if s_passed {
                format!("Has {}/{} Artificer sockets", self.sockets, self.max_sockets)
            } else {
                format!(
                    "Only {}/{} sockets: use Artificer's Orb before locking",
                    self.sockets, self.max_sockets
                )
            },
        });

        // 3. Amulet Anointed
        let is_amulet = self.item_type.eq_ignore_ascii_case("Amulet")
            || self.item_class.eq_ignore_ascii_case("Amulets");
        let a_passed = !is_amulet || self.anoint.is_some();
        items.push(PreLockCheckItem {
            label: "Amulet Anointed".to_string(),
            passed: a_passed,
            applicable: is_amulet,
            detail: if !is_amulet {
                "Only required for Amulets".to_string()
            } else if let Some(ref notable) = self.anoint {
                format!("Instilled: Allocates {notable}")
            } else {
                "Missing Anoint: instill with Liquid Emotions before locking".to_string()
            },
        });

        // 4. Runes / Soul Cores Socketed
        let expected_sockets = self.sockets.max(self.max_sockets);
        let runes_applicable = expected_sockets > 0;
        let r_passed = !runes_applicable
            || (self.empty_sockets == 0 && self.filled_rune_sockets >= self.sockets && self.sockets >= self.max_sockets);
        items.push(PreLockCheckItem {
            label: "Runes / Soul Cores Socketed".to_string(),
            passed: r_passed,
            applicable: runes_applicable,
            detail: if !runes_applicable {
                "No rune sockets on this slot".to_string()
            } else if r_passed {
                format!("All {}/{} sockets filled", self.filled_rune_sockets, self.sockets)
            } else if self.empty_sockets > 0 {
                format!(
                    "{} empty socket(s): fill with Runes or Soul Cores before locking",
                    self.empty_sockets
                )
            } else {
                format!(
                    "Punch and fill {}/{} sockets before locking",
                    self.filled_rune_sockets, self.max_sockets
                )
            },
        });

        items
    }
}

// ---------------------------------------------------------------------------
// Internal parsing helpers
// ---------------------------------------------------------------------------

fn strip_drop_tier_suffix(line: &str) -> (String, Option<u8>) {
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

fn parse_drop_tier_line(line: &str) -> Option<u8> {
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

fn extract_magic_base_fallback(name: &str) -> String {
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

fn parse_first_u8(s: &str) -> Option<u8> {
    let digits: String = s
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u8>().ok()
}

fn parse_quality_line(line: &str) -> Option<(u8, Option<String>)> {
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

fn extract_allocates_notable(line: &str) -> Option<String> {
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

#[inline]
fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[inline]
fn ends_with_ascii_ci(s: &str, suffix: &str) -> bool {
    let split = match s.len().checked_sub(suffix.len()) {
        Some(v) => v,
        None => return false,
    };
    s.get(split..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

fn is_balanced_reminder_line(s: &str) -> bool {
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
fn has_trailing_source_tag(line: &str, target_tag: &str) -> bool {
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
fn clean_non_explicit_line(line: &str) -> String {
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
fn is_base_implicit_granted_skill(line: &str, base_meta: Option<&CraftBase>) -> bool {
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

fn is_metadata_or_property_section(sec: &[&str]) -> bool {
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

fn is_flavour_or_reminder_section(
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
    if rarity == ItemRarity::Unique
        && (unidentified
            || (saw_explicit_section
                && !has_mod_like_lines(sec)
                && !sec.iter().any(|l| l.bytes().any(|b| b.is_ascii_digit()))))
    {
        return true;
    }
    false
}

fn has_mod_like_lines(sec: &[&str]) -> bool {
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

fn infer_item_type_from_class(item_class: &str, base_name: &str) -> String {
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

fn fallback_tags_for_item_type(item_type: &str, base_name: &str) -> Vec<&'static str> {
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

fn compute_max_quality(item_type: &str, base_name: &str, implicit_lines: &[String]) -> u8 {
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

fn compute_max_artificer_sockets(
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
fn count_distinct_socketed_runes(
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

struct ParsedAdvancedHeader {
    slot: AffixSlot,
    affix_name: Option<String>,
    tier_rank: Option<u8>,
    is_fractured: bool,
    is_desecrated: bool,
    is_bloodmarked: bool,
    header_tags: Vec<String>,
}

fn parse_advanced_header(line: &str) -> Option<ParsedAdvancedHeader> {
    let t = line.trim();
    if !(t.starts_with('{') && t.ends_with('}')) {
        return None;
    }
    let low = t.to_ascii_lowercase();
    if low.contains("implicit modifier")
        || low.contains("enchant modifier")
        || low.contains("rune modifier")
    {
        return None;
    }
    let slot = if low.contains("prefix modifier") || low.contains("desecrated prefix") {
        AffixSlot::Prefix
    } else if low.contains("suffix modifier") || low.contains("desecrated suffix") {
        AffixSlot::Suffix
    } else {
        return None;
    };
    let is_fractured = low.contains("fractured");
    let is_desecrated = low.contains("desecrated");

    let affix_name = t.find('"').and_then(|start| {
        let rest = &t[start + 1..];
        rest.find('"').map(|end| rest[..end].to_string())
    });

    let is_bloodmarked = low.contains("bloodmarked")
        || affix_name
            .as_deref()
            .map(|n| n.eq_ignore_ascii_case("of Blood"))
            .unwrap_or(false);

    let tier_rank = low.find("(tier:").and_then(|pos| {
        let rest = t[pos + 6..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u8>().ok()
    });

    let mut header_tags = Vec::new();
    if let Some((_, rhs)) = t.split_once('—').or_else(|| t.split_once(" - ")) {
        let rhs_clean = rhs.trim().trim_end_matches('}').trim();
        for tok in rhs_clean.split(',') {
            let tag = tok.trim().to_ascii_lowercase().replace(' ', "_");
            if !tag.is_empty() && !tag.chars().all(|c| c.is_ascii_digit() || c == '%') {
                header_tags.push(tag);
            }
        }
    }

    Some(ParsedAdvancedHeader {
        slot,
        affix_name,
        tier_rank,
        is_fractured,
        is_desecrated,
        is_bloodmarked,
        header_tags,
    })
}

type TierRankCache<'a> = HashMap<(ModPoolKind, &'a str, AffixSlot), [u128; 2]>;

/// Strips trailing `(fractured)` / `(desecrated)` / `(unscalable)` / `(augmented)` tags in any order.
fn strip_trailing_mod_tags(raw: &str) -> (&str, bool, bool) {
    let mut cur = raw.trim();
    let mut is_fractured = false;
    let mut is_desecrated = false;
    loop {
        if ends_with_ascii_ci(cur, "(fractured)") {
            is_fractured = true;
            cur = cur[..cur.len() - "(fractured)".len()].trim_end();
        } else if ends_with_ascii_ci(cur, "(desecrated)") {
            is_desecrated = true;
            cur = cur[..cur.len() - "(desecrated)".len()].trim_end();
        } else {
            let mut stripped_neutral = false;
            for neutral in [
                "(unscalable)",
                "(augmented)",
                "(forgemarked)",
                "(unmet)",
                "(scourged)",
                "(mutated)",
            ] {
                if ends_with_ascii_ci(cur, neutral) {
                    cur = cur[..cur.len() - neutral.len()].trim_end();
                    stripped_neutral = true;
                    break;
                }
            }
            if !stripped_neutral {
                break;
            }
        }
    }
    (cur, is_fractured, is_desecrated)
}

fn parse_advanced_explicit_mods<'a>(
    sections: &[Vec<&str>],
    pool: Option<&'a CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Vec<ResolvedCraftMod> {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();

    for sec in sections {
        let mut cur_hdr: Option<ParsedAdvancedHeader> = None;
        let mut cur_lines: Vec<String> = Vec::new();

        let mut flush = |hdr: Option<ParsedAdvancedHeader>,
                         lines: &mut Vec<String>,
                         out: &mut Vec<ResolvedCraftMod>| {
            if let Some(h) = hdr {
                let joined = lines.join("\n");
                let clean_display = strip_advanced_value_ranges(&joined);
                let is_unrev = is_unrevealed_desecrated_line(&clean_display)
                    || (h.is_desecrated && clean_display.is_empty());
                let matched = if is_unrev {
                    None
                } else {
                    pool.and_then(|p| {
                        match_mod_for_advanced(
                            p,
                            &h,
                            lines,
                            &tag_refs,
                            ilvl,
                            catalyst,
                            tier_cache,
                        )
                    })
                };
                let clean_low = clean_display.to_ascii_lowercase();
                let looks_trigger = line_looks_like_bloodmarked_trigger(&clean_low);
                let is_bloodmarked = h.is_bloodmarked
                    || matched
                        .map(|m| m.pool == ModPoolKind::Bloodmarked)
                        .unwrap_or(false)
                    || looks_trigger;
                let grants_skill = matched.map(CraftMod::grants_skill).unwrap_or_else(|| {
                    clean_low.contains("grants skill:")
                        || (is_bloodmarked && (looks_trigger || clean_low.contains("trigger ")))
                });
                let (mod_id, group, tier_ilvl, mod_tags, added_tags) = if let Some(m) = matched {
                    let pool_mod_tags: Vec<String> = match pool {
                        Some(p) => p.mod_tags_iter(m).map(str::to_string).collect(),
                        None => m.mod_tags.clone(),
                    };
                    let pool_added_tags: Vec<String> = match pool {
                        Some(p) => p.mod_added_tags_iter(m).map(str::to_string).collect(),
                        None => m.added_tags.clone(),
                    };
                    (
                        Some(m.id.clone()),
                        m.group.clone(),
                        Some(m.level),
                        if pool_mod_tags.is_empty() {
                            h.header_tags.clone()
                        } else {
                            pool_mod_tags
                        },
                        pool_added_tags,
                    )
                } else {
                    (
                        None,
                        if is_unrev {
                            "UnrevealedDesecrated".to_string()
                        } else {
                            h.affix_name.clone().unwrap_or_default()
                        },
                        None,
                        if is_unrev && h.header_tags.is_empty() {
                            vec!["unveiled_mod".to_string()]
                        } else {
                            h.header_tags.clone()
                        },
                        Vec::new(),
                    )
                };
                let display_line = if clean_display.is_empty() && is_unrev {
                    if h.slot == AffixSlot::Suffix {
                        "Desecrated Suffix".to_string()
                    } else {
                        "Desecrated Prefix".to_string()
                    }
                } else {
                    clean_display
                };
                out.push(ResolvedCraftMod {
                    index: out.len(),
                    mod_id,
                    group,
                    slot: h.slot,
                    affix_name: h.affix_name,
                    tier_rank: h.tier_rank,
                    tier_ilvl,
                    is_fractured: h.is_fractured
                        || lines.iter().any(|l| strip_trailing_mod_tags(l).1),
                    is_desecrated: h.is_desecrated
                        || lines.iter().any(|l| strip_trailing_mod_tags(l).2)
                        || is_unrev,
                    is_unrevealed_desecrated: is_unrev,
                    is_bloodmarked,
                    grants_skill,
                    mod_tags,
                    added_tags,
                    line: display_line,
                });
            }
            lines.clear();
        };

        for &line in sec {
            if let Some(hdr) = parse_advanced_header(line) {
                flush(cur_hdr.take(), &mut cur_lines, &mut out);
                cur_hdr = Some(hdr);
            } else if line.starts_with('{') && line.ends_with('}') {
                // Non-explicit advanced header (e.g. Implicit/Enchant mixed in): close current block.
                flush(cur_hdr.take(), &mut cur_lines, &mut out);
            } else if line.starts_with('(') && line.ends_with(')') {
                // Skip Alt+Ctrl+C parenthesized keyword reminder lines so they never pollute
                // mod skeletons, rolled numbers, or advanced bounds.
                continue;
            } else if is_unrevealed_desecrated_line(line) {
                if cur_hdr
                    .as_ref()
                    .is_some_and(|h| h.is_desecrated && cur_lines.is_empty())
                {
                    // Body line belonging to the immediately preceding `{ Desecrated ... }` header.
                    cur_lines.push(line.to_string());
                    flush(cur_hdr.take(), &mut cur_lines, &mut out);
                } else {
                    // Bare unrevealed line directly after a revealed mod (no header): flush previous
                    // mod first, then push the unrevealed desecrated entry!
                    flush(cur_hdr.take(), &mut cur_lines, &mut out);
                    let slot = if line.to_ascii_lowercase().contains("prefix") {
                        AffixSlot::Prefix
                    } else if line.to_ascii_lowercase().contains("suffix") {
                        AffixSlot::Suffix
                    } else {
                        AffixSlot::Unknown
                    };
                    out.push(ResolvedCraftMod {
                        index: out.len(),
                        mod_id: None,
                        group: "UnrevealedDesecrated".to_string(),
                        slot,
                        affix_name: None,
                        tier_rank: None,
                        tier_ilvl: None,
                        is_fractured: false,
                        is_desecrated: true,
                        is_unrevealed_desecrated: true,
                        is_bloodmarked: false,
                        grants_skill: false,
                        mod_tags: vec!["unveiled_mod".to_string()],
                        added_tags: Vec::new(),
                        line: line.to_string(),
                    });
                }
            } else if cur_hdr.is_some() {
                cur_lines.push(line.to_string());
            }
        }
        flush(cur_hdr, &mut cur_lines, &mut out);
    }

    out
}

fn line_looks_like_bloodmarked_trigger(clean_lower: &str) -> bool {
    clean_lower.lines().any(|ln| {
        let t = ln.trim();
        t.starts_with("trigger ") || t.contains(" to trigger ")
    })
}

fn filter_candidates_for_header_pool<'a>(
    cands: &[&'a CraftMod],
    hdr: &ParsedAdvancedHeader,
) -> Vec<&'a CraftMod> {
    if hdr.is_bloodmarked {
        let blood: Vec<&'a CraftMod> = cands
            .iter()
            .copied()
            .filter(|m| m.pool == ModPoolKind::Bloodmarked)
            .collect();
        if !blood.is_empty() {
            return blood;
        }
    } else if hdr.is_desecrated {
        let veiled: Vec<&'a CraftMod> = cands
            .iter()
            .copied()
            .filter(|m| m.pool == ModPoolKind::Veiled)
            .collect();
        if !veiled.is_empty() {
            return veiled;
        }
    }
    cands.to_vec()
}

fn candidate_matches_ranges(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    rolled_nums: &[f64],
    adv_bounds: &[(f64, f64)],
    catalyst: Option<(u8, &str)>,
) -> bool {
    if !adv_bounds.is_empty() && mod_stat_ranges_exact_match(pool, m, adv_bounds, catalyst) {
        return true;
    }
    !rolled_nums.is_empty() && mod_stat_ranges_contain_scaled(pool, m, rolled_nums, catalyst)
}

fn match_mod_for_advanced<'a>(
    pool: &'a CraftPool,
    hdr: &ParsedAdvancedHeader,
    lines: &[String],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<&'a CraftMod> {
    let line_skels: Vec<String> = lines.iter().map(|l| normalize_stat_skeleton(l)).collect();
    let line_skel_ids: Vec<Option<u32>> = line_skels
        .iter()
        .map(|s| pool.stat_skeleton_id(s))
        .collect();
    let rolled_nums: Vec<f64> = lines
        .iter()
        .flat_map(|l| extract_rolled_numbers(l))
        .collect();
    let adv_bounds: Vec<(f64, f64)> = lines
        .iter()
        .flat_map(|l| extract_advanced_bounds(l))
        .collect();
    let prefer_pool = if hdr.is_bloodmarked {
        Some(ModPoolKind::Bloodmarked)
    } else if hdr.is_desecrated {
        Some(ModPoolKind::Veiled)
    } else {
        None
    };

    let mut best_from_name: Option<(&'a CraftMod, i32)> = None;

    if let Some(ref name) = hdr.affix_name {
        let mut raw_cands = pool.find_mods_by_affix_name(name);
        raw_cands.retain(|m| pool.mod_slot(m) == hdr.slot);
        let pool_cands = filter_candidates_for_header_pool(&raw_cands, hdr);
        best_from_name = pick_best_mod_candidate_scored(
            Some(pool),
            &pool_cands,
            &line_skels,
            Some(&line_skel_ids),
            &rolled_nums,
            &adv_bounds,
            tag_refs,
            ilvl,
            hdr.tier_rank,
            prefer_pool,
            catalyst,
            tier_cache,
        );
        // If desecrated mod unveiled a regular ModItem entry and Veiled subset missed range/match,
        // also check full `raw_cands`.
        if hdr.is_desecrated
            && pool_cands.len() < raw_cands.len()
            && best_from_name
                .map(|(m, _)| {
                    !rolled_nums.is_empty()
                        && !candidate_matches_ranges(
                            Some(pool),
                            m,
                            &rolled_nums,
                            &adv_bounds,
                            catalyst,
                        )
                })
                .unwrap_or(true)
            && let Some(full_best) = pick_best_mod_candidate_scored(
                Some(pool),
                &raw_cands,
                &line_skels,
                Some(&line_skel_ids),
                &rolled_nums,
                &adv_bounds,
                tag_refs,
                ilvl,
                hdr.tier_rank,
                prefer_pool,
                catalyst,
                tier_cache,
            )
            && best_from_name.map(|(_, s)| full_best.1 > s).unwrap_or(true)
        {
            best_from_name = Some(full_best);
        }

        // Fast return ONLY when affix-name match also passes range containment / exact bounds
        // (or has no numeric values to validate). Otherwise also check `find_mods_by_stat_line`!
        if let Some((m, _)) = best_from_name
            && (rolled_nums.is_empty()
                || candidate_matches_ranges(Some(pool), m, &rolled_nums, &adv_bounds, catalyst))
        {
            return Some(m);
        }
    }

    // Stat-line lookup (also runs as fallback when affix-name candidate failed range validation!).
    let mut best_from_stat: Option<(&'a CraftMod, i32)> = None;
    if let Some(first_skel) = line_skels.first()
        && let Some((_, cand_indices, _)) = pool.stat_skeleton_lookup(first_skel)
    {
        let raw_cands: Vec<&'a CraftMod> = cand_indices
            .iter()
            .map(|&idx| &pool.mods[idx as usize])
            .filter(|m| pool.mod_slot(m) == hdr.slot)
            .collect();
        let pool_cands = filter_candidates_for_header_pool(&raw_cands, hdr);
        best_from_stat = pick_best_mod_candidate_scored(
            Some(pool),
            &pool_cands,
            &line_skels,
            Some(&line_skel_ids),
            &rolled_nums,
            &adv_bounds,
            tag_refs,
            ilvl,
            hdr.tier_rank,
            prefer_pool,
            catalyst,
            tier_cache,
        );
        if hdr.is_desecrated
            && pool_cands.len() < raw_cands.len()
            && best_from_stat
                .map(|(m, _)| {
                    !rolled_nums.is_empty()
                        && !candidate_matches_ranges(
                            Some(pool),
                            m,
                            &rolled_nums,
                            &adv_bounds,
                            catalyst,
                        )
                })
                .unwrap_or(true)
            && let Some(full_best) = pick_best_mod_candidate_scored(
                Some(pool),
                &raw_cands,
                &line_skels,
                Some(&line_skel_ids),
                &rolled_nums,
                &adv_bounds,
                tag_refs,
                ilvl,
                hdr.tier_rank,
                prefer_pool,
                catalyst,
                tier_cache,
            )
            && best_from_stat.map(|(_, s)| full_best.1 > s).unwrap_or(true)
        {
            best_from_stat = Some(full_best);
        }
    }

    match (best_from_name, best_from_stat) {
        (Some((mn, sn)), Some((ms, ss))) => {
            let n_ok =
                candidate_matches_ranges(Some(pool), mn, &rolled_nums, &adv_bounds, catalyst);
            let s_ok =
                candidate_matches_ranges(Some(pool), ms, &rolled_nums, &adv_bounds, catalyst);
            if s_ok && !n_ok {
                Some(ms)
            } else if n_ok && !s_ok {
                Some(mn)
            } else if ss > sn {
                Some(ms)
            } else {
                Some(mn)
            }
        }
        (Some((mn, _)), None) => Some(mn),
        (None, Some((ms, _))) => Some(ms),
        (None, None) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_plain_explicit_mods<'a>(
    sections: &[Vec<&str>],
    pool: Option<&'a CraftPool>,
    base_meta: Option<&CraftBase>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    strip_adv_ranges: bool,
    allow_multiline_merge: bool,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> (Vec<ResolvedCraftMod>, bool) {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut plain_slot_ambiguous = false;
    let mut cand_buf: Vec<&'a CraftMod> = Vec::new();
    let mut multi_buf: Vec<&'a CraftMod> = Vec::new();

    for sec in sections {
        let lines: Vec<&str> = sec
            .iter()
            .copied()
            .filter(|raw| {
                !is_balanced_reminder_line(raw)
                    && !(raw.starts_with('{') && raw.ends_with('}'))
            })
            .collect();
        let mut used = vec![false; lines.len()];

        // Precompute cleaned text, flags, skeletons, and skeleton IDs once per section line
        // so non-adjacent multi-line hybrid matching does zero redundant work.
        let line_meta: Vec<(&str, bool, bool, String, Option<u32>)> = lines
            .iter()
            .map(|&raw| {
                let (clean, f, d) = strip_trailing_mod_tags(raw);
                let skel = normalize_stat_skeleton(clean);
                let sid = pool.and_then(|p| p.stat_skeleton_id(&skel));
                (clean, f, d, skel, sid)
            })
            .collect();

        for i in 0..lines.len() {
            if used[i] {
                continue;
            }
            let raw = lines[i];
            if is_unrevealed_desecrated_line(raw) {
                used[i] = true;
                let low = raw.to_ascii_lowercase();
                let slot = if low.contains("prefix") {
                    AffixSlot::Prefix
                } else if low.contains("suffix") {
                    AffixSlot::Suffix
                } else {
                    AffixSlot::Unknown
                };
                out.push(ResolvedCraftMod {
                    index: out.len(),
                    mod_id: None,
                    group: "UnrevealedDesecrated".to_string(),
                    slot,
                    affix_name: None,
                    tier_rank: None,
                    tier_ilvl: None,
                    is_fractured: false,
                    is_desecrated: true,
                    is_unrevealed_desecrated: true,
                    is_bloodmarked: false,
                    grants_skill: false,
                    mod_tags: vec!["unveiled_mod".to_string()],
                    added_tags: Vec::new(),
                    line: raw.to_string(),
                });
                continue;
            }

            let (clean_first, is_fractured, is_desecrated, ref first_skel, _) = line_meta[i];
            let prefer_pool = if is_desecrated {
                Some(ModPoolKind::Veiled)
            } else {
                None
            };

            let first_lookup = pool.and_then(|p| p.stat_skeleton_lookup(first_skel));

            // 1) Try merging contiguous adjacent unused lines (k = 3, then k = 2) ONLY when
            //    `allow_multiline_merge` is enabled (skipped on plain Ctrl+C Magic items so
            //    `refine_magic_mods_from_title` merges true 2/3-line Magic hybrids authoritatively)
            //    AND the first line's skeleton bucket contains at least one multi-line `CraftMod`.
            let mut merged_match: Option<(Vec<usize>, BestCandidateMatch<'a>, String)> = None;
            if allow_multiline_merge
                && let (Some(p), Some((first_skel_id, first_cands_idx, true))) = (pool, first_lookup)
            {
                let max_k = 3usize.min(lines.len() - i);
                for k in (2..=max_k).rev() {
                    if (0..k).any(|off| {
                        let idx = i + off;
                        used[idx]
                            || is_unrevealed_desecrated_line(lines[idx])
                            || line_meta[idx].1 != is_fractured
                            || line_meta[idx].2 != is_desecrated
                    }) {
                        continue;
                    }
                    let idxs: Vec<usize> = (i..i + k).collect();
                    let cleans: Vec<&str> = idxs.iter().map(|&idx| line_meta[idx].0).collect();
                    let skels: Vec<String> = idxs.iter().map(|&idx| line_meta[idx].3.clone()).collect();
                    let skel_ids: Vec<Option<u32>> = idxs.iter().map(|&idx| line_meta[idx].4).collect();
                    let nums: Vec<f64> = cleans
                        .iter()
                        .flat_map(|c| extract_rolled_numbers(c))
                        .collect();

                    multi_buf.clear();
                    for &midx in first_cands_idx {
                        let m = &p.mods[midx as usize];
                        if m.stats.len() != k {
                            continue;
                        }
                        if let Some(m_sids) = p.mod_stat_skel_ids(m) {
                            let skel_eq = m_sids.len() == k
                                && m_sids
                                    .iter()
                                    .zip(skel_ids.iter())
                                    .all(|(&msid, &lsid)| lsid == Some(msid));
                            if !skel_eq {
                                continue;
                            }
                        }
                        // Only merge numeric hybrids when rolled values fit a single multi-line tier.
                        if nums.is_empty()
                            || mod_stat_ranges_contain_scaled(Some(p), m, &nums, catalyst)
                        {
                            multi_buf.push(m);
                        }
                    }

                    if let Some(best) = pick_best_mod_candidate_detailed(
                        Some(p),
                        &multi_buf,
                        &skels,
                        Some(&skel_ids),
                        &nums,
                        &[],
                        &tag_refs,
                        ilvl,
                        None,
                        prefer_pool,
                        catalyst,
                        tier_cache,
                    ) {
                        let joined = if strip_adv_ranges {
                            cleans
                                .iter()
                                .map(|c| strip_advanced_value_ranges(c))
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            cleans.join("\n")
                        };
                        merged_match = Some((idxs, best, joined));
                        break;
                    }
                }

                // 2) R02-07: Non-adjacent multi-line hybrid matching when contiguous match misses
                //    (e.g. another stat line sits between `% increased Physical Damage` and `+Accuracy`).
                if merged_match.is_none() {
                    let mut best_nonadj: Option<(Vec<usize>, BestCandidateMatch<'a>, String)> = None;
                    for k in [3usize, 2usize] {
                        for &midx in first_cands_idx {
                            let m = &p.mods[midx as usize];
                            if m.stats.len() != k
                                || !p.is_mod_eligible(m, &tag_refs)
                                || (ilvl > 0 && m.level > ilvl)
                            {
                                continue;
                            }
                            let Some(m_sids) = p.mod_stat_skel_ids(m) else {
                                continue;
                            };
                            if m_sids.len() != k {
                                continue;
                            }
                            let Some(pos_first) = m_sids.iter().position(|&sid| sid == first_skel_id)
                            else {
                                continue;
                            };
                            let mut matched_idxs = vec![usize::MAX; k];
                            matched_idxs[pos_first] = i;
                            let mut ok = true;
                            for (slot_pos, &want_sid) in m_sids.iter().enumerate() {
                                if slot_pos == pos_first {
                                    continue;
                                }
                                if let Some(j) = ((i + 1)..lines.len()).find(|&j| {
                                    !used[j]
                                        && !matched_idxs.contains(&j)
                                        && !is_unrevealed_desecrated_line(lines[j])
                                        && line_meta[j].1 == is_fractured
                                        && line_meta[j].2 == is_desecrated
                                        && line_meta[j].4 == Some(want_sid)
                                }) {
                                    matched_idxs[slot_pos] = j;
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if !ok {
                                continue;
                            }
                            let ordered_cleans: Vec<&str> =
                                matched_idxs.iter().map(|&idx| line_meta[idx].0).collect();
                            let ordered_nums: Vec<f64> = ordered_cleans
                                .iter()
                                .flat_map(|c| extract_rolled_numbers(c))
                                .collect();
                            if !ordered_nums.is_empty()
                                && !mod_stat_ranges_contain_scaled(Some(p), m, &ordered_nums, catalyst)
                            {
                                continue;
                            }
                            let ordered_skels: Vec<String> = matched_idxs
                                .iter()
                                .map(|&idx| line_meta[idx].3.clone())
                                .collect();
                            let ordered_sids: Vec<Option<u32>> = matched_idxs
                                .iter()
                                .map(|&idx| line_meta[idx].4)
                                .collect();
                            // Collect all candidates in `first_cands_idx` matching this exact stat tuple
                            // so ties across tiers are detected accurately!
                            multi_buf.clear();
                            for &cidx in first_cands_idx {
                                let cm = &p.mods[cidx as usize];
                                if cm.stats.len() == k
                                    && p.mod_stat_skel_ids(cm) == Some(m_sids)
                                    && (ordered_nums.is_empty()
                                        || mod_stat_ranges_contain_scaled(
                                            Some(p),
                                            cm,
                                            &ordered_nums,
                                            catalyst,
                                        ))
                                {
                                    multi_buf.push(cm);
                                }
                            }
                            if let Some(best) = pick_best_mod_candidate_detailed(
                                Some(p),
                                &multi_buf,
                                &ordered_skels,
                                Some(&ordered_sids),
                                &ordered_nums,
                                &[],
                                &tag_refs,
                                ilvl,
                                None,
                                prefer_pool,
                                catalyst,
                                tier_cache,
                            ) {
                                let joined = if strip_adv_ranges {
                                    ordered_cleans
                                        .iter()
                                        .map(|c| strip_advanced_value_ranges(c))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                } else {
                                    ordered_cleans.join("\n")
                                };
                                if best_nonadj
                                    .as_ref()
                                    .is_none_or(|(_, prev, _)| best.score > prev.score)
                                {
                                    best_nonadj = Some((matched_idxs, best, joined));
                                }
                            }
                        }
                        if best_nonadj.is_some() {
                            break;
                        }
                    }
                    merged_match = best_nonadj;
                }
            }

            let (clean_owned, matched_detail) = if let Some((idxs, best, joined)) = merged_match {
                for idx in idxs {
                    used[idx] = true;
                }
                (joined, Some(best))
            } else {
                used[i] = true;
                let single = if let (Some(p), Some((first_skel_id, first_cands_idx, _))) =
                    (pool, first_lookup)
                {
                    cand_buf.clear();
                    cand_buf.extend(first_cands_idx.iter().map(|&idx| &p.mods[idx as usize]));
                    let skels = std::slice::from_ref(first_skel);
                    let skel_ids = [Some(first_skel_id)];
                    let nums = extract_rolled_numbers(clean_first);
                    let adv_bounds = if strip_adv_ranges {
                        extract_advanced_bounds(clean_first)
                    } else {
                        Vec::new()
                    };
                    pick_best_mod_candidate_detailed(
                        Some(p),
                        &cand_buf,
                        skels,
                        Some(&skel_ids),
                        &nums,
                        &adv_bounds,
                        &tag_refs,
                        ilvl,
                        None,
                        prefer_pool,
                        catalyst,
                        tier_cache,
                    )
                } else {
                    None
                };
                let display = if strip_adv_ranges {
                    strip_advanced_value_ranges(clean_first)
                } else {
                    clean_first.to_string()
                };
                (display, single)
            };

            let matched = matched_detail.as_ref().map(|d| d.best);
            let disagrees_on_level =
                !strip_adv_ranges && matched_detail.as_ref().is_some_and(|d| d.disagrees_on_level);
            let disagrees_on_slot =
                !strip_adv_ranges && matched_detail.as_ref().is_some_and(|d| d.disagrees_on_slot);
            if disagrees_on_slot {
                plain_slot_ambiguous = true;
            }

            let clean_low = clean_owned.to_ascii_lowercase();
            let looks_trigger = line_looks_like_bloodmarked_trigger(&clean_low);
            let is_base_imp_skill = is_base_implicit_granted_skill(&clean_owned, base_meta);
            let is_bloodmarked = matched
                .map(|m| m.pool == ModPoolKind::Bloodmarked)
                .unwrap_or(false)
                || clean_low.contains("bloodmarked")
                || (!is_base_imp_skill
                    && clean_owned.starts_with("Grants Skill:")
                    && !clean_owned.contains("Level "))
                || looks_trigger;
            let grants_skill = matched.map(CraftMod::grants_skill).unwrap_or_else(|| {
                (!is_base_imp_skill && clean_low.contains("grants skill:")) || looks_trigger
            });

            let (mod_id, group, slot, affix_name, tier_ilvl, mod_tags, added_tags) =
                if let Some(m) = matched {
                    let pool_mod_tags = match pool {
                        Some(p) => p.mod_tags_iter(m).map(str::to_string).collect(),
                        None => m.mod_tags.clone(),
                    };
                    let pool_added_tags = match pool {
                        Some(p) => p.mod_added_tags_iter(m).map(str::to_string).collect(),
                        None => m.added_tags.clone(),
                    };
                    let slot = if disagrees_on_slot {
                        AffixSlot::Unknown
                    } else {
                        pool.map_or_else(|| m.slot(), |p| p.mod_slot(m))
                    };
                    (
                        if disagrees_on_level || disagrees_on_slot {
                            None
                        } else {
                            Some(m.id.clone())
                        },
                        if disagrees_on_slot {
                            String::new()
                        } else {
                            m.group.clone()
                        },
                        slot,
                        if m.name.is_empty() || disagrees_on_level || disagrees_on_slot {
                            None
                        } else {
                            Some(m.name.clone())
                        },
                        if disagrees_on_level || disagrees_on_slot {
                            None
                        } else {
                            Some(m.level)
                        },
                        pool_mod_tags,
                        pool_added_tags,
                    )
                } else {
                    (
                        None,
                        String::new(),
                        heuristic_slot_from_line(&clean_owned),
                        None,
                        None,
                        Vec::new(),
                        Vec::new(),
                    )
                };

            let tier_rank = if disagrees_on_level || disagrees_on_slot {
                None
            } else {
                matched.and_then(|m| {
                    pool.and_then(|p| candidate_tier_rank_in_pool(p, m, &tag_refs, tier_cache))
                })
            };

            out.push(ResolvedCraftMod {
                index: out.len(),
                mod_id,
                group,
                slot,
                affix_name,
                tier_rank,
                tier_ilvl,
                is_fractured,
                is_desecrated,
                is_unrevealed_desecrated: false,
                is_bloodmarked,
                grants_skill,
                mod_tags,
                added_tags,
                line: clean_owned,
            });
        }
    }

    (out, plain_slot_ambiguous)
}

fn candidate_tier_rank_in_pool<'a>(
    pool: &'a CraftPool,
    m: &'a CraftMod,
    tag_refs: &HashSet<&str>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<u8> {
    if m.group.is_empty() {
        return None;
    }
    let m_slot = pool.mod_slot(m);
    let key = (m.pool, m.group.as_str(), m_slot);
    let mask = *tier_cache.entry(key).or_insert_with(|| {
        let mut bits = [0u128; 2];
        for &idx in pool.mods_in_group_indices(&m.group) {
            let other = &pool.mods[idx as usize];
            if other.pool == m.pool
                && pool.mod_slot(other) == m_slot
                && pool.is_mod_eligible(other, tag_refs)
            {
                let lvl = other.level;
                bits[(lvl >> 7) as usize] |= 1u128 << (lvl & 127);
            }
        }
        bits
    });
    if mask == [0, 0] {
        return None;
    }
    let lvl = m.level;
    let present = (mask[(lvl >> 7) as usize] & (1u128 << (lvl & 127))) != 0;
    if !present {
        return None;
    }
    let higher = if lvl < 128 {
        let hi0 = if lvl == 127 {
            0
        } else {
            (mask[0] >> (lvl + 1)).count_ones()
        };
        hi0 + mask[1].count_ones()
    } else {
        let s = lvl - 128;
        if s == 127 {
            0
        } else {
            (mask[1] >> (s + 1)).count_ones()
        }
    };
    Some((higher + 1).min(u8::MAX as u32) as u8)
}

struct BestCandidateMatch<'a> {
    best: &'a CraftMod,
    score: i32,
    disagrees_on_level: bool,
    disagrees_on_slot: bool,
}

#[allow(clippy::too_many_arguments)]
fn pick_best_mod_candidate_scored<'a>(
    pool: Option<&'a CraftPool>,
    cands: &[&'a CraftMod],
    line_skels: &[String],
    line_skel_ids: Option<&[Option<u32>]>,
    rolled_nums: &[f64],
    adv_bounds: &[(f64, f64)],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    want_tier_rank: Option<u8>,
    prefer_pool: Option<ModPoolKind>,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<(&'a CraftMod, i32)> {
    pick_best_mod_candidate_detailed(
        pool,
        cands,
        line_skels,
        line_skel_ids,
        rolled_nums,
        adv_bounds,
        tag_refs,
        ilvl,
        want_tier_rank,
        prefer_pool,
        catalyst,
        tier_cache,
    )
    .map(|d| (d.best, d.score))
}

#[allow(clippy::too_many_arguments)]
fn pick_best_mod_candidate_detailed<'a>(
    pool: Option<&'a CraftPool>,
    cands: &[&'a CraftMod],
    line_skels: &[String],
    line_skel_ids: Option<&[Option<u32>]>,
    rolled_nums: &[f64],
    adv_bounds: &[(f64, f64)],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    want_tier_rank: Option<u8>,
    prefer_pool: Option<ModPoolKind>,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<BestCandidateMatch<'a>> {
    if cands.is_empty() {
        return None;
    }
    let mut best: Option<BestCandidateMatch<'a>> = None;
    for &m in cands {
        let mut score: i32 = 0;

        let (all_match, any_match, same_len) = if let (Some(p), Some(lids)) = (pool, line_skel_ids)
            && let Some(mids) = p.mod_stat_skel_ids(m)
        {
            let all = !lids.is_empty()
                && lids
                    .iter()
                    .all(|&lid| lid.is_some_and(|id| mids.contains(&id)));
            let any = if all {
                true
            } else {
                lids.iter()
                    .any(|&lid| lid.is_some_and(|id| mids.contains(&id)))
            };
            (all, any, mids.len() == lids.len())
        } else {
            let mod_skels: Vec<String> = m
                .stats
                .iter()
                .map(|s| normalize_stat_skeleton(s))
                .collect();
            let all = !line_skels.is_empty()
                && line_skels
                    .iter()
                    .all(|ls| mod_skels.iter().any(|ms| ms == ls));
            let any = if all {
                true
            } else {
                line_skels
                    .iter()
                    .any(|ls| mod_skels.iter().any(|ms| ms == ls))
            };
            (all, any, mod_skels.len() == line_skels.len())
        };

        if all_match {
            score += 40;
            if same_len {
                score += 15;
            }
        } else if any_match {
            score += 15;
        } else {
            continue;
        }

        let is_elig = match pool {
            Some(p) => p.is_mod_eligible(m, tag_refs),
            None => is_mod_eligible_ordered(m, tag_refs),
        };
        if is_elig {
            score += 30;
        }
        if ilvl == 0 || m.level <= ilvl {
            score += 10;
        }
        if !adv_bounds.is_empty() && mod_stat_ranges_exact_match(pool, m, adv_bounds, catalyst) {
            score += 80;
        }
        if !rolled_nums.is_empty()
            && mod_stat_ranges_contain_scaled(pool, m, rolled_nums, catalyst)
        {
            score += 50;
        }
        if let (Some(want_rank), Some(p)) = (want_tier_rank, pool)
            && let Some(cand_rank) = candidate_tier_rank_in_pool(p, m, tag_refs, tier_cache)
        {
            if cand_rank == want_rank {
                score += 12;
            } else {
                let diff = cand_rank.abs_diff(want_rank).min(4) as i32;
                score -= diff * 2;
            }
        }
        if let Some(pp) = prefer_pool
            && m.pool == pp
        {
            score += 15;
        }
        // Prefer Item/Veiled/Bloodmarked over Corrupted/auxiliary pools for explicit matching.
        match m.pool {
            ModPoolKind::Item => score += 8,
            ModPoolKind::Veiled | ModPoolKind::Bloodmarked => score += 6,
            ModPoolKind::Jewel => score += 4,
            ModPoolKind::Corrupted => score -= 10,
            ModPoolKind::Flask
            | ModPoolKind::Charm
            | ModPoolKind::AssassinCoin
            | ModPoolKind::Unknown => score -= 5,
        }

        let m_slot = pool.map_or_else(|| m.slot(), |p| p.mod_slot(m));
        match &mut best {
            None => {
                best = Some(BestCandidateMatch {
                    best: m,
                    score,
                    disagrees_on_level: false,
                    disagrees_on_slot: false,
                });
            }
            Some(cur) if score > cur.score => {
                *cur = BestCandidateMatch {
                    best: m,
                    score,
                    disagrees_on_level: false,
                    disagrees_on_slot: false,
                };
            }
            Some(cur) if score == cur.score => {
                let cur_slot = pool.map_or_else(|| cur.best.slot(), |p| p.mod_slot(cur.best));
                if m.level != cur.best.level {
                    cur.disagrees_on_level = true;
                }
                if m_slot != cur_slot {
                    cur.disagrees_on_slot = true;
                }
            }
            _ => {}
        }
    }
    best
}

fn mod_stat_ranges_exact_match(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    adv_bounds: &[(f64, f64)],
    catalyst: Option<(u8, &str)>,
) -> bool {
    let cat_q = catalyst.and_then(|(q, kind)| {
        (q > 0 && mod_matches_catalyst(pool, m, kind)).then_some(q)
    });
    let check_exact = |(l1, h1): (f64, f64), (l2, h2): (f64, f64)| -> bool {
        let (a1, b1) = if let Some(q) = cat_q {
            scale_range_for_catalyst((l1, h1), q)
        } else if l1 <= h1 {
            (l1, h1)
        } else {
            (h1, l1)
        };
        let (a2, b2) = if l2 <= h2 { (l2, h2) } else { (h2, l2) };
        let tol = if cat_q.is_some() { 0.05 } else { 0.01 };
        (a1 - a2).abs() <= tol && (b1 - b2).abs() <= tol
    };
    if let Some(p) = pool
        && let Some(ranges) = p.mod_stat_ranges(m)
    {
        if ranges.is_empty() || ranges.len() != adv_bounds.len() {
            return false;
        }
        return ranges
            .iter()
            .zip(adv_bounds.iter())
            .all(|(&(l1, h1), &b2)| check_exact((f64::from(l1), f64::from(h1)), b2));
    }
    let ranges: Vec<(f64, f64)> = m
        .stats
        .iter()
        .flat_map(|s| extract_template_ranges(s))
        .collect();
    if ranges.is_empty() || ranges.len() != adv_bounds.len() {
        return false;
    }
    ranges
        .iter()
        .zip(adv_bounds.iter())
        .all(|(&r1, &b2)| check_exact(r1, b2))
}

fn extract_advanced_bounds(line: &str) -> Vec<(f64, f64)> {
    let (trimmed, _, _) = strip_trailing_mod_tags(line);
    let mut out = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = trimmed[i + 1..].find(')')
        {
            let inner = &trimmed[i + 1..i + 1 + close_rel];
            if let Some((a, b)) = split_range_pair(inner) {
                out.push((a, b));
                i += close_rel + 2;
                continue;
            } else if let Ok(v) = inner.trim().parse::<f64>()
                && v.is_finite()
            {
                out.push((v, v));
                i += close_rel + 2;
                continue;
            }
        }
        if bytes[i].is_ascii_digit() {
            let start = if is_leading_negative_sign(bytes, i) {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let num_val = trimmed[start..i].parse::<f64>().ok();
            // If immediately followed by `(<lo>-<hi>)` or `(<val>)`, emit the bound range!
            if i < bytes.len()
                && bytes[i] == b'('
                && let Some(close_rel) = trimmed[i + 1..].find(')')
            {
                let inner = &trimmed[i + 1..i + 1 + close_rel];
                if let Some((a, b)) = split_range_pair(inner) {
                    out.push((a, b));
                    i += close_rel + 2;
                    continue;
                } else if let Ok(v) = inner.trim().parse::<f64>()
                    && v.is_finite()
                {
                    out.push((v, v));
                    i += close_rel + 2;
                    continue;
                }
            }
            if let Some(v) = num_val {
                out.push((v, v));
            }
            continue;
        }
        i += 1;
    }
    out
}

#[inline]
fn is_leading_negative_sign(bytes: &[u8], digit_idx: usize) -> bool {
    digit_idx > 0
        && bytes[digit_idx - 1] == b'-'
        && (digit_idx == 1 || !bytes[digit_idx - 2].is_ascii_alphanumeric())
}

/// Returns `true` if `m` is boosted by a PoE 2 Catalyst of `cat_kind` (e.g., `"Life Modifiers"`,
/// `"Fire Modifiers"`, `"Attack Modifiers"`, `"Defence Modifiers"`, `"Attribute Modifiers"`).
fn mod_matches_catalyst(pool: Option<&CraftPool>, m: &CraftMod, cat_kind: &str) -> bool {
    // Unscalable modifiers (e.g., `+N to Level of all ... Skills`) are never scaled by Catalysts.
    if m.stats.iter().any(|s| {
        let low = s.to_ascii_lowercase();
        low.contains("to level of") || low.contains("unscalable") || low.contains("cannot ")
    }) {
        return false;
    }

    let ck = cat_kind.trim().to_ascii_lowercase();
    let want_tags: &[&str] = if ck.contains("life and mana") {
        &["life", "mana"]
    } else if ck.contains("life") {
        &["life"]
    } else if ck.contains("mana") {
        &["mana"]
    } else if ck.contains("defence") || ck.contains("defense") {
        &["defences", "armour", "evasion", "energy_shield"]
    } else if ck.contains("physical") {
        &["physical", "physical_damage"]
    } else if ck.contains("fire") {
        &["fire", "fire_resistance"]
    } else if ck.contains("cold") {
        &["cold", "cold_resistance"]
    } else if ck.contains("lightning") {
        &["lightning", "lightning_resistance"]
    } else if ck.contains("chaos") {
        &["chaos", "chaos_damage", "chaos_resistance"]
    } else if ck.contains("elemental") {
        &[
            "elemental",
            "fire",
            "cold",
            "lightning",
            "elemental_damage",
            "elemental_resistance",
            "fire_resistance",
            "cold_resistance",
            "lightning_resistance",
        ]
    } else if ck.contains("resistance") {
        &[
            "resistance",
            "elemental_resistance",
            "fire_resistance",
            "cold_resistance",
            "lightning_resistance",
            "chaos_resistance",
        ]
    } else if ck.contains("attack") {
        &["attack"]
    } else if ck.contains("caster") {
        &["caster", "caster_damage", "caster_speed", "caster_critical"]
    } else if ck.contains("speed") {
        &["speed", "caster_speed"]
    } else if ck.contains("attribute") {
        &["attribute"]
    } else if ck.contains("critical") {
        &["critical", "caster_critical"]
    } else if ck.contains("minion") {
        &["minion", "minion_damage", "minion_speed"]
    } else if ck.contains("gem") || ck.contains("skill") {
        &["gem"]
    } else {
        return false;
    };

    let mut has_any_mod_tag = false;
    let tag_hit = match pool {
        Some(p) => p.mod_tags_iter(m).any(|t| {
            has_any_mod_tag = true;
            want_tags.iter().any(|w| t.eq_ignore_ascii_case(w))
        }),
        None => m.mod_tags.iter().any(|t| {
            has_any_mod_tag = true;
            want_tags.iter().any(|w| t.eq_ignore_ascii_case(w))
        }),
    };
    if tag_hit {
        return true;
    }
    if has_any_mod_tag {
        return false;
    }

    // Fallback for test/untagged mods: inspect stat text directly.
    m.stats.iter().any(|s| {
        let low = s.to_ascii_lowercase();
        (want_tags.contains(&"life") && low.contains("life"))
            || (want_tags.contains(&"mana") && low.contains("mana"))
            || (want_tags.contains(&"defences")
                && (low.contains("armour")
                    || low.contains("evasion")
                    || low.contains("energy shield")))
            || (want_tags.contains(&"physical") && low.contains("physical"))
            || (want_tags.contains(&"fire") && low.contains("fire"))
            || (want_tags.contains(&"cold") && low.contains("cold"))
            || (want_tags.contains(&"lightning") && low.contains("lightning"))
            || (want_tags.contains(&"chaos") && low.contains("chaos"))
            || (want_tags.contains(&"resistance") && low.contains("resistance"))
            || (want_tags.contains(&"attack")
                && (low.contains("attack") || low.contains("accuracy")))
            || (want_tags.contains(&"caster") && (low.contains("spell") || low.contains("cast")))
            || (want_tags.contains(&"speed") && low.contains("speed"))
            || (want_tags.contains(&"attribute")
                && (low.contains("strength")
                    || low.contains("dexterity")
                    || low.contains("intelligence")
                    || low.contains("all attributes")))
            || (want_tags.contains(&"critical") && low.contains("critical"))
            || (want_tags.contains(&"minion") && low.contains("minion"))
    })
}

#[inline]
fn scale_trunc(v: f64, scale: f64) -> f64 {
    let prod = v * scale;
    if prod >= 0.0 {
        (prod + 1e-9).trunc()
    } else {
        (prod - 1e-9).trunc()
    }
}

/// Scales a modifier stat range `(lo, hi)` by Catalyst quality `q` (`1 + q/100`) using PoE 2's
/// integer truncation rule for integer-bounded stats (and proportional scaling for decimals).
#[inline]
fn scale_range_for_catalyst(r: (f64, f64), quality: u8) -> (f64, f64) {
    let (a, b) = if r.0 <= r.1 { r } else { (r.1, r.0) };
    let scale = 1.0 + f64::from(quality) / 100.0;
    if a.fract().abs() < 1e-6 && b.fract().abs() < 1e-6 {
        let sa = scale_trunc(a, scale);
        let sb = scale_trunc(b, scale);
        if sa <= sb { (sa, sb) } else { (sb, sa) }
    } else {
        let sa = a * scale;
        let sb = b * scale;
        if sa <= sb { (sa, sb) } else { (sb, sa) }
    }
}

fn mod_stat_ranges_contain_scaled(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    rolled_nums: &[f64],
    catalyst: Option<(u8, &str)>,
) -> bool {
    let cat_q = catalyst.and_then(|(q, kind)| {
        (q > 0 && mod_matches_catalyst(pool, m, kind)).then_some(q)
    });
    let check_pair = |(lo, hi): (f64, f64), val: f64| -> bool {
        let (a, b) = if let Some(q) = cat_q {
            scale_range_for_catalyst((lo, hi), q)
        } else if lo <= hi {
            (lo, hi)
        } else {
            (hi, lo)
        };
        let tol = if cat_q.is_some() { 0.05 } else { 0.01 };
        val >= a - tol && val <= b + tol
    };
    if let Some(p) = pool
        && let Some(ranges) = p.mod_stat_ranges(m)
    {
        if ranges.is_empty() || ranges.len() != rolled_nums.len() {
            return false;
        }
        return ranges
            .iter()
            .zip(rolled_nums.iter())
            .all(|(&(lo, hi), &val)| check_pair((f64::from(lo), f64::from(hi)), val));
    }
    let ranges: Vec<(f64, f64)> = m
        .stats
        .iter()
        .flat_map(|s| extract_template_ranges(s))
        .collect();
    if ranges.is_empty() || ranges.len() != rolled_nums.len() {
        return false;
    }
    ranges
        .iter()
        .zip(rolled_nums.iter())
        .all(|(&r, &val)| check_pair(r, val))
}

fn extract_template_ranges(stat: &str) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let bytes = stat.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = stat[i + 1..].find(')')
        {
            let inner = &stat[i + 1..i + 1 + close_rel];
            if let Some((a, b)) = split_range_pair(inner) {
                out.push((a, b));
                i += close_rel + 2;
                continue;
            }
        }
        if bytes[i].is_ascii_digit() {
            let start = if is_leading_negative_sign(bytes, i) {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = stat[start..i].parse::<f64>() {
                out.push((v, v));
            }
            continue;
        }
        i += 1;
    }
    out
}

fn split_range_pair(inner: &str) -> Option<(f64, f64)> {
    // Handle `10-20`, `-50-30`, and `-50 - -10` (skip leading `-` when finding separator `-`)
    let s = inner.trim();
    if s.is_empty() {
        return None;
    }
    let search_start = usize::from(s.starts_with('-'));
    let dash = s[search_start..].find('-')? + search_start;
    let a = s[..dash].trim().parse::<f64>().ok()?;
    let b = s[dash + 1..].trim().parse::<f64>().ok()?;
    if a.is_finite() && b.is_finite() {
        Some((a, b))
    } else {
        None
    }
}

fn extract_rolled_numbers(line: &str) -> Vec<f64> {
    let clean: Cow<'_, str> = if line.contains('(') {
        Cow::Owned(strip_advanced_value_ranges(line))
    } else {
        Cow::Borrowed(line)
    };
    let mut out = Vec::new();
    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = if is_leading_negative_sign(bytes, i) {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = clean[start..i].parse::<f64>() {
                out.push(v);
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Strips `Alt+Ctrl+C` parenthesized roll ranges like `95(80-99)` -> `95`, `(unscalable)` markers,
/// and trailing modifier source tags cleanly while preserving multi-byte UTF-8 characters.
pub fn strip_advanced_value_ranges(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = text[i + 1..].find(')')
        {
            let inner = text[i + 1..i + 1 + close_rel].trim();
            if inner.eq_ignore_ascii_case("unscalable") {
                let next_i = i + close_rel + 2;
                if out.ends_with(' ') && (next_i >= bytes.len() || text[next_i..].starts_with(' '))
                {
                    out.pop();
                }
                i = next_i;
                continue;
            }
            if i > 0
                && bytes[i - 1].is_ascii_digit()
                && !inner.is_empty()
                && inner
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'+' | b' '))
                && inner.bytes().any(|c| c.is_ascii_digit())
            {
                i += close_rel + 2;
                continue;
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    let (clean, _, _) = strip_trailing_mod_tags(&out);
    clean.to_string()
}

fn is_unrevealed_desecrated_line(line: &str) -> bool {
    let low = line.trim().to_ascii_lowercase();
    low == "desecrated prefix"
        || low == "desecrated suffix"
        || low == "desecrated modifier"
        || low.contains("unrevealed desecrated")
        || low.contains("desecrated prefix (unrevealed)")
        || low.contains("desecrated suffix (unrevealed)")
}

/// Finds a case-insensitive word-boundary match of `needle` inside `haystack`.
fn find_word_boundary_ci(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    let h_low = haystack.to_ascii_lowercase();
    let n_low = needle.to_ascii_lowercase();
    if n_low.is_empty() || n_low.len() > h_low.len() {
        return None;
    }
    let mut off = 0usize;
    while let Some(rel) = h_low[off..].find(&n_low) {
        let start = off + rel;
        let end = start + n_low.len();
        let left_ok = start == 0
            || haystack[..start]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
        let right_ok = end == haystack.len()
            || haystack[end..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace);
        if left_ok && right_ok {
            return Some((start, end));
        }
        off = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
        if off >= h_low.len() {
            break;
        }
    }
    None
}

/// Resolves a Magic item's exact Prefix and Suffix mods from its title
/// (e.g. `"Bully's Vagabond Armour of the Lizard"`, `"Bully's Fists of Stone of the Lizard"`,
/// renamed bases, Jewel/Flask/Charm, 3-line hybrids, and merged Prefix+Suffix Rarity)
/// using O(1) affix-name lookup and interned skeleton IDs.
#[allow(clippy::too_many_arguments)]
fn refine_magic_mods_from_title<'a>(
    item_name: &str,
    base_name: &str,
    explicit_mods: &mut Vec<ResolvedCraftMod>,
    pool: &'a CraftPool,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) {
    let base_trim = base_name.trim();
    if base_trim.is_empty() || explicit_mods.is_empty() {
        return;
    }
    let (title, lead_off) = CraftPool::strip_leading_qualifiers(item_name);
    if title.is_empty() {
        return;
    }
    let (base_start, base_end) =
        if let Some((_, s, e)) = pool.find_base_span_in_magic_name(item_name) {
            if s >= lead_off && e <= lead_off + title.len() {
                (s - lead_off, e - lead_off)
            } else {
                let Some(span) = find_word_boundary_ci(title, base_trim) else {
                    return;
                };
                span
            }
        } else {
            let Some(span) = find_word_boundary_ci(title, base_trim) else {
                return;
            };
            span
        };

    let prefix_name = title
        .get(..base_start)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let suffix_name = title
        .get(base_end..)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut stamped = vec![false; explicit_mods.len()];

    for (want_name_opt, want_slot) in [
        (prefix_name, AffixSlot::Prefix),
        (suffix_name, AffixSlot::Suffix),
    ] {
        let Some(want_name) = want_name_opt else {
            continue;
        };
        // P03-04 + R02-10: O(1) CSR lookup by affix name, covering Item, Jewel, Flask, and Charm pools!
        let cands: Vec<&'a CraftMod> = pool
            .find_mods_by_affix_name(want_name)
            .into_iter()
            .filter(|m| {
                matches!(
                    m.pool,
                    ModPoolKind::Item
                        | ModPoolKind::Jewel
                        | ModPoolKind::Flask
                        | ModPoolKind::Charm
                ) && pool.mod_slot(m) == want_slot
                    && pool.is_mod_eligible(m, &tag_refs)
                    && (ilvl == 0 || m.level <= ilvl)
            })
            .collect();
        if cands.is_empty() {
            continue;
        }

        // 1) Try matching an unstamped existing `ResolvedCraftMod` (single or already-merged multi-line).
        let mut applied = false;
        for (idx, rm) in explicit_mods.iter_mut().enumerate() {
            if stamped[idx] || rm.is_unrevealed_desecrated {
                continue;
            }
            let lines: Vec<&str> = rm
                .line
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let skel_ids: Vec<Option<u32>> = lines
                .iter()
                .map(|l| pool.stat_skeleton_id(&normalize_stat_skeleton(l)))
                .collect();
            let nums: Vec<f64> = lines
                .iter()
                .flat_map(|l| extract_rolled_numbers(l))
                .collect();
            if let Some(best) = pick_magic_title_candidate(pool, &cands, &skel_ids, &nums, catalyst)
            {
                stamp_resolved_from_craft_mod(rm, best, pool, &tag_refs, tier_cache);
                stamped[idx] = true;
                applied = true;
                break;
            }
        }
        if applied {
            continue;
        }

        // 2) R02-10: Support both 3-line and 2-line Magic hybrids parsed as separate unstamped lines!
        let unstamped_singles: Vec<(usize, Option<u32>)> = explicit_mods
            .iter()
            .enumerate()
            .filter(|&(idx, rm)| !stamped[idx] && !rm.is_unrevealed_desecrated && !rm.line.contains('\n'))
            .map(|(idx, rm)| {
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(&rm.line));
                (idx, sid)
            })
            .collect();

        let mut merged_multi: Option<(Vec<usize>, &'a CraftMod)> = None;
        for k in [3usize, 2usize] {
            if unstamped_singles.len() < k {
                continue;
            }
            let mut best_k: Option<(Vec<usize>, &'a CraftMod, i32)> = None;
            for &m in &cands {
                if m.stats.len() != k {
                    continue;
                }
                let Some(m_sids) = pool.mod_stat_skel_ids(m) else {
                    continue;
                };
                if m_sids.len() != k {
                    continue;
                }
                let mut picked: Vec<usize> = Vec::with_capacity(k);
                let mut ok = true;
                for &want_sid in m_sids {
                    if let Some(&(mod_idx, _)) = unstamped_singles
                        .iter()
                        .find(|&&(mi, sid)| sid == Some(want_sid) && !picked.contains(&mi))
                    {
                        picked.push(mod_idx);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                let nums: Vec<f64> = picked
                    .iter()
                    .flat_map(|&mi| extract_rolled_numbers(&explicit_mods[mi].line))
                    .collect();
                let mut score = 40;
                if !nums.is_empty()
                    && mod_stat_ranges_contain_scaled(Some(pool), m, &nums, catalyst)
                {
                    score += 60;
                }
                if best_k.as_ref().is_none_or(|(_, _, bs)| score > *bs) {
                    best_k = Some((picked, m, score));
                }
            }
            if let Some((picked, best_m, _)) = best_k {
                merged_multi = Some((picked, best_m));
                break;
            }
        }
        if let Some((picked, best_m)) = merged_multi {
            let merged_line = picked
                .iter()
                .map(|&mi| explicit_mods[mi].line.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let keep_idx = *picked.iter().min().unwrap();
            let mut to_remove: Vec<usize> = picked.into_iter().filter(|&mi| mi != keep_idx).collect();
            to_remove.sort_unstable_by(|a, b| b.cmp(a));
            explicit_mods[keep_idx].line = merged_line;
            stamp_resolved_from_craft_mod(
                &mut explicit_mods[keep_idx],
                best_m,
                pool,
                &tag_refs,
                tier_cache,
            );
            stamped[keep_idx] = true;
            for drop_idx in to_remove {
                explicit_mods.remove(drop_idx);
                stamped.remove(drop_idx);
            }
            continue;
        }

        // 3) R02-10: Merged same-stat Prefix+Suffix (e.g. Prefix Rarity + Suffix Rarity rendered as
        //    one combined line on a Magic Ring/Helmet): NEVER overwrite the already-stamped Prefix!
        //    Append the resolved Suffix mod so both slots and tiers are accurately tracked.
        if want_slot == AffixSlot::Suffix {
            let mut split_add: Option<(ResolvedCraftMod,)> = None;
            for (idx, rm) in explicit_mods.iter().enumerate() {
                if !stamped[idx] || rm.slot != AffixSlot::Prefix || rm.line.contains('\n') {
                    continue;
                }
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(&rm.line));
                let nums = extract_rolled_numbers(&rm.line);
                let pre_range = rm
                    .mod_id
                    .as_deref()
                    .and_then(|id| pool.find_mod(id))
                    .and_then(|pm| first_stat_range_of_scaled(pool, pm, 0, catalyst));
                let mut best_suf: Option<(&'a CraftMod, i32)> = None;
                for &m in &cands {
                    if m.stats.len() != 1 {
                        continue;
                    }
                    let Some(m_sids) = pool.mod_stat_skel_ids(m) else {
                        continue;
                    };
                    if m_sids.len() != 1 || sid != Some(m_sids[0]) {
                        continue;
                    }
                    let mut score = 40;
                    if let (Some(&val), Some(pr), Some(sr)) = (
                        nums.first(),
                        pre_range,
                        first_stat_range_of_scaled(pool, m, 0, catalyst),
                    ) && range_contains((pr.0 + sr.0, pr.1 + sr.1), val)
                    {
                        score += 60;
                    }
                    if best_suf.is_none_or(|(_, bs)| score > bs) {
                        best_suf = Some((m, score));
                    }
                }
                if let Some((suf_m, _)) = best_suf {
                    let mut new_rm = ResolvedCraftMod {
                        index: explicit_mods.len(),
                        mod_id: None,
                        group: String::new(),
                        slot: AffixSlot::Suffix,
                        affix_name: None,
                        tier_rank: None,
                        tier_ilvl: None,
                        is_fractured: rm.is_fractured,
                        is_desecrated: rm.is_desecrated,
                        is_unrevealed_desecrated: false,
                        is_bloodmarked: false,
                        grants_skill: suf_m.grants_skill(),
                        mod_tags: Vec::new(),
                        added_tags: Vec::new(),
                        line: rm.line.clone(),
                    };
                    stamp_resolved_from_craft_mod(&mut new_rm, suf_m, pool, &tag_refs, tier_cache);
                    split_add = Some((new_rm,));
                    break;
                }
            }
            if let Some((new_rm,)) = split_add {
                explicit_mods.push(new_rm);
                stamped.push(true);
            }
        }
    }
}

fn pick_magic_title_candidate<'a>(
    pool: &'a CraftPool,
    cands: &[&'a CraftMod],
    line_skel_ids: &[Option<u32>],
    rolled_nums: &[f64],
    catalyst: Option<(u8, &str)>,
) -> Option<&'a CraftMod> {
    let mut best: Option<(&'a CraftMod, i32)> = None;
    for &m in cands {
        if m.stats.len() != line_skel_ids.len() {
            continue;
        }
        let Some(m_sids) = pool.mod_stat_skel_ids(m) else {
            continue;
        };
        if m_sids.len() != line_skel_ids.len()
            || !m_sids
                .iter()
                .zip(line_skel_ids.iter())
                .all(|(&msid, &lsid)| lsid == Some(msid))
        {
            continue;
        }
        let mut score = 40;
        if !rolled_nums.is_empty()
            && mod_stat_ranges_contain_scaled(Some(pool), m, rolled_nums, catalyst)
        {
            score += 60;
        }
        if best.is_none_or(|(_, bs)| score > bs) {
            best = Some((m, score));
        }
    }
    best.map(|(m, _)| m)
}

fn stamp_resolved_from_craft_mod<'a>(
    rm: &mut ResolvedCraftMod,
    m: &'a CraftMod,
    pool: &'a CraftPool,
    tag_refs: &HashSet<&str>,
    tier_cache: &mut TierRankCache<'a>,
) {
    rm.mod_id = Some(m.id.clone());
    rm.group = m.group.clone();
    rm.slot = pool.mod_slot(m);
    rm.affix_name = if m.name.is_empty() {
        None
    } else {
        Some(m.name.clone())
    };
    rm.tier_ilvl = Some(m.level);
    rm.tier_rank = candidate_tier_rank_in_pool(pool, m, tag_refs, tier_cache);
    rm.mod_tags = pool.mod_tags_iter(m).map(str::to_string).collect();
    rm.added_tags = pool.mod_added_tags_iter(m).map(str::to_string).collect();
}

/// Detects genuine merged hybrid ambiguity on plain `Ctrl+C` Rare items (no `Alt`).
///
/// Uses an exact mod-pool decomposition solver (respecting `ilvl`, both `rare_max_prefixes`
/// and `rare_max_suffixes`, per-candidate `AffixSlot`, and Catalyst scaling) so unambiguous
/// Rares never nag for `Alt+Ctrl+C`, while truly ambiguous items stay strictly protected and
/// report exact `min_possible_ilvl` + `ambiguous_slot` (`None` when spanning both P & S).
fn detect_hybrid_ambiguity(
    mods: &[ResolvedCraftMod],
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> (bool, Option<String>, Option<u8>, Option<AffixSlot>, Vec<usize>) {
    let mut any_ambig = false;
    let mut min_possible_ilvl: Option<u8> = None;
    let mut any_unknown_min = false;
    let mut any_prefix_ambig = false;
    let mut any_suffix_ambig = false;
    let mut bounded_indices: Vec<usize> = Vec::new();

    let mut merge_ambig = |opt_min_lv: Option<u8>, opt_slot: Option<AffixSlot>, idxs: &[usize]| {
        any_ambig = true;
        match opt_min_lv {
            Some(lv) => {
                min_possible_ilvl = Some(min_possible_ilvl.map_or(lv, |cur| cur.min(lv)));
                for &id in idxs {
                    if !bounded_indices.contains(&id) {
                        bounded_indices.push(id);
                    }
                }
            }
            None => any_unknown_min = true,
        }
        match opt_slot {
            Some(AffixSlot::Prefix) => any_prefix_ambig = true,
            Some(AffixSlot::Suffix) => any_suffix_ambig = true,
            _ => {
                any_prefix_ambig = true;
                any_suffix_ambig = true;
            }
        }
    };

    // 1. Pool-backed overflow check: aggregate across ALL overflowing non-Desecrated,
    //    non-Essence-only mods (unscaling Catalyst-boosted rolls before checking ranges!).
    if let Some(p) = pool {
        let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
        for m in mods {
            if m.is_unrevealed_desecrated
                || m.is_desecrated
                || m.is_fractured
                || m.line.contains('\n')
                || m.mod_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("Essence"))
            {
                continue;
            }
            let nums = extract_rolled_numbers(&m.line);
            if nums.is_empty() {
                continue;
            }
            let skel = normalize_stat_skeleton(&m.line);
            let Some((_, cand_idxs, _)) = p.stat_skeleton_lookup(&skel) else {
                continue;
            };
            let mut saw_elig = false;
            let mut any_contained = false;
            for &idx in cand_idxs {
                let c = &p.mods[idx as usize];
                if c.pool != ModPoolKind::Item {
                    continue;
                }
                let fits_single_line = if c.stats.len() == 1 {
                    mod_stat_ranges_contain_scaled(Some(p), c, &nums, catalyst)
                } else {
                    // For multi-line hybrids sharing this stat line, check ONLY the matching stat's
                    // range so an unmerged 2nd line of a hybrid (e.g. `+55 Acc` fitting `41-60`)
                    // is NOT falsely flagged as overflowing!
                    nums.first().is_some_and(|&v| {
                        c.stats.iter().enumerate().any(|(si, st)| {
                            normalize_stat_skeleton(st) == skel
                                && first_stat_range_of_scaled(p, c, si, catalyst)
                                    .is_some_and(|r| range_contains(r, v))
                        })
                    })
                };
                let is_essence_only = !p.mod_has_positive_weight(c)
                    && (c.id.starts_with("Essence")
                        || c.name.eq_ignore_ascii_case("of the Essence")
                        || c.name.eq_ignore_ascii_case("Essence"));
                if is_essence_only {
                    if fits_single_line {
                        any_contained = true;
                        break;
                    }
                    continue;
                }
                if p.is_mod_eligible(c, &tag_refs) && (ilvl == 0 || c.level <= ilvl) {
                    saw_elig = true;
                    if fits_single_line {
                        any_contained = true;
                        break;
                    }
                }
            }
            if saw_elig && !any_contained {
                let (min_lvl, slot) = estimate_overflow_bounds(
                    p,
                    mods,
                    m,
                    &tag_refs,
                    ilvl,
                    rare_max_prefixes,
                    rare_max_suffixes,
                    catalyst,
                );
                merge_ambig(min_lvl, slot, &[m.index]);
            }
        }
    }

    // 2. Hybrid pair decomposition: dynamically derived from multi-line eligible pool mods when
    //    `pool` is loaded (covering all PoE 2 hybrids including `dex_int_armour`, Flat+% defence,
    //    Sceptre `% Spirit + Mana`, `+Acc + Light Radius`, `% Mana Regen + Light Radius`, and
    //    `% Armour/Eva/ES + Stun Threshold`), with expanded heuristic pairs when `pool` is `None`.
    let Some(p) = pool else {
        let classic_pairs = find_classic_hybrid_pairs(mods);
        if classic_pairs.is_empty() {
            return (false, None, None, None, Vec::new());
        }
        let mut p_hit = false;
        let mut s_hit = false;
        for pair in &classic_pairs {
            match pair.fallback_slot {
                Some(AffixSlot::Prefix) => p_hit = true,
                Some(AffixSlot::Suffix) => s_hit = true,
                _ => {
                    p_hit = true;
                    s_hit = true;
                }
            }
        }
        let slot = match (p_hit, s_hit) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        return (true, Some(HYBRID_ALT_CTRL_C_MSG.to_string()), None, slot, Vec::new());
    };

    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let candidate_pairs = find_pool_hybrid_pairs(p, mods, &tag_refs, ilvl);
    for pair in candidate_pairs {
        if let Some((pair_min_ilvl, pair_slot)) = solve_hybrid_pair_ambiguity(
            p,
            mods,
            &pair,
            &tag_refs,
            ilvl,
            rare_max_prefixes,
            rare_max_suffixes,
            catalyst,
        ) {
            merge_ambig(pair_min_ilvl, pair_slot, &[pair.idx_a, pair.idx_b]);
        }
    }

    if any_ambig {
        let final_min = if any_unknown_min {
            None
        } else {
            min_possible_ilvl
        };
        let final_slot = match (any_prefix_ambig, any_suffix_ambig) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        (
            true,
            Some(HYBRID_ALT_CTRL_C_MSG.to_string()),
            final_min,
            final_slot,
            if any_unknown_min {
                Vec::new()
            } else {
                bounded_indices
            },
        )
    } else {
        (false, None, None, None, Vec::new())
    }
}

struct HybridPairRef {
    /// Index of the mod carrying stat A.
    idx_a: usize,
    /// Index of the mod carrying stat B (`== idx_a` if already merged into one 2-line mod).
    idx_b: usize,
    line_a: String,
    line_b: String,
    /// Conservative slot hint used only when `CraftPool` is unavailable (`None`).
    fallback_slot: Option<AffixSlot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum HybridFamilyKey<'a> {
    Group(&'a str),
    Skels(Vec<u32>),
}

fn hybrid_family_key<'a>(pool: &'a CraftPool, c: &'a CraftMod) -> HybridFamilyKey<'a> {
    if !c.group.is_empty() {
        HybridFamilyKey::Group(c.group.as_str())
    } else {
        let mut sids = pool
            .mod_stat_skel_ids(c)
            .map(<[u32]>::to_vec)
            .unwrap_or_default();
        sids.sort_unstable();
        HybridFamilyKey::Skels(sids)
    }
}

fn all_other_sids_present(
    m_sids: &[u32],
    fixed_mod_positions: &[usize],
    fixed_entry_indices: &[usize],
    entry_sids: &[Option<u32>],
) -> bool {
    let mut used_entries: Vec<usize> = fixed_entry_indices.to_vec();
    for (k, &want_sid) in m_sids.iter().enumerate() {
        if fixed_mod_positions.contains(&k) {
            continue;
        }
        if want_sid == 0 {
            return false;
        }
        if let Some(pos) = entry_sids
            .iter()
            .enumerate()
            .position(|(ei, &sid)| !used_entries.contains(&ei) && sid == Some(want_sid))
        {
            used_entries.push(pos);
        } else {
            return false;
        }
    }
    true
}

/// Dynamically discovers all unordered pairs of non-fractured, non-desecrated item sublines
/// that share an eligible 2+ stat `ModPoolKind::Item` hybrid in `pool` at `<= ilvl` (verifying
/// that all sibling stat skeletons of 3-stat hybrids also exist on the item).
fn find_pool_hybrid_pairs(
    pool: &CraftPool,
    mods: &[ResolvedCraftMod],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
) -> Vec<HybridPairRef> {
    let mut entries: Vec<(usize, String, Option<u32>)> = Vec::new();
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.lines() {
            let t = sub.trim();
            if !t.is_empty() {
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(t));
                entries.push((m.index, t.to_string(), sid));
            }
        }
    }
    let entry_sids: Vec<Option<u32>> = entries.iter().map(|e| e.2).collect();

    let mut pairs = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for i in 0..entries.len() {
        let (mi_a, ref raw_a, sid_a_opt) = entries[i];
        let Some(sid_a) = sid_a_opt else {
            continue;
        };
        let skel_a = normalize_stat_skeleton(raw_a);
        let Some((_, idxs, true)) = pool.stat_skeleton_lookup(&skel_a) else {
            continue;
        };
        for &midx in idxs {
            let c = &pool.mods[midx as usize];
            if c.pool != ModPoolKind::Item
                || c.stats.len() < 2
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            let Some(m_sids) = pool.mod_stat_skel_ids(c) else {
                continue;
            };
            if m_sids.len() != c.stats.len() {
                continue;
            }
            let Some(pos_a) = m_sids.iter().position(|&s| s == sid_a) else {
                continue;
            };
            if !all_other_sids_present(m_sids, &[pos_a], &[i], &entry_sids) {
                continue;
            }
            for (k, &other_sid) in m_sids.iter().enumerate() {
                if k == pos_a || other_sid == 0 {
                    continue;
                }
                for (j, entry_b) in entries.iter().enumerate().skip(i + 1) {
                    if entry_b.2 == Some(other_sid) && seen.insert((i, j)) {
                        pairs.push(HybridPairRef {
                            idx_a: mi_a,
                            idx_b: entry_b.0,
                            line_a: raw_a.clone(),
                            line_b: entry_b.1.clone(),
                            fallback_slot: None,
                        });
                    }
                }
            }
        }
    }
    pairs
}

fn find_classic_hybrid_pairs(mods: &[ResolvedCraftMod]) -> Vec<HybridPairRef> {
    // Flatten `(mod_index, subline)` across non-fractured, non-desecrated explicit lines.
    let mut entries: Vec<(usize, String, String)> = Vec::new();
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.lines() {
            let t = sub.trim();
            if !t.is_empty() {
                entries.push((m.index, t.to_string(), t.to_ascii_lowercase()));
            }
        }
    }

    let mut pairs = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for (i, (mi_a, raw_a, low_a)) in entries.iter().enumerate() {
        let family = if low_a.contains("% increased physical damage") {
            1u8
        } else if low_a.contains("% increased armour")
            || low_a.contains("% increased evasion")
            || low_a.contains("% increased energy shield")
        {
            2u8
        } else if low_a.contains("more spell damage") || low_a.contains("increased spell damage") {
            3u8
        } else if low_a.contains("% increased spirit") {
            4u8
        } else if low_a.contains("to accuracy rating") {
            5u8
        } else if low_a.contains("increased mana regeneration") {
            6u8
        } else {
            0u8
        };
        if family == 0 {
            continue;
        }
        for (j, (mi_b, raw_b, low_b)) in entries.iter().enumerate() {
            if i == j {
                continue;
            }
            let (matches_b, slot_hint) = match family {
                1 => (low_b.contains("to accuracy rating"), None),
                2 => {
                    if low_b.contains("to stun threshold") {
                        (true, None) // Spans Prefix hybrid & Suffix standalone Stun Threshold
                    } else if low_b.contains("to maximum life")
                        || low_b.contains("to maximum mana")
                        || low_b.contains("to spirit")
                        || low_b.contains("to armour")
                        || low_b.contains("to evasion rating")
                        || low_b.contains("to maximum energy shield")
                    {
                        (true, Some(AffixSlot::Prefix))
                    } else {
                        (false, None)
                    }
                }
                3 | 4 => (low_b.contains("to maximum mana"), Some(AffixSlot::Prefix)),
                5 | 6 => (low_b.contains("increased light radius"), Some(AffixSlot::Suffix)),
                _ => (false, None),
            };
            let key = (i.min(j), i.max(j));
            if matches_b && seen.insert(key) {
                pairs.push(HybridPairRef {
                    idx_a: *mi_a,
                    idx_b: *mi_b,
                    line_a: raw_a.clone(),
                    line_b: raw_b.clone(),
                    fallback_slot: slot_hint,
                });
            }
        }
    }
    pairs
}

fn first_stat_range_of(pool: &CraftPool, m: &CraftMod, stat_idx: usize) -> Option<(f64, f64)> {
    if let Some(ranges) = pool.mod_stat_ranges(m)
        && let Some(&(lo, hi)) = ranges.get(stat_idx)
    {
        let (a, b) = (f64::from(lo), f64::from(hi));
        return Some(if a <= b { (a, b) } else { (b, a) });
    }
    let st = m.stats.get(stat_idx)?;
    let rs = extract_template_ranges(st);
    let &(a, b) = rs.first()?;
    Some(if a <= b { (a, b) } else { (b, a) })
}

fn first_stat_range_of_scaled(
    pool: &CraftPool,
    m: &CraftMod,
    stat_idx: usize,
    catalyst: Option<(u8, &str)>,
) -> Option<(f64, f64)> {
    let raw = first_stat_range_of(pool, m, stat_idx)?;
    if let Some((q, kind)) = catalyst
        && q > 0
        && mod_matches_catalyst(Some(pool), m, kind)
    {
        return Some(scale_range_for_catalyst(raw, q));
    }
    Some(raw)
}

#[inline]
fn range_contains(r: (f64, f64), val: f64) -> bool {
    val >= r.0 - 0.05 && val <= r.1 + 0.05
}

#[inline]
fn fits_slots(slots: &[AffixSlot], avail_p: u8, avail_s: u8) -> bool {
    let mut need_p = 0u8;
    let mut need_s = 0u8;
    for &s in slots {
        match s {
            AffixSlot::Prefix => need_p += 1,
            AffixSlot::Suffix => need_s += 1,
            _ => {}
        }
    }
    need_p <= avail_p && need_s <= avail_s
}

/// Checks if a hybrid pair `(line_a, line_b)` admits >= 2 structurally distinct valid
/// decompositions in `pool` within `ilvl`, `rare_max_prefixes`, and `rare_max_suffixes`.
///
/// Tracks per-candidate `AffixSlot` so cross-side ambiguity (e.g. `% Armour + Stun Threshold`
/// Prefix hybrid vs standalone `+Stun Threshold` Suffix) returns `hybrid_ambiguous_slot = None`!
/// Returns `None` if mathematically unambiguous (<= 1 decomposition);
/// returns `Some((min_possible_ilvl, ambiguous_slot))` if genuinely ambiguous.
#[allow(clippy::too_many_arguments)]
fn solve_hybrid_pair_ambiguity(
    pool: &CraftPool,
    mods: &[ResolvedCraftMod],
    pair: &HybridPairRef,
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> Option<(Option<u8>, Option<AffixSlot>)> {
    let nums_a = extract_rolled_numbers(&pair.line_a);
    let nums_b = extract_rolled_numbers(&pair.line_b);
    let (&val_a, &val_b) = (nums_a.first()?, nums_b.first()?);

    let skel_a = normalize_stat_skeleton(&pair.line_a);
    let skel_b = normalize_stat_skeleton(&pair.line_b);

    let other_prefixes = mods
        .iter()
        .filter(|m| {
            m.slot == AffixSlot::Prefix && m.index != pair.idx_a && m.index != pair.idx_b
        })
        .count() as u8;
    let other_suffixes = mods
        .iter()
        .filter(|m| {
            m.slot == AffixSlot::Suffix && m.index != pair.idx_a && m.index != pair.idx_b
        })
        .count() as u8;
    let avail_prefixes = rare_max_prefixes.saturating_sub(other_prefixes);
    let avail_suffixes = rare_max_suffixes.saturating_sub(other_suffixes);

    // Flatten non-fractured, non-desecrated item sublines for sibling skeleton verification.
    let mut item_sublines: Vec<(usize, AffixSlot, Option<u32>, Option<f64>)> = Vec::new();
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.lines() {
            let t = sub.trim();
            if !t.is_empty() {
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(t));
                let num = extract_rolled_numbers(t).first().copied();
                item_sublines.push((m.index, m.slot, sid, num));
            }
        }
    }
    let entry_sids: Vec<Option<u32>> = item_sublines.iter().map(|e| e.2).collect();
    let skel_a_id = pool.stat_skeleton_id(&skel_a);
    let skel_b_id = pool.stat_skeleton_id(&skel_b);
    let entry_a = item_sublines
        .iter()
        .position(|e| e.0 == pair.idx_a && e.2 == skel_a_id);
    let entry_b = item_sublines
        .iter()
        .enumerate()
        .position(|(ei, e)| Some(ei) != entry_a && e.0 == pair.idx_b && e.2 == skel_b_id);
    let fixed_entries: Vec<usize> = entry_a.into_iter().chain(entry_b).collect();

    // Gather eligible standalone A, standalone B, and 2+ stat hybrid (A, B, ...) mods at `<= ilvl`,
    // tracking actual `AffixSlot`, distinct hybrid families, and 3-stat sibling absorption.
    type StandaloneEntry = (f64, f64, u8, AffixSlot);
    struct HybridRangeEntry {
        ra: (f64, f64),
        rb: (f64, f64),
        level: u8,
        slot: AffixSlot,
        is_three_plus: bool,
        extra_p: u8,
        extra_s: u8,
        extra_sib_slots: Vec<AffixSlot>,
    }
    let mut sa_list: Vec<StandaloneEntry> = Vec::new();
    let mut sb_list: Vec<StandaloneEntry> = Vec::new();
    let mut hyb_list: Vec<HybridRangeEntry> = Vec::new();
    let mut families_a: HashSet<HybridFamilyKey<'_>> = HashSet::new();
    let mut families_b: HashSet<HybridFamilyKey<'_>> = HashSet::new();

    if let Some((sid_a, idxs, _)) = pool.stat_skeleton_lookup(&skel_a) {
        let fixed_a: Vec<usize> = entry_a.into_iter().collect();
        for &idx in idxs {
            let c = &pool.mods[idx as usize];
            if c.pool != ModPoolKind::Item
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            let c_slot = pool.mod_slot(c);
            if c.stats.len() == 1 {
                if let Some(r) = first_stat_range_of_scaled(pool, c, 0, catalyst) {
                    sa_list.push((r.0, r.1, c.level, c_slot));
                }
            } else if c.stats.len() >= 2
                && let Some(m_sids) = pool.mod_stat_skel_ids(c)
                && m_sids.len() == c.stats.len()
                && let Some(pos_a) = m_sids.iter().position(|&s| s == sid_a)
            {
                if all_other_sids_present(m_sids, &[pos_a], &fixed_a, &entry_sids) {
                    families_a.insert(hybrid_family_key(pool, c));
                }
                if let Some(sid_b) = skel_b_id
                    && let Some(pos_b) = m_sids
                        .iter()
                        .enumerate()
                        .position(|(k, &s)| k != pos_a && s == sid_b)
                    && all_other_sids_present(m_sids, &[pos_a, pos_b], &fixed_entries, &entry_sids)
                    && let (Some(ra), Some(rb)) = (
                        first_stat_range_of_scaled(pool, c, pos_a, catalyst),
                        first_stat_range_of_scaled(pool, c, pos_b, catalyst),
                    )
                {
                    let mut extra_p = 0u8;
                    let mut extra_s = 0u8;
                    let mut extra_sib_slots: Vec<AffixSlot> = Vec::new();
                    if c.stats.len() >= 3 {
                        let mut used_extra = fixed_entries.clone();
                        for (k, &sib_sid) in m_sids.iter().enumerate() {
                            if k == pos_a || k == pos_b {
                                continue;
                            }
                            let sib_range = first_stat_range_of_scaled(pool, c, k, catalyst);
                            if let Some((ei, &(mi, mslot, _, mval))) = item_sublines
                                .iter()
                                .enumerate()
                                .find(|&(ei, e)| {
                                    !used_extra.contains(&ei) && e.2 == Some(sib_sid)
                                })
                            {
                                used_extra.push(ei);
                                if !extra_sib_slots.contains(&mslot) {
                                    extra_sib_slots.push(mslot);
                                }
                                let fits_direct = match (sib_range, mval) {
                                    (Some(sr), Some(v)) => range_contains(sr, v),
                                    (None, _) => true,
                                    _ => false,
                                };
                                if mi != pair.idx_a && mi != pair.idx_b && fits_direct {
                                    match mslot {
                                        AffixSlot::Prefix => extra_p = extra_p.saturating_add(1),
                                        AffixSlot::Suffix => extra_s = extra_s.saturating_add(1),
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    hyb_list.push(HybridRangeEntry {
                        ra,
                        rb,
                        level: c.level,
                        slot: c_slot,
                        is_three_plus: c.stats.len() >= 3,
                        extra_p,
                        extra_s,
                        extra_sib_slots,
                    });
                }
            }
        }
    }

    // If no eligible hybrid mod even exists for this base/ilvl, there is ZERO hybrid ambiguity!
    if hyb_list.is_empty() {
        return None;
    }

    if let Some((sid_b, idxs, _)) = pool.stat_skeleton_lookup(&skel_b) {
        let fixed_b: Vec<usize> = entry_b.into_iter().collect();
        for &idx in idxs {
            let c = &pool.mods[idx as usize];
            if c.pool != ModPoolKind::Item
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            if c.stats.len() == 1 {
                if let Some(r) = first_stat_range_of_scaled(pool, c, 0, catalyst) {
                    sb_list.push((r.0, r.1, c.level, pool.mod_slot(c)));
                }
            } else if c.stats.len() >= 2
                && let Some(m_sids) = pool.mod_stat_skel_ids(c)
                && m_sids.len() == c.stats.len()
                && let Some(pos_b) = m_sids.iter().position(|&s| s == sid_b)
                && all_other_sids_present(m_sids, &[pos_b], &fixed_b, &entry_sids)
            {
                families_b.insert(hybrid_family_key(pool, c));
            }
        }
    }

    // P03-10: Sort buckets by level ascending so lowest-iLvl matches appear first.
    sa_list.sort_unstable_by_key(|e| e.2);
    sb_list.sort_unstable_by_key(|e| e.2);
    hyb_list.sort_unstable_by_key(|e| e.level);

    // Track distinct decomposition kinds, lowest-iLvl possibilities, and participating AffixSlots.
    let mut kinds: u8 = 0; // bitmask over the 5 decomposition kinds
    let mut min_ilvl_all: Option<u8> = None;
    let mut distinct_min_ilvls: Vec<u8> = Vec::new();
    let mut involves_prefix = false;
    let mut involves_suffix = false;
    let mut used_three_plus = false;
    let mut consumed_cross_slot = false;

    let mod_a_slot = mods
        .iter()
        .find(|m| m.index == pair.idx_a)
        .map_or(AffixSlot::Unknown, |m| m.slot);
    let mod_b_slot = mods
        .iter()
        .find(|m| m.index == pair.idx_b)
        .map_or(AffixSlot::Unknown, |m| m.slot);
    let separate_parsed = pair.idx_a != pair.idx_b;

    let fold_inv = |s: AffixSlot, inv_p: &mut bool, inv_s: &mut bool| match s {
        AffixSlot::Prefix => *inv_p = true,
        AffixSlot::Suffix => *inv_s = true,
        _ => {
            *inv_p = true;
            *inv_s = true;
        }
    };

    let mut record = |kind_bit: u8,
                      min_lv: u8,
                      slots: &[AffixSlot],
                      extra_sibs: &[AffixSlot],
                      extra_parsed: &[AffixSlot]| {
        kinds |= 1u8 << kind_bit;
        min_ilvl_all = Some(min_ilvl_all.map_or(min_lv, |cur| cur.min(min_lv)));
        if !distinct_min_ilvls.contains(&min_lv) {
            distinct_min_ilvls.push(min_lv);
        }
        for &s in slots.iter().chain(extra_sibs.iter()).chain(extra_parsed.iter()) {
            fold_inv(s, &mut involves_prefix, &mut involves_suffix);
        }
    };

    // Case 1 (1 mod): pure single hybrid `h`
    for h in &hyb_list {
        let ap = avail_prefixes.saturating_add(h.extra_p);
        let as_ = avail_suffixes.saturating_add(h.extra_s);
        if fits_slots(&[h.slot], ap, as_)
            && range_contains(h.ra, val_a)
            && range_contains(h.rb, val_b)
        {
            let parsed = if separate_parsed {
                &[mod_a_slot, mod_b_slot][..]
            } else {
                &[]
            };
            record(0, h.level, &[h.slot], &h.extra_sib_slots, parsed);
            if h.is_three_plus {
                used_three_plus = true;
            }
            if separate_parsed && (mod_a_slot != h.slot || mod_b_slot != h.slot) {
                consumed_cross_slot = true;
            }
        }
    }

    // Case 2 (2 mods): standalone A + standalone B
    let mut sa_hits: Vec<(u8, AffixSlot)> = Vec::new();
    for &(lo, hi, lv, sl) in &sa_list {
        if range_contains((lo, hi), val_a) {
            sa_hits.push((lv, sl));
        }
    }
    let mut sb_hits: Vec<(u8, AffixSlot)> = Vec::new();
    for &(lo, hi, lv, sl) in &sb_list {
        if range_contains((lo, hi), val_b) {
            sb_hits.push((lv, sl));
        }
    }
    for &(la, sa_slot) in &sa_hits {
        for &(lb, sb_slot) in &sb_hits {
            if fits_slots(&[sa_slot, sb_slot], avail_prefixes, avail_suffixes) {
                record(1, la.min(lb), &[sa_slot, sb_slot], &[], &[]);
            }
        }
    }

    // Case 3 (2 mods): hybrid `h` + standalone A (sums A, hybrid supplies B)
    for h in &hyb_list {
        if !range_contains(h.rb, val_b) {
            continue;
        }
        let ap = avail_prefixes.saturating_add(h.extra_p);
        let as_ = avail_suffixes.saturating_add(h.extra_s);
        let parsed = if separate_parsed { &[mod_b_slot][..] } else { &[] };
        for &(lo, hi, lv, a_slot) in &sa_list {
            if fits_slots(&[h.slot, a_slot], ap, as_)
                && range_contains((h.ra.0 + lo, h.ra.1 + hi), val_a)
            {
                record(2, h.level.min(lv), &[h.slot, a_slot], &h.extra_sib_slots, parsed);
                if h.is_three_plus {
                    used_three_plus = true;
                }
                if separate_parsed && mod_b_slot != h.slot {
                    consumed_cross_slot = true;
                }
            }
        }
    }

    // Case 4 (2 mods): hybrid `h` + standalone B (hybrid supplies A, sums B)
    for h in &hyb_list {
        if !range_contains(h.ra, val_a) {
            continue;
        }
        let ap = avail_prefixes.saturating_add(h.extra_p);
        let as_ = avail_suffixes.saturating_add(h.extra_s);
        let parsed = if separate_parsed { &[mod_a_slot][..] } else { &[] };
        for &(lo, hi, lv, b_slot) in &sb_list {
            if fits_slots(&[h.slot, b_slot], ap, as_)
                && range_contains((h.rb.0 + lo, h.rb.1 + hi), val_b)
            {
                record(3, h.level.min(lv), &[h.slot, b_slot], &h.extra_sib_slots, parsed);
                if h.is_three_plus {
                    used_three_plus = true;
                }
                if separate_parsed && mod_a_slot != h.slot {
                    consumed_cross_slot = true;
                }
            }
        }
    }

    // Case 5 (3 mods): hybrid `h` + standalone A + standalone B
    // R02-04 + P03-10: NO premature `break 'c5`! Since `sa_list` and `sb_list` are sorted by level
    // ascending, compute exact per-slot (min, max) matching levels for A and B in O(A + B) per h.
    {
        let slot_idx = |s: AffixSlot| -> usize {
            match s {
                AffixSlot::Prefix => 0,
                AffixSlot::Suffix => 1,
                _ => 2,
            }
        };
        let idx_slot = [AffixSlot::Prefix, AffixSlot::Suffix, AffixSlot::Unknown];
        for h in &hyb_list {
            let ap = avail_prefixes.saturating_add(h.extra_p);
            let as_ = avail_suffixes.saturating_add(h.extra_s);
            if ap.saturating_add(as_) < 3 {
                continue;
            }
            let mut a_minmax: [Option<(u8, u8)>; 3] = [None; 3];
            let mut any_a = false;
            for &(lo, hi, lv, a_slot) in &sa_list {
                if range_contains((h.ra.0 + lo, h.ra.1 + hi), val_a) {
                    any_a = true;
                    let si = slot_idx(a_slot);
                    a_minmax[si] = Some(match a_minmax[si] {
                        None => (lv, lv),
                        Some((mn, mx)) => (mn.min(lv), mx.max(lv)),
                    });
                }
            }
            if !any_a {
                continue;
            }
            let mut b_minmax: [Option<(u8, u8)>; 3] = [None; 3];
            let mut any_b = false;
            for &(lo, hi, lv, b_slot) in &sb_list {
                if range_contains((h.rb.0 + lo, h.rb.1 + hi), val_b) {
                    any_b = true;
                    let si = slot_idx(b_slot);
                    b_minmax[si] = Some(match b_minmax[si] {
                        None => (lv, lv),
                        Some((mn, mx)) => (mn.min(lv), mx.max(lv)),
                    });
                }
            }
            if !any_b {
                continue;
            }
            for (ai, a_mm) in a_minmax.iter().enumerate() {
                let Some(&(a_min, a_max)) = a_mm.as_ref() else {
                    continue;
                };
                for (bi, b_mm) in b_minmax.iter().enumerate() {
                    let Some(&(b_min, b_max)) = b_mm.as_ref() else {
                        continue;
                    };
                    let slots = [h.slot, idx_slot[ai], idx_slot[bi]];
                    if fits_slots(&slots, ap, as_) {
                        record(4, h.level.min(a_min).min(b_min), &slots, &h.extra_sib_slots, &[]);
                        let upper_min = h.level.min(a_max).min(b_max);
                        if upper_min != h.level.min(a_min).min(b_min) {
                            record(4, upper_min, &slots, &h.extra_sib_slots, &[]);
                        }
                        if h.is_three_plus {
                            used_three_plus = true;
                        }
                    }
                }
            }
        }
    }

    let n_kinds = kinds.count_ones();
    if n_kinds == 0 {
        // Fallback when hybrid pool exists but no decomposition matched: infer slot participation
        // from candidate slots & parsed slots so we never misattribute a Prefix/Suffix-spanning pair.
        let mut p_any = false;
        let mut s_any = false;
        for h in &hyb_list {
            fold_inv(h.slot, &mut p_any, &mut s_any);
            for &es in &h.extra_sib_slots {
                fold_inv(es, &mut p_any, &mut s_any);
            }
        }
        for &(_, _, _, s) in sa_list.iter().chain(sb_list.iter()) {
            match s {
                AffixSlot::Prefix => p_any = true,
                AffixSlot::Suffix => s_any = true,
                _ => {}
            }
        }
        if separate_parsed {
            fold_inv(mod_a_slot, &mut p_any, &mut s_any);
            fold_inv(mod_b_slot, &mut p_any, &mut s_any);
        }
        let fb_slot = match (p_any, s_any) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        return Some((None, fb_slot));
    }

    let has_summed_hybrid = (kinds & 0b11100) != 0;
    if n_kinds >= 2
        || has_summed_hybrid
        || (distinct_min_ilvls.len() >= 2 && (kinds & !0b10) != 0)
    {
        let ambig_slot = match (involves_prefix, involves_suffix) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        let final_min = if used_three_plus
            || consumed_cross_slot
            || families_a.len() >= 2
            || families_b.len() >= 2
        {
            None
        } else {
            min_ilvl_all
        };
        Some((final_min, ambig_slot))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn estimate_overflow_bounds(
    pool: &CraftPool,
    mods: &[ResolvedCraftMod],
    overflow_mod: &ResolvedCraftMod,
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> (Option<u8>, Option<AffixSlot>) {
    let fallback_slot = if overflow_mod.slot != AffixSlot::Unknown {
        Some(overflow_mod.slot)
    } else {
        None
    };
    let nums = extract_rolled_numbers(&overflow_mod.line);
    let Some(&overflow_val) = nums.first() else {
        return (None, fallback_slot);
    };
    let skel = normalize_stat_skeleton(&overflow_mod.line);

    struct OverflowHybridCandidate {
        my_range: (f64, f64),
        level: u8,
        h_slot: AffixSlot,
        extra_partner: Option<(u8, AffixSlot)>,
        partner_slots: Vec<AffixSlot>,
        consumed_cross_slot: bool,
        is_three_plus: bool,
    }

    let mut standalones: Vec<((f64, f64), u8, AffixSlot)> = Vec::new();
    let mut hybrids: Vec<OverflowHybridCandidate> = Vec::new();
    let mut contributing_families: HashSet<HybridFamilyKey<'_>> = HashSet::new();

    if let Some((my_sid, idxs, _)) = pool.stat_skeleton_lookup(&skel) {
        // Keep each partner mod's parsed `(index, slot)` so cross-slot partner consumption
        // (e.g. Prefix hybrid consuming a line parsed as Suffix `+Stun Threshold`) is detected!
        let partner_entries: Vec<(usize, AffixSlot, Option<u32>, Option<f64>)> = mods
            .iter()
            .filter(|m| m.index != overflow_mod.index && !m.is_fractured && !m.is_desecrated)
            .flat_map(|m| {
                m.line.lines().filter_map(move |sub| {
                    let t = sub.trim();
                    if t.is_empty() {
                        return None;
                    }
                    let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(t));
                    Some((
                        m.index,
                        m.slot,
                        sid,
                        extract_rolled_numbers(t).first().copied(),
                    ))
                })
            })
            .collect();
        let partner_sids: Vec<Option<u32>> = partner_entries.iter().map(|e| e.2).collect();

        for &idx in idxs {
            let c = &pool.mods[idx as usize];
            if c.pool != ModPoolKind::Item
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            let c_slot = pool.mod_slot(c);
            if c.stats.len() == 1 {
                if let Some(r) = first_stat_range_of_scaled(pool, c, 0, catalyst) {
                    standalones.push((r, c.level, c_slot));
                }
            } else if c.stats.len() >= 2
                && let Some(m_sids) = pool.mod_stat_skel_ids(c)
                && m_sids.len() == c.stats.len()
                && let Some(my_idx) = m_sids.iter().position(|&s| s == my_sid)
                && all_other_sids_present(m_sids, &[my_idx], &[], &partner_sids)
                && let Some(my_range) = first_stat_range_of_scaled(pool, c, my_idx, catalyst)
            {
                contributing_families.insert(hybrid_family_key(pool, c));

                if c.stats.len() == 2 {
                    let other_idx = 1 - my_idx;
                    let other_sid = m_sids[other_idx];
                    let Some(other_range) =
                        first_stat_range_of_scaled(pool, c, other_idx, catalyst)
                    else {
                        continue;
                    };

                    let mut direct_partner_slots: Vec<AffixSlot> = Vec::new();
                    let mut partner_vals: Vec<(AffixSlot, f64)> = Vec::new();
                    for &(_, p_slot, p_sid, p_val) in &partner_entries {
                        if p_sid == Some(other_sid)
                            && let Some(v) = p_val
                        {
                            if range_contains(other_range, v)
                                && !direct_partner_slots.contains(&p_slot)
                            {
                                direct_partner_slots.push(p_slot);
                            }
                            partner_vals.push((p_slot, v));
                        }
                    }
                    for p_slot in direct_partner_slots {
                        hybrids.push(OverflowHybridCandidate {
                            my_range,
                            level: c.level,
                            h_slot: c_slot,
                            extra_partner: None,
                            partner_slots: vec![p_slot],
                            consumed_cross_slot: p_slot != c_slot,
                            is_three_plus: false,
                        });
                    }
                    // R02-04: Also allow partner to fit `other_range + standalone_partner_range`!
                    let other_skel = normalize_stat_skeleton(&c.stats[other_idx]);
                    if !partner_vals.is_empty()
                        && let Some((_, p_idxs, _)) = pool.stat_skeleton_lookup(&other_skel)
                    {
                        for &pidx in p_idxs {
                            let sp = &pool.mods[pidx as usize];
                            if sp.pool != ModPoolKind::Item
                                || sp.stats.len() != 1
                                || !pool.is_mod_eligible(sp, tag_refs)
                                || (ilvl > 0 && sp.level > ilvl)
                            {
                                continue;
                            }
                            if let Some(sp_r) = first_stat_range_of_scaled(pool, sp, 0, catalyst) {
                                let mut matched_p_slots: Vec<AffixSlot> = Vec::new();
                                for &(p_slot, v) in &partner_vals {
                                    if range_contains(
                                        (other_range.0 + sp_r.0, other_range.1 + sp_r.1),
                                        v,
                                    ) && !matched_p_slots.contains(&p_slot)
                                    {
                                        matched_p_slots.push(p_slot);
                                    }
                                }
                                if !matched_p_slots.is_empty() {
                                    hybrids.push(OverflowHybridCandidate {
                                        my_range,
                                        level: c.level,
                                        h_slot: c_slot,
                                        extra_partner: Some((sp.level, pool.mod_slot(sp))),
                                        partner_slots: matched_p_slots,
                                        consumed_cross_slot: false,
                                        is_three_plus: false,
                                    });
                                }
                            }
                        }
                    }
                } else {
                    // 3+ stat hybrid (e.g., 18 dual-defence `LocalIncreased*AndBase` hybrids):
                    // all sibling stat skeletons are verified present on the item.
                    let mut sib_slots: Vec<AffixSlot> = Vec::new();
                    let mut any_cross = false;
                    for (k, &sib_sid) in m_sids.iter().enumerate() {
                        if k == my_idx {
                            continue;
                        }
                        for &(_, p_slot, p_sid, _) in &partner_entries {
                            if p_sid == Some(sib_sid) {
                                if !sib_slots.contains(&p_slot) {
                                    sib_slots.push(p_slot);
                                }
                                if p_slot != c_slot {
                                    any_cross = true;
                                }
                            }
                        }
                    }
                    hybrids.push(OverflowHybridCandidate {
                        my_range,
                        level: c.level,
                        h_slot: c_slot,
                        extra_partner: None,
                        partner_slots: sib_slots,
                        consumed_cross_slot: any_cross,
                        is_three_plus: true,
                    });
                }
            }
        }
    }

    let mut min_lv: Option<u8> = None;
    let mut inv_p = false;
    let mut inv_s = false;
    let mut any_cross_slot_consumed = false;
    let mut any_three_plus = false;
    let mut matched_any = false;
    let total_cap = rare_max_prefixes.saturating_add(rare_max_suffixes);

    let fold_slot = |slot: AffixSlot, inv_p: &mut bool, inv_s: &mut bool| match slot {
        AffixSlot::Prefix => *inv_p = true,
        AffixSlot::Suffix => *inv_s = true,
        _ => {
            *inv_p = true;
            *inv_s = true;
        }
    };

    for &(sr, sl, s_slot) in &standalones {
        for h in &hybrids {
            if range_contains((sr.0 + h.my_range.0, sr.1 + h.my_range.1), overflow_val) {
                let mut comb_min = sl.min(h.level);
                let mut slots_used = [s_slot, h.h_slot, AffixSlot::Unknown];
                let mut n_slots = 2usize;
                if let Some((plv, pslot)) = h.extra_partner {
                    comb_min = comb_min.min(plv);
                    slots_used[2] = pslot;
                    n_slots = 3;
                }
                if total_cap > 0
                    && !fits_slots(&slots_used[..n_slots], rare_max_prefixes, rare_max_suffixes)
                {
                    continue;
                }
                matched_any = true;
                min_lv = Some(min_lv.map_or(comb_min, |cur| cur.min(comb_min)));
                for &sl_u in &slots_used[..n_slots] {
                    fold_slot(sl_u, &mut inv_p, &mut inv_s);
                }
                for &ps in &h.partner_slots {
                    fold_slot(ps, &mut inv_p, &mut inv_s);
                }
                if h.consumed_cross_slot {
                    any_cross_slot_consumed = true;
                }
                if h.is_three_plus {
                    any_three_plus = true;
                }
            }
        }
    }

    let multi_family = contributing_families.len() >= 2;
    if multi_family || (!matched_any && !hybrids.is_empty()) {
        for h in &hybrids {
            fold_slot(h.h_slot, &mut inv_p, &mut inv_s);
            if let Some((_, pslot)) = h.extra_partner {
                fold_slot(pslot, &mut inv_p, &mut inv_s);
            }
            for &ps in &h.partner_slots {
                fold_slot(ps, &mut inv_p, &mut inv_s);
            }
            if h.is_three_plus {
                any_three_plus = true;
            }
        }
    }

    if any_cross_slot_consumed || any_three_plus || multi_family {
        min_lv = None;
    }

    let resolved_slot = match (inv_p, inv_s) {
        (true, false) => Some(AffixSlot::Prefix),
        (false, true) => Some(AffixSlot::Suffix),
        (true, true) => None,
        (false, false) => fallback_slot,
    };
    (min_lv, resolved_slot)
}

fn heuristic_slot_from_line(line: &str) -> AffixSlot {
    let low = line.to_ascii_lowercase();
    if low.contains("to fire resistance")
        || low.contains("to cold resistance")
        || low.contains("to lightning resistance")
        || low.contains("to chaos resistance")
        || low.contains("to all elemental resistances")
        || low.contains("to strength")
        || low.contains("to dexterity")
        || low.contains("to intelligence")
        || low.contains("to all attributes")
        || low.contains("increased attack speed")
        || low.contains("increased cast speed")
        || low.contains("critical hit chance")
        || low.contains("critical damage bonus")
        || low.contains("life regeneration")
        || low.contains("mana regeneration")
        || low.contains("reduced attribute requirements")
        || low.contains("to level of all melee")
        || low.contains("to level of all projectile")
        || low.contains("grants skill:")
    {
        AffixSlot::Suffix
    } else if low.contains("to maximum life")
        || low.contains("to maximum mana")
        || low.contains("to maximum energy shield")
        || low.contains("to armour")
        || low.contains("to evasion rating")
        || low.contains("% increased armour")
        || low.contains("% increased evasion")
        || low.contains("% increased energy shield")
        || low.contains("% increased physical damage")
        || low.contains("more spell damage")
        || low.contains("increased movement speed")
        || low.starts_with("adds ")
        || low.contains("to spirit")
        || low.contains("to level of all spell")
        || low.contains("to level of all fire spell")
        || low.contains("to level of all cold spell")
        || low.contains("to level of all lightning spell")
        || low.contains("to level of all chaos spell")
        || low.contains("to level of all physical spell")
    {
        AffixSlot::Prefix
    } else {
        AffixSlot::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::craft::data::{CraftPoolExport, CraftRune, CraftRuneSlot};
    use std::collections::HashMap;

    #[test]
    fn multiline_status_sections_parse_flags_and_do_not_leak_explicits() {
        let raw = "\
Item Class: Rings
Rarity: Rare
Mirror Band
Ruby Ring
--------
Item Level: 82
--------
+80 to maximum Life
--------
Split
Mirrored
Corrupted
Note: ~price 50 divine
";
        let st = CraftItemState::parse(raw, None);
        assert!(st.corrupted);
        assert!(st.mirrored);
        assert!(!st.is_craftable());
        assert_eq!(st.explicit_mods.len(), 1);
        assert_eq!(st.explicit_mods[0].line, "+80 to maximum Life");
    }

    #[test]
    fn plain_ctrl_c_merges_multiline_hybrid_and_stores_rare_caps() {
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Cultist Greathammer".into(),
            item_type: "Two Hand Mace".into(),
            tags: vec!["mace".into(), "weapon".into(), "two_hand_weapon".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Dusk Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 4,
            max_suffixes: 2,
            ..Default::default()
        });
        export.mods.push(CraftMod {
            id: "PhysHybrid3".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Squire's".into(),
            group: "LocalPhysicalDamagePercentAndAccuracyRating".into(),
            level: 23,
            stats: vec![
                "(30-39)% increased Physical Damage".into(),
                "+(41-60) to Accuracy Rating".into(),
            ],
            weight_keys: vec!["weapon".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        let pool = CraftPool::from_export(export);

        let raw_hybrid = "\
Item Class: Two Hand Maces
Rarity: Rare
Test Maul
Cultist Greathammer
--------
Item Level: 82
--------
35% increased Physical Damage
+52 to Accuracy Rating
";
        let st = CraftItemState::parse(raw_hybrid, Some(&pool));
        assert_eq!(st.explicit_mods.len(), 1, "2-line Squire's must merge into 1 explicit mod");
        assert_eq!(st.explicit_mods[0].mod_id.as_deref(), Some("PhysHybrid3"));
        assert_eq!((st.open_prefixes, st.open_suffixes), (2, 3));

        // Magic Dusk Ring: max=(2, 0) while rare_max=(4, 2)!
        let magic_dusk = "\
Item Class: Rings
Rarity: Magic
Rotund Dusk Ring
--------
Item Level: 82
--------
+1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
+110 to maximum Life
";
        let st_dusk = CraftItemState::parse(magic_dusk, Some(&pool));
        assert_eq!((st_dusk.max_prefixes, st_dusk.max_suffixes), (2, 0));
        assert_eq!((st_dusk.rare_max_prefixes, st_dusk.rare_max_suffixes), (4, 2));
        assert_eq!((st_dusk.rare_open_prefixes(), st_dusk.rare_open_suffixes()), (3, 2));
    }

    #[test]
    fn advanced_match_uses_bounds_pool_filter_stat_fallback_and_tier_rank() {
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        // Low-level wrong-name collision at iLv 2 vs actual iLv 75 mod found via stat-line fallback!
        export.mods.push(CraftMod {
            id: "LifeLowWrongName".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "SharedName".into(),
            group: "IncreasedLife".into(),
            level: 2,
            stats: vec!["+(10-15) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "LifeHighReal".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "OtherName".into(),
            group: "IncreasedLife".into(),
            level: 75,
            stats: vec!["+(140-159) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        // Veiled mod sharing stat/name with Item mod must pick ModPoolKind::Veiled on Desecrated header!
        export.mods.push(CraftMod {
            id: "VeiledLifeDesec".into(),
            pool: ModPoolKind::Veiled,
            affix: "Prefix".into(),
            name: "Ulaman's".into(),
            group: "AbyssLife".into(),
            level: 65,
            stats: vec!["+(70-90) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec!["ulaman_mod".into()],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        let pool = CraftPool::from_export(export);

        let raw = "\
Item Class: Rings
Rarity: Rare
Test Band
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"SharedName\" (Tier: 1) }
+150(140-159) to maximum Life
{ Desecrated Prefix Modifier \"Ulaman's\" (Tier: 1) }
+80(70-90) to maximum Life (desecrated)
";
        let st = CraftItemState::parse(raw, Some(&pool));
        assert_eq!(st.explicit_mods[0].mod_id.as_deref(), Some("LifeHighReal"));
        assert_eq!(st.explicit_mods[0].tier_ilvl, Some(75), "must NOT pick iLv 2 collision!");
        assert_eq!(st.explicit_mods[1].mod_id.as_deref(), Some("VeiledLifeDesec"));
        assert_eq!(st.explicit_mods[1].tier_ilvl, Some(65));
    }

    #[test]
    fn triggered_bloodmark_plain_copy_and_negative_rolls_and_multiline_runes_and_3_socket_bases() {
        // 1. Triggered Bloodmark plain-copy fallback (even without CraftPool!)
        let bm_raw = "\
Item Class: Belts
Rarity: Rare
Blood Sash
Heavy Belt
--------
Item Level: 82
--------
Trigger Blood Nova when you use a Life Flask
";
        let st_bm = CraftItemState::parse(bm_raw, None);
        assert!(st_bm.has_bloodmarked_skill());
        assert!(st_bm.safety_warnings().iter().any(|w| w.code == "BLOODMARK_RUNEFORGE_HAZARD"));

        // 2. Negative stat rolls preserve leading '-'
        assert_eq!(extract_rolled_numbers("-20% to Fire Resistance"), vec![-20.0]);
        assert_eq!(extract_rolled_numbers("Adds -10 to -5 Damage"), vec![-10.0, -5.0]);
        assert_eq!(extract_rolled_numbers("10-20% increased Damage"), vec![10.0, 20.0]);

        // 3. Multi-line Rune counting & 3-socket Kalguuran base
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Kalguuran Forgehammer".into(),
            item_type: "One Hand Mace".into(),
            implicit: "Has 3 Sockets".into(),
            socket_limit: 3,
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.runes.push(CraftRune {
            name: "Amanamu's Gaze".into(),
            slots: HashMap::from([(
                "boots".into(),
                CraftRuneSlot {
                    stats: vec![
                        "1% increased Movement Speed per 15 Spirit, up to a maximum of 40%".into(),
                        "Other Modifiers to Movement Speed except for Sprinting do not apply".into(),
                    ],
                    ..Default::default()
                },
            )]),
        });
        let pool = CraftPool::from_export(export);

        let raw_3sock = "\
Item Class: One Hand Maces
Rarity: Rare
Forge Crusher
Kalguuran Forgehammer
--------
Quality: +20%
Sockets: S S
--------
Item Level: 82
--------
Has 3 Sockets (implicit)
--------
1% increased Movement Speed per 15 Spirit, up to a maximum of 40% (rune)
Other Modifiers to Movement Speed except for Sprinting do not apply (rune)
--------
+80 to maximum Life
";
        let st_3 = CraftItemState::parse(raw_3sock, Some(&pool));
        assert_eq!(st_3.max_sockets, 3);
        assert_eq!(st_3.filled_rune_sockets, 1, "2-line rune must count as 1 filled socket!");
        assert_eq!(st_3.empty_sockets, 1);
    }

    #[test]
    fn parser_audit_regression_fixes_reminders_uniques_sockets_desecrated_and_dual_tags() {
        let pool = crate::craft::solver::tests::build_m3_test_pool();

        // 1. Alt+Ctrl+C `(reminder)` lines inside Enchants/Implicits/Runes/Explicits must NOT
        //    drop Anoints/Enchants/Implicits or pollute explicit mod text, AND bare unrevealed
        //    `Desecrated Prefix` directly after a revealed mod must NOT be swallowed!
        let adv_raw = "\
Item Class: Rings
Rarity: Rare
Test Loop
Ruby Ring
--------
Sockets: S S (augmented)
Block Chance: 26%
Evasion: 185
Radius: Large
Limited to: 1
--------
Item Level: 82
--------
{ Enchant Modifier }
Allocates Inspiring Ally (enchant)
(Damage increases to Minions also affect you)
--------
{ Implicit Modifier }
+25(20-30)% to Fire Resistance (implicit)
(Resists Fire Damage)
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+145(140-159) to maximum Life
(Life is restored by Flasks)
Desecrated Suffix
";
        let st = CraftItemState::parse(adv_raw, Some(&pool));
        assert_eq!(st.sockets, 2, "Sockets: S S (augmented) must count 2 sockets, not 3");
        assert_eq!(st.anoint.as_deref(), Some("Inspiring Ally"), "Reminder line must not drop Anoint/Enchant");
        assert_eq!(st.implicit_lines.len(), 1, "Reminder line must not drop Implicit");
        assert_eq!(st.explicit_mods.len(), 2, "Bare Desecrated Suffix after revealed mod must NOT be swallowed");
        assert_eq!(st.explicit_mods[0].line, "+145 to maximum Life");
        assert!(st.explicit_mods[1].is_unrevealed_desecrated);
        assert_eq!(st.explicit_mods[1].slot, AffixSlot::Suffix);

        // 2. Bare `{ Desecrated Prefix }` header (without word "Modifier") accepted!
        let bare_desec_hdr = "\
Item Class: Rings
Rarity: Rare
Bare Loop
Ruby Ring
--------
Item Level: 82
--------
{ Desecrated Prefix }
";
        let st_bare = CraftItemState::parse(bare_desec_hdr, Some(&pool));
        assert_eq!(st_bare.explicit_mods.len(), 1);
        assert!(st_bare.explicit_mods[0].is_unrevealed_desecrated);
        assert_eq!(st_bare.explicit_mods[0].slot, AffixSlot::Prefix);

        // 3. Alt+Ctrl+C Unique keeps explicit mods, AND plain Unique flavor text does NOT leak into explicits!
        let uniq_adv = "\
Item Class: Rings
Rarity: Unique
Dream Fragments
Sapphire Ring
--------
Item Level: 82
--------
{ Implicit Modifier }
+25(20-30)% to Cold Resistance (implicit)
--------
{ Unique Modifier }
20% increased maximum Mana
Cannot be Chilled
--------
\"Sleep is a fragile kingdom.\"
";
        let st_ua = CraftItemState::parse(uniq_adv, Some(&pool));
        assert_eq!(st_ua.rarity, ItemRarity::Unique);
        assert!(
            st_ua.explicit_mods.iter().any(|m| m.line.contains("maximum Mana")),
            "Alt+Ctrl+C Unique must preserve explicit mods, got {:?}",
            st_ua.explicit_mods
        );
        assert!(
            !st_ua.explicit_mods.iter().any(|m| m.line.contains("fragile kingdom")),
            "Unique flavor text must NOT leak into explicits"
        );

        let uniq_plain = "\
Item Class: Rings
Rarity: Unique
Dream Fragments
Sapphire Ring
--------
Item Level: 82
--------
+25% to Cold Resistance (implicit)
--------
20% increased maximum Mana
Cannot be Chilled
--------
Sleep is a fragile kingdom.
All dreams fade at dawn.
";
        let st_up = CraftItemState::parse(uniq_plain, Some(&pool));
        assert_eq!(st_up.explicit_mods.len(), 2, "Plain Unique flavor prose must not leak into explicits: {:?}", st_up.explicit_mods);

        // 4. Dual `(desecrated) (fractured)` tags preserve BOTH flags cleanly!
        let dual_raw = "\
Item Class: Rings
Rarity: Rare
Dual Band
Ruby Ring
--------
Item Level: 82
--------
+150 to maximum Life (desecrated) (fractured)
";
        let st_dual = CraftItemState::parse(dual_raw, Some(&pool));
        assert_eq!(st_dual.explicit_mods.len(), 1);
        assert!(st_dual.explicit_mods[0].is_fractured);
        assert!(st_dual.explicit_mods[0].is_desecrated);
        assert_eq!(st_dual.explicit_mods[0].line, "+150 to maximum Life");

        // 5. PoE 2 single-line `Requires: Level 16, 17 Str, 17 Dex` must never leak into explicits.
        let req_raw = "\
Item Class: Body Armours
Rarity: Magic
Bully's Vagabond Armour of the Lizard
--------
Armour: 90 (augmented)
Evasion Rating: 77 (augmented)
--------
Requires: Level 16, 17 Str, 17 Dex
--------
Sockets: S S
--------
Item Level: 28
--------
9% increased Armour and Evasion
+7 to maximum Life
2.9 Life Regeneration per second
";
        let st_req = CraftItemState::parse(req_raw, Some(&pool));
        assert!(
            !st_req
                .explicit_mods
                .iter()
                .any(|m| m.line.starts_with("Requires:")),
            "PoE 2 `Requires:` line must not leak into explicit_mods: {:?}",
            st_req.explicit_mods
        );
        // Magic items resolve exact mods and never emit the Rare-only Whittling hybrid banner!
        assert!(
            !st_req.hybrid_ambiguous,
            "Magic item must never trigger hybrid_ambiguous: {:?}",
            st_req.hybrid_warning
        );
        assert!(st_req.hybrid_warning.is_none());
    }

    #[test]
    fn rare_3_prefix_unambiguous_and_whittling_dominance_avoid_alt_ctrl_c() {
        use crate::craft::data::{CraftBase, CraftMod, CraftPoolExport};

        // Build a focused exact-range pool covering Magic title resolution, Rare Body Armour
        // standalone vs hybrid decomposition, and Rare Weapon overflow + Whittling dominance.
        let mut export = CraftPoolExport {
            pob_version: "0.27.0-hybrid-solver-test".into(),
            ..Default::default()
        };
        export.bases = vec![
            CraftBase {
                id: "BodyStr1".into(),
                name: "Titan Plate".into(),
                item_type: "Body Armour".into(),
                tags: vec!["default".into(), "armour".into(), "body_armour".into(), "str_armour".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "BodyStrDex1".into(),
                name: "Vagabond Armour".into(),
                item_type: "Body Armour".into(),
                tags: vec!["default".into(), "armour".into(), "body_armour".into(), "str_dex_armour".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "TwoHandMace1".into(),
                name: "Cultist Greathammer".into(),
                item_type: "Two Handed Mace".into(),
                tags: vec!["default".into(), "weapon".into(), "two_hand_weapon".into(), "mace".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
        ];
        let mk_mod = |id: &str, affix: &str, name: &str, group: &str, level: u8, stats: Vec<&str>, tag: &str| CraftMod {
            id: id.into(),
            pool: ModPoolKind::Item,
            affix: affix.into(),
            name: name.into(),
            group: group.into(),
            level,
            stats: stats.into_iter().map(str::to_string).collect(),
            weight_keys: vec![tag.into(), "default".into()],
            weight_vals: vec![1000, 0],
            mod_tags: Vec::new(),
            added_tags: Vec::new(),
            trade_hashes: Vec::new(),
        };
        export.mods = vec![
            // Armour standalone & hybrid prefixes
            mk_mod("LifeT1", "Prefix", "Vigorous", "IncreasedLife", 70, vec!["+(120-139) to maximum Life"], "body_armour"),
            mk_mod("LifeT4", "Prefix", "Stout", "IncreasedLife", 40, vec!["+(80-99) to maximum Life"], "body_armour"),
            mk_mod("ArmPctT1", "Prefix", "Unconquerable", "DefencesPercent", 72, vec!["(80-100)% increased Armour"], "str_armour"),
            mk_mod("ArmPctT4", "Prefix", "Fortified", "DefencesPercent", 42, vec!["(50-67)% increased Armour"], "str_armour"),
            mk_mod("ArmFlatT1", "Prefix", "Impenetrable", "BaseLocalDefences", 68, vec!["+(100-130) to Armour"], "str_armour"),
            mk_mod("ArmHybT1", "Prefix", "Fencer's", "BaseLocalDefencesAndLife", 45, vec!["(25-35)% increased Armour", "+(25-35) to maximum Life"], "str_armour"),
            // Magic Vagabond Armour exact affixes
            mk_mod("BullyT6", "Prefix", "Bully's", "ArmEvaLife", 8, vec!["(8-12)% increased Armour and Evasion", "+(5-9) to maximum Life"], "str_dex_armour"),
            mk_mod("BullyT1", "Prefix", "Champion's", "ArmEvaLife", 60, vec!["(30-42)% increased Armour and Evasion", "+(30-42) to maximum Life"], "str_dex_armour"),
            mk_mod("LizardT10", "Suffix", "of the Lizard", "LifeRegen", 5, vec!["(2.0-3.5) Life Regeneration per second"], "armour"),
            mk_mod("LizardT1", "Suffix", "of the Phoenix", "LifeRegen", 75, vec!["(45-60) Life Regeneration per second"], "armour"),
            mk_mod("FireResT1", "Suffix", "of Tzteosh", "FireResistance", 82, vec!["+(41-45)% to Fire Resistance"], "default"),
            // Weapon Phys / Hybrid Phys+Acc + Low-iLv Suffix
            mk_mod("PhysT1", "Prefix", "Merciless", "LocalPhysicalDamagePercent", 82, vec!["(170-179)% increased Physical Damage"], "weapon"),
            mk_mod("PhysT2", "Prefix", "Tyrannical", "LocalPhysicalDamagePercent", 73, vec!["(155-169)% increased Physical Damage"], "weapon"),
            mk_mod("PhysLow", "Prefix", "Heavy", "LocalPhysicalDamagePercent", 1, vec!["(40-49)% increased Physical Damage"], "weapon"),
            mk_mod("HybSquire", "Prefix", "Squire's", "LocalPhysicalDamagePercentAndAccuracyRating", 23, vec!["(30-39)% increased Physical Damage", "+(41-60) to Accuracy Rating"], "weapon"),
            mk_mod("HybEmp", "Prefix", "Emperor's", "LocalPhysicalDamagePercentAndAccuracyRating", 60, vec!["(40-50)% increased Physical Damage", "+(41-60) to Accuracy Rating"], "weapon"),
            mk_mod("WeapRegen", "Suffix", "of the Newt", "LifeRegen", 5, vec!["(2.0-3.5) Life Regeneration per second"], "weapon"),
        ];
        let pool = CraftPool::from_export(export);

        // 1. Magic item title resolves exact mod IDs, tier ranks (T2/T2 in this 2-tier pool), and zero ambiguity!
        let magic_chest = "\
Item Class: Body Armours
Rarity: Magic
Bully's Vagabond Armour of the Lizard
--------
Requires: Level 16, 17 Str, 17 Dex
--------
Item Level: 28
--------
9% increased Armour and Evasion
+7 to maximum Life
2.9 Life Regeneration per second
";
        let st_mag = CraftItemState::parse(magic_chest, Some(&pool));
        assert!(!st_mag.hybrid_ambiguous);
        assert_eq!(st_mag.explicit_mods.len(), 2);
        assert_eq!(st_mag.explicit_mods[0].affix_name.as_deref(), Some("Bully's"));
        assert_eq!(st_mag.explicit_mods[0].tier_rank, Some(2));
        assert_eq!(st_mag.explicit_mods[0].tier_ilvl, Some(8));
        assert_eq!(st_mag.explicit_mods[1].affix_name.as_deref(), Some("of the Lizard"));
        assert_eq!(st_mag.explicit_mods[1].tier_rank, Some(2));
        assert_eq!(st_mag.explicit_mods[1].tier_ilvl, Some(5));

        // 2. Rare Body Armour with 3 prefixes (+135 Life, +92% Armour, +120 flat Armour):
        //    `other_prefixes == 1` rules out 3-mod split and rolls exceed hybrid max -> ONLY Case 2 fits -> ZERO ambiguity!
        let three_prefix_chest = "\
Item Class: Body Armours
Rarity: Rare
Iron Shell
Titan Plate
--------
Item Level: 82
--------
+135 to maximum Life
92% increased Armour
+120 to Armour
+42% to Fire Resistance
";
        let st_chest = CraftItemState::parse(three_prefix_chest, Some(&pool));
        assert!(
            !st_chest.hybrid_ambiguous,
            "3-prefix Rare Body Armour with standalone rolls outside hybrid range must not require Alt+Ctrl+C: {:?}",
            st_chest.hybrid_warning
        );
        assert_eq!(st_chest.explicit_mods[0].tier_rank, Some(1));

        // 3. Rare Body Armour with ONLY 2 prefixes (+125 Life, +92% Armour) where a 3-prefix split
        //    (Stout 80-99 + Fencer's 25-35 = 105-134 Life; Fortified 50-67 + Fencer's 25-35 = 75-102% Armour)
        //    IS mathematically possible -> honestly stays flagged hybrid_ambiguous!
        let two_prefix_ambig = "\
Item Class: Body Armours
Rarity: Rare
Border Shell
Titan Plate
--------
Item Level: 82
--------
+125 to maximum Life
92% increased Armour
+42% to Fire Resistance
";
        let st_ambig = CraftItemState::parse(two_prefix_ambig, Some(&pool));
        assert!(
            st_ambig.hybrid_ambiguous,
            "Genuine 2-prefix vs 3-prefix hybrid overlap must stay flagged!"
        );

        // 4. Rare Mace with genuinely ambiguous Prefix (208% Phys + 55 Acc -> Merciless+Squire's iLv 23 OR Tyrannical+Emperor's iLv 60)
        //    PLUS an unambiguous Suffix (2.9 Life Regen iLv 5):
        //    - hybrid_ambiguous stays true (Fracture/Prefix count still guarded!)
        //    - hybrid_min_possible_ilvl == Some(23) (NOT iLv 1 Heavy, since 49 + 50 < 208!)
        //    - Dextral Suffix Erasure ignores Prefix ambiguity -> deterministic!
        //    - Plain Whittling sees Suffix iLv 5 < 23 strictly dominates -> deterministic!
        let mace_with_low_suf = "\
Item Class: Two Hand Maces
Rarity: Rare
Skull Crusher
Cultist Greathammer
--------
Item Level: 82
--------
208% increased Physical Damage
+55 to Accuracy Rating
2.9 Life Regeneration per second
+42% to Fire Resistance
";
        let st_mace = CraftItemState::parse(mace_with_low_suf, Some(&pool));
        assert!(st_mace.hybrid_ambiguous);
        assert_eq!(st_mace.hybrid_ambiguous_slot, Some(AffixSlot::Prefix));
        assert_eq!(st_mace.hybrid_min_possible_ilvl, Some(23));

        let dex = st_mace.whittling_with_erasure_target(AffixSlot::Suffix);
        assert!(!dex.is_ambiguous, "Dextral Suffix Erasure must ignore Prefix ambiguity: {dex:?}");
        assert_eq!(dex.target_ilvl, Some(5));

        let all_w = st_mace.whittling_target();
        assert!(
            !all_w.is_ambiguous,
            "Unambiguous iLv 5 Suffix strictly below min possible Prefix iLv 23 must make Whittling deterministic: {all_w:?}"
        );
        assert_eq!(all_w.target_ilvl, Some(5));
    }

    #[test]
    fn r02_01_base_implicit_grants_skill_and_mixed_implicits_never_leak_bloodmarked() {
        let shield_raw = "\
Item Class: Shields
Rarity: Rare
Aegis Wall
Tower Shield
--------
Item Level: 82
--------
Grants Skill: Raise Shield
+15% to Fire Resistance (implicit)
--------
+80 to maximum Life
+40% to Cold Resistance
";
        let st = CraftItemState::parse(shield_raw, None);
        assert!(!st.has_bloodmarked_skill(), "Raise Shield must NOT trigger Bloodmarked hazard");
        assert_eq!(st.explicit_mods.len(), 2, "Implicits must not leak into explicits: {:?}", st.explicit_mods);
        assert_eq!(st.implicit_lines.len(), 2);

        for skill in ["Parry", "Spear Throw", "Shrapnel Trap"] {
            let raw = format!(
                "Item Class: Spears\nRarity: Rare\nPike\nIron Spear\n--------\nItem Level: 80\n--------\nGrants Skill: {skill}\n--------\n+50 to Accuracy Rating\n"
            );
            let s = CraftItemState::parse(&raw, None);
            assert!(!s.has_bloodmarked_skill(), "{skill} must not be Bloodmarked");
            assert_eq!(s.explicit_mods.len(), 1);
            assert_eq!(s.implicit_lines, vec![format!("Grants Skill: {skill}")]);
        }

        // Real Bloodmarked skill on Amulet MUST still trigger Bloodmarked hazard!
        let bm_amulet = "\
Item Class: Amulets
Rarity: Rare
Crimson Charm
Solar Amulet
--------
Item Level: 82
--------
Grants Skill: Impurity
+80 to maximum Life
";
        let st_bm = CraftItemState::parse(bm_amulet, None);
        assert!(st_bm.has_bloodmarked_skill());
        assert_eq!(st_bm.explicit_mods.len(), 2);
    }

    #[test]
    fn r02_02_05_06_07_10_11_cross_slot_hybrid_catalyst_ties_nonadj_magic_and_headers() {
        let mut export = CraftPoolExport {
            bases: vec![
            CraftBase {
                name: "Titan Plate".into(),
                item_type: "Body Armour".into(),
                tags: vec!["default".into(), "armour".into(), "body_armour".into(), "str_armour".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Breach Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Fists of Stone".into(),
                item_type: "Gloves".into(),
                tags: vec!["default".into(), "armour".into(), "gloves".into(), "dex_int_armour".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Ruby".into(),
                item_type: "Jewel".into(),
                tags: vec!["default".into(), "jewel".into()],
                max_prefixes: 2,
                max_suffixes: 2,
                ..Default::default()
            },
            ],
            ..Default::default()
        };
        let mk = |id: &str, pool: ModPoolKind, affix: &str, name: &str, group: &str, level: u8, stats: Vec<&str>, tag: &str, mtags: Vec<&str>| CraftMod {
            id: id.into(),
            pool,
            affix: affix.into(),
            name: name.into(),
            group: group.into(),
            level,
            stats: stats.into_iter().map(str::to_string).collect(),
            weight_keys: vec![tag.into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: mtags.into_iter().map(str::to_string).collect(),
            added_tags: vec![],
            trade_hashes: vec![],
        };
        export.mods = vec![
            // R02-02: Prefix hybrid (% Armour + Stun Threshold) vs Prefix % Armour + Suffix +Stun Threshold
            mk("ArmPctT1", ModPoolKind::Item, "Prefix", "Unconquerable", "DefencesPercent", 70, vec!["(80-100)% increased Armour"], "str_armour", vec!["defences"]),
            mk("ArmPctT3", ModPoolKind::Item, "Prefix", "Fortified", "DefencesPercent", 45, vec!["(60-79)% increased Armour"], "str_armour", vec!["defences"]),
            mk("ArmStunHyb", ModPoolKind::Item, "Prefix", "Sturdy", "LocalArmourAndStunThreshold", 30, vec!["(14-20)% increased Armour", "+(14-24) to Stun Threshold"], "str_armour", vec!["defences"]),
            mk("StunSuf", ModPoolKind::Item, "Suffix", "of Anchoring", "StunThreshold", 20, vec!["+(14-30) to Stun Threshold"], "armour", vec![]),
            // R02-06: Breach Ring Life tier + R02-07/10 Prefix & Suffix Rarity overlap
            mk("RingLifeT1", ModPoolKind::Item, "Prefix", "Vigorous", "IncreasedLife", 68, vec!["+(100-119) to maximum Life"], "ring", vec!["life"]),
            mk("RarityPre", ModPoolKind::Item, "Prefix", "Dragon's", "ItemFoundRarityIncrease", 60, vec!["(20-25)% increased Rarity of Items found"], "ring", vec![]),
            mk("RaritySuf", ModPoolKind::Item, "Suffix", "of Excavation", "ItemFoundRarityIncreaseSuffix", 45, vec!["(20-25)% increased Rarity of Items found"], "ring", vec![]),
            // R02-07: Non-adjacent hybrid & 3-line Magic hybrid on Fists of Stone (dex_int_armour)
            mk("EvEsBase3", ModPoolKind::Item, "Prefix", "Phantom's", "LocalIncreasedEvasionAndEnergyShieldAndBase", 55, vec![
                "+(15-21) to Evasion Rating",
                "+(7-8) to maximum Energy Shield",
                "(21-26)% increased Evasion and Energy Shield",
            ], "dex_int_armour", vec!["defences"]),
            mk("EvEsLifeHyb", ModPoolKind::Item, "Prefix", "Sprite's", "LocalIncreasedEvasionAndEnergyShieldAndLife", 40, vec![
                "(14-20)% increased Evasion and Energy Shield",
                "+(11-19) to maximum Life",
            ], "dex_int_armour", vec!["defences", "life"]),
            mk("FireResSuf", ModPoolKind::Item, "Suffix", "of the Volcano", "FireResistance", 65, vec!["+(36-40)% to Fire Resistance"], "armour", vec!["fire"]),
            // R02-10: Magic Jewel title refinement
            mk("JewelArmPre", ModPoolKind::Jewel, "Prefix", "Plated", "JewelArmour", 1, vec!["(10-15)% increased Armour"], "jewel", vec!["defences"]),
        ];
        let pool = CraftPool::from_export(export);

        // 1. R02-02: % Armour (90%) + Stun Threshold (+20) admits Case 2 (ArmPctT1 Prefix + StunSuf Suffix)
        //    AND Case 3 (ArmPctT3 Prefix + ArmStunHyb Prefix) -> spans P & S -> hybrid_ambiguous_slot == None!
        let cross_chest = "\
Item Class: Body Armours
Rarity: Rare
Aegis Shell
Titan Plate
--------
Item Level: 82
--------
90% increased Armour
+20 to Stun Threshold
";
        let st_cross = CraftItemState::parse(cross_chest, Some(&pool));
        assert!(st_cross.hybrid_ambiguous);
        assert_eq!(st_cross.hybrid_ambiguous_slot, None, "cross-slot P+S ambiguity must set slot = None");
        // Dextral Suffix Erasure MUST remain ambiguous when slot == None!
        assert!(st_cross.whittling_with_erasure_target(AffixSlot::Suffix).is_ambiguous);

        // 2. R02-06: 40% Life Catalyst Breach Ring (+161 Life = 115 * 1.40) matches RingLifeT1 with NO overflow!
        let breach_ring = "\
Item Class: Rings
Rarity: Rare
Vital Coil
Breach Ring
--------
Quality (Life Modifiers): +40%
--------
Item Level: 82
--------
+161 to maximum Life
";
        let st_breach = CraftItemState::parse(breach_ring, Some(&pool));
        assert!(!st_breach.hybrid_ambiguous, "Catalyst-boosted Breach Ring roll must not falsely overflow");
        assert_eq!(st_breach.explicit_mods[0].mod_id.as_deref(), Some("RingLifeT1"));
        assert_eq!(st_breach.explicit_mods[0].tier_ilvl, Some(68));

        // 3. R02-07: Plain Rare Ring with 22% Rarity ties Prefix (iLv 60) vs Suffix (iLv 45) -> tier_ilvl = None & slot ambiguous!
        let tied_rarity = "\
Item Class: Rings
Rarity: Rare
Lucky Band
Breach Ring
--------
Item Level: 82
--------
22% increased Rarity of Items found
";
        let st_tied = CraftItemState::parse(tied_rarity, Some(&pool));
        assert_eq!(st_tied.explicit_mods[0].tier_ilvl, None);
        assert_eq!(st_tied.explicit_mods[0].slot, AffixSlot::Unknown);
        assert!(st_tied.hybrid_ambiguous);

        // 4. R02-10: Magic Ring with merged Prefix+Suffix Rarity (`Dragon's Breach Ring of Excavation`, 45%)
        //    preserves BOTH Prefix and Suffix without overwriting stamped Prefix!
        let magic_rarity = "\
Item Class: Rings
Rarity: Magic
Dragon's Breach Ring of Excavation
--------
Item Level: 82
--------
45% increased Rarity of Items found
";
        let st_mr = CraftItemState::parse(magic_rarity, Some(&pool));
        assert_eq!(st_mr.explicit_mods.len(), 2, "Merged Magic P+S Rarity must keep both Prefix and Suffix");
        assert_eq!(st_mr.explicit_mods[0].slot, AffixSlot::Prefix);
        assert_eq!(st_mr.explicit_mods[0].affix_name.as_deref(), Some("Dragon's"));
        assert_eq!(st_mr.explicit_mods[1].slot, AffixSlot::Suffix);
        assert_eq!(st_mr.explicit_mods[1].affix_name.as_deref(), Some("of Excavation"));
        assert_eq!((st_mr.open_prefixes, st_mr.open_suffixes), (0, 0));

        // 5. R02-10: 3-line Magic hybrid on `"Fists of Stone"` (`Phantom's Fists of Stone of the Volcano`)
        //    AND Magic Jewel refinement!
        let magic_fists_3 = "\
Item Class: Gloves
Rarity: Magic
Phantom's Fists of Stone of the Volcano
--------
Item Level: 82
--------
+18 to Evasion Rating
+7 to maximum Energy Shield
24% increased Evasion and Energy Shield
+38% to Fire Resistance
";
        let st_mf = CraftItemState::parse(magic_fists_3, Some(&pool));
        assert_eq!(st_mf.base_name, "Fists of Stone");
        assert_eq!(st_mf.explicit_mods.len(), 2, "3-line hybrid must merge into 1 Prefix + 1 Suffix");
        assert_eq!(st_mf.explicit_mods[0].mod_id.as_deref(), Some("EvEsBase3"));
        assert_eq!(st_mf.explicit_mods[1].mod_id.as_deref(), Some("FireResSuf"));

        let magic_jewel = "\
Item Class: Jewels
Rarity: Magic
Plated Ruby
--------
Item Level: 82
--------
12% increased Armour
";
        let st_mj = CraftItemState::parse(magic_jewel, Some(&pool));
        assert_eq!(st_mj.explicit_mods[0].mod_id.as_deref(), Some("JewelArmPre"));

        // 6. R02-07: Non-adjacent 2-line hybrid on Rare Gloves (Fire Res sits between Ev/ES% and +Life)
        let nonadj = "\
Item Class: Gloves
Rarity: Rare
Mist Grips
Fists of Stone
--------
Item Level: 82
--------
18% increased Evasion and Energy Shield
+38% to Fire Resistance
+15 to maximum Life
";
        let st_na = CraftItemState::parse(nonadj, Some(&pool));
        assert_eq!(st_na.explicit_mods.len(), 2, "Non-adjacent 2-line hybrid must merge cleanly");
        assert!(st_na.explicit_mods.iter().any(|m| m.mod_id.as_deref() == Some("EvEsLifeHyb")));

        // 7. R02-08 & R02-11..14: Superior normal base, Alt+Ctrl+C Unique `{ Unique Modifier }` filtered,
        //    Alt+Ctrl+C `(1)` / `(3)` cap annotations stripped cleanly!
        let sup_norm = "\
Item Class: Gloves
Rarity: Normal
Superior Fists of Stone
--------
Requires Level 50, 40 Dex, 40 Int
Runic Ward: 120
--------
Item Level: 82
";
        let st_sn = CraftItemState::parse(sup_norm, Some(&pool));
        assert_eq!(st_sn.base_name, "Fists of Stone");
        assert!(st_sn.explicit_mods.is_empty());

        let adv_caps = "\
Item Class: Rings
Rarity: Rare
Eclipse Band
Dusk Ring
--------
Item Level: 82
--------
{ Corrupted Implicit Modifier }
+1(1) Prefix Modifier allowed (implicit) (unscalable)
-1(-1) Suffix Modifier allowed (implicit) (unscalable)
--------
{ Unique Modifier }
+100 to maximum Life
";
        let st_ac = CraftItemState::parse(adv_caps, Some(&pool));
        assert!(st_ac.is_advanced_copy);
        assert_eq!((st_ac.max_prefixes, st_ac.max_suffixes), (4, 2));
        assert_eq!(st_ac.explicit_mods.len(), 1, "{{ Unique Modifier }} header must be filtered out");
    }

    #[test]
    fn r02_04_overflow_partner_sum_case5_exact_min_and_skip_desecrated_essence() {
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Cultist Greathammer".into(),
            item_type: "Two Hand Mace".into(),
            tags: vec!["default".into(), "weapon".into(), "two_hand_weapon".into(), "mace".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        let mk = |id: &str, pool: ModPoolKind, affix: &str, group: &str, level: u8, stats: Vec<&str>, wval: u32| CraftMod {
            id: id.into(),
            pool,
            affix: affix.into(),
            name: id.into(),
            group: group.into(),
            level,
            stats: stats.into_iter().map(str::to_string).collect(),
            weight_keys: vec!["weapon".into(), "default".into()],
            weight_vals: vec![wval, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        export.mods = vec![
            mk("PhysT1", ModPoolKind::Item, "Prefix", "LocalPhys", 73, vec!["(155-169)% increased Physical Damage"], 1),
            mk("PhysT2", ModPoolKind::Item, "Prefix", "LocalPhys", 50, vec!["(120-139)% increased Physical Damage"], 1),
            // Higher-level hybrid appears BEFORE lower-level hybrid in pool order -> Case 5 must NOT break early!
            mk("HybHigh", ModPoolKind::Item, "Prefix", "LocalPhysAcc", 60, vec!["(40-50)% increased Physical Damage", "+(41-60) to Accuracy Rating"], 1),
            mk("HybLow", ModPoolKind::Item, "Prefix", "LocalPhysAcc", 15, vec!["(30-45)% increased Physical Damage", "+(41-60) to Accuracy Rating"], 1),
            mk("AccSuf", ModPoolKind::Item, "Suffix", "LocalAcc", 35, vec!["+(180-220) to Accuracy Rating"], 1),
            // Regular low extra-cold tier + zero-weight Essence-only higher tier
            mk("ExtraColdReg", ModPoolKind::Item, "Prefix", "ExtraCold", 40, vec!["Gain (10-15)% of Damage as Extra Cold Damage"], 1),
            mk("EssenceDamageasExtraCold2H", ModPoolKind::Item, "Prefix", "ExtraCold", 72, vec!["Gain (25-33)% of Damage as Extra Cold Damage"], 0),
        ];
        let pool = CraftPool::from_export(export);

        // 1. Partner Accuracy `+250` = Hyb (41-60) + AccSuf (180-220) exceeds `other_range` alone!
        //    `estimate_overflow_bounds` & Case 5 must BOTH find `HybLow` (iLv 15) + `AccSuf` (Suffix) ->
        //    min_possible_ilvl == Some(15) and slot == None (spans Prefix & Suffix!).
        let mace_sum = "\
Item Class: Two Hand Maces
Rarity: Rare
Crusher
Cultist Greathammer
--------
Item Level: 82
--------
200% increased Physical Damage
+250 to Accuracy Rating
";
        let st_sum = CraftItemState::parse(mace_sum, Some(&pool));
        assert!(st_sum.hybrid_ambiguous);
        assert_eq!(st_sum.hybrid_min_possible_ilvl, Some(15), "must find iLv 15 via partner sum & sorted Case 5");
        assert_eq!(st_sum.hybrid_ambiguous_slot, None, "involves Prefix Phys/Hyb + Suffix Acc");

        // 2. Desecrated & Essence-only mods outside regular Item tier ranges must NOT trigger false overflow!
        let ess_desec = "\
Item Class: Two Hand Maces
Rarity: Rare
Essence Maul
Cultist Greathammer
--------
Item Level: 82
--------
Gain 30% of Damage as Extra Cold Damage
210% increased Physical Damage (desecrated)
";
        let st_ed = CraftItemState::parse(ess_desec, Some(&pool));
        assert!(!st_ed.hybrid_ambiguous, "Essence-only and Desecrated mods must not trigger false overflow: {:?}", st_ed.hybrid_warning);
    }

    #[test]
    fn polish02_overflow_cross_slot_catalyst_adv_3stat_hybrids_and_magic_1p1s() {
        let mut export = CraftPoolExport {
            bases: vec![
                CraftBase {
                    name: "Titan Plate".into(),
                    item_type: "Body Armour".into(),
                    tags: vec!["default".into(), "armour".into(), "body_armour".into(), "str_armour".into()],
                    max_prefixes: 3,
                    max_suffixes: 3,
                    ..Default::default()
                },
                CraftBase {
                    name: "Iron Greaves".into(),
                    item_type: "Boots".into(),
                    tags: vec!["default".into(), "armour".into(), "boots".into(), "str_armour".into()],
                    max_prefixes: 3,
                    max_suffixes: 3,
                    ..Default::default()
                },
                CraftBase {
                    name: "Tower Shield".into(),
                    item_type: "Shield".into(),
                    tags: vec!["default".into(), "armour".into(), "shield".into(), "str_armour".into()],
                    max_prefixes: 3,
                    max_suffixes: 3,
                    ..Default::default()
                },
                CraftBase {
                    name: "Fists of Stone".into(),
                    item_type: "Gloves".into(),
                    tags: vec!["default".into(), "armour".into(), "gloves".into(), "dex_int_armour".into()],
                    max_prefixes: 3,
                    max_suffixes: 3,
                    ..Default::default()
                },
                CraftBase {
                    name: "Breach Ring".into(),
                    item_type: "Ring".into(),
                    tags: vec!["default".into(), "ring".into()],
                    max_prefixes: 3,
                    max_suffixes: 3,
                    ..Default::default()
                },
                CraftBase {
                    name: "Grasping Mail".into(),
                    item_type: "Body Armour".into(),
                    tags: vec!["default".into(), "armour".into(), "body_armour".into(), "str_dex_int_armour".into()],
                    max_prefixes: 3,
                    max_suffixes: 3,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mk = |id: &str, affix: &str, name: &str, group: &str, level: u8, stats: Vec<&str>, tag: &str, mtags: Vec<&str>| CraftMod {
            id: id.into(),
            pool: ModPoolKind::Item,
            affix: affix.into(),
            name: name.into(),
            group: group.into(),
            level,
            stats: stats.into_iter().map(str::to_string).collect(),
            weight_keys: vec![tag.into(), "default".into()],
            weight_vals: vec![1000, 0],
            mod_tags: mtags.into_iter().map(str::to_string).collect(),
            added_tags: vec![],
            trade_hashes: vec![],
        };
        export.mods = vec![
            // Defect 1 & 5: % Armour standalone tiers, Armour+Stun hybrid, Armour+Life hybrid, Stun Suffix, Fire Res Suffix
            mk("ArmPctT1", "Prefix", "Unconquerable", "DefencesPercent", 70, vec!["(80-100)% increased Armour"], "str_armour", vec!["defences"]),
            mk("ArmPctLow", "Prefix", "Reinforced", "DefencesPercent", 10, vec!["(14-24)% increased Armour"], "str_armour", vec!["defences"]),
            mk("ArmStunHyb", "Prefix", "Sturdy", "LocalArmourAndStunThreshold", 30, vec!["(14-20)% increased Armour", "+(14-24) to Stun Threshold"], "str_armour", vec!["defences"]),
            mk("ArmLifeHyb", "Prefix", "Fencer's", "BaseLocalDefencesAndLife", 40, vec!["(18-26)% increased Armour", "+(20-35) to maximum Life"], "str_armour", vec!["defences", "life"]),
            mk("LifePre", "Prefix", "Vigorous", "IncreasedLife", 60, vec!["+(60-80) to maximum Life"], "str_armour", vec!["life"]),
            mk("StunSuf", "Suffix", "of Anchoring", "StunThreshold", 20, vec!["+(14-30) to Stun Threshold"], "armour", vec![]),
            mk("FireResT1", "Suffix", "of Tzteosh", "FireResistance", 82, vec!["+(41-45)% to Fire Resistance"], "default", vec!["fire", "resistance"]),
            // Defect 3: Catalysed Alt+Ctrl+C on Breach Ring (40% Life) & Grasping Mail (20% Defence)
            mk("RingLifeT3", "Prefix", "Stout", "IncreasedLife", 36, vec!["+(60-71) to maximum Life"], "ring", vec!["life"]),
            mk("RingLifeT2", "Prefix", "Rotund", "IncreasedLife", 54, vec!["+(72-85) to maximum Life"], "ring", vec!["life"]),
            mk("RingLifeT1", "Prefix", "Vigorous", "IncreasedLife", 68, vec!["+(100-119) to maximum Life"], "ring", vec!["life"]),
            mk("GraspDefT2", "Prefix", "Fortified", "DefencesPercent", 50, vec!["(60-74)% increased Armour"], "str_dex_int_armour", vec!["defences"]),
            mk("GraspDefT1", "Prefix", "Unconquerable", "DefencesPercent", 75, vec!["(75-90)% increased Armour"], "str_dex_int_armour", vec!["defences"]),
            // Defect 4: 3-stat dual-defence hybrid `LocalIncreasedEvasionAndEnergyShieldAndBase`
            mk("EvaFlatT2", "Prefix", "Agile", "LocalEvasion", 35, vec!["+(15-24) to Evasion Rating"], "dex_int_armour", vec!["defences"]),
            mk("EsFlatT2", "Prefix", "Shining", "LocalEnergyShield", 35, vec!["+(6-10) to maximum Energy Shield"], "dex_int_armour", vec!["defences"]),
            mk("EvEsPctT1", "Prefix", "Impervious", "DefencesPercent", 72, vec!["(75-95)% increased Evasion and Energy Shield"], "dex_int_armour", vec!["defences"]),
            mk("EvEsPctT2", "Prefix", "Resilient", "DefencesPercent", 48, vec!["(55-74)% increased Evasion and Energy Shield"], "dex_int_armour", vec!["defences"]),
            mk("EvEsBase3", "Prefix", "Phantom's", "LocalIncreasedEvasionAndEnergyShieldAndBase", 55, vec![
                "+(15-21) to Evasion Rating",
                "+(7-8) to maximum Energy Shield",
                "(21-26)% increased Evasion and Energy Shield",
            ], "dex_int_armour", vec!["defences"]),
            mk("EvEsLifeHyb", "Prefix", "Sprite's", "LocalIncreasedEvasionAndEnergyShieldAndLife", 40, vec![
                "(14-20)% increased Evasion and Energy Shield",
                "+(11-19) to maximum Life",
            ], "dex_int_armour", vec!["defences", "life"]),
        ];
        let pool = CraftPool::from_export(export);

        // Defect 1 (P0 R02-02): Overflowing 115% Armour + low +20 Stun Threshold (parsed as phantom
        // Suffix iLv 20) + T1 Fire Res (real Suffix iLv 82). Neither plain Whittling nor
        // Dextral/Sinistral Erasure may trust the phantom Suffix's iLv 20!
        let r02_overflow = "\
Item Class: Body Armours
Rarity: Rare
Aegis Shell
Titan Plate
--------
Item Level: 82
--------
115% increased Armour
+20 to Stun Threshold
+44% to Fire Resistance
";
        let st_r02 = CraftItemState::parse(r02_overflow, Some(&pool));
        assert!(st_r02.hybrid_ambiguous);
        assert_eq!(st_r02.hybrid_ambiguous_slot, None, "cross-slot partner consumption must span P+S");
        assert_eq!(st_r02.hybrid_min_possible_ilvl, None, "cross-slot partner consumption must clear min_lv");
        assert!(st_r02.whittling_target().is_ambiguous, "plain Whittling must NOT trust phantom Suffix iLv 20");
        assert!(
            st_r02.whittling_with_erasure_target(AffixSlot::Suffix).is_ambiguous,
            "Dextral Erasure must NOT trust phantom Suffix iLv 20 and delete T1 Fire Res!"
        );
        assert!(
            st_r02.whittling_with_erasure_target(AffixSlot::Prefix).is_ambiguous,
            "Sinistral Erasure must remain ambiguous when cross-slot partner is consumed"
        );

        // Defect 3 (P1): Alt+Ctrl+C on 40% Life Catalyst Breach Ring & 20% Defence Catalyst Grasping Mail
        // RingLifeT2 (72-85) scaled 40% = (100-119), which collides with RingLifeT1 unscaled (100-119)!
        // With Catalyst scaling threaded into Alt+Ctrl+C, +110(100-119) resolves RingLifeT2 (iLv 54),
        // and +161(140-166) resolves RingLifeT1 (iLv 68)!
        let adv_breach = "\
Item Class: Rings
Rarity: Rare
Vital Coil
Breach Ring
--------
Quality (Life Modifiers): +40%
--------
Item Level: 82
--------
{ Prefix Modifier \"Rotund\" (Tier: 2) }
+110(100-119) to maximum Life
{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }
+44(41-45)% to Fire Resistance
";
        let st_ab = CraftItemState::parse(adv_breach, Some(&pool));
        assert_eq!(st_ab.explicit_mods[0].mod_id.as_deref(), Some("RingLifeT2"));
        assert_eq!(st_ab.explicit_mods[0].tier_ilvl, Some(54));
        assert_eq!(st_ab.explicit_mods[1].mod_id.as_deref(), Some("FireResT1"));

        let adv_breach_t1 = "\
Item Class: Rings
Rarity: Rare
Vital Coil
Breach Ring
--------
Quality (Life Modifiers): +40%
--------
Item Level: 82
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+161(140-166) to maximum Life
";
        let st_ab1 = CraftItemState::parse(adv_breach_t1, Some(&pool));
        assert_eq!(st_ab1.explicit_mods[0].mod_id.as_deref(), Some("RingLifeT1"));
        assert_eq!(st_ab1.explicit_mods[0].tier_ilvl, Some(68));

        // Grasping Mail with 20% Defence Catalyst: GraspDefT2 (60-74) * 1.2 = (72-88) vs GraspDefT1 (75-90) * 1.2 = (90-108)
        let adv_grasp = "\
Item Class: Body Armours
Rarity: Rare
Breach Coat
Grasping Mail
--------
Quality (Defence Modifiers): +20%
--------
Item Level: 82
--------
{ Prefix Modifier \"Fortified\" (Tier: 2) }
82(72-88)% increased Armour
";
        let st_ag = CraftItemState::parse(adv_grasp, Some(&pool));
        assert_eq!(st_ag.explicit_mods[0].mod_id.as_deref(), Some("GraspDefT2"));
        assert_eq!(st_ag.explicit_mods[0].tier_ilvl, Some(50));

        // Defect 4 (P1): 3-stat dual-defence hybrid visibility (both non-overflow & overflow)
        // and multi-family min_lv = None!
        // (a) Non-overflowing Rare Gloves: could be standalone (EvaFlatT2 + EsFlatT2 + EvEsPctT1)
        //     OR 3-stat EvEsBase3 + EvEsPctT2 -> must be hybrid_ambiguous with min_lv = None!
        let three_stat_non_ov = "\
Item Class: Gloves
Rarity: Rare
Mist Grips
Fists of Stone
--------
Item Level: 82
--------
+18 to Evasion Rating
+7 to maximum Energy Shield
85% increased Evasion and Energy Shield
+44% to Fire Resistance
";
        let st_3no = CraftItemState::parse(three_stat_non_ov, Some(&pool));
        assert!(st_3no.hybrid_ambiguous, "3-stat dual-defence hybrid ambiguity must be detected");
        assert_eq!(st_3no.hybrid_min_possible_ilvl, None, "3-stat hybrid must clear min_lv");
        assert_eq!(st_3no.hybrid_ambiguous_slot, Some(AffixSlot::Prefix));

        // (b) Overflowing 110% Eva+ES with +18 Eva & +7 ES -> 3-stat EvEsBase3 overflow sets min_lv = None!
        let three_stat_ov = "\
Item Class: Gloves
Rarity: Rare
Storm Grips
Fists of Stone
--------
Item Level: 82
--------
+18 to Evasion Rating
+7 to maximum Energy Shield
110% increased Evasion and Energy Shield
+44% to Fire Resistance
";
        let st_3ov = CraftItemState::parse(three_stat_ov, Some(&pool));
        assert!(st_3ov.hybrid_ambiguous);
        assert_eq!(st_3ov.hybrid_min_possible_ilvl, None, "3-stat overflow must clear min_lv");
        assert_eq!(st_3ov.hybrid_ambiguous_slot, Some(AffixSlot::Prefix));

        // (c) Missing 3rd sibling (+ES absent): EvEsBase3 cannot exist -> unambiguous!
        let missing_sib = "\
Item Class: Gloves
Rarity: Rare
Clear Grips
Fists of Stone
--------
Item Level: 82
--------
+18 to Evasion Rating
85% increased Evasion and Energy Shield
+44% to Fire Resistance
";
        let st_ms = CraftItemState::parse(missing_sib, Some(&pool));
        assert!(!st_ms.hybrid_ambiguous, "missing 3rd sibling must not falsely trigger 3-stat hybrid");

        // (d) 2+ distinct hybrid families (ArmLifeHyb + ArmStunHyb) contributing to overflowing % Armour -> min_lv = None!
        let two_fam_ov = "\
Item Class: Body Armours
Rarity: Rare
Bulwark Plate
Titan Plate
--------
Item Level: 82
--------
115% increased Armour
+28 to maximum Life
+20 to Stun Threshold
+44% to Fire Resistance
";
        let st_2f = CraftItemState::parse(two_fam_ov, Some(&pool));
        assert!(st_2f.hybrid_ambiguous);
        assert_eq!(st_2f.hybrid_min_possible_ilvl, None);
        assert_eq!(st_2f.hybrid_ambiguous_slot, None);

        // Defect 5 (P1): Plain Ctrl+C Magic 1P+1S Boots & Shields must NOT greedily merge into 1 Prefix hybrid!
        let magic_boots_1p1s = "\
Item Class: Boots
Rarity: Magic
Reinforced Iron Greaves of Anchoring
--------
Item Level: 82
--------
18% increased Armour
+20 to Stun Threshold
";
        let st_mb = CraftItemState::parse(magic_boots_1p1s, Some(&pool));
        assert_eq!(st_mb.explicit_mods.len(), 2, "Magic 1P+1S Boots must NOT merge into 1 Prefix hybrid");
        assert_eq!(st_mb.explicit_mods[0].mod_id.as_deref(), Some("ArmPctLow"));
        assert_eq!(st_mb.explicit_mods[0].slot, AffixSlot::Prefix);
        assert_eq!(st_mb.explicit_mods[1].mod_id.as_deref(), Some("StunSuf"));
        assert_eq!(st_mb.explicit_mods[1].slot, AffixSlot::Suffix);
        assert_eq!((st_mb.open_prefixes, st_mb.open_suffixes), (0, 0));

        let magic_shield_1p1s = "\
Item Class: Shields
Rarity: Magic
Reinforced Tower Shield of Anchoring
--------
Item Level: 82
--------
18% increased Armour
+20 to Stun Threshold
";
        let st_msh = CraftItemState::parse(magic_shield_1p1s, Some(&pool));
        assert_eq!(st_msh.explicit_mods.len(), 2, "Magic 1P+1S Shield must NOT merge into 1 Prefix hybrid");
        assert_eq!(st_msh.explicit_mods[0].mod_id.as_deref(), Some("ArmPctLow"));
        assert_eq!(st_msh.explicit_mods[1].mod_id.as_deref(), Some("StunSuf"));
        assert_eq!((st_msh.open_prefixes, st_msh.open_suffixes), (0, 0));

        // True 2-line Magic hybrid (`Sturdy Iron Greaves`) STILL merges authoritatively via title!
        let magic_boots_hyb = "\
Item Class: Boots
Rarity: Magic
Sturdy Iron Greaves
--------
Item Level: 82
--------
18% increased Armour
+20 to Stun Threshold
";
        let st_mbh = CraftItemState::parse(magic_boots_hyb, Some(&pool));
        assert_eq!(st_mbh.explicit_mods.len(), 1, "True Magic hybrid must merge from exact title");
        assert_eq!(st_mbh.explicit_mods[0].mod_id.as_deref(), Some("ArmStunHyb"));
        assert_eq!(st_mbh.explicit_mods[0].slot, AffixSlot::Prefix);
        assert_eq!((st_mbh.open_prefixes, st_mbh.open_suffixes), (0, 1));
    }
}
