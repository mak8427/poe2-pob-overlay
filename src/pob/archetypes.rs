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
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    // 1. Auto-Detect Build Archetype, Active/Missing Combos & AoE/Boss Tips
    // -------------------------------------------------------------------------

    pub fn detect_build_archetype(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        let index = self.embedded_index();
        let active_skills = collect_enabled_skills(&input.skill_groups);
        let main_skills = collect_main_skills(&input.skill_groups);
        let supports = collect_enabled_supports(&input.skill_groups);
        let uniques = normalize_set(&input.equipped_uniques);
        let keystones = normalize_set(&input.allocated_keystones);
        let defense_layers = infer_defense_layers(&input.base_stats, &keystones);
        let mut detected_def_bits = 0u8;
        for d in &defense_layers {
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

            // G. Weapon type hint (up to 4 pts) — exact case-insensitive match so
            // "crossbow" never matches "bow" and "quarterstaff" never matches "staff".
            if !weapon_types_all.is_empty() {
                let wants_wep = if let Some(ie) = idx_entry {
                    ie.weapon_types_low
                        .iter()
                        .any(|wl| weapon_types_all.iter().any(|ew| ew.eq_ignore_ascii_case(wl)))
                } else if let Some(ref wsr) = arch.weapon_sets {
                    wsr.set1_weapons
                        .iter()
                        .chain(wsr.set2_weapons.iter())
                        .any(|w| {
                            let wt = w.trim();
                            !wt.is_empty()
                                && weapon_types_all.iter().any(|ew| ew.eq_ignore_ascii_case(wt))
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
        let top_arch = top_idx.map(|i| &self.archetypes[i]);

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
        let primary = candidates.first().cloned();

        let mut combos = Vec::new();
        let mut aoe_clear_tips = Vec::new();
        let mut single_target_tips = Vec::new();
        let mut defense_sustain_tips = Vec::new();
        let mut weapon_set_audit = None;

        if let (Some(arch), Some(t_idx)) = (top_arch, top_idx) {
            let ie = index.map(|ix| &ix.entries[t_idx]);
            let has_token = |norm: &str| {
                norm_token_present_in_set(norm, &active_skills)
                    || norm_token_present_in_set(norm, &supports)
                    || norm_token_present_in_set(norm, &uniques)
                    || norm_token_present_in_set(norm, &keystones)
            };

            // 1. Evaluate every combo chain for active/partial/missing pieces
            for (ci, chain) in arch.combo_chains.iter().enumerate() {
                let mut matched_setup = Vec::new();
                let mut missing_setup = Vec::new();
                for (ti, tok) in chain.trigger_or_setup.iter().enumerate() {
                    let present = if let Some(ie) = ie {
                        has_token(&ie.combo_setup_norm[ci][ti])
                    } else {
                        let norm = normalize_gem_token(tok);
                        has_token(&norm)
                    };
                    if present {
                        matched_setup.push(tok.clone());
                    } else {
                        missing_setup.push(tok.clone());
                    }
                }
                let mut matched_payoff = Vec::new();
                let mut missing_payoff = Vec::new();
                for (ti, tok) in chain.payoff.iter().enumerate() {
                    let present = if let Some(ie) = ie {
                        has_token(&ie.combo_payoff_norm[ci][ti])
                    } else {
                        let norm = normalize_gem_token(tok);
                        has_token(&norm)
                    };
                    if present {
                        matched_payoff.push(tok.clone());
                    } else {
                        missing_payoff.push(tok.clone());
                    }
                }

                let has_setup = !matched_setup.is_empty() || chain.trigger_or_setup.is_empty();
                let has_payoff = !matched_payoff.is_empty() || chain.payoff.is_empty();
                let state = if has_setup && has_payoff {
                    ComboState::Active
                } else if has_setup || has_payoff {
                    ComboState::Partial
                } else {
                    ComboState::Missing
                };

                // Emit targeted gap tip into the exact axis!
                if state != ComboState::Active {
                    let mut missing_all: Vec<&str> = Vec::new();
                    if !has_setup {
                        missing_all.extend(missing_setup.iter().map(String::as_str));
                    }
                    if !has_payoff {
                        missing_all.extend(missing_payoff.iter().map(String::as_str));
                    }
                    if !missing_all.is_empty() {
                        let severity = if state == ComboState::Partial {
                            "high"
                        } else {
                            "medium"
                        };
                        let tip = OptimizationTip {
                            kind: "combo_gap".to_string(),
                            severity: severity.to_string(),
                            title: format!("Missing {} combo piece: {}", chain.name, missing_all.join(" + ")),
                            detail: chain.mechanics.clone(),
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
                    name: chain.name.clone(),
                    role: chain.role.clone(),
                    state,
                    matched_setup,
                    missing_setup,
                    matched_payoff,
                    missing_payoff,
                    mechanics: chain.mechanics.clone(),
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
                let tip = if !swap_configured {
                    let msg = format!(
                        "Configure Weapon Set 2 ({}) — {}",
                        wsr.set2_weapons.join("/"),
                        wsr.swap_mechanic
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
                    swap_mechanic: wsr.swap_mechanic.clone(),
                    swap_configured,
                    tip,
                });
            }

            // 3. Emit AoE / Clear scaling priorities
            for pr in &arch.aoe_clear_priorities {
                aoe_clear_tips.push(OptimizationTip {
                    kind: "scaling".to_string(),
                    severity: "info".to_string(),
                    title: format!("Clear Priority: {}", human_affix_label(pr.key())),
                    detail: pr.reason().to_string(),
                });
            }

            // 4. Emit Single-Target / Bossing scaling priorities
            for pr in &arch.single_target_priorities {
                single_target_tips.push(OptimizationTip {
                    kind: "scaling".to_string(),
                    severity: "info".to_string(),
                    title: format!("Boss Priority: {}", human_affix_label(pr.key())),
                    detail: pr.reason().to_string(),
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
        }
    }

    /// Explains whether a hovered upgrade moves Clear/AoE, Single-Target Bossing, Combo-Enabler,
    /// or Defense/EHP relative to the player's detected archetype.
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

        if let Some(arch) = report.primary.as_ref().and_then(|p| self.get(&p.id)) {
            for pr in &arch.aoe_clear_priorities {
                if let Some(&v) = item.affixes.get(pr.key())
                    && v >= 0.35
                {
                    matched_clear.push(human_affix_label(pr.key()).to_string());
                    clear_score += v * 2.0;
                }
            }
            for pr in &arch.single_target_priorities {
                if let Some(&v) = item.affixes.get(pr.key())
                    && v >= 0.35
                {
                    matched_boss.push(human_affix_label(pr.key()).to_string());
                    boss_score += v * 2.0;
                }
            }
            for dl in &arch.defense_layer {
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
                "Scales Mapping Clear ({})",
                if matched_clear.is_empty() {
                    "MS/AoE/Clear speed".to_string()
                } else {
                    matched_clear.join(", ")
                }
            ),
            "Boss / Single-Target" => format!(
                "Scales Single-Target Boss DPS ({})",
                if matched_boss.is_empty() {
                    "direct DPS scaling".to_string()
                } else {
                    matched_boss.join(", ")
                }
            ),
            "Defense / EHP" => "Strengthens Defense / Max-Hit / Sustain".to_string(),
            _ => "Balanced upgrade across Clear, Bossing & Defense".to_string(),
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
                    || m.contains("lightning spell")
                    || m.contains("cold spell")
                    || m.contains("fire spell")
                    || m.contains("chaos spell")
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
                } else {
                    flat_atk += avg.max(val);
                }
            } else if m.contains("spell damage")
                || m.contains("lightning damage")
                || m.contains("cold damage")
                || m.contains("fire damage")
                || m.contains("chaos damage")
                || m.contains("elemental damage")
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
/// - strips dynamic PoB placeholders like `": {0}"` (e.g., `"Spectre: {0}"` -> `"spectre"`, `"Companion: {0}"` -> `"companion"`).
fn normalize_gem_token(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some((prefix, _)) = s.split_once(": {0}") {
        s = prefix.trim().to_string();
    } else if let Some((prefix, _)) = s.split_once(':')
        && (prefix.trim() == "spectre" || prefix.trim() == "companion")
    {
        s = prefix.trim().to_string();
    }
    for suf in [" support", " iv", " iii", " ii", " i"] {
        if let Some(stripped) = s.strip_suffix(suf) {
            s = stripped.trim().to_string();
        }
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
                detail: "Endgame T12+ rituals & delirium spike Chaos damage — target 35%+.".to_string(),
            });
        }
        if let Some(&unres) = s.get("SpiritUnreserved") {
            if unres < 0.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "high".to_string(),
                    title: format!("Spirit overflow ({unres:.0})"),
                    detail: "A persistent buff/herald/trigger is disabled — add Spirit on Body/Amulet/Sceptre.".to_string(),
                });
            } else if unres >= 40.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!("{unres:.0} unreserved Spirit unused"),
                    detail: "Slot a defensive reservation (Wind Dancer, Ghost Dance, Scavenged Plating, Grim Feast) or Herald.".to_string(),
                });
            }
        }
    }

    // Archetype defense-layer alignment hint
    for expected in &arch.defense_layer {
        if !detected.is_empty() && !detected.iter().any(|d| d == expected) {
            let msg = match expected.as_str() {
                "block" => Some("Archetype relies on Block (Tower Shield/Buckler) for multi-hit survival."),
                "ci" => Some("Endgame version transitions to Chaos Inoculation (CI) + high ES."),
                "mom" => Some("Consider Mind Over Matter + high Mana Regen for double DPS/EHP scaling."),
                "armour" => Some("Stack Armour + '% of Armour applies to Elemental' to prevent boss slams."),
                "evasion" => Some("Pair Evasion with Wind Dancer / Ghost Dance for deflection mitigation."),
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
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Blood".into(),
                    supports: vec!["Magnified Area I".into()],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
            ],
            equipped_uniques: vec!["Headhunter".into()],
            allocated_keystones: vec!["Giant's Blood".into()],
            weapon_set1_types: vec!["Two Hand Sword".into()],
            weapon_set2_types: vec![], // Missing Set 2 Greentusk + Engage!
            base_stats: stats,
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
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Plague".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Archon of Chayula".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Toxic Growth".into(),
                    supports: vec!["Swift Affliction II".into()],
                    enabled: true,
                    weapon_set: Some(2),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Despair".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(2),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Ghost Dance".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
            ],
            equipped_uniques: vec!["Voltaxic Rift".into()],
            allocated_keystones: vec!["Chaos Inoculation".into(), "Withering Disintegration".into()],
            weapon_set1_types: vec!["Bow".into()],
            weapon_set2_types: vec!["Bow".into()],
            base_stats: stats,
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
                },
                EquippedSkillGroup {
                    active_skill: "Fortifying Cry".into(),
                    supports: vec!["Brutality II".into(), "Raging Cry".into(), "Heavy Swing".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Infernal Cry".into(),
                    supports: vec!["Tireless".into(), "Raging Cry".into(), "Echoing Cry".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Sunder".into(),
                    supports: vec!["Rapid Attacks II".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Leap Slam".into(),
                    supports: vec!["Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Shield Charge".into(),
                    supports: vec!["Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "War Banner".into(),
                    supports: vec!["Daresso's Passion".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Ash".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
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
                },
                EquippedSkillGroup {
                    active_skill: "Infernal Cry".into(),
                    supports: vec!["Tireless".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Shield Charge".into(),
                    supports: vec!["Rapid Attacks I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Herald of Ash".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Shockwave Totem".into(),
                    supports: vec!["Urgent Totems I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Boneshatter".into(),
                    supports: vec!["Impact Shockwave".into(), "Magnified Area I".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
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
                },
                EquippedSkillGroup {
                    active_skill: "Spectre: Vaal Guard".into(),
                    supports: vec!["Elemental Army".into()],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Flame Wall".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Raging Spirits".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Summon Infernal Hound".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Pain Offering".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(2),
                    is_main: false,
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
                },
                EquippedSkillGroup {
                    active_skill: "Archmage".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: None,
                    is_main: false,
                },
                EquippedSkillGroup {
                    active_skill: "Orb of Storms".into(),
                    supports: vec![],
                    enabled: true,
                    weapon_set: Some(1),
                    is_main: false,
                },
            ],
            equipped_uniques: vec!["Dream Fragments".into()],
            allocated_keystones: vec!["Mind Over Matter".into(), "Eldritch Battery".into(), "Chaos Inoculation".into()],
            weapon_set1_types: vec!["Wand".into(), "Focus".into()],
            weapon_set2_types: vec![],
            base_stats: sw_stats,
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
}
