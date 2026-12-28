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

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;

/// Structured error type for PoB 2 crafting pool loading and parsing.
#[derive(Debug)]
pub enum CraftPoolError {
    #[allow(dead_code)]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json(serde_json::Error),
    #[allow(dead_code)]
    InvalidFormat(String),
}

impl fmt::Display for CraftPoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "failed to read craft pool {}: {source}", path.display())
            }
            Self::Json(source) => {
                write!(f, "failed to parse export_craft_pool JSON bytes: {source}")
            }
            Self::InvalidFormat(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CraftPoolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json(source) => Some(source),
            Self::InvalidFormat(_) => None,
        }
    }
}

impl From<serde_json::Error> for CraftPoolError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}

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

impl ModPoolKind {
    pub const COUNT: usize = 9;

    #[inline]
    pub fn as_index(self) -> usize {
        match self {
            Self::Item => 0,
            Self::Veiled => 1,
            Self::Bloodmarked => 2,
            Self::Jewel => 3,
            Self::Corrupted => 4,
            Self::Flask => 5,
            Self::Charm => 6,
            Self::AssassinCoin => 7,
            Self::Unknown => 8,
        }
    }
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
        } else if s.eq_ignore_ascii_case("corrupted") || s.eq_ignore_ascii_case("specialcorrupted")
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

const TAG_POSITIVE_BIT: u16 = 0x8000;
const TAG_ID_MASK: u16 = 0x7FFF;

/// Compact per-mod interned metadata stored parallel to `CraftPool::mods`.
#[derive(Debug, Clone, Copy)]
struct ModCompactMeta {
    slot: AffixSlot,
    non_eq_veiled: bool,
    has_positive_weight: bool,
    group_id: u16,
    weight_off: u32,
    weight_len: u16,
    mod_tags_off: u32,
    mod_tags_len: u16,
    added_tags_off: u32,
    added_tags_len: u16,
    stat_ranges_off: u32,
    stat_ranges_len: u16,
    stat_skels_off: u32,
    stat_skels_len: u16,
}

/// Compact CSR bucket metadata for `mods_by_stat_skeleton`.
#[derive(Debug, Clone, Copy)]
struct SkelBucket {
    skel_id: u32,
    off: u32,
    len: u16,
    has_multiline: bool,
}

/// Zero-allocation iterator over interned or owned tag strings.
#[derive(Debug, Clone)]
pub enum TagIter<'a> {
    Interned {
        arena: &'a [u16],
        strings: &'a [Box<str>],
        idx: usize,
    },
    Owned {
        slice: &'a [String],
        idx: usize,
    },
}

impl<'a> Iterator for TagIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Interned {
                arena,
                strings,
                idx,
            } => {
                if *idx >= arena.len() {
                    return None;
                }
                let tid = (arena[*idx] & TAG_ID_MASK) as usize;
                *idx += 1;
                Some(strings[tid].as_ref())
            }
            Self::Owned { slice, idx } => {
                if *idx >= slice.len() {
                    return None;
                }
                let s = slice[*idx].as_str();
                *idx += 1;
                Some(s)
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = match self {
            Self::Interned { arena, idx, .. } => arena.len().saturating_sub(*idx),
            Self::Owned { slice, idx } => slice.len().saturating_sub(*idx),
        };
        (rem, Some(rem))
    }
}

/// Zero-allocation ordered iterator over `(weight_key, is_positive)` pairs.
#[derive(Debug, Clone)]
pub enum WeightRuleIter<'a> {
    Interned {
        arena: &'a [u16],
        strings: &'a [Box<str>],
        idx: usize,
    },
    Owned {
        keys: &'a [String],
        vals: &'a [u32],
        idx: usize,
    },
}

impl<'a> Iterator for WeightRuleIter<'a> {
    type Item = (&'a str, bool);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Interned {
                arena,
                strings,
                idx,
            } => {
                if *idx >= arena.len() {
                    return None;
                }
                let entry = arena[*idx];
                *idx += 1;
                let tid = (entry & TAG_ID_MASK) as usize;
                let pos = (entry & TAG_POSITIVE_BIT) != 0;
                Some((strings[tid].as_ref(), pos))
            }
            Self::Owned { keys, vals, idx } => {
                let n = keys.len().min(vals.len());
                if *idx >= n {
                    return None;
                }
                let item = (keys[*idx].as_str(), vals[*idx] > 0);
                *idx += 1;
                Some(item)
            }
        }
    }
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

    // Compact interned tag arena shared across bases & mods.
    tag_strings: Vec<Box<str>>,
    tag_to_id: HashMap<Box<str>, u16>,
    tag_arena: Vec<u16>,
    base_tag_ranges: Vec<(u32, u16)>,
    mod_meta: Vec<ModCompactMeta>,
    stat_ranges_arena: Vec<(f32, f32)>,
    stat_skels_arena: Vec<u32>,
    pool_mod_indices: Vec<u32>,
    pool_ranges: [(u32, u32); ModPoolKind::COUNT],
    rune_multi_patterns: Vec<Vec<Box<str>>>,

    // Compact CSR secondary indexes + sorted mod_by_id lookup.
    base_idx_csr: Vec<u32>,
    base_by_name_lower: HashMap<Box<str>, (u32, u16)>,
    renamed_lower: HashMap<Box<str>, Box<str>>,
    mod_by_id_sorted: Vec<u32>,
    group_idx_csr: Vec<u32>,
    mods_by_group: HashMap<Box<str>, (u32, u16)>,
    affix_idx_csr: Vec<u32>,
    mods_by_affix_lower: HashMap<Box<str>, (u32, u16)>,
    skel_idx_csr: Vec<u32>,
    mods_by_stat_skeleton: HashMap<Box<str>, SkelBucket>,
}

fn shrink_string(s: &mut String) {
    s.shrink_to_fit();
}

