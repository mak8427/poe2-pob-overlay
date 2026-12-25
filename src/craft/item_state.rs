//! PoE 2 1.0 item clipboard state parser (`Ctrl+C` & `Alt+Ctrl+C`), deterministic
//! Whittling / Erasure targeting, hybrid ambiguity detector, Bloodmark + Runeforging
//! hazard guard, and 4-point Pre-Sanctify / Pre-Vaal lock checklist.

use crate::craft::data::{
    AffixSlot, CraftBase, CraftMod, CraftPool, ModPoolKind, is_mod_eligible_ordered,
    normalize_stat_skeleton, parse_base_affix_caps_detailed,
};
use serde::{Deserialize, Serialize};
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
    "Do NOT Runeforge this item — Runeforging silently deletes Bloodmark-granted skills!";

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
        let mut implicit_lines: Vec<String> = Vec::new();
        let mut enchant_lines: Vec<String> = Vec::new();

        let is_advanced_copy = normalized.contains("{ Prefix Modifier")
            || normalized.contains("{ Suffix Modifier")
            || normalized.contains("{ Fractured ")
            || normalized.contains("{ Desecrated ")
            || normalized.contains("{ Bloodmarked ")
            || normalized.contains("{ Implicit Modifier")
            || normalized.contains("{ Enchant Modifier");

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
                        base_name = clean;
                    }
                }
                _ => {
                    let (clean_first, dt1) = strip_drop_tier_suffix(title_lines[0]);
                    let (clean_second, dt2) = strip_drop_tier_suffix(title_lines[1]);
                    drop_tier = dt1.or(dt2);
                    item_name = clean_first;
                    base_name = clean_second;
                }
            }
        }

        // Canonicalize renamed pre-1.0 base names when pool is available.
        if let Some(p) = pool {
            base_name = p.normalize_base_name(&base_name).to_string();
        }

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
                } else if line.eq_ignore_ascii_case("Split") {
                    // Metadata flag — strip so it never enters explicit_mods.
                } else if let Some(rest) = line.strip_prefix("Item Level:") {
                    ilvl = parse_first_u8(rest).unwrap_or(ilvl);
                    saw_item_level = true;
                } else if line.starts_with("Note:") || line.starts_with("Place into ") {
                    // Stash note / socket instruction — strip.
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
                    if line.starts_with("Quality") {
                        if let Some(q) = parse_quality_line(line) {
                            quality = q.0;
                            if q.1.is_some() {
                                catalyst_kind = q.1;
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
            let is_reminder_line = |l: &&str| l.starts_with('(') && l.ends_with(')');
            let is_rune_line = |l: &&str| {
                l.ends_with("(rune)")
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
                    } else if l.ends_with("(rune)") {
                        runes.push(l.trim_end_matches("(rune)").trim().to_string());
                    }
                }
                continue;
            }

            let is_enchant_line =
                |l: &&str| l.ends_with("(enchant)") || l.starts_with("{ Enchant");
            let all_enchants = remaining.iter().any(is_enchant_line)
                && remaining
                    .iter()
                    .all(|l| is_enchant_line(l) || is_reminder_line(l));
            if all_enchants {
                for &l in &remaining {
                    if !l.starts_with('{') && !is_reminder_line(&l) {
                        let clean = l.trim_end_matches("(enchant)").trim().to_string();
                        if let Some(notable) = extract_allocates_notable(&clean) {
                            anoint = Some(notable);
                        }
                        enchant_lines.push(clean);
                    }
                }
                continue;
            }

            let is_implicit_line =
                |l: &&str| l.ends_with("(implicit)") || l.starts_with("{ Implicit");
            let all_implicits = remaining.iter().any(is_implicit_line)
                && remaining
                    .iter()
                    .all(|l| is_implicit_line(l) || is_reminder_line(l));
            if all_implicits {
                for &l in &remaining {
                    if !l.starts_with('{') && !is_reminder_line(&l) {
                        let clean = l.trim_end_matches("(implicit)").trim().to_string();
                        if let Some(notable) = extract_allocates_notable(&clean) {
                            anoint = Some(notable);
                        }
                        implicit_lines.push(clean);
                    }
                }
                continue;
            }

            // Base Granted Skill implicit section on Wands/Staves/Sceptres/Shields/Amulets
            // (in PoE 2 clipboard text this section appears AFTER `Item Level:` and uses
            // `Grants Skill: Level N <Name>`, whereas Bloodmarked explicit skills omit `Level N`).
            let has_level_granted_skill = remaining
                .iter()
                .any(|l| l.starts_with("Grants Skill: Level "));
            if (has_level_granted_skill
                && remaining.iter().all(|l| {
                    l.starts_with("Grants Skill: Level ")
                        || l.starts_with('(')
                        || l.starts_with('{')
                }))
                || (!saw_item_level
                    && remaining
                        .iter()
                        .all(|l| l.starts_with("Grants Skill:") || l.starts_with('(')))
            {
                for &l in &remaining {
                    if l.starts_with("Grants Skill:") {
                        implicit_lines.push(l.to_string());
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
        let base_meta = pool.and_then(|p| p.find_base(&base_name));
        let item_type = base_meta
            .map(|b| b.item_type.clone())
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

        // 3. Parse explicit modifiers per-section (sections with `{ ... Modifier ... }` headers use
        //    advanced block parsing; headerless sections such as Alt+Ctrl+C Uniques fall back to
        //    plain parsing with advanced roll-range stripping so explicit mods are never dropped!).
        let mut explicit_mods = Vec::new();
        let mut tier_cache: TierRankCache<'_> = HashMap::new();
        for sec in &raw_explicit_sections {
            let sec_has_adv_hdr = sec.iter().any(|l| parse_advanced_header(l).is_some());
            if sec_has_adv_hdr {
                explicit_mods.extend(parse_advanced_explicit_mods(
                    std::slice::from_ref(sec),
                    pool,
                    &effective_tags,
                    ilvl,
                    &mut tier_cache,
                ));
            } else {
                explicit_mods.extend(parse_plain_explicit_mods(
                    std::slice::from_ref(sec),
                    pool,
                    &effective_tags,
                    ilvl,
                    is_advanced_copy,
                    &mut tier_cache,
                ));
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

        // 5. Hybrid ambiguity check — ONLY on plain Ctrl+C Rare items (Magic/Normal items cannot
        //    stack hybrid + standalone prefixes and cannot be Whittled or Fractured), using an
        //    exact pool decomposition solver so unambiguous Rares never nag for Alt+Ctrl+C!
        let (hybrid_ambiguous, hybrid_warning, hybrid_min_possible_ilvl, hybrid_ambiguous_slot) =
            if !is_advanced_copy && rarity == ItemRarity::Rare {
                detect_hybrid_ambiguity(
                    &explicit_mods,
                    pool,
                    &effective_tags,
                    ilvl,
                    rare_max_prefixes,
                )
            } else {
                (false, None, None, None)
            };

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
        let max_quality = compute_max_quality(&base_name, &implicit_lines);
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
            Some("Corrupted — permanently locked")
        } else if self.sanctified {
            Some("Sanctified — permanently locked")
        } else if self.mirrored {
            Some("Mirrored — cannot be modified")
        } else if self.unidentified {
            Some("Unidentified — identify with a Scroll of Wisdom first")
        } else if self.rarity == ItemRarity::Unique {
            Some("Unique item — regular crafting orbs do not apply")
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
                    "Unrevealed Desecrated mod present! Reveal it at the Well of Souls before Whittling — unrevealed mods desync the Whittling preview and cause unpredictable removals."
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
            && tied
                .iter()
                .all(|m| self.hybrid_ambiguous_slot.is_none_or(|s| m.slot != s))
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
                "One or more mods did not resolve an exact level — press Alt+Ctrl+C for 100% certainty."
                    .to_string(),
            )
        } else if is_tie {
            Some(format!(
                "Tied at iLv {min_lvl} — {label} picks randomly among {} mods.",
                target_indices.len()
            ))
        } else {
            None
        };

        let summary = if is_ambiguous {
            format!(
                "{label}: Ambiguous (tentative iLv {min_lvl} — press Alt+Ctrl+C to verify exact mod levels)"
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
                detail: "Reveal this Desecrated mod at the Well of Souls before Whittling — unrevealed mods desync the Whittling highlight. (Keeping it unrevealed IS safe for the 1/3 Fracturing Orb trick!)".to_string(),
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
                title: "Merged Hybrid Mod — Use Alt+Ctrl+C".to_string(),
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
                    "Quality is only {}%/{}% — max quality before locking",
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
                    "Only {}/{} sockets — use Artificer's Orb before locking",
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
                "Missing Anoint — instill with Liquid Emotions before locking".to_string()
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
                    "{} empty socket(s) — socket Runes or Soul Cores before Sanctifying/Vaaling",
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
    let cat = if let Some(open) = line.find('(') {
        if let Some(close) = line[open + 1..].find(')') {
            let inner = line[open + 1..open + 1 + close].trim();
            if inner.to_ascii_lowercase().contains("modifier") {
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
    let after_colon = line.split_once(':')?.1;
    let q = parse_first_u8(after_colon)?;
    Some((q, cat))
}

fn extract_allocates_notable(line: &str) -> Option<String> {
    let cleaned = line
        .trim()
        .trim_end_matches("(enchant)")
        .trim_end_matches("(implicit)")
        .trim();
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

fn is_metadata_or_property_section(sec: &[&str]) -> bool {
    sec.iter().any(|&l| {
        starts_with_ascii_ci(l, "Requirements:")
            || starts_with_ascii_ci(l, "Requires:")
            || starts_with_ascii_ci(l, "Level:")
            || starts_with_ascii_ci(l, "Str:")
            || starts_with_ascii_ci(l, "Dex:")
            || starts_with_ascii_ci(l, "Int:")
            || starts_with_ascii_ci(l, "Quality")
            || starts_with_ascii_ci(l, "Sockets:")
            || starts_with_ascii_ci(l, "Armour:")
            || starts_with_ascii_ci(l, "Evasion Rating:")
            || starts_with_ascii_ci(l, "Evasion:")
            || starts_with_ascii_ci(l, "Energy Shield:")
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

fn compute_max_quality(base_name: &str, implicit_lines: &[String]) -> u8 {
    let lb = base_name.to_ascii_lowercase();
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
    let num: u8 = parts.next()?.parse().ok()?;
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
    let digits = tok.trim_start_matches('+');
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

/// Strips trailing `(fractured)` / `(desecrated)` tags in any order.
fn strip_trailing_mod_tags(raw: &str) -> (&str, bool, bool) {
    let mut cur = raw.trim();
    let mut is_fractured = false;
    let mut is_desecrated = false;
    loop {
        if let Some(rest) = cur.strip_suffix("(fractured)") {
            is_fractured = true;
            cur = rest.trim_end();
        } else if let Some(rest) = cur.strip_suffix("(desecrated)") {
            is_desecrated = true;
            cur = rest.trim_end();
        } else {
            break;
        }
    }
    (cur, is_fractured, is_desecrated)
}

fn parse_advanced_explicit_mods<'a>(
    sections: &[Vec<&str>],
    pool: Option<&'a CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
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
                        match_mod_for_advanced(p, &h, lines, &tag_refs, ilvl, tier_cache)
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
) -> bool {
    if !adv_bounds.is_empty() && mod_stat_ranges_exact_match(pool, m, adv_bounds) {
        return true;
    }
    !rolled_nums.is_empty() && mod_stat_ranges_contain(pool, m, rolled_nums)
}

fn match_mod_for_advanced<'a>(
    pool: &'a CraftPool,
    hdr: &ParsedAdvancedHeader,
    lines: &[String],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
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
            tier_cache,
        );
        // If desecrated mod unveiled a regular ModItem entry and Veiled subset missed range/match,
        // also check full `raw_cands`.
        if hdr.is_desecrated
            && pool_cands.len() < raw_cands.len()
            && best_from_name
                .map(|(m, _)| {
                    !rolled_nums.is_empty()
                        && !candidate_matches_ranges(Some(pool), m, &rolled_nums, &adv_bounds)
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
                || candidate_matches_ranges(Some(pool), m, &rolled_nums, &adv_bounds))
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
            tier_cache,
        );
        if hdr.is_desecrated
            && pool_cands.len() < raw_cands.len()
            && best_from_stat
                .map(|(m, _)| {
                    !rolled_nums.is_empty()
                        && !candidate_matches_ranges(Some(pool), m, &rolled_nums, &adv_bounds)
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
                tier_cache,
            )
            && best_from_stat.map(|(_, s)| full_best.1 > s).unwrap_or(true)
        {
            best_from_stat = Some(full_best);
        }
    }

    match (best_from_name, best_from_stat) {
        (Some((mn, sn)), Some((ms, ss))) => {
            let n_ok = candidate_matches_ranges(Some(pool), mn, &rolled_nums, &adv_bounds);
            let s_ok = candidate_matches_ranges(Some(pool), ms, &rolled_nums, &adv_bounds);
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

fn parse_plain_explicit_mods<'a>(
    sections: &[Vec<&str>],
    pool: Option<&'a CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    strip_adv_ranges: bool,
    tier_cache: &mut TierRankCache<'a>,
) -> Vec<ResolvedCraftMod> {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut cand_buf: Vec<&'a CraftMod> = Vec::new();
    let mut multi_buf: Vec<&'a CraftMod> = Vec::new();

    for sec in sections {
        let lines: Vec<&str> = sec
            .iter()
            .copied()
            .filter(|raw| !(raw.starts_with('(') && raw.ends_with(')')))
            .collect();
        let mut i = 0usize;

        while i < lines.len() {
            let raw = lines[i];
            if is_unrevealed_desecrated_line(raw) {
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
                i += 1;
                continue;
            }

            let (clean_first, is_fractured, is_desecrated) = strip_trailing_mod_tags(raw);
            let prefer_pool = if is_desecrated {
                Some(ModPoolKind::Veiled)
            } else {
                None
            };

            let first_skel = normalize_stat_skeleton(clean_first);
            let first_lookup = pool.and_then(|p| p.stat_skeleton_lookup(&first_skel));

            // Greedily try merging adjacent raw lines (k = 3, then k = 2) ONLY when the first
            // line's skeleton bucket actually contains at least one multi-line `CraftMod`!
            let mut merged_match: Option<(usize, &'a CraftMod, String)> = None;
            if let (Some(p), Some((first_skel_id, first_cands_idx, true))) = (pool, first_lookup) {
                let max_k = 3usize.min(lines.len() - i);
                for k in (2..=max_k).rev() {
                    let slice = &lines[i..i + k];
                    if slice.iter().any(|l| {
                        let (_, lf, ld) = strip_trailing_mod_tags(l);
                        is_unrevealed_desecrated_line(l)
                            || lf != is_fractured
                            || ld != is_desecrated
                    }) {
                        continue;
                    }
                    let cleans: Vec<&str> =
                        slice.iter().map(|l| strip_trailing_mod_tags(l).0).collect();
                    let mut skels: Vec<String> = Vec::with_capacity(k);
                    let mut skel_ids: Vec<Option<u32>> = Vec::with_capacity(k);
                    skels.push(first_skel.clone());
                    skel_ids.push(Some(first_skel_id));
                    for c in &cleans[1..] {
                        let s = normalize_stat_skeleton(c);
                        let sid = p.stat_skeleton_id(&s);
                        skels.push(s);
                        skel_ids.push(sid);
                    }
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
                        // Only merge numeric hybrids when the rolled values actually fit a single
                        // multi-line tier (so merged standalone+hybrid like 208% Phys + 55 Acc
                        // stays unmerged and triggers hybrid ambiguity!).
                        if nums.is_empty() || mod_stat_ranges_contain(Some(p), m, &nums) {
                            multi_buf.push(m);
                        }
                    }

                    if let Some((best, _)) = pick_best_mod_candidate_scored(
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
                        merged_match = Some((k, best, joined));
                        break;
                    }
                }
            }

            let (consumed, clean_owned, matched) = if let Some((k, m, joined)) = merged_match {
                (k, joined, Some(m))
            } else {
                let single = if let (Some(p), Some((first_skel_id, first_cands_idx, _))) =
                    (pool, first_lookup)
                {
                    cand_buf.clear();
                    cand_buf.extend(first_cands_idx.iter().map(|&idx| &p.mods[idx as usize]));
                    let skels = std::slice::from_ref(&first_skel);
                    let skel_ids = [Some(first_skel_id)];
                    let nums = extract_rolled_numbers(clean_first);
                    let adv_bounds = if strip_adv_ranges {
                        extract_advanced_bounds(clean_first)
                    } else {
                        Vec::new()
                    };
                    pick_best_mod_candidate_scored(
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
                        tier_cache,
                    )
                    .map(|(m, _)| m)
                } else {
                    None
                };
                let display = if strip_adv_ranges {
                    strip_advanced_value_ranges(clean_first)
                } else {
                    clean_first.to_string()
                };
                (1usize, display, single)
            };

            let clean_low = clean_owned.to_ascii_lowercase();
            let looks_trigger = line_looks_like_bloodmarked_trigger(&clean_low);
            let is_bloodmarked = matched
                .map(|m| m.pool == ModPoolKind::Bloodmarked)
                .unwrap_or(false)
                || clean_low.contains("bloodmarked")
                || (clean_owned.starts_with("Grants Skill:") && !clean_owned.contains("Level "))
                || looks_trigger;
            let grants_skill = matched.map(CraftMod::grants_skill).unwrap_or_else(|| {
                clean_low.contains("grants skill:") || looks_trigger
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
                    let slot = pool.map_or_else(|| m.slot(), |p| p.mod_slot(m));
                    (
                        Some(m.id.clone()),
                        m.group.clone(),
                        slot,
                        if m.name.is_empty() {
                            None
                        } else {
                            Some(m.name.clone())
                        },
                        Some(m.level),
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

            let tier_rank = matched.and_then(|m| {
                pool.and_then(|p| candidate_tier_rank_in_pool(p, m, &tag_refs, tier_cache))
            });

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
            i += consumed;
        }
    }

    out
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
    tier_cache: &mut TierRankCache<'a>,
) -> Option<(&'a CraftMod, i32)> {
    if cands.is_empty() {
        return None;
    }
    let mut best: Option<(&'a CraftMod, i32)> = None;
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
        if !adv_bounds.is_empty() && mod_stat_ranges_exact_match(pool, m, adv_bounds) {
            score += 80;
        }
        if !rolled_nums.is_empty() && mod_stat_ranges_contain(pool, m, rolled_nums) {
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

        if best.map(|(_, bs)| score > bs).unwrap_or(true) {
            best = Some((m, score));
        }
    }
    best
}

fn mod_stat_ranges_exact_match(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    adv_bounds: &[(f64, f64)],
) -> bool {
    if let Some(p) = pool
        && let Some(ranges) = p.mod_stat_ranges(m)
    {
        if ranges.is_empty() || ranges.len() != adv_bounds.len() {
            return false;
        }
        return ranges.iter().zip(adv_bounds.iter()).all(|(&(l1, h1), &(l2, h2))| {
            let (l1, h1) = (f64::from(l1), f64::from(h1));
            let (a1, b1) = if l1 <= h1 { (l1, h1) } else { (h1, l1) };
            let (a2, b2) = if l2 <= h2 { (l2, h2) } else { (h2, l2) };
            (a1 - a2).abs() <= 0.01 && (b1 - b2).abs() <= 0.01
        });
    }
    let ranges: Vec<(f64, f64)> = m
        .stats
        .iter()
        .flat_map(|s| extract_template_ranges(s))
        .collect();
    if ranges.is_empty() || ranges.len() != adv_bounds.len() {
        return false;
    }
    ranges.iter().zip(adv_bounds.iter()).all(|(&(l1, h1), &(l2, h2))| {
        let (a1, b1) = if l1 <= h1 { (l1, h1) } else { (h1, l1) };
        let (a2, b2) = if l2 <= h2 { (l2, h2) } else { (h2, l2) };
        (a1 - a2).abs() <= 0.01 && (b1 - b2).abs() <= 0.01
    })
}

fn extract_advanced_bounds(line: &str) -> Vec<(f64, f64)> {
    let trimmed = line
        .trim()
        .trim_end_matches("(fractured)")
        .trim_end_matches("(desecrated)")
        .trim();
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
            } else if let Ok(v) = inner.trim().parse::<f64>() {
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
                } else if let Ok(v) = inner.trim().parse::<f64>() {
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

fn mod_stat_ranges_contain(pool: Option<&CraftPool>, m: &CraftMod, rolled_nums: &[f64]) -> bool {
    if let Some(p) = pool
        && let Some(ranges) = p.mod_stat_ranges(m)
    {
        if ranges.is_empty() || ranges.len() != rolled_nums.len() {
            return false;
        }
        return ranges
            .iter()
            .zip(rolled_nums.iter())
            .all(|(&(lo, hi), &val)| {
                let (lo, hi) = (f64::from(lo), f64::from(hi));
                let (a, b) = if lo <= hi { (lo, hi) } else { (hi, lo) };
                val >= a - 0.01 && val <= b + 0.01
            });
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
        .all(|(&(lo, hi), &val)| {
            let (a, b) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            val >= a - 0.01 && val <= b + 0.01
        })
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
    // Handle `10-20` and `-50-30` (skip leading `-` when finding separator `-`)
    let search_start = if inner.starts_with('-') { 1 } else { 0 };
    let dash = inner[search_start..].find('-')? + search_start;
    let a = inner[..dash].parse::<f64>().ok()?;
    let b = inner[dash + 1..].parse::<f64>().ok()?;
    Some((a, b))
}

fn extract_rolled_numbers(line: &str) -> Vec<f64> {
    let clean = strip_advanced_value_ranges(line);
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

/// Strips `Alt+Ctrl+C` parenthesized roll ranges like `95(80-99)` -> `95` cleanly
/// while preserving multi-byte UTF-8 characters without mojibake.
pub fn strip_advanced_value_ranges(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && let Some(close_rel) = text[i + 1..].find(')')
        {
            let inner = &text[i + 1..i + 1 + close_rel];
            if !inner.is_empty()
                && inner
                    .bytes()
                    .all(|c| c.is_ascii_digit() || c == b'-' || c == b'.' || c == b'+')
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

/// Resolves a Magic item's exact Prefix and Suffix mods from its title
/// (e.g. `"Bully's Vagabond Armour of the Lizard"` -> Prefix `"Bully's"`, Suffix `"of the Lizard"`)
/// so plain `Ctrl+C` gets exact `mod_id`, `tier_rank`, and `tier_ilvl` with zero ambiguity.
fn refine_magic_mods_from_title<'a>(
    item_name: &str,
    base_name: &str,
    explicit_mods: &mut Vec<ResolvedCraftMod>,
    pool: &'a CraftPool,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    tier_cache: &mut TierRankCache<'a>,
) {
    let base_trim = base_name.trim();
    if base_trim.is_empty() || explicit_mods.is_empty() {
        return;
    }
    let mut title = item_name.trim();
    for lead in ["Superior ", "Exceptional ", "Socketed "] {
        if let Some(rest) = strip_ascii_prefix_ci(title, lead) {
            title = rest.trim_start();
        }
    }
    let title_low = title.to_ascii_lowercase();
    let base_low = base_trim.to_ascii_lowercase();
    let Some(base_pos) = title_low.find(&base_low) else {
        return;
    };
    let prefix_name = title
        .get(..base_pos)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let suffix_name = title
        .get(base_pos + base_low.len()..)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();

    for (want_name_opt, want_slot) in [
        (prefix_name, AffixSlot::Prefix),
        (suffix_name, AffixSlot::Suffix),
    ] {
        let Some(want_name) = want_name_opt else {
            continue;
        };
        let cands: Vec<&'a CraftMod> = pool
            .mods
            .iter()
            .filter(|m| {
                m.pool == ModPoolKind::Item
                    && m.name.eq_ignore_ascii_case(want_name)
                    && pool.mod_slot(m) == want_slot
                    && pool.is_mod_eligible(m, &tag_refs)
                    && (ilvl == 0 || m.level <= ilvl)
            })
            .collect();
        if cands.is_empty() {
            continue;
        }

        // 1) Try matching an existing `ResolvedCraftMod` (single or already-merged multi-line).
        let mut applied = false;
        for rm in explicit_mods.iter_mut() {
            if rm.is_unrevealed_desecrated {
                continue;
            }
            let lines: Vec<&str> = rm.line.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let skels: Vec<String> = lines.iter().map(|l| normalize_stat_skeleton(l)).collect();
            let nums: Vec<f64> = lines.iter().flat_map(|l| extract_rolled_numbers(l)).collect();
            if let Some(best) = pick_magic_title_candidate(pool, &cands, &skels, &nums) {
                stamp_resolved_from_craft_mod(rm, best, pool, &tag_refs, tier_cache);
                applied = true;
                break;
            }
        }
        if applied {
            continue;
        }

        // 2) If a 2-line hybrid Magic Prefix was parsed as 2 separate lines, merge them cleanly!
        if explicit_mods.len() >= 2 {
            let mut merge_pair: Option<(usize, usize, &'a CraftMod)> = None;
            'outer: for i in 0..explicit_mods.len() {
                if explicit_mods[i].line.contains('\n') {
                    continue;
                }
                for j in (i + 1)..explicit_mods.len() {
                    if explicit_mods[j].line.contains('\n') {
                        continue;
                    }
                    let skels = vec![
                        normalize_stat_skeleton(&explicit_mods[i].line),
                        normalize_stat_skeleton(&explicit_mods[j].line),
                    ];
                    let mut nums = extract_rolled_numbers(&explicit_mods[i].line);
                    nums.extend(extract_rolled_numbers(&explicit_mods[j].line));
                    if let Some(best) = pick_magic_title_candidate(pool, &cands, &skels, &nums) {
                        merge_pair = Some((i, j, best));
                        break 'outer;
                    }
                    let skels_rev = vec![skels[1].clone(), skels[0].clone()];
                    let mut nums_rev = extract_rolled_numbers(&explicit_mods[j].line);
                    nums_rev.extend(extract_rolled_numbers(&explicit_mods[i].line));
                    if let Some(best) = pick_magic_title_candidate(pool, &cands, &skels_rev, &nums_rev)
                    {
                        merge_pair = Some((j, i, best));
                        break 'outer;
                    }
                }
            }
            if let Some((first_idx, second_idx, best)) = merge_pair {
                let merged_line = format!(
                    "{}\n{}",
                    explicit_mods[first_idx].line, explicit_mods[second_idx].line
                );
                let keep_idx = first_idx.min(second_idx);
                let drop_idx = first_idx.max(second_idx);
                explicit_mods[keep_idx].line = merged_line;
                stamp_resolved_from_craft_mod(
                    &mut explicit_mods[keep_idx],
                    best,
                    pool,
                    &tag_refs,
                    tier_cache,
                );
                explicit_mods.remove(drop_idx);
            }
        }
    }
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn pick_magic_title_candidate<'a>(
    pool: &'a CraftPool,
    cands: &[&'a CraftMod],
    line_skels: &[String],
    rolled_nums: &[f64],
) -> Option<&'a CraftMod> {
    let mut best: Option<(&'a CraftMod, i32)> = None;
    for &m in cands {
        if m.stats.len() != line_skels.len() {
            continue;
        }
        let mod_skels: Vec<String> = m.stats.iter().map(|s| normalize_stat_skeleton(s)).collect();
        if mod_skels != line_skels {
            continue;
        }
        let mut score = 40;
        if !rolled_nums.is_empty() && mod_stat_ranges_contain(Some(pool), m, rolled_nums) {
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
/// Uses an exact mod-pool decomposition solver (respecting `ilvl` and `rare_max_prefixes`)
/// so unambiguous Rares (e.g., 3-prefix Life + %Armour + flat Armour) never nag for `Alt+Ctrl+C`,
/// while truly ambiguous items (e.g., `205% Phys + 52 Acc`) stay strictly protected and report
/// `min_possible_ilvl` + `ambiguous_slot` so unrelated Whittling targets remain deterministic.
fn detect_hybrid_ambiguity(
    mods: &[ResolvedCraftMod],
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    rare_max_prefixes: u8,
) -> (bool, Option<String>, Option<u8>, Option<AffixSlot>) {
    // 1. Pool-backed overflow check: if a rolled value EXCEEDS every single standalone tier range
    //    for its stat skeleton (e.g. `205% increased Physical Damage` = Tyrannical + Squire's),
    //    two mods definitely merged into one displayed line!
    if let Some(p) = pool {
        let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
        for m in mods {
            if m.is_unrevealed_desecrated || m.is_fractured || m.line.contains('\n') {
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
                if c.pool == ModPoolKind::Item
                    && p.is_mod_eligible(c, &tag_refs)
                    && (ilvl == 0 || c.level <= ilvl)
                {
                    saw_elig = true;
                    if mod_stat_ranges_contain(Some(p), c, &nums) {
                        any_contained = true;
                        break;
                    }
                }
            }
            if saw_elig && !any_contained {
                let (min_lvl, slot) = estimate_overflow_bounds(p, mods, m, &tag_refs, ilvl);
                return (
                    true,
                    Some(HYBRID_ALT_CTRL_C_MSG.to_string()),
                    min_lvl,
                    Some(slot),
                );
            }
        }
    }

    // 2. Classic PoE 2 merged hybrid pairs (all 3 families are Prefixes):
    //    - Phys% + Accuracy
    //    - %Armour / %Evasion / %ES + +Life / +Mana / +Stun Threshold
    //    - %Spell Damage + +Mana
    let classic_pairs = find_classic_hybrid_pairs(mods);
    if classic_pairs.is_empty() {
        return (false, None, None, None);
    }

    // Without a loaded CraftPool (e.g. unit tests passing `None`), fall back conservatively.
    let Some(p) = pool else {
        return (
            true,
            Some(HYBRID_ALT_CTRL_C_MSG.to_string()),
            None,
            Some(AffixSlot::Prefix),
        );
    };

    // With CraftPool loaded, mathematically solve each candidate hybrid pair against `ilvl`
    // and `rare_max_prefixes` — only flag ambiguity when >= 2 distinct decompositions fit!
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut any_ambig = false;
    let mut min_possible_ilvl: Option<u8> = None;

    for pair in classic_pairs {
        if let Some(pair_min_ilvl) =
            solve_hybrid_pair_ambiguity(p, mods, &pair, &tag_refs, ilvl, rare_max_prefixes)
        {
            any_ambig = true;
            if let Some(lv) = pair_min_ilvl {
                min_possible_ilvl = Some(min_possible_ilvl.map_or(lv, |cur| cur.min(lv)));
            }
        }
    }

    if any_ambig {
        (
            true,
            Some(HYBRID_ALT_CTRL_C_MSG.to_string()),
            min_possible_ilvl,
            Some(AffixSlot::Prefix),
        )
    } else {
        (false, None, None, None)
    }
}

struct HybridPairRef {
    /// Index of the mod carrying stat A (`% Phys`, `% Armour/Eva/ES`, `% Spell`).
    idx_a: usize,
    /// Index of the mod carrying stat B (`+Acc`, `+Life`, `+Mana`, `+Stun`).
    /// Equals `idx_a` if `parse_plain_explicit_mods` already merged both lines into one mod.
    idx_b: usize,
    line_a: String,
    line_b: String,
}

fn find_classic_hybrid_pairs(mods: &[ResolvedCraftMod]) -> Vec<HybridPairRef> {
    // Flatten `(mod_index, subline)` across non-fractured, non-desecrated explicit lines.
    let mut entries: Vec<(usize, String, String)> = Vec::new();
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_fractured {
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
    for (i, (mi_a, raw_a, low_a)) in entries.iter().enumerate() {
        let family = if low_a.contains("% increased physical damage") {
            1u8
        } else if low_a.contains("% increased armour")
            || low_a.contains("% increased evasion rating")
            || low_a.contains("% increased energy shield")
        {
            2u8
        } else if low_a.contains("more spell damage") || low_a.contains("increased spell damage") {
            3u8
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
            let matches_b = match family {
                1 => low_b.contains("to accuracy rating"),
                2 => {
                    low_b.contains("to maximum life")
                        || low_b.contains("to maximum mana")
                        || low_b.contains("to stun threshold")
                }
                3 => low_b.contains("to maximum mana"),
                _ => false,
            };
            if matches_b {
                pairs.push(HybridPairRef {
                    idx_a: *mi_a,
                    idx_b: *mi_b,
                    line_a: raw_a.clone(),
                    line_b: raw_b.clone(),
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

#[inline]
fn range_contains(r: (f64, f64), val: f64) -> bool {
    val >= r.0 - 0.01 && val <= r.1 + 0.01
}

/// Checks if a classic hybrid pair `(line_a, line_b)` admits >= 2 structurally distinct valid
/// decompositions in `pool` within `ilvl` and `rare_max_prefixes`.
///
/// Returns `None` if mathematically unambiguous (<= 1 decomposition);
/// returns `Some(min_possible_ilvl)` if genuinely ambiguous.
fn solve_hybrid_pair_ambiguity(
    pool: &CraftPool,
    mods: &[ResolvedCraftMod],
    pair: &HybridPairRef,
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    rare_max_prefixes: u8,
) -> Option<Option<u8>> {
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
    let avail_prefixes = rare_max_prefixes.saturating_sub(other_prefixes);

    // Gather eligible standalone A, standalone B, and 2-stat hybrid (A, B) mods at `<= ilvl`.
    type HybridRangeEntry = ((f64, f64), (f64, f64), u8);
    let mut sa_list: Vec<(f64, f64, u8)> = Vec::new();
    let mut sb_list: Vec<(f64, f64, u8)> = Vec::new();
    let mut hyb_list: Vec<HybridRangeEntry> = Vec::new();

    if let Some((_, idxs, _)) = pool.stat_skeleton_lookup(&skel_a) {
        for &idx in idxs {
            let c = &pool.mods[idx as usize];
            if c.pool != ModPoolKind::Item
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            if c.stats.len() == 1 {
                if let Some(r) = first_stat_range_of(pool, c, 0) {
                    sa_list.push((r.0, r.1, c.level));
                }
            } else if c.stats.len() == 2 {
                let s0 = normalize_stat_skeleton(&c.stats[0]);
                let s1 = normalize_stat_skeleton(&c.stats[1]);
                if s0 == skel_a && s1 == skel_b {
                    if let (Some(ra), Some(rb)) = (
                        first_stat_range_of(pool, c, 0),
                        first_stat_range_of(pool, c, 1),
                    ) {
                        hyb_list.push((ra, rb, c.level));
                    }
                } else if s0 == skel_b && s1 == skel_a
                    && let (Some(rb), Some(ra)) = (
                        first_stat_range_of(pool, c, 0),
                        first_stat_range_of(pool, c, 1),
                    )
                {
                    hyb_list.push((ra, rb, c.level));
                }
            }
        }
    }

    // If no eligible hybrid mod even exists for this base/ilvl, there is ZERO hybrid ambiguity!
    if hyb_list.is_empty() {
        return None;
    }

    if let Some((_, idxs, _)) = pool.stat_skeleton_lookup(&skel_b) {
        for &idx in idxs {
            let c = &pool.mods[idx as usize];
            if c.pool == ModPoolKind::Item
                && c.stats.len() == 1
                && pool.is_mod_eligible(c, tag_refs)
                && (ilvl == 0 || c.level <= ilvl)
                && let Some(r) = first_stat_range_of(pool, c, 0)
            {
                sb_list.push((r.0, r.1, c.level));
            }
        }
    }

    // Track distinct `(decomposition_kind, n_mods_used)` + distinct lowest-iLvl possibilities.
    let mut kinds: u8 = 0; // bitmask over the 5 decomposition kinds
    let mut min_ilvl_all: Option<u8> = None;
    let mut distinct_min_ilvls: Vec<u8> = Vec::new();
    let mut record = |kind_bit: u8, min_lv: u8| -> bool {
        kinds |= 1u8 << kind_bit;
        min_ilvl_all = Some(min_ilvl_all.map_or(min_lv, |cur| cur.min(min_lv)));
        if !distinct_min_ilvls.contains(&min_lv) {
            distinct_min_ilvls.push(min_lv);
        }
        distinct_min_ilvls.len() >= 2 && kinds.count_ones() >= 2
    };

    // Case 1 (1 prefix): pure single hybrid `h`
    if avail_prefixes >= 1 {
        for &(ra, rb, hl) in &hyb_list {
            if range_contains(ra, val_a) && range_contains(rb, val_b) {
                record(0, hl);
            }
        }
    }

    // Case 2 (2 prefixes): standalone A + standalone B
    if avail_prefixes >= 2 {
        let mut sa_hit_min: Option<u8> = None;
        for &(lo, hi, lv) in &sa_list {
            if range_contains((lo, hi), val_a) {
                sa_hit_min = Some(sa_hit_min.map_or(lv, |c| c.min(lv)));
            }
        }
        let mut sb_hit_min: Option<u8> = None;
        for &(lo, hi, lv) in &sb_list {
            if range_contains((lo, hi), val_b) {
                sb_hit_min = Some(sb_hit_min.map_or(lv, |c| c.min(lv)));
            }
        }
        if let (Some(la), Some(lb)) = (sa_hit_min, sb_hit_min) {
            record(1, la.min(lb));
        }

        // Case 3 (2 prefixes): hybrid `h` + standalone A (sums A, hybrid supplies B)
        for &(ra, rb, hl) in &hyb_list {
            if !range_contains(rb, val_b) {
                continue;
            }
            for &(lo, hi, lv) in &sa_list {
                if range_contains((ra.0 + lo, ra.1 + hi), val_a) {
                    record(2, hl.min(lv));
                }
            }
        }

        // Case 4 (2 prefixes): hybrid `h` + standalone B (hybrid supplies A, sums B)
        for &(ra, rb, hl) in &hyb_list {
            if !range_contains(ra, val_a) {
                continue;
            }
            for &(lo, hi, lv) in &sb_list {
                if range_contains((rb.0 + lo, rb.1 + hi), val_b) {
                    record(3, hl.min(lv));
                }
            }
        }
    }

    // Case 5 (3 prefixes): hybrid `h` + standalone A + standalone B
    if avail_prefixes >= 3 {
        'c5: for &(ra, rb, hl) in &hyb_list {
            let mut a_min: Option<u8> = None;
            for &(lo, hi, lv) in &sa_list {
                if range_contains((ra.0 + lo, ra.1 + hi), val_a) {
                    a_min = Some(a_min.map_or(lv, |c| c.min(lv)));
                }
            }
            let Some(la) = a_min else { continue };
            for &(lo, hi, lv) in &sb_list {
                if range_contains((rb.0 + lo, rb.1 + hi), val_b)
                    && record(4, hl.min(la).min(lv))
                {
                    break 'c5;
                }
            }
        }
    }

    // Ambiguous iff >= 2 structurally distinct decompositions fit (or multiple distinct min iLvls
    // inside a merged hybrid+standalone case, or 0 valid matches when hybrid pool exists).
    let n_kinds = kinds.count_ones();
    if n_kinds == 0 {
        return Some(None);
    }
    if n_kinds >= 2 || (distinct_min_ilvls.len() >= 2 && (kinds & !0b10) != 0) {
        Some(min_ilvl_all)
    } else {
        None
    }
}

fn estimate_overflow_bounds(
    pool: &CraftPool,
    mods: &[ResolvedCraftMod],
    overflow_mod: &ResolvedCraftMod,
    tag_refs: &HashSet<&str>,
    ilvl: u8,
) -> (Option<u8>, AffixSlot) {
    let slot = if overflow_mod.slot != AffixSlot::Unknown {
        overflow_mod.slot
    } else {
        AffixSlot::Prefix
    };
    let nums = extract_rolled_numbers(&overflow_mod.line);
    let Some(&overflow_val) = nums.first() else {
        return (None, slot);
    };
    let skel = normalize_stat_skeleton(&overflow_mod.line);
    let mut standalones: Vec<((f64, f64), u8)> = Vec::new();
    let mut hybrids: Vec<((f64, f64), u8)> = Vec::new();

    if let Some((_, idxs, _)) = pool.stat_skeleton_lookup(&skel) {
        let partner_lines: Vec<String> = mods
            .iter()
            .filter(|m| m.index != overflow_mod.index && !m.is_fractured)
            .map(|m| m.line.clone())
            .collect();
        for &idx in idxs {
            let c = &pool.mods[idx as usize];
            if c.pool != ModPoolKind::Item
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            if c.stats.len() == 1 {
                if let Some(r) = first_stat_range_of(pool, c, 0) {
                    standalones.push((r, c.level));
                }
            } else if c.stats.len() == 2 {
                let s0 = normalize_stat_skeleton(&c.stats[0]);
                let s1 = normalize_stat_skeleton(&c.stats[1]);
                let (my_idx, other_idx, other_skel) = if s0 == skel {
                    (0, 1, &s1)
                } else if s1 == skel {
                    (1, 0, &s0)
                } else {
                    continue;
                };
                let partner_ok = partner_lines.iter().any(|pl| {
                    normalize_stat_skeleton(pl) == *other_skel
                        && extract_rolled_numbers(pl).first().is_some_and(|&v| {
                            first_stat_range_of(pool, c, other_idx)
                                .is_some_and(|r| range_contains(r, v))
                        })
                });
                if partner_ok && let Some(r) = first_stat_range_of(pool, c, my_idx) {
                    hybrids.push((r, c.level));
                }
            }
        }
    }

    let mut min_lv: Option<u8> = None;
    for &(sr, sl) in &standalones {
        for &(hr, hl) in &hybrids {
            if range_contains((sr.0 + hr.0, sr.1 + hr.1), overflow_val) {
                let pair_min = sl.min(hl);
                min_lv = Some(min_lv.map_or(pair_min, |cur| cur.min(pair_min)));
            }
        }
    }
    (min_lv, slot)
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
}
