//! PoE 2 Build Archetype, Skill Combo & AoE/Single-Target Optimization Engine.
//!
//! Ready-to-drop-in module for `src/pob/archetypes.rs` (zero extra crates: `std`, `serde`, `serde_json`).
//! Loads the embedded PoE 2 1.0 (*Conquerors of Wraeclast*) meta atlas from
//! `../../assets/builds/poe2_archetypes.json` and provides:
//! 1. `detect_build_archetype`: auto-detects the loaded PoB 2 build's meta archetype,
//!    evaluates active vs partial/missing skill combos, and emits structured optimization tips
//!    split into AoE Clear, Single-Target Bossing, and Defense/Sustain (including Weapon-Set swap roles).
//! 2. `match_item_to_archetypes`: matches any hovered rare/unique/jewel item's parsed category,
//!    base stats, and affix combinations against all meta archetypes, returning ranked cross-build
//!    demand weighted by live poe.ninja meta share plus a clipboard-safe 6-feature vector for v0.6 pricing.

mod atlas;
mod demand;
mod demand_parse;
mod detect;
mod live_analysis;
mod live_combos;
mod live_combos_ext;
#[cfg(test)]
mod tests;

pub(crate) use live_analysis::auto_target_affixes_from_sensitivities;
pub use live_analysis::human_affix_label;
use poe2_core::text::contains_ascii_ci;
pub use poe2_core::types::{
    ArchetypeMatch, BuildArchetypeReport, ComboState, ComboStatus, ItemArchetypeDemand,
    ItemDemandFeatures, ItemDemandReport, OptimizationTip, ScalingPriority, StatSensitivity,
    UpgradeAxisFocus, WeaponSetAudit,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// =============================================================================
// Atlas Schema (matches assets/builds/poe2_archetypes.json)
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildArchetypeAtlas {
    pub schema_version: u32,
    pub patch: String,
    pub league: String,
    pub snapshot_date: String,
    pub total_ladder_chars: u64,
    pub archetypes: Vec<BuildArchetype>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildArchetype {
    pub id: String,
    pub name: String,
    pub class: String,
    pub ascendancy: String,
    pub meta_share_pct: f64,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub primary_skills: Vec<String>,
    #[serde(default)]
    pub support_tags: Vec<String>,
    #[serde(default)]
    pub combo_chains: Vec<ComboChain>,
    #[serde(default)]
    pub key_uniques: Vec<String>,
    #[serde(default)]
    pub keystones: Vec<String>,
    #[serde(default)]
    pub defense_layer: Vec<String>,
    #[serde(default)]
    pub weapon_sets: Option<WeaponSetRole>,
    #[serde(default)]
    pub aoe_clear_priorities: Vec<ScalingPriority>,
    #[serde(default)]
    pub single_target_priorities: Vec<ScalingPriority>,
    #[serde(default)]
    pub slot_affix_combos: HashMap<String, Vec<SlotAffixCombo>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComboChain {
    pub name: String,
    /// `"clear" | "boss" | "defense" | "utility"`
    pub role: String,
    #[serde(default)]
    pub trigger_or_setup: Vec<String>,
    #[serde(default)]
    pub payoff: Vec<String>,
    pub mechanics: String,
    #[serde(default)]
    pub scaling_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeaponSetRole {
    pub set1_role: String,
    #[serde(default)]
    pub set1_weapons: Vec<String>,
    pub set2_role: String,
    #[serde(default)]
    pub set2_weapons: Vec<String>,
    pub swap_mechanic: String,
}

/// Tuple `(role, weight, canonical_affixes)` serialized compactly as `["boss", 1.0, ["pdps", ...]]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotAffixCombo(pub String, pub f64, pub Vec<String>);

impl SlotAffixCombo {
    pub fn role(&self) -> &str {
        &self.0
    }
    pub fn weight(&self) -> f64 {
        self.1
    }
    pub fn affixes(&self) -> &[String] {
        &self.2
    }
}

// =============================================================================
// Live PoB 2 Engine Skill Graph & Stat Sensitivity Types (Zero-AI)
// =============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DamageShares {
    pub phys: f64,
    pub fire: f64,
    pub cold: f64,
    pub lightning: f64,
    pub chaos: f64,
}

impl DamageShares {
    pub fn total(&self) -> f64 {
        self.phys + self.fire + self.cold + self.lightning + self.chaos
    }

    pub fn dominant(&self) -> Option<(&'static str, f64)> {
        let pairs = [
            ("Physical", self.phys),
            ("Fire", self.fire),
            ("Cold", self.cold),
            ("Lightning", self.lightning),
            ("Chaos", self.chaos),
        ];
        pairs
            .into_iter()
            .filter(|(_, v)| *v > 0.01)
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveSkill {
    pub name: String,
    #[serde(rename = "gemId")]
    pub gem_id: String,
    #[serde(rename = "socketGroupIndex")]
    pub socket_group_index: i64,
    /// `1` = Weapon Set 1, `2` = Weapon Set 2, `0` = both.
    #[serde(rename = "weaponSet")]
    pub weapon_set: u8,
    #[serde(rename = "includeInFullDPS")]
    pub include_in_full_dps: bool,
    #[serde(rename = "fullDpsCount")]
    pub full_dps_count: f64,
    #[serde(rename = "isMain")]
    pub is_main: bool,
    #[serde(rename = "skillTypes")]
    pub skill_types: Vec<String>,
    #[serde(rename = "linkedSupports")]
    pub linked_supports: Vec<String>,
    #[serde(rename = "triggeredBy")]
    pub triggered_by: Option<String>,
    #[serde(rename = "armourBreak")]
    pub armour_break: f64,
    #[serde(rename = "shockChance")]
    pub shock_chance: f64,
    #[serde(rename = "freezeBuildup")]
    pub freeze_buildup: f64,
    #[serde(rename = "igniteChance")]
    pub ignite_chance: f64,
    #[serde(rename = "bleedChance")]
    pub bleed_chance: f64,
    #[serde(rename = "poisonChance")]
    pub poison_chance: f64,
    pub dps: f64,
    #[serde(rename = "dotDps")]
    pub dot_dps: f64,
    #[serde(rename = "averageDamage")]
    pub average_damage: f64,
    pub cooldown: f64,
    #[serde(rename = "castTime")]
    pub cast_time: f64,
    #[serde(rename = "spiritCost")]
    pub spirit_cost: f64,
    #[serde(rename = "damageShares")]
    pub damage_shares: DamageShares,
}

impl LiveSkill {
    #[inline]
    pub fn has_type(&self, needle: &str) -> bool {
        self.skill_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case(needle))
    }

    #[inline]
    pub fn has_any_type(&self, needles: &[&str]) -> bool {
        needles.iter().any(|n| self.has_type(n))
    }

    #[inline]
    pub fn has_support_ci(&self, needle_lower: &str) -> bool {
        self.linked_supports
            .iter()
            .any(|s| contains_ascii_ci(s, needle_lower))
    }

    #[inline]
    pub fn is_travel_or_utility(&self) -> bool {
        self.has_any_type(&[
            "Travel",
            "Blink",
            "DodgeReplacement",
            "Hex",
            "Mark",
            "AppliesCurse",
            "Aura",
            "Banner",
            "Guard",
            "Offering",
            "Meta",
            "Invocation",
        ])
    }

    #[inline]
    pub fn is_meta_trigger(&self) -> bool {
        self.has_any_type(&["Meta", "Invocation", "IsBlasphemy"])
            && !self.has_type("InbuiltTrigger")
    }
}

// =============================================================================
// Build Detection Input & Report Types
// =============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EquippedSkillGroup {
    pub active_skill: String,
    #[serde(default)]
    pub supports: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// `Some(1)` = Weapon Set 1, `Some(2)` = Weapon Set 2, `None` = both / unspecified.
    #[serde(default)]
    pub weapon_set: Option<u8>,
    #[serde(default)]
    pub is_main: bool,
    #[serde(default)]
    pub socket_group_index: i64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildDetectionInput {
    pub class_name: String,
    pub ascendancy: String,
    pub level: i64,
    #[serde(default)]
    pub skill_groups: Vec<EquippedSkillGroup>,
    #[serde(default)]
    pub equipped_uniques: Vec<String>,
    #[serde(default)]
    pub allocated_keystones: Vec<String>,
    #[serde(default)]
    pub weapon_set1_types: Vec<String>,
    #[serde(default)]
    pub weapon_set2_types: Vec<String>,
    #[serde(default)]
    pub base_stats: HashMap<String, f64>,
    #[serde(default)]
    pub live_skills: Vec<LiveSkill>,
    #[serde(default)]
    pub stat_sensitivities: Vec<StatSensitivity>,
}

// =============================================================================
// Cross-Build Item Demand & Pricing Feature Types
// =============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParsedDemandItem {
    pub item_name: String,
    pub base_name: String,
    pub item_class: String,
    pub category: String,
    pub rarity: String,
    pub is_unique: bool,
    pub ilvl: i64,
    pub sockets: i64,
    pub corrupted: bool,
    /// Canonical affix key -> normalized strength (`0.0..=1.5`, where `1.0` ≈ endgame T1/T2 roll).
    pub affixes: HashMap<String, f64>,
}
