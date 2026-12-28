use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

macro_rules! impl_display_from_as_str {
    ($($ty:ty),* $(,)?) => {
        $(
            impl fmt::Display for $ty {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str(self.as_str())
                }
            }
        )*
    };
}

/// Modifier source kind attached to `RawMod.kind` (wire values match `lua/pob_bridge.lua`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModKind {
    #[serde(alias = "IMPLICIT", alias = "Implicit")]
    Implicit,
    #[serde(alias = "ENCHANT", alias = "Enchant")]
    Enchant,
    #[serde(alias = "RUNE", alias = "Rune")]
    Rune,
    #[serde(alias = "FRACTURED", alias = "Fractured")]
    Fractured,
    #[serde(alias = "FORGEMARKED", alias = "Forgemarked")]
    Forgemarked,
    #[serde(alias = "CRAFTED", alias = "Crafted")]
    Crafted,
    #[default]
    #[serde(other)]
    Explicit,
}

impl ModKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Implicit => "implicit",
            Self::Enchant => "enchant",
            Self::Rune => "rune",
            Self::Explicit => "explicit",
            Self::Fractured => "fractured",
            Self::Forgemarked => "forgemarked",
            Self::Crafted => "crafted",
        }
    }

    pub fn from_wire_str(s: &str) -> Self {
        let t = s.trim();
        if t.eq_ignore_ascii_case("implicit") {
            Self::Implicit
        } else if t.eq_ignore_ascii_case("enchant") {
            Self::Enchant
        } else if t.eq_ignore_ascii_case("rune") {
            Self::Rune
        } else if t.eq_ignore_ascii_case("fractured") {
            Self::Fractured
        } else if t.eq_ignore_ascii_case("forgemarked") {
            Self::Forgemarked
        } else if t.eq_ignore_ascii_case("crafted") {
            Self::Crafted
        } else {
            Self::Explicit
        }
    }
}

/// Classified affix slot/source badge for `RankedAffix.affix_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AffixType {
    #[serde(rename = "PRE")]
    Prefix,
    #[serde(rename = "SUF")]
    Suffix,
    #[serde(rename = "IMP")]
    Implicit,
    #[serde(rename = "RUNE")]
    Rune,
    #[serde(rename = "ENC")]
    Enchant,
    #[serde(rename = "FRAC")]
    Fractured,
    #[serde(rename = "CRAFT")]
    Crafted,
    #[default]
    #[serde(rename = "MOD", other)]
    Mod,
}

impl AffixType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prefix => "PRE",
            Self::Suffix => "SUF",
            Self::Implicit => "IMP",
            Self::Rune => "RUNE",
            Self::Enchant => "ENC",
            Self::Fractured => "FRAC",
            Self::Crafted => "CRAFT",
            Self::Mod => "MOD",
        }
    }

    pub const fn sort_order(self) -> u8 {
        match self {
            Self::Prefix => 0,
            Self::Suffix => 1,
            Self::Fractured => 2,
            Self::Crafted => 3,
            Self::Implicit => 4,
            Self::Rune => 5,
            Self::Enchant => 6,
            Self::Mod => 7,
        }
    }

    pub fn from_wire_str(s: &str) -> Self {
        match s.trim() {
            "PRE" => Self::Prefix,
            "SUF" => Self::Suffix,
            "IMP" => Self::Implicit,
            "RUNE" => Self::Rune,
            "ENC" => Self::Enchant,
            "FRAC" => Self::Fractured,
            "CRAFT" => Self::Crafted,
            _ => Self::Mod,
        }
    }
}

/// PoE rarity importance tier for `RankedAffix.tier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AffixTier {
    Unique,
    Rare,
    Magic,
    #[default]
    #[serde(other)]
    Normal,
}

impl AffixTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unique => "unique",
            Self::Rare => "rare",
            Self::Magic => "magic",
            Self::Normal => "normal",
        }
    }
}

