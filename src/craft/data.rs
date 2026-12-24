//! Clean-room MIT PoE 2 1.0 crafting data layer.
//!
//! Loads the compact JSON snapshot exported by `lua/pob_bridge.lua` (`export_craft_pool`)
//! and provides:
//! - Ordered first-match `weightKey` tag eligibility (`is_mod_eligible_ordered`),
//!   preserving PoE 2 dynamic negative-tag blockers (`no_fire_spell_mods`, etc.).
//! - Per-base true `(max_prefixes, max_suffixes)` lookup + `RenamedBases_1_0` normalization.
//! - Strict equipment-pool filtering for `ModVeiled.lua` (stripping `HistoricAbyssJewel*`,
//!   `UniqueHeart*`, `GenesisTree*` from equipment crafting pools).
//! - Explicit clean-room `EssenceResolver` for PoB 2 `Data/Essence.lua` traps
//!   (`EssenceDisplayDefences1..3`, `EssenceDisplayAttributes1..5`, `Greater Essence of the Body`
//!   on Ring, and `Essence of the Abyss` -> Mark of the Abyssal Lord).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Source table a modifier came from in PoB 2 `Data/Mod*.lua`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModPoolKind {
    Item,
    Veiled,
    Bloodmarked,
    Jewel,
    Corrupted,
    Flask,
    Charm,
    #[serde(alias = "assassin_coin", alias = "assassinCoin")]
    AssassinCoin,
    #[serde(other)]
    Unknown,
}

/// Modifier slot on an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AffixSlot {
    Prefix,
    Suffix,
    Corrupted,
    Unknown,
}

impl AffixSlot {
    pub fn from_lua_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("prefix") {
            Self::Prefix
        } else if s.eq_ignore_ascii_case("suffix") {
            Self::Suffix
        } else if s.eq_ignore_ascii_case("corrupted")
            || s.eq_ignore_ascii_case("specialcorrupted")
        {
            Self::Corrupted
        } else {
            Self::Unknown
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Prefix => "Prefix",
            Self::Suffix => "Suffix",
            Self::Corrupted => "Corrupted",
            Self::Unknown => "Mod",
        }
    }
}

/// PoE 2 1.0 Essence tier family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EssenceTier {
    Lesser,
    Normal,
    Greater,
    Perfect,
    Corrupted,
}

impl EssenceTier {
    pub fn from_str_lossy(s: &str) -> Self {
        if s.eq_ignore_ascii_case("corrupted") {
            Self::Corrupted
        } else if s.eq_ignore_ascii_case("perfect") {
            Self::Perfect
        } else if s.eq_ignore_ascii_case("greater") {
            Self::Greater
        } else if s.eq_ignore_ascii_case("lesser") {
            Self::Lesser
        } else {
            Self::Normal
        }
    }

    /// In PoE 2 1.0, Lesser/Normal/Greater Essences only apply to Magic items
    /// (upgrading to a Rare with +1 guaranteed mod and 0 extra random mods).
    pub fn is_magic_only(self) -> bool {
        matches!(self, Self::Lesser | Self::Normal | Self::Greater)
    }

    /// In PoE 2 1.0, Perfect and Corrupted Essences only apply to Rare items
    /// (removing 1 random non-fractured mod — or P/S with Crystallisation — and adding the guaranteed mod).
    pub fn is_rare_only(self) -> bool {
        matches!(self, Self::Perfect | Self::Corrupted)
    }
}

/// Wire JSON payload returned by `lua/pob_bridge.lua` RPC `export_craft_pool`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CraftPoolExport {
    pub pob_version: String,
    pub bases: Vec<CraftBase>,
    pub renamed_bases: HashMap<String, String>,
    pub mods: Vec<CraftMod>,
    pub essences: Vec<CraftEssence>,
    pub liquid_emotions: Vec<CraftLiquidEmotion>,
    pub runes: Vec<CraftRune>,
}

/// Base item entry from PoB 2 `Data/Bases/*.lua`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CraftBase {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub item_type: String,
    pub sub_type: String,
    pub tags: Vec<String>,
    pub implicit: String,
    pub max_prefixes: u8,
    pub max_suffixes: u8,
    pub armour: f64,
    pub evasion: f64,
    pub energy_shield: f64,
    pub block: f64,
    pub phys_min: f64,
    pub phys_max: f64,
    pub aps: f64,
    pub crit: f64,
    pub req_level: u8,
    pub socket_limit: u8,
    pub hidden: bool,
}

impl CraftBase {
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}

/// Single modifier tier entry from PoB 2 `Data/Mod*.lua`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CraftMod {
    pub id: String,
    pub pool: ModPoolKind,
    /// Affix slot string from Lua ("Prefix", "Suffix", "Corrupted", "").
    #[serde(default)]
    pub affix: String,
    /// Display affix name from Lua (e.g., "Tyrannical", "of Tzteosh", "of Blood").
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default = "default_level_one")]
    pub level: u8,
    #[serde(default)]
    pub stats: Vec<String>,
    /// Ordered weight keys — NEVER turn into an unordered set!
    #[serde(default)]
    pub weight_keys: Vec<String>,
    /// Ordered weight values parallel to `weight_keys`.
    #[serde(default)]
    pub weight_vals: Vec<u32>,
    #[serde(default)]
    pub mod_tags: Vec<String>,
    /// Dynamic tags appended to the item when this mod is present (e.g. `no_fire_spell_mods`).
    #[serde(default)]
    pub added_tags: Vec<String>,
    /// GGG Trade2 explicit stat hashes embedded in PoB 2 data.
    #[serde(default)]
    pub trade_hashes: Vec<u64>,
}

fn default_level_one() -> u8 {
    1
}

impl CraftMod {
    pub fn slot(&self) -> AffixSlot {
        AffixSlot::from_lua_str(&self.affix)
    }

    pub fn primary_stat(&self) -> &str {
        self.stats.first().map(String::as_str).unwrap_or("")
    }

    pub fn joined_stats(&self) -> String {
        self.stats.join(" / ")
    }

    /// True if this mod grants or triggers a skill (used for Bloodmark + Runeforging guard).
    pub fn grants_skill(&self) -> bool {
        if self.id.contains("GrantsTrigger") || self.id.contains("GrantsSpend") {
            return true;
        }
        self.stats.iter().any(|s| {
            let low = s.to_ascii_lowercase();
            if low.starts_with("grants skill:") || low.contains("grants skill:") {
                return true;
            }
            if self.pool == ModPoolKind::Bloodmarked
                && (low.starts_with("trigger ")
                    || low.contains(" to trigger ")
                    || low.contains("trigger "))
            {
                return true;
            }
            false
        })
    }
}

/// Essence entry exported from `Data/Essence.lua`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CraftEssence {
    pub id: String,
    pub name: String,
    pub tier: String,
    pub tier_level: u8,
    pub essence_type: String,
    pub mods: HashMap<String, String>,
}

impl CraftEssence {
    pub fn tier_enum(&self) -> EssenceTier {
        EssenceTier::from_str_lossy(&self.tier)
    }
}

/// Liquid Emotion entry (both `Data/LiquidEmotions.lua` jewel crafts and Passive Tree anoints).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CraftLiquidEmotion {
    pub name: String,
    pub notable: String,
    pub recipe: Vec<String>,
    pub stats: Vec<String>,
    pub kind: String,
    pub tier_level: u8,
    pub radius_jewel: bool,
    pub mods: HashMap<String, HashMap<String, String>>,
}

/// Socketable Rune / Soul Core / Idol effect for a specific equipment slot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CraftRuneSlot {
    #[serde(rename = "type")]
    pub rune_type: String,
    pub stats: Vec<String>,
    pub bonded: Vec<String>,
    pub level_req: u8,
    pub limit: u8,
    pub local_mod: bool,
    pub trade_hashes: Vec<u64>,
}

/// Rune / Soul Core / Idol exported from `Data/ModRunes.lua`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CraftRune {
    pub name: String,
    pub slots: HashMap<String, CraftRuneSlot>,
}

