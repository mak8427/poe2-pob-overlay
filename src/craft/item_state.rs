//! PoE 2 1.0 item clipboard state parser (`Ctrl+C` & `Alt+Ctrl+C`), deterministic
//! Whittling / Erasure targeting, hybrid ambiguity detector, Bloodmark + Runeforging
//! hazard guard, and 4-point Pre-Sanctify / Pre-Vaal lock checklist.

use crate::craft::data::{
    AffixSlot, CraftMod, CraftPool, ModPoolKind, is_mod_eligible_ordered,
    normalize_stat_skeleton, parse_base_affix_caps_from_implicits,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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
            if sec.len() == 1 {
                let only = sec[0];
                if only.eq_ignore_ascii_case("Corrupted")
                    || only.eq_ignore_ascii_case("Twice Corrupted")
                {
                    corrupted = true;
                    continue;
                }
                if only.eq_ignore_ascii_case("Mirrored") {
                    mirrored = true;
                    continue;
                }
                if only.eq_ignore_ascii_case("Sanctified") {
                    sanctified = true;
                    continue;
                }
                if only.eq_ignore_ascii_case("Unidentified") {
                    unidentified = true;
                    continue;
                }
                if let Some(rest) = only.strip_prefix("Item Level:") {
                    ilvl = parse_first_u8(rest).unwrap_or(0);
                    saw_item_level = true;
                    continue;
                }
                if only.starts_with("Note:") || only.starts_with("Place into ") {
                    continue;
                }
            }

            // Requirements / Properties / Sockets sections
            if is_metadata_or_property_section(sec) {
                for &line in sec {
                    if let Some(rest) = line.strip_prefix("Item Level:") {
                        ilvl = parse_first_u8(rest).unwrap_or(ilvl);
                        saw_item_level = true;
                    } else if line.starts_with("Quality") {
                        if let Some(q) = parse_quality_line(line) {
                            quality = q.0;
                            if q.1.is_some() {
                                catalyst_kind = q.1;
                            }
                        }
                    } else if let Some(rest) = line.strip_prefix("Sockets:") {
                        sockets = rest
                            .split(|c: char| c.is_whitespace() || c == '-')
                            .filter(|tok| !tok.is_empty() && !tok.eq_ignore_ascii_case("J"))
                            .count() as u8;
                    } else if line.eq_ignore_ascii_case("Corrupted")
                        || line.eq_ignore_ascii_case("Twice Corrupted")
                    {
                        corrupted = true;
                    } else if line.eq_ignore_ascii_case("Mirrored") {
                        mirrored = true;
                    } else if line.eq_ignore_ascii_case("Sanctified") {
                        sanctified = true;
                    } else if line.eq_ignore_ascii_case("Unidentified") {
                        unidentified = true;
                    } else if let Some(dt) = parse_drop_tier_line(line) {
                        drop_tier = Some(dt);
                    }
                }
                continue;
            }

            // Rune / Enchant / Implicit / Granted Skill sections
            let all_runes = sec.iter().all(|l| {
                l.ends_with("(rune)")
                    || l.starts_with("Bonded:")
                    || l.starts_with("{ Rune")
                    || l.starts_with("{ Soul Core")
            });
            if all_runes {
                for &l in sec {
                    if l.ends_with("(rune)") {
                        runes.push(l.trim_end_matches("(rune)").trim().to_string());
                    }
                }
                continue;
            }

            let all_enchants = sec
                .iter()
                .all(|l| l.ends_with("(enchant)") || l.starts_with("{ Enchant"));
            if all_enchants {
                for &l in sec {
                    if !l.starts_with('{') {
                        let clean = l.trim_end_matches("(enchant)").trim().to_string();
                        if let Some(notable) = extract_allocates_notable(&clean) {
                            anoint = Some(notable);
                        }
                        enchant_lines.push(clean);
                    }
                }
                continue;
            }

            let all_implicits = sec
                .iter()
                .all(|l| l.ends_with("(implicit)") || l.starts_with("{ Implicit"));
            if all_implicits {
                for &l in sec {
                    if !l.starts_with('{') {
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
            let has_level_granted_skill = sec
                .iter()
                .any(|l| l.starts_with("Grants Skill: Level "));
            if (has_level_granted_skill
                && sec.iter().all(|l| {
                    l.starts_with("Grants Skill: Level ")
                        || l.starts_with('(')
                        || l.starts_with('{')
                }))
                || (!saw_item_level
                    && sec
                        .iter()
                        .all(|l| l.starts_with("Grants Skill:") || l.starts_with('(')))
            {
                for &l in sec {
                    if l.starts_with("Grants Skill:") {
                        implicit_lines.push(l.to_string());
                    }
                }
                continue;
            }

            // Flavour / reminder / currency instruction sections
            if is_flavour_or_reminder_section(sec, rarity) {
                continue;
            }

            // After Item Level (or any mod-bearing section containing explicit/fractured/desecrated lines)
            if saw_item_level || is_advanced_copy || has_mod_like_lines(sec) {
                raw_explicit_sections.push(sec.clone());
            }
        }

        // Derive item_type & base metadata from pool or Item Class fallback.
        let base_meta = pool.and_then(|p| p.find_base(&base_name));
        let item_type = base_meta
            .map(|b| b.item_type.clone())
            .unwrap_or_else(|| infer_item_type_from_class(&item_class, &base_name));

        let mut effective_tags: HashSet<String> = HashSet::new();
        if let Some(b) = base_meta {
            for t in &b.tags {
                effective_tags.insert(t.clone());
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

        // 3. Parse explicit modifiers (Alt+Ctrl+C advanced blocks vs normal Ctrl+C lines)
        let mut explicit_mods = if is_advanced_copy {
            parse_advanced_explicit_mods(&raw_explicit_sections, pool, &effective_tags, ilvl)
        } else {
            parse_plain_explicit_mods(&raw_explicit_sections, pool, &effective_tags, ilvl)
        };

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

        // 4. Hybrid ambiguity check (only on normal Ctrl+C without Alt!).
        let (hybrid_ambiguous, hybrid_warning) = if !is_advanced_copy && rarity != ItemRarity::Normal {
            detect_hybrid_ambiguity(&explicit_mods, pool, &effective_tags, ilvl)
        } else {
            (false, None)
        };

        // 5. True (max_prefixes, max_suffixes) and open slots.
        let (max_prefixes, max_suffixes) = if let Some(p) = pool {
            p.max_affix_caps(&base_name, &item_type, rarity.as_str(), &implicit_lines)
        } else {
            let (bp, bs) =
                parse_base_affix_caps_from_implicits(&base_name, &item_type, &implicit_lines);
            if rarity == ItemRarity::Magic {
                (bp.min(1), bs.min(1))
            } else {
                (bp, bs)
            }
        };

        let used_prefixes = explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Prefix)
            .count() as u8;
        let used_suffixes = explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Suffix)
            .count() as u8;
        let open_prefixes = max_prefixes.saturating_sub(used_prefixes);
        let open_suffixes = max_suffixes.saturating_sub(used_suffixes);

        // 6. Max Quality & Max Artificer Sockets in PoE 2 1.0.
        let max_quality = compute_max_quality(&base_name, &implicit_lines);
        let max_sockets = compute_max_artificer_sockets(&item_type, &base_name, &implicit_lines);
        let filled_rune_sockets = runes.len().min(u8::MAX as usize) as u8;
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
        }
    }

    pub fn effective_tag_refs(&self) -> HashSet<&str> {
        self.effective_tags.iter().map(String::as_str).collect()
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
        let is_ambiguous = any_unknown_ilvl || self.hybrid_ambiguous;

        let warning = if self.hybrid_ambiguous {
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

        let summary = if is_tie {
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

fn is_metadata_or_property_section(sec: &[&str]) -> bool {
    sec.iter().any(|&l| {
        l.starts_with("Requirements:")
            || l.starts_with("Level:")
            || l.starts_with("Str:")
            || l.starts_with("Dex:")
            || l.starts_with("Int:")
            || l.starts_with("Quality")
            || l.starts_with("Sockets:")
            || l.starts_with("Armour:")
            || l.starts_with("Evasion Rating:")
            || l.starts_with("Energy Shield:")
            || l.starts_with("Block chance:")
            || l.starts_with("Physical Damage:")
            || l.starts_with("Elemental Damage:")
            || l.starts_with("Chaos Damage:")
            || l.starts_with("Critical Hit Chance:")
            || l.starts_with("Attacks per Second:")
            || l.starts_with("Weapon Range:")
            || l.starts_with("Spirit:")
            || l.starts_with("Stack Size:")
            || l.starts_with("Charm Slots:")
    })
}

fn is_flavour_or_reminder_section(sec: &[&str], rarity: ItemRarity) -> bool {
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
) -> u8 {
    let lb = base_name.to_ascii_lowercase();
    if lb == "grasping ring" || lb == "corona amulet" {
        return 1;
    }
    if implicit_lines
        .iter()
        .any(|l| l.to_ascii_lowercase().contains("socketed items"))
    {
        return 1;
    }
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
    let slot = if low.contains("prefix modifier") {
        AffixSlot::Prefix
    } else if low.contains("suffix modifier") {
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

fn parse_advanced_explicit_mods(
    sections: &[Vec<&str>],
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
) -> Vec<ResolvedCraftMod> {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();

    for sec in sections {
        let mut cur_hdr: Option<ParsedAdvancedHeader> = None;
        let mut cur_lines: Vec<String> = Vec::new();

        let flush = |hdr: Option<ParsedAdvancedHeader>,
                     lines: &mut Vec<String>,
                     out: &mut Vec<ResolvedCraftMod>| {
            if let Some(h) = hdr {
                let joined = lines.join("\n");
                let clean_display = strip_advanced_value_ranges(&joined);
                let is_unrev = is_unrevealed_desecrated_line(&clean_display);
                let matched = pool.and_then(|p| {
                    match_mod_for_advanced(p, &h, lines, &tag_refs, ilvl)
                });
                let is_bloodmarked = h.is_bloodmarked
                    || matched
                        .map(|m| m.pool == ModPoolKind::Bloodmarked)
                        .unwrap_or(false);
                let grants_skill = matched.map(CraftMod::grants_skill).unwrap_or_else(|| {
                    clean_display.to_ascii_lowercase().contains("grants skill:")
                });
                let (mod_id, group, tier_ilvl, mod_tags, added_tags) = if let Some(m) = matched {
                    (
                        Some(m.id.clone()),
                        m.group.clone(),
                        Some(m.level),
                        if m.mod_tags.is_empty() {
                            h.header_tags.clone()
                        } else {
                            m.mod_tags.clone()
                        },
                        m.added_tags.clone(),
                    )
                } else {
                    (
                        None,
                        h.affix_name.clone().unwrap_or_default(),
                        None,
                        h.header_tags.clone(),
                        Vec::new(),
                    )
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
                        || lines.iter().any(|l| l.ends_with("(fractured)")),
                    is_desecrated: h.is_desecrated
                        || lines.iter().any(|l| l.ends_with("(desecrated)"))
                        || is_unrev,
                    is_unrevealed_desecrated: is_unrev,
                    is_bloodmarked,
                    grants_skill,
                    mod_tags,
                    added_tags,
                    line: clean_display,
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
            } else if is_unrevealed_desecrated_line(line) && cur_hdr.is_none() {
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
            } else if cur_hdr.is_some() {
                cur_lines.push(line.to_string());
            }
        }
        flush(cur_hdr, &mut cur_lines, &mut out);
    }

    out
}

fn match_mod_for_advanced<'a>(
    pool: &'a CraftPool,
    hdr: &ParsedAdvancedHeader,
    lines: &[String],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
) -> Option<&'a CraftMod> {
    let line_skels: Vec<String> = lines.iter().map(|l| normalize_stat_skeleton(l)).collect();
    let rolled_nums: Vec<f64> = lines
        .iter()
        .flat_map(|l| extract_rolled_numbers(l))
        .collect();

    if let Some(ref name) = hdr.affix_name {
        let mut cands = pool.find_mods_by_affix_name(name);
        cands.retain(|m| m.slot() == hdr.slot);
        if hdr.is_bloodmarked {
            let blood: Vec<&CraftMod> = cands
                .iter()
                .copied()
                .filter(|m| m.pool == ModPoolKind::Bloodmarked)
                .collect();
            if !blood.is_empty() {
                cands = blood;
            }
        }
        if let Some(best) = pick_best_mod_candidate(&cands, &line_skels, &rolled_nums, tag_refs, ilvl)
        {
            return Some(best);
        }
    }

    // Fallback: search by stat skeleton
    if let Some(first_line) = lines.first() {
        let mut cands = pool.find_mods_by_stat_line(first_line);
        cands.retain(|m| m.slot() == hdr.slot);
        if let Some(best) = pick_best_mod_candidate(&cands, &line_skels, &rolled_nums, tag_refs, ilvl)
        {
            return Some(best);
        }
    }

    None
}

fn parse_plain_explicit_mods(
    sections: &[Vec<&str>],
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
) -> Vec<ResolvedCraftMod> {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();

    for sec in sections {
        for &raw in sec {
            if raw.starts_with('(') && raw.ends_with(')') {
                continue;
            }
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
                continue;
            }

            let is_fractured = raw.ends_with("(fractured)");
            let is_desecrated = raw.ends_with("(desecrated)");
            let clean = raw
                .trim_end_matches("(fractured)")
                .trim_end_matches("(desecrated)")
                .trim();

            let matched = pool.and_then(|p| {
                let cands = p.find_mods_by_stat_line(clean);
                let skels = vec![normalize_stat_skeleton(clean)];
                let nums = extract_rolled_numbers(clean);
                pick_best_mod_candidate(&cands, &skels, &nums, &tag_refs, ilvl)
            });

            let is_bloodmarked = matched
                .map(|m| m.pool == ModPoolKind::Bloodmarked)
                .unwrap_or(false)
                || clean.to_ascii_lowercase().contains("bloodmarked")
                || (clean.starts_with("Grants Skill:")
                    && !clean.contains("Level "));
            let grants_skill = matched
                .map(CraftMod::grants_skill)
                .unwrap_or_else(|| clean.to_ascii_lowercase().contains("grants skill:"));

            let (mod_id, group, slot, affix_name, tier_ilvl, mod_tags, added_tags) =
                if let Some(m) = matched {
                    (
                        Some(m.id.clone()),
                        m.group.clone(),
                        m.slot(),
                        if m.name.is_empty() {
                            None
                        } else {
                            Some(m.name.clone())
                        },
                        Some(m.level),
                        m.mod_tags.clone(),
                        m.added_tags.clone(),
                    )
                } else {
                    (
                        None,
                        String::new(),
                        heuristic_slot_from_line(clean),
                        None,
                        None,
                        Vec::new(),
                        Vec::new(),
                    )
                };

            out.push(ResolvedCraftMod {
                index: out.len(),
                mod_id,
                group,
                slot,
                affix_name,
                tier_rank: None,
                tier_ilvl,
                is_fractured,
                is_desecrated,
                is_unrevealed_desecrated: false,
                is_bloodmarked,
                grants_skill,
                mod_tags,
                added_tags,
                line: clean.to_string(),
            });
        }
    }

    out
}

fn pick_best_mod_candidate<'a>(
    cands: &[&'a CraftMod],
    line_skels: &[String],
    rolled_nums: &[f64],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
) -> Option<&'a CraftMod> {
    if cands.is_empty() {
        return None;
    }
    let mut best: Option<(&'a CraftMod, i32)> = None;
    for &m in cands {
        let mut score: i32 = 0;
        let mod_skels: Vec<String> = m
            .stats
            .iter()
            .map(|s| normalize_stat_skeleton(s))
            .collect();
        let all_match = !line_skels.is_empty()
            && line_skels.iter().all(|ls| mod_skels.iter().any(|ms| ms == ls));
        if all_match {
            score += 40;
            if mod_skels.len() == line_skels.len() {
                score += 15;
            }
        } else if line_skels
            .iter()
            .any(|ls| mod_skels.iter().any(|ms| ms == ls))
        {
            score += 15;
        } else {
            continue;
        }

        if is_mod_eligible_ordered(m, tag_refs) {
            score += 30;
        }
        if ilvl == 0 || m.level <= ilvl {
            score += 10;
        }
        if !rolled_nums.is_empty() && mod_stat_ranges_contain(m, rolled_nums) {
            score += 50;
        }
        // Prefer Item/Veiled/Bloodmarked over Corrupted for explicit matching.
        match m.pool {
            ModPoolKind::Item => score += 8,
            ModPoolKind::Veiled | ModPoolKind::Bloodmarked => score += 6,
            ModPoolKind::Jewel => score += 4,
            ModPoolKind::Corrupted => score -= 10,
        }

        if best.map(|(_, bs)| score > bs).unwrap_or(true) {
            best = Some((m, score));
        }
    }
    best.map(|(m, _)| m)
}

fn mod_stat_ranges_contain(m: &CraftMod, rolled_nums: &[f64]) -> bool {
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
            let start = i;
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
            let start = i;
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
    out.trim_end_matches("(fractured)")
        .trim_end_matches("(desecrated)")
        .trim()
        .to_string()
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

/// Detects merged hybrid lines on plain `Ctrl+C` (no `Alt`) where standalone + hybrid
/// mods combine into a single displayed stat total, making exact `tier_ilvl` ambiguous.
fn detect_hybrid_ambiguity(
    mods: &[ResolvedCraftMod],
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
) -> (bool, Option<String>) {
    let lows: Vec<String> = mods.iter().map(|m| m.line.to_ascii_lowercase()).collect();
    let has = |needle: &str| lows.iter().any(|l| l.contains(needle));

    // Classic PoE 2 merged hybrid pairs:
    // 1) % increased Physical Damage + to Accuracy Rating (Weapon hybrid Phys/Acc)
    let phys_acc = has("% increased physical damage") && has("to accuracy rating");
    // 2) % increased Armour/Evasion/ES + +to maximum Life / +to maximum Mana / +to Stun Threshold
    let def_pct = has("% increased armour")
        || has("% increased evasion rating")
        || has("% increased energy shield");
    let def_hybrid = def_pct
        && (has("to maximum life") || has("to maximum mana") || has("to stun threshold"));
    // 3) % more/increased Spell Damage + +to maximum Mana (Wand/Staff/Focus hybrid Spell/Mana)
    let spell_mana = (has("more spell damage") || has("increased spell damage"))
        && has("to maximum mana");

    if phys_acc || def_hybrid || spell_mana {
        return (true, Some(HYBRID_ALT_CTRL_C_MSG.to_string()));
    }

    // Pool-backed check: if a rolled value EXCEEDS every single standalone tier range for its
    // stat skeleton (e.g. +210% increased Physical Damage = Tyrannical + Dictator's merged!).
    if let Some(p) = pool {
        let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
        for m in mods {
            if m.is_unrevealed_desecrated || m.is_fractured {
                continue;
            }
            let nums = extract_rolled_numbers(&m.line);
            if nums.is_empty() {
                continue;
            }
            let cands: Vec<&CraftMod> = p
                .find_mods_by_stat_line(&m.line)
                .into_iter()
                .filter(|c| {
                    c.pool == ModPoolKind::Item
                        && is_mod_eligible_ordered(c, &tag_refs)
                        && (ilvl == 0 || c.level <= ilvl)
                })
                .collect();
            if !cands.is_empty() && !cands.iter().any(|c| mod_stat_ranges_contain(c, &nums)) {
                return (true, Some(HYBRID_ALT_CTRL_C_MSG.to_string()));
            }
        }
    }

    (false, None)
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