/// Canonical PoE 2 item rarity (Title Case on wire, accepting Lua uppercase and lowercase aliases).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ItemRarity {
    #[serde(alias = "NORMAL", alias = "normal")]
    Normal,
    #[serde(alias = "MAGIC", alias = "magic")]
    Magic,
    #[serde(alias = "RARE", alias = "rare")]
    Rare,
    #[serde(alias = "UNIQUE", alias = "unique")]
    Unique,
    #[serde(alias = "RELIC", alias = "relic")]
    Relic,
    #[serde(alias = "CURRENCY", alias = "currency")]
    Currency,
    #[serde(alias = "GEM", alias = "gem")]
    Gem,
    #[serde(
        rename = "Divination Card",
        alias = "DIVINATION CARD",
        alias = "divination card"
    )]
    DivinationCard,
    #[default]
    #[serde(rename = "", other)]
    Unknown,
}

impl ItemRarity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Magic => "Magic",
            Self::Rare => "Rare",
            Self::Unique => "Unique",
            Self::Relic => "Relic",
            Self::Currency => "Currency",
            Self::Gem => "Gem",
            Self::DivinationCard => "Divination Card",
            Self::Unknown => "",
        }
    }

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
        } else if t.eq_ignore_ascii_case("relic") {
            Self::Relic
        } else if t.eq_ignore_ascii_case("currency") {
            Self::Currency
        } else if t.eq_ignore_ascii_case("gem") {
            Self::Gem
        } else if t.eq_ignore_ascii_case("divination card") {
            Self::DivinationCard
        } else {
            Self::Unknown
        }
    }

    pub const fn is_unique_like(self) -> bool {
        matches!(self, Self::Unique | Self::Relic)
    }

    pub const fn is_craftable(self) -> bool {
        matches!(self, Self::Normal | Self::Magic | Self::Rare)
    }
}

/// 0.5-second loot/waystone/trade decision tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SlotDecision {
    #[serde(rename = "good")]
    Good,
    #[serde(rename = "analyze")]
    Analyze,
    #[serde(rename = "bad")]
    Bad,
    #[serde(rename = "unusable")]
    Unusable,
    #[default]
    #[serde(rename = "", other)]
    Unspecified,
}

impl SlotDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Analyze => "analyze",
            Self::Bad => "bad",
            Self::Unusable => "unusable",
            Self::Unspecified => "",
        }
    }

    pub const fn is_specified(self) -> bool {
        !matches!(self, Self::Unspecified)
    }
}

/// Waystone run-safety verdict for `WaystoneReport.verdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WaystoneVerdict {
    #[serde(rename = "SAFE TO RUN")]
    SafeToRun,
    #[serde(rename = "CAUTION")]
    Caution,
    #[serde(rename = "BRICK / REROLL")]
    BrickReroll,
    #[default]
    #[serde(rename = "UNIDENTIFIED", other)]
    Unidentified,
}

impl WaystoneVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SafeToRun => "SAFE TO RUN",
            Self::Caution => "CAUTION",
            Self::BrickReroll => "BRICK / REROLL",
            Self::Unidentified => "UNIDENTIFIED",
        }
    }
}

/// Slot evaluation / ranked trade item verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SlotVerdict {
    #[serde(rename = "UPGRADE")]
    Upgrade,
    #[serde(rename = "MIXED_UP")]
    MixedUp,
    #[serde(rename = "SIDEGRADE")]
    Sidegrade,
    #[serde(rename = "MIXED_DOWN")]
    MixedDown,
    #[serde(rename = "DOWNGRADE")]
    Downgrade,
    #[serde(rename = "SAFE TO RUN")]
    SafeToRun,
    #[serde(rename = "CAUTION")]
    Caution,
    #[serde(rename = "BRICK / REROLL")]
    BrickReroll,
    #[serde(rename = "UNIDENTIFIED")]
    Unidentified,
    #[serde(rename = "PARSE ERROR")]
    ParseError,
    #[default]
    #[serde(rename = "", other)]
    Unspecified,
}

impl SlotVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upgrade => "UPGRADE",
            Self::MixedUp => "MIXED_UP",
            Self::Sidegrade => "SIDEGRADE",
            Self::MixedDown => "MIXED_DOWN",
            Self::Downgrade => "DOWNGRADE",
            Self::SafeToRun => "SAFE TO RUN",
            Self::Caution => "CAUTION",
            Self::BrickReroll => "BRICK / REROLL",
            Self::Unidentified => "UNIDENTIFIED",
            Self::ParseError => "PARSE ERROR",
            Self::Unspecified => "",
        }
    }
}