/// Eligible modifier returned for a specific item base + iLvl, including its relative tier rank.
#[derive(Debug, Clone)]
pub struct EligibleMod<'a> {
    pub mod_entry: &'a CraftMod,
    /// `1` = highest rollable tier in this group for this base (even if base ilvl is lower).
    pub tier_rank: u8,
    pub total_tiers_for_base: u8,
}

/// Indexed, memory-compact PoE 2 1.0 crafting database (`< 4 MB` resident RAM).
#[derive(Debug, Clone)]
pub struct CraftPool {
    pub pob_version: String,
    pub bases: Vec<CraftBase>,
    pub renamed_bases: HashMap<String, String>,
    pub mods: Vec<CraftMod>,
    pub essences: Vec<CraftEssence>,
    pub liquid_emotions: Vec<CraftLiquidEmotion>,
    pub runes: Vec<CraftRune>,

    base_by_name_lower: HashMap<String, Vec<usize>>,
    renamed_lower: HashMap<String, String>,
    mod_by_id: HashMap<String, usize>,
    mods_by_group: HashMap<String, Vec<usize>>,
    mods_by_affix_lower: HashMap<String, Vec<usize>>,
    mods_by_stat_skeleton: HashMap<String, Vec<usize>>,
}

impl CraftPool {
    /// Parses the JSON output produced by `export_craft_pool`.
    pub fn from_json(json_str: &str) -> Result<Self> {
        let export: CraftPoolExport =
            serde_json::from_str(json_str).context("failed to parse export_craft_pool JSON")?;
        Ok(Self::from_export(export))
    }

    /// Builds an indexed `CraftPool` from a `CraftPoolExport` (also used in unit tests).
    pub fn from_export(export: CraftPoolExport) -> Self {
        let mut base_by_name_lower: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, b) in export.bases.iter().enumerate() {
            base_by_name_lower
                .entry(b.name.to_ascii_lowercase())
                .or_default()
                .push(idx);
        }
        // Sort per-name bucket so non-hidden bases come first, preferring endgame (higher req_level)
        // bases over Act/Normal duplicates.
        for list in base_by_name_lower.values_mut() {
            list.sort_by_key(|&i| {
                (
                    export.bases[i].hidden,
                    std::cmp::Reverse(export.bases[i].req_level),
                )
            });
        }

        let mut renamed_lower = HashMap::with_capacity(export.renamed_bases.len());
        for (old_name, new_name) in &export.renamed_bases {
            renamed_lower.insert(old_name.to_ascii_lowercase(), new_name.clone());
        }

        let mut mod_by_id = HashMap::with_capacity(export.mods.len());
        let mut mods_by_group: HashMap<String, Vec<usize>> = HashMap::new();
        let mut mods_by_affix_lower: HashMap<String, Vec<usize>> = HashMap::new();
        let mut mods_by_stat_skeleton: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, m) in export.mods.iter().enumerate() {
            mod_by_id.insert(m.id.clone(), idx);
            if !m.group.is_empty() {
                mods_by_group.entry(m.group.clone()).or_default().push(idx);
            }
            if !m.name.is_empty() {
                mods_by_affix_lower
                    .entry(m.name.to_ascii_lowercase())
                    .or_default()
                    .push(idx);
            }
            for stat in &m.stats {
                let skel = normalize_stat_skeleton(stat);
                if !skel.is_empty() {
                    mods_by_stat_skeleton.entry(skel).or_default().push(idx);
                }
            }
        }

        Self {
            pob_version: export.pob_version,
            bases: export.bases,
            renamed_bases: export.renamed_bases,
            mods: export.mods,
            essences: export.essences,
            liquid_emotions: export.liquid_emotions,
            runes: export.runes,
            base_by_name_lower,
            renamed_lower,
            mod_by_id,
            mods_by_group,
            mods_by_affix_lower,
            mods_by_stat_skeleton,
        }
    }

    /// Cache path `~/.cache/poe2-pob-overlay/craft_pool_<version>.json`.
    pub fn cache_path_for_version(pob_version: &str) -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        let safe_ver: String = pob_version
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        PathBuf::from(home)
            .join(".cache")
            .join("poe2-pob-overlay")
            .join(format!("craft_pool_{safe_ver}.json"))
    }

    /// Normalizes pre-1.0 base names via `RenamedBases_1_0.lua` (e.g., `"Armoured Vest"` -> `"Adorned Coat"`).
    pub fn normalize_base_name<'a>(&'a self, name: &'a str) -> &'a str {
        let trimmed = name.trim();
        let low = trimmed.to_ascii_lowercase();
        if let Some(new_name) = self.renamed_lower.get(&low) {
            return new_name.as_str();
        }
        trimmed
    }

    /// Looks up a base item by exact display name (case-insensitive, applying `RenamedBases_1_0`).
    pub fn find_base(&self, name: &str) -> Option<&CraftBase> {
        let canonical = self.normalize_base_name(name);
        let low = canonical.to_ascii_lowercase();
        if let Some(indices) = self.base_by_name_lower.get(&low) {
            return indices.first().map(|&i| &self.bases[i]);
        }
        // Fallback: strip parenthetical suffix like "Two-Stone Ring (Fire/Cold)" or "(Tier 5)".
        if let Some(stripped) = canonical.split(" (").next() {
            let slow = stripped.trim().to_ascii_lowercase();
            if let Some(indices) = self.base_by_name_lower.get(&slow) {
                return indices.first().map(|&i| &self.bases[i]);
            }
        }
        None
    }

    /// Finds the longest known base name occurring as a suffix inside a Magic item title
    /// (e.g. `"Athlete's Dusk Ring of Tzteosh"` -> `Dusk Ring`).
    pub fn find_base_in_magic_name(&self, magic_name: &str) -> Option<&CraftBase> {
        let cleaned = magic_name.trim();
        if let Some(b) = self.find_base(cleaned) {
            return Some(b);
        }
        // Strip trailing " of ..." suffix first if present.
        let without_of = cleaned
            .split_once(" of ")
            .map(|(head, _)| head.trim())
            .unwrap_or(cleaned);
        if let Some(b) = self.find_base(without_of) {
            return Some(b);
        }
        // Try dropping leading prefix words (1..=3 words) and matching against known bases.
        let words: Vec<&str> = without_of.split_whitespace().collect();
        for start in 1..words.len() {
            let candidate = words[start..].join(" ");
            if let Some(b) = self.find_base(&candidate) {
                return Some(b);
            }
        }
        None
    }

    pub fn find_mod(&self, id: &str) -> Option<&CraftMod> {
        self.mod_by_id.get(id).map(|&i| &self.mods[i])
    }

    pub fn mods_in_group(&self, group: &str) -> Vec<&CraftMod> {
        self.mods_by_group
            .get(group)
            .map(|ids| ids.iter().map(|&i| &self.mods[i]).collect())
            .unwrap_or_default()
    }

    pub fn find_mods_by_affix_name(&self, affix_name: &str) -> Vec<&CraftMod> {
        self.mods_by_affix_lower
            .get(&affix_name.trim().to_ascii_lowercase())
            .map(|ids| ids.iter().map(|&i| &self.mods[i]).collect())
            .unwrap_or_default()
    }

    pub fn find_mods_by_stat_line(&self, stat_line: &str) -> Vec<&CraftMod> {
        let skel = normalize_stat_skeleton(stat_line);
        self.mods_by_stat_skeleton
            .get(&skel)
            .map(|ids| ids.iter().map(|&i| &self.mods[i]).collect())
            .unwrap_or_default()
    }

    /// Computes true `(max_prefixes, max_suffixes)` for an item, honoring non-3/3 bases
    /// (Dusk Ring `4P/2S` Rare / `2P/0S` Magic, Gloam Ring `2P/4S` Rare / `0P/2S` Magic,
    /// Penumbra `5P/1S`, Tenebrous `1P/5S`, Absent Amulet `2P/2S` Rare / `0P/0S` Magic,
    /// Jewels `2P/2S` Rare / `1P/1S` Magic).
    pub fn max_affix_caps(
        &self,
        base_name: &str,
        item_type: &str,
        rarity: &str,
        implicit_lines: &[String],
    ) -> (u8, u8) {
        self.max_affix_caps_detailed(base_name, item_type, rarity, implicit_lines, &[], false)
    }

    /// Computes true `(max_prefixes, max_suffixes)` with full awareness of:
    /// - Magic base `±N` deltas applied to `(1, 1)` clamped to `(0..=2)`
    /// - Corrupted items whose implicits lack `Modifier allowed` (never falls back to base-name non-3/3)
    /// - Rune / Enchant / explicit cap modifiers (e.g., `Serle's Triumph` `+1 Suffix Modifier allowed`,
    ///   `Potent Liquid Contempt` `+1 Prefix Modifier allowed`) layered on top of base caps.
    pub fn max_affix_caps_detailed(
        &self,
        base_name: &str,
        item_type: &str,
        rarity: &str,
        implicit_lines: &[String],
        extra_cap_lines: &[String],
        corrupted: bool,
    ) -> (u8, u8) {
        let (default_p, default_s) = default_rare_caps_for_type(base_name, item_type);
        let (imp_dp, imp_ds, saw_implicit_cap) = parse_cap_deltas_from_lines(implicit_lines);

        let (base_dp, base_ds) = if saw_implicit_cap {
            (imp_dp, imp_ds)
        } else if corrupted {
            // Corrupted item whose implicit no longer has `Modifier allowed` -> do NOT fall back!
            (0, 0)
        } else if let Some(base) = self.find_base(base_name) {
            (
                i16::from(base.max_prefixes) - default_p,
                i16::from(base.max_suffixes) - default_s,
            )
        } else {
            known_base_affix_cap_deltas(base_name).unwrap_or((0, 0))
        };

        let (extra_dp, extra_ds, _) = parse_cap_deltas_from_lines(extra_cap_lines);

        if rarity.eq_ignore_ascii_case("magic") {
            let magic_p = (1 + base_dp).clamp(0, 2);
            let magic_s = (1 + base_ds).clamp(0, 2);
            (
                (magic_p + extra_dp).clamp(0, 6) as u8,
                (magic_s + extra_ds).clamp(0, 6) as u8,
            )
        } else {
            let rare_p = (default_p + base_dp).clamp(0, 6);
            let rare_s = (default_s + base_ds).clamp(0, 6);
            (
                (rare_p + extra_dp).clamp(0, 6) as u8,
                (rare_s + extra_ds).clamp(0, 6) as u8,
            )
        }
    }

    /// Lists all eligible modifiers for an item given its base, effective tags, item level,
    /// allowed pools, and optional slot filter, along with each mod's `tier_rank` (`1` = best).
    pub fn eligible_mods_for_item(
        &self,
        effective_tags: &HashSet<&str>,
        ilvl: u8,
        pools: &[ModPoolKind],
        slot_filter: Option<AffixSlot>,
        equipment_only_veiled: bool,
    ) -> Vec<EligibleMod<'_>> {
        // First collect all structurally eligible mods on these tags (ignoring ilvl) so we can
        // assign true `tier_rank` (T1 = highest ilvl tier on this base for that group).
        // Partition strictly by `m.pool` so ModVeiled iLv 65 entries NEVER corrupt ModItem tier ranks!
        let mut group_levels: HashMap<(ModPoolKind, &str, AffixSlot), Vec<u8>> = HashMap::new();
        let mut eligible_raw: Vec<&CraftMod> = Vec::new();

        for m in &self.mods {
            if !pools.contains(&m.pool) {
                continue;
            }
            if m.pool == ModPoolKind::Veiled && equipment_only_veiled && is_non_equipment_veiled_mod(m)
            {
                continue;
            }
            let slot = m.slot();
            if let Some(want_slot) = slot_filter
                && slot != want_slot
            {
                continue;
            }
            if !is_mod_eligible_ordered(m, effective_tags) {
                continue;
            }
            group_levels
                .entry((m.pool, m.group.as_str(), slot))
                .or_default()
                .push(m.level);
            if m.level <= ilvl {
                eligible_raw.push(m);
            }
        }

        // Deduplicate & sort descending per group so index 0 is T1.
        for levels in group_levels.values_mut() {
            levels.sort_unstable_by(|a, b| b.cmp(a));
            levels.dedup();
        }

        eligible_raw
            .into_iter()
            .map(|m| {
                let key = (m.pool, m.group.as_str(), m.slot());
                let (rank, total) = group_levels
                    .get(&key)
                    .map(|lvls| {
                        let pos = lvls
                            .iter()
                            .position(|&l| l == m.level)
                            .map(|p| (p + 1) as u8)
                            .unwrap_or(1);
                        (pos, lvls.len().min(u8::MAX as usize) as u8)
                    })
                    .unwrap_or((1, 1));
                EligibleMod {
                    mod_entry: m,
                    tier_rank: rank,
                    total_tiers_for_base: total,
                }
            })
            .collect()
    }
}

