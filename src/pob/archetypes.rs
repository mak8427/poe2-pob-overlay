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

use crate::affix::{contains_ascii_ci, lowercase_into, starts_with_ascii_ci};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const EMBEDDED_ATLAS_JSON: &str = include_str!("../../assets/builds/poe2_archetypes.json");

static ATLAS_CACHE: OnceLock<BuildArchetypeAtlas> = OnceLock::new();
static ATLAS_INDEX: OnceLock<AtlasIndex> = OnceLock::new();

const DEF_CI: u8 = 1 << 0;
const DEF_ES: u8 = 1 << 1;
const DEF_LIFE: u8 = 1 << 2;
const DEF_ARMOUR: u8 = 1 << 3;
const DEF_EVASION: u8 = 1 << 4;
const DEF_MOM: u8 = 1 << 5;
const DEF_BLOCK: u8 = 1 << 6;

#[derive(Clone, Copy)]
struct SynthCombo {
    role: &'static str,
    weight: f64,
    affixes: [&'static str; 4],
    len: usize,
}

impl SynthCombo {
    #[inline]
    fn affixes(&self) -> &[&'static str] {
        &self.affixes[..self.len]
    }
}

struct IndexedArchetype {
    asc_low: String,
    cls_low: String,
    primary_skills_norm: Vec<String>,
    support_tags_norm: Vec<String>,
    key_uniques_norm: Vec<String>,
    keystones_norm: Vec<String>,
    weapon_types_low: Vec<String>,
    combo_setup_norm: Vec<Vec<String>>,
    combo_payoff_norm: Vec<Vec<String>>,
    def_bits: u8,
    tie_break: f64,
    synth_combos: [Option<SynthCombo>; 8],
}

struct AtlasIndex {
    id_to_idx: HashMap<&'static str, usize>,
    unique_to_archs: HashMap<String, Vec<usize>>,
    entries: Vec<IndexedArchetype>,
}

fn defense_layer_bit(d: &str) -> u8 {
    match d {
        "ci" => DEF_CI,
        "es" => DEF_ES,
        "life" => DEF_LIFE,
        "armour" => DEF_ARMOUR,
        "evasion" => DEF_EVASION,
        "mom" => DEF_MOM,
        "block" => DEF_BLOCK,
        _ => 0,
    }
}

fn universal_category_slot(category: &str) -> Option<usize> {
    match category {
        "armour.boots" => Some(0),
        "armour.chest" => Some(1),
        "armour.helmet" => Some(2),
        "armour.gloves" => Some(3),
        "accessory.ring" => Some(4),
        "accessory.amulet" => Some(5),
        "accessory.belt" => Some(6),
        "jewel" => Some(7),
        _ => None,
    }
}

fn shrink_atlas(atlas: &mut BuildArchetypeAtlas) {
    atlas.patch.shrink_to_fit();
    atlas.league.shrink_to_fit();
    atlas.snapshot_date.shrink_to_fit();
    atlas.archetypes.shrink_to_fit();
    for arch in &mut atlas.archetypes {
        arch.id.shrink_to_fit();
        arch.name.shrink_to_fit();
        arch.class.shrink_to_fit();
        arch.ascendancy.shrink_to_fit();
        arch.sources.shrink_to_fit();
        for s in &mut arch.sources {
            s.shrink_to_fit();
        }
        arch.primary_skills.shrink_to_fit();
        for s in &mut arch.primary_skills {
            s.shrink_to_fit();
        }
        arch.support_tags.shrink_to_fit();
        for s in &mut arch.support_tags {
            s.shrink_to_fit();
        }
        arch.combo_chains.shrink_to_fit();
        for cc in &mut arch.combo_chains {
            cc.name.shrink_to_fit();
            cc.role.shrink_to_fit();
            cc.mechanics.shrink_to_fit();
            cc.trigger_or_setup.shrink_to_fit();
            for s in &mut cc.trigger_or_setup {
                s.shrink_to_fit();
            }
            cc.payoff.shrink_to_fit();
            for s in &mut cc.payoff {
                s.shrink_to_fit();
            }
            cc.scaling_keys.shrink_to_fit();
            for s in &mut cc.scaling_keys {
                s.shrink_to_fit();
            }
        }
        arch.key_uniques.shrink_to_fit();
        for s in &mut arch.key_uniques {
            s.shrink_to_fit();
        }
        arch.keystones.shrink_to_fit();
        for s in &mut arch.keystones {
            s.shrink_to_fit();
        }
        arch.defense_layer.shrink_to_fit();
        for s in &mut arch.defense_layer {
            s.shrink_to_fit();
        }
        if let Some(ref mut wsr) = arch.weapon_sets {
            wsr.set1_role.shrink_to_fit();
            wsr.set2_role.shrink_to_fit();
            wsr.swap_mechanic.shrink_to_fit();
            wsr.set1_weapons.shrink_to_fit();
            for s in &mut wsr.set1_weapons {
                s.shrink_to_fit();
            }
            wsr.set2_weapons.shrink_to_fit();
            for s in &mut wsr.set2_weapons {
                s.shrink_to_fit();
            }
        }
        arch.aoe_clear_priorities.shrink_to_fit();
        for pr in &mut arch.aoe_clear_priorities {
            pr.0.shrink_to_fit();
            pr.1.shrink_to_fit();
        }
        arch.single_target_priorities.shrink_to_fit();
        for pr in &mut arch.single_target_priorities {
            pr.0.shrink_to_fit();
            pr.1.shrink_to_fit();
        }
        arch.slot_affix_combos.shrink_to_fit();
        for combos in arch.slot_affix_combos.values_mut() {
            combos.shrink_to_fit();
            for sc in combos {
                sc.0.shrink_to_fit();
                sc.2.shrink_to_fit();
                for af in &mut sc.2 {
                    af.shrink_to_fit();
                }
            }
        }
    }
}

impl AtlasIndex {
    fn build(atlas: &'static BuildArchetypeAtlas) -> Self {
        let mut id_to_idx = HashMap::with_capacity(atlas.archetypes.len());
        let mut unique_to_archs: HashMap<String, Vec<usize>> = HashMap::with_capacity(64);
        let mut entries = Vec::with_capacity(atlas.archetypes.len());

        const UNIVERSAL_CATS: [&str; 8] = [
            "armour.boots",
            "armour.chest",
            "armour.helmet",
            "armour.gloves",
            "accessory.ring",
            "accessory.amulet",
            "accessory.belt",
            "jewel",
        ];

        for (i, arch) in atlas.archetypes.iter().enumerate() {
            id_to_idx.insert(arch.id.as_str(), i);
            let mut def_bits = 0u8;
            for d in &arch.defense_layer {
                def_bits |= defense_layer_bit(d);
            }
            for u in &arch.key_uniques {
                let ulow = u.to_ascii_lowercase();
                let list = unique_to_archs.entry(ulow).or_default();
                if !list.contains(&i) {
                    list.push(i);
                }
            }
            let weapon_types_low: Vec<String> = arch
                .weapon_sets
                .as_ref()
                .map(|wsr| {
                    wsr.set1_weapons
                        .iter()
                        .chain(wsr.set2_weapons.iter())
                        .map(|w| w.trim().to_ascii_lowercase())
                        .filter(|w| !w.is_empty())
                        .collect()
                })
                .unwrap_or_default();

            let mut synth_combos = [None; 8];
            for (ci, cat) in UNIVERSAL_CATS.iter().enumerate() {
                if !arch.slot_affix_combos.contains_key(*cat) {
                    synth_combos[ci] = synthesize_universal_slot_combo(cat, arch);
                }
            }

            let mut entry = IndexedArchetype {
                asc_low: arch.ascendancy.to_ascii_lowercase(),
                cls_low: arch.class.to_ascii_lowercase(),
                primary_skills_norm: arch
                    .primary_skills
                    .iter()
                    .map(|s| normalize_gem_token(s))
                    .collect(),
                support_tags_norm: arch
                    .support_tags
                    .iter()
                    .map(|s| normalize_gem_token(s))
                    .collect(),
                key_uniques_norm: arch
                    .key_uniques
                    .iter()
                    .map(|s| normalize_gem_token(s))
                    .collect(),
                keystones_norm: arch
                    .keystones
                    .iter()
                    .map(|s| normalize_gem_token(s))
                    .collect(),
                weapon_types_low,
                combo_setup_norm: arch
                    .combo_chains
                    .iter()
                    .map(|c| {
                        c.trigger_or_setup
                            .iter()
                            .map(|t| normalize_gem_token(t))
                            .collect()
                    })
                    .collect(),
                combo_payoff_norm: arch
                    .combo_chains
                    .iter()
                    .map(|c| c.payoff.iter().map(|t| normalize_gem_token(t)).collect())
                    .collect(),
                def_bits,
                tie_break: (arch.meta_share_pct.max(0.0).sqrt() * 0.35).min(1.5),
                synth_combos,
            };
            entry.asc_low.shrink_to_fit();
            entry.cls_low.shrink_to_fit();
            entry.primary_skills_norm.shrink_to_fit();
            entry.support_tags_norm.shrink_to_fit();
            entry.key_uniques_norm.shrink_to_fit();
            entry.keystones_norm.shrink_to_fit();
            entry.weapon_types_low.shrink_to_fit();
            entries.push(entry);
        }

        id_to_idx.shrink_to_fit();
        unique_to_archs.shrink_to_fit();
        for v in unique_to_archs.values_mut() {
            v.shrink_to_fit();
        }
        Self {
            id_to_idx,
            unique_to_archs,
            entries,
        }
    }
}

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

/// Tuple `(canonical_affix_key, concise_reason)` serialized compactly as `["key", "reason"]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScalingPriority(pub String, pub String);

impl ScalingPriority {
    pub fn key(&self) -> &str {
        &self.0
    }
    pub fn reason(&self) -> &str {
        &self.1
    }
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatSensitivity {
    /// Canonical key: `"life"`, `"es"`, `"armour"`, `"evasion"`, `"block"`, `"armour_ele"`,
    /// `"spirit"`, `"all_lvls"`, `"atk_spd"`, `"cast_spd"`, `"crit"`, `"crit_dmg"`,
    /// `"phys_dmg"`, `"ele_dmg"`, `"spell_dmg"`, `"minion_dmg"`, `"dot_dmg"`,
    /// `"ele_res"`, `"chaos_res"`.
    pub key: String,
    pub label: String,
    pub unit: String,
    #[serde(rename = "dpsPct")]
    pub dps_pct: f64,
    #[serde(rename = "ehpPct")]
    pub ehp_pct: f64,
    #[serde(rename = "maxHitPct")]
    pub max_hit_pct: f64,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComboState {
    Active,
    Partial,
    #[default]
    Missing,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComboStatus {
    pub name: String,
    pub role: String,
    pub state: ComboState,
    pub matched_setup: Vec<String>,
    pub missing_setup: Vec<String>,
    pub matched_payoff: Vec<String>,
    pub missing_payoff: Vec<String>,
    pub mechanics: String,
    pub scaling_keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OptimizationTip {
    /// `"combo_gap" | "weapon_swap" | "scaling" | "defense"`
    pub kind: String,
    /// `"high" | "medium" | "info"`
    pub severity: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeaponSetAudit {
    pub set1_role: String,
    pub set2_role: String,
    pub swap_mechanic: String,
    pub swap_configured: bool,
    pub tip: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchetypeMatch {
    pub id: String,
    pub name: String,
    pub ascendancy: String,
    pub meta_share_pct: f64,
    /// Normalized confidence `0.0..=100.0`.
    pub confidence: f64,
    pub matched_skills: Vec<String>,
    pub matched_supports: Vec<String>,
    pub matched_uniques: Vec<String>,
    pub matched_keystones: Vec<String>,
    pub defense_fit_pct: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildArchetypeReport {
    pub primary: Option<ArchetypeMatch>,
    pub candidates: Vec<ArchetypeMatch>,
    pub detected_defense_layers: Vec<String>,
    pub weapon_set_audit: Option<WeaponSetAudit>,
    pub combos: Vec<ComboStatus>,
    pub aoe_clear_tips: Vec<OptimizationTip>,
    pub single_target_tips: Vec<OptimizationTip>,
    pub defense_sustain_tips: Vec<OptimizationTip>,
    #[serde(default)]
    pub aoe_clear_priorities: Vec<ScalingPriority>,
    #[serde(default)]
    pub single_target_priorities: Vec<ScalingPriority>,
    #[serde(default)]
    pub stat_sensitivities: Vec<StatSensitivity>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpgradeAxisFocus {
    /// `"Clear / AoE" | "Boss / Single-Target" | "Combo-Enabler" | "Defense / EHP" | "Balanced"`
    pub primary_axis: String,
    pub matched_clear_keys: Vec<String>,
    pub matched_boss_keys: Vec<String>,
    pub summary: String,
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemArchetypeDemand {
    pub archetype_id: String,
    pub archetype_name: String,
    pub ascendancy: String,
    pub meta_share_pct: f64,
    /// Synergy fit score `0.0..=1.0`.
    pub fit_score: f64,
    /// `"clear" | "boss" | "enabler" | "defense"`
    pub role: String,
    pub matched_affixes: Vec<String>,
    pub missing_affixes: Vec<String>,
}

/// Compact clipboard-safe cross-build demand features for HUD display and `v0.6` pricing integration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemDemandFeatures {
    /// Fit-weighted sum of live poe.ninja meta share across matching builds (`0.0..=1.0`).
    pub meta_demand_share: f64,
    /// Highest single-archetype combo fit (`0.0..=1.0`).
    pub top_archetype_fit: f64,
    /// Count of distinct meta builds with strong fit (`>= 0.50`).
    pub matching_build_count: usize,
    /// Peak fit on build-enabling/combo-enabler slots or key uniques (`0.0..=1.0`).
    pub combo_enabler_score: f64,
    /// Meta-weighted AoE/Clear demand score (`0.0..=1.0`).
    pub clear_role_score: f64,
    /// Meta-weighted Single-Target/Boss demand score (`0.0..=1.0`).
    pub boss_role_score: f64,
    /// Meta-weighted Defense/EHP demand score (`0.0..=1.0`).
    pub defense_role_score: f64,
    /// Human-readable role badge (`"Clear / AoE" | "Boss / Single-Target" | "Combo-Enabler" | "Defense / EHP" | "General"`).
    pub primary_role: String,
}

impl ItemDemandFeatures {
    /// Returns a 6-element pure-arithmetic feature array ready to append to the v0.6 pricing
    /// dense vector (100% clipboard-safe, zero Trade2 API leakage).
    #[allow(dead_code)]
    pub fn v06_feature_array(&self) -> [f64; 6] {
        [
            self.meta_demand_share.clamp(0.0, 1.0),
            self.top_archetype_fit.clamp(0.0, 1.0),
            (self.matching_build_count as f64 / 10.0).clamp(0.0, 1.5),
            self.combo_enabler_score.clamp(0.0, 1.0),
            self.clear_role_score.clamp(0.0, 1.0),
            self.boss_role_score.clamp(0.0, 1.0),
        ]
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemDemandReport {
    pub item_name: String,
    pub category: String,
    pub is_unique: bool,
    pub extracted_affixes: Vec<(String, f64)>,
    pub matches: Vec<ItemArchetypeDemand>,
    pub features: ItemDemandFeatures,
}

// =============================================================================
// Atlas Loading & Core Algorithms
// =============================================================================

impl BuildArchetypeAtlas {
    /// Returns the embedded PoE 2 1.0 archetype atlas (parsed once via `OnceLock`).
    pub fn embedded() -> &'static Self {
        ATLAS_CACHE.get_or_init(|| {
            let mut atlas = Self::from_json_str(EMBEDDED_ATLAS_JSON)
                .expect("embedded assets/builds/poe2_archetypes.json must be valid JSON");
            shrink_atlas(&mut atlas);
            atlas
        })
    }

    #[inline]
    fn embedded_index(&self) -> Option<&'static AtlasIndex> {
        ATLAS_CACHE
            .get()
            .filter(|embedded| std::ptr::eq(self, *embedded))
            .map(|embedded| ATLAS_INDEX.get_or_init(|| AtlasIndex::build(embedded)))
    }

    pub fn from_json_str(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    pub fn get(&self, id: &str) -> Option<&BuildArchetype> {
        if let Some(idx) = self.embedded_index() {
            return idx.id_to_idx.get(id).map(|&i| &self.archetypes[i]);
        }
        self.archetypes.iter().find(|a| a.id == id)
    }

    // -------------------------------------------------------------------------
    // 1. Live Zero-AI Build Analysis + Fixed Secondary Static Atlas Matcher
    // -------------------------------------------------------------------------

    /// Primary entrypoint for evaluating the loaded PoB 2 build.
    /// When PoB 2 live engine data (`live_skills` or `stat_sensitivities`) is present,
    /// delegates to the deterministic Zero-AI `analyze_live_build` engine and uses the
    /// static atlas strictly as an optional secondary meta label (never hallucinating an
    /// archetype from ascendancy alone).
    pub fn detect_build_archetype(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        if !input.live_skills.is_empty() || !input.stat_sensitivities.is_empty() {
            return self.analyze_live_build(input);
        }
        self.detect_static_atlas_only(input)
    }

    /// Deterministic Zero-AI mechanic combo & sensitivity engine operating directly on
    /// PoB 2's live `SkillType` graph, link verification, damage shares, and measured
    /// marginal stat sensitivities — works for all 572+ current & future gems, all
    /// Lineage supports, and every homebrew build with zero hand-authored JSON.
    pub fn analyze_live_build(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        let keystones = normalize_set(&input.allocated_keystones);
        let defense_layers = infer_defense_layers(&input.base_stats, &keystones);

        // Optional secondary meta label from fixed static atlas (requires >=1 matched skill or unique)
        let (atlas_candidates, _top_idx) = self.match_static_atlas_candidates(input, &defense_layers);
        let meta_primary = atlas_candidates.first().cloned();

        let live = &input.live_skills;
        let primary_skill = pick_live_primary_skill(live);
        let asc_or_cls = if !input.ascendancy.trim().is_empty() {
            input.ascendancy.trim()
        } else if !input.class_name.trim().is_empty() {
            input.class_name.trim()
        } else {
            "Character"
        };

        let live_skill_names: Vec<String> = live
            .iter()
            .filter(|s| !s.name.trim().is_empty() && !s.name.eq_ignore_ascii_case("thorns"))
            .map(|s| s.name.clone())
            .collect();

        let primary = if let Some(mut mp) = meta_primary {
            // Keep the genuine static meta label as secondary metadata while listing live skills
            if mp.matched_skills.is_empty() {
                mp.matched_skills = live_skill_names.iter().take(6).cloned().collect();
            }
            Some(mp)
        } else if !live_skill_names.is_empty() || !input.stat_sensitivities.is_empty() {
            let lead_name = primary_skill
                .map(|s| s.name.as_str())
                .or_else(|| live_skill_names.first().map(String::as_str))
                .unwrap_or("Custom");
            Some(ArchetypeMatch {
                id: "live_build".to_string(),
                name: format!("{lead_name} {asc_or_cls} (Live)"),
                ascendancy: asc_or_cls.to_string(),
                meta_share_pct: 0.0,
                confidence: 100.0,
                matched_skills: live_skill_names.iter().take(6).cloned().collect(),
                matched_supports: Vec::new(),
                matched_uniques: input.equipped_uniques.clone(),
                matched_keystones: input.allocated_keystones.clone(),
                defense_fit_pct: 100.0,
            })
        } else {
            None
        };

        let mut combos = Vec::new();
        let mut aoe_clear_tips = Vec::new();
        let mut single_target_tips = Vec::new();
        let mut defense_sustain_tips = Vec::new();

        // 1. Discover live mechanic combos from PoB 2 engine SkillTypes, links, ailments & damage shares
        discover_live_combos(
            live,
            input,
            &keystones,
            &mut combos,
            &mut aoe_clear_tips,
            &mut single_target_tips,
            &mut defense_sustain_tips,
        );

        // 2. Live Weapon Set 1 <-> Set 2 Audit from actual weaponSet bindings
        let weapon_set_audit = build_live_weapon_set_audit(live, input, &mut single_target_tips);

        // 3. Derive AoE Clear & Single-Target priorities directly from PoB statSensitivities + live skills
        let (aoe_clear_priorities, single_target_priorities) = derive_live_scaling_priorities(
            live,
            &input.stat_sensitivities,
            &defense_layers,
            &mut aoe_clear_tips,
            &mut single_target_tips,
        );

        // 4. Live Defense & Sustain diagnostics from base_stats + defensive sensitivities
        collect_live_defense_diagnostics(
            input,
            &defense_layers,
            &input.stat_sensitivities,
            &mut defense_sustain_tips,
        );

        BuildArchetypeReport {
            primary,
            candidates: atlas_candidates,
            detected_defense_layers: defense_layers,
            weapon_set_audit,
            combos,
            aoe_clear_tips,
            single_target_tips,
            defense_sustain_tips,
            aoe_clear_priorities,
            single_target_priorities,
            stat_sensitivities: input.stat_sensitivities.clone(),
        }
    }

    fn match_static_atlas_candidates(
        &self,
        input: &BuildDetectionInput,
        defense_layers: &[String],
    ) -> (Vec<ArchetypeMatch>, Option<usize>) {
        let index = self.embedded_index();
        let mut active_skills = collect_enabled_skills(&input.skill_groups);
        let mut main_skills = collect_main_skills(&input.skill_groups);
        let mut supports = collect_enabled_supports(&input.skill_groups);
        for ls in &input.live_skills {
            if !ls.name.trim().is_empty() {
                let norm = normalize_gem_token(&ls.name);
                if !norm.is_empty() {
                    if ls.is_main {
                        main_skills.insert(norm.clone());
                    }
                    active_skills.insert(norm);
                }
            }
            for sup in &ls.linked_supports {
                let norm = normalize_gem_token(sup);
                if !norm.is_empty() {
                    supports.insert(norm);
                }
            }
        }
        let uniques = normalize_set(&input.equipped_uniques);
        let keystones = normalize_set(&input.allocated_keystones);
        let mut detected_def_bits = 0u8;
        for d in defense_layers {
            detected_def_bits |= defense_layer_bit(d);
        }
        let weapon_types_all: Vec<&str> = input
            .weapon_set1_types
            .iter()
            .chain(input.weapon_set2_types.iter())
            .map(|w| w.trim())
            .filter(|w| !w.is_empty())
            .collect();

        let asc_trim = input.ascendancy.trim();
        let cls_trim = input.class_name.trim();

        let mut scored: Vec<(f64, usize, f64, f64)> = Vec::with_capacity(8);

        for (arch_idx, arch) in self.archetypes.iter().enumerate() {
            let idx_entry = index.map(|ix| &ix.entries[arch_idx]);
            let mut raw_pts = 0.0f64;

            // A. Ascendancy / Class signal (up to 30 pts)
            if !asc_trim.is_empty() && asc_trim.eq_ignore_ascii_case(&arch.ascendancy) {
                raw_pts += 30.0;
            } else if !cls_trim.is_empty() && cls_trim.eq_ignore_ascii_case(&arch.class) {
                raw_pts += 9.0;
            }

            // B. Primary skills signal (up to 40 pts; main skill gets extra weight)
            let mut matched_skills_cnt = 0usize;
            let mut main_hit = false;
            if let Some(ie) = idx_entry {
                for norm in &ie.primary_skills_norm {
                    if norm_token_present_in_set(norm, &active_skills) {
                        matched_skills_cnt += 1;
                        if !main_hit && norm_token_present_in_set(norm, &main_skills) {
                            main_hit = true;
                        }
                    }
                }
            } else {
                for sk in &arch.primary_skills {
                    let norm = normalize_gem_token(sk);
                    if norm_token_present_in_set(&norm, &active_skills) {
                        matched_skills_cnt += 1;
                        if !main_hit && norm_token_present_in_set(&norm, &main_skills) {
                            main_hit = true;
                        }
                    }
                }
            }

            // D. Key uniques (up to 12 pts — huge signal for Radiant Grief, Greentusk, Voltaxic, etc.)
            let mut matched_uniques_cnt = 0usize;
            if !uniques.is_empty() {
                if let Some(ie) = idx_entry {
                    for norm in &ie.key_uniques_norm {
                        if norm_token_present_in_set(norm, &uniques) {
                            matched_uniques_cnt += 1;
                        }
                    }
                } else {
                    for u in &arch.key_uniques {
                        if token_present_in_set(u, &uniques) {
                            matched_uniques_cnt += 1;
                        }
                    }
                }
            }

            // CRITICAL GUARD: Require >= 1 matched primary skill OR >= 1 build-defining unique!
            // Eliminates Ascendancy-only false-positive hallucinations on homebrew/off-meta builds.
            if matched_skills_cnt == 0 && matched_uniques_cnt == 0 {
                continue;
            }
            // When player already has an ascendancy and it does NOT match this archetype,
            // don't cross-match a completely different ascendancy from 1 shared utility skill (e.g. Seismic Cry).
            let asc_mismatch = !asc_trim.is_empty() && !asc_trim.eq_ignore_ascii_case(&arch.ascendancy);
            if asc_mismatch && !main_hit && matched_skills_cnt < 2 && matched_uniques_cnt == 0 {
                continue;
            }

            if !arch.primary_skills.is_empty() && matched_skills_cnt > 0 {
                let denom = (arch.primary_skills.len().min(4)) as f64;
                let ratio = (matched_skills_cnt as f64 / denom).min(1.0);
                raw_pts += ratio * 32.0 + if main_hit { 8.0 } else { 0.0 };
            }

            // C. Support tags / trigger gems (up to 12 pts)
            let mut matched_supports_cnt = 0usize;
            if let Some(ie) = idx_entry {
                for norm in &ie.support_tags_norm {
                    if norm_token_present_in_set(norm, &supports)
                        || norm_token_present_in_set(norm, &active_skills)
                    {
                        matched_supports_cnt += 1;
                    }
                }
            } else {
                for st in &arch.support_tags {
                    let norm = normalize_gem_token(st);
                    if norm_token_present_in_set(&norm, &supports)
                        || norm_token_present_in_set(&norm, &active_skills)
                    {
                        matched_supports_cnt += 1;
                    }
                }
            }
            if !arch.support_tags.is_empty() && matched_supports_cnt > 0 {
                let ratio = (matched_supports_cnt as f64
                    / arch.support_tags.len().min(4) as f64)
                    .min(1.0);
                raw_pts += ratio * 12.0;
            }

            if matched_uniques_cnt > 0 {
                raw_pts += (matched_uniques_cnt as f64 * 7.5).min(12.0);
            }

            // E. Keystones (up to 6 pts)
            let mut matched_keystones_cnt = 0usize;
            if !keystones.is_empty() {
                if let Some(ie) = idx_entry {
                    for norm in &ie.keystones_norm {
                        if norm_token_present_in_set(norm, &keystones) {
                            matched_keystones_cnt += 1;
                        }
                    }
                } else {
                    for ks in &arch.keystones {
                        if token_present_in_set(ks, &keystones) {
                            matched_keystones_cnt += 1;
                        }
                    }
                }
            }
            if matched_keystones_cnt > 0 {
                raw_pts += (matched_keystones_cnt as f64 * 3.5).min(6.0);
            }

            // F. Defense layer overlap (up to 6 pts)
            let def_fit_pct = if arch.defense_layer.is_empty() || defense_layers.is_empty() {
                50.0
            } else if let Some(ie) = idx_entry {
                let hits = (ie.def_bits & detected_def_bits).count_ones() as usize;
                (hits as f64 / arch.defense_layer.len() as f64) * 100.0
            } else {
                let hits = arch
                    .defense_layer
                    .iter()
                    .filter(|dl| defense_layers.iter().any(|d| d == *dl))
                    .count();
                (hits as f64 / arch.defense_layer.len() as f64) * 100.0
            };
            raw_pts += (def_fit_pct / 100.0) * 6.0;

            // G. Weapon type / unique / Buckler subtype hint (up to 4 pts):
            // Exact match prevents Crossbow->Bow / Quarterstaff->Staff false hits while
            // properly matching Buckler subtypes and unique weapon names like Greentusk.
            if !weapon_types_all.is_empty() || !uniques.is_empty() {
                let wants_wep = if let Some(ie) = idx_entry {
                    ie.weapon_types_low
                        .iter()
                        .any(|wl| weapon_token_matches(wl, &weapon_types_all, &uniques))
                } else if let Some(ref wsr) = arch.weapon_sets {
                    wsr.set1_weapons
                        .iter()
                        .chain(wsr.set2_weapons.iter())
                        .any(|w| {
                            let wt = w.trim().to_ascii_lowercase();
                            !wt.is_empty() && weapon_token_matches(&wt, &weapon_types_all, &uniques)
                        })
                } else {
                    false
                };
                if wants_wep {
                    raw_pts += 4.0;
                }
            }

            // Tiny tiebreaker from live poe.ninja meta share (max +1.5 pts) so true ties favor active meta
            let tie_break = idx_entry
                .map(|ie| ie.tie_break)
                .unwrap_or_else(|| (arch.meta_share_pct.max(0.0).sqrt() * 0.35).min(1.5));
            let confidence = ((raw_pts / 92.0) * 100.0).clamp(0.0, 100.0);
            let rank_score = raw_pts + tie_break;

            if confidence >= 18.0 {
                scored.push((rank_score, arch_idx, confidence, def_fit_pct));
            }
        }

        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top_idx = scored.first().map(|&(_, idx, _, _)| idx);

        // Materialize matched token lists ONLY for the top 3 candidates!
        let candidates: Vec<ArchetypeMatch> = scored
            .into_iter()
            .take(3)
            .map(|(_, arch_idx, confidence, def_fit_pct)| {
                let arch = &self.archetypes[arch_idx];
                let ie = index.map(|ix| &ix.entries[arch_idx]);
                let matched_skills = if let Some(ie) = ie {
                    arch.primary_skills
                        .iter()
                        .zip(&ie.primary_skills_norm)
                        .filter(|(_, norm)| norm_token_present_in_set(norm, &active_skills))
                        .map(|(sk, _)| sk.clone())
                        .collect()
                } else {
                    arch.primary_skills
                        .iter()
                        .filter(|sk| token_present_in_set(sk, &active_skills))
                        .cloned()
                        .collect()
                };
                let matched_supports = if let Some(ie) = ie {
                    arch.support_tags
                        .iter()
                        .zip(&ie.support_tags_norm)
                        .filter(|(_, norm)| {
                            norm_token_present_in_set(norm, &supports)
                                || norm_token_present_in_set(norm, &active_skills)
                        })
                        .map(|(st, _)| st.clone())
                        .collect()
                } else {
                    arch.support_tags
                        .iter()
                        .filter(|st| {
                            token_present_in_set(st, &supports)
                                || token_present_in_set(st, &active_skills)
                        })
                        .cloned()
                        .collect()
                };
                let matched_uniques = if uniques.is_empty() {
                    Vec::new()
                } else if let Some(ie) = ie {
                    arch.key_uniques
                        .iter()
                        .zip(&ie.key_uniques_norm)
                        .filter(|(_, norm)| norm_token_present_in_set(norm, &uniques))
                        .map(|(u, _)| u.clone())
                        .collect()
                } else {
                    arch.key_uniques
                        .iter()
                        .filter(|u| token_present_in_set(u, &uniques))
                        .cloned()
                        .collect()
                };
                let matched_keystones = if keystones.is_empty() {
                    Vec::new()
                } else if let Some(ie) = ie {
                    arch.keystones
                        .iter()
                        .zip(&ie.keystones_norm)
                        .filter(|(_, norm)| norm_token_present_in_set(norm, &keystones))
                        .map(|(ks, _)| ks.clone())
                        .collect()
                } else {
                    arch.keystones
                        .iter()
                        .filter(|ks| token_present_in_set(ks, &keystones))
                        .cloned()
                        .collect()
                };

                ArchetypeMatch {
                    id: arch.id.clone(),
                    name: arch.name.clone(),
                    ascendancy: arch.ascendancy.clone(),
                    meta_share_pct: arch.meta_share_pct,
                    confidence: round1(confidence),
                    matched_skills,
                    matched_supports,
                    matched_uniques,
                    matched_keystones,
                    defense_fit_pct: round1(def_fit_pct),
                }
            })
            .collect();

        (candidates, top_idx)
    }

    fn detect_static_atlas_only(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        let index = self.embedded_index();
        let active_skills = collect_enabled_skills(&input.skill_groups);
        let supports = collect_enabled_supports(&input.skill_groups);
        let uniques = normalize_set(&input.equipped_uniques);
        let keystones = normalize_set(&input.allocated_keystones);
        let defense_layers = infer_defense_layers(&input.base_stats, &keystones);
        let token_groups = collect_token_socket_groups(&input.skill_groups);

        let (candidates, top_idx) = self.match_static_atlas_candidates(input, &defense_layers);
        let top_arch = top_idx.map(|i| &self.archetypes[i]);
        let primary = candidates.first().cloned();

        let mut combos = Vec::new();
        let mut aoe_clear_tips = Vec::new();
        let mut single_target_tips = Vec::new();
        let mut defense_sustain_tips = Vec::new();
        let mut weapon_set_audit = None;
        let mut aoe_clear_priorities = Vec::new();
        let mut single_target_priorities = Vec::new();

        if let (Some(arch), Some(t_idx)) = (top_arch, top_idx) {
            let ie = index.map(|ix| &ix.entries[t_idx]);
            let has_token = |norm: &str| {
                norm_token_present_in_set(norm, &active_skills)
                    || norm_token_present_in_set(norm, &supports)
                    || norm_token_present_in_set(norm, &uniques)
                    || norm_token_present_in_set(norm, &keystones)
            };

            // 1. Evaluate every combo chain with OR-vs-AND semantics & link-awareness for triggers
            for (ci, chain) in arch.combo_chains.iter().enumerate() {
                let (setup_part, payoff_part) = chain
                    .name
                    .split_once("->")
                    .unwrap_or((chain.name.as_str(), ""));
                let setup_min_req = if chain.trigger_or_setup.is_empty() {
                    0
                } else if setup_part.contains(" + ") && !setup_part.contains('/') {
                    setup_part
                        .split(" + ")
                        .count()
                        .min(chain.trigger_or_setup.len())
                } else {
                    1
                };
                let payoff_min_req = if chain.payoff.is_empty() {
                    0
                } else if payoff_part.contains(" + ") && !payoff_part.contains('/') {
                    payoff_part.split(" + ").count().min(chain.payoff.len())
                } else {
                    1
                };

                let mut matched_setup = Vec::new();
                let mut missing_setup = Vec::new();
                let mut setup_norms = Vec::with_capacity(chain.trigger_or_setup.len());
                for (ti, tok) in chain.trigger_or_setup.iter().enumerate() {
                    let norm = if let Some(ie) = ie {
                        ie.combo_setup_norm[ci][ti].clone()
                    } else {
                        normalize_gem_token(tok)
                    };
                    if has_token(&norm) {
                        matched_setup.push(tok.clone());
                    } else {
                        missing_setup.push(tok.clone());
                    }
                    setup_norms.push((tok.as_str(), norm));
                }

                let mut matched_payoff = Vec::new();
                let mut missing_payoff = Vec::new();
                let mut payoff_norms = Vec::with_capacity(chain.payoff.len());
                for (ti, tok) in chain.payoff.iter().enumerate() {
                    let norm = if let Some(ie) = ie {
                        ie.combo_payoff_norm[ci][ti].clone()
                    } else {
                        normalize_gem_token(tok)
                    };
                    if has_token(&norm) {
                        matched_payoff.push(tok.clone());
                    } else {
                        missing_payoff.push(tok.clone());
                    }
                    payoff_norms.push((tok.as_str(), norm));
                }

                let has_setup = matched_setup.len() >= setup_min_req;
                let has_payoff = matched_payoff.len() >= payoff_min_req;

                // Enforce trigger/meta gem presence & same-socket-group link verification!
                let mut trigger_unlinked_msg: Option<String> = None;
                let trigger_tokens: Vec<(&str, &str)> = setup_norms
                    .iter()
                    .chain(payoff_norms.iter())
                    .filter(|(_, n)| is_trigger_or_meta_token(n))
                    .map(|(raw, n)| (*raw, n.as_str()))
                    .collect();

                let mut trigger_ok = true;
                if !trigger_tokens.is_empty() {
                    let matched_trigs: Vec<(&str, &str)> = trigger_tokens
                        .iter()
                        .copied()
                        .filter(|(_, n)| has_token(n))
                        .collect();
                    if matched_trigs.is_empty() {
                        trigger_ok = false;
                    } else if !token_groups.is_empty() {
                        // When socketGroupIndex is known, verify trigger & at least one payoff share a group!
                        let mut linked = false;
                        for (_, tn) in &matched_trigs {
                            if let Some(t_groups) = token_groups.get(*tn) {
                                for (_, pn) in &payoff_norms {
                                    if *pn == *tn || is_trigger_or_meta_token(pn) {
                                        continue;
                                    }
                                    if let Some(p_groups) = token_groups.get(pn.as_str())
                                        && t_groups.iter().any(|g| p_groups.contains(g))
                                    {
                                        linked = true;
                                        break;
                                    }
                                }
                            }
                            if linked {
                                break;
                            }
                        }
                        if !linked && !matched_payoff.is_empty() {
                            trigger_ok = false;
                            let t_name = matched_trigs[0].0;
                            let p_name = matched_payoff[0].clone();
                            trigger_unlinked_msg = Some(format!(
                                "{t_name} and {p_name} are in different socket groups: link both in the same group."
                            ));
                            matched_payoff.clear();
                            missing_payoff.push(format!("Link {p_name} inside {t_name}"));
                        }
                    }
                }

                let state = if has_setup && has_payoff && trigger_ok {
                    ComboState::Active
                } else if !matched_setup.is_empty() || !matched_payoff.is_empty() || trigger_unlinked_msg.is_some() {
                    ComboState::Partial
                } else {
                    ComboState::Missing
                };

                let display_name = clean_display_arrows(&chain.name);

                // Emit targeted gap tip into the exact axis!
                let mechanics = if let Some(ref unlinked) = trigger_unlinked_msg {
                    unlinked.clone()
                } else {
                    clean_display_arrows(&chain.mechanics)
                };
                if state != ComboState::Active {
                    let mut missing_all: Vec<&str> = Vec::new();
                    if !has_setup {
                        missing_all.extend(missing_setup.iter().map(String::as_str));
                    }
                    if !has_payoff || !trigger_ok {
                        missing_all.extend(missing_payoff.iter().map(String::as_str));
                    }
                    if !missing_all.is_empty() {
                        let severity = if state == ComboState::Partial {
                            "high"
                        } else {
                            "medium"
                        };
                        let title = if trigger_unlinked_msg.is_some() {
                            format!("Unlinked trigger in {display_name}: {}", missing_all.join(" + "))
                        } else {
                            format!("Missing {display_name} combo piece: {}", missing_all.join(" + "))
                        };
                        let tip = OptimizationTip {
                            kind: "combo_gap".to_string(),
                            severity: severity.to_string(),
                            title,
                            detail: mechanics.clone(),
                        };
                        match chain.role.as_str() {
                            "clear" => aoe_clear_tips.push(tip),
                            "boss" => single_target_tips.push(tip),
                            "defense" => defense_sustain_tips.push(tip),
                            _ => single_target_tips.push(tip),
                        }
                    }
                }

                combos.push(ComboStatus {
                    name: display_name,
                    role: chain.role.clone(),
                    state,
                    matched_setup,
                    missing_setup,
                    matched_payoff,
                    missing_payoff,
                    mechanics,
                    scaling_keys: chain.scaling_keys.clone(),
                });
            }

            // 2. Audit weapon-set swap utilization (Set 1 Clear vs Set 2 Boss/Charge/Sigil)
            if let Some(ref wsr) = arch.weapon_sets {
                let has_set2_wep = !input.weapon_set2_types.is_empty();
                let has_set2_skill = input
                    .skill_groups
                    .iter()
                    .any(|g| g.enabled && g.weapon_set == Some(2));
                let swap_configured = has_set2_wep || has_set2_skill;
                let swap_mechanic_clean = clean_display_arrows(&wsr.swap_mechanic);
                let tip = if !swap_configured {
                    let msg = format!(
                        "Set up Weapon Set 2 ({}): {swap_mechanic_clean}",
                        wsr.set2_weapons.join("/"),
                    );
                    single_target_tips.push(OptimizationTip {
                        kind: "weapon_swap".to_string(),
                        severity: "high".to_string(),
                        title: format!("Unused Weapon Set 2 ({})", wsr.set2_role.replace('_', " ")),
                        detail: msg.clone(),
                    });
                    Some(msg)
                } else {
                    None
                };
                weapon_set_audit = Some(WeaponSetAudit {
                    set1_role: wsr.set1_role.clone(),
                    set2_role: wsr.set2_role.clone(),
                    swap_mechanic: swap_mechanic_clean,
                    swap_configured,
                    tip,
                });
            }

            // 3. Emit AoE / Clear scaling priorities
            aoe_clear_priorities = arch.aoe_clear_priorities.clone();
            for pr in &arch.aoe_clear_priorities {
                aoe_clear_tips.push(OptimizationTip {
                    kind: "scaling".to_string(),
                    severity: "info".to_string(),
                    title: format!("Clear Priority: {}", human_affix_label(pr.key())),
                    detail: clean_display_arrows(pr.reason()),
                });
            }

            // 4. Emit Single-Target / Bossing scaling priorities
            single_target_priorities = arch.single_target_priorities.clone();
            for pr in &arch.single_target_priorities {
                single_target_tips.push(OptimizationTip {
                    kind: "scaling".to_string(),
                    severity: "info".to_string(),
                    title: format!("Boss Priority: {}", human_affix_label(pr.key())),
                    detail: clean_display_arrows(pr.reason()),
                });
            }

            // 5. Defense / Sustain / Spirit / Resist gap diagnostics from PoB base_stats
            collect_defense_diagnostics(arch, input, &defense_layers, &mut defense_sustain_tips);
        }

        BuildArchetypeReport {
            primary,
            candidates,
            detected_defense_layers: defense_layers,
            weapon_set_audit,
            combos,
            aoe_clear_tips,
            single_target_tips,
            defense_sustain_tips,
            aoe_clear_priorities,
            single_target_priorities,
            stat_sensitivities: Vec::new(),
        }
    }

    /// Explains whether a hovered upgrade moves Clear/AoE, Single-Target Bossing, Combo-Enabler,
    /// or Defense/EHP relative to the player's live build or detected archetype.
    pub fn classify_upgrade_focus(
        &self,
        report: &BuildArchetypeReport,
        item: &ParsedDemandItem,
        dps_pct: f64,
        ehp_pct: f64,
        move_speed_delta: f64,
        aoe_delta: f64,
    ) -> UpgradeAxisFocus {
        let mut matched_clear = Vec::new();
        let mut matched_boss = Vec::new();
        let mut clear_score = 0.0f64;
        let mut boss_score = 0.0f64;
        let mut def_score = 0.0f64;

        let arch_fallback = report.primary.as_ref().and_then(|p| self.get(&p.id));
        let clear_prios: &[ScalingPriority] = if !report.aoe_clear_priorities.is_empty() {
            &report.aoe_clear_priorities
        } else if let Some(arch) = arch_fallback {
            &arch.aoe_clear_priorities
        } else {
            &[]
        };
        let boss_prios: &[ScalingPriority] = if !report.single_target_priorities.is_empty() {
            &report.single_target_priorities
        } else if let Some(arch) = arch_fallback {
            &arch.single_target_priorities
        } else {
            &[]
        };
        let def_layers: &[String] = if !report.detected_defense_layers.is_empty() {
            &report.detected_defense_layers
        } else if let Some(arch) = arch_fallback {
            &arch.defense_layer
        } else {
            &[]
        };

        for pr in clear_prios {
            let v = lookup_affix_strength(&item.affixes, pr.key());
            if v >= 0.35 {
                let lbl = human_affix_label(pr.key()).to_string();
                if !matched_clear.contains(&lbl) {
                    matched_clear.push(lbl);
                }
                clear_score += v * 2.0;
            }
        }
        for pr in boss_prios {
            let v = lookup_affix_strength(&item.affixes, pr.key());
            if v >= 0.35 {
                let lbl = human_affix_label(pr.key()).to_string();
                if !matched_boss.contains(&lbl) {
                    matched_boss.push(lbl);
                }
                boss_score += v * 2.0;
            }
        }
        for dl in def_layers {
            let dk = match dl.as_str() {
                "ci" => "es",
                "mom" => "mana",
                other => other,
            };
            if let Some(&v) = item.affixes.get(dk)
                && v >= 0.35
            {
                def_score += v * 1.5;
            }
        }

        if move_speed_delta >= 5.0 {
            clear_score += 2.5;
        }
        if aoe_delta >= 8.0 {
            clear_score += 2.0;
        }
        if dps_pct >= 5.0 {
            boss_score += (dps_pct / 8.0).min(3.5);
            clear_score += (dps_pct / 16.0).min(1.5);
        }
        if ehp_pct >= 5.0 {
            def_score += (ehp_pct / 6.0).min(4.0);
        }

        let primary_axis = if boss_score > clear_score + 0.8 && boss_score >= def_score {
            "Boss / Single-Target"
        } else if clear_score > boss_score + 0.8 && clear_score >= def_score {
            "Clear / AoE"
        } else if def_score > boss_score + 0.8 && def_score > clear_score + 0.8 {
            "Defense / EHP"
        } else if !matched_clear.is_empty() && !matched_boss.is_empty() {
            "Balanced"
        } else if boss_score > 0.5 || clear_score > 0.5 {
            "Boss / Single-Target"
        } else {
            "Defense / EHP"
        };

        let summary = match primary_axis {
            "Clear / AoE" => format!(
                "Boosts mapping clear speed via {}.",
                if matched_clear.is_empty() {
                    "Move Speed and AoE".to_string()
                } else {
                    matched_clear.join(", ")
                }
            ),
            "Boss / Single-Target" => format!(
                "Boosts single-target boss DPS via {}.",
                if matched_boss.is_empty() {
                    "direct damage scaling".to_string()
                } else {
                    matched_boss.join(", ")
                }
            ),
            "Defense / EHP" => "Strengthens defense, Max Hit, and sustain.".to_string(),
            _ => "Balanced upgrade across clear speed, boss DPS, and defense.".to_string(),
        };

        UpgradeAxisFocus {
            primary_axis: primary_axis.to_string(),
            matched_clear_keys: matched_clear,
            matched_boss_keys: matched_boss,
            summary,
        }
    }

    // -------------------------------------------------------------------------
    // 2. Cross-Build Item Demand & Affix-Combo Synergy Detection
    // -------------------------------------------------------------------------

    /// Convenience wrapper: parses raw PoE 2 clipboard text and scores cross-build demand.
    pub fn match_clipboard_item(&self, raw_clipboard: &str) -> ItemDemandReport {
        let parsed = ParsedDemandItem::from_clipboard(raw_clipboard);
        self.match_item_to_archetypes(&parsed)
    }

    /// Matches any parsed rare/magic/unique/jewel item against all 35 meta archetypes,
    /// returning ranked cross-build demand and compact v0.6 pricing demand features.
    pub fn match_item_to_archetypes(&self, item: &ParsedDemandItem) -> ItemDemandReport {
        let index = self.embedded_index();
        let mut extracted: Vec<(String, f64)> = item
            .affixes
            .iter()
            .filter(|(_, v)| **v >= 0.15)
            .map(|(k, v)| (k.clone(), round2(*v)))
            .collect();
        extracted.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut matches: Vec<ItemArchetypeDemand> = Vec::new();
        let mut total_meta_demand = 0.0f64;
        let mut top_fit = 0.0f64;
        let mut strong_count = 0usize;
        let mut enabler_peak = 0.0f64;
        let mut clear_demand = 0.0f64;
        let mut boss_demand = 0.0f64;
        let mut defense_demand = 0.0f64;

        let mut record_match = |arch: &BuildArchetype,
                                fit: f64,
                                role: String,
                                matched_af: Vec<String>,
                                missing_af: Vec<String>| {
            let share_frac = (arch.meta_share_pct / 100.0).clamp(0.0, 1.0);
            total_meta_demand += fit * share_frac;
            top_fit = top_fit.max(fit);
            if fit >= 0.50 {
                strong_count += 1;
            }
            match role.as_str() {
                "enabler" => {
                    enabler_peak = enabler_peak.max(fit);
                    boss_demand += fit * share_frac * 0.5;
                    clear_demand += fit * share_frac * 0.5;
                }
                "clear" => clear_demand += fit * share_frac,
                "boss" => boss_demand += fit * share_frac,
                "defense" => defense_demand += fit * share_frac,
                _ => {}
            }

            matches.push(ItemArchetypeDemand {
                archetype_id: arch.id.clone(),
                archetype_name: arch.name.clone(),
                ascendancy: arch.ascendancy.clone(),
                meta_share_pct: arch.meta_share_pct,
                fit_score: round2(fit),
                role,
                matched_affixes: matched_af,
                missing_affixes: missing_af,
            });
        };

        if item.is_unique {
            let item_name_low = item.item_name.trim().to_ascii_lowercase();
            if let Some(ix) = index {
                if let Some(arch_indices) = ix.unique_to_archs.get(&item_name_low) {
                    for &ai in arch_indices {
                        let arch = &self.archetypes[ai];
                        record_match(
                            arch,
                            0.95,
                            "enabler".to_string(),
                            vec![format!("Unique: {}", item.item_name)],
                            Vec::new(),
                        );
                    }
                }
            } else {
                for arch in &self.archetypes {
                    if arch
                        .key_uniques
                        .iter()
                        .any(|u| u.eq_ignore_ascii_case(&item_name_low))
                    {
                        record_match(
                            arch,
                            0.95,
                            "enabler".to_string(),
                            vec![format!("Unique: {}", item.item_name)],
                            Vec::new(),
                        );
                    }
                }
            }
        } else if !item.category.is_empty() {
            let is_armour_base = matches!(
                item.category.as_str(),
                "armour.chest" | "armour.helmet" | "armour.boots" | "armour.gloves"
            );
            let item_def = if is_armour_base {
                (
                    item.affixes.get("es").copied().unwrap_or(0.0),
                    item.affixes.get("armour").copied().unwrap_or(0.0),
                    item.affixes.get("evasion").copied().unwrap_or(0.0),
                    item.affixes.get("life").copied().unwrap_or(0.0),
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            let univ_slot = universal_category_slot(&item.category);
            let item_ms = if item.category == "armour.boots" {
                lookup_affix_strength(&item.affixes, "ms")
            } else {
                1.0
            };

            for (ai, arch) in self.archetypes.iter().enumerate() {
                let ie = index.map(|ix| &ix.entries[ai]);
                if is_armour_base {
                    let def_bits = ie.map(|e| e.def_bits).unwrap_or_else(|| {
                        let mut b = 0u8;
                        for d in &arch.defense_layer {
                            b |= defense_layer_bit(d);
                        }
                        b
                    });
                    if !armour_defense_compatible_bits(item_def, def_bits) {
                        continue;
                    }
                }

                if let Some((fit, role, matched_af, missing_af)) =
                    score_rare_against_archetype_fast(item, arch, ie, univ_slot, item_ms)
                {
                    record_match(arch, fit, role, matched_af, missing_af);
                }
            }
        }

        // Rank by synergy fit blended with live poe.ninja meta demand
        matches.sort_by(|a, b| {
            let sa = a.fit_score * (0.35 + 0.65 * a.meta_share_pct.max(0.0).sqrt());
            let sb = b.fit_score * (0.35 + 0.65 * b.meta_share_pct.max(0.0).sqrt());
            sb.total_cmp(&sa)
        });

        let norm_meta = total_meta_demand.clamp(0.0, 1.0);
        let clear_s = (clear_demand * 2.2).clamp(0.0, 1.0);
        let boss_s = (boss_demand * 2.2).clamp(0.0, 1.0);
        let def_s = (defense_demand * 2.2).clamp(0.0, 1.0);

        let primary_role = if enabler_peak >= 0.72 {
            "Combo-Enabler"
        } else if boss_s >= clear_s + 0.08 && boss_s >= def_s {
            "Boss / Single-Target"
        } else if clear_s >= boss_s + 0.08 && clear_s >= def_s {
            "Clear / AoE"
        } else if def_s > boss_s && def_s > clear_s && def_s >= 0.12 {
            "Defense / EHP"
        } else if enabler_peak >= 0.50 {
            "Combo-Enabler"
        } else {
            "General"
        };

        ItemDemandReport {
            item_name: item.item_name.clone(),
            category: item.category.clone(),
            is_unique: item.is_unique,
            extracted_affixes: extracted,
            matches,
            features: ItemDemandFeatures {
                meta_demand_share: round3(norm_meta),
                top_archetype_fit: round3(top_fit),
                matching_build_count: strong_count,
                combo_enabler_score: round3(enabler_peak),
                clear_role_score: round3(clear_s),
                boss_role_score: round3(boss_s),
                defense_role_score: round3(def_s),
                primary_role: primary_role.to_string(),
            },
        }
    }
}

// =============================================================================
// Rare / Magic / Jewel Cross-Build Combo Scoring
// =============================================================================

#[inline]
fn eval_combo_fit<S: AsRef<str>>(
    item: &ParsedDemandItem,
    weight: f64,
    req_affixes: &[S],
    item_ms: f64,
) -> Option<f64> {
    if req_affixes.is_empty() {
        return None;
    }
    let mut matched_cnt = 0usize;
    let mut strength_sum = 0.0f64;
    let mut chase_anchor_hit = false;
    let mut has_ms_req = false;

    for af in req_affixes {
        let af_s = af.as_ref();
        if af_s == "ms" {
            has_ms_req = true;
        }
        let val = lookup_affix_strength(&item.affixes, af_s);
        if val >= 0.25 {
            matched_cnt += 1;
            strength_sum += val.clamp(0.0, 1.35);
            if !chase_anchor_hit && is_chase_anchor_affix(af_s) && val >= 0.65 {
                chase_anchor_hit = true;
            }
        }
    }

    // Require conjunctive synergy: >= 2 matched affixes (or 1 strong chase anchor on 2-affix jewels/slots)
    let min_hits = if item.category == "jewel" || req_affixes.len() <= 2 {
        if chase_anchor_hit { 1 } else { 2 }
    } else {
        2
    };
    if matched_cnt < min_hits {
        return None;
    }

    // Boots MUST have Movement Speed for Clear/general meta demand
    if item.category == "armour.boots" && has_ms_req && item_ms < 0.40 {
        return None;
    }

    let coverage = matched_cnt as f64 / req_affixes.len() as f64;
    let mean_str = (strength_sum / matched_cnt as f64).clamp(0.0, 1.25);
    // Conjunctive synergy curve: rewards hitting ALL combo pieces at high tiers
    let mut fit = coverage.powf(1.15) * (0.55 + 0.45 * mean_str.min(1.0)) * weight;
    if chase_anchor_hit && coverage >= 0.50 {
        fit += 0.08 * (mean_str - 0.6).max(0.0);
    }
    Some(fit.clamp(0.0, 1.0))
}

fn materialize_combo_affixes<S: AsRef<str>>(
    item_affixes: &HashMap<String, f64>,
    req_affixes: &[S],
) -> (Vec<String>, Vec<String>) {
    let mut matched = Vec::with_capacity(req_affixes.len());
    let mut missing = Vec::new();
    for af in req_affixes {
        let af_s = af.as_ref();
        if lookup_affix_strength(item_affixes, af_s) >= 0.25 {
            matched.push(af_s.to_string());
        } else {
            missing.push(af_s.to_string());
        }
    }
    (matched, missing)
}

fn score_rare_against_archetype_fast(
    item: &ParsedDemandItem,
    arch: &BuildArchetype,
    ie: Option<&IndexedArchetype>,
    univ_slot: Option<usize>,
    item_ms: f64,
) -> Option<(f64, String, Vec<String>, Vec<String>)> {
    if let Some(explicit) = arch.slot_affix_combos.get(&item.category) {
        let mut best: Option<(f64, usize)> = None;
        for (ci, sc) in explicit.iter().enumerate() {
            if let Some(fit) = eval_combo_fit(item, sc.weight(), sc.affixes(), item_ms)
                && best.is_none_or(|b| fit > b.0)
            {
                best = Some((fit, ci));
            }
        }
        let (fit, best_ci) = best?;
        if fit < 0.42 {
            return None;
        }
        let sc = &explicit[best_ci];
        let (matched, missing) = materialize_combo_affixes(&item.affixes, sc.affixes());
        return Some((fit, sc.role().to_string(), matched, missing));
    }

    let synth = if let (Some(ie), Some(slot_i)) = (ie, univ_slot) {
        ie.synth_combos[slot_i]?
    } else {
        synthesize_universal_slot_combo(&item.category, arch)?
    };
    let fit = eval_combo_fit(item, synth.weight, synth.affixes(), item_ms)?;
    if fit < 0.42 {
        return None;
    }
    let (matched, missing) = materialize_combo_affixes(&item.affixes, synth.affixes());
    Some((fit, synth.role.to_string(), matched, missing))
}

#[inline]
fn armour_defense_compatible_bits(item_def: (f64, f64, f64, f64), def_bits: u8) -> bool {
    let (es, arm, eva, life) = item_def;
    let arch_ci = (def_bits & DEF_CI) != 0;
    let arch_es = (def_bits & (DEF_ES | DEF_CI)) != 0;
    let arch_life = (def_bits & DEF_LIFE) != 0;
    let arch_arm = (def_bits & DEF_ARMOUR) != 0;

    // CI builds never want pure Life+Armour with zero ES
    if arch_ci && es < 0.25 && (arm >= 0.45 || life >= 0.45) {
        return false;
    }
    // Pure Life+Armour (non-ES) builds don't want pure ES armour with zero Life & zero Armour
    if arch_life && arch_arm && !arch_es && es >= 0.50 && arm < 0.20 && life < 0.25 {
        return false;
    }
    // Pure ES builds (no Armour) don't want heavy Armour-only body/helm
    if arch_es && !arch_arm && arm >= 0.55 && es < 0.20 && eva < 0.20 {
        return false;
    }
    true
}

/// Synthesizes an archetype-consistent affix combo for universal gear slots (`boots`, `chest`,
/// `helmet`, `gloves`, `ring`, `amulet`, `belt`, `jewel`) without heap allocations.
fn synthesize_universal_slot_combo(category: &str, arch: &BuildArchetype) -> Option<SynthCombo> {
    let is_ci = arch.defense_layer.iter().any(|d| d == "ci");
    let has_es = arch.defense_layer.iter().any(|d| d == "es" || d == "ci");
    let has_arm = arch.defense_layer.iter().any(|d| d == "armour");
    let has_eva = arch.defense_layer.iter().any(|d| d == "evasion");
    let has_mom = arch.defense_layer.iter().any(|d| d == "mom");

    let primary_def = if is_ci || (has_es && !has_arm && !has_eva) {
        "es"
    } else if has_arm && !has_es {
        "armour"
    } else if has_eva && !has_es {
        "evasion"
    } else if has_es {
        "es"
    } else {
        "life"
    };
    let pool_key = if is_ci { "es" } else { "life" };

    let st_top = arch.single_target_priorities.first().map(|p| p.key());
    let is_caster = arch.single_target_priorities.iter().any(|p| p.key() == "spell_lvls")
        || arch.aoe_clear_priorities.iter().any(|p| p.key() == "cast_spd");
    let is_minion = arch.single_target_priorities.iter().any(|p| p.key() == "minion_lvls");
    let is_melee = arch.single_target_priorities.iter().any(|p| p.key() == "melee_lvls");
    let is_proj = arch.single_target_priorities.iter().any(|p| p.key() == "proj_lvls");

    let combo = match category {
        "armour.boots" => {
            let fourth = if primary_def != pool_key {
                primary_def
            } else {
                "chaos_res"
            };
            SynthCombo {
                role: "clear",
                weight: 0.80,
                affixes: ["ms", pool_key, "ele_res", fourth],
                len: 4,
            }
        }
        "armour.chest" => {
            let mut affixes = [primary_def, "ele_res", "", ""];
            let mut len = 2;
            if !is_ci {
                affixes[len] = "life";
                len += 1;
            }
            affixes[len] = if has_arm {
                "armour_ele"
            } else if is_minion || is_caster {
                "spirit"
            } else {
                "chaos_res"
            };
            len += 1;
            SynthCombo {
                role: "defense",
                weight: 0.78,
                affixes,
                len,
            }
        }
        "armour.helmet" => {
            let third = if is_minion {
                "minion_lvls"
            } else if !is_ci {
                "life"
            } else {
                "rarity"
            };
            let mut affixes = [primary_def, "ele_res", third, ""];
            let mut len = 3;
            if has_arm {
                affixes[len] = "armour_ele";
                len += 1;
            }
            SynthCombo {
                role: "defense",
                weight: 0.76,
                affixes,
                len,
            }
        }
        "armour.gloves" => {
            if is_melee {
                SynthCombo {
                    role: "boss",
                    weight: 0.78,
                    affixes: ["melee_lvls", "atk_spd", "flat_atk", pool_key],
                    len: 4,
                }
            } else if is_proj {
                SynthCombo {
                    role: "boss",
                    weight: 0.78,
                    affixes: ["flat_atk", "atk_spd", "crit_dmg", pool_key],
                    len: 4,
                }
            } else {
                SynthCombo {
                    role: "defense",
                    weight: 0.74,
                    affixes: [primary_def, pool_key, "ele_res", "rarity"],
                    len: 4,
                }
            }
        }
        "accessory.ring" => {
            if is_caster || has_mom {
                SynthCombo {
                    role: "boss",
                    weight: 0.76,
                    affixes: ["cast_spd", "mana", "ele_res", pool_key],
                    len: 4,
                }
            } else if is_melee || is_proj {
                SynthCombo {
                    role: "boss",
                    weight: 0.78,
                    affixes: ["flat_atk", "ele_res", pool_key, "rarity"],
                    len: 4,
                }
            } else {
                SynthCombo {
                    role: "defense",
                    weight: 0.74,
                    affixes: [pool_key, "ele_res", "chaos_res", "rarity"],
                    len: 4,
                }
            }
        }
        "accessory.amulet" => {
            let lvl_key = if is_minion {
                "minion_lvls"
            } else if is_caster {
                "spell_lvls"
            } else if is_melee {
                "melee_lvls"
            } else if is_proj {
                "proj_lvls"
            } else {
                "all_lvls"
            };
            SynthCombo {
                role: "boss",
                weight: 0.80,
                affixes: [lvl_key, "spirit", pool_key, "ele_res"],
                len: 4,
            }
        }
        "accessory.belt" => SynthCombo {
            role: "defense",
            weight: 0.76,
            affixes: [
                if !is_ci { "life" } else { "mana" },
                "ele_res",
                "chaos_res",
                "charm_slot",
            ],
            len: 4,
        },
        "jewel" => {
            let second = match st_top {
                Some("crit") => "crit",
                Some("crit_dmg") => "crit_dmg",
                Some("atk_spd") => "atk_spd",
                Some("cast_spd") => "cast_spd",
                Some("spell_dmg") => "spell_dmg",
                Some("ailment") => "ailment",
                Some("minion_dmg") => "minion_dmg",
                Some("proj_spd") => "proj_spd",
                Some("aoe") => "aoe",
                _ if is_caster => "spell_dmg",
                _ if is_minion => "minion_dmg",
                _ => "atk_spd",
            };
            SynthCombo {
                role: "boss",
                weight: 0.74,
                affixes: [primary_def, second, "", ""],
                len: 2,
            }
        }
        _ => return None,
    };
    Some(combo)
}

fn lookup_affix_strength(map: &HashMap<String, f64>, key: &str) -> f64 {
    if let Some(&v) = map.get(key) {
        return v;
    }
    // `all_lvls` satisfies any specific +skills slot combo; specific +skills also satisfies `all_lvls`.
    match key {
        "melee_lvls" | "spell_lvls" | "proj_lvls" | "minion_lvls" => {
            map.get("all_lvls").copied().unwrap_or(0.0)
        }
        "all_lvls" => ["melee_lvls", "spell_lvls", "proj_lvls", "minion_lvls"]
            .iter()
            .filter_map(|k| map.get(*k).copied())
            .fold(0.0f64, f64::max),
        "str" | "dex" | "int" => map.get("attrs").copied().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn is_chase_anchor_affix(key: &str) -> bool {
    matches!(
        key,
        "melee_lvls"
            | "spell_lvls"
            | "proj_lvls"
            | "minion_lvls"
            | "all_lvls"
            | "spirit"
            | "ms"
            | "pdps"
            | "edps"
            | "armour_ele"
            | "light_rad"
            | "trap"
            | "attrs"
    )
}

// =============================================================================
// PoE 2 Clipboard Parser -> Canonical Affix Strength Map
// =============================================================================

impl ParsedDemandItem {
    /// Parses raw PoE 2 clipboard text into a `ParsedDemandItem` using the same category mapping,
    /// property parsing, and downside filtering conventions as `src/pob/item_parse.rs`,
    /// `src/affix.rs`, and `src/price/estimator.rs`.
    pub fn from_clipboard(raw: &str) -> Self {
        let mut item = Self {
            affixes: HashMap::with_capacity(12),
            ..Self::default()
        };

        // 1. Parse header (Item Class / Rarity / Name / Base) without collecting lines into a Vec
        let mut header_lines = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .peekable();
        if let Some(&l) = header_lines.peek()
            && l.starts_with("Item Class:")
        {
            if let Some((_, v)) = l.split_once(':') {
                item.item_class = v.trim().to_string();
            }
            header_lines.next();
        }
        if let Some(&l) = header_lines.peek()
            && l.starts_with("Rarity:")
        {
            if let Some((_, v)) = l.split_once(':') {
                item.rarity = v.trim().to_string();
            }
            header_lines.next();
        }
        if let Some(&l) = header_lines.peek()
            && !l.starts_with("--------")
        {
            item.item_name = l.to_string();
            header_lines.next();
        }
        if let Some(&l) = header_lines.peek()
            && !l.starts_with("--------")
        {
            item.base_name = l.to_string();
        }
        item.is_unique = item.rarity.eq_ignore_ascii_case("unique")
            || item.rarity.eq_ignore_ascii_case("relic");
        item.category = map_item_class_to_category(&item.item_class, &item.base_name).to_string();

        // 2. Parse properties + positive modifiers
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;
        let mut armour = 0.0f64;
        let mut evasion = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut prop_block = 0.0f64;
        let mut mod_block = 0.0f64;
        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;

        let mut life = 0.0f64;
        let mut mana = 0.0f64;
        let mut ele_res = 0.0f64;
        let mut chaos_res = 0.0f64;
        let mut ms = 0.0f64;
        let mut atk_spd = 0.0f64;
        let mut cast_spd = 0.0f64;
        let mut crit = 0.0f64;
        let mut crit_dmg = 0.0f64;
        let mut spell_dmg = 0.0f64;
        let mut extra_dmg = 0.0f64;
        let mut flat_atk = 0.0f64;
        let mut accuracy = 0.0f64;
        let mut aoe = 0.0f64;
        let mut proj_spd = 0.0f64;
        let mut mana_reg = 0.0f64;
        let mut life_reg = 0.0f64;
        let mut leech = 0.0f64;
        let mut str_v = 0.0f64;
        let mut dex_v = 0.0f64;
        let mut int_v = 0.0f64;
        let mut attrs_v = 0.0f64;
        let mut rarity_v = 0.0f64;
        let mut light_rad = 0.0f64;
        let mut thorns = 0.0f64;
        let mut minion_dmg = 0.0f64;
        let mut trap = 0.0f64;
        let mut ailment = 0.0f64;
        let mut cdr = 0.0f64;
        let mut charm_slot = 0.0f64;
        let mut stun_brk = 0.0f64;
        let mut dur = 0.0f64;
        let mut armour_ele = 0.0f64;

        let mut melee_lvls = 0.0f64;
        let mut spell_lvls = 0.0f64;
        let mut proj_lvls = 0.0f64;
        let mut minion_lvls = 0.0f64;
        let mut all_lvls = 0.0f64;
        let mut low_buf = String::with_capacity(96);

        for raw_line in raw.lines() {
            let l = raw_line.trim();
            if l.is_empty() || l.starts_with("--------") || l.starts_with('{') {
                continue;
            }
            if l.eq_ignore_ascii_case("corrupted")
                || l.eq_ignore_ascii_case("twice corrupted")
                || l.eq_ignore_ascii_case("mirrored")
                || l.eq_ignore_ascii_case("sanctified")
            {
                item.corrupted = true;
                continue;
            }
            if let Some(rest) = l.strip_prefix("Item Level:") {
                if let Some(v) = first_number_opt(rest) {
                    item.ilvl = v.round() as i64;
                }
                continue;
            }
            if let Some(rest) = l.strip_prefix("Sockets:") {
                let c = rest
                    .split(|ch: char| ch.is_whitespace() || ch == '-')
                    .filter(|t| matches!(*t, "S" | "A"))
                    .count() as i64;
                item.sockets = item.sockets.max(c);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Armour:") {
                armour = first_number_opt(rest).unwrap_or(armour);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Evasion Rating:")
                .or_else(|| strip_prefix_ci(l, "Evasion:"))
            {
                evasion = first_number_opt(rest).unwrap_or(evasion);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Energy Shield:") {
                prop_es = first_number_opt(rest).unwrap_or(prop_es);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Block chance:")
                .or_else(|| strip_prefix_ci(l, "Chance to Block:"))
            {
                prop_block = first_number_opt(rest).unwrap_or(prop_block);
                continue;
            }
            if let Some(rest) = l.strip_prefix("Spirit:") {
                prop_spirit = first_number_opt(rest).unwrap_or(prop_spirit);
                continue;
            }
            if let Some(rest) = l.strip_prefix("Physical Damage:") {
                phys_avg += parse_damage_ranges_avg(rest);
                continue;
            }
            if let Some(rest) = l
                .strip_prefix("Elemental Damage:")
                .or_else(|| l.strip_prefix("Fire Damage:"))
                .or_else(|| l.strip_prefix("Cold Damage:"))
                .or_else(|| l.strip_prefix("Lightning Damage:"))
            {
                ele_avg += parse_damage_ranges_avg(rest);
                continue;
            }
            if let Some(rest) = l.strip_prefix("Attacks per Second:") {
                aps = first_number_opt(rest).unwrap_or(aps);
                continue;
            }
            if is_non_mod_line(l) || l == item.item_name || l == item.base_name {
                continue;
            }

            lowercase_into(l, &mut low_buf);
            let m = low_buf.as_str();
            if is_downside_mod_line(m) {
                continue;
            }
            let val = first_number_opt(l).unwrap_or(0.0);

            // Separate minion / ally lines from player stats!
            let is_minion_or_ally = m.contains("minion")
                || m.contains("companion")
                || m.contains("allies in your presence");
            if is_minion_or_ally {
                if m.contains("level of all minion") {
                    minion_lvls += val;
                } else if m.contains("damage")
                    || m.contains("attack speed")
                    || m.contains("cast speed")
                    || m.contains("critical")
                    || m.contains("adds ")
                {
                    minion_dmg += val.max(15.0);
                }
                continue;
            }

            // Skill levels
            if m.contains("level of all") {
                if m.contains("melee") {
                    melee_lvls += val;
                } else if m.contains("spell")
                    || m.contains("lightning skill")
                    || m.contains("cold skill")
                    || m.contains("fire skill")
                    || m.contains("chaos skill")
                    || m.contains("physical spell")
                {
                    spell_lvls += val;
                } else if m.contains("projectile") {
                    proj_lvls += val;
                } else if m.contains("minion") {
                    minion_lvls += val;
                } else {
                    all_lvls += val;
                }
                continue;
            }

            // Armour applies to Elemental Damage (PoE 2 chase mod!)
            if m.contains("armour") && m.contains("elemental") && !m.contains("break") {
                armour_ele += val.max(20.0);
                continue;
            }
            if m.contains("armour break") || m.contains("stun buildup") || m.contains("heavy stun") {
                stun_brk += val.max(15.0);
                continue;
            }
            if m.contains("movement speed") {
                ms += val;
            } else if m.contains("spirit") && !m.contains("reservation") {
                mod_spirit += val;
            } else if m.contains("charm slot") {
                charm_slot += val.max(1.0);
            } else if m.contains("maximum life") {
                life += if m.contains('%') { val * 15.0 } else { val };
            } else if m.contains("maximum energy shield") || m.contains("increased energy shield") {
                mod_es += if m.contains('%') { val * 4.0 } else { val };
            } else if m.contains("maximum mana") {
                mana += if m.contains('%') { val * 15.0 } else { val };
            } else if m.contains("all elemental resistances") {
                if !m.contains("penetrates") && !m.contains("enemies") {
                    ele_res += val * 3.0;
                }
            } else if (m.contains("resistance") || m.contains("resistances"))
                && !m.contains("penetrates")
                && !m.contains("enemies")
            {
                if m.contains("fire") {
                    ele_res += val;
                }
                if m.contains("cold") {
                    ele_res += val;
                }
                if m.contains("lightning") {
                    ele_res += val;
                }
                if m.contains("chaos") {
                    chaos_res += val;
                }
            } else if m.contains("block chance") && !m.contains("recovery") {
                mod_block += val;
            } else if m.contains("trap") || m.contains("mine") {
                trap += val.max(12.0);
            } else if m.contains("attack speed") {
                atk_spd += val;
            } else if m.contains("cast speed") {
                cast_spd += val;
            } else if m.contains("critical damage bonus") || m.contains("critical strike multiplier") {
                crit_dmg += val;
            } else if m.contains("critical hit chance") || m.contains("critical strike chance") {
                crit += val;
            } else if m.contains("gain ") && m.contains("as extra ") {
                extra_dmg += val;
            } else if m.contains("adds ") && m.contains("damage") {
                let avg = parse_damage_ranges_avg(l);
                if m.contains("spell") {
                    spell_dmg += avg;
                } else if !item.category.starts_with("weapon.") {
                    flat_atk += avg.max(val);
                }
            } else if (m.contains("spell damage")
                || m.contains("lightning damage")
                || m.contains("cold damage")
                || m.contains("fire damage")
                || m.contains("chaos damage")
                || m.contains("elemental damage"))
                && !m.contains("taken")
                && !m.contains("recoup")
                && !m.contains("leech")
                && !m.contains("reflect")
            {
                if m.contains("with attack") {
                    flat_atk += val * 0.7;
                } else {
                    spell_dmg += val;
                }
            } else if m.contains("accuracy") {
                accuracy += val;
            } else if m.contains("area of effect") {
                aoe += val;
            } else if m.contains("projectile speed") || m.contains("additional projectile") || m.contains("chain") || m.contains("fork") {
                proj_spd += val.max(20.0);
            } else if m.contains("mana regeneration") {
                mana_reg += val;
            } else if m.contains("regenerate") && m.contains("life") {
                life_reg += val;
            } else if m.contains("leech") {
                leech += val.max(5.0);
            } else if m.contains("all attributes") {
                attrs_v += val;
            } else if (m.contains("strength")
                || m.contains("dexterity")
                || m.contains("intelligence"))
                && !m.contains("requirement")
                && !m.contains("per ")
                && !m.contains("damage")
            {
                if m.contains("strength") {
                    str_v += val;
                }
                if m.contains("dexterity") {
                    dex_v += val;
                }
                if m.contains("intelligence") {
                    int_v += val;
                }
            } else if m.contains("rarity of items") {
                rarity_v += val;
            } else if m.contains("light radius") {
                light_rad += val;
            } else if m.contains("thorns") {
                thorns += val.max(15.0);
            } else if m.contains("poison")
                || m.contains("bleed")
                || m.contains("ignite")
                || m.contains("ailment")
                || m.contains("damage over time")
            {
                if !m.contains("duration on you") && !m.contains("threshold") {
                    ailment += val.max(15.0);
                }
            } else if m.contains("cooldown recovery") {
                cdr += val;
            } else if m.contains("skill effect duration") {
                dur += val;
            }
        }

        let eff_aps = if aps > 0.0 { aps } else { 1.0 };
        let pdps = phys_avg * eff_aps;
        let edps = ele_avg * eff_aps;
        let es = if prop_es > 0.0 { prop_es } else { mod_es };
        let spirit = if prop_spirit > 0.0 { prop_spirit } else { mod_spirit };

        // Normalize into canonical 0..1.5 strength scores (1.0 ≈ endgame T1/T2 roll for that slot)
        let mut put = |k: &str, v: f64, scale: f64| {
            if v > 0.0 && scale > 0.0 {
                let s = (v / scale).clamp(0.0, 1.5);
                if s >= 0.12 {
                    item.affixes.insert(k.to_string(), s);
                }
            }
        };

        let is_2h = matches!(
            item.category.as_str(),
            "weapon.twosword"
                | "weapon.twomace"
                | "weapon.twoaxe"
                | "weapon.bow"
                | "weapon.crossbow"
                | "weapon.warstaff"
                | "weapon.talisman"
        );
        let dps_scale = if is_2h { 480.0 } else { 280.0 };
        put("pdps", pdps, dps_scale);
        put("edps", edps, dps_scale);

        let is_chest = item.category == "armour.chest";
        let is_shield = item.category == "armour.shield";
        let def_scale = if is_chest {
            1100.0
        } else if is_shield {
            700.0
        } else {
            350.0
        };
        let es_scale = if is_chest {
            520.0
        } else if item.category == "armour.focus" || item.category == "armour.helmet" {
            260.0
        } else if item.category == "jewel" {
            15.0
        } else {
            160.0
        };
        put("armour", armour, def_scale);
        put("evasion", evasion, def_scale);
        put("es", es, es_scale);
        let eff_block = if prop_block > 0.0 {
            (prop_block - 15.0).max(0.0)
        } else {
            mod_block
        };
        put("block", eff_block, 20.0);

        let spi_scale = if item.category == "weapon.sceptre" {
            140.0
        } else {
            42.0
        };
        put("spirit", spirit, spi_scale);
        put("life", life, if item.category == "jewel" { 20.0 } else { 100.0 });
        put("mana", mana, 120.0);
        put("ele_res", ele_res, if item.category == "jewel" { 25.0 } else { 85.0 });
        put("chaos_res", chaos_res, 28.0);
        put("ms", ms, 30.0);

        let lvl_scale = if item.category.starts_with("weapon.") {
            4.0
        } else {
            2.0
        };
        put("melee_lvls", melee_lvls, lvl_scale);
        put("spell_lvls", spell_lvls, lvl_scale);
        put("proj_lvls", proj_lvls, lvl_scale);
        put("minion_lvls", minion_lvls, lvl_scale);
        put("all_lvls", all_lvls, lvl_scale);

        put("atk_spd", atk_spd, if item.category == "jewel" { 6.0 } else { 14.0 });
        put("cast_spd", cast_spd, if item.category == "jewel" { 6.0 } else { 18.0 });
        put("crit", crit, if item.category == "jewel" { 15.0 } else { 30.0 });
        put("crit_dmg", crit_dmg, if item.category == "jewel" { 15.0 } else { 30.0 });
        put("spell_dmg", spell_dmg, if item.category == "jewel" { 15.0 } else { 65.0 });
        put("extra_dmg", extra_dmg, 20.0);
        put("flat_atk", flat_atk, 28.0);
        put("accuracy", accuracy, 250.0);
        put("aoe", aoe, 15.0);
        put("proj_spd", proj_spd, 25.0);
        put("mana_reg", mana_reg, 45.0);
        put("life_reg", life_reg, 25.0);
        put("leech", leech, 6.0);
        put("str", str_v, 35.0);
        put("dex", dex_v, 35.0);
        put("int", int_v, 35.0);
        put("attrs", attrs_v, 22.0);
        put("rarity", rarity_v, 25.0);
        put("light_rad", light_rad, 15.0);
        put("thorns", thorns, 60.0);
        put("minion_dmg", minion_dmg, 25.0);
        put("trap", trap, 18.0);
        put("ailment", ailment, 20.0);
        put("cdr", cdr, 15.0);
        put("charm_slot", charm_slot, 1.0);
        put("stun_brk", stun_brk, 25.0);
        put("dur", dur, 18.0);
        put("armour_ele", armour_ele, 30.0);
        if item.sockets >= 2 {
            item.affixes.insert("sockets".to_string(), (item.sockets as f64 / 2.0).min(1.5));
        }

        item
    }
}

// =============================================================================
// Zero-AI Live Mechanic Discovery, Weapon-Set Audit & Sensitivity Scaling
// =============================================================================

fn weapon_token_matches(wanted_low: &str, weapon_types_all: &[&str], uniques: &HashSet<String>) -> bool {
    if wanted_low.is_empty() {
        return false;
    }
    // 1. Exact case-insensitive weapon type match ("crossbow" never matches "bow", "quarterstaff" never matches "staff")
    if weapon_types_all
        .iter()
        .any(|ew| ew.eq_ignore_ascii_case(wanted_low))
    {
        return true;
    }
    // 2. Buckler subtype / base-tag match (PoB 2 reports Bucklers as type="Shield" + baseName="... Buckler")
    if wanted_low == "buckler"
        && weapon_types_all
            .iter()
            .any(|ew| contains_ascii_ci(ew, "buckler"))
    {
        return true;
    }
    // 3. Unique item names listed in weapon_sets (e.g. "Greentusk")
    let norm = normalize_gem_token(wanted_low);
    norm_token_present_in_set(&norm, uniques)
}

fn is_trigger_or_meta_token(norm: &str) -> bool {
    matches!(
        norm,
        "cast on critical"
            | "cast on freeze"
            | "cast on shock"
            | "cast on ignite"
            | "cast on minion death"
            | "cast on elemental ailment"
            | "cast on dodge"
            | "elemental invocation"
            | "reaper's invocation"
            | "barrier invocation"
            | "blasphemy"
    )
}

fn collect_token_socket_groups(groups: &[EquippedSkillGroup]) -> HashMap<String, Vec<i64>> {
    let mut map: HashMap<String, Vec<i64>> = HashMap::new();
    for g in groups {
        if !g.enabled || g.socket_group_index <= 0 {
            continue;
        }
        let idx = g.socket_group_index;
        if !g.active_skill.trim().is_empty() {
            let norm = normalize_gem_token(&g.active_skill);
            if !norm.is_empty() {
                let entry = map.entry(norm).or_default();
                if !entry.contains(&idx) {
                    entry.push(idx);
                }
            }
        }
        for s in &g.supports {
            if !s.trim().is_empty() {
                let norm = normalize_gem_token(s);
                if !norm.is_empty() {
                    let entry = map.entry(norm).or_default();
                    if !entry.contains(&idx) {
                        entry.push(idx);
                    }
                }
            }
        }
    }
    map
}

fn pick_live_primary_skill(live: &[LiveSkill]) -> Option<&LiveSkill> {
    if let Some(m) = live.iter().find(|s| s.is_main && !s.name.trim().is_empty()) {
        return Some(m);
    }
    live.iter()
        .filter(|s| {
            !s.name.trim().is_empty()
                && !s.name.eq_ignore_ascii_case("thorns")
                && !s.is_travel_or_utility()
        })
        .max_by(|a, b| (a.dps + a.dot_dps).total_cmp(&(b.dps + b.dot_dps)))
        .or_else(|| {
            live.iter()
                .find(|s| !s.name.trim().is_empty() && !s.name.eq_ignore_ascii_case("thorns"))
        })
}

fn dedup_names(iter: impl Iterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for s in iter {
        let t = s.trim();
        if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
            out.push(t.to_string());
        }
    }
    out
}

fn join_short(names: &[String], max_items: usize) -> String {
    if names.len() <= max_items {
        names.join(" / ")
    } else {
        format!(
            "{} +{} more",
            names[..max_items].join(" / "),
            names.len() - max_items
        )
    }
}

fn main_build_damage_shares(live: &[LiveSkill]) -> DamageShares {
    // Prefer FullDPS skills if marked, else main skill, else highest-DPS non-utility skill
    let full_skills: Vec<&LiveSkill> = live
        .iter()
        .filter(|s| s.include_in_full_dps && s.damage_shares.total() > 0.0)
        .collect();
    if !full_skills.is_empty() {
        let mut p = 0.0;
        let mut f = 0.0;
        let mut c = 0.0;
        let mut l = 0.0;
        let mut ch = 0.0;
        let mut w_sum = 0.0;
        for s in full_skills {
            let w = (s.dps + s.dot_dps).max(1.0) * s.full_dps_count.max(1.0);
            p += s.damage_shares.phys * w;
            f += s.damage_shares.fire * w;
            c += s.damage_shares.cold * w;
            l += s.damage_shares.lightning * w;
            ch += s.damage_shares.chaos * w;
            w_sum += w;
        }
        if w_sum > 0.0 {
            return DamageShares {
                phys: p / w_sum,
                fire: f / w_sum,
                cold: c / w_sum,
                lightning: l / w_sum,
                chaos: ch / w_sum,
            };
        }
    }
    if let Some(m) = pick_live_primary_skill(live)
        && m.damage_shares.total() > 0.0
    {
        return m.damage_shares.clone();
    }
    DamageShares::default()
}

fn curse_target_elements(skill: &LiveSkill) -> Option<(&'static str, &'static [&'static str])> {
    let n = skill.name.trim();
    if contains_ascii_ci(n, "enfeeble") || contains_ascii_ci(n, "temporal chains") {
        return None; // Defensive / utility curse
    }
    if contains_ascii_ci(n, "elemental weakness") {
        return Some(("Elemental", &["fire", "cold", "lightning"]));
    }
    if contains_ascii_ci(n, "flammability") || skill.has_type("Fire") {
        return Some(("Fire", &["fire"]));
    }
    if contains_ascii_ci(n, "hypothermia")
        || contains_ascii_ci(n, "frostbite")
        || contains_ascii_ci(n, "freezing mark")
        || skill.has_type("Cold")
    {
        return Some(("Cold", &["cold"]));
    }
    if contains_ascii_ci(n, "conductivity")
        || contains_ascii_ci(n, "voltaic mark")
        || skill.has_type("Lightning")
    {
        return Some(("Lightning", &["lightning"]));
    }
    if contains_ascii_ci(n, "despair") || skill.has_type("Chaos") {
        return Some(("Chaos", &["chaos"]));
    }
    if contains_ascii_ci(n, "vulnerability") || skill.has_type("Physical") {
        return Some(("Physical", &["phys"]));
    }
    None
}

fn share_for_elements(shares: &DamageShares, elems: &[&str]) -> f64 {
    let mut sum = 0.0;
    for e in elems {
        sum += match *e {
            "phys" => shares.phys,
            "fire" => shares.fire,
            "cold" => shares.cold,
            "lightning" => shares.lightning,
            "chaos" => shares.chaos,
            _ => 0.0,
        };
    }
    sum
}

fn recommended_curse_for_element(elem: &str) -> &'static str {
    match elem {
        "Physical" => "Vulnerability",
        "Fire" => "Flammability",
        "Cold" => "Hypothermia",
        "Lightning" => "Conductivity",
        "Chaos" => "Despair",
        _ => "Elemental Weakness",
    }
}

fn push_live_combo_gap(
    role: &str,
    severity: &str,
    title: String,
    detail: String,
    aoe_clear_tips: &mut Vec<OptimizationTip>,
    single_target_tips: &mut Vec<OptimizationTip>,
    defense_sustain_tips: &mut Vec<OptimizationTip>,
) {
    let tip = OptimizationTip {
        kind: "combo_gap".to_string(),
        severity: severity.to_string(),
        title,
        detail,
    };
    match role {
        "clear" => aoe_clear_tips.push(tip),
        "defense" => defense_sustain_tips.push(tip),
        _ => single_target_tips.push(tip),
    }
}

fn discover_live_combos(
    live: &[LiveSkill],
    input: &BuildDetectionInput,
    keystones: &HashSet<String>,
    combos: &mut Vec<ComboStatus>,
    aoe_clear_tips: &mut Vec<OptimizationTip>,
    single_target_tips: &mut Vec<OptimizationTip>,
    defense_sustain_tips: &mut Vec<OptimizationTip>,
) {
    if live.is_empty() {
        return;
    }

    let real_skills: Vec<&LiveSkill> = live
        .iter()
        .filter(|s| !s.name.trim().is_empty() && !s.name.eq_ignore_ascii_case("thorns"))
        .collect();
    if real_skills.is_empty() {
        return;
    }

    let primary_skill = pick_live_primary_skill(live);
    let main_shares = main_build_damage_shares(live);

    // -------------------------------------------------------------------------
    // Rule 1: Wall / Fissure / Ice Crystal / Hazard / Gas Cloud -> Detonator / Slam / Warcry
    // -------------------------------------------------------------------------
    let wall_or_crystal: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["Wall", "IceCrystal", "IceFragment"]))
        .collect();
    if !wall_or_crystal.is_empty() {
        let setup_names = dedup_names(wall_or_crystal.iter().map(|s| s.name.clone()));
        let wall_set: HashSet<String> = setup_names.iter().map(|s| s.to_ascii_lowercase()).collect();

        let warcry_shatterers = dedup_names(
            real_skills
                .iter()
                .filter(|s| s.has_type("Warcry") && !wall_set.contains(&s.name.to_ascii_lowercase()))
                .map(|s| s.name.clone()),
        );
        let slam_or_det_shatterers = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !wall_set.contains(&s.name.to_ascii_lowercase())
                        && (s.has_any_type(&["Detonator", "Slam"])
                            || (s.has_type("ShieldSkill")
                                && s.has_any_type(&["Travel", "Movement"]))
                            || (wall_or_crystal.iter().any(|w| w.has_type("IceCrystal"))
                                && s.has_type("Spell")
                                && s.has_type("Area")))
                })
                .map(|s| s.name.clone()),
        );

        if !warcry_shatterers.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "{} · {}",
                    join_short(&setup_names, 2),
                    join_short(&warcry_shatterers, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: setup_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: warcry_shatterers.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} shatters {} segments for overlapping AoE boss bursts.",
                    join_short(&warcry_shatterers, 2),
                    join_short(&setup_names, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "aoe".into(), "armour".into()],
            });
        }
        if !slam_or_det_shatterers.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "{} · {}",
                    join_short(&setup_names, 2),
                    join_short(&slam_or_det_shatterers, 2)
                ),
                role: "clear".to_string(),
                state: ComboState::Active,
                matched_setup: setup_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: slam_or_det_shatterers.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} detonates {} segments on contact for instant AoE clear.",
                    join_short(&slam_or_det_shatterers, 2),
                    join_short(&setup_names, 2)
                ),
                scaling_keys: vec!["aoe".into(), "atk_spd".into(), "ms".into()],
            });
        }
        if warcry_shatterers.is_empty() && slam_or_det_shatterers.is_empty() {
            let mech = format!(
                "{} creates destructible segments. Pair with a Warcry, Slam, or Detonator skill to shatter them on demand.",
                join_short(&setup_names, 2)
            );
            combos.push(ComboStatus {
                name: format!("{} · Shatter Payoff", join_short(&setup_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: setup_names,
                missing_setup: Vec::new(),
                matched_payoff: Vec::new(),
                missing_payoff: vec!["Warcry / Slam / Detonator".to_string()],
                mechanics: mech.clone(),
                scaling_keys: vec!["aoe".into(), "all_lvls".into()],
            });
            push_live_combo_gap(
                "boss",
                "high",
                "Wall / Ice Crystal has no shatter skill".to_string(),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    let fissures_or_hazards: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_any_type(&[
                "CreatesFissure",
                "Hazard",
                "CreatesBuriedBlades",
                "CreatesGasCloud",
            ])
        })
        .collect();
    if !fissures_or_hazards.is_empty() {
        let setup_names = dedup_names(fissures_or_hazards.iter().map(|s| s.name.clone()));
        let haz_set: HashSet<String> = setup_names.iter().map(|s| s.to_ascii_lowercase()).collect();
        let has_gas = fissures_or_hazards.iter().any(|s| s.has_type("CreatesGasCloud"));
        let detonators = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !haz_set.contains(&s.name.to_ascii_lowercase())
                        && (s.has_any_type(&["Detonator", "Slam", "Warcry"])
                            || (has_gas && (s.has_type("Fire") || s.ignite_chance > 0.0)))
                })
                .map(|s| s.name.clone()),
        );
        if !detonators.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Hazard / Fissure · {}",
                    join_short(&detonators, 2)
                ),
                role: "clear".to_string(),
                state: ComboState::Active,
                matched_setup: setup_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: detonators.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} triggers or detonates {} for chained area bursts.",
                    join_short(&detonators, 2),
                    join_short(&setup_names, 2)
                ),
                scaling_keys: vec!["aoe".into(), "all_lvls".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 2: Warcry / Empower / ModifiesNextSkill -> Slam / Attack / Spell
    // -------------------------------------------------------------------------
    let warcries: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("Warcry"))
        .collect();
    if !warcries.is_empty() {
        let wc_names = dedup_names(warcries.iter().map(|s| s.name.clone()));
        let slams_or_atks = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !s.has_type("Warcry")
                        && !s.is_travel_or_utility()
                        && (s.has_type("Slam") || s.has_type("Attack"))
                })
                .map(|s| s.name.clone()),
        );
        if !slams_or_atks.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Warcry Empower: {} · {}",
                    join_short(&wc_names, 2),
                    join_short(&slams_or_atks, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: wc_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: slams_or_atks.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} empowers {} hits with amplified damage and warcry bonuses.",
                    join_short(&wc_names, 2),
                    join_short(&slams_or_atks, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "phys_dmg".into(), "cdr".into()],
            });
        }
    }

    let non_wc_empowers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| !s.has_type("Warcry") && s.has_any_type(&["EmpowersOtherSkill", "ModifiesNextSkill"]))
        .collect();
    if !non_wc_empowers.is_empty() {
        let emp_names = dedup_names(non_wc_empowers.iter().map(|s| s.name.clone()));
        let emp_set: HashSet<String> = emp_names.iter().map(|s| s.to_ascii_lowercase()).collect();
        let targets = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !emp_set.contains(&s.name.to_ascii_lowercase())
                        && !s.is_travel_or_utility()
                        && s.has_any_type(&["Attack", "Spell", "Projectile", "Slam"])
                })
                .map(|s| s.name.clone()),
        );
        if !targets.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Empower: {} · {}",
                    join_short(&emp_names, 2),
                    join_short(&targets, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: emp_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: targets.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} empowers the next cast or attack of {} for burst windows.",
                    join_short(&emp_names, 2),
                    join_short(&targets, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "cdr".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 3: Armour Break Producer -> Armour Break Consumer
    // -------------------------------------------------------------------------
    let has_anvils_weight = keystones
        .iter()
        .any(|k| k.contains("anvil's weight") || k.contains("anvils weight"));
    let ab_producers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.armour_break > 0.0
                || s.has_type("NonDamageArmourBreak")
                || s.has_support_ci("splinter")
                || s.has_support_ci("corrosion")
                || s.has_support_ci("demolisher")
                || s.has_support_ci("armour break")
                || (has_anvils_weight && s.has_any_type(&["Attack", "Spell"]) && !s.is_travel_or_utility())
        })
        .collect();
    let ab_consumers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_type("ConsumesFullyBrokenArmour")
                || s.has_support_ci("exploit weakness")
                || s.has_support_ci("armour explosion")
                || s.has_support_ci("break endurance")
        })
        .collect();

    if !ab_consumers.is_empty() {
        let cons_names = dedup_names(ab_consumers.iter().map(|s| s.name.clone()));
        let prod_names = dedup_names(ab_producers.iter().map(|s| s.name.clone()));
        if !prod_names.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Armour Break · {}",
                    join_short(&cons_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: prod_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: cons_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} breaks enemy armour for {} to consume for heavy burst damage.",
                    join_short(&prod_names, 2),
                    join_short(&cons_names, 2)
                ),
                scaling_keys: vec!["stun_brk".into(), "phys_dmg".into(), "all_lvls".into()],
            });
        } else {
            let mech = format!(
                "{} consumes Fully Broken Armour, but nothing breaks Armour yet. Add Armour Breaker, Splinter or Corrosion support, or Anvil's Weight.",
                join_short(&cons_names, 2)
            );
            combos.push(ComboStatus {
                name: format!("Armour Break · {}", join_short(&cons_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Armour Break skill or support".to_string()],
                matched_payoff: cons_names,
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["stun_brk".into(), "phys_dmg".into()],
            });
            push_live_combo_gap(
                "boss",
                "high",
                "Armour Break consumer missing a break source".to_string(),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 4: Charge Generator -> Charge Spender (flags RequiresCharges gap!)
    // -------------------------------------------------------------------------
    let charge_gens: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_type("GeneratesCharges")
                || s.has_support_ci("break endurance")
                || s.has_support_ci("profusion")
                || s.has_support_ci("perpetual charge")
                || s.has_support_ci("power charge on")
        })
        .collect();
    let charge_spenders: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_any_type(&[
                "RequiresCharges",
                "ConsumesCharges",
                "SkillConsumesPowerChargesOnUse",
                "SkillConsumesFrenzyChargesOnUse",
                "SkillConsumesEnduranceChargesOnUse",
            ]) || s.has_support_ci("ferocity")
                || s.has_support_ci("potential")
                || s.has_support_ci("charge infusion")
        })
        .collect();
    let has_charge_keystone = keystones
        .iter()
        .any(|k| k.contains("resonance") || k.contains("redblade"));

    if !charge_spenders.is_empty() {
        let gen_names = dedup_names(charge_gens.iter().map(|s| s.name.clone()));
        let spend_names = dedup_names(charge_spenders.iter().map(|s| s.name.clone()));
        let requires_hard = charge_spenders.iter().any(|s| s.has_type("RequiresCharges"));

        if !gen_names.is_empty() || has_charge_keystone {
            let setup_list = if !gen_names.is_empty() {
                gen_names.clone()
            } else {
                vec!["Passive/Keystone Charge Gen".to_string()]
            };
            combos.push(ComboStatus {
                name: format!(
                    "Charge Loop: {} · {}",
                    join_short(&setup_list, 2),
                    join_short(&spend_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: setup_list.clone(),
                missing_setup: Vec::new(),
                matched_payoff: spend_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} generates Charges spent by {} for amplified scaling.",
                    join_short(&setup_list, 2),
                    join_short(&spend_names, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "atk_spd".into()],
            });
        } else if requires_hard {
            let req_names = dedup_names(
                charge_spenders
                    .iter()
                    .filter(|s| s.has_type("RequiresCharges"))
                    .map(|s| s.name.clone()),
            );
            let mech = format!(
                "{} requires Charges, but no charge generator is equipped. Add Combat Frenzy, Siphoning Strike, Profane Ritual, or a charge-generating support.",
                join_short(&req_names, 2)
            );
            combos.push(ComboStatus {
                name: format!("Charge Loop · {}", join_short(&req_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Charge-generating skill or support".to_string()],
                matched_payoff: req_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["all_lvls".into()],
            });
            push_live_combo_gap(
                "boss",
                "high",
                format!("{} requires charges (no generator equipped)", join_short(&req_names, 2)),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 5: Ailment Inflictor -> Ailment Consumer / Matching Herald
    // -------------------------------------------------------------------------
    struct AilmentSpec {
        label: &'static str,
        consume_tag: &'static str,
        herald_elem_tag: &'static str,
        herald_name_hint: &'static str,
    }
    const AILMENTS: [AilmentSpec; 5] = [
        AilmentSpec { label: "Freeze", consume_tag: "SkillConsumesFreeze", herald_elem_tag: "Cold", herald_name_hint: "ice" },
        AilmentSpec { label: "Shock", consume_tag: "SkillConsumesShock", herald_elem_tag: "Lightning", herald_name_hint: "thunder" },
        AilmentSpec { label: "Ignite", consume_tag: "SkillConsumesIgnite", herald_elem_tag: "Fire", herald_name_hint: "ash" },
        AilmentSpec { label: "Bleed", consume_tag: "SkillConsumesBleeding", herald_elem_tag: "Physical", herald_name_hint: "blood" },
        AilmentSpec { label: "Poison", consume_tag: "SkillConsumesPoison", herald_elem_tag: "Chaos", herald_name_hint: "plague" },
    ];
    for ail in &AILMENTS {
        let is_self_enabling_support = |s: &LiveSkill| match ail.label {
            "Freeze" => s.has_support_ci("ice bite"),
            "Shock" => s.has_support_ci("innervate"),
            "Ignite" => s.has_support_ci("immolate"),
            _ => false,
        };
        let is_external_consumer = |s: &LiveSkill| {
            s.has_type(ail.consume_tag)
                || (s.has_type("Herald")
                    && (s.has_type(ail.herald_elem_tag)
                        || contains_ascii_ci(&s.name, ail.herald_name_hint)))
                || (ail.label == "Freeze" && s.has_support_ci("biting frost"))
        };
        let consumers: Vec<&LiveSkill> = real_skills
            .iter()
            .copied()
            .filter(|s| is_external_consumer(s) || is_self_enabling_support(s))
            .collect();
        if consumers.is_empty() {
            continue;
        }
        let cons_names = dedup_names(consumers.iter().map(|s| s.name.clone()));
        let ext_cons_set: HashSet<String> = consumers
            .iter()
            .filter(|s| is_external_consumer(s))
            .map(|s| s.name.to_ascii_lowercase())
            .collect();
        let inflictors: Vec<&LiveSkill> = real_skills
            .iter()
            .copied()
            .filter(|s| {
                !ext_cons_set.contains(&s.name.to_ascii_lowercase())
                    && !s.has_type("Herald")
                    && match ail.label {
                        "Freeze" => {
                            s.freeze_buildup > 0.0
                                || (s.damage_shares.cold >= 0.25 && (s.dps > 0.0 || s.average_damage > 0.0))
                                || s.has_any_type(&["ChillingArea", "NonHitChill"])
                        }
                        "Shock" => {
                            s.shock_chance > 0.0
                                || (s.damage_shares.lightning >= 0.25 && (s.dps > 0.0 || s.average_damage > 0.0))
                        }
                        "Ignite" => {
                            s.ignite_chance > 0.0
                                || s.has_type("CausesBurning")
                                || (s.damage_shares.fire >= 0.25 && (s.dps > 0.0 || s.average_damage > 0.0))
                                || (s.damage_shares.phys >= 0.25 && s.dps > 0.0 && consumers.iter().any(|c| c.has_type("Herald")))
                        }
                        "Bleed" => {
                            s.bleed_chance > 0.0
                                || s.has_support_ci("lacerate")
                                || s.has_support_ci("deep cuts")
                                || (s.damage_shares.phys >= 0.40 && (s.dps > 0.0 || s.average_damage > 0.0) && consumers.iter().any(|c| c.has_type("Herald")))
                        }
                        "Poison" => {
                            s.poison_chance > 0.0
                                || s.has_support_ci("envenom")
                                || s.has_support_ci("bursting plague")
                                || (s.damage_shares.chaos >= 0.25 && (s.dps > 0.0 || s.average_damage > 0.0))
                        }
                        _ => false,
                    }
            })
            .collect();

        let is_herald_clear = consumers.iter().any(|s| s.has_type("Herald"));
        let role = if is_herald_clear { "clear" } else { "boss" };
        if !inflictors.is_empty() {
            let inf_names = dedup_names(inflictors.iter().map(|s| s.name.clone()));
            combos.push(ComboStatus {
                name: format!(
                    "{}: {} · {}",
                    ail.label,
                    join_short(&inf_names, 2),
                    join_short(&cons_names, 2)
                ),
                role: role.to_string(),
                state: ComboState::Active,
                matched_setup: inf_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: cons_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} applies {} to trigger {} payoffs.",
                    join_short(&inf_names, 2),
                    ail.label,
                    join_short(&cons_names, 2)
                ),
                scaling_keys: vec!["aoe".into(), "ailment".into()],
            });
        } else {
            let mech = format!(
                "{} relies on {}, but no active skill reliably inflicts {}. Check damage conversion or ailment chance.",
                join_short(&cons_names, 2),
                ail.label,
                ail.label
            );
            combos.push(ComboStatus {
                name: format!("{} · {}", ail.label, join_short(&cons_names, 2)),
                role: role.to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec![format!("{} inflictor skill", ail.label)],
                matched_payoff: cons_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["ailment".into()],
            });
            push_live_combo_gap(
                role,
                "high",
                format!("{} has no {} inflictor", join_short(&cons_names, 2), ail.label),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 6: Verified Trigger / Meta Loop (same socketGroupIndex or triggeredBy!)
    // -------------------------------------------------------------------------
    let meta_skills: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.is_meta_trigger())
        .collect();
    for meta in &meta_skills {
        let linked_payoffs: Vec<&LiveSkill> = real_skills
            .iter()
            .copied()
            .filter(|s| {
                !s.name.eq_ignore_ascii_case(&meta.name)
                    && (s.triggered_by
                        .as_deref()
                        .is_some_and(|tb| tb.eq_ignore_ascii_case(&meta.name))
                        || (meta.socket_group_index > 0
                            && s.socket_group_index == meta.socket_group_index
                            && !s.is_meta_trigger()))
            })
            .collect();

        if !linked_payoffs.is_empty() {
            let p_names = dedup_names(linked_payoffs.iter().map(|s| s.name.clone()));
            let energy_gens = dedup_names(
                real_skills
                    .iter()
                    .filter(|s| {
                        !s.name.eq_ignore_ascii_case(&meta.name)
                            && !linked_payoffs.iter().any(|p| p.name == s.name)
                            && (s.has_type("GeneratesEnergy")
                                || (!s.is_travel_or_utility() && (s.dps > 0.0 || s.average_damage > 0.0)))
                    })
                    .map(|s| s.name.clone()),
            );
            let mut setup = vec![meta.name.clone()];
            if let Some(eg) = energy_gens.first() {
                setup.push(eg.clone());
            }
            combos.push(ComboStatus {
                name: format!("Trigger: {} · {}", meta.name, join_short(&p_names, 2)),
                role: if meta.has_type("IsBlasphemy") {
                    "defense".to_string()
                } else {
                    "boss".to_string()
                },
                state: ComboState::Active,
                matched_setup: setup,
                missing_setup: Vec::new(),
                matched_payoff: p_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "Verified link (group #{}): {} automatically triggers {}.",
                    meta.socket_group_index,
                    meta.name,
                    join_short(&p_names, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "crit".into(), "cast_spd".into()],
            });
        } else {
            // Find any unlinked candidate spells/curses in OTHER socket groups for a helpful hint
            let unlinked_hint = real_skills
                .iter()
                .find(|s| {
                    !s.name.eq_ignore_ascii_case(&meta.name)
                        && s.socket_group_index != meta.socket_group_index
                        && if meta.has_type("IsBlasphemy") {
                            s.has_any_type(&["Hex", "AppliesCurse"])
                        } else {
                            s.has_type("Spell") && !s.is_meta_trigger()
                        }
                })
                .map(|s| format!(" (e.g. move {} into group #{})", s.name, meta.socket_group_index))
                .unwrap_or_default();
            let mech = format!(
                "{} (group #{}) has NO linked triggered skill in the same socket group{}. Socket the payoff gem directly inside {}.",
                meta.name, meta.socket_group_index, unlinked_hint, meta.name
            );
            combos.push(ComboStatus {
                name: format!("Unlinked Trigger: {}", meta.name),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: vec![meta.name.clone()],
                missing_setup: Vec::new(),
                matched_payoff: Vec::new(),
                missing_payoff: vec![format!("Link triggered skill inside {}", meta.name)],
                mechanics: mech.clone(),
                scaling_keys: vec!["all_lvls".into()],
            });
            push_live_combo_gap(
                "boss",
                "high",
                format!("Unlinked Meta trigger: {}", meta.name),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 7: Readied Stance -> Readied Skill
    // -------------------------------------------------------------------------
    let stance_enters: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["EntersReadiedStance", "ReadiedStance"]))
        .collect();
    let readied_skills: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["ReadiedSkill", "RequiresReadiedStance"]))
        .collect();
    if !readied_skills.is_empty() {
        let enter_names = dedup_names(stance_enters.iter().map(|s| s.name.clone()));
        let ready_names = dedup_names(readied_skills.iter().map(|s| s.name.clone()));
        if !enter_names.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Readied Stance: {} · {}",
                    join_short(&enter_names, 2),
                    join_short(&ready_names, 2)
                ),
                role: "clear".to_string(),
                state: ComboState::Active,
                matched_setup: enter_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: ready_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} enters Readied Stance to unleash {}.",
                    join_short(&enter_names, 2),
                    join_short(&ready_names, 2)
                ),
                scaling_keys: vec!["atk_spd".into(), "all_lvls".into()],
            });
        } else if readied_skills.iter().any(|s| s.has_type("RequiresReadiedStance")) {
            let mech = format!(
                "{} requires Readied Stance, but no Readied Stance skill is equipped.",
                join_short(&ready_names, 2)
            );
            combos.push(ComboStatus {
                name: format!("Readied Stance · {}", join_short(&ready_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Readied Stance skill".to_string()],
                matched_payoff: ready_names,
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["atk_spd".into()],
            });
            push_live_combo_gap(
                "boss",
                "high",
                "Readied skill missing Readied Stance enabler".to_string(),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 8: Curse / Mark / Exposure / Wither <-> Main Skill Damage Share
    // -------------------------------------------------------------------------
    let curses_and_marks: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["Hex", "Mark", "AppliesCurse"]))
        .collect();
    let has_exposure_or_wither = real_skills.iter().any(|s| {
        s.has_support_ci("exposure")
            || s.has_support_ci("wither")
            || contains_ascii_ci(&s.name, "frost bomb")
            || contains_ascii_ci(&s.name, "withering")
    }) || keystones.iter().any(|k| k.contains("wither"));

    if !curses_and_marks.is_empty() {
        let target_name = primary_skill
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Main Skill".to_string());
        for cm in &curses_and_marks {
            if let Some((elem_lbl, elems)) = curse_target_elements(cm) {
                let share = share_for_elements(&main_shares, elems);
                if main_shares.total() > 0.0 && share < 0.15 {
                    let dom_hint = main_shares
                        .dominant()
                        .map(|(d, p)| {
                            format!(
                                "{} deals {:.0}% {}: swap to {} instead.",
                                target_name,
                                p * 100.0,
                                d,
                                recommended_curse_for_element(d)
                            )
                        })
                        .unwrap_or_default();
                    let mech = format!(
                        "{} lowers {} resistance, but {} only deals {:.0}% {} damage. {}",
                        cm.name,
                        elem_lbl,
                        target_name,
                        share * 100.0,
                        elem_lbl,
                        dom_hint
                    );
                    combos.push(ComboStatus {
                        name: format!("Mismatched Curse: {} vs {}", cm.name, target_name),
                        role: "boss".to_string(),
                        state: ComboState::Partial,
                        matched_setup: Vec::new(),
                        missing_setup: vec![format!("Matching {} curse", main_shares.dominant().map(|(d, _)| d).unwrap_or("element"))],
                        matched_payoff: vec![target_name.clone()],
                        missing_payoff: Vec::new(),
                        mechanics: mech.clone(),
                        scaling_keys: vec!["all_lvls".into()],
                    });
                    push_live_combo_gap(
                        "boss",
                        "high",
                        format!("Mismatched Curse: {} vs {}", cm.name, target_name),
                        mech,
                        aoe_clear_tips,
                        single_target_tips,
                        defense_sustain_tips,
                    );
                } else {
                    let share_note = if share >= 0.25 {
                        format!(" (matches {:.0}% {} damage share)", share * 100.0, elem_lbl)
                    } else {
                        String::new()
                    };
                    combos.push(ComboStatus {
                        name: format!("Boss Debuff: {} · {}", cm.name, target_name),
                        role: "boss".to_string(),
                        state: ComboState::Active,
                        matched_setup: vec![cm.name.clone()],
                        missing_setup: Vec::new(),
                        matched_payoff: vec![target_name.clone()],
                        missing_payoff: Vec::new(),
                        mechanics: format!(
                            "{} amplifies {} boss damage{}.",
                            cm.name, target_name, share_note
                        ),
                        scaling_keys: vec!["all_lvls".into()],
                    });
                }
            } else {
                // Defensive curse (Enfeeble / Temporal Chains) or generic Mark (Assassin's/Sniper's Mark)
                let role = if cm.has_type("Mark") { "boss" } else { "defense" };
                combos.push(ComboStatus {
                    name: format!(
                        "{}: {} · {}",
                        if cm.has_type("Mark") { "Mark" } else { "Curse" },
                        cm.name,
                        target_name
                    ),
                    role: role.to_string(),
                    state: ComboState::Active,
                    matched_setup: vec![cm.name.clone()],
                    missing_setup: Vec::new(),
                    matched_payoff: vec![target_name.clone()],
                    missing_payoff: Vec::new(),
                    mechanics: format!("{} debuffs bosses alongside {}.", cm.name, target_name),
                    scaling_keys: vec!["all_lvls".into()],
                });
            }
        }
    } else if input.level >= 65
        && !has_exposure_or_wither
        && let Some(prim) = primary_skill
        && (prim.dps > 0.0 || prim.dot_dps > 0.0 || prim.average_damage > 0.0)
    {
        let (rec, elem_txt) = main_shares
            .dominant()
            .map(|(d, p)| (recommended_curse_for_element(d), format!("{:.0}% {d}", p * 100.0)))
            .unwrap_or(("a Curse / Mark", "your main damage type".to_string()));
        push_live_combo_gap(
            "boss",
            "medium",
            format!("No Boss Curse / Exposure at Lv {}", input.level),
            format!(
                "{} ({}) has no Curse, Mark, Exposure, or Wither. Add {} for a major boss DPS multiplier.",
                prim.name, elem_txt, rec
            ),
            aoe_clear_tips,
            single_target_tips,
            defense_sustain_tips,
        );
    }

    // -------------------------------------------------------------------------
    // Rule 9: Offering / Minion Command -> Minions
    // -------------------------------------------------------------------------
    let minions: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_any_type(&[
                "CreatesMinion",
                "Minion",
                "CreatesSkeletonMinion",
                "CreatesUndeadMinion",
                "CreatesDemonMinion",
                "CreatesCompanion",
                "Companion",
            ]) && !s.has_type("Offering")
        })
        .collect();
    let minion_buffers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["Offering", "CommandsMinions", "CommandableMinion"]))
        .collect();
    if !minion_buffers.is_empty() {
        let buf_names = dedup_names(minion_buffers.iter().map(|s| s.name.clone()));
        let min_names = dedup_names(minions.iter().map(|s| s.name.clone()));
        if !min_names.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Minion Loop: {} · {}",
                    join_short(&buf_names, 2),
                    join_short(&min_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: buf_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: min_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} buffs and commands {} for sustained boss and clear DPS.",
                    join_short(&buf_names, 2),
                    join_short(&min_names, 2)
                ),
                scaling_keys: vec!["minion_lvls".into(), "minion_dmg".into(), "spirit".into()],
            });
        } else if minion_buffers.iter().any(|s| s.has_type("Offering")) {
            let mech = format!(
                "{} is socketed without any active Minion skill.",
                join_short(&buf_names, 2)
            );
            combos.push(ComboStatus {
                name: format!("Offering: {} (No Minions)", join_short(&buf_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: buf_names,
                missing_setup: Vec::new(),
                matched_payoff: Vec::new(),
                missing_payoff: vec!["Minion skill".to_string()],
                mechanics: mech,
                scaling_keys: vec!["minion_lvls".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 10: Banner -> Attack / Slam
    // -------------------------------------------------------------------------
    let banners: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("Banner"))
        .collect();
    if !banners.is_empty() {
        let ban_names = dedup_names(banners.iter().map(|s| s.name.clone()));
        let targets = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !s.has_type("Banner")
                        && !s.is_travel_or_utility()
                        && s.has_any_type(&["Attack", "Slam", "Melee", "Minion"])
                })
                .map(|s| s.name.clone()),
        );
        if !targets.is_empty() {
            let role = if ban_names.iter().any(|b| contains_ascii_ci(b, "defiance") || contains_ascii_ci(b, "dread"))
                && !ban_names.iter().any(|b| contains_ascii_ci(b, "war"))
            {
                "defense"
            } else {
                "boss"
            };
            combos.push(ComboStatus {
                name: format!(
                    "Banner: {} · {}",
                    join_short(&ban_names, 2),
                    join_short(&targets, 2)
                ),
                role: role.to_string(),
                state: ComboState::Active,
                matched_setup: ban_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: targets.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} builds Valour from attacks and plants a high-uptime burst aura for {}.",
                    join_short(&ban_names, 2),
                    join_short(&targets, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "aoe".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 11: Infusion Generator -> Infusion Consumer
    // -------------------------------------------------------------------------
    let inf_gens: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("GeneratesInfusion"))
        .collect();
    let inf_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ConsumesInfusion"))
        .collect();
    if !inf_cons.is_empty() {
        let g_names = dedup_names(inf_gens.iter().map(|s| s.name.clone()));
        let c_names = dedup_names(inf_cons.iter().map(|s| s.name.clone()));
        if !g_names.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Infusion: {} · {}",
                    join_short(&g_names, 2),
                    join_short(&c_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: g_names,
                missing_setup: Vec::new(),
                matched_payoff: c_names,
                missing_payoff: Vec::new(),
                mechanics: "Generates elemental Infusions spent for upgraded skill variants.".to_string(),
                scaling_keys: vec!["all_lvls".into(), "ele_dmg".into()],
            });
        } else {
            let mech = format!(
                "{} consumes Infusions, but no Infusion generator is equipped.",
                join_short(&c_names, 2)
            );
            combos.push(ComboStatus {
                name: format!("Infusion · {}", join_short(&c_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Infusion-generating skill".to_string()],
                matched_payoff: c_names,
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["ele_dmg".into()],
            });
            push_live_combo_gap(
                "boss",
                "high",
                "Infusion consumer missing Infusion generator".to_string(),
                mech,
                aoe_clear_tips,
                single_target_tips,
                defense_sustain_tips,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 12: Ground Effect -> Elemental Ground Consumer
    // -------------------------------------------------------------------------
    let ground_prods: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["CreatesGroundEffect", "CreatesGroundRune", "ChillingArea"]))
        .collect();
    let ground_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("InteractsWithElementalGround"))
        .collect();
    if !ground_cons.is_empty() {
        let p_names = dedup_names(ground_prods.iter().map(|s| s.name.clone()));
        let c_names = dedup_names(ground_cons.iter().map(|s| s.name.clone()));
        if !p_names.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Ground Synergy: {} · {}",
                    join_short(&p_names, 2),
                    join_short(&c_names, 2)
                ),
                role: "clear".to_string(),
                state: ComboState::Active,
                matched_setup: p_names,
                missing_setup: Vec::new(),
                matched_payoff: c_names,
                missing_payoff: Vec::new(),
                mechanics: "Elemental ground surfaces boost and spread payoff skills.".to_string(),
                scaling_keys: vec!["aoe".into(), "dur".into()],
            });
        } else {
            combos.push(ComboStatus {
                name: format!("Elemental Ground · {}", join_short(&c_names, 2)),
                role: "clear".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Elemental ground generator".to_string()],
                matched_payoff: c_names,
                missing_payoff: Vec::new(),
                mechanics: "Interacts with elemental ground, but no ground-creating skill is socketed.".to_string(),
                scaling_keys: vec!["aoe".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 13: ComboStacking -> Tempest Bell / Combo Finisher
    // -------------------------------------------------------------------------
    let combo_builders: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ComboStacking"))
        .collect();
    let combo_payoffs: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_type("IsTempestBell")
                || (s.has_type("SupportedByComboFinisher") && s.has_support_ci("culmination"))
        })
        .collect();
    if !combo_payoffs.is_empty() {
        let b_names = dedup_names(
            combo_builders
                .iter()
                .map(|s| s.name.clone())
                .chain(real_skills.iter().filter(|s| s.has_type("Strike") && !s.has_type("IsTempestBell")).map(|s| s.name.clone())),
        );
        let p_names = dedup_names(combo_payoffs.iter().map(|s| s.name.clone()));
        if !b_names.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Combo Stack: {} · {}",
                    join_short(&b_names, 2),
                    join_short(&p_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: b_names,
                missing_setup: Vec::new(),
                matched_payoff: p_names,
                missing_payoff: Vec::new(),
                mechanics: "Fast melee strikes stack Combo and detonate the finisher on bosses.".to_string(),
                scaling_keys: vec!["atk_spd".into(), "all_lvls".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 14: Glory / Rage Loop
    // -------------------------------------------------------------------------
    let glory_skills: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("CanGainGlory"))
        .collect();
    if !glory_skills.is_empty() {
        let g_names = dedup_names(glory_skills.iter().map(|s| s.name.clone()));
        let builders = dedup_names(
            real_skills
                .iter()
                .filter(|s| !s.has_type("CanGainGlory") && !s.is_travel_or_utility() && (s.dps > 0.0 || s.has_type("Attack")))
                .map(|s| s.name.clone()),
        );
        combos.push(ComboStatus {
            name: format!("Glory Burst: {}", join_short(&g_names, 2)),
            role: "boss".to_string(),
            state: ComboState::Active,
            matched_setup: builders,
            missing_setup: Vec::new(),
            matched_payoff: g_names,
            missing_payoff: Vec::new(),
            mechanics: "Builds Glory during combat to unleash high-impact Glory skills.".to_string(),
            scaling_keys: vec!["all_lvls".into(), "aoe".into()],
        });
    }

    let rage_spenders: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ConsumesRage"))
        .collect();
    if !rage_spenders.is_empty() {
        let rs_names = dedup_names(rage_spenders.iter().map(|s| s.name.clone()));
        let rage_gens = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    s.has_support_ci("rage")
                        || s.has_support_ci("raging cry")
                        || contains_ascii_ci(&s.name, "maul")
                        || contains_ascii_ci(&s.name, "berserk")
                })
                .map(|s| s.name.clone()),
        );
        if !rage_gens.is_empty() {
            combos.push(ComboStatus {
                name: format!(
                    "Rage Loop: {} · {}",
                    join_short(&rage_gens, 2),
                    join_short(&rs_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: rage_gens,
                missing_setup: Vec::new(),
                matched_payoff: rs_names,
                missing_payoff: Vec::new(),
                mechanics: "Generates Rage spent for amplified bursts.".to_string(),
                scaling_keys: vec!["atk_spd".into(), "phys_dmg".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 15: Coating / Parry / Corpse Consumers
    // -------------------------------------------------------------------------
    let coat_gens: Vec<&LiveSkill> = real_skills.iter().copied().filter(|s| s.has_type("AppliesCoating")).collect();
    let coat_cons: Vec<&LiveSkill> = real_skills.iter().copied().filter(|s| s.has_type("ConsumesCoating")).collect();
    if !coat_cons.is_empty() {
        let g = dedup_names(coat_gens.iter().map(|s| s.name.clone()));
        let c = dedup_names(coat_cons.iter().map(|s| s.name.clone()));
        let active = !g.is_empty();
        combos.push(ComboStatus {
            name: format!("Coating · {}", join_short(&c, 2)),
            role: "boss".to_string(),
            state: if active { ComboState::Active } else { ComboState::Partial },
            matched_setup: g,
            missing_setup: if active { Vec::new() } else { vec!["Weapon Coating skill".to_string()] },
            matched_payoff: c,
            missing_payoff: Vec::new(),
            mechanics: "Consumes weapon Coating stacks for bonus damage.".to_string(),
            scaling_keys: vec!["all_lvls".into()],
        });
    }

    let parry_cons: Vec<&LiveSkill> = real_skills.iter().copied().filter(|s| s.has_type("SkillConsumesParried")).collect();
    if !parry_cons.is_empty() {
        let parry_gens = dedup_names(
            real_skills
                .iter()
                .filter(|s| s.has_any_type(&["AppliesParried", "RequiresBuckler"]))
                .map(|s| s.name.clone()),
        );
        let c = dedup_names(parry_cons.iter().map(|s| s.name.clone()));
        let active = !parry_gens.is_empty()
            || input
                .weapon_set1_types
                .iter()
                .chain(input.weapon_set2_types.iter())
                .any(|w| contains_ascii_ci(w, "buckler"));
        combos.push(ComboStatus {
            name: format!("Parry Payoff · {}", join_short(&c, 2)),
            role: "boss".to_string(),
            state: if active { ComboState::Active } else { ComboState::Partial },
            matched_setup: if active && parry_gens.is_empty() {
                vec!["Buckler Parry".to_string()]
            } else {
                parry_gens
            },
            missing_setup: if active { Vec::new() } else { vec!["Buckler or Parry skill".to_string()] },
            matched_payoff: c,
            missing_payoff: Vec::new(),
            mechanics: "Consumes Parried debuff for guaranteed burst payoff.".to_string(),
            scaling_keys: vec!["block".into(), "all_lvls".into()],
        });
    }

    let corpse_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("TargetsDestructibleCorpses") && !s.has_type("Offering"))
        .collect();
    if !corpse_cons.is_empty() {
        let c = dedup_names(corpse_cons.iter().map(|s| s.name.clone()));
        let has_boss_corpses = !minions.is_empty()
            || real_skills
                .iter()
                .any(|s| contains_ascii_ci(&s.name, "sacrifice") || contains_ascii_ci(&s.name, "unearth"));
        combos.push(ComboStatus {
            name: format!("Corpse Payoff: {}", join_short(&c, 2)),
            role: "clear".to_string(),
            state: ComboState::Active,
            matched_setup: if has_boss_corpses {
                vec!["Corpses / Minions".to_string()]
            } else {
                vec!["Enemy Corpses".to_string()]
            },
            missing_setup: Vec::new(),
            matched_payoff: c,
            missing_payoff: Vec::new(),
            mechanics: if has_boss_corpses {
                "Consumes corpses or minions reliably in both maps and boss arenas.".to_string()
            } else {
                "Explodes enemy corpses while mapping. Add Sacrifice or Unearth to keep corpses up in boss arenas.".to_string()
            },
            scaling_keys: vec!["aoe".into(), "all_lvls".into()],
        });
    }
}

fn build_live_weapon_set_audit(
    live: &[LiveSkill],
    input: &BuildDetectionInput,
    single_target_tips: &mut Vec<OptimizationTip>,
) -> Option<WeaponSetAudit> {
    let set1_skills: Vec<String> = dedup_names(
        live.iter()
            .filter(|s| s.weapon_set == 1 && !s.name.eq_ignore_ascii_case("thorns"))
            .map(|s| s.name.clone()),
    );
    let set2_skills: Vec<String> = dedup_names(
        live.iter()
            .filter(|s| s.weapon_set == 2 && !s.name.eq_ignore_ascii_case("thorns"))
            .map(|s| s.name.clone()),
    );
    let has_set2_wep = !input.weapon_set2_types.is_empty();
    let has_set2_skill = !set2_skills.is_empty()
        || input
            .skill_groups
            .iter()
            .any(|g| g.enabled && g.weapon_set == Some(2));
    let swap_configured = has_set2_wep || has_set2_skill;

    if swap_configured {
        let set1_wep = if input.weapon_set1_types.is_empty() {
            "Set 1".to_string()
        } else {
            input.weapon_set1_types.join(" + ")
        };
        let set2_wep = if input.weapon_set2_types.is_empty() {
            "Set 2".to_string()
        } else {
            input.weapon_set2_types.join(" + ")
        };
        let s1_role = if set1_skills.is_empty() {
            "main_clear".to_string()
        } else {
            join_short(&set1_skills, 2)
        };
        let s2_role = if set2_skills.is_empty() {
            "boss_swap".to_string()
        } else {
            join_short(&set2_skills, 2)
        };
        return Some(WeaponSetAudit {
            set1_role: s1_role,
            set2_role: s2_role,
            swap_mechanic: format!("Set 1 ({set1_wep}) ↔ Set 2 ({set2_wep}) active swap."),
            swap_configured: true,
            tip: None,
        });
    }

    // Only suggest configuring Weapon Set 2 in endgame (>= Lv 60) when the player has real
    // utility/boss swap candidates (Curses, Warcries, Banners, Marks, Charge Generators).
    if input.level >= 60 {
        let swap_candidates: Vec<String> = dedup_names(
            live.iter()
                .filter(|s| {
                    !s.is_main
                        && s.has_any_type(&[
                            "Hex",
                            "Mark",
                            "AppliesCurse",
                            "Warcry",
                            "Banner",
                            "GeneratesCharges",
                            "Offering",
                        ])
                })
                .map(|s| s.name.clone()),
        );
        if !swap_candidates.is_empty() {
            let msg = format!(
                "Bind {} to Weapon Set 2 and invest Weapon Set passives (Curse, Warcry, Duration, or AoE) for free boss DPS.",
                join_short(&swap_candidates, 3)
            );
            single_target_tips.push(OptimizationTip {
                kind: "weapon_swap".to_string(),
                severity: "medium".to_string(),
                title: "Unused Weapon Set 2 Specialization".to_string(),
                detail: msg.clone(),
            });
            return Some(WeaponSetAudit {
                set1_role: "main_dps".to_string(),
                set2_role: "boss_debuff_swap".to_string(),
                swap_mechanic: msg.clone(),
                swap_configured: false,
                tip: Some(msg),
            });
        }
    }

    None
}

fn sensitivity_to_affix_key(sens_key: &str, primary_skill: Option<&LiveSkill>) -> &'static str {
    match sens_key {
        "all_lvls" => {
            if let Some(s) = primary_skill {
                if s.has_any_type(&["CreatesMinion", "Minion"]) {
                    "minion_lvls"
                } else if s.has_type("Spell") {
                    "spell_lvls"
                } else if s.has_type("Melee") {
                    "melee_lvls"
                } else if s.has_type("Projectile") {
                    "proj_lvls"
                } else {
                    "all_lvls"
                }
            } else {
                "all_lvls"
            }
        }
        "phys_dmg" => "pdps",
        "ele_dmg" => "edps",
        "spell_dmg" => "spell_dmg",
        "minion_dmg" => "minion_dmg",
        "dot_dmg" => "ailment",
        "atk_spd" => "atk_spd",
        "cast_spd" => "cast_spd",
        "crit" => "crit",
        "crit_dmg" => "crit_dmg",
        "life" => "life",
        "es" => "es",
        "armour" => "armour",
        "evasion" => "evasion",
        "block" => "block",
        "armour_ele" => "armour_ele",
        "spirit" => "spirit",
        "ele_res" => "ele_res",
        "chaos_res" => "chaos_res",
        _ => "all_lvls",
    }
}

fn derive_live_scaling_priorities(
    live: &[LiveSkill],
    sensitivities: &[StatSensitivity],
    _defense_layers: &[String],
    aoe_clear_tips: &mut Vec<OptimizationTip>,
    single_target_tips: &mut Vec<OptimizationTip>,
) -> (Vec<ScalingPriority>, Vec<ScalingPriority>) {
    let primary = pick_live_primary_skill(live);
    let mut clear_prios: Vec<ScalingPriority> = Vec::new();
    let mut boss_prios: Vec<ScalingPriority> = Vec::new();

    // 1. Single-Target priorities ranked directly by live PoB measured % DPS gain!
    let mut off_ranked: Vec<&StatSensitivity> = sensitivities
        .iter()
        .filter(|s| s.dps_pct >= 0.8)
        .collect();
    off_ranked.sort_by(|a, b| b.dps_pct.total_cmp(&a.dps_pct));

    for s in off_ranked.iter().take(4) {
        let key = sensitivity_to_affix_key(&s.key, primary);
        let reason = format!("{} adds {:+.1}% DPS (measured in PoB).", s.unit, s.dps_pct);
        if !boss_prios.iter().any(|p| p.key() == key) {
            boss_prios.push(ScalingPriority(key.to_string(), reason.clone()));
        }
        single_target_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: format!("Top DPS Scaler: {} ({:+.1}% DPS)", s.label, s.dps_pct),
            detail: reason,
        });
    }

    // Fallback when sensitivities weren't provided (e.g. liveSkills-only unit tests)
    if boss_prios.is_empty()
        && let Some(p) = primary
    {
        let lvl_key = sensitivity_to_affix_key("all_lvls", Some(p));
        boss_prios.push(ScalingPriority(
            lvl_key.to_string(),
            format!("Scales {} base skill damage", p.name),
        ));
        if p.has_type("Attack") {
            let dmg_key = if p.damage_shares.phys >= 0.45 { "pdps" } else { "edps" };
            boss_prios.push(ScalingPriority(
                dmg_key.to_string(),
                format!("Primary damage scaler for {}", p.name),
            ));
            boss_prios.push(ScalingPriority(
                "atk_spd".to_string(),
                format!("Faster {} attack rate", p.name),
            ));
        } else if p.has_type("Spell") {
            boss_prios.push(ScalingPriority(
                "spell_dmg".to_string(),
                format!("Scales {} spell hits", p.name),
            ));
            boss_prios.push(ScalingPriority(
                "cast_spd".to_string(),
                format!("Faster {} cast rate", p.name),
            ));
        } else if p.has_any_type(&["CreatesMinion", "Minion"]) {
            boss_prios.push(ScalingPriority(
                "minion_dmg".to_string(),
                "Multiplies minion output".to_string(),
            ));
            boss_prios.push(ScalingPriority(
                "spirit".to_string(),
                "Raises active minion count".to_string(),
            ));
        }
        for pr in &boss_prios {
            single_target_tips.push(OptimizationTip {
                kind: "scaling".to_string(),
                severity: "info".to_string(),
                title: format!("Boss Priority: {}", human_affix_label(pr.key())),
                detail: pr.reason().to_string(),
            });
        }
    }

    // 2. AoE / Clear priorities derived from live skill tags + measured speed/damage sensitivities
    let speed_sens = sensitivities
        .iter()
        .filter(|s| matches!(s.key.as_str(), "atk_spd" | "cast_spd") && s.dps_pct >= 0.8)
        .max_by(|a, b| a.dps_pct.total_cmp(&b.dps_pct));
    if let Some(sp) = speed_sens {
        let reason = format!("{} adds {:+.1}% faster clear speed (measured in PoB).", sp.unit, sp.dps_pct);
        clear_prios.push(ScalingPriority(sp.key.clone(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: format!("Clear Cadence: {} ({:+.1}% DPS)", sp.label, sp.dps_pct),
            detail: reason,
        });
    }

    let has_area_or_herald = live.iter().any(|s| {
        s.has_any_type(&["Area", "Slam", "Wall", "Herald", "CreatesFissure", "Hazard"])
            && !s.has_any_type(&["Aura", "Hex", "Mark"])
    });
    let has_proj = primary.is_some_and(|p| p.has_type("Projectile"));
    let has_minion = primary.is_some_and(|p| p.has_any_type(&["CreatesMinion", "Minion"]));

    if has_area_or_herald {
        let reason = "Expands AoE coverage and overlap across packs.".to_string();
        clear_prios.push(ScalingPriority("aoe".to_string(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: "Clear Coverage: Area of Effect".to_string(),
            detail: reason,
        });
    }
    if has_proj {
        let reason = "Improves projectile screen reach, chain, and pack clear.".to_string();
        clear_prios.push(ScalingPriority("proj_spd".to_string(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: "Clear Reach: Projectile Speed / Chain".to_string(),
            detail: reason,
        });
    }
    if has_minion {
        let reason = "More Spirit unlocks extra summons and aura coverage while mapping.".to_string();
        clear_prios.push(ScalingPriority("spirit".to_string(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: "Clear Army: Spirit & Minion Speed".to_string(),
            detail: reason,
        });
    }

    let ms_reason = "Movement Speed on boots shortens pack-to-pack travel time.".to_string();
    clear_prios.push(ScalingPriority("ms".to_string(), ms_reason.clone()));
    aoe_clear_tips.push(OptimizationTip {
        kind: "scaling".to_string(),
        severity: "info".to_string(),
        title: "Clear Tempo: Movement Speed".to_string(),
        detail: ms_reason,
    });

    (clear_prios, boss_prios)
}

fn collect_live_defense_diagnostics(
    input: &BuildDetectionInput,
    detected: &[String],
    sensitivities: &[StatSensitivity],
    tips: &mut Vec<OptimizationTip>,
) {
    let s = &input.base_stats;
    if !s.is_empty() {
        for (lbl, key, cap_key) in [
            ("Fire", "FireResist", "FireResistMax"),
            ("Cold", "ColdResist", "ColdResistMax"),
            ("Lightning", "LightningResist", "LightningResistMax"),
        ] {
            if let Some(&v) = s.get(key) {
                let cap = s.get(cap_key).copied().filter(|&c| c > 0.0).unwrap_or(75.0);
                if v < cap {
                    tips.push(OptimizationTip {
                        kind: "defense".to_string(),
                        severity: "high".to_string(),
                        title: format!("{lbl} Resistance uncapped ({v:.0}%/{cap:.0}%)"),
                        detail: "Cap elemental resists first for the largest survival jump.".to_string(),
                    });
                }
            }
        }
        let is_ci = detected.iter().any(|d| d == "ci");
        if !is_ci
            && let Some(&ch) = s.get("ChaosResist")
            && ch < 0.0
            && input.level >= 65
        {
            tips.push(OptimizationTip {
                kind: "defense".to_string(),
                severity: "medium".to_string(),
                title: format!("Negative Chaos Resistance ({ch:.0}%)"),
                detail: "Ritual and Delirium spike Chaos damage hard. Aim for 35%+ Chaos Res.".to_string(),
            });
        }
        if let Some(&unres) = s.get("SpiritUnreserved") {
            if unres < 0.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "high".to_string(),
                    title: format!("Spirit overflow ({unres:.0})"),
                    detail: "A persistent buff, Herald, or trigger is turned off. Add Spirit on Body Armour, Amulet, or Sceptre.".to_string(),
                });
            } else if unres >= 30.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!("{unres:.0} unreserved Spirit unused"),
                    detail: "Slot an extra persistent buff, Herald, or support reservation.".to_string(),
                });
            }
        }
    }

    // Surface top live defensive scalers directly from PoB's statSensitivities!
    let mut def_ranked: Vec<&StatSensitivity> = sensitivities
        .iter()
        .filter(|p| p.ehp_pct >= 1.0 || p.max_hit_pct >= 2.0)
        .collect();
    def_ranked.sort_by(|a, b| {
        let sa = a.ehp_pct.max(0.0) + a.max_hit_pct.max(0.0) * 0.65;
        let sb = b.ehp_pct.max(0.0) + b.max_hit_pct.max(0.0) * 0.65;
        sb.total_cmp(&sa)
    });
    for p in def_ranked.into_iter().take(3) {
        let metric = if p.max_hit_pct >= 1.0 && p.ehp_pct >= 1.0 {
            format!("{:+.1}% EHP, {:+.1}% Max Hit", p.ehp_pct, p.max_hit_pct)
        } else if p.max_hit_pct >= 1.0 {
            format!("{:+.1}% Max Hit", p.max_hit_pct)
        } else {
            format!("{:+.1}% EHP", p.ehp_pct)
        };
        tips.push(OptimizationTip {
            kind: "defense".to_string(),
            severity: "info".to_string(),
            title: format!("Top Defense Scaler: {} ({metric})", p.label),
            detail: format!("{} measured directly on your active PoB 2 build.", p.unit),
        });
    }
}

/// Derives slot-specific canonical target affixes (matching `crate::guide`'s exact affix matcher)
/// directly from PoB 2's live `statSensitivities`, serving as a zero-guide fallback whenever
/// no guide is linked or a guide leaves a slot empty.
pub(crate) fn auto_target_affixes_from_sensitivities(
    norm_slot: &str,
    sensitivities: &[StatSensitivity],
    base_stats: &HashMap<String, f64>,
    live_skills: &[LiveSkill],
) -> Vec<String> {
    if sensitivities.is_empty() {
        return Vec::new();
    }

    let mut targets: Vec<String> = Vec::with_capacity(4);
    let mut push_unique = |label: &str| {
        if targets.len() < 4 && !targets.iter().any(|t| t == label) {
            targets.push(label.to_string());
        }
    };

    let sens_map: HashMap<&str, &StatSensitivity> = sensitivities
        .iter()
        .map(|s| (s.key.as_str(), s))
        .collect();
    let dps_of = |k: &str| sens_map.get(k).map(|s| s.dps_pct).unwrap_or(0.0);
    let ehp_of = |k: &str| {
        sens_map
            .get(k)
            .map(|s| s.ehp_pct + s.max_hit_pct * 0.65)
            .unwrap_or(0.0)
    };

    let any_ele_uncapped = ["FireResist", "ColdResist", "LightningResist"]
        .iter()
        .zip(["FireResistMax", "ColdResistMax", "LightningResistMax"])
        .any(|(rk, ck)| {
            base_stats
                .get(*rk)
                .is_some_and(|&v| v < base_stats.get(ck).copied().filter(|&c| c > 0.0).unwrap_or(75.0))
        });

    let mut off_ranked: Vec<(&str, f64)> = [
        ("+Skill Levels", dps_of("all_lvls")),
        ("Physical Damage", dps_of("phys_dmg")),
        ("Elemental Damage", dps_of("ele_dmg")),
        ("Spell Damage", dps_of("spell_dmg")),
        ("Minion Damage", dps_of("minion_dmg")),
        ("Attack Speed", dps_of("atk_spd")),
        ("Cast Speed", dps_of("cast_spd")),
        ("Critical Chance", dps_of("crit")),
        ("Critical Damage", dps_of("crit_dmg")),
        ("Damage over Time", dps_of("dot_dmg")),
    ]
    .into_iter()
    .filter(|(_, v)| *v >= 0.8)
    .collect();
    off_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut def_ranked: Vec<(&str, f64)> = [
        ("Elemental Resistances", ehp_of("ele_res") + if any_ele_uncapped { 5.0 } else { 0.0 }),
        ("Maximum Life", ehp_of("life")),
        ("Energy Shield", ehp_of("es")),
        ("Block Chance", ehp_of("block")),
        ("Armour", ehp_of("armour")),
        ("Armour applies to Ele", ehp_of("armour_ele")),
        ("Evasion", ehp_of("evasion")),
        ("Chaos Resistance", ehp_of("chaos_res")),
    ]
    .into_iter()
    .filter(|(_, v)| *v >= 1.0)
    .collect();
    def_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let uses_shield_wall = live_skills
        .iter()
        .any(|s| s.has_type("Wall") && s.has_type("ShieldSkill"));

    match norm_slot {
        "Weapon 1" => {
            for (lbl, _) in &off_ranked {
                push_unique(lbl);
            }
            if dps_of("minion_dmg") >= 1.0 {
                push_unique("Spirit");
            }
        }
        "Weapon 2" => {
            if uses_shield_wall {
                push_unique("Armour");
                push_unique("Block Chance");
            }
            if ehp_of("block") >= 1.0 {
                push_unique("Block Chance");
            }
            if dps_of("spell_dmg") >= 1.0 || dps_of("cast_spd") >= 1.0 {
                for (lbl, _) in off_ranked.iter().take(2) {
                    push_unique(lbl);
                }
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Boots" => {
            push_unique("Movement Speed");
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Body Armour" | "Helmet" | "Belt" => {
            if norm_slot == "Body Armour" && base_stats.get("SpiritUnreserved").is_some_and(|&u| u < 30.0) {
                push_unique("Spirit");
            }
            if norm_slot == "Helmet" && dps_of("minion_dmg") >= 1.0 {
                push_unique("+Skill Levels");
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Gloves" => {
            for (lbl, _) in off_ranked.iter().filter(|(l, _)| {
                matches!(
                    *l,
                    "+Skill Levels" | "Attack Speed" | "Physical Damage" | "Elemental Damage" | "Critical Damage"
                )
            }).take(2) {
                push_unique(lbl);
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Amulet" => {
            if dps_of("all_lvls") >= 1.0 {
                push_unique("+Skill Levels");
            }
            if base_stats.get("SpiritUnreserved").is_some_and(|&u| u < 30.0)
                || dps_of("minion_dmg") >= 1.0
            {
                push_unique("Spirit");
            }
            for (lbl, _) in def_ranked.iter().take(2) {
                push_unique(lbl);
            }
            for (lbl, _) in &off_ranked {
                push_unique(lbl);
            }
        }
        "Ring" => {
            if any_ele_uncapped {
                push_unique("Elemental Resistances");
            }
            for (lbl, _) in off_ranked.iter().filter(|(l, _)| {
                matches!(
                    *l,
                    "Physical Damage" | "Elemental Damage" | "Cast Speed" | "Attack Speed"
                )
            }).take(1) {
                push_unique(lbl);
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        _ => {
            for (lbl, _) in off_ranked.iter().take(2) {
                push_unique(lbl);
            }
            for (lbl, _) in def_ranked.iter().take(2) {
                push_unique(lbl);
            }
        }
    }

    targets
}

// =============================================================================
// Internal Helpers
// =============================================================================

fn collect_enabled_skills(groups: &[EquippedSkillGroup]) -> HashSet<String> {
    let mut set = HashSet::new();
    for g in groups {
        if g.enabled && !g.active_skill.trim().is_empty() {
            set.insert(normalize_gem_token(&g.active_skill));
        }
    }
    set
}

fn collect_main_skills(groups: &[EquippedSkillGroup]) -> HashSet<String> {
    let mut set = HashSet::new();
    for g in groups {
        if g.enabled && g.is_main && !g.active_skill.trim().is_empty() {
            set.insert(normalize_gem_token(&g.active_skill));
        }
    }
    set
}

fn collect_enabled_supports(groups: &[EquippedSkillGroup]) -> HashSet<String> {
    let mut set = HashSet::new();
    for g in groups {
        if !g.enabled {
            continue;
        }
        for s in &g.supports {
            if !s.trim().is_empty() {
                set.insert(normalize_gem_token(s));
            }
        }
    }
    set
}

fn normalize_set(items: &[String]) -> HashSet<String> {
    items
        .iter()
        .map(|s| normalize_gem_token(s))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Normalizes gem/unique/keystone names for robust matching:
/// - lowercases, strips trailing `" support"` and PoE 2 Roman tier suffixes (`" i"`, `" ii"`, `" iii"`, `" iv"`),
/// - strips dynamic PoB placeholders like `": {0}"` (e.g., `"Spectre: {0}"` / `"Summon Spectre"` -> `"spectre"`,
///   `"Companion: {0}"` / `"Tamed Companion"` -> `"companion"`).
fn normalize_gem_token(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some((prefix, _)) = s.split_once(": {0}") {
        s = prefix.trim().to_string();
    } else if let Some((prefix, _)) = s.split_once(':') {
        let p = prefix.trim();
        if matches!(p, "spectre" | "summon spectre" | "companion" | "tamed companion") {
            s = p.to_string();
        }
    }
    for suf in [" support", " iv", " iii", " ii", " i"] {
        if let Some(stripped) = s.strip_suffix(suf) {
            s = stripped.trim().to_string();
        }
    }
    if s == "summon spectre" {
        s = "spectre".to_string();
    } else if s == "tamed companion" {
        s = "companion".to_string();
    }
    s
}

#[inline]
fn norm_token_present_in_set(norm: &str, set: &HashSet<String>) -> bool {
    if norm.is_empty() || set.is_empty() {
        return false;
    }
    if set.contains(norm) {
        return true;
    }
    // Prefix match for dynamic Spectre/Companion names (e.g. "spectre: vaal guard" matches "spectre")
    if norm == "spectre" || norm == "companion" {
        return set.iter().any(|x| {
            x.strip_prefix(norm)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(':') || rest.starts_with(' '))
        });
    }
    false
}

fn token_present_in_set(raw: &str, set: &HashSet<String>) -> bool {
    if set.is_empty() {
        return false;
    }
    let norm = normalize_gem_token(raw);
    norm_token_present_in_set(&norm, set)
}

fn infer_defense_layers(stats: &HashMap<String, f64>, keystones: &HashSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    let life = stat_f(stats, "Life");
    let es = stat_f(stats, "EnergyShield");
    let armour = stat_f(stats, "Armour");
    let evasion = stat_f(stats, "Evasion");
    let block = stat_f(stats, "EffectiveBlockChance").max(stat_f(stats, "BlockChance"));
    let mana = stat_f(stats, "Mana");
    let ci = stat_f(stats, "ChaosInoculation") > 0.5
        || keystones.contains("chaos inoculation")
        || (es >= 500.0 && life > 0.0 && life <= 5.0);
    let mom = keystones.contains("mind over matter")
        || (mana >= 1200.0 && mana >= life.max(es) * 0.9);

    if ci {
        out.push("ci".to_string());
        out.push("es".to_string());
    } else {
        if life >= 300.0 || (life > 0.0 && es < life * 2.0) {
            out.push("life".to_string());
        }
        if es >= 350.0 && (life <= 0.0 || es >= life * 0.30) {
            out.push("es".to_string());
        }
    }
    if mom {
        out.push("mom".to_string());
    }
    if armour >= 400.0 && armour >= evasion * 0.5 {
        out.push("armour".to_string());
    }
    if evasion >= 400.0 && evasion >= armour * 0.5 {
        out.push("evasion".to_string());
    }
    if block >= 20.0 {
        out.push("block".to_string());
    }
    out
}

fn collect_defense_diagnostics(
    arch: &BuildArchetype,
    input: &BuildDetectionInput,
    detected: &[String],
    tips: &mut Vec<OptimizationTip>,
) {
    let s = &input.base_stats;
    if !s.is_empty() {
        for (lbl, key, cap_key) in [
            ("Fire", "FireResist", "FireResistMax"),
            ("Cold", "ColdResist", "ColdResistMax"),
            ("Lightning", "LightningResist", "LightningResistMax"),
        ] {
            if let Some(&v) = s.get(key) {
                let cap = s.get(cap_key).copied().filter(|&c| c > 0.0).unwrap_or(75.0);
                if v < cap {
                    tips.push(OptimizationTip {
                        kind: "defense".to_string(),
                        severity: "high".to_string(),
                        title: format!("{lbl} Resistance uncapped ({v:.0}%/{cap:.0}%)"),
                        detail: "Cap elemental resists before scaling extra DPS.".to_string(),
                    });
                }
            }
        }
        let is_ci = detected.iter().any(|d| d == "ci");
        if !is_ci
            && let Some(&ch) = s.get("ChaosResist")
            && ch < 0.0
            && input.level >= 65
        {
            tips.push(OptimizationTip {
                kind: "defense".to_string(),
                severity: "medium".to_string(),
                title: format!("Negative Chaos Resistance ({ch:.0}%)"),
                detail: "T12+ Ritual and Delirium spike Chaos damage hard. Aim for 35%+ Chaos Res.".to_string(),
            });
        }
        if let Some(&unres) = s.get("SpiritUnreserved") {
            if unres < 0.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "high".to_string(),
                    title: format!("Spirit overflow ({unres:.0})"),
                    detail: "A persistent buff, Herald, or trigger is turned off. Add Spirit on Body Armour, Amulet, or Sceptre.".to_string(),
                });
            } else if unres >= 40.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!("{unres:.0} unreserved Spirit unused"),
                    detail: "Slot a defensive buff (Wind Dancer, Ghost Dance, Scavenged Plating, Grim Feast) or Herald.".to_string(),
                });
            }
        }
    }

    // Archetype defense-layer alignment hint
    for expected in &arch.defense_layer {
        if !detected.is_empty() && !detected.iter().any(|d| d == expected) {
            let msg = match expected.as_str() {
                "block" => Some("Archetype relies on Block (Tower Shield or Buckler) for multi-hit survival."),
                "ci" => Some("Endgame version transitions to Chaos Inoculation (CI) + high ES."),
                "mom" => Some("Pair Mind Over Matter with high Mana Regen to scale both DPS and EHP."),
                "armour" => Some("Stack Armour + '% of Armour applies to Elemental' to survive boss slams."),
                "evasion" => Some("Pair Evasion with Wind Dancer or Ghost Dance for deflection mitigation."),
                _ => None,
            };
            if let Some(detail) = msg {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!("Defense layer opportunity: {}", expected.to_ascii_uppercase()),
                    detail: detail.to_string(),
                });
            }
        }
    }
}