impl From<WaystoneVerdict> for SlotVerdict {
    fn from(v: WaystoneVerdict) -> Self {
        match v {
            WaystoneVerdict::SafeToRun => Self::SafeToRun,
            WaystoneVerdict::Caution => Self::Caution,
            WaystoneVerdict::BrickReroll => Self::BrickReroll,
            WaystoneVerdict::Unidentified => Self::Unidentified,
        }
    }
}

/// Symmetric 8-tier upgrade ladder + hard-blocked code for `UpgradeTierReport.tier_code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum UpgradeTierCode {
    #[serde(rename = "U4")]
    U4,
    #[serde(rename = "U3")]
    U3,
    #[serde(rename = "U2")]
    U2,
    #[serde(rename = "U1")]
    U1,
    #[serde(rename = "SIDE")]
    Side,
    #[serde(rename = "D1")]
    D1,
    #[serde(rename = "D2")]
    D2,
    #[serde(rename = "D3")]
    D3,
    #[serde(rename = "BLOCKED")]
    Blocked,
    #[default]
    #[serde(rename = "", other)]
    Unspecified,
}

impl UpgradeTierCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::U4 => "U4",
            Self::U3 => "U3",
            Self::U2 => "U2",
            Self::U1 => "U1",
            Self::Side => "SIDE",
            Self::D1 => "D1",
            Self::D2 => "D2",
            Self::D3 => "D3",
            Self::Blocked => "BLOCKED",
            Self::Unspecified => "",
        }
    }

    pub const fn rank(self) -> Option<u8> {
        match self {
            Self::D3 => Some(0),
            Self::D2 => Some(1),
            Self::D1 => Some(2),
            Self::Side => Some(3),
            Self::U1 => Some(4),
            Self::U2 => Some(5),
            Self::U3 => Some(6),
            Self::U4 => Some(7),
            Self::Blocked | Self::Unspecified => None,
        }
    }

    pub const fn is_upgrade(self) -> bool {
        matches!(self, Self::U4 | Self::U3 | Self::U2 | Self::U1)
    }

    pub const fn to_decision(self) -> SlotDecision {
        match self {
            Self::U4 | Self::U3 | Self::U2 => SlotDecision::Good,
            Self::U1 | Self::Side => SlotDecision::Analyze,
            Self::D1 | Self::D2 | Self::D3 => SlotDecision::Bad,
            Self::Blocked => SlotDecision::Unusable,
            Self::Unspecified => SlotDecision::Unspecified,
        }
    }
}

/// Price estimate confidence bucket for `PriceEstimate.confidence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PriceConfidence {
    #[serde(rename = "HIGH", alias = "high", alias = "High")]
    High,
    #[serde(rename = "MEDIUM", alias = "medium", alias = "Medium")]
    Medium,
    #[serde(rename = "LOW", alias = "low", alias = "Low")]
    Low,
    #[default]
    #[serde(rename = "", other)]
    None,
}

impl PriceConfidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "HIGH",
            Self::Medium => "MEDIUM",
            Self::Low => "LOW",
            Self::None => "",
        }
    }
}

/// Origin of a `PriceEstimate` (`PriceEstimate.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PriceSource {
    #[serde(rename = "poe.ninja")]
    PoeNinja,
    #[serde(rename = "poe2scout")]
    Poe2Scout,
    #[serde(rename = "trade2-comps")]
    Trade2Comps,
    #[serde(rename = "cache")]
    Cache,
    #[serde(rename = "offline-model")]
    OfflineModel,
    #[serde(rename = "v3-offline")]
    LegacyV3Offline,
    #[default]
    #[serde(rename = "", other)]
    Unknown,
}

impl PriceSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PoeNinja => "poe.ninja",
            Self::Poe2Scout => "poe2scout",
            Self::Trade2Comps => "trade2-comps",
            Self::Cache => "cache",
            Self::OfflineModel => "offline-model",
            Self::LegacyV3Offline => "v3-offline",
            Self::Unknown => "",
        }
    }

    pub const fn is_live(self) -> bool {
        matches!(
            self,
            Self::PoeNinja | Self::Poe2Scout | Self::Trade2Comps | Self::Cache
        )
    }

    pub const fn is_offline(self) -> bool {
        matches!(self, Self::OfflineModel | Self::LegacyV3Offline)
    }
}