/// **Ordered first-match `weightKey` evaluator.**
///
/// Evaluates `mod_entry.weight_keys[0..n]` strictly IN ORDER against `effective_tags`.
/// Returns `true` if and only if the FIRST key present in `effective_tags` has
/// `weight_vals[i] > 0`.
///
/// This is essential for PoE 2 dynamic negative-tag blockers like `no_fire_spell_mods`
/// on `Withered Wand` and element-locked caster mods where:
/// `weightKey = ["no_fire_spell_mods", "wand", "default"]`, `weightVal = [0, 1, 0]`.
pub fn is_mod_eligible_ordered(mod_entry: &CraftMod, effective_tags: &HashSet<&str>) -> bool {
    let n = mod_entry.weight_keys.len().min(mod_entry.weight_vals.len());
    for i in 0..n {
        let key = mod_entry.weight_keys[i].as_str();
        if effective_tags.contains(key) {
            return mod_entry.weight_vals[i] > 0;
        }
    }
    false
}

/// Convenience wrapper for `is_mod_eligible_ordered` taking `HashSet<String>`.
pub fn is_mod_eligible_ordered_owned(
    mod_entry: &CraftMod,
    effective_tags: &HashSet<String>,
) -> bool {
    let n = mod_entry.weight_keys.len().min(mod_entry.weight_vals.len());
    for i in 0..n {
        if effective_tags.contains(&mod_entry.weight_keys[i]) {
            return mod_entry.weight_vals[i] > 0;
        }
    }
    false
}

/// Filters out non-equipment entries mixed inside PoB 2's `Data/ModVeiled.lua`:
/// - `HistoricAbyssJewel*` (Timeless / Historic Abyss Jewels)
/// - `Unique*` (`UniqueHeart*`, `UniqueKulemak*`, `UniqueWatcherVeiled*`, etc.)
/// - `GenesisTree*` (Breach / Genesis Tree special mods)
/// - `AbyssModRadiusJewel*` / `AbyssModJewel*` (Jewel unveiled mods when querying equipment)
pub fn is_non_equipment_veiled_mod(mod_entry: &CraftMod) -> bool {
    let id = mod_entry.id.as_str();
    if id.starts_with("HistoricAbyssJewel")
        || id.starts_with("Unique")
        || id.starts_with("GenesisTree")
        || id.starts_with("AbyssModRadiusJewel")
        || id.starts_with("AbyssModJewel")
    {
        return true;
    }
    if !matches!(mod_entry.slot(), AffixSlot::Prefix | AffixSlot::Suffix) {
        return true;
    }
    // Also reject mods whose only positive weight keys are jewel/breach/unique-specific.
    let mut has_non_special_positive = false;
    let n = mod_entry.weight_keys.len().min(mod_entry.weight_vals.len());
    for i in 0..n {
        if mod_entry.weight_vals[i] > 0 {
            let k = mod_entry.weight_keys[i].as_str();
            if !k.starts_with("historic_abyss_jewel")
                && !k.starts_with("heart_unique_jewel")
                && !k.starts_with("kulemak_")
                && !k.starts_with("watcher_abyss_")
                && !k.ends_with("jewel")
                && k != "breach_desecration"
            {
                has_non_special_positive = true;
                break;
            }
        }
    }
    !has_non_special_positive
}

