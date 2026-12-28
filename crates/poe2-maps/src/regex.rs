//! Build-aware Path of Exile 2 `<= 250`-byte Stash & Vendor Regex Compiler.
//!
//! Compiles PoE 2 native stash/vendor search queries (`"!pat1|pat2"` exclusion groups,
//! `"pos1|pos2"` OR groups, or space-separated AND clauses) while strictly enforcing
//! the hard 250-byte PoE 2 search-box cap via priority-ordered greedy packing.

use poe2_core::text::contains_ascii_ci;
use poe2_core::types::BuildArchetypeReport;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Hard Path of Exile 2 stash & vendor search box byte limit (UTF-8 bytes).
pub const MAX_POE2_REGEX_LEN: usize = 250;

/// Supported PoE 2 stash/vendor regex modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RegexMode {
    #[default]
    Waystones,
    PrecursorTablets,
    SekhemaRelics,
    VendorGear,
}

impl RegexMode {
    pub const ALL: &'static [RegexMode] = &[
        RegexMode::Waystones,
        RegexMode::PrecursorTablets,
        RegexMode::SekhemaRelics,
        RegexMode::VendorGear,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RegexMode::Waystones => "Waystones",
            RegexMode::PrecursorTablets => "Precursor Tablets",
            RegexMode::SekhemaRelics => "Sekhema Relics",
            RegexMode::VendorGear => "Vendor / Stash Gear",
        }
    }
}

/// Logical rule grouping for HUD chips and tooltips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RegexCategory {
    Brick,
    Caution,
    Juice,
    Vendor,
}

/// Static PoE 2 regex rule verified against in-game modifier text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RegexRule {
    pub id: &'static str,
    pub label: &'static str,
    pub mode: RegexMode,
    pub category: RegexCategory,
    pub pattern: &'static str,
    pub exclude: bool,
    pub priority: u8,
    pub plain_tip: &'static str,
}

/// Character defensive & recovery profile used to auto-seed build-specific Waystone brick blocks.
/// Thresholds mirror `src/pob/waystone.rs` so HUD Waystone warnings and Stash Regex stay in sync.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DefenseProfile {
    pub has_stats: bool,
    pub armour: bool,
    pub evasion: bool,
    pub energy_shield: bool,
    pub chaos_inoculation: bool,
    pub life_regen: bool,
    pub mana_regen: bool,
    pub block: bool,
    pub leech: bool,
    pub crit_vulnerable: bool,
    pub player_crit: bool,
    pub low_ele_overcap: bool,
    pub negative_chaos_res: bool,
}

impl DefenseProfile {
    /// Extracts a character's defensive profile from live PoB 2 `base_stats`.
    pub fn from_base_stats(base_stats: &HashMap<String, f64>) -> Self {
        if base_stats.is_empty() {
            return Self {
                has_stats: false,
                crit_vulnerable: true,
                low_ele_overcap: true,
                ..Default::default()
            };
        }
        let get = |k: &str| {
            base_stats
                .get(k)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
        };

        let life = get("Life");
        let es = get("EnergyShield");
        let pool = (life + es).max(1.0);
        let armour = get("Armour");
        let pdr = get("PhysicalDamageReduction");
        let evasion = get("Evasion");
        let block = get("EffectiveBlockChance").max(get("BlockChance"));
        let life_regen = get("LifeRegenRecovery");
        let es_regen = get("EnergyShieldRegenRecovery");
        let mana_regen = get("ManaRegenRecovery").max(get("ManaRegen"));
        let life_leech = get("LifeLeechRateTotal");
        let mana_leech = get("ManaLeechRateTotal");
        let crit_dr = get("CritExtraDamageReduction");
        let crit_chance = get("CritChance");
        let fire_oc = get("FireResistOverCap");
        let cold_oc = get("ColdResistOverCap");
        let light_oc = get("LightningResistOverCap");
        let min_ele_overcap = fire_oc.min(cold_oc).min(light_oc);
        let chaos_res = get("ChaosResist");

        let chaos_inoculation = get("ChaosInoculation") > 0.5
            || get("ChaosMaximumHitTaken") >= 1e14
            || chaos_res >= 99.5
            || (life > 0.0 && life <= 5.0 && es > 100.0);

        Self {
            has_stats: true,
            armour: armour > 0.0 && (armour >= 1500.0 || pdr >= 15.0 || armour / pool >= 0.45),
            evasion: evasion > 0.0 && (evasion >= 1500.0 || evasion / pool >= 0.60),
            energy_shield: chaos_inoculation || (es > 0.0 && (es >= 1500.0 || es / pool >= 0.25)),
            chaos_inoculation,
            life_regen: life_regen >= 50.0 || es_regen >= 50.0,
            mana_regen: mana_regen >= 35.0,
            block: block >= 25.0,
            leech: life_leech >= 50.0 || mana_leech >= 25.0,
            crit_vulnerable: crit_dr < 50.0,
            player_crit: crit_chance >= 25.0,
            low_ele_overcap: min_ele_overcap < 15.0,
            negative_chaos_res: !chaos_inoculation && chaos_res < 0.0,
        }
    }
}

/// Build context passed into [`default_selection_for_build`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildRegexContext {
    pub defense: DefenseProfile,
    pub char_level: u32,
    pub archetype_tags: Vec<String>,
    pub extra_danger_mods: Vec<String>,
}

impl BuildRegexContext {
    /// Builds context directly from live PoB 2 state (`base_stats`, character level,
    /// detected archetype report, and user `config.waystone.danger_mods`).
    pub fn from_build_state(
        base_stats: &HashMap<String, f64>,
        char_level: u32,
        archetype_report: Option<&BuildArchetypeReport>,
        danger_mods: &[String],
    ) -> Self {
        let defense = DefenseProfile::from_base_stats(base_stats);
        let mut tags = Vec::new();
        if let Some(rep) = archetype_report {
            if let Some(ref primary) = rep.primary {
                tags.push(primary.name.clone());
                tags.push(primary.ascendancy.clone());
                tags.extend(primary.matched_skills.iter().cloned());
            }
            tags.extend(rep.detected_defense_layers.iter().cloned());
            for p in &rep.aoe_clear_priorities {
                tags.push(p.key().to_string());
            }
            for p in &rep.single_target_priorities {
                tags.push(p.key().to_string());
            }
            if let Some(ref ws) = rep.weapon_set_audit {
                tags.push(ws.set1_role.clone());
                tags.push(ws.set2_role.clone());
            }
        }
        Self {
            defense,
            char_level,
            archetype_tags: tags,
            extra_danger_mods: danger_mods.to_vec(),
        }
    }

    fn has_tag_ci(&self, needle_lower: &str) -> bool {
        self.archetype_tags
            .iter()
            .any(|t| contains_ascii_ci(t, needle_lower))
    }
}

/// Request specifying which rules and custom fragments to compile into a PoE 2 search query.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RegexCompileRequest {
    pub mode: RegexMode,
    pub selected_ids: Vec<String>,
    /// `false` (default): combine positive rules as `"pos1|pos2"` (match ANY selected).
    /// `true`: emit space-separated AND clauses `"pos1" "pos2"` (require ALL selected).
    pub positive_match_all: bool,
    /// Optional extra literal substrings to exclude (e.g. `config.waystone.danger_mods`).
    pub extra_excludes: Vec<String>,
    /// Optional extra literal substrings to require/match positively.
    pub extra_includes: Vec<String>,
    /// Maximum output byte length (clamped to [`MAX_POE2_REGEX_LEN`] = 250).
    pub max_len: usize,
}

impl Default for RegexCompileRequest {
    fn default() -> Self {
        Self {
            mode: RegexMode::Waystones,
            selected_ids: Vec::new(),
            positive_match_all: false,
            extra_excludes: Vec::new(),
            extra_includes: Vec::new(),
            max_len: MAX_POE2_REGEX_LEN,
        }
    }
}

/// Output of [`compile_regex`], guaranteed to satisfy `byte_len <= MAX_POE2_REGEX_LEN` (250).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompiledRegex {
    pub mode: RegexMode,
    pub regex: String,
    pub byte_len: usize,
    pub max_len: usize,
    pub remaining_chars: usize,
    pub included_ids: Vec<&'static str>,
    pub dropped_ids: Vec<&'static str>,
    pub dropped_custom_count: usize,
    pub positive_count: usize,
    pub negative_count: usize,
    pub plain_summary: String,
}

// =============================================================================
// Rule Catalog (Verified against PoE 2 1.0 in-game item modifier text)
// =============================================================================