/// Risk level for a single waystone modifier (`WaystoneModRisk.severity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaystoneSeverity {
    #[serde(alias = "BRICK", alias = "Brick")]
    Brick,
    #[serde(alias = "WARN", alias = "Warn")]
    Warn,
    #[default]
    #[serde(other)]
    Safe,
}

impl WaystoneSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Brick => "brick",
            Self::Warn => "warn",
            Self::Safe => "safe",
        }
    }

    pub const fn sort_order(self) -> u8 {
        match self {
            Self::Brick => 0,
            Self::Warn => 1,
            Self::Safe => 2,
        }
    }
}

/// Category of a pre-equip / pre-buy breakage (`BreakageIssue.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BreakageKind {
    Resist,
    Spirit,
    Skill,
    #[default]
    #[serde(other)]
    Attr,
}

impl BreakageKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attr => "attr",
            Self::Resist => "resist",
            Self::Spirit => "spirit",
            Self::Skill => "skill",
        }
    }
}

/// Severity of a pre-equip / pre-buy breakage (`BreakageIssue.severity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BreakageSeverity {
    Hard,
    #[default]
    #[serde(other)]
    Soft,
}

impl BreakageSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hard => "hard",
            Self::Soft => "soft",
        }
    }
}

/// Severity of a Build Doctor diagnostic finding (`DoctorFinding.severity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DoctorSeverity {
    #[serde(alias = "CRITICAL", alias = "Critical")]
    Critical,
    #[serde(alias = "WARN", alias = "Warn")]
    Warn,
    #[default]
    #[serde(other)]
    Good,
}

impl DoctorSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warn => "warn",
            Self::Good => "good",
        }
    }
}

/// Domain category of a Build Doctor finding (`DoctorFinding.category`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorCategory {
    Resists,
    StunFreeze,
    Spirit,
    Campaign,
    Sockets,
    #[default]
    #[serde(other)]
    Defense,
}

impl DoctorCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Defense => "defense",
            Self::Resists => "resists",
            Self::StunFreeze => "stun_freeze",
            Self::Spirit => "spirit",
            Self::Campaign => "campaign",
            Self::Sockets => "sockets",
        }
    }
}

/// Upgrade lever category for `UpgradeRoiItem.category`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoiCategory {
    Anoint,
    Gem,
    Rune,
    Jewel,
    #[default]
    #[serde(other)]
    Slot,
}

impl RoiCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slot => "slot",
            Self::Anoint => "anoint",
            Self::Gem => "gem",
            Self::Rune => "rune",
            Self::Jewel => "jewel",
        }
    }
}