fn default_rare_caps_for_type(base_name: &str, item_type: &str) -> (i16, i16) {
    let low_type = item_type.to_ascii_lowercase();
    let low_base = base_name.to_ascii_lowercase();
    if low_type.contains("jewel")
        || matches!(
            low_base.as_str(),
            "ruby"
                | "emerald"
                | "sapphire"
                | "diamond"
                | "time-lost ruby"
                | "time-lost emerald"
                | "time-lost sapphire"
                | "time-lost diamond"
        )
    {
        (2, 2)
    } else if low_type.contains("flask") || low_type.contains("charm") {
        (1, 1)
    } else {
        (3, 3)
    }
}

fn known_base_affix_cap_deltas(base_name: &str) -> Option<(i16, i16)> {
    match base_name.trim().to_ascii_lowercase().as_str() {
        "dusk ring" | "dusk amulet" => Some((1, -1)),
        "gloam ring" | "gloam amulet" => Some((-1, 1)),
        "penumbra ring" | "penumbra amulet" => Some((2, -2)),
        "tenebrous ring" | "tenebrous amulet" => Some((-2, 2)),
        "absent amulet" => Some((-1, -1)),
        "lament amulet" | "twisted amulet" => Some((-1, 0)),
        "portent amulet" | "distorted amulet" => Some((0, -1)),
        _ => None,
    }
}

fn parse_cap_deltas_from_lines(lines: &[String]) -> (i16, i16, bool) {
    let mut dp = 0i16;
    let mut ds = 0i16;
    let mut found = false;
    for line in lines {
        let low = line.to_ascii_lowercase();
        if let Some(delta) = parse_signed_affix_cap_delta(&low, "prefix modifier") {
            dp += delta;
            found = true;
        }
        if let Some(delta) = parse_signed_affix_cap_delta(&low, "suffix modifier") {
            ds += delta;
            found = true;
        }
    }
    (dp, ds, found)
}

/// Parses true `(max_prefixes, max_suffixes)` without needing a loaded `CraftPool`,
/// from base name / item type / implicit modifier text.
pub fn parse_base_affix_caps_from_implicits(
    base_name: &str,
    item_type: &str,
    implicit_lines: &[String],
) -> (u8, u8) {
    parse_base_affix_caps_detailed(base_name, item_type, "Rare", implicit_lines, &[], false)
}

/// Full fallback cap parser supporting Magic `±N` deltas, Corrupted implicit guard,
/// and Rune/Enchant cap modifiers without needing a loaded `CraftPool`.
pub fn parse_base_affix_caps_detailed(
    base_name: &str,
    item_type: &str,
    rarity: &str,
    implicit_lines: &[String],
    extra_cap_lines: &[String],
    corrupted: bool,
) -> (u8, u8) {
    let (default_p, default_s) = default_rare_caps_for_type(base_name, item_type);
    let (imp_dp, imp_ds, saw_implicit_cap) = parse_cap_deltas_from_lines(implicit_lines);
    let (base_dp, base_ds) = if saw_implicit_cap {
        (imp_dp, imp_ds)
    } else if corrupted {
        (0, 0)
    } else {
        known_base_affix_cap_deltas(base_name).unwrap_or((0, 0))
    };
    let (extra_dp, extra_ds, _) = parse_cap_deltas_from_lines(extra_cap_lines);

    if rarity.eq_ignore_ascii_case("magic") {
        let magic_p = (1 + base_dp).clamp(0, 2);
        let magic_s = (1 + base_ds).clamp(0, 2);
        (
            (magic_p + extra_dp).clamp(0, 6) as u8,
            (magic_s + extra_ds).clamp(0, 6) as u8,
        )
    } else {
        let rare_p = (default_p + base_dp).clamp(0, 6);
        let rare_s = (default_s + base_ds).clamp(0, 6);
        (
            (rare_p + extra_dp).clamp(0, 6) as u8,
            (rare_s + extra_ds).clamp(0, 6) as u8,
        )
    }
}

fn parse_signed_affix_cap_delta(lower_line: &str, needle: &str) -> Option<i16> {
    let idx = lower_line.find(needle)?;
    let mut prefix = lower_line[..idx].trim_end();
    // Handle `±N to maximum prefix modifier(s)` as well as `±N prefix modifier(s) allowed`.
    if let Some(stripped) = prefix.strip_suffix("to maximum") {
        prefix = stripped.trim_end();
    }
    let token = prefix.split_whitespace().last()?;
    if token.starts_with('+') || token.starts_with('-') {
        token.parse::<i16>().ok()
    } else {
        None
    }
}

/// Normalizes a stat template or rolled stat line into a numeric-stripped skeleton
/// for fast fuzzy mod matching (e.g. `"+(80-99) to maximum Life"` and `"+92 to maximum Life"`
/// both normalize to `"+# to maximum life"`).
pub fn normalize_stat_skeleton(line: &str) -> String {
    let trimmed = line
        .trim()
        .trim_end_matches("(fractured)")
        .trim_end_matches("(desecrated)")
        .trim_end_matches("(implicit)")
        .trim_end_matches("(enchant)")
        .trim_end_matches("(rune)")
        .trim();

    let mut out = String::with_capacity(trimmed.len());
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Handle parenthesized numeric ranges like `(80-99)` or `(-50-30)`
        if b == b'('
            && let Some(close_rel) = trimmed[i + 1..].find(')')
        {
            let inner = &trimmed[i + 1..i + 1 + close_rel];
            if !inner.is_empty()
                && inner
                    .bytes()
                    .all(|c| c.is_ascii_digit() || c == b'-' || c == b'.' || c == b'+')
                && inner.bytes().any(|c| c.is_ascii_digit())
            {
                if !out.ends_with('#') {
                    out.push('#');
                }
                i += close_rel + 2;
                continue;
            }
        }
        // Handle rolled numbers (with optional decimal)
        if b.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            // If immediately followed by an advanced range `(min-max)`, swallow it too.
            if i < bytes.len()
                && bytes[i] == b'('
                && let Some(close_rel) = trimmed[i + 1..].find(')')
            {
                let inner = &trimmed[i + 1..i + 1 + close_rel];
                if !inner.is_empty()
                    && inner
                        .bytes()
                        .all(|c| c.is_ascii_digit() || c == b'-' || c == b'.' || c == b'+')
                    && inner.bytes().any(|c| c.is_ascii_digit())
                {
                    i += close_rel + 2;
                }
            }
            if !out.ends_with('#') {
                out.push('#');
            }
            continue;
        }
        let Some(ch) = trimmed[i..].chars().next() else {
            break;
        };
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
        i += ch.len_utf8();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Outcome of applying an Essence to a specific base item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedEssenceOutcome {
    /// Deterministic single guaranteed modifier from `ModItem.lua`.
    GuaranteedMod(String),
    /// Deterministic attribute choice (e.g. `Essence of the Infinite` grants Strength,
    /// Dexterity, or Intelligence depending on slot/roll).
    AttributeChoice(Vec<String>),
    /// `Essence of the Abyss` applies Mark of the Abyssal Lord, forcing the next
    /// Abyssal Bone unveil to draw exclusively from Abyssal mods.
    MarkOfTheAbyssalLord,
}

/// Clean-room explicit resolver for PoB 2 `Data/Essence.lua` placeholders & quirks.
pub struct EssenceResolver;

