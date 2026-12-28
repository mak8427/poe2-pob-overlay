//! Embedded PoE 2 archetype atlas loader, `OnceLock` caches, and pre-normalized index.

use super::demand::synthesize_universal_slot_combo;
use super::live_analysis::normalize_gem_token;
use super::{BuildArchetype, BuildArchetypeAtlas};
use std::collections::HashMap;
use std::sync::OnceLock;

const EMBEDDED_ATLAS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/builds/poe2_archetypes.json"
));

static ATLAS_CACHE: OnceLock<BuildArchetypeAtlas> = OnceLock::new();
static ATLAS_INDEX: OnceLock<AtlasIndex> = OnceLock::new();

pub(super) const DEF_CI: u8 = 1 << 0;
pub(super) const DEF_ES: u8 = 1 << 1;
pub(super) const DEF_LIFE: u8 = 1 << 2;
pub(super) const DEF_ARMOUR: u8 = 1 << 3;
pub(super) const DEF_EVASION: u8 = 1 << 4;
pub(super) const DEF_MOM: u8 = 1 << 5;
pub(super) const DEF_BLOCK: u8 = 1 << 6;

#[derive(Clone, Copy)]
pub(super) struct SynthCombo {
    pub(super) role: &'static str,
    pub(super) weight: f64,
    pub(super) affixes: [&'static str; 4],
    pub(super) len: usize,
}

impl SynthCombo {
    #[inline]
    pub(super) fn affixes(&self) -> &[&'static str] {
        &self.affixes[..self.len]
    }
}

pub(super) struct IndexedArchetype {
    pub(super) primary_skills_norm: Vec<String>,
    pub(super) support_tags_norm: Vec<String>,
    pub(super) key_uniques_norm: Vec<String>,
    pub(super) keystones_norm: Vec<String>,
    pub(super) weapon_types_low: Vec<String>,
    pub(super) combo_setup_norm: Vec<Vec<String>>,
    pub(super) combo_payoff_norm: Vec<Vec<String>>,
    pub(super) def_bits: u8,
    pub(super) tie_break: f64,
    pub(super) synth_combos: [Option<SynthCombo>; 8],
}

pub(super) struct AtlasIndex {
    pub(super) id_to_idx: HashMap<&'static str, usize>,
    pub(super) unique_to_archs: HashMap<String, Vec<usize>>,
    pub(super) entries: Vec<IndexedArchetype>,
}

pub(super) fn defense_layer_bit(d: &str) -> u8 {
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

pub(super) fn universal_category_slot(category: &str) -> Option<usize> {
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
    pub(super) fn embedded_index(&self) -> Option<&'static AtlasIndex> {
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
}