impl_display_from_as_str!(
    ModKind,
    AffixType,
    AffixTier,
    ItemRarity,
    SlotDecision,
    WaystoneVerdict,
    SlotVerdict,
    UpgradeTierCode,
    PriceConfidence,
    PriceSource,
    WaystoneSeverity,
    BreakageKind,
    BreakageSeverity,
    DoctorSeverity,
    DoctorCategory,
    RoiCategory,
);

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
    pub rarity: ItemRarity,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RawMod {
    pub line: String,
    pub kind: ModKind,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RankedAffix {
    pub text: String,
    /// `"PRE"`, `"SUF"`, `"IMP"`, `"RUNE"`, `"ENC"`, `"FRAC"`, `"CRAFT"`, `"MOD"`
    pub affix_type: AffixType,
    /// PoE rarity importance tier: `"unique"` (S), `"rare"` (A), `"magic"` (B), `"normal"` (C)
    pub tier: AffixTier,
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
    pub rarity: ItemRarity,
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
    pub severity: WaystoneSeverity, // "brick" | "warn" | "safe"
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
    pub decision: SlotDecision,   // "good" | "analyze" | "unusable"
    pub verdict: WaystoneVerdict, // "SAFE TO RUN" | "CAUTION" | "BRICK / REROLL" | "UNIDENTIFIED"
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
    pub tier_code: UpgradeTierCode,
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
    pub verdict: SlotVerdict,
    pub badge: String,
    /// 0.5-second loot decision tier: "good" | "analyze" | "bad" | "unusable"
    #[serde(default)]
    pub decision: SlotDecision,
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
    pub upgrade_focus: Option<UpgradeAxisFocus>,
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
    pub kind: BreakageKind,
    /// "hard" | "soft"
    pub severity: BreakageSeverity,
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
    pub severity: DoctorSeverity,
    /// "defense" | "resists" | "stun_freeze" | "spirit" | "campaign" | "sockets"
    pub category: DoctorCategory,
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
    pub category: RoiCategory,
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
    /// Parsed rarity (`Normal`, `Magic`, `Rare`, `Unique`, etc.).
    #[serde(default)]
    pub rarity: ItemRarity,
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
    /// "poe.ninja" | "poe2scout" | "trade2-comps" | "cache" | "offline-model" | "v3-offline"
    pub source: PriceSource,
    pub league: String,
    pub item_name: String,
    pub base_name: String,
    pub rarity: ItemRarity,
    pub divine_ex_rate: f64,
    pub chaos_ex_rate: f64,
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    /// "HIGH" | "MEDIUM" | "LOW"
    pub confidence: PriceConfidence,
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
    /// `poe.ninja`, `poe2scout`) rather than the offline `POE2M4` fallback (`"offline-model"`)
    /// or an unknown source.
    pub fn is_live_market_price(&self) -> bool {
        self.ok
            && !self.loading
            && self.fair_ex.is_finite()
            && self.fair_ex > 0.0
            && self.source.is_live()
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
    pub archetype_report: Option<BuildArchetypeReport>,
    #[serde(default)]
    pub item_demand: Option<ItemDemandReport>,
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
    pub tablet_relic: Option<TabletRelicReport>,
}

// =============================================================================
// Shared Pure Domain DTOs (Archetypes, Tablets/Relics, Profit Verification Probes)
// =============================================================================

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

/// Distinguishes Atlas Precursor Tablets from Trial of the Sekhemas Relics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabletRelicKind {
    PrecursorTablet,
    SekhemaRelic,
}

/// Endgame Atlas mechanic associated with a Precursor Tablet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabletMechanic {
    Breach,
    Delirium,
    Ritual,
    Expedition,
    Overseer,
    Precursor,
    None,
}

impl TabletMechanic {
    pub fn label(self) -> &'static str {
        match self {
            TabletMechanic::Breach => "Breach",
            TabletMechanic::Delirium => "Delirium",
            TabletMechanic::Ritual => "Ritual",
            TabletMechanic::Expedition => "Expedition",
            TabletMechanic::Overseer => "Overseer (Map Boss)",
            TabletMechanic::Precursor => "Precursor (Irradiated)",
            TabletMechanic::None => "Sekhema Relic",
        }
    }
}

/// Trial of the Sekhemas Relic altar footprint shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelicShape {
    Urn,      // 1x2
    Amphora,  // 1x3
    Vase,     // 1x4
    Seal,     // 2x1
    Coffer,   // 2x2
    Tapestry, // 3x1
    Incense,  // 4x1
    Unknown,
}

impl RelicShape {
    pub fn footprint(self) -> &'static str {
        match self {
            RelicShape::Urn => "1×2",
            RelicShape::Amphora => "1×3",
            RelicShape::Vase => "1×4",
            RelicShape::Seal => "2×1",
            RelicShape::Coffer => "2×2",
            RelicShape::Tapestry => "3×1",
            RelicShape::Incense => "4×1",
            RelicShape::Unknown => "?",
        }
    }

    pub fn is_compact(self) -> bool {
        matches!(self, RelicShape::Urn | RelicShape::Seal)
    }
}

/// Tier grade for a Precursor Tablet / Sekhema Relic or individual rolled modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TabletTier {
    #[serde(rename = "S")]
    S,
    #[serde(rename = "A")]
    A,
    #[serde(rename = "B")]
    B,
    #[default]
    #[serde(rename = "C", other)]
    C,
}

impl TabletTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
        }
    }
}