const RULES: &[RegexRule] = &[
    // -------------------------------------------------------------------------
    // Waystones — Brick & Caution Exclusions
    // -------------------------------------------------------------------------
    RegexRule {
        id: "ws_minus_max_res",
        label: "-Max Res",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "mum pl",
        exclude: true,
        priority: 100,
        plain_tip: "Blocks '-X% maximum Player Resistances'. Overcap cannot save you: dropping 75% to 63% res makes elemental hits 48% bigger.",
    },
    RegexRule {
        id: "ws_ele_pen",
        label: "Ele Pen",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "penetrate",
        exclude: true,
        priority: 98,
        plain_tip: "Blocks 'Monsters Penetrate Elemental Resistances'. Cuts straight through your capped resistances on every elemental hit.",
    },
    RegexRule {
        id: "ws_no_regen",
        label: "No Regen",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "cannot reg",
        exclude: true,
        priority: 96,
        plain_tip: "Blocks 'Players cannot Regenerate Life, Mana or Energy Shield'. Shuts down regen sustain and mana upkeep.",
    },
    RegexRule {
        id: "ws_less_recovery",
        label: "Less Recovery",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "less recov",
        exclude: true,
        priority: 95,
        plain_tip: "Blocks 'less Recovery Rate of Life and Energy Shield'. Cuts flasks, regen, leech, and ES recharge all at once.",
    },
    RegexRule {
        id: "ws_less_defences",
        label: "Less Defences",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "less def|armour, ev",
        exclude: true,
        priority: 94,
        plain_tip: "Blocks 'Players have less Defences' and 'Players have less Armour, Evasion and Energy Shield'. Shreds Armour, Evasion, and Energy Shield together.",
    },
    RegexRule {
        id: "ws_no_leech",
        label: "No Leech",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "leech",
        exclude: true,
        priority: 92,
        plain_tip: "Blocks 'Monsters cannot be Leeched from'. Disables Life and Mana leech sustain.",
    },
    RegexRule {
        id: "ws_less_armour",
        label: "Less Armour",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "less arm",
        exclude: true,
        priority: 91,
        plain_tip: "Blocks 'Players have less Armour'. Wrecks physical hit mitigation on Armour-heavy builds.",
    },
    RegexRule {
        id: "ws_less_evasion",
        label: "Less Evasion",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "less eva",
        exclude: true,
        priority: 91,
        plain_tip: "Blocks 'Players have less Evasion'. Leaves Evasion builds eating far more hits in dense packs.",
    },
    RegexRule {
        id: "ws_less_es",
        label: "Less ES / Recharge",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "less max.*ener|ld rech",
        exclude: true,
        priority: 91,
        plain_tip: "Blocks 'less Maximum Energy Shield' and reduced ES Recharge Rate. Deadly for CI and ES builds.",
    },
    RegexRule {
        id: "ws_ele_weakness",
        label: "Ele Weakness",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "ntal weak",
        exclude: true,
        priority: 89,
        plain_tip: "Blocks 'Players are Cursed with Elemental Weakness'. Uncaps your resistances unless you have 15%+ overcap.",
    },
    RegexRule {
        id: "ws_less_block",
        label: "Reduced Block",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "[sd] block",
        exclude: true,
        priority: 88,
        plain_tip: "Blocks 'less/reduced Block Chance'. Removes a big chunk of Shield and Glancing survival.",
    },
    RegexRule {
        id: "ws_monster_crit",
        label: "Monster Crit",
        mode: RegexMode::Waystones,
        category: RegexCategory::Brick,
        pattern: "[do%] crit",
        exclude: true,
        priority: 86,
        plain_tip: "Blocks increased Monster Critical Hit Chance and Critical Damage Bonus (without blocking monster crit-reduction mods).",
    },
    RegexRule {
        id: "ws_extra_chaos",
        label: "Extra Chaos",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "extra ch",
        exclude: true,
        priority: 82,
        plain_tip: "Blocks 'Monsters deal Damage as Extra Chaos Damage'. Dangerous when your Chaos Resistance is low or negative.",
    },
    RegexRule {
        id: "ws_temp_chains",
        label: "Temporal Chains",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "temporal",
        exclude: true,
        priority: 78,
        plain_tip: "Blocks 'Players are Cursed with Temporal Chains'. Slows your movement, attack, and cast speed across the whole map.",
    },
    RegexRule {
        id: "ws_burning_ground",
        label: "Burning Ground",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "ning gr|gnited gr",
        exclude: true,
        priority: 76,
        plain_tip: "Blocks Burning/Ignited Ground patches. Constant fire DoT pauses Energy Shield recharge and hurts while looting.",
    },
    RegexRule {
        id: "ws_shocked_ground",
        label: "Shocked Ground",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "shocked g",
        exclude: true,
        priority: 75,
        plain_tip: "Blocks Shocked Ground patches. Standing in shock makes you take 20%+ more damage from every hit.",
    },
    RegexRule {
        id: "ws_chilled_ground",
        label: "Chilled Ground",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "chilled g",
        exclude: true,
        priority: 74,
        plain_tip: "Blocks Chilled Ground patches. Slows movement and attack/cast speed while kiting packs.",
    },
    RegexRule {
        id: "ws_armour_break",
        label: "Armour Break",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "break arm|armour br",
        exclude: true,
        priority: 73,
        plain_tip: "Blocks 'Monsters Break Armour' and 'Armour Break' mods. Strips your Armour mid-fight on hits.",
    },
    RegexRule {
        id: "ws_enfeeble",
        label: "Enfeeble",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "enfeeble",
        exclude: true,
        priority: 72,
        plain_tip: "Blocks 'Players are Cursed with Enfeeble'. Lowers your damage and accuracy.",
    },
    RegexRule {
        id: "ws_extra_proj",
        label: "Extra Projectiles",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "onal proj",
        exclude: true,
        priority: 71,
        plain_tip: "Blocks 'Monsters fire additional Projectiles'. Creates shotgun overlap spikes in narrow corridors.",
    },
    RegexRule {
        id: "ws_ailment_thresh",
        label: "Ailment Threshold",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "ailment t",
        exclude: true,
        priority: 70,
        plain_tip: "Blocks increased Monster Ailment Threshold. Makes Freeze, Shock, Electrocute, and Ignite harder to land.",
    },
    RegexRule {
        id: "ws_monster_speed",
        label: "Monster Speed",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "attack.*sp|cast sp|mov.*sp",
        exclude: true,
        priority: 68,
        plain_tip: "Blocks increased Monster Attack, Cast, and Movement Speed. Spikes incoming DPS from fast rare packs.",
    },
    RegexRule {
        id: "ws_unidentified",
        label: "Unidentified",
        mode: RegexMode::Waystones,
        category: RegexCategory::Caution,
        pattern: "unident",
        exclude: true,
        priority: 65,
        plain_tip: "Hides unidentified Waystones so you never accidentally slam an unchecked brick into the Atlas.",
    },
    // -------------------------------------------------------------------------
    // Waystones — Positive Juice Filters
    // -------------------------------------------------------------------------
    RegexRule {
        id: "ws_juice_drop",
        label: "Waystone Drop",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "stone drop",
        exclude: false,
        priority: 62,
        plain_tip: "Highlights Waystones with bonus Waystone Drop Chance to sustain T15 maps and Citadel bosses.",
    },
    RegexRule {
        id: "ws_juice_pack",
        label: "Pack Size",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "pack size",
        exclude: false,
        priority: 61,
        plain_tip: "Highlights Waystones with increased Monster Pack Size. More monsters means more loot, XP, and Breach/Delirium progress.",
    },
    RegexRule {
        id: "ws_juice_rarity",
        label: "Item Rarity",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "m rarity|rarity of",
        exclude: false,
        priority: 60,
        plain_tip: "Highlights Waystones with Item Rarity bonuses (skips the item header 'Rarity: Rare' line).",
    },
    RegexRule {
        id: "ws_juice_quant",
        label: "Item Quantity",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "quantity",
        exclude: false,
        priority: 59,
        plain_tip: "Highlights Waystones with increased Item Quantity for raw currency and splinter drops.",
    },
    RegexRule {
        id: "ws_juice_rares",
        label: "Rare Monsters",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "rare mon",
        exclude: false,
        priority: 58,
        plain_tip: "Highlights Waystones with extra Rare Monsters, a top multiplier for currency and high-tier gear drops.",
    },
    RegexRule {
        id: "ws_juice_delirious",
        label: "Delirious",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "delirious",
        exclude: false,
        priority: 56,
        plain_tip: "Highlights Waystones already instilled with Liquid/Distilled Emotions ('Players in Area are X% Delirious').",
    },
    RegexRule {
        id: "ws_juice_corrupted",
        label: "Corrupted",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "corrupted",
        exclude: false,
        priority: 54,
        plain_tip: "Highlights Corrupted Waystones (such as Vaal'd T16 or 8-mod juice maps).",
    },
    RegexRule {
        id: "ws_juice_revives",
        label: "Has Revives",
        mode: RegexMode::Waystones,
        category: RegexCategory::Juice,
        pattern: "revives.* [1-9]",
        exclude: false,
        priority: 52,
        plain_tip: "Highlights Waystones that still grant 1+ Revives Available so a single death doesn't end the map.",
    },
    // -------------------------------------------------------------------------
    // Precursor Tablets — Positive Juice & Exclusions
    // -------------------------------------------------------------------------
    RegexRule {
        id: "tab_quant",
        label: "Item Quantity",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "quantity",
        exclude: false,
        priority: 96,
        plain_tip: "Highlights Precursor Tablets with '% increased Quantity of Items found in your Maps' (#1 S-tier Tower mod).",
    },
    RegexRule {
        id: "tab_rarity",
        label: "Item Rarity",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "rarity of",
        exclude: false,
        priority: 92,
        plain_tip: "Highlights Tablets with '% increased Rarity of Items found in your Maps' (won't match 'Rarity: Magic').",
    },
    RegexRule {
        id: "tab_pack",
        label: "Pack Size",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "pack size",
        exclude: false,
        priority: 90,
        plain_tip: "Highlights Tablets adding Monster Pack Size across every map in Tower range.",
    },
    RegexRule {
        id: "tab_rares",
        label: "Rare Monsters",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "rare mon",
        exclude: false,
        priority: 88,
        plain_tip: "Highlights Tablets adding Rare Monsters, which stacks multiplicatively with Quantity and Rarity.",
    },
    RegexRule {
        id: "tab_breach",
        label: "Additional Breach",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "breach",
        exclude: false,
        priority: 86,
        plain_tip: "Highlights Breach Precursor Tablets and extra-Breach / Breach Splinter modifiers.",
    },
    RegexRule {
        id: "tab_delirium",
        label: "Delirium Mirror",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "delirium",
        exclude: false,
        priority: 85,
        plain_tip: "Highlights Delirium Precursor Tablets and Simulacrum Splinter modifiers.",
    },
    RegexRule {
        id: "tab_ritual",
        label: "Ritual Altar",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "ritual",
        exclude: false,
        priority: 84,
        plain_tip: "Highlights Ritual Precursor Tablets and Tribute/Deferral modifiers.",
    },
    RegexRule {
        id: "tab_expedition",
        label: "Expedition",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "expedition",
        exclude: false,
        priority: 83,
        plain_tip: "Highlights Expedition Precursor Tablets and Runic Monster / Logbook modifiers.",
    },
    RegexRule {
        id: "tab_irradiated",
        label: "Irradiated",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "irradiated",
        exclude: false,
        priority: 82,
        plain_tip: "Highlights standard Precursor Tablets that Irradiate surrounding maps (+1 Area Level for higher iLvl drops).",
    },
    RegexRule {
        id: "tab_boss",
        label: "Map Boss",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "map boss",
        exclude: false,
        priority: 80,
        plain_tip: "Highlights Overseer Tablets that add Map Bosses or boost Map Boss drops.",
    },
    RegexRule {
        id: "tab_waystones",
        label: "Waystones Found",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "waystones",
        exclude: false,
        priority: 76,
        plain_tip: "Highlights Tablets boosting Waystones found in your maps.",
    },
    RegexRule {
        id: "tab_gold",
        label: "Gold Found",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Juice,
        pattern: "gold",
        exclude: false,
        priority: 72,
        plain_tip: "Highlights Tablets boosting Gold drops for Alva Currency Exchange and gambling.",
    },
    RegexRule {
        id: "tab_no_chilled",
        label: "No Chilled Ground",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Caution,
        pattern: "chilled g",
        exclude: true,
        priority: 70,
        plain_tip: "Excludes Tablets that add Chilled Ground to your Atlas maps.",
    },
    RegexRule {
        id: "tab_no_burning",
        label: "No Burning Ground",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Caution,
        pattern: "ning gr|gnited gr",
        exclude: true,
        priority: 70,
        plain_tip: "Excludes Tablets that add Burning or Ignited Ground to your Atlas maps.",
    },
    RegexRule {
        id: "tab_no_shocked",
        label: "No Shocked Ground",
        mode: RegexMode::PrecursorTablets,
        category: RegexCategory::Caution,
        pattern: "shocked g",
        exclude: true,
        priority: 68,
        plain_tip: "Excludes Tablets that add Shocked Ground to your Atlas maps.",
    },
    // -------------------------------------------------------------------------
    // Trial of the Sekhemas Relics
    // -------------------------------------------------------------------------
    RegexRule {
        id: "rel_honour_res",
        label: "Honour Resistance",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "honour resi",
        exclude: false,
        priority: 98,
        plain_tip: "Highlights Relics with '+X% to Honour Resistance'. Reaching the 75% cap is essential for smooth Floor 4 runs.",
    },
    RegexRule {
        id: "rel_merchant",
        label: "Merchant Choices",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "merchant",
        exclude: false,
        priority: 96,
        plain_tip: "Highlights Relics giving extra Merchant Choices or discounted Boon prices.",
    },
    RegexRule {
        id: "rel_boss_dmg",
        label: "Bosses Take Damage",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "bosses take",
        exclude: false,
        priority: 95,
        plain_tip: "Highlights Relics making Trial Bosses (including Zarokh) take increased damage.",
    },
    RegexRule {
        id: "rel_relic_quant",
        label: "Quantity of Relics",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "of relics",
        exclude: false,
        priority: 94,
        plain_tip: "Highlights Relics with '% increased Quantity of Relics dropped', the top stat for farming Desperate Alliance and Last Flame.",
    },
    RegexRule {
        id: "rel_max_honour",
        label: "Maximum Honour",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "maximum hon",
        exclude: false,
        priority: 91,
        plain_tip: "Highlights Relics boosting your Maximum Honour pool for extra safety margin.",
    },
    RegexRule {
        id: "rel_move_speed",
        label: "Movement Speed",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "movement sp",
        exclude: false,
        priority: 90,
        plain_tip: "Highlights Relics with Movement Speed, ideal for Gauntlet traps, Hourglass trials, and faster clears.",
    },
    RegexRule {
        id: "rel_sacred_water",
        label: "Sacred Water",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "sacred wa",
        exclude: false,
        priority: 82,
        plain_tip: "Highlights Relics granting starting Sacred Water or extra Sacred Water drops to buy out the Merchant.",
    },
    RegexRule {
        id: "rel_defences",
        label: "Increased Defences",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "increased def",
        exclude: false,
        priority: 80,
        plain_tip: "Highlights Relics with '% increased Defences' to scale ES/Evasion/Armour inside the Trial.",
    },
    RegexRule {
        id: "rel_fountains",
        label: "Fountains",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "fountain",
        exclude: false,
        priority: 78,
        plain_tip: "Highlights Relics giving Fountains a chance to double Sacred Water.",
    },
    RegexRule {
        id: "rel_honour_restore",
        label: "Honour Restored",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Juice,
        pattern: "honour rest",
        exclude: false,
        priority: 76,
        plain_tip: "Highlights Relics increasing Honour Restored at shrines and room completions.",
    },
    RegexRule {
        id: "rel_no_corrupted",
        label: "Not Corrupted",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Caution,
        pattern: "corrupted",
        exclude: true,
        priority: 68,
        plain_tip: "Hides corrupted Relics when looking for clean bases to Augment or Reforge 3:1.",
    },
    RegexRule {
        id: "rel_no_traps",
        label: "Skip Trap Filler",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Caution,
        pattern: "traps deal",
        exclude: true,
        priority: 64,
        plain_tip: "Filters out 'Traps deal reduced Damage' filler mods when scanning for high-value relics.",
    },
    RegexRule {
        id: "rel_no_keys",
        label: "Skip Key Filler",
        mode: RegexMode::SekhemaRelics,
        category: RegexCategory::Caution,
        pattern: "keys",
        exclude: true,
        priority: 60,
        plain_tip: "Filters out Bronze/Silver/Gold Key drop mods when hunting combat or Merchant relics.",
    },
    // -------------------------------------------------------------------------
    // Vendor / Stash Gear — Leveling & Endgame 1-Click Checks
    // -------------------------------------------------------------------------
    RegexRule {
        id: "ven_ms",
        label: "Movement Speed",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "movement sp",
        exclude: false,
        priority: 98,
        plain_tip: "Spots Boots with Movement Speed in town vendors or dump tabs immediately.",
    },
    RegexRule {
        id: "ven_gem_lvl",
        label: "+Level of Skills",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "level of",
        exclude: false,
        priority: 96,
        plain_tip: "Spots '+X to Level of all ... Skills' on Wands, Staves, Sceptres, Bows, Amulets, and Gloves.",
    },
    RegexRule {
        id: "ven_spirit",
        label: "Spirit",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "spirit",
        exclude: false,
        priority: 92,
        plain_tip: "Spots '+X to Spirit' on Body Armours, Amulets, and Sceptres for extra persistent buffs or minions.",
    },
    RegexRule {
        id: "ven_life",
        label: "Maximum Life",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "maximum life",
        exclude: false,
        priority: 90,
        plain_tip: "Highlights vendor/stash gear rolling flat '+to maximum Life'.",
    },
    RegexRule {
        id: "ven_es",
        label: "Energy Shield",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "energy sh",
        exclude: false,
        priority: 89,
        plain_tip: "Highlights Energy Shield bases and flat/percent ES rolls.",
    },
    RegexRule {
        id: "ven_sockets",
        label: "Sockets (Salvage)",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "socket",
        exclude: false,
        priority: 86,
        plain_tip: "Highlights vendor gear with Rune Sockets to buy and Salvage into Artificer's Shards.",
    },
    RegexRule {
        id: "ven_quality",
        label: "Quality (Salvage)",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "quality",
        exclude: false,
        priority: 85,
        plain_tip: "Highlights vendor gear with Quality to buy and Salvage into Whetstones, Scraps, or Etchers.",
    },
    RegexRule {
        id: "ven_res",
        label: "Resistances",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "resistance",
        exclude: false,
        priority: 84,
        plain_tip: "Highlights gear with Fire, Cold, Lightning, or Chaos Resistance.",
    },
    RegexRule {
        id: "ven_phys",
        label: "Physical Damage",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "physical d",
        exclude: false,
        priority: 83,
        plain_tip: "Highlights martial weapons and rings/gloves rolling Physical Damage.",
    },
    RegexRule {
        id: "ven_spell",
        label: "Spell Damage",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "spell dam",
        exclude: false,
        priority: 82,
        plain_tip: "Highlights caster Wands, Staves, and Foci with Spell Damage.",
    },
    RegexRule {
        id: "ven_atk_speed",
        label: "Attack Speed",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "attack sp",
        exclude: false,
        priority: 80,
        plain_tip: "Highlights weapons and gloves with Attack Speed.",
    },
    RegexRule {
        id: "ven_cast_speed",
        label: "Cast Speed",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "cast sp",
        exclude: false,
        priority: 80,
        plain_tip: "Highlights caster weapons, rings, and amulets with Cast Speed.",
    },
    RegexRule {
        id: "ven_wep_bow",
        label: "Bows / Crossbows",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "bow",
        exclude: false,
        priority: 79,
        plain_tip: "Highlights Bow and Crossbow bases in vendors and dump tabs.",
    },
    RegexRule {
        id: "ven_wep_mace",
        label: "Maces / Hammers",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "mace|maul|hammer",
        exclude: false,
        priority: 79,
        plain_tip: "Highlights One-Hand and Two-Hand Mace/Maul/Hammer bases.",
    },
    RegexRule {
        id: "ven_wep_staff",
        label: "Quarterstaves / Staves",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "staff",
        exclude: false,
        priority: 79,
        plain_tip: "Highlights Quarterstaff and Staff bases.",
    },
    RegexRule {
        id: "ven_wep_wand",
        label: "Wands / Sceptres",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "wand|sceptre",
        exclude: false,
        priority: 79,
        plain_tip: "Highlights Wand and Sceptre bases.",
    },
    RegexRule {
        id: "ven_wep_spear",
        label: "Spears / Talismans",
        mode: RegexMode::VendorGear,
        category: RegexCategory::Vendor,
        pattern: "spear|talisman",
        exclude: false,
        priority: 79,
        plain_tip: "Highlights Spear and Talisman bases.",
    },
];