impl EssenceResolver {
    /// Maps a `CraftBase` to the exact slot key used in PoB 2's `Data/Essence.lua`.
    pub fn essence_slot_key(base: &CraftBase) -> &'static str {
        match base.item_type.as_str() {
            "Shield" => {
                if base.has_tag("str_shield") {
                    "TowerShield"
                } else if base.has_tag("dex_shield") {
                    "Buckler"
                } else if base.has_tag("str_dex_shield") {
                    "Targe"
                } else if base.has_tag("str_int_shield") || base.has_tag("dex_int_shield") {
                    "CrestShield"
                } else if base.name.to_ascii_lowercase().contains("buckler") {
                    "Buckler"
                } else if base.name.to_ascii_lowercase().contains("targe") {
                    "Targe"
                } else if base.name.to_ascii_lowercase().contains("crest") {
                    "CrestShield"
                } else {
                    "TowerShield"
                }
            }
            "Quarterstaff" => "Warstaff",
            "Trap" | "Trap Tool" => "TrapTool",
            "Body Armour" => "Body Armour",
            "Helmet" => "Helmet",
            "Gloves" => "Gloves",
            "Boots" => "Boots",
            "Ring" => "Ring",
            "Amulet" => "Amulet",
            "Belt" => "Belt",
            "Focus" => "Focus",
            "Quiver" => "Quiver",
            "Wand" => "Wand",
            "Staff" => "Staff",
            "Sceptre" => "Sceptre",
            "Bow" => "Bow",
            "Crossbow" => "Crossbow",
            "One Hand Sword" => "One Hand Sword",
            "One Hand Axe" => "One Hand Axe",
            "One Hand Mace" => "One Hand Mace",
            "Two Hand Sword" => "Two Hand Sword",
            "Two Hand Axe" => "Two Hand Axe",
            "Two Hand Mace" => "Two Hand Mace",
            "Spear" => "Spear",
            "Dagger" => "Dagger",
            "Claw" => "Claw",
            "Flail" => "Flail",
            "Talisman" => "Talisman",
            _ => {
                if base.has_tag("warstaff") {
                    "Warstaff"
                } else if base.has_tag("trap") {
                    "TrapTool"
                } else {
                    ""
                }
            }
        }
    }

    /// Resolves a `Data/Essence.lua` mod ID (including `EssenceDisplayDefences1..3` and
    /// `EssenceDisplayAttributes1..5` placeholders) to real `ModItem.lua` mod IDs.
    ///
    /// Filters `AttributeChoice([Str, Dex, Int])` against `base.tags` so single-attribute
    /// bases (e.g., `Vile Robe` with `int_armour`) collapse to `GuaranteedMod("Intelligence*")`.
    pub fn resolve_placeholder(raw_mod_id: &str, base: &CraftBase) -> ResolvedEssenceOutcome {
        Self::resolve_placeholder_inner(raw_mod_id, base, None)
    }

    /// Pool-backed placeholder resolver filtering `AttributeChoice([Str, Dex, Int])` directly
    /// through `is_mod_eligible_ordered(cm, &base_tags)` and collapsing to `GuaranteedMod`
    /// when only 1 attribute is eligible on `base`.
    pub fn resolve_placeholder_with_pool(
        raw_mod_id: &str,
        base: &CraftBase,
        pool: &CraftPool,
    ) -> ResolvedEssenceOutcome {
        Self::resolve_placeholder_inner(raw_mod_id, base, Some(pool))
    }

    fn resolve_placeholder_inner(
        raw_mod_id: &str,
        base: &CraftBase,
        pool: Option<&CraftPool>,
    ) -> ResolvedEssenceOutcome {
        // 1. Defence display placeholders -> exact tier 2 / 4 / 5 defence % mod for base type.
        if let Some(def_tier) = match raw_mod_id {
            "EssenceDisplayDefences1" => Some(2u8),
            "EssenceDisplayDefences2" => Some(4u8),
            "EssenceDisplayDefences3" => Some(5u8),
            _ => None,
        } {
            let resolved = resolve_defence_essence_mod_id(base, def_tier);
            return ResolvedEssenceOutcome::GuaranteedMod(resolved.to_string());
        }

        // 2. Attribute display placeholders -> Str / Dex / Int tiers matching PoB 2 Data/ModItem.lua,
        //    filtered by base tag eligibility (collapsing to GuaranteedMod when only 1 fits!).
        let attr_triplet: Option<[&str; 3]> = match raw_mod_id {
            "EssenceDisplayAttributes1" => Some(["Strength2", "Dexterity2", "Intelligence2"]),
            "EssenceDisplayAttributes2" => Some(["Strength4", "Dexterity4", "Intelligence4"]),
            "EssenceDisplayAttributes3" => Some(["Strength6", "Dexterity6", "Intelligence6"]),
            "EssenceDisplayAttributes4" => Some(["Strength7", "Dexterity7", "Intelligence7"]),
            "EssenceDisplayAttributes5" => Some([
                "EssencePercentStrength1",
                "EssencePercentDexterity1",
                "EssencePercentIntelligence1",
            ]),
            _ => None,
        };
        if let Some(triplet) = attr_triplet {
            return filter_attribute_choice_for_base(triplet, base, pool);
        }

        ResolvedEssenceOutcome::GuaranteedMod(raw_mod_id.to_string())
    }

    /// Resolves what applying `essence` to `base` produces in PoE 2 1.0.
    pub fn resolve(
        essence: &CraftEssence,
        base: &CraftBase,
    ) -> Option<ResolvedEssenceOutcome> {
        Self::resolve_inner(essence, base, None)
    }

    /// Pool-backed `resolve` using `is_mod_eligible_ordered` on `CraftPool` mods to narrow
    /// `EssenceDisplayAttributes` choices (collapsing to `GuaranteedMod` when 1 attribute fits).
    pub fn resolve_with_pool(
        essence: &CraftEssence,
        base: &CraftBase,
        pool: &CraftPool,
    ) -> Option<ResolvedEssenceOutcome> {
        Self::resolve_inner(essence, base, Some(pool))
    }

    fn resolve_inner(
        essence: &CraftEssence,
        base: &CraftBase,
        pool: Option<&CraftPool>,
    ) -> Option<ResolvedEssenceOutcome> {
        // Special trap 1: `Essence of the Abyss` has empty `mods = {}` in Data/Essence.lua
        // because it applies Mark of the Abyssal Lord instead of a direct stat mod.
        if essence.id.eq_ignore_ascii_case("Metadata/Items/Currency/CurrencyCorruptedEssenceAbyss")
            || essence.name.eq_ignore_ascii_case("Essence of the Abyss")
        {
            // Applies to Rare equipment (non-jewel, non-flask, non-charm).
            if matches!(base.item_type.as_str(), "Jewel" | "Flask" | "Charm") {
                return None;
            }
            return Some(ResolvedEssenceOutcome::MarkOfTheAbyssalLord);
        }

        let slot_key = Self::essence_slot_key(base);
        if slot_key.is_empty() {
            return None;
        }

        if let Some(raw_mod_id) = essence.mods.get(slot_key) {
            return Some(Self::resolve_placeholder_inner(raw_mod_id, base, pool));
        }

        // Special trap 2: PoB 2's Data/Essence.lua omits `"Ring"` on `Greater Essence of the Body`
        // (even though Lesser has Ring=IncreasedLife2 and Normal has Ring=IncreasedLife6).
        // In-game it grants `IncreasedLife7` (`+(100-119) to maximum Life`, matching Amulet/Gloves/Boots).
        if slot_key == "Ring"
            && (essence.id == "Metadata/Items/Currency/CurrencyGreaterEssenceLife"
                || essence.name.eq_ignore_ascii_case("Greater Essence of the Body"))
        {
            return Some(ResolvedEssenceOutcome::GuaranteedMod(
                "IncreasedLife7".to_string(),
            ));
        }

        None
    }
}