impl fmt::Display for TabletTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Actionable verdict for a Precursor Tablet or Trial of the Sekhemas Relic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TabletVerdict {
    #[serde(rename = "KEEP / JUICE")]
    KeepJuice,
    #[serde(rename = "SELLABLE")]
    Sellable,
    #[serde(rename = "CRAFT")]
    Craft,
    #[serde(rename = "REFORGE 3:1")]
    Reforge,
    #[default]
    #[serde(rename = "SOLID", other)]
    Solid,
}

impl TabletVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeepJuice => "KEEP / JUICE",
            Self::Sellable => "SELLABLE",
            Self::Solid => "SOLID",
            Self::Craft => "CRAFT",
            Self::Reforge => "REFORGE 3:1",
        }
    }
}

impl fmt::Display for TabletVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Individual scored modifier on a Precursor Tablet or Sekhema Relic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabletRelicModScore {
    pub text: String,
    pub tag: String,
    /// `"S"` | `"A"` | `"B"` | `"C"`
    pub tier: TabletTier,
    pub rolled_value: Option<f64>,
    pub points: u8,
    pub note: String,
}

/// Full endgame evaluation report for a PoE 2 Precursor Tablet or Sekhema Relic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabletRelicReport {
    pub kind: TabletRelicKind,
    pub name: String,
    pub base: String,
    pub rarity: ItemRarity,
    pub mechanic: TabletMechanic,
    pub relic_shape: Option<RelicShape>,
    pub maps_in_range: Option<u32>,
    pub item_level: Option<u32>,
    pub unidentified: bool,
    pub corrupted: bool,
    /// `"S"` | `"A"` | `"B"` | `"C"`
    pub tier: TabletTier,
    /// `"KEEP / JUICE"` | `"SELLABLE"` | `"SOLID"` | `"CRAFT"` | `"REFORGE 3:1"`
    pub verdict: TabletVerdict,
    /// Normalized endgame quality score (`0..=100`).
    pub juice_score: u8,
    pub synergies: Vec<String>,
    pub plain_summary: String,
    pub mods: Vec<TabletRelicModScore>,
    pub economy_price_ex: Option<f64>,
}

/// Concrete synthesized post-craft probe sent to Trade2 to ground-truth an offline ML profit move.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfitVerifyProbe {
    /// Synthesized PoE 2 clipboard text representing the post-craft target state.
    pub post_clipboard: String,
    /// Newly crafted modifier line(s) forced-enabled as `>=` Trade2 filters.
    pub forced_mod_lines: Vec<String>,
    /// `false` for 1-outcome Magic Essences (direct replacement); `true` for multi-outcome
    /// Perfect Essences or stochastic roll anchors (scales ML expectation by `trade / ml`).
    pub is_anchor_ratio: bool,
    /// True when the probe represents a deterministic Essence mod (vs a random-roll jackpot anchor).
    pub is_deterministic_mod: bool,
    /// Offline ML predicted price (Exalts) for THIS exact probed post-craft state.
    pub ml_probe_price_ex: f64,
    /// Probability `[0.0..=1.0]` of rolling the probed stratum (`1.0` for deterministic Essences,
    /// `p_top_stratum` for stochastic Exalt/Bone/Whittling anchors) so Trade2 anchor upside never
    /// inflates filler outcomes.
    #[serde(default)]
    pub probe_stratum_prob: f64,
    /// Human-readable description of the probed outcome (e.g. `9% increased maximum Life`).
    pub probe_label: String,
    pub category: String,
    pub base_name: String,
    pub ilvl: u8,
}