/// Returns all built-in rules belonging to `mode` in catalog display order.
pub fn rules_for_mode(mode: RegexMode) -> Vec<&'static RegexRule> {
    RULES.iter().filter(|r| r.mode == mode).collect()
}

/// Looks up a built-in rule by `id`.
pub fn find_rule(id: &str) -> Option<&'static RegexRule> {
    RULES.iter().find(|r| r.id == id)
}

/// Auto-seeds a build-aware [`RegexCompileRequest`] for the active PoE 2 character.
pub fn default_selection_for_build(
    mode: RegexMode,
    ctx: &BuildRegexContext,
) -> RegexCompileRequest {
    let mut selected: Vec<String> = Vec::new();
    let mut push_id = |id: &str| {
        if !selected.iter().any(|s| s == id) {
            selected.push(id.to_string());
        }
    };

    let def = &ctx.defense;

    match mode {
        RegexMode::Waystones => {
            // Universal elemental killers
            push_id("ws_minus_max_res");
            push_id("ws_ele_pen");

            if def.armour {
                push_id("ws_less_armour");
                push_id("ws_less_defences");
                push_id("ws_armour_break");
            }
            if def.evasion {
                push_id("ws_less_evasion");
                push_id("ws_less_defences");
            }
            if def.energy_shield || def.chaos_inoculation {
                push_id("ws_less_es");
                push_id("ws_less_defences");
                push_id("ws_less_recovery");
                push_id("ws_burning_ground");
            }
            if def.life_regen || def.mana_regen {
                push_id("ws_no_regen");
                push_id("ws_less_recovery");
            }
            if def.leech {
                push_id("ws_no_leech");
            }
            if def.block {
                push_id("ws_less_block");
            }
            if def.low_ele_overcap || !def.has_stats {
                push_id("ws_ele_weakness");
            }
            if def.negative_chaos_res && !def.chaos_inoculation {
                push_id("ws_extra_chaos");
            }
            if def.crit_vulnerable || !def.has_stats {
                push_id("ws_monster_crit");
            }

            let uses_ailments = ctx.has_tag_ci("ignite")
                || ctx.has_tag_ci("bleed")
                || ctx.has_tag_ci("poison")
                || ctx.has_tag_ci("freeze")
                || ctx.has_tag_ci("shock")
                || ctx.has_tag_ci("electrocute")
                || ctx.has_tag_ci("ailment");
            if uses_ailments {
                push_id("ws_ailment_thresh");
            }

            RegexCompileRequest {
                mode,
                selected_ids: selected,
                positive_match_all: false,
                extra_excludes: ctx.extra_danger_mods.clone(),
                extra_includes: Vec::new(),
                max_len: MAX_POE2_REGEX_LEN,
            }
        }
        RegexMode::PrecursorTablets => {
            push_id("tab_quant");
            push_id("tab_rarity");
            push_id("tab_pack");
            push_id("tab_rares");
            if def.energy_shield || def.chaos_inoculation {
                push_id("tab_no_burning");
            }
            RegexCompileRequest {
                mode,
                selected_ids: selected,
                positive_match_all: false,
                extra_excludes: Vec::new(),
                extra_includes: Vec::new(),
                max_len: MAX_POE2_REGEX_LEN,
            }
        }
        RegexMode::SekhemaRelics => {
            push_id("rel_honour_res");
            push_id("rel_merchant");
            push_id("rel_boss_dmg");
            push_id("rel_move_speed");
            if ctx.char_level >= 80 {
                push_id("rel_relic_quant");
            } else {
                push_id("rel_max_honour");
            }
            RegexCompileRequest {
                mode,
                selected_ids: selected,
                positive_match_all: false,
                extra_excludes: Vec::new(),
                extra_includes: Vec::new(),
                max_len: MAX_POE2_REGEX_LEN,
            }
        }
        RegexMode::VendorGear => {
            push_id("ven_ms");
            push_id("ven_gem_lvl");
            if ctx.char_level == 0 || ctx.char_level < 65 {
                // Leveling vendors: always spot salvageable sockets & quality for Artificers/Whetstones
                push_id("ven_sockets");
                push_id("ven_quality");
            }
            if def.energy_shield || def.chaos_inoculation {
                push_id("ven_es");
            } else {
                push_id("ven_life");
            }
            if ctx.char_level >= 50
                || ctx.has_tag_ci("minion")
                || ctx.has_tag_ci("spirit")
                || ctx.has_tag_ci("aura")
                || ctx.has_tag_ci("sceptre")
            {
                push_id("ven_spirit");
            }
            // Archetype weapon class auto-seed
            if ctx.has_tag_ci("bow") || ctx.has_tag_ci("crossbow") || ctx.has_tag_ci("deadeye") {
                push_id("ven_wep_bow");
            }
            if ctx.has_tag_ci("mace")
                || ctx.has_tag_ci("hammer")
                || ctx.has_tag_ci("titan")
                || ctx.has_tag_ci("warbringer")
                || ctx.has_tag_ci("smith")
            {
                push_id("ven_wep_mace");
            }
            if ctx.has_tag_ci("quarterstaff")
                || ctx.has_tag_ci("staff")
                || ctx.has_tag_ci("invoker")
                || ctx.has_tag_ci("monk")
            {
                push_id("ven_wep_staff");
            }
            if ctx.has_tag_ci("wand")
                || ctx.has_tag_ci("sceptre")
                || ctx.has_tag_ci("stormweaver")
                || ctx.has_tag_ci("blood mage")
                || ctx.has_tag_ci("infernalist")
                || ctx.has_tag_ci("lich")
                || ctx.has_tag_ci("chronomancer")
            {
                push_id("ven_wep_wand");
            }
            if ctx.has_tag_ci("spear")
                || ctx.has_tag_ci("huntress")
                || ctx.has_tag_ci("amazon")
                || ctx.has_tag_ci("ritualist")
                || ctx.has_tag_ci("talisman")
            {
                push_id("ven_wep_spear");
            }

            RegexCompileRequest {
                mode,
                selected_ids: selected,
                positive_match_all: false,
                extra_excludes: Vec::new(),
                extra_includes: Vec::new(),
                max_len: MAX_POE2_REGEX_LEN,
            }
        }
    }
}

