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
    #[serde(default)]
    pub in_rotation: bool,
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuidePassiveNode {
    pub id: i64,
    pub name: String,
    pub node_type: String,
    pub stats: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideSkillCheck {
    pub name: String,
    pub is_support: bool,
    pub equipped: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideSkillGroupCheck {
    pub active_name: String,
    pub active_equipped: bool,
    pub supports: Vec<GuideSkillCheck>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
#[serde(default)]
pub struct EncounterBench {
    pub char_level: i64,
    pub map_level: i64,
    pub boss_level: i64,
    pub pinnacle_level: i64,
    pub map_mob_hp: f64,
    pub map_hit_dmg: f64,
    pub map_mob_armour: f64,
    pub boss_slam_dmg: f64,
    pub pinnacle_slam_dmg: f64,
    pub boss_armour: f64,
    pub boss_poise_thresh: f64,
    pub map_ailment_thresh: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SlotLeverage {
    pub dps_share: f64,
    pub ehp_share: f64,
    pub max_hit_share: f64,
    pub sustain_share: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AxisGrade {
    pub score: f64,
    pub grade: String,
    pub symbol: String,
    pub summary: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpgradeTierReport {
    /// "U4" | "U3" | "U2" | "U1" | "SIDE" | "D1" | "D2" | "D3" | "BLOCKED"
    pub tier_code: String,
    /// Headline badge, e.g. "★ MASSIVE UPGRADE", "▲▲ MAJOR UPGRADE", "🔒 MAJOR · Req Lv 26", "✕ UNUSABLE"
    pub label: String,
    /// Populated when Q20 + Iron Runes promotes the item up at least 1 tier, e.g. "→ MAJOR w/ Q20+Runes"
    pub potential_tier_label: Option<String>,
    pub net_score: f64,
    pub mapping: AxisGrade,
    pub bossing: AxisGrade,
    pub tankiness: AxisGrade,
    pub archetype: String,
    pub weakest_vector: String,
    pub slot_leverage_pct: f64,
    pub mana_warning: bool,
    pub tradeoff_note: Option<String>,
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
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub slot_base_stats: HashMap<String, f64>,
    #[serde(default)]
    pub unequips_offhand: Option<String>,
    #[serde(default)]
    pub potential: Option<PotentialSummary>,
    #[serde(default)]
    pub tier_report: Option<UpgradeTierReport>,
    #[serde(default)]
    pub upgrade_focus: Option<crate::pob::archetypes::UpgradeAxisFocus>,
    #[serde(default)]
    pub simulated_socket: bool,
    /// When comparing an un-anointed Amulet drop against an equipped Amulet that has
    /// `Allocates <Notable>`, PoB carries over that notable so raw Amulet drops aren't
    /// falsely penalized.
    #[serde(default)]
    pub copied_anoint: Option<String>,
    /// Pre-buy / pre-equip attribute, Spirit, resist, and disabled-skill breakage audit
    /// with cheapest live-priced Rune / Soul Core / passive recovery options.
    #[serde(default)]
    pub breakage: Option<BuildBreakageReport>,
}

/// Single breakage caused by equipping/buying an item (attribute shortage, resist uncap,
/// Spirit deficit, or disabled active skill).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BreakageIssue {
    /// "attr" | "resist" | "spirit" | "skill"
    pub kind: String,
    /// "hard" | "soft"
    pub severity: String,
    pub label: String,
    pub detail: String,
}

/// Concrete live-priced recovery option (Rune / Soul Core swap or passive travel nodes).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutoFixOption {
    pub label: String,
    pub estimated_ex: f64,
    pub solves_all: bool,
    pub detail: String,
}

/// Aggregated pre-equip / pre-buy breakage report for both the in-game HUD and Firefox Trade2 cards.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildBreakageReport {
    pub has_hard_break: bool,
    pub summary: String,
    #[serde(default)]
    pub issues: Vec<BreakageIssue>,
    #[serde(default)]
    pub fixes: Vec<AutoFixOption>,
}

/// Anti-snipe Ange / Merchant Tab listing guidance and cross-build meta sleeper alerts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AngeSafetyInfo {
    pub safe_floor_ex: f64,
    pub patient_list_ex: f64,
    pub is_meta_sleeper: bool,
    #[serde(default)]
    pub sleeper_reasons: Vec<String>,
    #[serde(default)]
    pub fixer_callout: Option<String>,
}

/// First-principles market-clearing & sellability metrics derived from surviving Trade2 listing
/// ages (Renewal Theory), competing stat dominance (McFadden discrete choice), queue depth, and
/// posted-price sale-hazard elasticity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SellabilityInfo {
    /// Median survival age (hours, uncapped) of active-front listings (`p <= patient_ex * 1.05`),
    /// preferring binding Instant Buyouts when >= 3 exist.
    pub front_median_age_hours: f64,
    /// Number of active-front comps evaluated.
    pub front_count: usize,
    /// Number of active-front comps strictly stronger than the target at the same or lower price.
    pub dominating_front_count: usize,
    /// Share of active-front comps strictly stronger than the target (`0.0..=1.0`).
    pub dominating_share: f64,
    /// McFadden discrete-choice selection weight of target vs active-front comps (`1.0` = par).
    pub choice_weight: f64,
    /// Implied expected wait time (hours) to clear at `fair_ex`.
    pub expected_sell_hours: f64,
    /// Implied probability of selling within 24 hours at `fair_ex` (`0.0..=1.0`).
    pub sell_prob_24h: f64,
    /// Implied fast-clear ("steal") price in Exalted Orbs that brings expected sell time down
    /// to ~12h (`P_24 ~ 86%`) via continuous posted-price hazard elasticity.
    pub clear_price_ex: f64,
    /// True when the continuous implied clearing price falls below PoE 2's practical ~1 Ex gear
    /// trade friction while 24h sell odds are tiny (`< 15%`), leaving no viable undercut.
    pub below_trade_friction: bool,
}

/// Single diagnostic finding from the live PoB 2 Build Doctor survivability & campaign audit.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DoctorFinding {
    /// "critical" | "warn" | "good"
    pub severity: String,
    /// "defense" | "resists" | "stun_freeze" | "spirit" | "campaign" | "sockets"
    pub category: String,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub cheapest_fix: Option<String>,
    #[serde(default)]
    pub fix_cost_ex: Option<f64>,
}