/// Outcome of a single live Trade2 verification probe for Layer 3 grounding.
#[derive(Debug, Clone)]
pub enum TradeProbeOutcome {
    Verified {
        fair_ex: f64,
        q25_ex: f64,
        q75_ex: f64,
        comp_count: usize,
        total_matches: u64,
        trade_url: Option<String>,
        live_weight: f64,
    },
    Inconclusive {
        note: String,
    },
    RateLimited {
        wait_secs: Option<u64>,
        note: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_source_is_live_and_unknown_rejected_as_live_market_price() {
        for src in [
            PriceSource::PoeNinja,
            PriceSource::Poe2Scout,
            PriceSource::Trade2Comps,
            PriceSource::Cache,
        ] {
            assert!(src.is_live(), "{src:?} should be live");
            assert!(!src.is_offline(), "{src:?} should not be offline");
        }
        for src in [PriceSource::OfflineModel, PriceSource::LegacyV3Offline] {
            assert!(!src.is_live(), "{src:?} should not be live");
            assert!(src.is_offline(), "{src:?} should be offline");
        }
        assert!(!PriceSource::Unknown.is_live());
        assert!(!PriceSource::Unknown.is_offline());

        let mut est = PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 10.0,
            source: PriceSource::Unknown,
            ..Default::default()
        };
        assert!(
            !est.is_live_market_price(),
            "PriceSource::Unknown must not be accepted as a live market price"
        );
        est.source = PriceSource::Trade2Comps;
        assert!(est.is_live_market_price());
        est.source = PriceSource::LegacyV3Offline;
        assert!(!est.is_live_market_price());
        assert!(crate::fmt::is_offline_estimate(&est));
        est.source = PriceSource::OfflineModel;
        assert!(crate::fmt::is_offline_estimate(&est));
        est.source = PriceSource::Unknown;
        assert!(!crate::fmt::is_offline_estimate(&est));
    }

    #[test]
    fn domain_enum_case_aliases_and_unknown_fallbacks() {
        for (wire, expected) in [
            ("IMPLICIT", ModKind::Implicit),
            ("Implicit", ModKind::Implicit),
            ("ENCHANT", ModKind::Enchant),
            ("Enchant", ModKind::Enchant),
            ("RUNE", ModKind::Rune),
            ("Rune", ModKind::Rune),
            ("FRACTURED", ModKind::Fractured),
            ("Fractured", ModKind::Fractured),
            ("FORGEMARKED", ModKind::Forgemarked),
            ("Forgemarked", ModKind::Forgemarked),
            ("CRAFTED", ModKind::Crafted),
            ("Crafted", ModKind::Crafted),
            ("EXPLICIT", ModKind::Explicit),
            ("Explicit", ModKind::Explicit),
            ("__unknown__", ModKind::Explicit),
        ] {
            let parsed: ModKind =
                serde_json::from_value(serde_json::Value::String(wire.to_string())).unwrap();
            assert_eq!(parsed, expected, "ModKind alias {wire:?}");
        }

        for (wire, expected) in [
            ("HIGH", PriceConfidence::High),
            ("high", PriceConfidence::High),
            ("High", PriceConfidence::High),
            ("MEDIUM", PriceConfidence::Medium),
            ("medium", PriceConfidence::Medium),
            ("Medium", PriceConfidence::Medium),
            ("LOW", PriceConfidence::Low),
            ("low", PriceConfidence::Low),
            ("Low", PriceConfidence::Low),
            ("__unknown__", PriceConfidence::None),
        ] {
            let parsed: PriceConfidence =
                serde_json::from_value(serde_json::Value::String(wire.to_string())).unwrap();
            assert_eq!(parsed, expected, "PriceConfidence alias {wire:?}");
        }

        for (wire, expected) in [
            ("BRICK", WaystoneSeverity::Brick),
            ("Brick", WaystoneSeverity::Brick),
            ("WARN", WaystoneSeverity::Warn),
            ("Warn", WaystoneSeverity::Warn),
            ("SAFE", WaystoneSeverity::Safe),
            ("Safe", WaystoneSeverity::Safe),
            ("__unknown__", WaystoneSeverity::Safe),
        ] {
            let parsed: WaystoneSeverity =
                serde_json::from_value(serde_json::Value::String(wire.to_string())).unwrap();
            assert_eq!(parsed, expected, "WaystoneSeverity alias {wire:?}");
        }

        for (wire, expected) in [
            ("CRITICAL", DoctorSeverity::Critical),
            ("Critical", DoctorSeverity::Critical),
            ("WARN", DoctorSeverity::Warn),
            ("Warn", DoctorSeverity::Warn),
            ("GOOD", DoctorSeverity::Good),
            ("Good", DoctorSeverity::Good),
            ("__unknown__", DoctorSeverity::Good),
        ] {
            let parsed: DoctorSeverity =
                serde_json::from_value(serde_json::Value::String(wire.to_string())).unwrap();
            assert_eq!(parsed, expected, "DoctorSeverity alias {wire:?}");
        }
    }
}