/// Escapes a user-supplied literal text fragment (like `config.waystone.danger_mods`) into a
/// safe PoE 2 regex fragment without quotes, control chars, or unbalanced metacharacters.
pub fn sanitize_literal_fragment(raw: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.trim().chars() {
        if ch.is_control() || ch == '"' {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        let lc = ch.to_ascii_lowercase();
        if matches!(
            lc,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
                | '|'
                | '!'
        ) {
            cleaned.push('\\');
        }
        cleaned.push(lc);
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Verifies that a PoE 2 regex fragment contains valid, balanced metacharacters and no quotes.
pub fn validate_poe2_regex_fragment(pat: &str) -> bool {
    if pat.is_empty() || pat.contains('"') || pat.chars().any(|c| c.is_control()) {
        return false;
    }
    parse_regex_ast(pat)
        .and_then(|ast| compile_nfa(&ast))
        .is_some()
}

#[inline]
fn needs_quotes(pat: &str) -> bool {
    pat.bytes().any(|b| b == b' ' || b == b'|' || b == b'\t')
}

fn format_poe2_query(excl_pats: &[&str], pos_pats: &[&str], positive_match_all: bool) -> String {
    let total_cap = query_byte_len(excl_pats, pos_pats, positive_match_all);
    let mut out = String::with_capacity(total_cap);

    if !excl_pats.is_empty() {
        let quoted = excl_pats.len() > 1 || needs_quotes(excl_pats[0]);
        if quoted {
            out.push('"');
        }
        out.push('!');
        for (i, pat) in excl_pats.iter().enumerate() {
            if i > 0 {
                out.push('|');
            }
            out.push_str(pat);
        }
        if quoted {
            out.push('"');
        }
    }

    if !pos_pats.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        if positive_match_all {
            for (i, &pat) in pos_pats.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                let quoted = needs_quotes(pat);
                if quoted {
                    out.push('"');
                }
                out.push_str(pat);
                if quoted {
                    out.push('"');
                }
            }
        } else {
            let quoted = pos_pats.len() > 1 || needs_quotes(pos_pats[0]);
            if quoted {
                out.push('"');
            }
            for (i, pat) in pos_pats.iter().enumerate() {
                if i > 0 {
                    out.push('|');
                }
                out.push_str(pat);
            }
            if quoted {
                out.push('"');
            }
        }
    }

    debug_assert_eq!(out.len(), total_cap);
    out
}

fn query_byte_len(excl_pats: &[&str], pos_pats: &[&str], positive_match_all: bool) -> usize {
    let mut len = 0usize;
    if !excl_pats.is_empty() {
        let joined_len: usize =
            excl_pats.iter().map(|p| p.len()).sum::<usize>() + excl_pats.len() - 1;
        let quoted = excl_pats.len() > 1 || needs_quotes(excl_pats[0]);
        len += 1 + joined_len + if quoted { 2 } else { 0 };
    }
    if !pos_pats.is_empty() {
        if len > 0 {
            len += 1;
        }
        if positive_match_all {
            for (i, &pat) in pos_pats.iter().enumerate() {
                if i > 0 {
                    len += 1;
                }
                len += pat.len() + if needs_quotes(pat) { 2 } else { 0 };
            }
        } else {
            let joined_len: usize =
                pos_pats.iter().map(|p| p.len()).sum::<usize>() + pos_pats.len() - 1;
            let quoted = pos_pats.len() > 1 || needs_quotes(pos_pats[0]);
            len += joined_len + if quoted { 2 } else { 0 };
        }
    }
    len
}

/// O(1) running byte-length tracker for [`compile_regex`] so packing `N` rules never rebuilds
/// the full query string on each candidate.
#[derive(Default, Clone, Copy)]
struct QueryLenTracker {
    excl_count: usize,
    excl_raw_sum: usize,
    excl_first_needs_quotes: bool,
    pos_count: usize,
    pos_raw_sum: usize,
    pos_first_needs_quotes: bool,
    pos_all_clauses_len: usize,
}

impl QueryLenTracker {
    #[inline]
    fn byte_len(&self, positive_match_all: bool) -> usize {
        let mut len = 0usize;
        if self.excl_count > 0 {
            let quoted = self.excl_count > 1 || self.excl_first_needs_quotes;
            len += 1 + self.excl_raw_sum + (self.excl_count - 1) + if quoted { 2 } else { 0 };
        }
        if self.pos_count > 0 {
            if len > 0 {
                len += 1;
            }
            if positive_match_all {
                len += self.pos_all_clauses_len + (self.pos_count - 1);
            } else {
                let quoted = self.pos_count > 1 || self.pos_first_needs_quotes;
                len += self.pos_raw_sum + (self.pos_count - 1) + if quoted { 2 } else { 0 };
            }
        }
        len
    }

    #[inline]
    fn try_fit(
        &mut self,
        is_exclude: bool,
        pat: &str,
        positive_match_all: bool,
        max_len: usize,
    ) -> bool {
        let pat_quoted = needs_quotes(pat);
        let mut next = *self;
        if is_exclude {
            if next.excl_count == 0 {
                next.excl_first_needs_quotes = pat_quoted;
            }
            next.excl_count += 1;
            next.excl_raw_sum += pat.len();
        } else {
            if next.pos_count == 0 {
                next.pos_first_needs_quotes = pat_quoted;
            }
            next.pos_count += 1;
            next.pos_raw_sum += pat.len();
            next.pos_all_clauses_len += pat.len() + if pat_quoted { 2 } else { 0 };
        }
        if next.byte_len(positive_match_all) <= max_len {
            *self = next;
            true
        } else {
            false
        }
    }
}

/// Compiles a [`RegexCompileRequest`] into a validated PoE 2 stash/vendor search string
/// strictly guaranteed to be `<= MAX_POE2_REGEX_LEN` (250) UTF-8 bytes.
///
/// When all selected rules do not fit within `max_len`, rules are packed greedily in descending
/// priority order (brick/exclusion rules tie-breaking ahead of positives), and every skipped
/// built-in rule is reported in `dropped_ids`.
pub fn compile_regex(req: &RegexCompileRequest) -> CompiledRegex {
    let max_len = req.max_len.min(MAX_POE2_REGEX_LEN);

    // 1. Resolve unique built-in rules for this mode
    let mut seen_ids: HashSet<&'static str> = HashSet::with_capacity(req.selected_ids.len());
    let mut candidates: Vec<(usize, &'static RegexRule)> =
        Vec::with_capacity(req.selected_ids.len());
    for raw_id in &req.selected_ids {
        if let Some((cat_idx, rule)) = RULES
            .iter()
            .enumerate()
            .find(|(_, r)| r.mode == req.mode && r.id == raw_id.as_str())
            && seen_ids.insert(rule.id)
        {
            candidates.push((cat_idx, rule));
        }
    }

    // Higher priority kept first; tie-break exclusions (safety) before positives, then catalog order.
    candidates.sort_by(|(idx_a, a), (idx_b, b)| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| b.exclude.cmp(&a.exclude))
            .then_with(|| idx_a.cmp(idx_b))
    });

    // 2. Sanitize & validate custom extra excludes/includes once (highest user priority)
    let mut custom_excl: Vec<String> = Vec::with_capacity(req.extra_excludes.len());
    for raw in &req.extra_excludes {
        if let Some(pat) = sanitize_literal_fragment(raw)
            && validate_poe2_regex_fragment(&pat)
            && !custom_excl.contains(&pat)
        {
            custom_excl.push(pat);
        }
    }
    let mut custom_incl: Vec<String> = Vec::with_capacity(req.extra_includes.len());
    for raw in &req.extra_includes {
        if let Some(pat) = sanitize_literal_fragment(raw)
            && validate_poe2_regex_fragment(&pat)
            && !custom_incl.contains(&pat)
        {
            custom_incl.push(pat);
        }
    }

    let mut excl_pats: Vec<&str> = Vec::with_capacity(custom_excl.len() + candidates.len());
    let mut pos_pats: Vec<&str> = Vec::with_capacity(custom_incl.len() + candidates.len());
    let mut included_rules: Vec<&'static RegexRule> = Vec::with_capacity(candidates.len());
    let mut dropped_ids: Vec<&'static str> = Vec::new();
    let mut dropped_custom_count: usize = 0;
    let mut tracker = QueryLenTracker::default();

    fn try_add<'a>(
        excl: &mut Vec<&'a str>,
        pos: &mut Vec<&'a str>,
        tracker: &mut QueryLenTracker,
        is_exclude: bool,
        pat: &'a str,
        positive_match_all: bool,
        max_len: usize,
    ) -> bool {
        if is_exclude {
            if excl.contains(&pat) {
                return true;
            }
            if tracker.try_fit(true, pat, positive_match_all, max_len) {
                excl.push(pat);
                true
            } else {
                false
            }
        } else {
            if pos.contains(&pat) {
                return true;
            }
            if tracker.try_fit(false, pat, positive_match_all, max_len) {
                pos.push(pat);
                true
            } else {
                false
            }
        }
    }

    // Pack user custom danger exclusions first (always honored if they fit)
    for pat in &custom_excl {
        if !try_add(
            &mut excl_pats,
            &mut pos_pats,
            &mut tracker,
            true,
            pat.as_str(),
            req.positive_match_all,
            max_len,
        ) {
            dropped_custom_count += 1;
        }
    }

    // Pack built-in rules by descending priority (patterns are static & test-verified)
    for (_, rule) in candidates {
        debug_assert!(validate_poe2_regex_fragment(rule.pattern));
        if try_add(
            &mut excl_pats,
            &mut pos_pats,
            &mut tracker,
            rule.exclude,
            rule.pattern,
            req.positive_match_all,
            max_len,
        ) {
            included_rules.push(rule);
        } else {
            dropped_ids.push(rule.id);
        }
    }

    // Pack user custom positive includes if space remains
    for pat in &custom_incl {
        if !try_add(
            &mut excl_pats,
            &mut pos_pats,
            &mut tracker,
            false,
            pat.as_str(),
            req.positive_match_all,
            max_len,
        ) {
            dropped_custom_count += 1;
        }
    }

    let best_query = format_poe2_query(&excl_pats, &pos_pats, req.positive_match_all);
    let byte_len = best_query.len();
    debug_assert!(byte_len <= max_len && byte_len <= MAX_POE2_REGEX_LEN);

    let included_ids: Vec<&'static str> = included_rules.iter().map(|r| r.id).collect();
    let negative_count = excl_pats.len();
    let positive_count = pos_pats.len();
    let total_dropped = dropped_ids.len() + dropped_custom_count;
    let plain_summary = build_plain_summary(
        &included_rules,
        negative_count,
        positive_count,
        req.positive_match_all,
        byte_len,
        max_len,
        total_dropped,
    );

    CompiledRegex {
        mode: req.mode,
        regex: best_query,
        byte_len,
        max_len,
        remaining_chars: max_len.saturating_sub(byte_len),
        included_ids,
        dropped_ids,
        dropped_custom_count,
        positive_count,
        negative_count,
        plain_summary,
    }
}

fn summarize_labels(labels: &[&str], limit: usize) -> String {
    if labels.is_empty() {
        return String::new();
    }
    if labels.len() <= limit {
        labels.join(", ")
    } else {
        format!("{}...", labels[..limit].join(", "))
    }
}

fn build_plain_summary(
    included_rules: &[&'static RegexRule],
    negative_count: usize,
    positive_count: usize,
    positive_match_all: bool,
    byte_len: usize,
    max_len: usize,
    dropped_count: usize,
) -> String {
    if negative_count == 0 && positive_count == 0 {
        return format!("No filters selected (0/{max_len} chars)");
    }

    let neg_labels: Vec<&str> = included_rules
        .iter()
        .filter(|r| r.exclude)
        .map(|r| r.label)
        .collect();
    let pos_labels: Vec<&str> = included_rules
        .iter()
        .filter(|r| !r.exclude)
        .map(|r| r.label)
        .collect();

    let mut parts: Vec<String> = Vec::new();
    if negative_count > 0 {
        let noun = if negative_count == 1 { "mod" } else { "mods" };
        let preview = summarize_labels(&neg_labels, 3);
        if preview.is_empty() {
            parts.push(format!("Blocks {negative_count} {noun}"));
        } else {
            parts.push(format!("Blocks {negative_count} {noun} ({preview})"));
        }
    }
    if positive_count > 0 {
        let verb = if positive_match_all {
            "requires"
        } else {
            "matches"
        };
        let preview = summarize_labels(&pos_labels, 3);
        if parts.is_empty() {
            let cap_verb = if positive_match_all {
                "Requires"
            } else {
                "Matches"
            };
            let noun = if positive_count == 1 {
                "filter"
            } else {
                "filters"
            };
            if preview.is_empty() {
                parts.push(format!("{cap_verb} {positive_count} {noun}"));
            } else {
                parts.push(format!("{cap_verb} {positive_count} {noun} ({preview})"));
            }
        } else if preview.is_empty() {
            parts.push(format!("+ {verb} {positive_count} positive"));
        } else {
            parts.push(format!("+ {verb} {preview}"));
        }
    }

    let mut summary = format!("{} ({byte_len}/{max_len} chars)", parts.join(" "));
    if dropped_count > 0 {
        summary.push_str(&format!(" · {dropped_count} dropped ({max_len}-char cap)"));
    }
    summary
}

// =============================================================================
// Linear-Time Pure-Rust Thompson NFA PoE 2 Stash Regex Evaluator (Zero External Crates)
// =============================================================================

const MAX_REGEX_PARSE_DEPTH: usize = 64;
const MAX_REGEX_REPEAT_BOUND: usize = 64;
const MAX_NFA_STATES: usize = 4096;
const MAX_NFA_STEPS: usize = 50_000_000;

/// Evaluates a PoE 2 stash/vendor search string (space-separated AND clauses, quoted groups,
/// leading `!` negations, and case-insensitive regex fragments) against raw item text.
///
/// Uses a linear-time Thompson NFA (`O(|states| * |text|)`, zero backtracking) and fails closed
/// (`false`) if a clause fails to parse, exceeds nesting/state caps, or exhausts step budget.
pub fn matches_poe2_search_query(query: &str, item_text: &str) -> bool {
    let Some(tokens) = tokenize_poe2_query(query) else {
        return false;
    };
    if tokens.is_empty() {
        return true;
    }
    let mut scratch = NfaScratch::default();
    for (negated, pattern) in tokens {
        let Some(ast) = parse_regex_ast(pattern) else {
            return false;
        };
        let Some(nfa) = compile_nfa(&ast) else {
            return false;
        };
        let Some(found) = nfa.search_anywhere(item_text, &mut scratch) else {
            // Fail closed on step-budget exhaustion even for negated exclusion clauses.
            return false;
        };
        if negated {
            if found {
                return false;
            }
        } else if !found {
            return false;
        }
    }
    true
}

fn tokenize_poe2_query(query: &str) -> Option<Vec<(bool, &str)>> {
    let mut out = Vec::new();
    let bytes = query.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let mut negated = false;
        if bytes[i] == b'!' {
            negated = true;
            i += 1;
        }
        if i < len && bytes[i] == b'"' {
            i += 1;
            let start = i;
            while i < len && bytes[i] != b'"' {
                i += 1;
            }
            let mut inner = &query[start..i];
            if i < len && bytes[i] == b'"' {
                i += 1;
            }
            if !negated && let Some(stripped) = inner.strip_prefix('!') {
                negated = true;
                inner = stripped;
            }
            if inner.is_empty() {
                if negated {
                    return None;
                }
            } else {
                out.push((negated, inner));
            }
        } else {
            let start = i;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let tok = &query[start..i];
            if tok.is_empty() {
                if negated {
                    return None;
                }
            } else {
                out.push((negated, tok));
            }
        }
    }
    Some(out)
}