/// Ranked upgrade lever across gear slots, amulet anoints, gems, runes, and jewels.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpgradeRoiItem {
    pub rank: usize,
    /// "slot" | "anoint" | "gem" | "rune" | "jewel"
    pub category: String,
    pub title: String,
    pub impact_label: String,
    pub est_cost_ex: f64,
    pub roi_score: f64,
    pub detail: String,
    #[serde(default)]
    pub trade_url: Option<String>,
}

/// Live-priced Liquid Emotion Amulet Instill candidate.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnointOption {
    pub notable: String,
    pub recipe: Vec<String>,
    pub cost_ex: f64,
    pub stats_summary: String,
    pub already_allocated: bool,
    pub note: String,
}

/// Pre-built PoB Weighted-Sum Trade2 shopping URL for a character slot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlotTradeLink {
    pub slot: String,
    pub label: String,
    pub trade_url: String,
    pub top_weights_summary: String,
    pub budget_ex: f64,
}

/// Complete live Build Doctor + Upgrade ROI + Weighted-Sum Trade2 Shopping report for `Guide ⤢`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildDoctorReport {
    pub character_summary: String,
    pub league: String,
    pub divine_ex_rate: f64,
    #[serde(default)]
    pub findings: Vec<DoctorFinding>,
    #[serde(default)]
    pub upgrade_roi: Vec<UpgradeRoiItem>,
    #[serde(default)]
    pub anoint_options: Vec<AnointOption>,
    #[serde(default)]
    pub weighted_trade_links: Vec<SlotTradeLink>,
}

/// Exact Leave-One-Mod-Out PoB impact of removing a single explicit modifier from an item.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModRemovalDelta {
    pub mod_index: usize,
    pub mod_line: String,
    pub dps_delta_pct: f64,
    pub ehp_delta_pct: f64,
    pub max_hit_delta: f64,
    #[serde(default)]
    pub res_uncapped: Vec<String>,
}

/// Reforging Bench 3-to-1 currency/emotion/essence/rune upgrade EV calculated from cached economy rates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReforgeEvInfo {
    pub input_name: String,
    pub output_name: String,
    pub input_ex: f64,
    pub output_ex: f64,
    pub profit_ex: f64,
    pub roi_pct: f64,
    pub profitable: bool,
}

/// Instant White/Magic/Rare base & iLvl breakpoint crafting assessment shown on Summary/Craft.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BaseCraftHint {
    pub badge: String,
    pub headline: String,
    pub ilvl: i64,
    pub worth_crafting: bool,
    #[serde(default)]
    pub unlocked_highlights: Vec<String>,
    #[serde(default)]
    pub missed_breakpoints: Vec<String>,
    #[serde(default)]
    pub drop_tier_note: Option<String>,
    /// Open prefix slots parsed from the item (0 for Normal/unidentified/full).
    #[serde(default)]
    pub open_prefixes: u8,
    /// Open suffix slots parsed from the item (0 for Normal/unidentified/full).
    #[serde(default)]
    pub open_suffixes: u8,
    /// True when the item is modifiable (Normal/Magic/Rare and not Corrupted/Mirrored/Sanctified).
    #[serde(default)]
    pub is_craftable: bool,
    /// Parsed rarity name (`"Normal"`, `"Magic"`, `"Rare"`, `"Unique"`, etc.).
    #[serde(default)]
    pub rarity: String,
}