impl CraftPool {
    /// Parses the UTF-8 JSON bytes produced by `export_craft_pool` directly into a `CraftPool`,
    /// bypassing any intermediate `serde_json::Value` DOM allocation.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, CraftPoolError> {
        let export: CraftPoolExport = serde_json::from_slice(bytes)?;
        Ok(Self::from_export(export))
    }

    /// Parses the JSON output produced by `export_craft_pool`.
    pub fn from_json(json_str: &str) -> Result<Self, CraftPoolError> {
        Self::from_json_bytes(json_str.as_bytes())
    }

    /// Builds an indexed, memory-compact `CraftPool` from a `CraftPoolExport` (also used in unit tests).
    pub fn from_export(mut export: CraftPoolExport) -> Self {
        // 1. Build base name CSR index (non-hidden + higher req_level first).
        let mut base_buckets: HashMap<Box<str>, Vec<u32>> =
            HashMap::with_capacity(export.bases.len());
        for (idx, b) in export.bases.iter().enumerate() {
            let key: Box<str> = b.name.to_ascii_lowercase().into_boxed_str();
            base_buckets.entry(key).or_default().push(idx as u32);
        }
        let mut base_idx_csr: Vec<u32> = Vec::with_capacity(export.bases.len());
        let mut base_by_name_lower: HashMap<Box<str>, (u32, u16)> =
            HashMap::with_capacity(base_buckets.len());
        for (k, mut list) in base_buckets {
            list.sort_by_key(|&i| {
                let b = &export.bases[i as usize];
                (b.hidden, std::cmp::Reverse(b.req_level))
            });
            let off = base_idx_csr.len() as u32;
            let len = list.len().min(u16::MAX as usize) as u16;
            base_idx_csr.extend_from_slice(&list[..len as usize]);
            base_by_name_lower.insert(k, (off, len));
        }

        // 2. Compact renamed_bases -> renamed_lower and drop redundant map.
        let mut renamed_lower: HashMap<Box<str>, Box<str>> =
            HashMap::with_capacity(export.renamed_bases.len());
        for (old_name, new_name) in export.renamed_bases.drain() {
            renamed_lower.insert(
                old_name.to_ascii_lowercase().into_boxed_str(),
                new_name.into_boxed_str(),
            );
        }
        export.renamed_bases = HashMap::new();

        // 3. Intern all tags across bases and mods into ONE flat Vec<u16> arena.
        let mut tag_strings: Vec<Box<str>> = Vec::with_capacity(256);
        let mut tag_to_id: HashMap<Box<str>, u16> = HashMap::with_capacity(256);
        let mut intern_tag = |tag: &str| -> u16 {
            if let Some(&id) = tag_to_id.get(tag) {
                return id;
            }
            let id = tag_strings.len().min(TAG_ID_MASK as usize) as u16;
            let boxed: Box<str> = tag.into();
            tag_strings.push(boxed.clone());
            tag_to_id.insert(boxed, id);
            id
        };

        let mut tag_arena: Vec<u16> =
            Vec::with_capacity(export.bases.len() * 6 + export.mods.len() * 6);
        let mut base_tag_ranges: Vec<(u32, u16)> = Vec::with_capacity(export.bases.len());
        for b in &mut export.bases {
            let off = tag_arena.len() as u32;
            for t in &b.tags {
                let tid = intern_tag(t);
                tag_arena.push(tid);
            }
            let len = (tag_arena.len() as u32 - off).min(u16::MAX as u32) as u16;
            base_tag_ranges.push((off, len));
            // Drain redundant base.tags heap allocations into the arena.
            b.tags = Vec::new();
            shrink_string(&mut b.id);
            shrink_string(&mut b.name);
            shrink_string(&mut b.item_type);
            shrink_string(&mut b.sub_type);
            shrink_string(&mut b.implicit);
        }

        // 4. Build mod metadata, stat ranges/skeletons, pool partitions, and CSR indexes.
        let mod_count = export.mods.len();
        let mut mod_meta: Vec<ModCompactMeta> = Vec::with_capacity(mod_count);
        let mut stat_ranges_arena: Vec<(f32, f32)> = Vec::with_capacity(mod_count * 2);
        let mut stat_skels_arena: Vec<u32> = Vec::with_capacity(mod_count + 256);

        let mut group_to_id: HashMap<Box<str>, u16> = HashMap::with_capacity(1200);
        let mut next_group_id: u16 = 1; // 0 reserved for empty group ""
        let mut group_buckets: HashMap<Box<str>, Vec<u32>> = HashMap::with_capacity(1200);
        let mut affix_buckets: HashMap<Box<str>, Vec<u32>> = HashMap::with_capacity(1600);
        let mut skel_buckets: HashMap<Box<str>, (u32, bool, Vec<u32>)> =
            HashMap::with_capacity(1200);
        let mut next_skel_id: u32 = 1;
        let mut pool_buckets: [Vec<u32>; ModPoolKind::COUNT] = std::array::from_fn(|_| Vec::new());

        for (idx, m) in export.mods.iter_mut().enumerate() {
            let idx_u32 = idx as u32;
            let slot = m.slot();
            let non_eq_veiled = m.pool == ModPoolKind::Veiled && is_non_equipment_veiled_mod(m);
            pool_buckets[m.pool.as_index()].push(idx_u32);

            let group_id = if m.group.is_empty() {
                0
            } else if let Some(&gid) = group_to_id.get(m.group.as_str()) {
                gid
            } else {
                let gid = next_group_id;
                next_group_id = next_group_id.saturating_add(1);
                let boxed: Box<str> = m.group.as_str().into();
                group_to_id.insert(boxed, gid);
                gid
            };

            if !m.group.is_empty() {
                if let Some(vec) = group_buckets.get_mut(m.group.as_str()) {
                    vec.push(idx_u32);
                } else {
                    group_buckets.insert(m.group.as_str().into(), vec![idx_u32]);
                }
            }
            if !m.name.is_empty() {
                let key: Box<str> = m.name.to_ascii_lowercase().into_boxed_str();
                affix_buckets.entry(key).or_default().push(idx_u32);
            }

            // Pack ordered weight rules into tag_arena.
            let weight_off = tag_arena.len() as u32;
            let wn = m.weight_keys.len().min(m.weight_vals.len());
            let mut has_positive_weight = false;
            for i in 0..wn {
                let tid = intern_tag(&m.weight_keys[i]);
                let pos = m.weight_vals[i] > 0;
                if pos {
                    has_positive_weight = true;
                }
                tag_arena.push(tid | if pos { TAG_POSITIVE_BIT } else { 0 });
            }
            let weight_len = (tag_arena.len() as u32 - weight_off).min(u16::MAX as u32) as u16;

            // Pack mod_tags into tag_arena.
            let mod_tags_off = tag_arena.len() as u32;
            for t in &m.mod_tags {
                let tid = intern_tag(t);
                tag_arena.push(tid);
            }
            let mod_tags_len = (tag_arena.len() as u32 - mod_tags_off).min(u16::MAX as u32) as u16;

            // Pack added_tags into tag_arena.
            let added_tags_off = tag_arena.len() as u32;
            for t in &m.added_tags {
                let tid = intern_tag(t);
                tag_arena.push(tid);
            }
            let added_tags_len =
                (tag_arena.len() as u32 - added_tags_off).min(u16::MAX as u32) as u16;

            // Pre-parse stat ranges & stat skeleton IDs into flat arenas.
            let stat_ranges_off = stat_ranges_arena.len() as u32;
            let stat_skels_off = stat_skels_arena.len() as u32;
            let is_multiline = m.stats.len() >= 2;
            for stat in &m.stats {
                extract_template_ranges_f32(stat, &mut stat_ranges_arena);
                let skel = normalize_stat_skeleton(stat);
                if !skel.is_empty() {
                    let skel_id = if let Some(entry) = skel_buckets.get_mut(skel.as_str()) {
                        entry.1 |= is_multiline;
                        if entry.2.last().copied() != Some(idx_u32) {
                            entry.2.push(idx_u32);
                        }
                        entry.0
                    } else {
                        let sid = next_skel_id;
                        next_skel_id = next_skel_id.saturating_add(1);
                        skel_buckets
                            .insert(skel.into_boxed_str(), (sid, is_multiline, vec![idx_u32]));
                        sid
                    };
                    stat_skels_arena.push(skel_id);
                } else {
                    stat_skels_arena.push(0);
                }
            }
            let stat_ranges_len =
                (stat_ranges_arena.len() as u32 - stat_ranges_off).min(u16::MAX as u32) as u16;
            let stat_skels_len =
                (stat_skels_arena.len() as u32 - stat_skels_off).min(u16::MAX as u32) as u16;

            mod_meta.push(ModCompactMeta {
                slot,
                non_eq_veiled,
                has_positive_weight,
                group_id,
                weight_off,
                weight_len,
                mod_tags_off,
                mod_tags_len,
                added_tags_off,
                added_tags_len,
                stat_ranges_off,
                stat_ranges_len,
                stat_skels_off,
                stat_skels_len,
            });

            // Retain ONLY positive non-"default" weight_keys for single-stat single-hash Item mods
            // so external `trade_gen::resolve_stat_id` preferred_tag matching remains 100% intact.
            if m.pool == ModPoolKind::Item && m.stats.len() == 1 && m.trade_hashes.len() == 1 {
                let mut kept: Vec<String> = Vec::new();
                for i in 0..wn {
                    if m.weight_vals[i] > 0 && m.weight_keys[i] != "default" {
                        let mut k = std::mem::take(&mut m.weight_keys[i]);
                        k.shrink_to_fit();
                        kept.push(k);
                    }
                }
                kept.shrink_to_fit();
                m.weight_keys = kept;
            } else {
                m.weight_keys = Vec::new();
            }
            m.weight_vals = Vec::new();
            m.mod_tags = Vec::new();
            m.added_tags = Vec::new();

            shrink_string(&mut m.id);
            shrink_string(&mut m.affix);
            shrink_string(&mut m.name);
            shrink_string(&mut m.group);
            for st in &mut m.stats {
                shrink_string(st);
            }
            m.stats.shrink_to_fit();
            m.trade_hashes.shrink_to_fit();
        }

        // 5. Flatten pool partitions.
        let mut pool_mod_indices: Vec<u32> = Vec::with_capacity(mod_count);
        let mut pool_ranges: [(u32, u32); ModPoolKind::COUNT] = [(0, 0); ModPoolKind::COUNT];
        for (p_idx, bucket) in pool_buckets.into_iter().enumerate() {
            let start = pool_mod_indices.len() as u32;
            pool_mod_indices.extend(bucket);
            let end = pool_mod_indices.len() as u32;
            pool_ranges[p_idx] = (start, end);
        }

        // 6. Build sorted mod_by_id lookup (1 allocation; dedup keeps last index like HashMap::insert).
        let mut mod_by_id_sorted: Vec<u32> = (0..mod_count as u32).collect();
        mod_by_id_sorted.sort_by(|&a, &b| {
            export.mods[a as usize]
                .id
                .cmp(&export.mods[b as usize].id)
                .then_with(|| b.cmp(&a))
        });
        mod_by_id_sorted
            .dedup_by(|a, b| export.mods[*a as usize].id == export.mods[*b as usize].id);
        mod_by_id_sorted.shrink_to_fit();

        // 7. Flatten group / affix / skeleton CSR secondary indexes.
        let mut group_idx_csr: Vec<u32> = Vec::with_capacity(mod_count);
        let mut mods_by_group: HashMap<Box<str>, (u32, u16)> =
            HashMap::with_capacity(group_buckets.len());
        for (k, list) in group_buckets {
            let off = group_idx_csr.len() as u32;
            let len = list.len().min(u16::MAX as usize) as u16;
            group_idx_csr.extend_from_slice(&list[..len as usize]);
            mods_by_group.insert(k, (off, len));
        }

        let mut affix_idx_csr: Vec<u32> = Vec::with_capacity(mod_count);
        let mut mods_by_affix_lower: HashMap<Box<str>, (u32, u16)> =
            HashMap::with_capacity(affix_buckets.len());
        for (k, list) in affix_buckets {
            let off = affix_idx_csr.len() as u32;
            let len = list.len().min(u16::MAX as usize) as u16;
            affix_idx_csr.extend_from_slice(&list[..len as usize]);
            mods_by_affix_lower.insert(k, (off, len));
        }

        let mut skel_idx_csr: Vec<u32> = Vec::with_capacity(mod_count + 512);
        let mut mods_by_stat_skeleton: HashMap<Box<str>, SkelBucket> =
            HashMap::with_capacity(skel_buckets.len());
        for (k, (skel_id, has_multiline, list)) in skel_buckets {
            let off = skel_idx_csr.len() as u32;
            let len = list.len().min(u16::MAX as usize) as u16;
            skel_idx_csr.extend_from_slice(&list[..len as usize]);
            mods_by_stat_skeleton.insert(
                k,
                SkelBucket {
                    skel_id,
                    off,
                    len,
                    has_multiline,
                },
            );
        }

        // 8. Precompute distinct multi-line rune skeleton tuples (sorted longest-first) & drop slot payloads.
        let mut rune_multi_patterns: Vec<Vec<Box<str>>> = Vec::new();
        for r in &mut export.runes {
            for slot in r.slots.values() {
                if slot.stats.len() >= 2 {
                    let pat: Vec<Box<str>> = slot
                        .stats
                        .iter()
                        .map(|s| normalize_stat_skeleton(s))
                        .filter(|s| !s.is_empty())
                        .map(String::into_boxed_str)
                        .collect();
                    if pat.len() >= 2 && !rune_multi_patterns.contains(&pat) {
                        rune_multi_patterns.push(pat);
                    }
                }
            }
            r.slots = HashMap::new();
            shrink_string(&mut r.name);
        }
        rune_multi_patterns.sort_by_key(|a| std::cmp::Reverse(a.len()));
        rune_multi_patterns.shrink_to_fit();

        // 9. Prune unused liquid_emotion.mods & shrink remaining payload capacities.
        for emo in &mut export.liquid_emotions {
            emo.mods = HashMap::new();
            shrink_string(&mut emo.name);
            shrink_string(&mut emo.notable);
            shrink_string(&mut emo.kind);
            for r in &mut emo.recipe {
                shrink_string(r);
            }
            emo.recipe.shrink_to_fit();
            for st in &mut emo.stats {
                shrink_string(st);
            }
            emo.stats.shrink_to_fit();
        }
        for ess in &mut export.essences {
            shrink_string(&mut ess.id);
            shrink_string(&mut ess.name);
            shrink_string(&mut ess.tier);
            shrink_string(&mut ess.essence_type);
            ess.mods.shrink_to_fit();
        }

        shrink_string(&mut export.pob_version);
        export.bases.shrink_to_fit();
        export.mods.shrink_to_fit();
        export.essences.shrink_to_fit();
        export.liquid_emotions.shrink_to_fit();
        export.runes.shrink_to_fit();

        tag_strings.shrink_to_fit();
        tag_to_id.shrink_to_fit();
        tag_arena.shrink_to_fit();
        base_tag_ranges.shrink_to_fit();
        mod_meta.shrink_to_fit();
        stat_ranges_arena.shrink_to_fit();
        stat_skels_arena.shrink_to_fit();
        pool_mod_indices.shrink_to_fit();
        base_idx_csr.shrink_to_fit();
        base_by_name_lower.shrink_to_fit();
        renamed_lower.shrink_to_fit();
        group_idx_csr.shrink_to_fit();
        mods_by_group.shrink_to_fit();
        affix_idx_csr.shrink_to_fit();
        mods_by_affix_lower.shrink_to_fit();
        skel_idx_csr.shrink_to_fit();
        mods_by_stat_skeleton.shrink_to_fit();

        Self {
            pob_version: export.pob_version,
            bases: export.bases,
            renamed_bases: export.renamed_bases,
            mods: export.mods,
            essences: export.essences,
            liquid_emotions: export.liquid_emotions,
            runes: export.runes,
            tag_strings,
            tag_to_id,
            tag_arena,
            base_tag_ranges,
            mod_meta,
            stat_ranges_arena,
            stat_skels_arena,
            pool_mod_indices,
            pool_ranges,
            rune_multi_patterns,
            base_idx_csr,
            base_by_name_lower,
            renamed_lower,
            mod_by_id_sorted,
            group_idx_csr,
            mods_by_group,
            affix_idx_csr,
            mods_by_affix_lower,
            skel_idx_csr,
            mods_by_stat_skeleton,
        }
    }

    /// O(1) index recovery if `m` points into `self.mods` (100% safe Rust).
    #[inline]
    pub fn mod_index_of(&self, m: &CraftMod) -> Option<usize> {
        let base = self.mods.as_ptr() as usize;
        let ptr = (m as *const CraftMod) as usize;
        let stride = std::mem::size_of::<CraftMod>();
        if ptr >= base && stride > 0 {
            let diff = ptr - base;
            if diff.is_multiple_of(stride) {
                let idx = diff / stride;
                if idx < self.mods.len() {
                    return Some(idx);
                }
            }
        }
        None
    }

    /// O(1) index recovery if `b` points into `self.bases` (100% safe Rust).
    #[inline]
    pub fn base_index_of(&self, b: &CraftBase) -> Option<usize> {
        let base = self.bases.as_ptr() as usize;
        let ptr = (b as *const CraftBase) as usize;
        let stride = std::mem::size_of::<CraftBase>();
        if ptr >= base && stride > 0 {
            let diff = ptr - base;
            if diff.is_multiple_of(stride) {
                let idx = diff / stride;
                if idx < self.bases.len() {
                    return Some(idx);
                }
            }
        }
        None
    }

    /// Returns the affix slot of `m` using O(1) precomputed metadata when `m` belongs to `self`.
    #[inline]
    pub fn mod_slot(&self, m: &CraftMod) -> AffixSlot {
        if let Some(idx) = self.mod_index_of(m) {
            self.mod_meta[idx].slot
        } else {
            m.slot()
        }
    }

    /// Zero-alloc iterator over `m`'s `mod_tags` (reading from the interned arena when in `self`).
    #[inline]
    pub fn mod_tags_iter<'a>(&'a self, m: &'a CraftMod) -> TagIter<'a> {
        if let Some(idx) = self.mod_index_of(m) {
            let meta = self.mod_meta[idx];
            let s = meta.mod_tags_off as usize;
            let e = s + meta.mod_tags_len as usize;
            TagIter::Interned {
                arena: &self.tag_arena[s..e],
                strings: &self.tag_strings,
                idx: 0,
            }
        } else {
            TagIter::Owned {
                slice: &m.mod_tags,
                idx: 0,
            }
        }
    }

    /// Zero-alloc iterator over `m`'s dynamic `added_tags`.
    #[inline]
    pub fn mod_added_tags_iter<'a>(&'a self, m: &'a CraftMod) -> TagIter<'a> {
        if let Some(idx) = self.mod_index_of(m) {
            let meta = self.mod_meta[idx];
            let s = meta.added_tags_off as usize;
            let e = s + meta.added_tags_len as usize;
            TagIter::Interned {
                arena: &self.tag_arena[s..e],
                strings: &self.tag_strings,
                idx: 0,
            }
        } else {
            TagIter::Owned {
                slice: &m.added_tags,
                idx: 0,
            }
        }
    }

    #[inline]
    pub fn mod_has_added_tags(&self, m: &CraftMod) -> bool {
        if let Some(idx) = self.mod_index_of(m) {
            self.mod_meta[idx].added_tags_len > 0
        } else {
            !m.added_tags.is_empty()
        }
    }

    /// Zero-alloc ordered iterator over `(weight_key, is_positive)` pairs for `m`.
    #[inline]
    pub fn mod_weight_rules_iter<'a>(&'a self, m: &'a CraftMod) -> WeightRuleIter<'a> {
        if let Some(idx) = self.mod_index_of(m) {
            let meta = self.mod_meta[idx];
            let s = meta.weight_off as usize;
            let e = s + meta.weight_len as usize;
            WeightRuleIter::Interned {
                arena: &self.tag_arena[s..e],
                strings: &self.tag_strings,
                idx: 0,
            }
        } else {
            WeightRuleIter::Owned {
                keys: &m.weight_keys,
                vals: &m.weight_vals,
                idx: 0,
            }
        }
    }

    #[inline]
    pub fn mod_has_positive_weight(&self, m: &CraftMod) -> bool {
        if let Some(idx) = self.mod_index_of(m) {
            self.mod_meta[idx].has_positive_weight
        } else {
            m.weight_vals.iter().any(|&v| v > 0)
        }
    }

    /// Ordered first-match `weightKey` check using the interned tag arena when `m` belongs to `self`.
    #[inline]
    pub fn is_mod_eligible(&self, m: &CraftMod, effective_tags: &HashSet<&str>) -> bool {
        for (key, is_pos) in self.mod_weight_rules_iter(m) {
            if effective_tags.contains(key) {
                return is_pos;
            }
        }
        false
    }

    /// Zero-alloc iterator over `b`'s base tags (interned arena when `b` belongs to `self`).
    #[inline]
    pub fn base_tags_iter<'a>(&'a self, b: &'a CraftBase) -> TagIter<'a> {
        if let Some(idx) = self.base_index_of(b) {
            let (off, len) = self.base_tag_ranges[idx];
            let s = off as usize;
            let e = s + len as usize;
            TagIter::Interned {
                arena: &self.tag_arena[s..e],
                strings: &self.tag_strings,
                idx: 0,
            }
        } else {
            TagIter::Owned {
                slice: &b.tags,
                idx: 0,
            }
        }
    }

    #[inline]
    pub fn base_has_tag(&self, b: &CraftBase, tag: &str) -> bool {
        self.base_tags_iter(b).any(|t| t == tag)
    }

    #[inline]
    pub fn rune_multi_patterns(&self) -> &[Vec<Box<str>>] {
        &self.rune_multi_patterns
    }

    #[inline]
    pub fn stat_skeleton_lookup(&self, skel: &str) -> Option<(u32, &[u32], bool)> {
        let bucket = self.mods_by_stat_skeleton.get(skel)?;
        let s = bucket.off as usize;
        let e = s + bucket.len as usize;
        Some((
            bucket.skel_id,
            &self.skel_idx_csr[s..e],
            bucket.has_multiline,
        ))
    }

    #[inline]
    pub fn stat_skeleton_id(&self, skel: &str) -> Option<u32> {
        self.mods_by_stat_skeleton.get(skel).map(|b| b.skel_id)
    }

    #[inline]
    pub fn mod_stat_ranges(&self, m: &CraftMod) -> Option<&[(f32, f32)]> {
        let idx = self.mod_index_of(m)?;
        let meta = self.mod_meta[idx];
        let s = meta.stat_ranges_off as usize;
        let e = s + meta.stat_ranges_len as usize;
        Some(&self.stat_ranges_arena[s..e])
    }

    #[inline]
    pub fn mod_stat_skel_ids(&self, m: &CraftMod) -> Option<&[u32]> {
        let idx = self.mod_index_of(m)?;
        let meta = self.mod_meta[idx];
        let s = meta.stat_skels_off as usize;
        let e = s + meta.stat_skels_len as usize;
        Some(&self.stat_skels_arena[s..e])
    }

    #[inline]
    pub fn mods_in_group_indices(&self, group: &str) -> &[u32] {
        if let Some(&(off, len)) = self.mods_by_group.get(group) {
            let s = off as usize;
            &self.group_idx_csr[s..s + len as usize]
        } else {
            &[]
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
        if let Some(new_name) = self.renamed_lower.get(low.as_str()) {
            return new_name.as_ref();
        }
        trimmed
    }

    /// Strips leading PoE 2 base item qualifiers (`Superior `, `Exceptional `, `Socketed `)
    /// and returns `(trimmed_rest, byte_offset_in_original)`.
    pub fn strip_leading_qualifiers(name: &str) -> (&str, usize) {
        let trimmed_start = name.trim_start();
        let mut off = name.len() - trimmed_start.len();
        let mut s = trimmed_start.trim_end();
        loop {
            let mut stripped = false;
            for lead in ["Superior ", "Exceptional ", "Socketed "] {
                if s.len() >= lead.len()
                    && s.is_char_boundary(lead.len())
                    && s[..lead.len()].eq_ignore_ascii_case(lead)
                {
                    let rest = &s[lead.len()..];
                    let rest_trim = rest.trim_start();
                    off += lead.len() + (rest.len() - rest_trim.len());
                    s = rest_trim;
                    stripped = true;
                    break;
                }
            }
            if !stripped {
                break;
            }
        }
        (s, off)
    }

    fn find_base_exact(&self, name: &str) -> Option<&CraftBase> {
        let canonical = self.normalize_base_name(name);
        let low = canonical.to_ascii_lowercase();
        if let Some(&(off, len)) = self.base_by_name_lower.get(low.as_str())
            && len > 0
        {
            return Some(&self.bases[self.base_idx_csr[off as usize] as usize]);
        }
        // Fallback: strip parenthetical suffix like "Two-Stone Ring (Fire/Cold)" or "(Tier 5)".
        if let Some(stripped) = canonical.split(" (").next() {
            let slow = stripped.trim().to_ascii_lowercase();
            if let Some(&(off, len)) = self.base_by_name_lower.get(slow.as_str())
                && len > 0
            {
                return Some(&self.bases[self.base_idx_csr[off as usize] as usize]);
            }
        }
        None
    }

    /// Looks up a base item by exact display name (case-insensitive, applying `RenamedBases_1_0`
    /// and stripping leading `"Superior "` / `"Exceptional "` / `"Socketed "` qualifiers).
    pub fn find_base(&self, name: &str) -> Option<&CraftBase> {
        if let Some(b) = self.find_base_exact(name) {
            return Some(b);
        }
        let (stripped, _) = Self::strip_leading_qualifiers(name);
        if stripped.len() < name.trim().len() {
            return self.find_base_exact(stripped);
        }
        None
    }

    /// Finds the longest known base name occurring inside a Magic item title, returning
    /// `(base, start_byte, end_byte)` as a byte span within `magic_name`.
    ///
    /// Handles bases containing `" of "` (such as `"Fists of Stone"` in
    /// `"Bully's Fists of Stone of the Lizard"`) by testing `" of "` boundaries right-to-left,
    /// handles renamed pre-1.0 bases (returning the matched substring span in `magic_name`),
    /// and enforces word-boundary starts.
    pub fn find_base_span_in_magic_name(
        &self,
        magic_name: &str,
    ) -> Option<(&CraftBase, usize, usize)> {
        let (title, lead_off) = Self::strip_leading_qualifiers(magic_name);
        if title.is_empty() {
            return None;
        }

        // Collect candidate end positions right-to-left: full title first, then every " of " boundary.
        let title_low = title.to_ascii_lowercase();
        let mut candidate_ends: Vec<usize> = Vec::with_capacity(4);
        candidate_ends.push(title.len());
        let mut search_end = title_low.len();
        while let Some(pos) = title_low[..search_end].rfind(" of ") {
            if pos > 0 {
                candidate_ends.push(pos);
            }
            search_end = pos;
        }

        // Collect word-boundary byte starts within `title`.
        let mut word_starts: Vec<usize> = Vec::with_capacity(8);
        let mut prev_ws = true;
        for (idx, ch) in title.char_indices() {
            if ch.is_whitespace() {
                prev_ws = true;
            } else if prev_ws {
                word_starts.push(idx);
                prev_ws = false;
            }
        }

        for end in candidate_ends {
            let head = title[..end].trim_end();
            let head_len = head.len();
            if head_len == 0 {
                continue;
            }
            for &ws in &word_starts {
                if ws >= head_len {
                    break;
                }
                let candidate = &head[ws..head_len];
                if let Some(b) = self.find_base_exact(candidate) {
                    return Some((b, lead_off + ws, lead_off + head_len));
                }
            }
        }
        None
    }

    /// Finds the longest known base name occurring inside a Magic item title
    /// (e.g. `"Athlete's Dusk Ring of Tzteosh"` -> `Dusk Ring`,
    /// `"Bully's Fists of Stone of the Lizard"` -> `Fists of Stone`).
    pub fn find_base_in_magic_name(&self, magic_name: &str) -> Option<&CraftBase> {
        self.find_base_span_in_magic_name(magic_name)
            .map(|(b, _, _)| b)
    }

    pub fn find_mod(&self, id: &str) -> Option<&CraftMod> {
        self.mod_by_id_sorted
            .binary_search_by(|&idx| self.mods[idx as usize].id.as_str().cmp(id))
            .ok()
            .map(|pos| &self.mods[self.mod_by_id_sorted[pos] as usize])
    }

    pub fn mods_in_group(&self, group: &str) -> Vec<&CraftMod> {
        self.mods_in_group_indices(group)
            .iter()
            .map(|&i| &self.mods[i as usize])
            .collect()
    }

    pub fn find_mods_by_affix_name(&self, affix_name: &str) -> Vec<&CraftMod> {
        let low = affix_name.trim().to_ascii_lowercase();
        if let Some(&(off, len)) = self.mods_by_affix_lower.get(low.as_str()) {
            let s = off as usize;
            self.affix_idx_csr[s..s + len as usize]
                .iter()
                .map(|&i| &self.mods[i as usize])
                .collect()
        } else {
            Vec::new()
        }
    }

    pub fn find_mods_by_stat_line(&self, stat_line: &str) -> Vec<&CraftMod> {
        let skel = normalize_stat_skeleton(stat_line);
        if let Some(bucket) = self.mods_by_stat_skeleton.get(skel.as_str()) {
            let s = bucket.off as usize;
            self.skel_idx_csr[s..s + bucket.len as usize]
                .iter()
                .map(|&i| &self.mods[i as usize])
                .collect()
        } else {
            Vec::new()
        }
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
        // Convert effective_tags once into a stack `[u64; 4]` bitset (256 interned tags fit on stack;
        // live PoE 2 pool has 167 unique tags!).
        let use_stack = self.tag_strings.len() <= 256;
        let mut stack_bits = [0u64; 4];
        let mut heap_bits: Vec<u64> = if use_stack {
            Vec::new()
        } else {
            vec![0u64; self.tag_strings.len().div_ceil(64)]
        };
        for &tag in effective_tags {
            if let Some(&tid) = self.tag_to_id.get(tag) {
                let idx = tid as usize;
                if use_stack {
                    stack_bits[idx >> 6] |= 1u64 << (idx & 63);
                } else {
                    heap_bits[idx >> 6] |= 1u64 << (idx & 63);
                }
            }
        }

        // Partition strictly by `(pool, group_id, slot)` into a 256-bit `[u128; 2]` level mask
        // (zero inner Vec allocations, zero sort/dedup!).
        let mut group_masks: HashMap<u32, [u128; 2]> = HashMap::with_capacity(96);
        let mut eligible_raw: Vec<(usize, u32)> = Vec::with_capacity(192);
        let mut seen_pool_mask: u16 = 0;

        for &pk in pools {
            let p_idx = pk.as_index();
            let p_bit = 1u16 << p_idx;
            if (seen_pool_mask & p_bit) != 0 {
                continue;
            }
            seen_pool_mask |= p_bit;
            let (r_start, r_end) = self.pool_ranges[p_idx];
            for &mod_idx_u32 in &self.pool_mod_indices[r_start as usize..r_end as usize] {
                let mod_idx = mod_idx_u32 as usize;
                let meta = self.mod_meta[mod_idx];
                if pk == ModPoolKind::Veiled && equipment_only_veiled && meta.non_eq_veiled {
                    continue;
                }
                if let Some(want_slot) = slot_filter
                    && meta.slot != want_slot
                {
                    continue;
                }

                // Ordered first-match weight rule evaluation via 1-ns bit tests.
                let ws = meta.weight_off as usize;
                let we = ws + meta.weight_len as usize;
                let mut is_elig = false;
                for &entry in &self.tag_arena[ws..we] {
                    let tid = (entry & TAG_ID_MASK) as usize;
                    let present = if use_stack {
                        (stack_bits[tid >> 6] & (1u64 << (tid & 63))) != 0
                    } else {
                        (heap_bits[tid >> 6] & (1u64 << (tid & 63))) != 0
                    };
                    if present {
                        is_elig = (entry & TAG_POSITIVE_BIT) != 0;
                        break;
                    }
                }
                if !is_elig {
                    continue;
                }

                let m = &self.mods[mod_idx];
                let slot_u32 = match meta.slot {
                    AffixSlot::Prefix => 0u32,
                    AffixSlot::Suffix => 1u32,
                    AffixSlot::Corrupted => 2u32,
                    AffixSlot::Unknown => 3u32,
                };
                let gkey = ((p_idx as u32) << 24) | (slot_u32 << 16) | (meta.group_id as u32);
                let mask = group_masks.entry(gkey).or_insert([0u128; 2]);
                let lvl = m.level;
                mask[(lvl >> 7) as usize] |= 1u128 << (lvl & 127);

                if lvl <= ilvl {
                    eligible_raw.push((mod_idx, gkey));
                }
            }
        }

        let mut out = Vec::with_capacity(eligible_raw.len());
        for (mod_idx, gkey) in eligible_raw {
            let m = &self.mods[mod_idx];
            let mask = group_masks.get(&gkey).copied().unwrap_or([0u128; 2]);
            let total = (mask[0].count_ones() + mask[1].count_ones())
                .max(1)
                .min(u8::MAX as u32) as u8;
            let lvl = m.level;
            let higher = if lvl < 128 {
                let hi0 = if lvl == 127 {
                    0
                } else {
                    (mask[0] >> (lvl + 1)).count_ones()
                };
                hi0 + mask[1].count_ones()
            } else {
                let s = lvl - 128;
                if s == 127 {
                    0
                } else {
                    (mask[1] >> (s + 1)).count_ones()
                }
            };
            let rank = (higher + 1).min(u8::MAX as u32) as u8;
            out.push(EligibleMod {
                mod_entry: m,
                tier_rank: rank,
                total_tiers_for_base: total,
            });
        }
        out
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
    // Strip Alt+Ctrl+C roll annotation such as `+1(1)` or `-1(-1)`.
    let num_tok = token.split('(').next().unwrap_or(token);
    if num_tok.starts_with('+') || num_tok.starts_with('-') {
        num_tok.parse::<i16>().ok()
    } else {
        None
    }
}

/// Extracts `(lo, hi)` numeric template ranges from a mod stat line directly into `out`.
pub fn extract_template_ranges_f32(stat: &str, out: &mut Vec<(f32, f32)>) {
    let bytes = stat.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = stat[i + 1..].find(')')
        {
            let inner = stat[i + 1..i + 1 + close_rel].trim();
            let search_start = usize::from(inner.starts_with('-'));
            if let Some(dash_rel) = inner[search_start..].find('-') {
                let dash = search_start + dash_rel;
                if let (Ok(a), Ok(b)) = (
                    inner[..dash].trim().parse::<f32>(),
                    inner[dash + 1..].trim().parse::<f32>(),
                ) {
                    out.push((a, b));
                    i += close_rel + 2;
                    continue;
                }
            }
        }
        if bytes[i].is_ascii_digit() {
            let start = if i > 0
                && bytes[i - 1] == b'-'
                && (i == 1 || !bytes[i - 2].is_ascii_alphanumeric())
            {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = stat[start..i].parse::<f32>() {
                out.push((v, v));
            }
            continue;
        }
        i += 1;
    }
}

/// Normalizes a stat template or rolled stat line into a numeric-stripped skeleton
/// for fast fuzzy mod matching (e.g. `"+(80-99) to maximum Life"` and `"+92 to maximum Life"`
/// both normalize to `"+# to maximum life"`, and signed ranges `(-50-30)%` / `-20(-50-30)%` / `-20%`
/// all normalize to `#%`). Single heap allocation!
pub fn normalize_stat_skeleton(line: &str) -> String {
    let mut trimmed = line.trim();
    loop {
        let mut stripped = false;
        for suf in [
            "(fractured)",
            "(forgemarked)",
            "(desecrated)",
            "(implicit)",
            "(enchant)",
            "(rune)",
            "(crafted)",
            "(augmented)",
            "(unmet)",
            "(scourged)",
            "(mutated)",
            "(unscalable)",
        ] {
            if trimmed.len() >= suf.len()
                && trimmed.is_char_boundary(trimmed.len() - suf.len())
                && trimmed[trimmed.len() - suf.len()..].eq_ignore_ascii_case(suf)
            {
                trimmed = trimmed[..trimmed.len() - suf.len()].trim_end();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }

    let mut out = String::with_capacity(trimmed.len());
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut pending_space = false;
    while i < bytes.len() {
        let b = bytes[i];
        // Handle parenthesized numeric ranges like `(80-99)` / `(-50-30)` and inline `(unscalable)`.
        if b == b'('
            && let Some(close_rel) = trimmed[i + 1..].find(')')
        {
            let inner = trimmed[i + 1..i + 1 + close_rel].trim();
            if inner.eq_ignore_ascii_case("unscalable") {
                i += close_rel + 2;
                continue;
            }
            if !inner.is_empty()
                && inner
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'+' | b' '))
                && inner.bytes().any(|c| c.is_ascii_digit())
            {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                if !out.ends_with('#') {
                    out.push('#');
                }
                i += close_rel + 2;
                continue;
            }
        }
        // Handle rolled numbers (including leading `-` on negative numbers like `-20%` or `-0.3`,
        // so negative rolls match signed templates like `(-50-30)%`).
        let is_leading_neg_num = b == b'-'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit()
                || (bytes[i + 1] == b'('
                    && trimmed[i + 2..].find(')').is_some_and(|rel| {
                        let inner = trimmed[i + 2..i + 2 + rel].trim();
                        !inner.is_empty()
                            && inner.bytes().all(|c| {
                                c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'+' | b' ')
                            })
                            && inner.bytes().any(|c| c.is_ascii_digit())
                    })));
        if is_leading_neg_num {
            if bytes[i + 1] == b'(' {
                // Skip leading `-` and let the next iteration consume `(...)` as `#`.
                i += 1;
                continue;
            }
            i += 1;
        }
        if i < bytes.len() && bytes[i].is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            // If immediately followed by an advanced range `(min-max)`, swallow it too.
            if i < bytes.len()
                && bytes[i] == b'('
                && let Some(close_rel) = trimmed[i + 1..].find(')')
            {
                let inner = trimmed[i + 1..i + 1 + close_rel].trim();
                if !inner.is_empty()
                    && inner
                        .bytes()
                        .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'+' | b' '))
                    && inner.bytes().any(|c| c.is_ascii_digit())
                {
                    i += close_rel + 2;
                }
            }
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            if !out.ends_with('#') {
                out.push('#');
            }
            continue;
        }
        if b.is_ascii() {
            if b.is_ascii_whitespace() {
                if !out.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                out.push(b.to_ascii_lowercase() as char);
            }
            i += 1;
            continue;
        }
        let Some(ch) = trimmed[i..].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
        i += ch.len_utf8();
    }
    out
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
#[derive(Debug)]
pub struct EssenceResolver;