#[derive(Debug, Clone, Copy)]
enum CharClassItem {
    Range(char, char),
    Digit,
    Word,
    Space,
}

impl CharClassItem {
    #[inline]
    fn matches(self, ch: char) -> bool {
        match self {
            CharClassItem::Range(lo, hi) => ch >= lo && ch <= hi,
            CharClassItem::Digit => ch.is_ascii_digit(),
            CharClassItem::Word => ch.is_ascii_alphanumeric() || ch == '_',
            CharClassItem::Space => ch.is_ascii_whitespace(),
        }
    }
}

#[derive(Debug, Clone)]
enum CharMatcher {
    AnyNonNewline,
    Literal(char),
    Digit,
    Word,
    Space,
    Class {
        negated: bool,
        items: Vec<CharClassItem>,
    },
}

impl CharMatcher {
    #[inline]
    fn matches(&self, ch: char) -> bool {
        match self {
            CharMatcher::AnyNonNewline => ch != '\n' && ch != '\r',
            CharMatcher::Literal(expected) => ch == *expected,
            CharMatcher::Digit => ch.is_ascii_digit(),
            CharMatcher::Word => ch.is_ascii_alphanumeric() || ch == '_',
            CharMatcher::Space => ch.is_ascii_whitespace(),
            CharMatcher::Class { negated, items } => {
                let hit = items.iter().any(|item| item.matches(ch));
                if *negated { !hit } else { hit }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum RegexNode {
    Alt(Vec<RegexNode>),
    Seq(Vec<RegexNode>),
    Atom(CharMatcher),
    Repeat {
        node: Box<RegexNode>,
        min: usize,
        max: Option<usize>,
    },
}

struct RegexParser<'a> {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    _src: &'a str,
}

impl<'a> RegexParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            chars: src.chars().collect(),
            pos: 0,
            depth: 0,
            _src: src,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alt(&mut self) -> Option<RegexNode> {
        if self.depth >= MAX_REGEX_PARSE_DEPTH {
            return None;
        }
        self.depth += 1;
        let res = (|| {
            let mut branches = vec![self.parse_seq()?];
            while self.peek() == Some('|') {
                self.next();
                branches.push(self.parse_seq()?);
            }
            if branches.len() == 1 {
                Some(branches.pop().unwrap())
            } else {
                Some(RegexNode::Alt(branches))
            }
        })();
        self.depth -= 1;
        res
    }

    fn parse_seq(&mut self) -> Option<RegexNode> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            let atom = self.parse_quantified()?;
            items.push(atom);
        }
        if items.is_empty() {
            return None;
        }
        if items.len() == 1 {
            Some(items.pop().unwrap())
        } else {
            Some(RegexNode::Seq(items))
        }
    }

    fn parse_quantified(&mut self) -> Option<RegexNode> {
        let base = self.parse_atom()?;
        match self.peek() {
            Some('*') => {
                self.next();
                Some(RegexNode::Repeat {
                    node: Box::new(base),
                    min: 0,
                    max: None,
                })
            }
            Some('+') => {
                self.next();
                Some(RegexNode::Repeat {
                    node: Box::new(base),
                    min: 1,
                    max: None,
                })
            }
            Some('?') => {
                self.next();
                Some(RegexNode::Repeat {
                    node: Box::new(base),
                    min: 0,
                    max: Some(1),
                })
            }
            Some('{') => {
                let save = self.pos;
                self.next();
                let mut lo = String::new();
                while let Some(c) = self.peek()
                    && c.is_ascii_digit()
                {
                    lo.push(c);
                    self.next();
                }
                let Ok(min) = lo.parse::<usize>() else {
                    self.pos = save;
                    return Some(base);
                };
                let max = if self.peek() == Some(',') {
                    self.next();
                    let mut hi = String::new();
                    while let Some(c) = self.peek()
                        && c.is_ascii_digit()
                    {
                        hi.push(c);
                        self.next();
                    }
                    if hi.is_empty() {
                        None
                    } else {
                        Some(hi.parse::<usize>().ok()?)
                    }
                } else {
                    Some(min)
                };
                if self.next() != Some('}') {
                    return None;
                }
                if min > MAX_REGEX_REPEAT_BOUND {
                    return None;
                }
                if let Some(m) = max
                    && (m < min || m > MAX_REGEX_REPEAT_BOUND)
                {
                    return None;
                }
                Some(RegexNode::Repeat {
                    node: Box::new(base),
                    min,
                    max,
                })
            }
            _ => Some(base),
        }
    }

    fn parse_atom(&mut self) -> Option<RegexNode> {
        let ch = self.next()?;
        match ch {
            '*' | '+' | '?' | ')' | ']' => None,
            '.' => Some(RegexNode::Atom(CharMatcher::AnyNonNewline)),
            '(' => {
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return None;
                }
                Some(inner)
            }
            '[' => self.parse_char_class(),
            '\\' => {
                let esc = self.next()?;
                let matcher = match esc {
                    'd' => CharMatcher::Digit,
                    'w' => CharMatcher::Word,
                    's' => CharMatcher::Space,
                    other => CharMatcher::Literal(other.to_ascii_lowercase()),
                };
                Some(RegexNode::Atom(matcher))
            }
            other => Some(RegexNode::Atom(CharMatcher::Literal(
                other.to_ascii_lowercase(),
            ))),
        }
    }

    fn parse_char_class_atom(&mut self, ch: char) -> Option<CharClassItem> {
        if ch == '\\' {
            let esc = self.next()?;
            match esc {
                'd' => Some(CharClassItem::Digit),
                'w' => Some(CharClassItem::Word),
                's' => Some(CharClassItem::Space),
                other => {
                    let c = other.to_ascii_lowercase();
                    Some(CharClassItem::Range(c, c))
                }
            }
        } else {
            let c = ch.to_ascii_lowercase();
            Some(CharClassItem::Range(c, c))
        }
    }

    fn parse_char_class(&mut self) -> Option<RegexNode> {
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(ch) = self.next() {
            if ch == ']' {
                if items.is_empty() {
                    return None;
                }
                return Some(RegexNode::Atom(CharMatcher::Class { negated, items }));
            }
            let first = self.parse_char_class_atom(ch)?;
            if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                let CharClassItem::Range(lo, _) = first else {
                    return None;
                };
                self.next();
                let second_raw = self.next()?;
                let CharClassItem::Range(hi, _) = self.parse_char_class_atom(second_raw)? else {
                    return None;
                };
                if lo <= hi {
                    items.push(CharClassItem::Range(lo, hi));
                } else {
                    items.push(CharClassItem::Range(hi, lo));
                }
            } else {
                items.push(first);
            }
        }
        None
    }
}

fn parse_regex_ast(pat: &str) -> Option<RegexNode> {
    let mut parser = RegexParser::new(pat);
    let node = parser.parse_alt()?;
    if parser.pos == parser.chars.len() {
        Some(node)
    } else {
        None
    }
}

enum NfaState {
    Match,
    Char { matcher: CharMatcher, next: usize },
    Split(usize, usize),
}

struct Nfa {
    states: Vec<NfaState>,
    start: usize,
}

#[derive(Default)]
struct NfaScratch {
    cur: Vec<usize>,
    next: Vec<usize>,
    eps_stack: Vec<usize>,
    visited_epoch: Vec<u32>,
    epoch: u32,
}

fn push_nfa_state(states: &mut Vec<NfaState>, st: NfaState) -> Option<usize> {
    if states.len() >= MAX_NFA_STATES {
        return None;
    }
    let idx = states.len();
    states.push(st);
    Some(idx)
}

fn compile_nfa_node(states: &mut Vec<NfaState>, node: &RegexNode, next: usize) -> Option<usize> {
    match node {
        RegexNode::Atom(m) => push_nfa_state(
            states,
            NfaState::Char {
                matcher: m.clone(),
                next,
            },
        ),
        RegexNode::Seq(items) => {
            let mut cur_next = next;
            for item in items.iter().rev() {
                cur_next = compile_nfa_node(states, item, cur_next)?;
            }
            Some(cur_next)
        }
        RegexNode::Alt(branches) => {
            let mut entries = Vec::with_capacity(branches.len());
            for br in branches {
                entries.push(compile_nfa_node(states, br, next)?);
            }
            let mut acc = entries.pop()?;
            while let Some(e) = entries.pop() {
                acc = push_nfa_state(states, NfaState::Split(e, acc))?;
            }
            Some(acc)
        }
        RegexNode::Repeat {
            node: inner,
            min,
            max,
        } => {
            let mut cur_next = match *max {
                None => {
                    let loop_split = push_nfa_state(states, NfaState::Split(0, next))?;
                    let body = compile_nfa_node(states, inner, loop_split)?;
                    states[loop_split] = NfaState::Split(body, next);
                    loop_split
                }
                Some(hi) => {
                    let opt_count = hi.saturating_sub(*min);
                    let mut tail = next;
                    for _ in 0..opt_count {
                        let body = compile_nfa_node(states, inner, tail)?;
                        tail = push_nfa_state(states, NfaState::Split(body, tail))?;
                    }
                    tail
                }
            };
            for _ in 0..*min {
                cur_next = compile_nfa_node(states, inner, cur_next)?;
            }
            Some(cur_next)
        }
    }
}

fn compile_nfa(node: &RegexNode) -> Option<Nfa> {
    let mut states = Vec::with_capacity(32);
    states.push(NfaState::Match);
    let start = compile_nfa_node(&mut states, node, 0)?;
    Some(Nfa { states, start })
}