fn filter_attribute_choice_for_base(
    triplet: [&str; 3],
    base: &CraftBase,
    pool: Option<&CraftPool>,
) -> ResolvedEssenceOutcome {
    let base_tags: HashSet<&str> = base.tags.iter().map(String::as_str).collect();

    // 1. Pool-backed exact eligibility via `is_mod_eligible_ordered` when pool mods carry
    //    real positive weight keys (Essence-exclusive `EssencePercent*` mods have all-zero
    //    spawn weights so they fall through to all 3 on Amulets).
    if let Some(p) = pool {
        let mut eligible = Vec::with_capacity(3);
        let mut saw_positive_weight_mod = false;
        for &mid in &triplet {
            if let Some(cm) = p.find_mod(mid) {
                if cm.weight_vals.iter().any(|&v| v > 0) {
                    saw_positive_weight_mod = true;
                    if is_mod_eligible_ordered(cm, &base_tags) {
                        eligible.push(mid.to_string());
                    }
                } else {
                    eligible.push(mid.to_string());
                }
            }
        }
        if saw_positive_weight_mod && !eligible.is_empty() {
            return if eligible.len() == 1 {
                ResolvedEssenceOutcome::GuaranteedMod(eligible.into_iter().next().unwrap())
            } else {
                ResolvedEssenceOutcome::AttributeChoice(eligible)
            };
        }
    }

    // 2. Fallback tag-based eligibility for `Strength*` / `Dexterity*` / `Intelligence*`
    //    when called without a `CraftPool` (matches PoB 2 Data/ModItem.lua weightKeys).
    if !base_tags.is_empty() && !triplet[0].starts_with("EssencePercent") {
        const STR_TAGS: &[&str] = &[
            "ring",
            "amulet",
            "belt",
            "str_armour",
            "str_dex_armour",
            "str_int_armour",
            "str_dex_int_armour",
            "str_shield",
            "str_dex_shield",
            "str_int_shield",
            "mace",
            "axe",
            "sword",
            "spear",
            "flail",
            "crossbow",
            "sceptre",
            "talisman",
        ];
        const DEX_TAGS: &[&str] = &[
            "ring",
            "amulet",
            "gloves",
            "quiver",
            "dex_armour",
            "dex_int_armour",
            "str_dex_armour",
            "str_dex_int_armour",
            "dex_shield",
            "str_dex_shield",
            "dex_int_shield",
            "sword",
            "spear",
            "claw",
            "warstaff",
            "dagger",
            "bow",
            "crossbow",
            "trap",
        ];
        const INT_TAGS: &[&str] = &[
            "ring",
            "amulet",
            "helmet",
            "int_armour",
            "str_int_armour",
            "dex_int_armour",
            "str_dex_int_armour",
            "str_int_shield",
            "dex_int_shield",
            "focus",
            "dagger",
            "warstaff",
            "flail",
            "wand",
            "staff",
            "sceptre",
            "trap",
            "talisman",
        ];
        let mut eligible = Vec::with_capacity(3);
        if STR_TAGS.iter().any(|t| base_tags.contains(t)) {
            eligible.push(triplet[0].to_string());
        }
        if DEX_TAGS.iter().any(|t| base_tags.contains(t)) {
            eligible.push(triplet[1].to_string());
        }
        if INT_TAGS.iter().any(|t| base_tags.contains(t)) {
            eligible.push(triplet[2].to_string());
        }
        if eligible.len() == 1 {
            return ResolvedEssenceOutcome::GuaranteedMod(eligible.into_iter().next().unwrap());
        } else if !eligible.is_empty() {
            return ResolvedEssenceOutcome::AttributeChoice(eligible);
        }
    }

    ResolvedEssenceOutcome::AttributeChoice(triplet.into_iter().map(str::to_string).collect())
}

