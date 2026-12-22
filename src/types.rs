use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CharacterInfo {
    #[serde(default)]
    pub level: i64,
    #[serde(rename = "className", default)]
    pub class_name: String,
    #[serde(rename = "ascendClassName", default)]
    pub ascend_class_name: Option<String>,
    #[serde(rename = "mainSocketGroup", default)]
    pub main_socket_group: i64,
    #[serde(rename = "lastCharacterHash", default)]
    pub last_character_hash: String,
    #[serde(rename = "lastLeague", default)]
    pub last_league: String,
    #[serde(rename = "lastRealm", default)]
    pub last_realm: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemHeader {
    pub item_class: String,
    pub rarity: String,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RawMod {
    pub line: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RankedAffix {
    pub text: String,
    /// "PRE", "SUF", "IMP", "RUNE", "ENC", "FRAC", "CRAFT"
    pub affix_type: String,
    /// PoE rarity importance tier: "unique" (S), "rare" (A), "magic" (B), "normal" (C)
    pub tier: String,
    pub priority: i32,
    pub tag: String,
    #[serde(default)]
    pub mod_tier: Option<u8>,
    #[serde(default)]
    pub roll_pct: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemProps {
    pub quality: i64,
    pub armour: f64,
    pub evasion: f64,
    pub energy_shield: f64,
    pub block_chance: f64,
    pub phys_dps: f64,
    pub ele_dps: f64,
    pub chaos_dps: f64,
    pub total_dps: f64,
    pub sockets: i64,
    pub mods: Vec<String>,
    #[serde(default)]
    pub raw_mods: Vec<RawMod>,
    #[serde(default)]
    pub corrupted: bool,
    #[serde(default)]
    pub item_level: i64,
    #[serde(default)]
    pub rune_count: i64,
    #[serde(default)]
    pub open_prefixes: Option<u8>,
    #[serde(default)]
    pub open_suffixes: Option<u8>,
    #[serde(default)]
    pub empty_sockets: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemMeta {
    pub item_name: String,
    pub base_name: String,
    pub item_type: String,
    pub rarity: String,
    pub req_level: i64,
    pub req_str: i64,
    pub req_dex: i64,
    pub req_int: i64,
    pub props: ItemProps,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillDelta {
    pub index: i64,
    pub name: String,
    pub is_main: bool,
    pub include_in_full_dps: bool,
    pub base_dps: f64,
    pub new_dps: f64,
    pub dps_delta: f64,
    pub dps_pct: f64,
    pub base_avg_hit: f64,
    pub new_avg_hit: f64,
    pub base_ignite_dps: f64,
    pub new_ignite_dps: f64,
    pub base_bleed_dps: f64,
    pub new_bleed_dps: f64,
    pub base_poison_dps: f64,
    pub new_poison_dps: f64,
    pub base_dot_dps: f64,
    pub new_dot_dps: f64,
    pub base_speed: f64,
    pub new_speed: f64,
    pub base_hit_chance: f64,
    pub new_hit_chance: f64,
    pub base_crit_chance: f64,
    pub new_crit_chance: f64,
    pub base_crit_multi: f64,
    pub new_crit_multi: f64,
    pub base_mana_cost: f64,
    pub new_mana_cost: f64,
    pub base_aoe_mod: f64,
    pub new_aoe_mod: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatDeltas {
    // Primary & Combo Offense
    pub dps_key: String,
    pub old_dps: f64,
    pub new_dps: f64,
    pub dps_delta: f64,
    pub dps_pct: f64,
    pub rotation_old_dps: f64,
    pub rotation_new_dps: f64,
    pub rotation_dps_delta: f64,
    pub rotation_dps_pct: f64,
    pub old_avg_hit: f64,
    pub new_avg_hit: f64,
    pub old_dot_dps: f64,
    pub new_dot_dps: f64,
    pub old_hit_chance: f64,
    pub new_hit_chance: f64,
    pub old_speed: f64,
    pub new_speed: f64,
    pub old_action_speed: f64,
    pub new_action_speed: f64,
    pub old_crit: f64,
    pub new_crit: f64,
    pub old_crit_multi: f64,
    pub new_crit_multi: f64,
    pub old_aoe_mod: f64,
    pub new_aoe_mod: f64,
    pub old_armour_break: f64,
    pub new_armour_break: f64,
    pub old_stun_buildup: f64,
    pub new_stun_buildup: f64,
    pub old_mana_cost: f64,
    pub new_mana_cost: f64,

    // EHP & All 5 Max Hits
    pub old_ehp: f64,
    pub new_ehp: f64,
    pub ehp: f64,
    pub ehp_pct: f64,
    pub old_phys_max: f64,
    pub new_phys_max: f64,
    pub old_fire_max: f64,
    pub new_fire_max: f64,
    pub old_cold_max: f64,
    pub new_cold_max: f64,
    pub old_light_max: f64,
    pub new_light_max: f64,
    pub old_ele_max: f64,
    pub new_ele_max: f64,
    pub old_chaos_max: f64,
    pub new_chaos_max: f64,
    pub old_worst_max_hit: f64,
    pub new_worst_max_hit: f64,

    // Pools & Resources (including PoE 2 Spirit)
    pub old_life: f64,
    pub new_life: f64,
    pub life: f64,
    pub old_es: f64,
    pub new_es: f64,
    pub es: f64,
    pub old_mana: f64,
    pub new_mana: f64,
    pub mana: f64,
    pub old_spirit: f64,
    pub new_spirit: f64,
    pub spirit: f64,
    pub old_spirit_unreserved: f64,
    pub new_spirit_unreserved: f64,

    // Mitigation (including PoE 2 Armour-vs-Ele & Deflection)
    pub old_armour: f64,
    pub new_armour: f64,
    pub armour: f64,
    pub old_pdr: f64,
    pub new_pdr: f64,
    pub old_ele_armour: f64,
    pub new_ele_armour: f64,
    pub old_evasion: f64,
    pub new_evasion: f64,
    pub evasion: f64,
    pub old_evade_chance: f64,
    pub new_evade_chance: f64,
    pub old_deflect_chance: f64,
    pub new_deflect_chance: f64,
    pub old_block: f64,
    pub new_block: f64,
    pub block: f64,
    pub old_spell_block: f64,
    pub new_spell_block: f64,

    // Sustain & Recovery
    pub old_life_regen: f64,
    pub new_life_regen: f64,
    pub old_life_leech: f64,
    pub new_life_leech: f64,
    pub old_life_on_hit: f64,
    pub new_life_on_hit: f64,
    pub old_life_on_block: f64,
    pub new_life_on_block: f64,
    pub old_life_recoup: f64,
    pub new_life_recoup: f64,
    pub old_es_regen: f64,
    pub new_es_regen: f64,
    pub old_es_recharge: f64,
    pub new_es_recharge: f64,
    pub old_mana_regen: f64,
    pub new_mana_regen: f64,
    pub old_mana_leech: f64,
    pub new_mana_leech: f64,

    // Resistances + Overcaps
    pub old_fire_res: f64,
    pub new_fire_res: f64,
    pub fire_res: f64,
    pub new_fire_overcap: f64,
    pub old_cold_res: f64,
    pub new_cold_res: f64,
    pub cold_res: f64,
    pub new_cold_overcap: f64,
    pub old_light_res: f64,
    pub new_light_res: f64,
    pub light_res: f64,
    pub new_light_overcap: f64,
    pub old_chaos_res: f64,
    pub new_chaos_res: f64,
    pub chaos_res: f64,
    pub new_chaos_overcap: f64,

    // Thresholds & Avoidance
    pub old_stun_thresh: f64,
    pub new_stun_thresh: f64,
    pub old_ailment_thresh: f64,
    pub new_ailment_thresh: f64,
    pub old_crit_dr: f64,
    pub new_crit_dr: f64,

    // Utility & Attributes + Global Build Reqs
    pub old_ms_pct: f64,
    pub new_ms_pct: f64,
    pub move_speed_pct: f64,
    pub old_light_radius_pct: f64,
    pub new_light_radius_pct: f64,
    pub light_radius_pct: f64,
    pub old_rarity_pct: f64,
    pub new_rarity_pct: f64,
    pub old_presence_m: f64,
    pub new_presence_m: f64,

    pub old_str: f64,
    pub new_str: f64,
    pub str_delta: f64,
    pub old_dex: f64,
    pub new_dex: f64,
    pub dex_delta: f64,
    pub old_int: f64,
    pub new_int: f64,
    pub int_delta: f64,
    pub build_req_str: f64,
    pub build_req_dex: f64,
    pub build_req_int: f64,

    // Dynamic resistance caps & infinite-stat flags
    #[serde(default)]
    pub fire_res_max_old: f64,
    #[serde(default)]
    pub cold_res_max_old: f64,
    #[serde(default)]
    pub light_res_max_old: f64,
    #[serde(default)]
    pub chaos_res_max_old: f64,
    #[serde(default)]
    pub fire_res_max_new: f64,
    #[serde(default)]
    pub cold_res_max_new: f64,
    #[serde(default)]
    pub light_res_max_new: f64,
    #[serde(default)]
    pub chaos_res_max_new: f64,
    #[serde(default)]
    pub old_ehp_inf: bool,
    #[serde(default)]
    pub new_ehp_inf: bool,
    #[serde(default)]
    pub old_chaos_max_hit_inf: bool,
    #[serde(default)]
    pub new_chaos_max_hit_inf: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuideItemMatch {
    pub guide_name: String,
    pub stage_name: String,
    pub slot_priorities: Vec<String>,
    pub matched_affixes: Vec<String>,
    pub missing_affixes: Vec<String>,
    pub match_pct: i64,
    pub summary: String,
}

pub type GuideMatch = GuideItemMatch;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuidePassiveNode {
    pub id: i64,
    pub name: String,
    pub node_type: String,
    pub stats: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuideSkillCheck {
    pub name: String,
    pub is_support: bool,
    pub equipped: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuideSkillGroupCheck {
    pub active_name: String,
    pub active_equipped: bool,
    pub supports: Vec<GuideSkillCheck>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuideProgress {
    pub guide_title: String,
    pub provider: String,
    pub source_url: String,
    pub stage_names: Vec<String>,
    pub active_stage_index: usize,
    pub active_stage_name: String,
    pub allocated_in_stage: usize,
    pub total_in_stage: usize,
    pub next_nodes: Vec<GuidePassiveNode>,
    pub skill_groups: Vec<GuideSkillGroupCheck>,
    pub slot_target_affixes: HashMap<String, Vec<String>>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PotentialSummary {
    pub label: String,
    pub dps_pct: f64,
    pub ehp_pct: f64,
    pub armour_new: f64,
    pub phys_dps_new: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaystoneModRisk {
    pub text: String,
    pub severity: String, // "brick" | "warn" | "safe"
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaystoneReport {
    pub name: String,
    pub tier: i64,
    pub area_level: i64,
    pub item_rarity_pct: i64,
    pub pack_size_pct: i64,
    pub waystone_drop_pct: i64,
    pub decision: String, // "good" | "analyze" | "unusable"
    pub verdict: String,  // "SAFE TO RUN" | "CAUTION" | "BRICK / REROLL"
    pub summary: String,
    pub mods: Vec<WaystoneModRisk>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlotEvaluation {
    pub slot: String,
    pub equipped_name: String,
    pub score: f64,
    pub verdict: String,
    pub badge: String,
    /// 0.5-second loot decision tier: "good" | "analyze" | "bad" | "unusable"
    #[serde(default)]
    pub decision: String,
    /// Hard blockers ("!" prefix = can't equip / incompatible) and soft cautions
    /// (cap drops, spirit overflow, attribute shortfalls, move-speed loss).
    #[serde(default)]
    pub blockers: Vec<String>,
    pub deltas: StatDeltas,
    pub skills: Vec<SkillDelta>,
    pub advice: Vec<String>,
    pub guide_match: Option<GuideItemMatch>,
    #[serde(default)]
    pub ranked_affixes: Vec<RankedAffix>,
    pub new_stats: HashMap<String, f64>,
    #[serde(default)]
    pub unequips_offhand: Option<String>,
    #[serde(default)]
    pub potential: Option<PotentialSummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncInfo {
    pub character_name: String,
    pub last_sync_epoch: u64,
    pub last_sync_status: String,
    pub auto_sync_enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComparisonResult {
    pub ok: bool,
    pub error: Option<String>,
    pub timestamp: f64,
    pub elapsed_ms: f64,
    pub reloaded_build: bool,
    pub build_file: String,
    pub build_name: String,
    pub profile_name: String,
    pub preset_name: String,
    pub pinned_stats: Vec<String>,
    pub character: CharacterInfo,
    pub item_header: ItemHeader,
    pub item_meta: ItemMeta,
    pub candidate_raw: String,
    pub best_slot_index: usize,
    pub slots: Vec<SlotEvaluation>,
    pub base_stats: HashMap<String, f64>,
    pub guide_progress: Option<GuideProgress>,
    pub sync_info: SyncInfo,
    #[serde(default)]
    pub waystone: Option<WaystoneReport>,
}