impl Nfa {
    /// Linear-time unanchored Thompson NFA search over `item_text` (case-insensitive ASCII).
    /// Returns `Some(true)` on match, `Some(false)` on non-match, or `None` if `MAX_NFA_STEPS`
    /// is exhausted (allowing callers to fail closed).
    fn search_anywhere(&self, item_text: &str, scratch: &mut NfaScratch) -> Option<bool> {
        let num_states = self.states.len();
        if scratch.visited_epoch.len() < num_states {
            scratch.visited_epoch.resize(num_states, 0);
        }
        scratch.cur.clear();
        scratch.next.clear();
        scratch.eps_stack.clear();

        let mut steps = 0usize;

        let next_epoch = |scratch: &mut NfaScratch| -> u32 {
            if scratch.epoch == u32::MAX {
                scratch.visited_epoch[..num_states].fill(0);
                scratch.epoch = 1;
            } else {
                scratch.epoch += 1;
            }
            scratch.epoch
        };

        // Helper: iterative epsilon-closure insertion into `dst` (guaranteed cycle-safe via visited_epoch).
        let add_state = |states: &[NfaState],
                         start_s: usize,
                         dst: &mut Vec<usize>,
                         eps_stack: &mut Vec<usize>,
                         visited_epoch: &mut [u32],
                         epoch: u32,
                         steps: &mut usize|
         -> Option<bool> {
            eps_stack.push(start_s);
            while let Some(s) = eps_stack.pop() {
                if visited_epoch[s] == epoch {
                    continue;
                }
                visited_epoch[s] = epoch;
                *steps += 1;
                if *steps > MAX_NFA_STEPS {
                    eps_stack.clear();
                    return None;
                }
                match states[s] {
                    NfaState::Match => {
                        eps_stack.clear();
                        return Some(true);
                    }
                    NfaState::Split(a, b) => {
                        eps_stack.push(b);
                        eps_stack.push(a);
                    }
                    NfaState::Char { .. } => {
                        dst.push(s);
                    }
                }
            }
            Some(false)
        };

        let e0 = next_epoch(scratch);
        if add_state(
            &self.states,
            self.start,
            &mut scratch.cur,
            &mut scratch.eps_stack,
            &mut scratch.visited_epoch,
            e0,
            &mut steps,
        )? {
            return Some(true);
        }

        for raw_ch in item_text.chars() {
            let ch = raw_ch.to_ascii_lowercase();
            let ep = next_epoch(scratch);
            scratch.next.clear();

            for &s in &scratch.cur {
                if let NfaState::Char { matcher, next } = &self.states[s]
                    && matcher.matches(ch)
                    && add_state(
                        &self.states,
                        *next,
                        &mut scratch.next,
                        &mut scratch.eps_stack,
                        &mut scratch.visited_epoch,
                        ep,
                        &mut steps,
                    )?
                {
                    return Some(true);
                }
            }

            // Unanchored search: allow a fresh match starting after this character.
            if add_state(
                &self.states,
                self.start,
                &mut scratch.next,
                &mut scratch.eps_stack,
                &mut scratch.visited_epoch,
                ep,
                &mut steps,
            )? {
                return Some(true);
            }

            std::mem::swap(&mut scratch.cur, &mut scratch.next);
        }

        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_rules_have_valid_patterns_and_unique_ids() {
        let mut ids = HashSet::new();
        for rule in RULES {
            assert!(ids.insert(rule.id), "duplicate rule id: {}", rule.id);
            assert!(!rule.label.is_empty());
            assert!(!rule.plain_tip.is_empty());
            assert!(
                validate_poe2_regex_fragment(rule.pattern),
                "invalid PoE 2 regex fragment for {}: {}",
                rule.id,
                rule.pattern
            );
        }
    }

    #[test]
    fn every_mode_compiles_and_obeys_hard_250_byte_invariant_when_all_rules_enabled() {
        for &mode in RegexMode::ALL {
            let all_rules = rules_for_mode(mode);
            assert!(!all_rules.is_empty(), "mode {:?} has no rules", mode);

            let req = RegexCompileRequest {
                mode,
                selected_ids: all_rules.iter().map(|r| r.id.to_string()).collect(),
                positive_match_all: false,
                extra_excludes: Vec::new(),
                extra_includes: Vec::new(),
                max_len: MAX_POE2_REGEX_LEN,
            };
            let compiled = compile_regex(&req);
            assert!(
                compiled.regex.len() <= MAX_POE2_REGEX_LEN,
                "mode {:?} exceeded 250 bytes: {} ({})",
                mode,
                compiled.regex.len(),
                compiled.regex
            );
            assert_eq!(compiled.byte_len, compiled.regex.len());
            assert_eq!(
                compiled.remaining_chars,
                MAX_POE2_REGEX_LEN - compiled.byte_len
            );
            assert!(!compiled.included_ids.is_empty());
            assert!(!compiled.plain_summary.is_empty());
        }

        // Waystones with ALL 31 rules enabled MUST overflow 250 bytes, drop lower-priority
        // rules cleanly, and keep the highest-priority bricks (-Max Res, Ele Pen, No Regen).
        let ws_all = rules_for_mode(RegexMode::Waystones);
        let ws_compiled = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: ws_all.iter().map(|r| r.id.to_string()).collect(),
            positive_match_all: true,
            ..Default::default()
        });
        assert!(ws_compiled.byte_len <= MAX_POE2_REGEX_LEN);
        assert!(
            !ws_compiled.dropped_ids.is_empty(),
            "enabling all 31 waystone rules should exercise priority truncation"
        );
        assert!(ws_compiled.included_ids.contains(&"ws_minus_max_res"));
        assert!(ws_compiled.included_ids.contains(&"ws_ele_pen"));
        assert!(ws_compiled.included_ids.contains(&"ws_no_regen"));
        assert!(ws_compiled.plain_summary.contains("dropped"));
        assert_eq!(
            ws_compiled.included_ids.len() + ws_compiled.dropped_ids.len(),
            ws_all.len()
        );
    }

    #[test]
    fn auto_seed_differentiates_armour_vs_ci_es_vs_evasion_builds() {
        let mut armour_stats = HashMap::new();
        armour_stats.insert("Life".into(), 3200.0);
        armour_stats.insert("Armour".into(), 18000.0);
        armour_stats.insert("PhysicalDamageReduction".into(), 48.0);
        armour_stats.insert("LifeRegenRecovery".into(), 180.0);
        armour_stats.insert("EffectiveBlockChance".into(), 65.0);
        armour_stats.insert("FireResistOverCap".into(), 30.0);
        armour_stats.insert("ColdResistOverCap".into(), 30.0);
        armour_stats.insert("LightningResistOverCap".into(), 30.0);
        armour_stats.insert("ChaosResist".into(), -20.0);

        let armour_ctx = BuildRegexContext::from_build_state(&armour_stats, 90, None, &[]);
        let armour_req = default_selection_for_build(RegexMode::Waystones, &armour_ctx);
        assert!(
            armour_req
                .selected_ids
                .iter()
                .any(|id| id == "ws_less_armour")
        );
        assert!(
            armour_req
                .selected_ids
                .iter()
                .any(|id| id == "ws_less_block")
        );
        assert!(armour_req.selected_ids.iter().any(|id| id == "ws_no_regen"));
        assert!(
            armour_req
                .selected_ids
                .iter()
                .any(|id| id == "ws_extra_chaos")
        );
        assert!(
            !armour_req
                .selected_ids
                .iter()
                .any(|id| id == "ws_less_evasion")
        );
        assert!(!armour_req.selected_ids.iter().any(|id| id == "ws_less_es"));

        let mut ci_stats = HashMap::new();
        ci_stats.insert("Life".into(), 1.0);
        ci_stats.insert("EnergyShield".into(), 9500.0);
        ci_stats.insert("FireResistOverCap".into(), 25.0);
        ci_stats.insert("ColdResistOverCap".into(), 25.0);
        ci_stats.insert("LightningResistOverCap".into(), 25.0);
        ci_stats.insert("ChaosResist".into(), 100.0);

        let ci_ctx = BuildRegexContext::from_build_state(&ci_stats, 94, None, &[]);
        assert!(ci_ctx.defense.chaos_inoculation);
        let ci_req = default_selection_for_build(RegexMode::Waystones, &ci_ctx);
        assert!(ci_req.selected_ids.iter().any(|id| id == "ws_less_es"));
        assert!(
            ci_req
                .selected_ids
                .iter()
                .any(|id| id == "ws_burning_ground")
        );
        assert!(!ci_req.selected_ids.iter().any(|id| id == "ws_less_armour"));
        assert!(!ci_req.selected_ids.iter().any(|id| id == "ws_less_evasion"));
        assert!(!ci_req.selected_ids.iter().any(|id| id == "ws_extra_chaos"));

        let mut eva_stats = HashMap::new();
        eva_stats.insert("Life".into(), 2400.0);
        eva_stats.insert("Evasion".into(), 16000.0);
        eva_stats.insert("LifeLeechRateTotal".into(), 400.0);
        eva_stats.insert("ChaosResist".into(), 45.0);

        let eva_ctx = BuildRegexContext::from_build_state(&eva_stats, 88, None, &[]);
        let eva_req = default_selection_for_build(RegexMode::Waystones, &eva_ctx);
        assert!(
            eva_req
                .selected_ids
                .iter()
                .any(|id| id == "ws_less_evasion")
        );
        assert!(eva_req.selected_ids.iter().any(|id| id == "ws_no_leech"));
        assert!(!eva_req.selected_ids.iter().any(|id| id == "ws_less_armour"));
        assert!(!eva_req.selected_ids.iter().any(|id| id == "ws_less_es"));
        assert!(!eva_req.selected_ids.iter().any(|id| id == "ws_extra_chaos"));
    }

    #[test]
    fn compiled_waystone_regex_matches_real_poe2_waystones_accurately() {
        let mut armour_stats = HashMap::new();
        armour_stats.insert("Life".into(), 3000.0);
        armour_stats.insert("Armour".into(), 15000.0);
        armour_stats.insert("FireResistOverCap".into(), 30.0);
        armour_stats.insert("ColdResistOverCap".into(), 30.0);
        armour_stats.insert("LightningResistOverCap".into(), 30.0);

        let ctx = BuildRegexContext::from_build_state(&armour_stats, 90, None, &[]);
        let mut req = default_selection_for_build(RegexMode::Waystones, &ctx);
        req.selected_ids.push("ws_juice_pack".into());
        req.selected_ids.push("ws_juice_rares".into());
        req.positive_match_all = true;

        let compiled = compile_regex(&req);
        assert!(compiled.byte_len <= MAX_POE2_REGEX_LEN);
        assert!(compiled.regex.starts_with("\"!"));

        let good_juiced_ws = "\
Item Class: Waystones
Rarity: Rare
Gilded Path
Waystone (Tier 15)
--------
Waystone Tier: 15
Item Rarity: +65% (augmented)
Monster Pack Size: +24% (augmented)
Waystone Drop Chance: +180% (augmented)
--------
Monsters take 35% reduced Extra Damage from Critical Hits
Monsters have +30% to Maximum Elemental Resistances
30% increased Rare Monsters";

        // Safe juiced map (including defensive crit & monster max res!) MUST match!
        assert!(
            matches_poe2_search_query(&compiled.regex, good_juiced_ws),
            "expected safe juiced waystone to match regex: {}",
            compiled.regex
        );

        let brick_armour_ws = "\
Item Class: Waystones
Rarity: Rare
Shattered Vault
Waystone (Tier 15)
--------
Monster Pack Size: +24% (augmented)
--------
Players have 40% less Armour
30% increased Rare Monsters";
        assert!(
            !matches_poe2_search_query(&compiled.regex, brick_armour_ws),
            "less armour waystone must be excluded"
        );

        let brick_max_res_ws = "\
Item Class: Waystones
Rarity: Rare
Doom Path
Waystone (Tier 15)
--------
Monster Pack Size: +20% (augmented)
--------
-12% maximum Player Resistances
30% increased Rare Monsters";
        assert!(!matches_poe2_search_query(
            &compiled.regex,
            brick_max_res_ws
        ));

        let brick_crit_ws = "\
Item Class: Waystones
Rarity: Rare
Fatal Spire
Waystone (Tier 15)
--------
Monster Pack Size: +20% (augmented)
--------
Monsters have 300% increased Critical Hit Chance
30% increased Rare Monsters";
        assert!(!matches_poe2_search_query(&compiled.regex, brick_crit_ws));

        let missing_rare_monsters_ws = "\
Item Class: Waystones
Rarity: Rare
Dry Field
Waystone (Tier 15)
--------
Monster Pack Size: +20% (augmented)
--------
35% increased Gold found in this Area";
        assert!(
            !matches_poe2_search_query(&compiled.regex, missing_rare_monsters_ws),
            "positive_match_all requires both Pack Size and Rare Monsters"
        );
    }

    #[test]
    fn compiled_tablet_relic_and_vendor_regexes_match_real_poe2_items() {
        // 1. Precursor Tablet regex (Item Rarity must NOT false-match "Rarity: Magic"!)
        let tab_compiled = compile_regex(&RegexCompileRequest {
            mode: RegexMode::PrecursorTablets,
            selected_ids: vec![
                "tab_quant".into(),
                "tab_rarity".into(),
                "tab_no_burning".into(),
            ],
            ..Default::default()
        });
        assert!(tab_compiled.byte_len <= MAX_POE2_REGEX_LEN);

        let good_tablet = "\
Item Class: Tablet
Rarity: Magic
Bountiful Breach Precursor Tablet
--------
9 Maps in Range contain a Breach (implicit)
--------
7% increased Quantity of Items found in your Maps";
        let junk_magic_tablet = "\
Item Class: Tablet
Rarity: Magic
Precursor Tablet of Gold
--------
5 Maps in Range are Irradiated (implicit)
--------
14% increased Gold found in your Maps";
        let burning_tablet = "\
Item Class: Tablet
Rarity: Magic
Bountiful Precursor Tablet
--------
7% increased Quantity of Items found in your Maps
Maps in Range have patches of Burning Ground";

        assert!(matches_poe2_search_query(&tab_compiled.regex, good_tablet));
        assert!(
            !matches_poe2_search_query(&tab_compiled.regex, junk_magic_tablet),
            "Rarity: Magic header must not false-match tab_rarity"
        );
        assert!(!matches_poe2_search_query(
            &tab_compiled.regex,
            burning_tablet
        ));

        // 2. Sekhema Relic regex
        let rel_compiled = compile_regex(&RegexCompileRequest {
            mode: RegexMode::SekhemaRelics,
            selected_ids: vec![
                "rel_honour_res".into(),
                "rel_merchant".into(),
                "rel_no_traps".into(),
            ],
            ..Default::default()
        });
        let good_relic = "\
Item Class: Relics
Rarity: Magic
Sanctified Urn Relic of the Merchant
--------
+36% to Honour Resistance
The Merchant has 2 additional Choices";
        let trap_relic = "\
Item Class: Relics
Rarity: Magic
Urn Relic of Warding
--------
+22% to Honour Resistance
Traps deal 15% reduced Damage";
        assert!(matches_poe2_search_query(&rel_compiled.regex, good_relic));
        assert!(!matches_poe2_search_query(&rel_compiled.regex, trap_relic));

        // 3. Vendor Gear regex auto-seeded for leveling Deadeye (Bow + MS + Sockets/Quality)
        let lvl_ctx = BuildRegexContext {
            defense: DefenseProfile {
                has_stats: true,
                evasion: true,
                ..Default::default()
            },
            char_level: 28,
            archetype_tags: vec!["Deadeye".into(), "Lightning Arrow".into(), "Bow".into()],
            extra_danger_mods: Vec::new(),
        };
        let ven_req = default_selection_for_build(RegexMode::VendorGear, &lvl_ctx);
        let ven_compiled = compile_regex(&ven_req);
        assert!(ven_compiled.byte_len <= MAX_POE2_REGEX_LEN);
        assert!(ven_compiled.included_ids.contains(&"ven_ms"));
        assert!(ven_compiled.included_ids.contains(&"ven_sockets"));
        assert!(ven_compiled.included_ids.contains(&"ven_wep_bow"));

        let vendor_boots = "\
Item Class: Boots
Rarity: Magic
Laced Boots of the Gazelle
--------
15% increased Movement Speed";
        let vendor_trash = "\
Item Class: Helmets
Rarity: Normal
Iron Greathelm
--------
Armour: 42";
        assert!(matches_poe2_search_query(&ven_compiled.regex, vendor_boots));
        assert!(!matches_poe2_search_query(
            &ven_compiled.regex,
            vendor_trash
        ));
    }

    #[test]
    fn custom_danger_mods_are_escaped_and_enforced_within_budget() {
        let req = RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_minus_max_res".into()],
            extra_excludes: vec!["+25% (chaos) \"quoted\"".into()],
            ..Default::default()
        };
        let compiled = compile_regex(&req);
        assert!(compiled.byte_len <= MAX_POE2_REGEX_LEN);
        assert!(!compiled.regex.contains("\"\""));
        assert!(!matches_poe2_search_query(
            &compiled.regex,
            "Monsters gain +25% (chaos) quoted"
        ));
    }

    #[test]
    fn tricky_poe2_mod_distinctions_avoid_false_positives() {
        // 1. ws_less_es blocks less Maximum ES & less ES recharge, NOT monster extra ES
        //    and NOT "less Recovery Rate of Life and Energy Shield" (belongs to ws_less_recovery!)
        let es_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_less_es".into()],
            ..Default::default()
        });
        assert!(!matches_poe2_search_query(
            &es_q.regex,
            "Players have 40% less Maximum Energy Shield"
        ));
        assert!(!matches_poe2_search_query(
            &es_q.regex,
            "Players have 50% less Energy Shield Recharge Rate"
        ));
        assert!(matches_poe2_search_query(
            &es_q.regex,
            "Monsters gain 30% of Maximum Life as Extra Maximum Energy Shield"
        ));
        assert!(
            matches_poe2_search_query(
                &es_q.regex,
                "Players have 40% less Recovery Rate of Life and Energy Shield"
            ),
            "ws_less_es must not false-match less Recovery Rate of Life and Energy Shield"
        );

        // 2. ws_juice_rarity matches Item Rarity / Rarity of Items, NOT "Rarity: Rare"
        let rar_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_juice_rarity".into()],
            ..Default::default()
        });
        assert!(matches_poe2_search_query(&rar_q.regex, "Item Rarity: +65%"));
        assert!(matches_poe2_search_query(
            &rar_q.regex,
            "25% increased Rarity of Items found in this Area"
        ));
        assert!(!matches_poe2_search_query(
            &rar_q.regex,
            "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)"
        ));

        // 3. ws_juice_revives matches >= 1 revive and rejects 0 revives
        let rev_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_juice_revives".into()],
            ..Default::default()
        });
        assert!(matches_poe2_search_query(
            &rev_q.regex,
            "Revives Available: 2"
        ));
        assert!(!matches_poe2_search_query(
            &rev_q.regex,
            "Revives Available: 0"
        ));

        // 4. ws_burning_ground & tab_no_burning block Burning/Ignited Ground without false-matching
        //    unrelated "Ignited" rare names/mods or Chilled/Shocked Ground
        let burn_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_burning_ground".into()],
            ..Default::default()
        });
        assert!(!matches_poe2_search_query(
            &burn_q.regex,
            "Area has patches of Burning Ground"
        ));
        assert!(!matches_poe2_search_query(
            &burn_q.regex,
            "Area has patches of Ignited Ground"
        ));
        assert!(matches_poe2_search_query(
            &burn_q.regex,
            "Area has patches of Chilled Ground"
        ));
        assert!(matches_poe2_search_query(
            &burn_q.regex,
            "Area has patches of Shocked Ground"
        ));
        assert!(
            matches_poe2_search_query(&burn_q.regex, "Ignited Path\nWaystone (Tier 15)"),
            "ws_burning_ground must not false-match 'Ignited' without 'Ground'"
        );
        let tab_burn_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::PrecursorTablets,
            selected_ids: vec!["tab_no_burning".into()],
            ..Default::default()
        });
        assert!(!matches_poe2_search_query(
            &tab_burn_q.regex,
            "Maps in Range have patches of Ignited Ground"
        ));
        assert!(matches_poe2_search_query(
            &tab_burn_q.regex,
            "Ignited Enemies in your Maps take 10% increased Damage"
        ));

        // 4b. ws_armour_break covers both "Break Armour" and "Armour Break" phrasings
        let ab_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_armour_break".into()],
            ..Default::default()
        });
        assert!(!matches_poe2_search_query(
            &ab_q.regex,
            "Monsters Break Armour equal to 50% of Physical Damage dealt"
        ));
        assert!(!matches_poe2_search_query(
            &ab_q.regex,
            "Hits against Players apply Armour Break"
        ));
        assert!(matches_poe2_search_query(
            &ab_q.regex,
            "Monsters have 40% increased Armour"
        ));

        // 4c. ws_monster_speed covers Attack, Cast, and Movement Speed cleanly within <= 250 bytes
        let spd_q = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_monster_speed".into()],
            ..Default::default()
        });
        assert!(spd_q.byte_len <= MAX_POE2_REGEX_LEN);
        assert!(!matches_poe2_search_query(
            &spd_q.regex,
            "Monsters have 25% increased Attack and Cast Speed"
        ));
        assert!(!matches_poe2_search_query(
            &spd_q.regex,
            "25% increased Monster Attack Speed"
        ));
        assert!(!matches_poe2_search_query(
            &spd_q.regex,
            "25% increased Monster Cast Speed"
        ));
        assert!(!matches_poe2_search_query(
            &spd_q.regex,
            "25% increased Monster Movement Speed"
        ));
        assert!(matches_poe2_search_query(
            &spd_q.regex,
            "Dark Spire\nWaystone (Tier 15)\nMonster Pack Size: +24%"
        ));

        // 5. Explicit max_len > 250 is still clamped to MAX_POE2_REGEX_LEN (250)
        let ws_all = rules_for_mode(RegexMode::Waystones);
        let clamped = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: ws_all.iter().map(|r| r.id.to_string()).collect(),
            positive_match_all: true,
            max_len: 999,
            ..Default::default()
        });
        assert_eq!(clamped.max_len, MAX_POE2_REGEX_LEN);
        assert!(clamped.byte_len <= MAX_POE2_REGEX_LEN);
    }

    #[test]
    fn default_selection_covers_all_modes_for_endgame_ci_caster() {
        let mut ci_stats = HashMap::new();
        ci_stats.insert("Life".into(), 1.0);
        ci_stats.insert("EnergyShield".into(), 8200.0);
        let ctx = BuildRegexContext {
            defense: DefenseProfile::from_base_stats(&ci_stats),
            char_level: 92,
            archetype_tags: vec!["Stormweaver".into(), "Spark".into(), "Shock".into()],
            extra_danger_mods: Vec::new(),
        };

        for &mode in RegexMode::ALL {
            let req = default_selection_for_build(mode, &ctx);
            let compiled = compile_regex(&req);
            assert!(compiled.byte_len > 0 && compiled.byte_len <= MAX_POE2_REGEX_LEN);
        }

        let tab_req = default_selection_for_build(RegexMode::PrecursorTablets, &ctx);
        assert!(tab_req.selected_ids.iter().any(|id| id == "tab_no_burning"));

        let rel_req = default_selection_for_build(RegexMode::SekhemaRelics, &ctx);
        assert!(
            rel_req
                .selected_ids
                .iter()
                .any(|id| id == "rel_relic_quant")
        );

        let ven_req = default_selection_for_build(RegexMode::VendorGear, &ctx);
        assert!(ven_req.selected_ids.iter().any(|id| id == "ven_es"));
        assert!(ven_req.selected_ids.iter().any(|id| id == "ven_wep_wand"));
        assert!(!ven_req.selected_ids.iter().any(|id| id == "ven_sockets"));
    }

    #[test]
    fn thompson_nfa_catches_bottom_brick_on_long_alt_ctrl_c_waystone_and_resists_dos_and_deep_nesting()
     {
        // 1. Realistic long Alt+Ctrl+C 8-mod Waystone (>1,800 chars) with brick at the very bottom:
        //    previously exhausted the 50,000-tick backtracking budget and failed open (`true`)!
        let all_excl: Vec<String> = rules_for_mode(RegexMode::Waystones)
            .iter()
            .filter(|r| r.exclude)
            .map(|r| r.id.to_string())
            .collect();
        let compiled = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: all_excl,
            ..Default::default()
        });
        assert!(compiled.included_ids.contains(&"ws_minus_max_res"));
        let long_alt_ctrl_c_waystone = "\
Item Class: Waystones
Rarity: Rare
Cataclysmic Labyrinth
Waystone (Tier 15)
--------
Waystone Tier: 15
Item Rarity: +92% (augmented)
Monster Pack Size: +36% (augmented)
Waystone Drop Chance: +245% (augmented)
Revives Available: 2
--------
Item Level: 82
--------
{ Prefix Modifier \"Overwhelming\" (Tier: 1) — Damage }
Monsters deal 38(35-40)% increased Damage
(Monsters deal increased Hit and Ailment Damage in this Area)
{ Prefix Modifier \"Armoured\" (Tier: 1) — Defences }
Monsters have 50(40-50)% increased Armour
(Armour mitigates Physical Damage from Hits taken by Monsters)
{ Prefix Modifier \"Fecund\" (Tier: 1) — Life }
Monsters have 45(40-49)% increased Maximum Life
(Monsters in this Area have higher Maximum Life pools)
{ Prefix Modifier \"Bountiful\" (Tier: 1) — Drop }
35(30-40)% increased Rare Monsters
(Increases the number of Rare Monster packs spawned in this Area)
{ Suffix Modifier \"of Warding\" (Tier: 1) — Defences }
Monsters have +30(25-30)% to Maximum Elemental Resistances
(Elemental Resistances reduce Fire, Cold, and Lightning Damage taken)
{ Suffix Modifier \"of Resilience\" (Tier: 1) — Defences }
Monsters take 35(30-40)% reduced Extra Damage from Critical Hits
(Critical Hits deal reduced bonus damage against Monsters in this Area)
{ Suffix Modifier \"of Wealth\" (Tier: 1) — Drop }
40(35-45)% increased Gold found in this Area
(Monsters and Chests drop additional Gold in this Area)
{ Suffix Modifier \"of Exposure\" (Tier: 1) — Elemental, Resistance }
-12(-15--10)% maximum Player Resistances
(Reduces your maximum Fire, Cold, Lightning, and Chaos Resistances)";
        assert!(long_alt_ctrl_c_waystone.len() > 1400);
        assert!(
            !matches_poe2_search_query(&compiled.regex, long_alt_ctrl_c_waystone),
            "NFA must NEVER fail open on long Alt+Ctrl+C 8-mod Waystone with bottom -max res brick!"
        );

        // Removing the brick line must pass cleanly
        let safe_long = long_alt_ctrl_c_waystone.replace(
            "-12(-15--10)% maximum Player Resistances",
            "20% increased Pack Size",
        );
        assert!(matches_poe2_search_query(&compiled.regex, &safe_long));

        // 2. Quadratic `.*` DoS immunity: 50 KB haystack completes in linear time (~milliseconds)
        let mut huge_line = String::with_capacity(50_010);
        huge_line.push('a');
        for _ in 0..50_000 {
            huge_line.push('x');
        }
        assert!(!matches_poe2_search_query("a.*z", &huge_line));
        huge_line.push('z');
        assert!(matches_poe2_search_query("a.*z", &huge_line));

        // 3. Deep nesting recursion cap (<= 64) prevents stack overflow & fails closed even when negated
        let deep = format!("{}a{}", "(".repeat(200), ")".repeat(200));
        assert!(!validate_poe2_regex_fragment(&deep));
        assert!(!matches_poe2_search_query(&deep, "a"));
        assert!(!matches_poe2_search_query(&format!("!{deep}"), "b"));

        // 4. Excessive repeat bounds are rejected cleanly
        assert!(!validate_poe2_regex_fragment("a{10000}"));
        assert!(!matches_poe2_search_query("!a{10000}", "b"));

        // 5. Degenerate nullable loop `(a*)*b` never hangs and matches accurately
        assert!(matches_poe2_search_query("(a*)*b", "aaaaaaaaab"));
        assert!(!matches_poe2_search_query("(a*)*b", "aaaaaaaaac"));
    }

    #[test]
    fn honour_res_monster_crit_and_custom_drop_accounting() {
        // R11-01: rel_honour_res must match Honour Resistance and NOT Honour Restored
        let hres = compile_regex(&RegexCompileRequest {
            mode: RegexMode::SekhemaRelics,
            selected_ids: vec!["rel_honour_res".into()],
            ..Default::default()
        });
        assert!(matches_poe2_search_query(
            &hres.regex,
            "+38% to Honour Resistance"
        ));
        assert!(
            !matches_poe2_search_query(&hres.regex, "20% increased Honour Restored"),
            "rel_honour_res must not false-match Honour Restored"
        );

        // R11-02: ws_monster_crit must block +25% Critical Damage Bonus as well as Crit Chance,
        // without blocking defensive monster crit-reduction mods
        let crit = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: vec!["ws_monster_crit".into()],
            ..Default::default()
        });
        assert!(!matches_poe2_search_query(
            &crit.regex,
            "Monsters have +25% Critical Damage Bonus"
        ));
        assert!(!matches_poe2_search_query(
            &crit.regex,
            "Monsters have +25% to Critical Damage Bonus"
        ));
        assert!(!matches_poe2_search_query(
            &crit.regex,
            "Monsters have 300% increased Critical Hit Chance"
        ));
        assert!(matches_poe2_search_query(
            &crit.regex,
            "Monsters take 35% reduced Extra Damage from Critical Hits"
        ));

        // R11-10: dropped custom excludes & includes are counted in dropped_custom_count + summary
        let custom_overflow = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: Vec::new(),
            extra_excludes: vec![
                "first custom exclusion pattern".into(),
                "second custom exclusion pattern".into(),
            ],
            extra_includes: vec!["custom positive target".into()],
            max_len: 40,
            ..Default::default()
        });
        assert!(custom_overflow.byte_len <= 40);
        assert_eq!(custom_overflow.dropped_custom_count, 2);
        assert!(custom_overflow.dropped_ids.is_empty());
        assert!(
            custom_overflow.plain_summary.contains("2 dropped"),
            "expected dropped custom count in summary: {}",
            custom_overflow.plain_summary
        );
    }

    #[test]
    fn r9_2_less_armour_evasion_and_es_blocked_for_pure_evasion_and_es_ci_builds() {
        let brick_waystone = "\
Item Class: Waystones
Rarity: Rare
Blighted Path
Waystone (Tier 15)
--------
Players have 40% less Armour, Evasion and Energy Shield";
        let legacy_brick = "Players have 30% less Defences";
        let safe_waystone = "Monsters have 50% increased Armour";

        // Pure Evasion build
        let mut eva_stats = HashMap::new();
        eva_stats.insert("Life".into(), 2200.0);
        eva_stats.insert("Evasion".into(), 12000.0);
        let eva_ctx = BuildRegexContext {
            defense: DefenseProfile::from_base_stats(&eva_stats),
            char_level: 90,
            ..Default::default()
        };
        assert!(eva_ctx.defense.evasion);
        assert!(!eva_ctx.defense.armour);
        assert!(!eva_ctx.defense.energy_shield);
        let eva_compiled =
            compile_regex(&default_selection_for_build(RegexMode::Waystones, &eva_ctx));
        assert!(eva_compiled.included_ids.contains(&"ws_less_defences"));
        assert!(
            !matches_poe2_search_query(&eva_compiled.regex, brick_waystone),
            "pure Evasion regex must exclude PoE 2 1.0 'less Armour, Evasion and Energy Shield': {}",
            eva_compiled.regex
        );
        assert!(!matches_poe2_search_query(
            &eva_compiled.regex,
            legacy_brick
        ));
        assert!(matches_poe2_search_query(
            &eva_compiled.regex,
            safe_waystone
        ));

        // Pure ES / CI build
        let mut ci_stats = HashMap::new();
        ci_stats.insert("ChaosInoculation".into(), 1.0);
        ci_stats.insert("Life".into(), 1.0);
        ci_stats.insert("EnergyShield".into(), 7500.0);
        let ci_ctx = BuildRegexContext {
            defense: DefenseProfile::from_base_stats(&ci_stats),
            char_level: 92,
            ..Default::default()
        };
        assert!(ci_ctx.defense.chaos_inoculation);
        assert!(ci_ctx.defense.energy_shield);
        assert!(!ci_ctx.defense.armour);
        assert!(!ci_ctx.defense.evasion);
        let ci_compiled =
            compile_regex(&default_selection_for_build(RegexMode::Waystones, &ci_ctx));
        assert!(ci_compiled.included_ids.contains(&"ws_less_defences"));
        assert!(
            !matches_poe2_search_query(&ci_compiled.regex, brick_waystone),
            "pure ES/CI regex must exclude PoE 2 1.0 'less Armour, Evasion and Energy Shield': {}",
            ci_compiled.regex
        );
        assert!(!matches_poe2_search_query(&ci_compiled.regex, legacy_brick));
        assert!(matches_poe2_search_query(&ci_compiled.regex, safe_waystone));
    }

    #[test]
    fn r9_7a_defense_profile_ci_detection_matches_waystone_rules() {
        // Explicit ChaosInoculation flag (even without Life/ES thresholds)
        let mut flag_stats = HashMap::new();
        flag_stats.insert("ChaosInoculation".into(), 1.0);
        flag_stats.insert("ChaosResist".into(), -60.0);
        let prof = DefenseProfile::from_base_stats(&flag_stats);
        assert!(prof.chaos_inoculation);
        assert!(prof.energy_shield);
        assert!(!prof.negative_chaos_res);

        // ChaosMaximumHitTaken >= 1e14
        let mut max_hit_stats = HashMap::new();
        max_hit_stats.insert("ChaosMaximumHitTaken".into(), 1e15);
        assert!(DefenseProfile::from_base_stats(&max_hit_stats).chaos_inoculation);

        // ChaosResist >= 99.5
        let mut res_stats = HashMap::new();
        res_stats.insert("ChaosResist".into(), 100.0);
        assert!(DefenseProfile::from_base_stats(&res_stats).chaos_inoculation);

        // Low-level CI fallback: 0 < life <= 5.0 && es > 100.0
        let mut low_es_ci = HashMap::new();
        low_es_ci.insert("Life".into(), 1.0);
        low_es_ci.insert("EnergyShield".into(), 150.0);
        assert!(DefenseProfile::from_base_stats(&low_es_ci).chaos_inoculation);

        // Normal life build is NOT CI
        let mut life_stats = HashMap::new();
        life_stats.insert("Life".into(), 2400.0);
        life_stats.insert("EnergyShield".into(), 400.0);
        life_stats.insert("ChaosResist".into(), -20.0);
        let life_prof = DefenseProfile::from_base_stats(&life_stats);
        assert!(!life_prof.chaos_inoculation);
        assert!(life_prof.negative_chaos_res);
    }

    #[test]
    fn r9_8_char_class_shorthands_range_bounds_and_empty_negated_tokens() {
        // Shorthand classes inside [...] match character classes, not literal 'd'/'w'/'s'
        assert!(validate_poe2_regex_fragment(r"[\d]+"));
        assert!(matches_poe2_search_query(r"[\d]+", "tier 15"));
        assert!(!matches_poe2_search_query(r"[\d]+", "ddd"));

        assert!(validate_poe2_regex_fragment(r"[\w]+"));
        assert!(matches_poe2_search_query(r"[\w]+", "abc_9"));
        assert!(!matches_poe2_search_query(r"[\w]+", "---"));

        assert!(validate_poe2_regex_fragment(r"[\s]+"));
        assert!(matches_poe2_search_query(r"[\s]+", "a b"));
        assert!(!matches_poe2_search_query(r"[\s]+", "sss"));

        // Negated shorthand class & trailing literal hyphen
        assert!(matches_poe2_search_query(r"[^\d]", "d"));
        assert!(!matches_poe2_search_query(r"[^\d]", "12345"));
        assert!(matches_poe2_search_query(r"[\d-]", "-"));
        assert!(matches_poe2_search_query(r"[\d-]", "7"));
        assert!(!matches_poe2_search_query(r"[\d-]", "d"));

        // Shorthand classes as range bounds must be rejected and fail closed
        for bad in [r"[a-\d]", r"[\d-z]", r"[a-\w]", r"[\s-z]", r"[\d-\w]"] {
            assert!(
                !validate_poe2_regex_fragment(bad),
                "expected invalid range bound fragment: {bad}"
            );
            assert!(
                !matches_poe2_search_query(bad, "a5z"),
                "expected fail-closed match for {bad}"
            );
            assert!(
                !matches_poe2_search_query(&format!("!{bad}"), "xyz"),
                "expected fail-closed negated match for !{bad}"
            );
        }

        // Empty negated tokens must fail closed (false) instead of failing open (true)
        for empty_neg in ["!", "!\"\"", "\"!\"", "! waystone", "waystone !", "!\""] {
            assert!(
                !matches_poe2_search_query(empty_neg, "Waystone (Tier 15)"),
                "empty negated query `{empty_neg}` must fail closed"
            );
        }

        // Empty / whitespace-only query still matches everything
        assert!(matches_poe2_search_query("", "Waystone (Tier 15)"));
        assert!(matches_poe2_search_query("   ", "Waystone (Tier 15)"));
    }
}