fn resolve_defence_essence_mod_id(base: &CraftBase, mod_tier_num: u8) -> &'static str {
    // Trust explicit armour/shield/focus tags BEFORE falling back to numeric defence fields
    // (avoids Runeforged bases with cross-stat secondary values resolving to the wrong defence mod).
    let tag_str = base.has_tag("str_armour")
        || base.has_tag("str_dex_armour")
        || base.has_tag("str_int_armour")
        || base.has_tag("str_dex_int_armour")
        || base.has_tag("str_shield")
        || base.has_tag("str_dex_shield")
        || base.has_tag("str_int_shield");
    let tag_dex = base.has_tag("dex_armour")
        || base.has_tag("str_dex_armour")
        || base.has_tag("dex_int_armour")
        || base.has_tag("str_dex_int_armour")
        || base.has_tag("dex_shield")
        || base.has_tag("str_dex_shield")
        || base.has_tag("dex_int_shield");
    let tag_int = base.has_tag("int_armour")
        || base.has_tag("str_int_armour")
        || base.has_tag("dex_int_armour")
        || base.has_tag("str_dex_int_armour")
        || base.has_tag("str_int_shield")
        || base.has_tag("dex_int_shield")
        || base.has_tag("focus");

    let (has_str, has_dex, has_int) = if tag_str || tag_dex || tag_int {
        (tag_str, tag_dex, tag_int)
    } else {
        (base.armour > 0.0, base.evasion > 0.0, base.energy_shield > 0.0)
    };

    match (has_str, has_dex, has_int, mod_tier_num) {
        (true, true, true, 2) => "LocalIncreasedArmourAndEvasionAndEnergyShield2",
        (true, true, true, 4) => "LocalIncreasedArmourAndEvasionAndEnergyShield4",
        (true, true, true, _) => "LocalIncreasedArmourAndEvasionAndEnergyShield5",

        (true, true, false, 2) => "LocalIncreasedArmourAndEvasion2",
        (true, true, false, 4) => "LocalIncreasedArmourAndEvasion4",
        (true, true, false, _) => "LocalIncreasedArmourAndEvasion5",

        (true, false, true, 2) => "LocalIncreasedArmourAndEnergyShield2",
        (true, false, true, 4) => "LocalIncreasedArmourAndEnergyShield4",
        (true, false, true, _) => "LocalIncreasedArmourAndEnergyShield5",

        // NOTE: Verified directly in PoB 2 0.27.0 Data/ModItem.lua: tier 5 has trailing underscore!
        (false, true, true, 2) => "LocalIncreasedEvasionAndEnergyShield2",
        (false, true, true, 4) => "LocalIncreasedEvasionAndEnergyShield4",
        (false, true, true, _) => "LocalIncreasedEvasionAndEnergyShield5_",

        (true, false, false, 2) => "LocalIncreasedPhysicalDamageReductionRatingPercent2",
        (true, false, false, 4) => "LocalIncreasedPhysicalDamageReductionRatingPercent4",
        (true, false, false, _) => "LocalIncreasedPhysicalDamageReductionRatingPercent5",

        (false, true, false, 2) => "LocalIncreasedEvasionRatingPercent2",
        (false, true, false, 4) => "LocalIncreasedEvasionRatingPercent4",
        (false, true, false, _) => "LocalIncreasedEvasionRatingPercent5",

        (false, false, true, 2) => "LocalIncreasedEnergyShieldPercent2",
        (false, false, true, 4) => "LocalIncreasedEnergyShieldPercent4",
        (false, false, true, _) => "LocalIncreasedEnergyShieldPercent5",

        // Defensive fallback if base has no tags/defence numbers
        (false, false, false, 2) => "LocalIncreasedPhysicalDamageReductionRatingPercent2",
        (false, false, false, 4) => "LocalIncreasedPhysicalDamageReductionRatingPercent4",
        (false, false, false, _) => "LocalIncreasedPhysicalDamageReductionRatingPercent5",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mod(id: &str, keys: &[&str], vals: &[u32], pool: ModPoolKind) -> CraftMod {
        CraftMod {
            id: id.to_string(),
            pool,
            affix: "Prefix".to_string(),
            name: "Test".to_string(),
            group: "TestGroup".to_string(),
            level: 1,
            stats: vec!["Test stat".to_string()],
            weight_keys: keys.iter().map(|s| s.to_string()).collect(),
            weight_vals: vals.to_vec(),
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![12345],
        }
    }

    #[test]
    fn ordered_weight_key_blocks_fire_spell_on_withered_wand() {
        let fire_mod = sample_mod(
            "GlobalFireSpellGemsLevelWeaponPrefix4",
            &["no_fire_spell_mods", "wand", "default"],
            &[0, 1, 0],
            ModPoolKind::Item,
        );
        let withered_tags: HashSet<&str> = [
            "default",
            "wand",
            "onehand",
            "no_fire_spell_mods",
            "no_cold_spell_mods",
            "no_lightning_spell_mods",
            "no_physical_spell_mods",
        ]
        .into_iter()
        .collect();
        let attuned_tags: HashSet<&str> = ["default", "wand", "onehand"].into_iter().collect();

        assert!(
            !is_mod_eligible_ordered(&fire_mod, &withered_tags),
            "no_fire_spell_mods appears BEFORE wand -> must return false"
        );
        assert!(
            is_mod_eligible_ordered(&fire_mod, &attuned_tags),
            "Attuned Wand lacks no_fire_spell_mods -> wand matches first with weight 1"
        );
    }

    #[test]
    fn ordered_weight_key_blocks_wrong_armour_subtype_before_body_armour() {
        let ar_ev_t1 = sample_mod(
            "LocalIncreasedArmourAndEvasion8",
            &[
                "int_armour",
                "str_int_armour",
                "dex_armour",
                "str_armour",
                "dex_int_armour",
                "str_dex_int_armour",
                "body_armour",
                "shield",
                "default",
            ],
            &[0, 0, 0, 0, 0, 0, 1, 1, 0],
            ModPoolKind::Item,
        );
        let es_body: HashSet<&str> = ["armour", "body_armour", "int_armour", "default"]
            .into_iter()
            .collect();
        let ar_ev_body: HashSet<&str> = ["armour", "body_armour", "str_dex_armour", "default"]
            .into_iter()
            .collect();

        assert!(!is_mod_eligible_ordered(&ar_ev_t1, &es_body));
        assert!(is_mod_eligible_ordered(&ar_ev_t1, &ar_ev_body));
    }

    #[test]
    fn veiled_equipment_filter_strips_historic_heart_and_genesis() {
        let historic = sample_mod(
            "HistoricAbyssJewelAttributesGrantExtraStrength",
            &["historic_abyss_jewel_1", "default"],
            &[1, 0],
            ModPoolKind::Veiled,
        );
        let heart = sample_mod(
            "UniqueHeartPrefixDamageGainedAsFire",
            &["heart_unique_jewel_prefix", "default"],
            &[1, 0],
            ModPoolKind::Veiled,
        );
        let genesis = sample_mod(
            "GenesisTreeBeltArchonEffect",
            &["amulet", "ring", "breach_desecration", "default"],
            &[0, 0, 1, 0],
            ModPoolKind::Veiled,
        );
        let real_eq = sample_mod(
            "AbyssModShieldAmanamuSuffixAllMaximumResistances",
            &["shield", "default", "amanamu_mod"],
            &[1, 0, 1],
            ModPoolKind::Veiled,
        );

        assert!(is_non_equipment_veiled_mod(&historic));
        assert!(is_non_equipment_veiled_mod(&heart));
        assert!(is_non_equipment_veiled_mod(&genesis));
        assert!(!is_non_equipment_veiled_mod(&real_eq));
    }

    #[test]
    fn essence_resolver_handles_defences_attributes_ring_body_and_abyss() {
        let es_chest = CraftBase {
            name: "Vile Robe".to_string(),
            item_type: "Body Armour".to_string(),
            tags: vec!["armour".into(), "body_armour".into(), "int_armour".into()],
            energy_shield: 180.0,
            ..Default::default()
        };
        let ev_es_boots = CraftBase {
            name: "Satin Slippers".to_string(),
            item_type: "Boots".to_string(),
            tags: vec!["armour".into(), "boots".into(), "dex_int_armour".into()],
            evasion: 80.0,
            energy_shield: 40.0,
            ..Default::default()
        };
        let ring = CraftBase {
            name: "Ruby Ring".to_string(),
            item_type: "Ring".to_string(),
            tags: vec!["ring".into(), "default".into()],
            ..Default::default()
        };
        let amulet = CraftBase {
            name: "Solar Amulet".to_string(),
            item_type: "Amulet".to_string(),
            tags: vec!["amulet".into(), "default".into()],
            ..Default::default()
        };

        let greater_enh = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyGreaterEssenceDefences".into(),
            name: "Greater Essence of Enhancement".into(),
            tier: "Greater".into(),
            mods: HashMap::from([
                ("Body Armour".into(), "EssenceDisplayDefences3".into()),
                ("Boots".into(), "EssenceDisplayDefences3".into()),
            ]),
            ..Default::default()
        };
        assert_eq!(
            EssenceResolver::resolve(&greater_enh, &es_chest),
            Some(ResolvedEssenceOutcome::GuaranteedMod(
                "LocalIncreasedEnergyShieldPercent5".into()
            ))
        );
        assert_eq!(
            EssenceResolver::resolve(&greater_enh, &ev_es_boots),
            Some(ResolvedEssenceOutcome::GuaranteedMod(
                "LocalIncreasedEvasionAndEnergyShield5_".into()
            ))
        );

        let perfect_inf = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyPerfectEssenceAttribute".into(),
            name: "Perfect Essence of the Infinite".into(),
            tier: "Perfect".into(),
            mods: HashMap::from([("Amulet".into(), "EssenceDisplayAttributes5".into())]),
            ..Default::default()
        };
        assert_eq!(
            EssenceResolver::resolve(&perfect_inf, &amulet),
            Some(ResolvedEssenceOutcome::AttributeChoice(vec![
                "EssencePercentStrength1".into(),
                "EssencePercentDexterity1".into(),
                "EssencePercentIntelligence1".into(),
            ]))
        );

        let greater_body = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            mods: HashMap::from([("Body Armour".into(), "IncreasedLife8".into())]),
            ..Default::default()
        };
        assert_eq!(
            EssenceResolver::resolve(&greater_body, &ring),
            Some(ResolvedEssenceOutcome::GuaranteedMod("IncreasedLife7".into()))
        );

        let abyss = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyCorruptedEssenceAbyss".into(),
            name: "Essence of the Abyss".into(),
            tier: "Corrupted".into(),
            mods: HashMap::new(),
            ..Default::default()
        };
        assert_eq!(
            EssenceResolver::resolve(&abyss, &ring),
            Some(ResolvedEssenceOutcome::MarkOfTheAbyssalLord)
        );
    }

    #[test]
    fn renamed_bases_1_0_and_non_3_3_caps() {
        let mut export = CraftPoolExport::default();
        export
            .renamed_bases
            .insert("Armoured Vest".into(), "Adorned Coat".into());
        export.bases.push(CraftBase {
            name: "Adorned Coat".into(),
            item_type: "Body Armour".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Dusk Ring".into(),
            item_type: "Ring".into(),
            implicit: "+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
            max_prefixes: 4,
            max_suffixes: 2,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Gloam Ring".into(),
            item_type: "Ring".into(),
            implicit: "-1 Prefix Modifier allowed\n+1 Suffix Modifier allowed".into(),
            max_prefixes: 2,
            max_suffixes: 4,
            ..Default::default()
        });
        let pool = CraftPool::from_export(export);

        assert_eq!(pool.normalize_base_name("Armoured Vest"), "Adorned Coat");
        assert_eq!(pool.find_base("Armoured Vest").unwrap().name, "Adorned Coat");
        assert_eq!(pool.max_affix_caps("Dusk Ring", "Ring", "Rare", &[]), (4, 2));
        assert_eq!(pool.max_affix_caps("Gloam Ring", "Ring", "Rare", &[]), (2, 4));
        // Non-3/3 Magic caps apply ±N base deltas to (1, 1) clamped to 0..=2!
        assert_eq!(pool.max_affix_caps("Dusk Ring", "Ring", "Magic", &[]), (2, 0));
        assert_eq!(pool.max_affix_caps("Gloam Ring", "Ring", "Magic", &[]), (0, 2));
        assert_eq!(pool.max_affix_caps("Absent Amulet", "Amulet", "Magic", &[]), (0, 0));
        // Corrupted Dusk Ring with replaced implicit (no Modifier allowed) stays (3, 3) / (1, 1).
        assert_eq!(
            pool.max_affix_caps_detailed(
                "Dusk Ring",
                "Ring",
                "Rare",
                &["+5% to Fire Resistance".into()],
                &[],
                true
            ),
            (3, 3)
        );
        // Rune / enchant cap modifiers layer on top of base caps (Serle's Triumph / Potent Liquid Contempt).
        assert_eq!(
            pool.max_affix_caps_detailed(
                "Adorned Coat",
                "Body Armour",
                "Rare",
                &[],
                &["+1 Suffix Modifier allowed".into()],
                false
            ),
            (3, 4)
        );
        assert_eq!(
            pool.max_affix_caps_detailed(
                "Ruby",
                "Jewel",
                "Rare",
                &[],
                &["+1 Prefix Modifier allowed".into()],
                false
            ),
            (3, 2)
        );
        assert_eq!(
            parse_base_affix_caps_from_implicits(
                "Absent Amulet",
                "Amulet",
                &[
                    "-1 Prefix Modifier allowed".into(),
                    "-1 Suffix Modifier allowed".into()
                ]
            ),
            (2, 2)
        );
    }

    #[test]
    fn bloodmark_grants_skill_detects_all_trigger_and_spend_variants() {
        let mut trigger_id = sample_mod(
            "ConquerorsBeltGrantsTriggerBloodNovaOnUsingLifeFlask1",
            &["belt", "default"],
            &[1, 0],
            ModPoolKind::Bloodmarked,
        );
        trigger_id.stats = vec!["Trigger Blood Nova when you use a Life Flask".into()];
        assert!(trigger_id.grants_skill());

        let mut spend_id = sample_mod(
            "ConquerorsGrantsSpendEnduranceChargeToTriggerCraterOnSlamLanding1",
            &["mace", "default"],
            &[1, 0],
            ModPoolKind::Bloodmarked,
        );
        spend_id.stats = vec!["Spend an Endurance Charge if able when you Slam to Trigger Crater".into()];
        assert!(spend_id.grants_skill());

        let mut sand_disks = sample_mod(
            "ConquerorsSwordVampiricSandDisks1",
            &["sword", "default"],
            &[1, 0],
            ModPoolKind::Bloodmarked,
        );
        sand_disks.stats = vec![
            "Your Sand Disks are Vampiric".into(),
            "Trigger Blood Pool when your Sand Disks expire".into(),
        ];
        assert!(sand_disks.grants_skill());

        let mut passive_bm = sample_mod(
            "ConquerorsMarakethRingReservationEfficiency1",
            &["ring", "default"],
            &[1, 0],
            ModPoolKind::Bloodmarked,
        );
        passive_bm.stats = vec!["(5-10)% increased Reservation Efficiency of Skills".into()];
        assert!(!passive_bm.grants_skill());
    }

    #[test]
    fn mod_pool_kind_new_variants_and_special_corrupted_slot() {
        assert_eq!(AffixSlot::from_lua_str("SpecialCorrupted"), AffixSlot::Corrupted);
        assert_eq!(serde_json::from_str::<ModPoolKind>("\"flask\"").unwrap(), ModPoolKind::Flask);
        assert_eq!(serde_json::from_str::<ModPoolKind>("\"charm\"").unwrap(), ModPoolKind::Charm);
        assert_eq!(serde_json::from_str::<ModPoolKind>("\"assassincoin\"").unwrap(), ModPoolKind::AssassinCoin);
        assert_eq!(serde_json::from_str::<ModPoolKind>("\"assassin_coin\"").unwrap(), ModPoolKind::AssassinCoin);
        assert_eq!(serde_json::from_str::<ModPoolKind>("\"future_pool_xyz\"").unwrap(), ModPoolKind::Unknown);
    }

    #[test]
    fn essence_attributes_collapses_on_single_attribute_base_and_defence_trusts_tags() {
        let mut export = CraftPoolExport::default();
        let vile_robe = CraftBase {
            name: "Vile Robe".into(),
            item_type: "Body Armour".into(),
            tags: vec!["armour".into(), "body_armour".into(), "int_armour".into(), "default".into()],
            energy_shield: 180.0,
            ..Default::default()
        };
        let runeforged_dex = CraftBase {
            name: "Runeforged Exquisite Vest".into(),
            item_type: "Body Armour".into(),
            tags: vec!["armour".into(), "body_armour".into(), "dex_armour".into(), "default".into()],
            evasion: 187.0,
            energy_shield: 58.0,
            ..Default::default()
        };
        export.bases.push(vile_robe.clone());
        export.bases.push(runeforged_dex.clone());
        export.mods.push(sample_mod("Strength6", &["str_armour", "ring", "default"], &[1, 1, 0], ModPoolKind::Item));
        export.mods.push(sample_mod("Dexterity6", &["dex_armour", "ring", "default"], &[1, 1, 0], ModPoolKind::Item));
        export.mods.push(sample_mod("Intelligence6", &["int_armour", "ring", "default"], &[1, 1, 0], ModPoolKind::Item));
        let pool = CraftPool::from_export(export);

        let greater_inf = CraftEssence {
            id: "CurrencyGreaterEssenceAttribute".into(),
            name: "Greater Essence of the Infinite".into(),
            tier: "Greater".into(),
            mods: HashMap::from([("Body Armour".into(), "EssenceDisplayAttributes3".into())]),
            ..Default::default()
        };
        assert_eq!(
            EssenceResolver::resolve_with_pool(&greater_inf, &vile_robe, &pool),
            Some(ResolvedEssenceOutcome::GuaranteedMod("Intelligence6".into()))
        );
        assert_eq!(
            EssenceResolver::resolve(&greater_inf, &vile_robe),
            Some(ResolvedEssenceOutcome::GuaranteedMod("Intelligence6".into()))
        );

        let greater_enh = CraftEssence {
            id: "CurrencyGreaterEssenceDefences".into(),
            name: "Greater Essence of Enhancement".into(),
            tier: "Greater".into(),
            mods: HashMap::from([("Body Armour".into(), "EssenceDisplayDefences3".into())]),
            ..Default::default()
        };
        assert_eq!(
            EssenceResolver::resolve(&greater_enh, &runeforged_dex),
            Some(ResolvedEssenceOutcome::GuaranteedMod(
                "LocalIncreasedEvasionRatingPercent5".into()
            ))
        );
    }

    #[test]
    fn eligible_mods_partitions_tier_rank_by_pool_and_rejects_unique_veiled_and_sorts_dup_bases() {
        let mut export = CraftPoolExport::default();
        // Duplicate non-hidden bases: higher req_level (endgame) must win!
        export.bases.push(CraftBase {
            name: "Ascetic Garb".into(),
            item_type: "Body Armour".into(),
            req_level: 16,
            hidden: false,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Ascetic Garb".into(),
            item_type: "Body Armour".into(),
            req_level: 68,
            hidden: false,
            ..Default::default()
        });
        // Same group name in ModItem (iLv 40, 80) and ModVeiled (iLv 65): ModItem must keep T1=80, T2=40!
        let mut m_item_lo = sample_mod("ItemLife1", &["body_armour", "default"], &[1, 0], ModPoolKind::Item);
        m_item_lo.group = "SharedLife".into();
        m_item_lo.level = 40;
        let mut m_item_hi = sample_mod("ItemLife2", &["body_armour", "default"], &[1, 0], ModPoolKind::Item);
        m_item_hi.group = "SharedLife".into();
        m_item_hi.level = 80;
        let mut m_veiled = sample_mod("VeiledLife", &["body_armour", "default"], &[1, 0], ModPoolKind::Veiled);
        m_veiled.group = "SharedLife".into();
        m_veiled.level = 65;
        let kulemak = sample_mod("UniqueKulemakChaos1", &["kulemak_abyss_special_prefix", "default"], &[1, 0], ModPoolKind::Veiled);
        let watcher = sample_mod("UniqueWatcherVeiledAoe", &["watcher_abyss_suffix", "default"], &[1, 0], ModPoolKind::Veiled);
        export.mods.extend([m_item_lo, m_item_hi, m_veiled, kulemak, watcher]);

        let pool = CraftPool::from_export(export);
        assert_eq!(pool.find_base("Ascetic Garb").unwrap().req_level, 68);

        let tags: HashSet<&str> = ["body_armour", "default"].into_iter().collect();
        let elig = pool.eligible_mods_for_item(
            &tags,
            82,
            &[ModPoolKind::Item, ModPoolKind::Veiled],
            None,
            true,
        );
        let item_lo = elig.iter().find(|e| e.mod_entry.id == "ItemLife1").unwrap();
        let item_hi = elig.iter().find(|e| e.mod_entry.id == "ItemLife2").unwrap();
        let veiled = elig.iter().find(|e| e.mod_entry.id == "VeiledLife").unwrap();
        assert_eq!((item_hi.tier_rank, item_hi.total_tiers_for_base), (1, 2));
        assert_eq!((item_lo.tier_rank, item_lo.total_tiers_for_base), (2, 2));
        assert_eq!((veiled.tier_rank, veiled.total_tiers_for_base), (1, 1));
        assert!(!elig.iter().any(|e| e.mod_entry.id.starts_with("Unique")));
    }
}
