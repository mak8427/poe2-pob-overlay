//! PoE 2 1.0 item clipboard state parser (`Ctrl+C` & `Alt+Ctrl+C`), deterministic
//! Whittling / Erasure targeting, hybrid ambiguity detector, Bloodmark + Runeforging
//! hazard guard, and 4-point Pre-Sanctify / Pre-Vaal lock checklist.

mod hybrid;
mod hybrid_solver;
mod item_meta;
mod mods_advanced;
mod mods_plain;
mod parse;
mod range_match;

#[cfg(test)]
mod tests;

use crate::data::AffixSlot;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub use poe2_core::types::ItemRarity;
pub use range_match::strip_advanced_value_ranges;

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

const HYBRID_ALT_CTRL_C_MSG: &str = "Press Alt+Ctrl+C so Whittling checks the exact mod level instead of guessing merged hybrid lines.";

const BLOODMARK_RUNEFORGE_MSG: &str =
    "Do NOT Runeforge this item: Runeforging silently deletes Bloodmark-granted skills.";

impl CraftItemState {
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

    /// Open affix slots on the item at its current rarity (`Prefix` and/or `Suffix`).
    pub fn open_affix_slots(&self) -> Vec<AffixSlot> {
        let mut slots = Vec::with_capacity(2);
        if self.open_prefixes > 0 {
            slots.push(AffixSlot::Prefix);
        }
        if self.open_suffixes > 0 {
            slots.push(AffixSlot::Suffix);
        }
        slots
    }

    /// Open affix slots once upgraded to Rare (using `rare_open_prefixes/suffixes()`).
    pub fn open_rare_affix_slots(&self) -> Vec<AffixSlot> {
        let mut slots = Vec::with_capacity(2);
        if self.rare_open_prefixes() > 0 {
            slots.push(AffixSlot::Prefix);
        }
        if self.rare_open_suffixes() > 0 {
            slots.push(AffixSlot::Suffix);
        }
        slots
    }

    pub fn is_craftable(&self) -> bool {
        !self.corrupted
            && !self.mirrored
            && !self.sanctified
            && !self.unidentified
            && self.rarity.is_craftable()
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
        } else if self.rarity.is_unique_like() {
            Some("Unique item (standard orbs do not apply)")
        } else {
            None
        }
    }

    pub fn has_unrevealed_desecrated(&self) -> bool {
        self.explicit_mods
            .iter()
            .any(|m| m.is_unrevealed_desecrated)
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
            .filter(|m| !m.is_fractured && side.map(|s| m.slot == s).unwrap_or(true))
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
                format!(
                    "Has {}/{} Artificer sockets",
                    self.sockets, self.max_sockets
                )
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
            || (self.empty_sockets == 0
                && self.filled_rune_sockets >= self.sockets
                && self.sockets >= self.max_sockets);
        items.push(PreLockCheckItem {
            label: "Runes / Soul Cores Socketed".to_string(),
            passed: r_passed,
            applicable: runes_applicable,
            detail: if !runes_applicable {
                "No rune sockets on this slot".to_string()
            } else if r_passed {
                format!(
                    "All {}/{} sockets filled",
                    self.filled_rune_sockets, self.sockets
                )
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