/// Replaces raw ASCII arrows from embedded atlas JSON with crisp middot separators for display.
fn clean_display_arrows(s: &str) -> String {
    let sep = concat!("-", ">");
    if !s.contains(sep) {
        return s.to_string();
    }
    let spaced = concat!(" -", "> ");
    s.replace(spaced, " · ").replace(sep, " · ")
}

fn stat_f(m: &HashMap<String, f64>, k: &str) -> f64 {
    m.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn first_number_opt(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i].is_ascii_digit() {
            let start = if i > 0 && bytes[i - 1] == b'-' { i - 1 } else { i };
            let mut end = i + 1;
            let mut seen_dot = false;
            while end < len {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.' && !seen_dot && end + 1 < len && bytes[end + 1].is_ascii_digit() {
                    seen_dot = true;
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

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn strip_parenthesized(s: &str) -> Cow<'_, str> {
    if !s.as_bytes().contains(&b'(') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    Cow::Owned(out)
}

fn parse_damage_ranges_avg(s: &str) -> f64 {
    let stripped = strip_parenthesized(s);
    let mut total = 0.0f64;
    for part in stripped.split(',') {
        let clean = part.trim();
        if let Some((lo_s, hi_s)) = clean.split_once(" to ").or_else(|| clean.split_once('-'))
            && let (Some(lo), Some(hi)) = (first_number_opt(lo_s), first_number_opt(hi_s))
        {
            total += 0.5 * (lo + hi);
        }
    }
    total
}

fn is_non_mod_line(l: &str) -> bool {
    l.ends_with(':')
        || starts_with_ascii_ci(l, "requires ")
        || starts_with_ascii_ci(l, "requirements")
        || starts_with_ascii_ci(l, "item class:")
        || starts_with_ascii_ci(l, "rarity:")
        || starts_with_ascii_ci(l, "quality:")
        || starts_with_ascii_ci(l, "critical hit chance:")
        || starts_with_ascii_ci(l, "weapon range:")
        || starts_with_ascii_ci(l, "reload time:")
        || starts_with_ascii_ci(l, "note:")
        || starts_with_ascii_ci(l, "place into ")
}

fn is_downside_mod_line(m: &str) -> bool {
    let t = m.trim_start();
    if t.starts_with('-') {
        return true;
    }
    if m.contains("reduced ") || m.contains("less ") {
        let beneficial = m.contains("attribute requirement")
            || m.contains("mana cost")
            || m.contains("spirit reservation")
            || m.contains("damage taken")
            || m.contains("enemy")
            || m.contains("enemies")
            || m.contains("duration on you")
            || (m.contains("cooldown") && !m.contains("cooldown recovery"))
            || m.contains("delay");
        return !beneficial;
    }
    false
}

fn map_item_class_to_category(item_class: &str, base_name: &str) -> &'static str {
    let cls = item_class.trim();
    let base = base_name.trim();
    let src = if !cls.is_empty() { cls } else { base };
    if contains_ascii_ci(src, "body armour") {
        "armour.chest"
    } else if contains_ascii_ci(src, "helmet") {
        "armour.helmet"
    } else if contains_ascii_ci(src, "glove") {
        "armour.gloves"
    } else if contains_ascii_ci(src, "boot") {
        "armour.boots"
    } else if contains_ascii_ci(src, "buckler") || contains_ascii_ci(base, "buckler") {
        "armour.buckler"
    } else if contains_ascii_ci(src, "foci")
        || contains_ascii_ci(src, "focus")
        || contains_ascii_ci(base, "focus")
    {
        "armour.focus"
    } else if contains_ascii_ci(src, "shield") {
        "armour.shield"
    } else if contains_ascii_ci(src, "quiver") {
        "armour.quiver"
    } else if contains_ascii_ci(src, "ring") {
        "accessory.ring"
    } else if contains_ascii_ci(src, "amulet") {
        "accessory.amulet"
    } else if contains_ascii_ci(src, "belt") {
        "accessory.belt"
    } else if contains_ascii_ci(src, "two hand mace") {
        "weapon.twomace"
    } else if contains_ascii_ci(src, "one hand mace") || src.eq_ignore_ascii_case("maces") {
        "weapon.onemace"
    } else if contains_ascii_ci(src, "two hand sword") {
        "weapon.twosword"
    } else if contains_ascii_ci(src, "one hand sword") || src.eq_ignore_ascii_case("swords") {
        "weapon.onesword"
    } else if contains_ascii_ci(src, "two hand axe") {
        "weapon.twoaxe"
    } else if contains_ascii_ci(src, "one hand axe") || src.eq_ignore_ascii_case("axes") {
        "weapon.oneaxe"
    } else if contains_ascii_ci(src, "crossbow") {
        "weapon.crossbow"
    } else if contains_ascii_ci(src, "bow") {
        "weapon.bow"
    } else if contains_ascii_ci(src, "quartersta") || contains_ascii_ci(src, "warsta") {
        "weapon.warstaff"
    } else if contains_ascii_ci(src, "wand") {
        "weapon.wand"
    } else if contains_ascii_ci(src, "sceptre") {
        "weapon.sceptre"
    } else if contains_ascii_ci(src, "staves") || contains_ascii_ci(src, "staff") {
        "weapon.staff"
    } else if contains_ascii_ci(src, "spear") {
        "weapon.spear"
    } else if contains_ascii_ci(src, "dagger") {
        "weapon.dagger"
    } else if contains_ascii_ci(src, "talisman") {
        "weapon.talisman"
    } else if contains_ascii_ci(src, "jewel") {
        "jewel"
    } else {
        ""
    }
}

pub fn human_affix_label(key: &str) -> &'static str {
    match key {
        "pdps" => "Physical DPS",
        "edps" => "Elemental DPS",
        "phys_dmg" => "Physical Damage",
        "ele_dmg" => "Elemental Damage",
        "dot_dmg" => "Damage over Time",
        "melee_lvls" => "+Melee Skill Levels",
        "spell_lvls" => "+Spell Skill Levels",
        "proj_lvls" => "+Projectile Skill Levels",
        "minion_lvls" => "+Minion Skill Levels",
        "all_lvls" => "+All Skill Levels",
        "atk_spd" => "Attack Speed",
        "cast_spd" => "Cast Speed",
        "crit" => "Critical Hit Chance",
        "crit_dmg" => "Critical Damage Bonus",
        "spell_dmg" => "Spell / Elemental Damage",
        "extra_dmg" => "Gain % as Extra Damage",
        "flat_atk" => "Flat Attack Damage",
        "accuracy" => "Accuracy Rating",
        "aoe" => "Area of Effect",
        "proj_spd" => "Projectile Speed / Chain",
        "ms" => "Movement Speed",
        "spirit" => "Spirit",
        "life" => "Maximum Life",
        "es" => "Energy Shield",
        "armour" => "Armour",
        "armour_ele" => "Armour applies to Elemental",
        "evasion" => "Evasion",
        "block" => "Block Chance",
        "ele_res" => "Elemental Resistances",
        "chaos_res" => "Chaos Resistance",
        "mana" => "Maximum Mana",
        "mana_reg" => "Mana Regeneration",
        "life_reg" => "Life Regeneration",
        "leech" => "Life/Mana Leech",
        "str" => "Strength",
        "dex" => "Dexterity",
        "int" => "Intelligence",
        "attrs" => "All Attributes",
        "rarity" => "Item Rarity",
        "light_rad" => "Light Radius (Presence)",
        "thorns" => "Thorns Damage",
        "minion_dmg" => "Minion / Presence Damage",
        "trap" => "Trap Speed / Damage",
        "ailment" => "Ailment / DoT Magnitude",
        "cdr" => "Cooldown Recovery",
        "charm_slot" => "+Charm Slot",
        "stun_brk" => "Stun / Armour Break",
        "dur" => "Skill Effect Duration",
        "sockets" => "Rune Sockets",
        _ => "Scaling Stat",
    }
}