/// Verified / high-confidence market-profit craft signal surfaced on the Summary tab.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SummaryProfitSignal {
    pub best_move_name: String,
    pub net_profit_ex: f64,
    pub profit_prob: f64,
    pub verified: bool,
    pub summary_line: String,
    pub detail: String,
    pub div_rate: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncInfo {
    pub character_name: String,
    pub last_sync_epoch: u64,
    pub last_sync_status: String,
    pub auto_sync_enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PriceBucket {
    pub label: String,
    pub min_ex: f64,
    pub max_ex: f64,
    pub count: usize,
    pub instant_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComparableListing {
    pub price_ex: f64,
    pub price_display: String,
    pub similarity_pct: u8,
    pub is_instant: bool,
    pub is_afk: bool,
    pub age_label: String,
    pub age_hours: f64,
    pub seller_hash: String,
    pub base_type: String,
    pub summary: String,
    #[serde(default)]
    pub rejected_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PriceFilterSpec {
    pub id: String,
    pub label: String,
    pub item_value: f64,
    pub min_value: Option<f64>,
    pub enabled: bool,
    pub is_anchor: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PriceQueryOptions {
    pub same_base: bool,
    pub instant_only: bool,
    pub match_corrupted: bool,
    pub min_roll_ratio: f64,
    #[serde(default)]
    pub custom_filters: Option<Vec<PriceFilterSpec>>,
}

impl Default for PriceQueryOptions {
    fn default() -> Self {
        Self {
            same_base: false,
            instant_only: false,
            match_corrupted: false,
            min_roll_ratio: 0.85,
            custom_filters: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PriceEstimate {
    pub ok: bool,
    pub loading: bool,
    /// "poe.ninja" | "poe2scout" | "trade2-comps" | "cache"
    pub source: String,
    pub league: String,
    pub item_name: String,
    pub base_name: String,
    pub rarity: String,
    pub divine_ex_rate: f64,
    pub chaos_ex_rate: f64,
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    /// "HIGH" | "MEDIUM" | "LOW"
    pub confidence: String,
    pub confidence_pct: u8,
    pub total_matches: u64,
    pub comp_count: usize,
    pub instant_count: usize,
    pub in_person_count: usize,
    pub filtered_outliers: usize,
    #[serde(default)]
    pub fixer_warning: Option<String>,
    #[serde(default)]
    pub trend_7d_pct: Option<f64>,
    #[serde(default)]
    pub stack_size: Option<u64>,
    #[serde(default)]
    pub trade_url: Option<String>,
    #[serde(default)]
    pub relaxation_note: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub histogram: Vec<PriceBucket>,
    #[serde(default)]
    pub comps: Vec<ComparableListing>,
    #[serde(default)]
    pub active_filters: Vec<PriceFilterSpec>,
    #[serde(default)]
    pub options: PriceQueryOptions,
    #[serde(default)]
    pub reforge_ev: Option<ReforgeEvInfo>,
    #[serde(default)]
    pub ange_safety: Option<AngeSafetyInfo>,
    #[serde(default)]
    pub sellability: Option<SellabilityInfo>,
}

impl PriceEstimate {
    /// True when this estimate came from real live market data (`trade2-comps`, `cache`,
    /// `poe.ninja`, `poe2scout`) rather than the offline `POE2M4` fallback (`"offline-model"`).
    pub fn is_live_market_price(&self) -> bool {
        self.ok
            && !self.loading
            && self.fair_ex.is_finite()
            && self.fair_ex > 0.0
            && self.source != "offline-model"
            && self.source != "v3-offline"
    }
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
    #[serde(default)]
    pub price: Option<PriceEstimate>,
    #[serde(default)]
    pub price_only: bool,
    /// Dynamic wealth-calibrated SELL! threshold (in Exalted Orbs) for the active character.
    #[serde(default)]
    pub sell_threshold_ex: Option<f64>,
    /// Concise UI explanation of active wealth/strictness threshold (e.g. "Gear ~15 Ex · Balanced ≥3.2 Ex").
    #[serde(default)]
    pub sell_hint: Option<String>,
    /// Active strictness preset key ("relaxed" | "balanced" | "strict" | "uber_strict" | "custom").
    #[serde(default)]
    pub sell_strictness: Option<String>,
    #[serde(default)]
    pub archetype_report: Option<crate::pob::archetypes::BuildArchetypeReport>,
    #[serde(default)]
    pub item_demand: Option<crate::pob::archetypes::ItemDemandReport>,
    #[serde(default)]
    pub base_craft_hint: Option<BaseCraftHint>,
}

/// Clean RPC/UI DTO pairing a `ComparisonResult` with an optional Precursor Tablet /
/// Sekhema Relic scan report (`#[serde(flatten)]` keeps JSON shape flat with `"tablet_relic"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComparisonEnvelope {
    #[serde(flatten)]
    pub result: ComparisonResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tablet_relic: Option<crate::maps::TabletRelicReport>,
}