impl EssenceResolver {
    /// Maps a `CraftBase` to the exact slot key used in PoB 2's `Data/Essence.lua`.
    pub fn essence_slot_key(base: &CraftBase) -> &'static str {
        Self::essence_slot_key_with_pool(base, None)
    }

    pub fn essence_slot_key_with_pool(base: &CraftBase, pool: Option<&CraftPool>) -> &'static str {
        let has_tag = |tag: &str| -> bool {
            pool.map_or_else(|| base.has_tag(tag), |p| p.base_has_tag(base, tag))
        };
        match base.item_type.as_str() {
            "Shield" => {
                if has_tag("str_shield") {
                    "TowerShield"
                } else if has_tag("dex_shield") {
                    "Buckler"
                } else if has_tag("str_dex_shield") {
                    "Targe"
                } else if has_tag("str_int_shield") || has_tag("dex_int_shield") {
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
            "Staff" => {
                if base.sub_type.eq_ignore_ascii_case("Warstaff") || has_tag("warstaff") {
                    "Warstaff"
                } else {
                    "Staff"
                }
            }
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
                if has_tag("warstaff") {
                    "Warstaff"
                } else if has_tag("trap") {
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
            let resolved = resolve_defence_essence_mod_id_with_pool(base, def_tier, pool);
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
    pub fn resolve(essence: &CraftEssence, base: &CraftBase) -> Option<ResolvedEssenceOutcome> {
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
        if essence
            .id
            .eq_ignore_ascii_case("Metadata/Items/Currency/CurrencyCorruptedEssenceAbyss")
            || essence.name.eq_ignore_ascii_case("Essence of the Abyss")
        {
            // Applies to Rare equipment (non-jewel, non-flask, non-charm).
            if matches!(base.item_type.as_str(), "Jewel" | "Flask" | "Charm") {
                return None;
            }
            return Some(ResolvedEssenceOutcome::MarkOfTheAbyssalLord);
        }

        let slot_key = Self::essence_slot_key_with_pool(base, pool);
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
                || essence
                    .name
                    .eq_ignore_ascii_case("Greater Essence of the Body"))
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
    let base_tags: HashSet<&str> = match pool {
        Some(p) => p.base_tags_iter(base).collect(),
        None => base.tags.iter().map(String::as_str).collect(),
    };

    // 1. Pool-backed exact eligibility via interned ordered weight rules when pool mods carry
    //    real positive weight keys (Essence-exclusive `EssencePercent*` mods have all-zero
    //    spawn weights so they fall through to all 3 on Amulets).
    if let Some(p) = pool {
        let mut eligible = Vec::with_capacity(3);
        let mut saw_positive_weight_mod = false;
        for &mid in &triplet {
            if let Some(cm) = p.find_mod(mid) {
                if p.mod_has_positive_weight(cm) {
                    saw_positive_weight_mod = true;
                    if p.is_mod_eligible(cm, &base_tags) {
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

fn resolve_defence_essence_mod_id_with_pool(
    base: &CraftBase,
    mod_tier_num: u8,
    pool: Option<&CraftPool>,
) -> &'static str {
    let has_tag = |tag: &str| -> bool {
        pool.map_or_else(|| base.has_tag(tag), |p| p.base_has_tag(base, tag))
    };
    // Trust explicit armour/shield/focus tags BEFORE falling back to numeric defence fields
    // (avoids Runeforged bases with cross-stat secondary values resolving to the wrong defence mod).
    let tag_str = has_tag("str_armour")
        || has_tag("str_dex_armour")
        || has_tag("str_int_armour")
        || has_tag("str_dex_int_armour")
        || has_tag("str_shield")
        || has_tag("str_dex_shield")
        || has_tag("str_int_shield");
    let tag_dex = has_tag("dex_armour")
        || has_tag("str_dex_armour")
        || has_tag("dex_int_armour")
        || has_tag("str_dex_int_armour")
        || has_tag("dex_shield")
        || has_tag("str_dex_shield")
        || has_tag("dex_int_shield");
    let tag_int = has_tag("int_armour")
        || has_tag("str_int_armour")
        || has_tag("dex_int_armour")
        || has_tag("str_dex_int_armour")
        || has_tag("str_int_shield")
        || has_tag("dex_int_shield")
        || has_tag("focus");

    let (has_str, has_dex, has_int) = if tag_str || tag_dex || tag_int {
        (tag_str, tag_dex, tag_int)
    } else {
        (
            base.armour > 0.0,
            base.evasion > 0.0,
            base.energy_shield > 0.0,
        )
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
            Some(ResolvedEssenceOutcome::GuaranteedMod(
                "IncreasedLife7".into()
            ))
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
        assert_eq!(
            pool.find_base("Armoured Vest").unwrap().name,
            "Adorned Coat"
        );
        assert_eq!(
            pool.max_affix_caps("Dusk Ring", "Ring", "Rare", &[]),
            (4, 2)
        );
        assert_eq!(
            pool.max_affix_caps("Gloam Ring", "Ring", "Rare", &[]),
            (2, 4)
        );
        // Non-3/3 Magic caps apply ±N base deltas to (1, 1) clamped to 0..=2!
        assert_eq!(
            pool.max_affix_caps("Dusk Ring", "Ring", "Magic", &[]),
            (2, 0)
        );
        assert_eq!(
            pool.max_affix_caps("Gloam Ring", "Ring", "Magic", &[]),
            (0, 2)
        );
        assert_eq!(
            pool.max_affix_caps("Absent Amulet", "Amulet", "Magic", &[]),
            (0, 0)
        );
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
        spend_id.stats =
            vec!["Spend an Endurance Charge if able when you Slam to Trigger Crater".into()];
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
        assert_eq!(
            AffixSlot::from_lua_str("SpecialCorrupted"),
            AffixSlot::Corrupted
        );
        assert_eq!(
            serde_json::from_str::<ModPoolKind>("\"flask\"").unwrap(),
            ModPoolKind::Flask
        );
        assert_eq!(
            serde_json::from_str::<ModPoolKind>("\"charm\"").unwrap(),
            ModPoolKind::Charm
        );
        assert_eq!(
            serde_json::from_str::<ModPoolKind>("\"assassincoin\"").unwrap(),
            ModPoolKind::AssassinCoin
        );
        assert_eq!(
            serde_json::from_str::<ModPoolKind>("\"assassin_coin\"").unwrap(),
            ModPoolKind::AssassinCoin
        );
        assert_eq!(
            serde_json::from_str::<ModPoolKind>("\"future_pool_xyz\"").unwrap(),
            ModPoolKind::Unknown
        );
    }

    #[test]
    fn essence_attributes_collapses_on_single_attribute_base_and_defence_trusts_tags() {
        let mut export = CraftPoolExport::default();
        let vile_robe = CraftBase {
            name: "Vile Robe".into(),
            item_type: "Body Armour".into(),
            tags: vec![
                "armour".into(),
                "body_armour".into(),
                "int_armour".into(),
                "default".into(),
            ],
            energy_shield: 180.0,
            ..Default::default()
        };
        let runeforged_dex = CraftBase {
            name: "Runeforged Exquisite Vest".into(),
            item_type: "Body Armour".into(),
            tags: vec![
                "armour".into(),
                "body_armour".into(),
                "dex_armour".into(),
                "default".into(),
            ],
            evasion: 187.0,
            energy_shield: 58.0,
            ..Default::default()
        };
        export.bases.push(vile_robe.clone());
        export.bases.push(runeforged_dex.clone());
        export.mods.push(sample_mod(
            "Strength6",
            &["str_armour", "ring", "default"],
            &[1, 1, 0],
            ModPoolKind::Item,
        ));
        export.mods.push(sample_mod(
            "Dexterity6",
            &["dex_armour", "ring", "default"],
            &[1, 1, 0],
            ModPoolKind::Item,
        ));
        export.mods.push(sample_mod(
            "Intelligence6",
            &["int_armour", "ring", "default"],
            &[1, 1, 0],
            ModPoolKind::Item,
        ));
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
            Some(ResolvedEssenceOutcome::GuaranteedMod(
                "Intelligence6".into()
            ))
        );
        assert_eq!(
            EssenceResolver::resolve(&greater_inf, &vile_robe),
            Some(ResolvedEssenceOutcome::GuaranteedMod(
                "Intelligence6".into()
            ))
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
        let mut m_item_lo = sample_mod(
            "ItemLife1",
            &["body_armour", "default"],
            &[1, 0],
            ModPoolKind::Item,
        );
        m_item_lo.group = "SharedLife".into();
        m_item_lo.level = 40;
        let mut m_item_hi = sample_mod(
            "ItemLife2",
            &["body_armour", "default"],
            &[1, 0],
            ModPoolKind::Item,
        );
        m_item_hi.group = "SharedLife".into();
        m_item_hi.level = 80;
        let mut m_veiled = sample_mod(
            "VeiledLife",
            &["body_armour", "default"],
            &[1, 0],
            ModPoolKind::Veiled,
        );
        m_veiled.group = "SharedLife".into();
        m_veiled.level = 65;
        let kulemak = sample_mod(
            "UniqueKulemakChaos1",
            &["kulemak_abyss_special_prefix", "default"],
            &[1, 0],
            ModPoolKind::Veiled,
        );
        let watcher = sample_mod(
            "UniqueWatcherVeiledAoe",
            &["watcher_abyss_suffix", "default"],
            &[1, 0],
            ModPoolKind::Veiled,
        );
        export
            .mods
            .extend([m_item_lo, m_item_hi, m_veiled, kulemak, watcher]);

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
        let veiled = elig
            .iter()
            .find(|e| e.mod_entry.id == "VeiledLife")
            .unwrap();
        assert_eq!((item_hi.tier_rank, item_hi.total_tiers_for_base), (1, 2));
        assert_eq!((item_lo.tier_rank, item_lo.total_tiers_for_base), (2, 2));
        assert_eq!((veiled.tier_rank, veiled.total_tiers_for_base), (1, 1));
        assert!(!elig.iter().any(|e| e.mod_entry.id.starts_with("Unique")));
    }

    #[test]
    fn r02_03_08_10_14_warstaff_qualifiers_fists_of_stone_skeleton_and_cap_parens() {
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
            name: "Fists of Stone".into(),
            item_type: "Gloves".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Slicing Quarterstaff".into(),
            item_type: "Staff".into(),
            sub_type: "Warstaff".into(),
            tags: vec!["weapon".into(), "warstaff".into(), "two_hand_weapon".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Voltaic Staff".into(),
            item_type: "Staff".into(),
            sub_type: String::new(),
            tags: vec!["staff".into(), "twohand".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        let pool = CraftPool::from_export(export);

        // R02-03: Staff with sub_type == "Warstaff" / tag "warstaff" maps to "Warstaff"
        let qstaff = pool.find_base("Slicing Quarterstaff").unwrap();
        let caster_staff = pool.find_base("Voltaic Staff").unwrap();
        assert_eq!(
            EssenceResolver::essence_slot_key_with_pool(qstaff, Some(&pool)),
            "Warstaff"
        );
        assert_eq!(
            EssenceResolver::essence_slot_key_with_pool(caster_staff, Some(&pool)),
            "Staff"
        );

        // R02-08: Leading Superior / Exceptional / Socketed stripped in find_base
        assert_eq!(
            pool.find_base("Superior Adorned Coat").unwrap().name,
            "Adorned Coat"
        );
        assert_eq!(
            pool.find_base("Exceptional Armoured Vest").unwrap().name,
            "Adorned Coat"
        );
        assert_eq!(
            pool.find_base("Socketed Fists of Stone").unwrap().name,
            "Fists of Stone"
        );

        // R02-10: Right-to-left " of " split & span for "Fists of Stone" and renamed bases
        let magic_fists = "Bully's Fists of Stone of the Lizard";
        let (b_fists, s, e) = pool.find_base_span_in_magic_name(magic_fists).unwrap();
        assert_eq!(b_fists.name, "Fists of Stone");
        assert_eq!(&magic_fists[s..e], "Fists of Stone");
        assert_eq!(magic_fists[..s].trim(), "Bully's");
        assert_eq!(magic_fists[e..].trim(), "of the Lizard");

        let magic_ren = "Superior Bully's Armoured Vest of the Lizard";
        let (b_ren, rs, re) = pool.find_base_span_in_magic_name(magic_ren).unwrap();
        assert_eq!(b_ren.name, "Adorned Coat");
        assert_eq!(&magic_ren[rs..re], "Armoured Vest");

        // R02-14: normalize_stat_skeleton strips (unscalable) and normalizes negative ranges
        assert_eq!(
            normalize_stat_skeleton("+3(3) to Level of all Spell Skills (unscalable) (fractured)"),
            "+# to level of all spell skills"
        );
        assert_eq!(
            normalize_stat_skeleton("Curse Skills have (-50-30)% reduced Skill Effect Duration"),
            normalize_stat_skeleton("Curse Skills have -20(-50-30)% reduced Skill Effect Duration")
        );
        assert_eq!(
            normalize_stat_skeleton("Curse Skills have (-50-30)% reduced Skill Effect Duration"),
            normalize_stat_skeleton("Curse Skills have -20% reduced Skill Effect Duration")
        );
        // Alt+Ctrl+C `(1)` / `(-1)` cap annotations parse cleanly!
        assert_eq!(
            parse_base_affix_caps_from_implicits(
                "Dusk Ring",
                "Ring",
                &[
                    "+1(1) Prefix Modifier allowed".into(),
                    "-1(-1) Suffix Modifier allowed".into(),
                ]
            ),
            (4, 2)
        );
    }
}