// =============================================================================
// Comprehensive Unit Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_atlas_parses_and_covers_all_27_ascendancies() {
        let atlas = BuildArchetypeAtlas::embedded();
        assert_eq!(atlas.schema_version, 1);
        assert_eq!(atlas.patch, "1.0");
        assert_eq!(atlas.league, "Conquerors of Wraeclast");
        assert!(atlas.archetypes.len() >= 30, "expected >=30 builds, got {}", atlas.archetypes.len());

        let ascs: HashSet<&str> = atlas.archetypes.iter().map(|a| a.ascendancy.as_str()).collect();
        assert_eq!(ascs.len(), 27, "expected all 27 PoE 2 1.0 ascendancies covered");

        let sum_share: f64 = atlas.archetypes.iter().map(|a| a.meta_share_pct).sum();
        assert!(
            (95.0..=101.0).contains(&sum_share),
            "meta share sum should be ~99-100%, got {sum_share:.2}%"
        );
    }

    #[test]
    fn detects_eviscerate_master_at_arms_and_flags_missing_weapon_set2_swap() {
        let atlas = BuildArchetypeAtlas::embedded();
        let mut stats = HashMap::new();
        stats.insert("Life".into(), 2600.0);
        stats.insert("Armour".into(), 9500.0);
        stats.insert("FireResist".into(), 75.0);
        stats.insert("ColdResist".into(), 75.0);
        stats.insert("LightningResist".into(), 62.0); // uncapped!
        stats.insert("SpiritUnreserved".into(), 45.0); // unused Spirit!

        let input = BuildDetectionInput {
            class_name: "Duelist".into(),
            ascendancy: "Master at Arms".into(),
            level: 88,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Eviscerate".into(),
                    supports: vec!["Brutality II".into(), "Close Combat I".into(), "Rapid Attacks II".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: true,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Blood".into(),
                    supports: vec!["Magnified Area I".into()],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
            ],
            equipped_uniques: vec!["Headhunter".into()],
            allocated_keystones: vec!["Giant's Blood".into()],
            weapon_set1_types: vec!["Two Hand Sword".into()],
            weapon_set2_types: vec![], // Missing Set 2 Greentusk + Engage!
            base_stats: stats,
            ..Default::default()
        };

        let rep = atlas.detect_build_archetype(&input);
        let primary = rep.primary.as_ref().expect("should detect archetype");
        assert_eq!(primary.id, "eviscerate_master_at_arms");
        assert!(primary.confidence >= 65.0, "expected strong confidence, got {}", primary.confidence);

        // Clear combo ("Flash-Step -> HoB") should be Active; Boss combo ("Engage -> Eviscerate") should be Partial!
        let clear_c = rep.combos.iter().find(|c| c.role == "clear").unwrap();
        assert_eq!(clear_c.state, ComboState::Active);

        let boss_c = rep.combos.iter().find(|c| c.role == "boss").unwrap();
        assert_eq!(boss_c.state, ComboState::Partial);
        assert!(boss_c.missing_setup.iter().any(|s| s == "Engage"));

        // Weapon Set 2 audit should flag unused Set 2
        let wsa = rep.weapon_set_audit.as_ref().expect("should have weapon_set_audit");
        assert!(!wsa.swap_configured);
        assert!(rep.single_target_tips.iter().any(|t| t.kind == "weapon_swap"));

        // Defense diagnostics should flag uncapped Lightning Res AND unused 45 Spirit
        assert!(rep.defense_sustain_tips.iter().any(|t| t.title.contains("Lightning Resistance")));
        assert!(rep.defense_sustain_tips.iter().any(|t| t.title.contains("unreserved Spirit")));
    }

    #[test]
    fn detects_poisonburst_acolyte_chayula_with_active_clear_and_boss_combos() {
        let atlas = BuildArchetypeAtlas::embedded();
        let mut stats = HashMap::new();
        stats.insert("Life".into(), 1.0);
        stats.insert("EnergyShield".into(), 5200.0);
        stats.insert("Evasion".into(), 8500.0);
        stats.insert("ChaosInoculation".into(), 1.0);

        let input = BuildDetectionInput {
            class_name: "Monk".into(),
            ascendancy: "Acolyte of Chayula".into(),
            level: 94,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Poisonburst Arrow".into(),
                    supports: vec!["Bursting Plague".into(), "Deadly Poison II".into(), "Corrosion".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: true,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Plague".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Archon of Chayula".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Toxic Growth".into(),
                    supports: vec!["Swift Affliction II".into()],
                    enabled: true,
                    weapon_set: Some(2),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Despair".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(2),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Ghost Dance".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
            ],
            equipped_uniques: vec!["Voltaxic Rift".into()],
            allocated_keystones: vec!["Chaos Inoculation".into(), "Withering Disintegration".into()],
            weapon_set1_types: vec!["Bow".into()],
            weapon_set2_types: vec!["Bow".into()],
            base_stats: stats,
            ..Default::default()
        };

        let rep = atlas.detect_build_archetype(&input);
        let primary = rep.primary.as_ref().unwrap();
        assert_eq!(primary.id, "poisonburst_acolyte_chayula");
        assert!(primary.confidence >= 85.0);
        assert!(rep.detected_defense_layers.contains(&"ci".to_string()));
        assert!(rep.combos.iter().all(|c| c.state == ComboState::Active));
        assert!(rep.weapon_set_audit.as_ref().unwrap().swap_configured);
    }

    #[test]
    fn detects_shield_wall_warbringer_and_classifies_tower_shield_upgrade_axis() {
        let atlas = BuildArchetypeAtlas::embedded();
        let input = BuildDetectionInput {
            class_name: "Warrior".into(),
            ascendancy: "Warbringer".into(),
            level: 85,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Shield Wall".into(),
                    supports: vec![
                        "Rapid Attacks II".into(),
                        "Magnified Area II".into(),
                        "Ahn's Citadel".into(),
                        "Kaom's Madness".into(),
                    ],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: true,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Fortifying Cry".into(),
                    supports: vec!["Brutality II".into(), "Raging Cry".into(), "Heavy Swing".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Infernal Cry".into(),
                    supports: vec!["Tireless".into(), "Raging Cry".into(), "Echoing Cry".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Sunder".into(),
                    supports: vec!["Rapid Attacks II".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Leap Slam".into(),
                    supports: vec!["Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Shield Charge".into(),
                    supports: vec!["Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "War Banner".into(),
                    supports: vec!["Daresso's Passion".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Ash".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
            ],
            allocated_keystones: vec!["Resolute Technique".into()],
            weapon_set1_types: vec!["One Hand Mace".into(), "Shield".into()],
            ..Default::default()
        };

        let rep = atlas.detect_build_archetype(&input);
        assert_eq!(rep.primary.as_ref().unwrap().id, "shield_wall_warbringer");
        assert_eq!(rep.combos.len(), 3);
        assert!(
            rep.combos.iter().all(|c| c.state == ComboState::Active),
            "all 3 Shield Wall Warbringer combos must be Active, got {:?}",
            rep.combos
        );
        assert!(rep.weapon_set_audit.is_none());

        let shield_raw = r#"Item Class: Shields
Rarity: Rare
Bastion Aegis
Braced Tower Shield
--------
Armour: 1050 (augmented)
Block chance: 34% (augmented)
--------
Item Level: 82
--------
+120 to maximum Life
42% of Armour also applies to Elemental Damage
+35% to Fire Resistance"#;
        let parsed_shield = ParsedDemandItem::from_clipboard(shield_raw);
        let demand = atlas.match_item_to_archetypes(&parsed_shield);

        assert_eq!(demand.category, "armour.shield");
        assert!(
            demand.matches.iter().any(|m| m.archetype_id == "shield_wall_warbringer"),
            "high-armour block+ele-armour shield must match Shield Wall Warbringer"
        );
        assert!(
            demand.features.combo_enabler_score >= 0.80,
            "Tower Shield with Armour+Block+ArmourEle+Life should be flagged as Combo-Enabler, got {}",
            demand.features.combo_enabler_score
        );
        assert_eq!(demand.features.primary_role, "Combo-Enabler");

        let focus = atlas.classify_upgrade_focus(&rep, &parsed_shield, 18.0, 22.0, 0.0, 0.0);
        assert!(focus.matched_boss_keys.iter().any(|k| k == "Armour"));

        // Campaign transition (Lv 25 Shield Wall Swap): even if legacy Boneshatter is still
        // socketed, Warbringer with Shield Wall + Infernal Cry + Shield Charge + Herald of Ash
        // must detect Shield Wall Warbringer and flag Fortifying Cry / Sunder+War Banner cleanly.
        let campaign_input = BuildDetectionInput {
            class_name: "Warrior".into(),
            ascendancy: "Warbringer".into(),
            level: 25,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Shield Wall".into(),
                    supports: vec!["Fire Attunement".into(), "Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: true,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Infernal Cry".into(),
                    supports: vec!["Tireless".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Shield Charge".into(),
                    supports: vec!["Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Ash".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Shockwave Totem".into(),
                    supports: vec!["Urgent Totems I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Boneshatter".into(),
                    supports: vec!["Impact Shockwave".into(), "Magnified Area I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
            ],
            weapon_set1_types: vec!["One Hand Mace".into(), "Shield".into()],
            ..Default::default()
        };
        let camp_rep = atlas.detect_build_archetype(&campaign_input);
        assert_eq!(camp_rep.primary.as_ref().unwrap().id, "shield_wall_warbringer");
        assert_eq!(camp_rep.combos[0].state, ComboState::Partial); // missing Fortifying Cry
        assert_eq!(camp_rep.combos[0].missing_payoff, vec!["Fortifying Cry"]);
        assert_eq!(camp_rep.combos[1].state, ComboState::Active); // Shield Wall -> Shield Charge
        assert_eq!(camp_rep.combos[2].state, ComboState::Partial); // missing Sunder / War Banner
    }

    #[test]
    fn item_demand_separates_ci_es_boots_from_life_armour_boots_and_scores_enablers() {
        let atlas = BuildArchetypeAtlas::embedded();

        // 1. High-end ES+EV 35% MS boots -> huge demand across CI/ES/EV meta builds!
        let es_boots = r#"Item Class: Boots
Rarity: Rare
Gale Stride
Sekhema Sandals
--------
Evasion Rating: 310 (augmented)
Energy Shield: 195 (augmented)
--------
Item Level: 82
--------
35% increased Movement Speed
+38% to Fire Resistance
+40% to Cold Resistance
+24% to Chaos Resistance"#;

        let es_rep = atlas.match_clipboard_item(es_boots);
        assert!(
            es_rep.features.meta_demand_share >= 0.20,
            "35% MS ES/EV res boots should command >=20% live meta demand, got {:.3}",
            es_rep.features.meta_demand_share
        );
        assert!(es_rep.features.matching_build_count >= 5);
        assert!(
            es_rep.matches.iter().any(|m| m.archetype_id == "poisonburst_acolyte_chayula"),
            "should match Poisonburst Chayula"
        );
        // Should NOT match pure Life+Armour Titan!
        assert!(
            !es_rep.matches.iter().any(|m| m.archetype_id == "earthshatter_sunder_titan"),
            "ES/EV boots with 0 Life/Armour must not match pure Life/Armour Titan"
        );

        // 2. Minion Sceptre (Spirit + +4 Minion Skills + Allies in Presence) -> Combo-Enabler!
        let minion_sceptre = r#"Item Class: Sceptres
Rarity: Rare
Soul Baton
Rattling Sceptre
--------
Spirit: 168 (augmented)
--------
Item Level: 81
--------
+4 to Level of all Minion Skills
Allies in your Presence deal 45% increased Damage
Allies in your Presence have 18% increased Attack Speed"#;

        let scep_rep = atlas.match_clipboard_item(minion_sceptre);
        assert_eq!(scep_rep.category, "weapon.sceptre");
        assert!(scep_rep.features.combo_enabler_score >= 0.85);
        assert!(scep_rep.matches.iter().any(|m| m.archetype_id == "minion_army_infernalist"));
        assert!(scep_rep.matches.iter().any(|m| m.archetype_id == "minion_storm_mage_lich"));

        // 3. Unique build-enabler: Radiant Grief -> matches Ritualist with enabler score 0.95!
        let radiant_grief = r#"Item Class: Helmets
Rarity: Unique
Radiant Grief
Lace Hood
--------
Evasion Rating: 95
--------
Enemies in your Presence are Ignited as though dealt 100 Base Fire Damage
30% increased Light Radius"#;

        let rg_rep = atlas.match_clipboard_item(radiant_grief);
        assert!(rg_rep.is_unique);
        assert!(rg_rep.matches.iter().any(|m| m.archetype_id == "radiant_grief_thorns_ritualist"));
        assert!(rg_rep.features.combo_enabler_score >= 0.90);

        // 4. Junk boots with NO Movement Speed and downside resistance -> zero demand!
        let junk_boots = r#"Item Class: Boots
Rarity: Rare
Rusted Greaves
Iron Greaves
--------
Armour: 45
--------
Item Level: 55
--------
-15% to Fire Resistance
+12 to maximum Life
8% reduced Movement Speed"#;

        let junk_rep = atlas.match_clipboard_item(junk_boots);
        assert_eq!(junk_rep.features.matching_build_count, 0);
        assert!(junk_rep.features.meta_demand_share < 0.01);

        // 5. Verify v0.6 feature vector is finite and bounded
        let v06 = es_rep.features.v06_feature_array();
        assert_eq!(v06.len(), 6);
        assert!(v06.iter().all(|x| x.is_finite() && *x >= 0.0 && *x <= 1.5));
    }

    #[test]
    fn high_pdps_2h_sword_and_stat_stack_ring_score_high_demand() {
        let atlas = BuildArchetypeAtlas::embedded();

        // Master at Arms 2H Sword (+Melee, High pDPS, Attack Speed)
        let sword = r#"Item Class: Two Hand Swords
Rarity: Rare
Cataclysm Edge
Broad Greatsword
--------
Physical Damage: 240-410 (augmented)
Attacks per Second: 1.45 (augmented)
--------
Item Level: 82
--------
145% increased Physical Damage
+5 to Level of all Melee Skills
22% increased Attack Speed"#;

        let sw_rep = atlas.match_clipboard_item(sword);
        assert_eq!(sw_rep.category, "weapon.twosword");
        assert_eq!(sw_rep.matches[0].archetype_id, "eviscerate_master_at_arms");
        assert!(
            sw_rep.features.meta_demand_share >= 0.15,
            "Master at Arms 2H sword should have huge live meta demand, got {:.3}",
            sw_rep.features.meta_demand_share
        );
        assert_eq!(sw_rep.features.primary_role, "Boss / Single-Target");

        // Gemling Attribute-Stacking Ring (All Attributes + Int + Dex + Ele Res)
        let stat_ring = r#"Item Class: Rings
Rarity: Rare
Vortex Band
Breach Ring
--------
Item Level: 82
--------
+24 to all Attributes
+34 to Intelligence
+32 to Dexterity
+36% to Fire Resistance
+35% to Cold Resistance"#;

        let ring_rep = atlas.match_clipboard_item(stat_ring);
        assert!(
            ring_rep.matches.iter().any(|m| m.archetype_id == "stat_stack_twister_gemling"),
            "stat-stack ring must match Gemling Legionnaire"
        );
        assert!(ring_rep.features.combo_enabler_score >= 0.80);
    }

    #[test]
    fn normalizes_dynamic_spectre_companion_names_and_detects_stormweaver_mom_sigil_swap() {
        let atlas = BuildArchetypeAtlas::embedded();

        // 1. Dynamic Spectre & Companion token matching
        let minion_input = BuildDetectionInput {
            class_name: "Witch".into(),
            ascendancy: "Infernalist".into(),
            level: 90,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Skeletal Arsonist".into(),
                    supports: vec!["Feeding Frenzy II".into(), "Muster".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: true,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Spectre: Vaal Guard".into(),
                    supports: vec!["Elemental Army".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Flame Wall".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Raging Spirits".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Summon Infernal Hound".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Pain Offering".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(2),
                    is_main: false,
                    ..Default::default()
                },
            ],
            equipped_uniques: vec!["Trenchtimbre".into()],
            allocated_keystones: vec!["Necromantic Talisman".into()],
            weapon_set1_types: vec!["Sceptre".into(), "Shield".into()],
            weapon_set2_types: vec!["Sceptre".into(), "Focus".into()],
            ..Default::default()
        };
        let min_rep = atlas.detect_build_archetype(&minion_input);
        assert_eq!(min_rep.primary.as_ref().unwrap().id, "minion_army_infernalist");
        assert!(min_rep.combos.iter().all(|c| c.state == ComboState::Active));

        // 2. Stormweaver with Archmage + Spark + Living Lightning + MoM + EB missing Set 2 Sigil
        let mut sw_stats = HashMap::new();
        sw_stats.insert("EnergyShield".into(), 1200.0);
        sw_stats.insert("Mana".into(), 5800.0);
        sw_stats.insert("Life".into(), 1.0);
        sw_stats.insert("ChaosInoculation".into(), 1.0);
        let sw_input = BuildDetectionInput {
            class_name: "Sorceress".into(),
            ascendancy: "Stormweaver".into(),
            level: 92,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Spark".into(),
                    supports: vec!["Living Lightning II".into(), "Spell Echo".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: true,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Archmage".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Orb of Storms".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                    ..Default::default()
                },
            ],
            equipped_uniques: vec!["Dream Fragments".into()],
            allocated_keystones: vec!["Mind Over Matter".into(), "Eldritch Battery".into(), "Chaos Inoculation".into()],
            weapon_set1_types: vec!["Wand".into(), "Focus".into()],
            weapon_set2_types: vec![],
            base_stats: sw_stats,
            ..Default::default()
        };
        let sw_rep = atlas.detect_build_archetype(&sw_input);
        assert_eq!(sw_rep.primary.as_ref().unwrap().id, "spark_arc_comet_stormweaver");
        assert!(sw_rep.detected_defense_layers.contains(&"mom".to_string()));
        assert!(sw_rep.detected_defense_layers.contains(&"ci".to_string()));
        // Boss combo missing Sigil/Tempest/CoC Comet should emit high/medium single-target gap tip!
        assert!(sw_rep.single_target_tips.iter().any(|t| t.kind == "combo_gap"));
        assert!(sw_rep.single_target_tips.iter().any(|t| t.kind == "weapon_swap"));
    }

    #[test]
    fn minion_mods_do_not_pollute_player_life_or_spell_damage() {
        let raw = r#"Item Class: Sceptres
Rarity: Rare
Bone Idol
Rattling Sceptre
--------
Spirit: 145
--------
Item Level: 78
--------
+3 to Level of all Minion Skills
Minions have +120 to maximum Life
Allies in your Presence deal 40% increased Damage"#;
        let parsed = ParsedDemandItem::from_clipboard(raw);
        assert!(parsed.affixes.contains_key("minion_lvls"));
        assert!(parsed.affixes.contains_key("minion_dmg"));
        assert!(!parsed.affixes.contains_key("life"), "minion life must not count as player life");
        assert!(!parsed.affixes.contains_key("spell_dmg"), "ally damage must not count as player spell_dmg");
    }

    #[test]
    fn trap_dagger_ritualist_ring_and_crit_jewel_match_expected_archetypes() {
        let atlas = BuildArchetypeAtlas::embedded();

        // 1. Infiltrator Trap/Crit Dagger
        let dagger = r#"Item Class: Daggers
Rarity: Rare
Night Fang
Kris
--------
Physical Damage: 95-190 (augmented)
Attacks per Second: 1.60
--------
Item Level: 81
--------
+4 to Level of all Skill Gems
35% increased Critical Hit Chance
+38% to Critical Damage Bonus"#;
        let dag_rep = atlas.match_clipboard_item(dagger);
        assert_eq!(dag_rep.category, "weapon.dagger");
        assert!(dag_rep.matches.iter().any(|m| m.archetype_id == "shrapnel_dart_trap_infiltrator"));

        // 2. Radiant Grief Ritualist Light Radius + Rarity + Res Ring
        let rg_ring = r#"Item Class: Rings
Rarity: Rare
Dawn Halo
Gold Ring
--------
Item Level: 80
--------
+95 to maximum Life
24% increased Light Radius
32% increased Rarity of Items found
+38% to Fire Resistance
+36% to Cold Resistance"#;
        let rg_rep = atlas.match_clipboard_item(rg_ring);
        assert!(rg_rep.matches.iter().any(|m| m.archetype_id == "radiant_grief_thorns_ritualist"));
        assert!(rg_rep.features.combo_enabler_score >= 0.75);

        // 3. Endgame Crit + ES Jewel
        let jewel = r#"Item Class: Jewels
Rarity: Rare
Dread Prism
Sapphire
--------
Item Level: 82
--------
18% increased maximum Energy Shield
+18% to Critical Damage Bonus
16% increased Critical Hit Chance
6% increased Attack Speed"#;
        let j_rep = atlas.match_clipboard_item(jewel);
        assert_eq!(j_rep.category, "jewel");
        assert!(j_rep.features.matching_build_count >= 3);
        assert_eq!(j_rep.features.primary_role, "Boss / Single-Target");
    }

    #[test]
    fn clipboard_parity_handles_relic_evasion_block_alt_ctrl_c_dual_mods_and_reduced_cdr() {
        let atlas = BuildArchetypeAtlas::embedded();

        // 1. Rarity: Relic (foil unique) matches key_uniques just like Unique
        let relic_rg = r#"Item Class: Helmets
Rarity: Relic
Radiant Grief
Lace Hood
--------
Evasion: 95
--------
Enemies in your Presence are Ignited as though dealt 100 Base Fire Damage"#;
        let relic_parsed = ParsedDemandItem::from_clipboard(relic_rg);
        assert!(relic_parsed.is_unique);
        assert!(relic_parsed.affixes.contains_key("evasion"));
        let relic_rep = atlas.match_item_to_archetypes(&relic_parsed);
        assert!(
            relic_rep
                .matches
                .iter()
                .any(|m| m.archetype_id == "radiant_grief_thorns_ritualist")
        );

        // 2. Short "Evasion:", case-insensitive "Block Chance:", and NO double-counting of block
        let shield_no_mod = r#"Item Class: Shields
Rarity: Rare
Iron Ward
Braced Tower Shield
--------
Block Chance: 25% (augmented)
Armour: 600 (augmented)
Evasion: 240
--------
+90 to maximum Life"#;
        let shield_with_mod = r#"Item Class: Shields
Rarity: Rare
Iron Ward
Braced Tower Shield
--------
Block Chance: 25% (augmented)
Armour: 600 (augmented)
Evasion: 240
--------
+45% increased Block chance
+90 to maximum Life"#;
        let p_no = ParsedDemandItem::from_clipboard(shield_no_mod);
        let p_yes = ParsedDemandItem::from_clipboard(shield_with_mod);
        assert!(p_no.affixes.contains_key("evasion"));
        assert!(
            (p_no.affixes["block"] - 0.5).abs() < 1e-6,
            "expected (25-15)/20 = 0.5, got {}",
            p_no.affixes["block"]
        );
        assert!(
            (p_yes.affixes["block"] - p_no.affixes["block"]).abs() < 1e-6,
            "local block mod must not double-count on top of Block Chance header: {} vs {}",
            p_yes.affixes["block"],
            p_no.affixes["block"]
        );

        // 3. Alt+Ctrl+C parenthesized damage ranges
        let avg = parse_damage_ranges_avg("Adds 14(12-16) to 28(24-31) Fire Damage to Attacks");
        assert!((avg - 21.0).abs() < 1e-6, "expected 21.0, got {avg}");

        // 4. Dual resistances, dual attributes, Alt+Ctrl+C flat damage, and reduced CDR downside
        let ring = r#"Item Class: Rings
Rarity: Rare
Storm Loop
Breach Ring
--------
Item Level: 82
--------
Adds 14(12-16) to 28(24-31) Fire Damage to Attacks
+16% to Fire and Cold Resistances
+16% to Fire and Chaos Resistances
+25 to Dexterity and Intelligence
15% reduced Cooldown Recovery Rate"#;
        let parsed_ring = ParsedDemandItem::from_clipboard(ring);
        assert!(
            (parsed_ring.affixes["flat_atk"] - (21.0 / 28.0)).abs() < 1e-6,
            "Alt+Ctrl+C flat damage should average 14..28 = 21, got {:?}",
            parsed_ring.affixes.get("flat_atk")
        );
        assert!(
            (parsed_ring.affixes["ele_res"] - (48.0 / 85.0)).abs() < 1e-6,
            "dual resists should total 48% ele_res, got {:?}",
            parsed_ring.affixes.get("ele_res")
        );
        assert!(
            (parsed_ring.affixes["chaos_res"] - (16.0 / 28.0)).abs() < 1e-6,
            "Fire and Chaos dual resist should populate chaos_res, got {:?}",
            parsed_ring.affixes.get("chaos_res")
        );
        assert!(parsed_ring.affixes.contains_key("dex"));
        assert!(parsed_ring.affixes.contains_key("int"));
        assert!(
            !parsed_ring.affixes.contains_key("cdr"),
            "reduced Cooldown Recovery Rate must be treated as a downside"
        );
        assert!(is_downside_mod_line("15% reduced cooldown recovery rate"));
        assert!(!is_downside_mod_line("10% reduced cooldown duration"));
    }

    #[test]
    fn exact_weapon_matching_serde_defaults_and_non_negative_sqrt() {
        // 1. All newly persisted structs support #[serde(default)] from `{}`
        let _: BuildArchetypeReport = serde_json::from_str("{}").unwrap();
        let _: ItemDemandReport = serde_json::from_str("{}").unwrap();
        let _: UpgradeAxisFocus = serde_json::from_str("{}").unwrap();
        let _: ComboStatus = serde_json::from_str("{}").unwrap();
        let _: OptimizationTip = serde_json::from_str("{}").unwrap();
        let _: WeaponSetAudit = serde_json::from_str("{}").unwrap();
        let _: ArchetypeMatch = serde_json::from_str("{}").unwrap();
        let _: ItemArchetypeDemand = serde_json::from_str("{}").unwrap();
        let _: ItemDemandFeatures = serde_json::from_str("{}").unwrap();

        // 2. Exact weapon-type matching: Crossbow must NOT match Bow, Quarterstaff must NOT match Staff
        //    and negative meta_share_pct must never produce NaN.
        let mut mini_atlas = BuildArchetypeAtlas::embedded().clone();
        mini_atlas.archetypes.retain(|a| {
            a.id == "poisonburst_acolyte_chayula" || a.id == "spark_arc_comet_stormweaver"
        });
        mini_atlas.archetypes[0].meta_share_pct = -3.0;

        let bow_input = BuildDetectionInput {
            class_name: "Monk".into(),
            ascendancy: "Acolyte of Chayula".into(),
            level: 90,
            skill_groups: vec![EquippedSkillGroup {
                active_skill: "Poisonburst Arrow".into(),
                enabled: true,
                is_main: true,
                ..Default::default()
            }],
            weapon_set1_types: vec!["Bow".into()],
            ..Default::default()
        };
        let xbow_input = BuildDetectionInput {
            weapon_set1_types: vec!["Crossbow".into()],
            ..bow_input.clone()
        };
        let bow_rep = mini_atlas.detect_build_archetype(&bow_input);
        let xbow_rep = mini_atlas.detect_build_archetype(&xbow_input);
        let bow_conf = bow_rep.primary.as_ref().unwrap().confidence;
        let xbow_conf = xbow_rep.primary.as_ref().unwrap().confidence;
        assert!(bow_conf.is_finite() && xbow_conf.is_finite());
        assert!(
            bow_conf > xbow_conf + 3.0,
            "Crossbow must not receive Bow weapon-type bonus: bow={bow_conf}, xbow={xbow_conf}"
        );

        let boots = r#"Item Class: Boots
Rarity: Rare
Test Stride
Sekhema Sandals
--------
Energy Shield: 200
--------
35% increased Movement Speed
+40% to Fire Resistance
+40% to Cold Resistance"#;
        let demand = mini_atlas.match_clipboard_item(boots);
        assert!(demand.features.meta_demand_share.is_finite());
    }

    #[test]
    fn homebrew_unlisted_warbringer_does_not_hallucinate_shield_wall_and_gets_live_analysis() {
        let atlas = BuildArchetypeAtlas::embedded();

        // 1. Legacy static input with ONLY Warbringer ascendancy & unlisted skills (0 matched atlas skills/uniques)
        let static_homebrew = BuildDetectionInput {
            class_name: "Warrior".into(),
            ascendancy: "Warbringer".into(),
            level: 80,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Rolling Slam".into(),
                    enabled: true,
                    is_main: true,
                    socket_group_index: 1,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Seismic Cry".into(),
                    enabled: true,
                    socket_group_index: 2,
                    ..Default::default()
                },
            ],
            weapon_set1_types: vec!["Two Hand Mace".into()],
            ..Default::default()
        };
        let static_rep = atlas.detect_build_archetype(&static_homebrew);
        assert!(
            static_rep.primary.is_none(),
            "Ascendancy-only homebrew build must NOT hallucinate an atlas archetype, got {:?}",
            static_rep.primary
        );
        assert!(static_rep.candidates.is_empty());

        // 2. Live PoB 2 input for the SAME homebrew Warbringer build: zero atlas hallucination,
        //    real tag-derived combos (Warcry Empower + Phys Curse alignment), and live sensitivity priorities!
        let mut base_stats = HashMap::new();
        base_stats.insert("Life".into(), 2900.0);
        base_stats.insert("Armour".into(), 12000.0);
        base_stats.insert("FireResist".into(), 75.0);
        base_stats.insert("ColdResist".into(), 75.0);
        base_stats.insert("LightningResist".into(), 58.0);
        base_stats.insert("ChaosResist".into(), -20.0);

        let live_homebrew = BuildDetectionInput {
            class_name: "Warrior".into(),
            ascendancy: "Warbringer".into(),
            level: 80,
            weapon_set1_types: vec!["Two Hand Mace".into()],
            base_stats,
            live_skills: vec![
                LiveSkill {
                    name: "Rolling Slam".into(),
                    socket_group_index: 1,
                    weapon_set: 1,
                    is_main: true,
                    include_in_full_dps: true,
                    full_dps_count: 1.0,
                    skill_types: vec!["Slam".into(), "Attack".into(), "Area".into(), "Melee".into(), "Physical".into()],
                    dps: 65000.0,
                    average_damage: 45000.0,
                    damage_shares: DamageShares { phys: 1.0, ..Default::default() },
                    ..Default::default()
                },
                LiveSkill {
                    name: "Seismic Cry".into(),
                    socket_group_index: 2,
                    weapon_set: 0,
                    skill_types: vec!["Warcry".into(), "EmpowersOtherSkill".into(), "Area".into()],
                    ..Default::default()
                },
                LiveSkill {
                    name: "Vulnerability".into(),
                    socket_group_index: 3,
                    weapon_set: 0,
                    skill_types: vec!["Hex".into(), "AppliesCurse".into(), "Physical".into()],
                    ..Default::default()
                },
            ],
            stat_sensitivities: vec![
                StatSensitivity { key: "all_lvls".into(), label: "+1 All Skill Levels".into(), unit: "+1 Level of All Skills".into(), dps_pct: 14.5, ehp_pct: 0.0, max_hit_pct: 0.0 },
                StatSensitivity { key: "phys_dmg".into(), label: "+40% Phys Damage".into(), unit: "+40% Phys Damage".into(), dps_pct: 12.2, ehp_pct: 0.0, max_hit_pct: 0.0 },
                StatSensitivity { key: "atk_spd".into(), label: "+15% Attack Speed".into(), unit: "+15% Attack Speed".into(), dps_pct: 9.8, ehp_pct: 0.0, max_hit_pct: 0.0 },
                StatSensitivity { key: "ele_res".into(), label: "+25% Ele Res".into(), unit: "+25% Ele Res".into(), dps_pct: 0.0, ehp_pct: 19.4, max_hit_pct: 0.0 },
                StatSensitivity { key: "life".into(), label: "+100 Max Life".into(), unit: "+100 max Life".into(), dps_pct: 0.0, ehp_pct: 4.8, max_hit_pct: 4.8 },
            ],
            ..Default::default()
        };

        let live_rep = atlas.detect_build_archetype(&live_homebrew);
        assert!(
            live_rep.candidates.is_empty(),
            "Homebrew Warbringer must not match Shield Wall Warbringer in candidates, got {:?}",
            live_rep.candidates
        );
        let prim = live_rep.primary.as_ref().expect("live build primary synthesized");
        assert_eq!(prim.id, "live_build");
        assert!(prim.name.contains("Rolling Slam"));
        assert!(!prim.name.contains("Shield Wall"));

        assert!(
            live_rep.combos.iter().any(|c| c.state == ComboState::Active && c.name.contains("Seismic Cry") && c.name.contains("Rolling Slam")),
            "expected Warcry Empower combo discovered from tags, got {:?}",
            live_rep.combos
        );
        assert!(
            live_rep.combos.iter().any(|c| c.state == ComboState::Active && c.name.contains("Vulnerability") && c.mechanics.contains("100% Physical")),
            "expected Vulnerability curse match combo, got {:?}",
            live_rep.combos
        );
        assert!(
            live_rep.single_target_tips.iter().any(|t| t.title.contains("+1 All Skill Levels") && t.title.contains("+14.5%")),
            "expected live sensitivity DPS scaler tip, got {:?}",
            live_rep.single_target_tips
        );
        assert!(
            live_rep.defense_sustain_tips.iter().any(|t| t.title.contains("Lightning Resistance")),
            "expected uncapped Lightning Res tip"
        );
        assert!(
            live_rep.defense_sustain_tips.iter().any(|t| t.title.contains("+25% Ele Res")),
            "expected live defensive sensitivity scaler"
        );
    }

    #[test]
    fn shield_wall_fortifying_infernal_sunder_banner_discovered_purely_from_pob2_tags() {
        // Use an EMPTY atlas (zero JSON archetypes!) to prove 100% zero-JSON mechanic discovery!
        let empty_atlas = BuildArchetypeAtlas {
            schema_version: 1,
            patch: "1.0".into(),
            league: "Test".into(),
            snapshot_date: "2026-12-24".into(),
            total_ladder_chars: 0,
            archetypes: Vec::new(),
        };

        let input = BuildDetectionInput {
            class_name: "Warrior".into(),
            ascendancy: "Warbringer".into(),
            level: 85,
            allocated_keystones: vec!["Anvil's Weight".into()],
            weapon_set1_types: vec!["One Hand Mace".into(), "Shield".into()],
            live_skills: vec![
                LiveSkill {
                    name: "Shield Wall".into(),
                    socket_group_index: 1,
                    weapon_set: 1,
                    is_main: true,
                    include_in_full_dps: true,
                    full_dps_count: 3.0,
                    skill_types: vec!["Wall".into(), "Attack".into(), "Area".into(), "Melee".into(), "Duration".into(), "ShieldSkill".into(), "Physical".into()],
                    armour_break: 420.0,
                    dps: 120000.0,
                    average_damage: 45000.0,
                    damage_shares: DamageShares { phys: 0.80, fire: 0.20, ..Default::default() },
                    ..Default::default()
                },
                LiveSkill {
                    name: "Fortifying Cry".into(),
                    socket_group_index: 2,
                    weapon_set: 1,
                    skill_types: vec!["Warcry".into(), "EmpowersOtherSkill".into(), "Area".into(), "Physical".into()],
                    ..Default::default()
                },
                LiveSkill {
                    name: "Infernal Cry".into(),
                    socket_group_index: 3,
                    weapon_set: 1,
                    skill_types: vec!["Warcry".into(), "EmpowersOtherSkill".into(), "Area".into(), "Fire".into()],
                    ..Default::default()
                },
                LiveSkill {
                    name: "Sunder".into(),
                    socket_group_index: 4,
                    weapon_set: 1,
                    skill_types: vec!["Slam".into(), "Attack".into(), "Area".into(), "Melee".into(), "ConsumesFullyBrokenArmour".into(), "Physical".into()],
                    dps: 85000.0,
                    damage_shares: DamageShares { phys: 1.0, ..Default::default() },
                    ..Default::default()
                },
                LiveSkill {
                    name: "War Banner".into(),
                    socket_group_index: 5,
                    weapon_set: 1,
                    skill_types: vec!["Banner".into(), "Area".into(), "Duration".into(), "Buff".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let rep = empty_atlas.analyze_live_build(&input);
        assert!(
            rep.combos.iter().any(|c| c.state == ComboState::Active && c.matched_setup.contains(&"Shield Wall".to_string()) && c.matched_payoff.contains(&"Fortifying Cry".to_string())),
            "expected Wall -> Fortifying Cry / Infernal Cry shatter combo, got {:?}",
            rep.combos
        );
        assert!(
            rep.combos.iter().any(|c| c.state == ComboState::Active && c.matched_setup.contains(&"Shield Wall".to_string()) && c.matched_payoff.contains(&"Sunder".to_string()) && c.name.contains("Armour Break")),
            "expected Armour Break -> Sunder combo, got {:?}",
            rep.combos
        );
        assert!(
            rep.combos.iter().any(|c| c.state == ComboState::Active && c.matched_setup.contains(&"Fortifying Cry".to_string()) && c.matched_setup.contains(&"Infernal Cry".to_string()) && c.name.contains("Warcry Empower")),
            "expected Warcry Empower combo, got {:?}",
            rep.combos
        );
        assert!(
            rep.combos.iter().any(|c| c.state == ComboState::Active && c.matched_setup.contains(&"War Banner".to_string()) && c.name.contains("Banner")),
            "expected War Banner combo, got {:?}",
            rep.combos
        );
    }

    #[test]
    fn unlinked_cast_on_critical_comet_is_flagged_partial_and_linked_is_active() {
        let atlas = BuildArchetypeAtlas::embedded();

        // 1. Live mode: Cast on Critical in group 2, Comet in group 3 (UNLINKED!)
        let unlinked_live = BuildDetectionInput {
            class_name: "Monk".into(),
            ascendancy: "Invoker".into(),
            level: 88,
            live_skills: vec![
                LiveSkill {
                    name: "Ice Strike".into(),
                    socket_group_index: 1,
                    is_main: true,
                    skill_types: vec!["Attack".into(), "Melee".into(), "Cold".into()],
                    dps: 95000.0,
                    freeze_buildup: 45.0,
                    damage_shares: DamageShares { cold: 0.85, phys: 0.15, ..Default::default() },
                    ..Default::default()
                },
                LiveSkill {
                    name: "Cast on Critical".into(),
                    socket_group_index: 2,
                    skill_types: vec!["Meta".into(), "Triggers".into(), "Persistent".into()],
                    ..Default::default()
                },
                LiveSkill {
                    name: "Comet".into(),
                    socket_group_index: 3, // DIFFERENT socket group!
                    triggered_by: None,
                    skill_types: vec!["Spell".into(), "Area".into(), "Cold".into()],
                    dps: 40000.0,
                    damage_shares: DamageShares { cold: 1.0, ..Default::default() },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let rep_unlinked = atlas.analyze_live_build(&unlinked_live);
        let trig_unlinked = rep_unlinked
            .combos
            .iter()
            .find(|c| c.name.contains("Cast on Critical"))
            .expect("should emit trigger combo status");
        assert_eq!(
            trig_unlinked.state,
            ComboState::Partial,
            "unlinked Cast on Critical + Comet must NEVER be Active, got {trig_unlinked:?}"
        );
        assert!(
            trig_unlinked.mechanics.contains("NO linked triggered skill"),
            "mechanics should explain unlinked socket group: {}",
            trig_unlinked.mechanics
        );
        assert!(
            rep_unlinked
                .single_target_tips
                .iter()
                .any(|t| t.kind == "combo_gap" && t.title.contains("Unlinked")),
            "should emit high-severity unlinked trigger tip"
        );

        // 2. Live mode: Cast on Critical and Comet in the SAME socket group (group 2) -> Active!
        let mut linked_live = unlinked_live;
        linked_live.live_skills[2].socket_group_index = 2;
        linked_live.live_skills[2].triggered_by = Some("Cast on Critical".into());
        linked_live.live_skills[2].skill_types.push("Triggered".into());
        let rep_linked = atlas.analyze_live_build(&linked_live);
        let trig_linked = rep_linked
            .combos
            .iter()
            .find(|c| c.name.contains("Cast on Critical"))
            .expect("should emit linked trigger combo");
        assert_eq!(trig_linked.state, ComboState::Active);
        assert!(trig_linked.matched_payoff.contains(&"Comet".to_string()));

        // 3. Static atlas link-aware check: unlinked CoC (group 2) + Comet (group 3) must NOT be Active
        let unlinked_static = BuildDetectionInput {
            class_name: "Monk".into(),
            ascendancy: "Invoker".into(),
            level: 88,
            skill_groups: vec![
                EquippedSkillGroup {
                    active_skill: "Ice Strike".into(),
                    is_main: true,
                    enabled: true,
                    socket_group_index: 1,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Cast on Critical".into(),
                    enabled: true,
                    socket_group_index: 2,
                    ..Default::default()
                },
                EquippedSkillGroup {
                    active_skill: "Comet".into(),
                    enabled: true,
                    socket_group_index: 3,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let static_rep = atlas.detect_build_archetype(&unlinked_static);
        let coc_combo = static_rep
            .combos
            .iter()
            .find(|c| c.name.contains("CoC"))
            .expect("Invoker atlas has CoC combo");
        assert_eq!(
            coc_combo.state,
            ComboState::Partial,
            "static atlas must flag unlinked CoC + Comet as Partial, got {coc_combo:?}"
        );
    }

    #[test]
    fn requires_charges_without_generator_and_mismatched_curse_flag_real_gaps() {
        let atlas = BuildArchetypeAtlas::embedded();
        let input = BuildDetectionInput {
            class_name: "Monk".into(),
            ascendancy: "Invoker".into(),
            level: 82,
            live_skills: vec![
                LiveSkill {
                    name: "Flicker Strike".into(),
                    socket_group_index: 1,
                    is_main: true,
                    skill_types: vec![
                        "Attack".into(),
                        "Melee".into(),
                        "RequiresCharges".into(),
                        "SkillConsumesPowerChargesOnUse".into(),
                        "Physical".into(),
                    ],
                    dps: 140000.0,
                    damage_shares: DamageShares { phys: 1.0, ..Default::default() },
                    ..Default::default()
                },
                LiveSkill {
                    name: "Conductivity".into(),
                    socket_group_index: 2,
                    skill_types: vec!["Hex".into(), "AppliesCurse".into(), "Lightning".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let rep = atlas.analyze_live_build(&input);
        let ch_combo = rep
            .combos
            .iter()
            .find(|c| c.name.contains("Charge Loop"))
            .expect("should flag RequiresCharges gap");
        assert_eq!(ch_combo.state, ComboState::Partial);
        assert!(ch_combo.matched_setup.is_empty());
        assert!(!ch_combo.missing_setup.is_empty());
        assert!(
            rep.single_target_tips
                .iter()
                .any(|t| t.severity == "high" && t.title.contains("requires charges"))
        );

        let curse_combo = rep
            .combos
            .iter()
            .find(|c| c.name.contains("Mismatched Curse"))
            .expect("should flag Conductivity on 100% Physical build");
        assert_eq!(curse_combo.state, ComboState::Partial);
        assert!(curse_combo.mechanics.contains("Vulnerability"));
    }

    #[test]
    fn buckler_and_greentusk_weapon_matching_and_auto_sensitivity_targets_work() {
        let uniques = normalize_set(&["Greentusk".to_string()]);
        assert!(weapon_token_matches("greentusk", &["Two Hand Sword"], &uniques));
        assert!(weapon_token_matches("buckler", &["Painted Buckler"], &HashSet::new()));
        assert!(!weapon_token_matches("bow", &["Crossbow"], &HashSet::new()));
        assert!(!weapon_token_matches("staff", &["Quarterstaff"], &HashSet::new()));

        let sens = vec![
            StatSensitivity { key: "all_lvls".into(), label: "+1 All Skill Levels".into(), unit: "+1 Level of All Skills".into(), dps_pct: 16.7, ehp_pct: 0.0, max_hit_pct: 0.0 },
            StatSensitivity { key: "phys_dmg".into(), label: "+40% Phys Damage".into(), unit: "+40% Phys Damage".into(), dps_pct: 18.4, ehp_pct: 0.0, max_hit_pct: 0.0 },
            StatSensitivity { key: "atk_spd".into(), label: "+15% Attack Speed".into(), unit: "+15% Attack Speed".into(), dps_pct: 11.1, ehp_pct: 0.0, max_hit_pct: 0.0 },
            StatSensitivity { key: "ele_res".into(), label: "+25% Ele Res".into(), unit: "+25% Ele Res".into(), dps_pct: 0.0, ehp_pct: 26.1, max_hit_pct: 0.0 },
            StatSensitivity { key: "block".into(), label: "+10% Block Chance".into(), unit: "+10% Block Chance".into(), dps_pct: 0.0, ehp_pct: 15.6, max_hit_pct: 0.0 },
            StatSensitivity { key: "life".into(), label: "+100 Max Life".into(), unit: "+100 max Life".into(), dps_pct: 0.0, ehp_pct: 10.8, max_hit_pct: 10.8 },
        ];
        let mut stats = HashMap::new();
        stats.insert("FireResist".into(), 41.0);
        stats.insert("FireResistMax".into(), 75.0);

        let wep_targets = auto_target_affixes_from_sensitivities("Weapon 1", &sens, &stats, &[]);
        assert_eq!(wep_targets[0], "Physical Damage");
        assert!(wep_targets.contains(&"+Skill Levels".to_string()));
        assert!(wep_targets.contains(&"Attack Speed".to_string()));

        let boot_targets = auto_target_affixes_from_sensitivities("Boots", &sens, &stats, &[]);
        assert_eq!(boot_targets[0], "Movement Speed");
        assert!(boot_targets.contains(&"Elemental Resistances".to_string()));
        assert!(boot_targets.contains(&"Maximum Life".to_string()));
    }

    #[test]
    fn standalone_traps_and_self_enabling_ailment_supports_do_not_emit_false_warnings() {
        let atlas = BuildArchetypeAtlas::embedded();
        let input = BuildDetectionInput {
            class_name: "Ranger".into(),
            ascendancy: "Deadeye".into(),
            level: 82,
            live_skills: vec![
                LiveSkill {
                    name: "Lightning Arrow".into(),
                    socket_group_index: 1,
                    is_main: true,
                    skill_types: vec!["Attack".into(), "Projectile".into(), "Lightning".into()],
                    linked_supports: vec!["Innervate".into()],
                    shock_chance: 35.0,
                    dps: 85_000.0,
                    damage_shares: DamageShares { lightning: 0.9, phys: 0.1, ..Default::default() },
                    ..Default::default()
                },
                LiveSkill {
                    name: "Shrapnel Trap".into(),
                    socket_group_index: 2,
                    skill_types: vec!["Trap".into(), "TriggersOtherSkill".into(), "Triggers".into()],
                    dps: 12_000.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let rep = atlas.analyze_live_build(&input);
        assert!(
            !rep.combos.iter().any(|c| c.name.contains("Unlinked Meta")),
            "standalone Traps with TriggersOtherSkill must NOT trigger Unlinked Meta warning"
        );
        assert!(
            !rep.combos.iter().any(|c| c.state == ComboState::Partial && c.name.contains("Shock")),
            "1-button Lightning Arrow + Innervate inflicts Shock itself and must NOT flag Partial"
        );
    }

    #[test]
    fn r07_normalizes_summon_spectre_tamed_companion_and_guards_demand_mods() {
        assert_eq!(normalize_gem_token("Summon Spectre"), "spectre");
        assert_eq!(normalize_gem_token("Summon Spectre: Vaal Guard"), "spectre");
        assert_eq!(normalize_gem_token("Tamed Companion: Dire Wolf"), "companion");
        assert_eq!(normalize_gem_token("Tamed Companion"), "companion");

        // +Element Skills routes to spell_lvls (not all_lvls), and taken/recoup/leech/reflect
        // do NOT pollute spell_dmg; local weapon Adds X to Y Damage does NOT inflate flat_atk.
        let wand = "\
Item Class: Wands
Rarity: Rare
Storm Branch
Attuned Wand
--------
Item Level: 80
--------
+4 to Level of all Lightning Skills
10% of Fire Damage taken Recouped as Life
Leeches 5% of Cold Damage as Life
Reflects 25 Lightning Damage to Attackers
Adds 12 to 24 Fire Damage";
        let parsed = ParsedDemandItem::from_clipboard(wand);
        assert!(parsed.affixes.contains_key("spell_lvls"), "expected +Lightning Skills -> spell_lvls");
        assert!(!parsed.affixes.contains_key("all_lvls"), "+Lightning Skills must not route to universal all_lvls");
        assert!(!parsed.affixes.contains_key("spell_dmg"), "taken/recoup/leech/reflect must not inflate spell_dmg");
        assert!(!parsed.affixes.contains_key("flat_atk"), "local weapon Adds damage must not inflate flat_atk");
        assert!(parsed.affixes.contains_key("leech"), "Cold Damage leech should route to leech");
    }
}
