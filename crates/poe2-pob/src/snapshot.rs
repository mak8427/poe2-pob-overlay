use crate::archetypes;
use crate::bridge::{STAT_FIELDS, f64_map, scan_newest_build_xml};
use crate::build_doctor;
use crate::guide::{BuildSnapshotLite, ParsedGuide, ParsedGuideStage};
use crate::tiering;
use crate::{PobEngine, PobError};
use poe2_core::affix::contains_ascii_ci;
use poe2_core::types::{
    BuildDoctorReport, CharacterInfo, ComparisonResult, EncounterBench, SlotLeverage,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Owned snapshot of `PobEngine` state required to run [`build_doctor::build_doctor_report`]
/// completely unlocked on a background worker thread without holding the `PobEngine` mutex.
#[derive(Debug, Clone)]
pub struct BuildDoctorSnapshot {
    build_name: String,
    character: CharacterInfo,
    base_stats: HashMap<String, f64>,
    sensitivities: Vec<archetypes::StatSensitivity>,
    slot_leverage: HashMap<String, SlotLeverage>,
    equipped_items: HashMap<String, (String, String)>,
    equipped_item_subtypes: HashMap<String, String>,
    allocated_node_count: usize,
    passive_points_used: Option<usize>,
    allocated_notable_names: HashSet<String>,
    equipped_amulet_anoint: Option<String>,
    archetype_input: archetypes::BuildDetectionInput,
    main_gem_info: Option<(String, i64, i64)>,
    fallback_economy: Option<Arc<poe2_price::economy::EconomySnapshot>>,
}

impl BuildDoctorSnapshot {
    /// Runs the pure-Rust Build Doctor, Upgrade ROI advisor, Liquid Emotion Amulet Anoint
    /// optimizer, and per-slot Weighted-Sum Trade2 generator unlocked against this snapshot.
    pub fn build_report(
        &self,
        economy: Option<&poe2_price::economy::EconomySnapshot>,
        craft_pool: Option<&poe2_core::craft_pool::CraftPool>,
        league: &str,
    ) -> BuildDoctorReport {
        let (main_gem_name, main_gem_level, main_gem_quality) = match self.main_gem_info.as_ref() {
            Some((name, lvl, qual)) => (Some(name.as_str()), Some(*lvl), Some(*qual)),
            None => (None, None, None),
        };
        build_doctor::build_doctor_report(&build_doctor::BuildDoctorInput {
            build_name: &self.build_name,
            character: &self.character,
            base_stats: &self.base_stats,
            sensitivities: &self.sensitivities,
            slot_leverage: &self.slot_leverage,
            equipped_items: &self.equipped_items,
            equipped_item_subtypes: Some(&self.equipped_item_subtypes),
            allocated_node_count: self.allocated_node_count,
            passive_points_used: self.passive_points_used,
            allocated_notable_names: &self.allocated_notable_names,
            equipped_amulet_anoint: self.equipped_amulet_anoint.as_deref(),
            archetype_input: &self.archetype_input,
            main_gem_name,
            main_gem_level,
            main_gem_quality,
            economy: economy.or(self.fallback_economy.as_deref()),
            craft_pool,
            league,
        })
    }
}

impl PobEngine {
    pub(super) fn persist_comparison(&self, result: Arc<ComparisonResult>) {
        let _ = self.state_writer.send(result);
    }

    pub(super) fn refresh_snapshot(&mut self) -> Result<(), PobError> {
        let snap = self.rpc("get_build_snapshot", json!({ "fields": STAT_FIELDS }))?;
        if let Some(ch) = snap.get("character") {
            self.character = serde_json::from_value(ch.clone()).unwrap_or_default();
        }
        let mut alloc = HashSet::new();
        if let Some(arr) = snap.get("allocatedNodeIds").and_then(|v| v.as_array()) {
            for x in arr {
                if let Some(id) = x.as_i64() {
                    alloc.insert(id);
                }
            }
        }
        let mut gem_names = HashSet::new();
        let mut gem_ids = HashSet::new();
        let mut main_gem_info: Option<(String, i64, i64)> = None;
        let mut fallback_active_gem: Option<(String, i64, i64)> = None;
        if let Some(groups) = snap.get("skills").and_then(|v| v.as_array()) {
            for grp in groups {
                // Skip disabled skill groups so unequipped/disabled skills aren't ticked in Guide
                if grp.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                    continue;
                }
                let grp_idx = grp.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                let is_main_grp = grp.get("isMain").and_then(|v| v.as_bool()).unwrap_or(
                    grp_idx == self.character.main_socket_group
                        && self.character.main_socket_group > 0,
                );
                if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                    for g in gems {
                        if g.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                            continue;
                        }
                        if let Some(n) = g.get("name").and_then(|v| v.as_str())
                            && !n.is_empty()
                        {
                            gem_names.insert(n.to_lowercase());
                            let is_sup = g
                                .get("isSupport")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            if !is_sup {
                                let lvl = g.get("level").and_then(|v| v.as_i64()).unwrap_or(1);
                                let qual = g.get("quality").and_then(|v| v.as_i64()).unwrap_or(0);
                                if is_main_grp && main_gem_info.is_none() {
                                    main_gem_info = Some((n.to_string(), lvl, qual));
                                } else if fallback_active_gem
                                    .as_ref()
                                    .is_none_or(|(_, bl, _)| lvl > *bl)
                                {
                                    fallback_active_gem = Some((n.to_string(), lvl, qual));
                                }
                            }
                        }
                        if let Some(id) = g.get("gemId").and_then(|v| v.as_str())
                            && !id.is_empty()
                        {
                            gem_ids.insert(id.to_lowercase());
                        }
                    }
                }
            }
        }
        self.main_gem_info = main_gem_info.or(fallback_active_gem);
        self.equipped_items.clear();
        self.equipped_item_subtypes.clear();
        if let Some(items_obj) = snap.get("items").and_then(|v| v.as_object()) {
            for (sname, info) in items_obj {
                let name = info
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let itype = info
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.equipped_items.insert(sname.clone(), (name, itype));
                if let Some(st) = info
                    .get("subType")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.equipped_item_subtypes
                        .insert(sname.clone(), st.to_string());
                }
            }
        }
        self.equipped_amulet_anoint = snap
            .get("equippedAmuletAnoint")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.granted_notables.clear();
        if let Some(arr) = snap.get("grantedNotables").and_then(|v| v.as_array()) {
            for gn in arr {
                if let Some(s) = gn.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    self.granted_notables.insert(s.to_ascii_lowercase());
                }
            }
        }
        if let Some(ref an) = self.equipped_amulet_anoint {
            self.granted_notables.insert(an.to_ascii_lowercase());
        }
        self.passive_points_used = snap
            .get("passivePointsUsed")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        let mut got_base_stats = false;
        if let Some(bs) = snap.get("baseStats") {
            let parsed = f64_map(bs);
            if !parsed.is_empty() {
                self.last_base_stats = parsed;
                got_base_stats = true;
            }
        }
        if !got_base_stats && let Ok(st) = self.rpc("get_stats", json!({ "fields": STAT_FIELDS })) {
            let parsed = f64_map(st.get("stats").unwrap_or(&Value::Null));
            if !parsed.is_empty() {
                self.last_base_stats = parsed;
            }
        }
        self.snapshot = BuildSnapshotLite {
            level: self.character.level,
            allocated_node_ids: alloc,
            equipped_gem_names_lower: gem_names,
            equipped_gem_ids_lower: gem_ids,
        };
        self.update_archetype_input_from_snapshot(&snap);
        self.refresh_allocated_notable_names_from_snapshot(&snap);
        self.refresh_profile_metrics();
        self.rebuild_guide_progress_cache();
        Ok(())
    }

    pub(super) fn refresh_allocated_notable_names_from_snapshot(&mut self, snap: &Value) {
        self.allocated_notable_names.clear();
        for ks in &self.archetype_input.allocated_keystones {
            let low = ks.trim().to_ascii_lowercase();
            if !low.is_empty() {
                self.allocated_notable_names.insert(low);
            }
        }
        for gn in &self.granted_notables {
            if !gn.is_empty() {
                self.allocated_notable_names.insert(gn.clone());
            }
        }
        if let Some(ref an) = self.equipped_amulet_anoint {
            let low = an.trim().to_ascii_lowercase();
            if !low.is_empty() {
                self.allocated_notable_names.insert(low);
            }
        }
        // Prefer inline `allocatedNotables` emitted directly by `get_build_snapshot` (zero extra RPC).
        if let Some(arr) = snap.get("allocatedNotables").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(name) = item.as_str() {
                    let low = name.trim().to_ascii_lowercase();
                    if !low.is_empty() {
                        self.allocated_notable_names.insert(low);
                    }
                }
            }
            return;
        }
        if self.snapshot.allocated_node_ids.is_empty() {
            return;
        }
        let ids: Vec<i64> = self.snapshot.allocated_node_ids.iter().copied().collect();
        if let Ok(meta) = self.rpc(
            "resolve_guide_metadata",
            json!({ "nodeIds": ids, "gemIds": [] }),
        ) && let Some(nmap) = meta.get("nodes").and_then(|v| v.as_object())
        {
            for v in nmap.values() {
                let ntype = v.get("nodeType").and_then(|x| x.as_str()).unwrap_or("");
                if matches!(ntype, "Notable" | "Keystone" | "Ascendancy")
                    && let Some(name) = v.get("name").and_then(|x| x.as_str())
                {
                    let low = name.trim().to_ascii_lowercase();
                    if !low.is_empty() {
                        self.allocated_notable_names.insert(low);
                    }
                }
            }
        }
    }

    /// Shares `PriceService`'s live `Arc<EconomySnapshot>` with `PobEngine` so breakage pricing
    /// and Build Doctor never duplicate the economy snapshot or stall `Ctrl+C` on synchronous disk I/O.
    pub fn set_shared_economy(
        &mut self,
        league: String,
        snap: Arc<poe2_price::economy::EconomySnapshot>,
    ) {
        let changed = match self.shared_economy.as_ref() {
            Some((old_league, old_snap)) => {
                !old_league.eq_ignore_ascii_case(&league) || !Arc::ptr_eq(old_snap, &snap)
            }
            None => true,
        };
        self.shared_economy = Some((league, snap));
        if changed {
            self.clear_compare_cache();
        }
    }

    /// Returns the cached character league from the currently loaded PoB 2 build without a LuaJIT RPC.
    pub fn cached_character_league(&self) -> &str {
        self.character.last_league.trim()
    }

    pub(super) fn breakage_economy_snapshot(
        &mut self,
    ) -> Option<Arc<poe2_price::economy::EconomySnapshot>> {
        #[cfg(test)]
        if self.skip_config_reload {
            return self
                .shared_economy
                .as_ref()
                .map(|(_, s)| Arc::clone(s))
                .or_else(|| {
                    self.cached_breakage_economy
                        .as_ref()
                        .map(|(_, _, s)| Arc::clone(s))
                });
        }
        let explicit_league = if !self.character.last_league.trim().is_empty() {
            Some(self.character.last_league.trim())
        } else {
            self.config
                .price
                .league
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        };
        if let Some((ref shared_l, ref snap)) = self.shared_economy
            && explicit_league.is_none_or(|exp| shared_l.eq_ignore_ascii_case(exp))
        {
            return Some(Arc::clone(snap));
        }
        // Check the 60s in-memory TTL BEFORE hitting disk via `load_cached_detected_league()`.
        if let Some((ref cached_l, ts, ref snap)) = self.cached_breakage_economy
            && ts.elapsed() < Duration::from_secs(60)
            && explicit_league.is_none_or(|exp| cached_l.eq_ignore_ascii_case(exp))
        {
            return Some(Arc::clone(snap));
        }
        let league = match explicit_league {
            Some(l) => l.to_string(),
            None => poe2_price::economy::load_cached_detected_league()
                .unwrap_or_else(|| "Standard".to_string()),
        };
        let loaded = poe2_price::economy::load_cached_economy(&league).map(|(s, _)| Arc::new(s));
        if let Some(ref snap) = loaded {
            self.cached_breakage_economy = Some((league, Instant::now(), Arc::clone(snap)));
        }
        loaded
    }

    pub(super) fn cached_breakage_economy_ref(
        &self,
    ) -> Option<&poe2_price::economy::EconomySnapshot> {
        self.shared_economy
            .as_ref()
            .map(|(_, s)| s.as_ref())
            .or_else(|| {
                self.cached_breakage_economy
                    .as_ref()
                    .map(|(_, _, s)| s.as_ref())
            })
    }

    fn collect_allocated_notable_names(&self) -> HashSet<String> {
        let mut alloc_notables = self.allocated_notable_names.clone();
        for ks in &self.archetype_input.allocated_keystones {
            let low = ks.trim().to_ascii_lowercase();
            if !low.is_empty() {
                alloc_notables.insert(low);
            }
        }
        for gn in &self.granted_notables {
            if !gn.is_empty() {
                alloc_notables.insert(gn.clone());
            }
        }
        if let Some(ref an) = self.equipped_amulet_anoint {
            let low = an.trim().to_ascii_lowercase();
            if !low.is_empty() {
                alloc_notables.insert(low);
            }
        }
        for (&nid, meta) in &self.guide_node_meta {
            if self.snapshot.allocated_node_ids.contains(&nid) {
                let low = meta.name.trim().to_ascii_lowercase();
                if !low.is_empty() {
                    alloc_notables.insert(low);
                }
            }
        }
        alloc_notables
    }

    fn cached_breakage_economy_arc(&self) -> Option<Arc<poe2_price::economy::EconomySnapshot>> {
        self.shared_economy
            .as_ref()
            .map(|(_, s)| Arc::clone(s))
            .or_else(|| {
                self.cached_breakage_economy
                    .as_ref()
                    .map(|(_, _, s)| Arc::clone(s))
            })
    }

    /// Captures a cheap owned [`BuildDoctorSnapshot`] so background workers can drop the
    /// `PobEngine` mutex before executing `build_doctor::build_doctor_report(...)`.
    pub fn snapshot_doctor_inputs(&self) -> BuildDoctorSnapshot {
        BuildDoctorSnapshot {
            build_name: self.active_build_name(),
            character: self.character.clone(),
            base_stats: self.last_base_stats.clone(),
            sensitivities: self.stat_sensitivities.clone(),
            slot_leverage: self.slot_leverage.clone(),
            equipped_items: self.equipped_items.clone(),
            equipped_item_subtypes: self.equipped_item_subtypes.clone(),
            allocated_node_count: self.snapshot.allocated_node_ids.len(),
            passive_points_used: self.passive_points_used,
            allocated_notable_names: self.collect_allocated_notable_names(),
            equipped_amulet_anoint: self.equipped_amulet_anoint.clone(),
            archetype_input: self.archetype_input.clone(),
            main_gem_info: self.main_gem_info.clone(),
            fallback_economy: self.cached_breakage_economy_arc(),
        }
    }

    /// Runs the pure-Rust (`< 5 ms`, zero Lua calls) live PoB 2 Build Doctor, Upgrade ROI
    /// advisor, Liquid Emotion Amulet Anoint optimizer, and per-slot Weighted-Sum Trade2 generator.
    pub fn build_doctor_report(
        &self,
        economy: Option<&poe2_price::economy::EconomySnapshot>,
        craft_pool: Option<&poe2_core::craft_pool::CraftPool>,
        league: &str,
    ) -> BuildDoctorReport {
        let alloc_notables = self.collect_allocated_notable_names();
        let (main_gem_name, main_gem_level, main_gem_quality) = match self.main_gem_info.as_ref() {
            Some((name, lvl, qual)) => (Some(name.as_str()), Some(*lvl), Some(*qual)),
            None => (None, None, None),
        };
        let build_name = self.active_build_name();
        build_doctor::build_doctor_report(&build_doctor::BuildDoctorInput {
            build_name: &build_name,
            character: &self.character,
            base_stats: &self.last_base_stats,
            sensitivities: &self.stat_sensitivities,
            slot_leverage: &self.slot_leverage,
            equipped_items: &self.equipped_items,
            equipped_item_subtypes: Some(&self.equipped_item_subtypes),
            allocated_node_count: self.snapshot.allocated_node_ids.len(),
            passive_points_used: self.passive_points_used,
            allocated_notable_names: &alloc_notables,
            equipped_amulet_anoint: self.equipped_amulet_anoint.as_deref(),
            archetype_input: &self.archetype_input,
            main_gem_name,
            main_gem_level,
            main_gem_quality,
            economy: economy.or_else(|| self.cached_breakage_economy_ref()),
            craft_pool,
            league,
        })
    }

    fn update_archetype_input_from_snapshot(&mut self, snap: &Value) {
        let mut skill_groups = Vec::new();
        if let Some(groups) = snap.get("skills").and_then(|v| v.as_array()) {
            for grp in groups {
                if grp.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                    continue;
                }
                let grp_idx = grp.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                let is_main = grp.get("isMain").and_then(|v| v.as_bool()).unwrap_or(
                    grp_idx == self.character.main_socket_group
                        && self.character.main_socket_group > 0,
                );
                let weapon_set = grp
                    .get("weaponSet")
                    .and_then(|v| v.as_u64())
                    .and_then(|w| u8::try_from(w).ok())
                    .filter(|&w| w == 1 || w == 2);

                let mut active_names = Vec::new();
                let mut supports = Vec::new();
                if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                    for g in gems {
                        if g.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                            continue;
                        }
                        let name = g
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        if name.is_empty() {
                            continue;
                        }
                        if g.get("isSupport")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                        {
                            supports.push(name.to_string());
                        } else {
                            active_names.push(name.to_string());
                        }
                    }
                }
                if active_names.is_empty()
                    && let Some(lbl) = grp
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    active_names.push(lbl.to_string());
                }
                for (ai, active_skill) in active_names.into_iter().enumerate() {
                    skill_groups.push(archetypes::EquippedSkillGroup {
                        active_skill,
                        supports: supports.clone(),
                        enabled: true,
                        weapon_set,
                        is_main: is_main && ai == 0,
                        socket_group_index: grp_idx,
                    });
                }
            }
        }

        let live_skills: Vec<archetypes::LiveSkill> = snap
            .get("liveSkills")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        self.cached_skill_types.clear();
        for ls in &live_skills {
            let key = ls.name.trim().to_ascii_lowercase();
            if !key.is_empty() && !ls.skill_types.is_empty() {
                self.cached_skill_types.insert(key, ls.skill_types.clone());
            }
        }

        let mut allocated_keystones = Vec::new();
        let mut seen_ks = HashSet::new();
        if let Some(arr) = snap.get("allocatedKeystones").and_then(|v| v.as_array()) {
            for ks in arr {
                if let Some(s) = ks.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && seen_ks.insert(s.to_ascii_lowercase())
                {
                    allocated_keystones.push(s.to_string());
                }
            }
        }

        let mut equipped_uniques = Vec::new();
        let mut seen_uniques = HashSet::new();
        let mut push_unique = |info: &Value| {
            if let Some(uname) = extract_snapshot_unique_name(info)
                && seen_uniques.insert(uname.to_ascii_lowercase())
            {
                equipped_uniques.push(uname);
            }
        };

        if let Some(items_obj) = snap.get("items").and_then(|v| v.as_object()) {
            for info in items_obj.values() {
                push_unique(info);
            }
        }

        let mut weapon_set1_types = Vec::new();
        let mut weapon_set2_types = Vec::new();
        let push_wep_type = |dst: &mut Vec<String>, info: &Value, itype: &str| {
            dst.push(itype.to_string());
            let base = info
                .get("base")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let sub = info
                .get("subType")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if itype.eq_ignore_ascii_case("shield")
                && (contains_ascii_ci(base, "buckler")
                    || sub.eq_ignore_ascii_case("evasion")
                    || contains_ascii_ci(sub, "buckler"))
            {
                dst.push("Buckler".to_string());
            } else if itype.eq_ignore_ascii_case("staff")
                && (contains_ascii_ci(sub, "warstaff") || contains_ascii_ci(sub, "quarterstaff"))
            {
                dst.push("Quarterstaff".to_string());
            }
        };
        if let Some(ws_obj) = snap.get("weaponSetItems").and_then(|v| v.as_object()) {
            for (sname, info) in ws_obj {
                push_unique(info);
                let itype = info
                    .get("type")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if itype.is_empty() {
                    continue;
                }
                let ws = info
                    .get("weaponSet")
                    .and_then(|v| v.as_u64())
                    .unwrap_or_else(|| {
                        if sname.ends_with("Swap") || sname.ends_with("Set 2") {
                            2
                        } else {
                            1
                        }
                    });
                match ws {
                    1 => push_wep_type(&mut weapon_set1_types, info, itype),
                    2 => push_wep_type(&mut weapon_set2_types, info, itype),
                    _ => {}
                }
            }
        } else if let Some(items_obj) = snap.get("items").and_then(|v| v.as_object()) {
            for (sname, info) in items_obj {
                if !sname.starts_with("Weapon ") {
                    continue;
                }
                let itype = info
                    .get("type")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if itype.is_empty() {
                    continue;
                }
                if sname.ends_with("Swap") || sname.ends_with("Set 2") {
                    push_wep_type(&mut weapon_set2_types, info, itype);
                } else {
                    push_wep_type(&mut weapon_set1_types, info, itype);
                }
            }
        }

        self.archetype_input = archetypes::BuildDetectionInput {
            class_name: self.character.class_name.clone(),
            ascendancy: self.character.ascend_class_name.clone().unwrap_or_default(),
            level: self.character.level,
            skill_groups,
            equipped_uniques,
            allocated_keystones,
            weapon_set1_types,
            weapon_set2_types,
            base_stats: self.last_base_stats.clone(),
            live_skills,
            stat_sensitivities: self.stat_sensitivities.clone(),
        };
    }

    #[cfg(test)]
    pub(crate) fn update_archetype_from_snapshot(&mut self, snap: &Value) {
        self.update_archetype_input_from_snapshot(snap);
        self.cached_archetype_report = Some(
            archetypes::BuildArchetypeAtlas::embedded()
                .detect_build_archetype(&self.archetype_input),
        );
    }

    fn rebuild_auto_target_guide_cache(&mut self) {
        if self.stat_sensitivities.is_empty() {
            self.cached_auto_target_guide = None;
            return;
        }
        const CANONICAL_SLOTS: &[&str] = &[
            "Weapon 1",
            "Weapon 2",
            "Body Armour",
            "Helmet",
            "Gloves",
            "Boots",
            "Amulet",
            "Ring",
            "Belt",
            "Jewel",
        ];
        let mut slot_affixes = HashMap::with_capacity(CANONICAL_SLOTS.len());
        for &slot in CANONICAL_SLOTS {
            let targets = archetypes::auto_target_affixes_from_sensitivities(
                slot,
                &self.stat_sensitivities,
                &self.last_base_stats,
                &self.archetype_input.live_skills,
            );
            if !targets.is_empty() {
                slot_affixes.insert(slot.to_string(), targets);
            }
        }
        if slot_affixes.is_empty() {
            self.cached_auto_target_guide = None;
            return;
        }
        self.cached_auto_target_guide = Some(ParsedGuide {
            title: "PoB Live Scaling".to_string(),
            provider: "pob2-live".to_string(),
            source_url: String::new(),
            stages: vec![ParsedGuideStage {
                name: "Auto Targets".to_string(),
                min_level: 1,
                max_level: 100,
                passive_order: Vec::new(),
                skill_groups: Vec::new(),
                slot_affixes,
                notes: Vec::new(),
            }],
        });
    }

    /// Queries Lua once per build load/reload for PoB 2's live encounter scaling tables
    /// (`Data/Misc.lua`), Leave-One-Out slot leverage map, and live Stat Sensitivity probes,
    /// caching all three on `PobEngine` and refreshing the live build archetype report.
    fn refresh_profile_metrics(&mut self) {
        let fallback_bench = tiering::encounter_bench_for_level(self.character.level.max(1));
        self.encounter_bench = fallback_bench;
        self.slot_leverage.clear();
        self.stat_sensitivities.clear();

        if let Ok(resp) = self.rpc("build_profile_metrics", json!({})) {
            if let Some(bench_val) = resp.get("encounter_bench")
                && let Ok(parsed_bench) =
                    serde_json::from_value::<EncounterBench>(bench_val.clone())
                && parsed_bench.map_mob_hp > 0.0
                && parsed_bench.boss_slam_dmg > 0.0
            {
                self.encounter_bench = parsed_bench;
            }
            if let Some(lev_val) = resp.get("slot_leverage")
                && let Ok(parsed_lev) =
                    serde_json::from_value::<HashMap<String, SlotLeverage>>(lev_val.clone())
            {
                self.slot_leverage = parsed_lev;
            }
            if let Some(sens_val) = resp.get("statSensitivities")
                && let Ok(parsed_sens) =
                    serde_json::from_value::<Vec<archetypes::StatSensitivity>>(sens_val.clone())
            {
                self.stat_sensitivities = parsed_sens;
            }
        }
        self.archetype_input.stat_sensitivities = self.stat_sensitivities.clone();
        self.cached_archetype_report = Some(
            archetypes::BuildArchetypeAtlas::embedded()
                .detect_build_archetype(&self.archetype_input),
        );
        self.rebuild_auto_target_guide_cache();
    }

    fn build_dirs_unchanged(&self) -> bool {
        if self.watched_build_dirs.is_empty() {
            return false;
        }
        if self
            .last_dir_scan
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2))
        {
            return false;
        }
        self.watched_build_dirs.iter().all(|(d, old_mt)| {
            let cur_mt = fs::metadata(d).and_then(|m| m.modified()).ok();
            cur_mt == *old_mt && cur_mt.is_some()
        })
    }

    pub(super) fn ensure_build_fresh_in_place(&mut self) -> Result<bool, PobError> {
        self.reload_config_if_changed();

        // Fast path: if watched build directories haven't changed (within 2s) and loaded_path
        // still exists, skip recursive directory walking and just stat `loaded_path` without cloning.
        if self.build_dirs_unchanged()
            && let Some(ref lp) = self.loaded_path
            && let Ok(md) = fs::metadata(lp)
            && let Ok(mtime) = md.modified()
            && self.loaded_mtime == Some(mtime)
        {
            return Ok(false);
        }

        let xml_path = if let Some(ref lp) = self.loaded_path {
            if lp.exists() && self.build_dirs_unchanged() {
                lp.clone()
            } else {
                let (newest, dirs) = scan_newest_build_xml(&self.builds_dir);
                self.watched_build_dirs = dirs;
                self.last_dir_scan = Some(Instant::now());
                newest.ok_or_else(|| {
                    PobError::Invalid(format!(
                        "No saved PoB 2 build (.xml) found in {:?}",
                        self.builds_dir
                    ))
                })?
            }
        } else {
            let (newest, dirs) = scan_newest_build_xml(&self.builds_dir);
            self.watched_build_dirs = dirs;
            self.last_dir_scan = Some(Instant::now());
            newest.ok_or_else(|| {
                PobError::Invalid(format!(
                    "No saved PoB 2 build (.xml) found in {:?}",
                    self.builds_dir
                ))
            })?
        };

        let mtime = fs::metadata(&xml_path)
            .and_then(|m| m.modified())
            .map_err(|source| PobError::Io {
                context: "failed to stat PoB 2 build XML",
                source,
            })?;
        let path_changed = self.loaded_path.as_ref() != Some(&xml_path);
        let needs_reload = path_changed || self.loaded_mtime != Some(mtime);
        if needs_reload {
            let xml_text = fs::read_to_string(&xml_path).map_err(|source| PobError::Io {
                context: "failed to read PoB 2 build XML",
                source,
            })?;
            let stem = xml_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Build");
            self.rpc("load_build_xml", json!({ "xml": xml_text, "name": stem }))?;
            if path_changed {
                // Switching builds resets cached character name, stage override, and rotation pins
                // so auto-sync and rotation overrides never leak from Build A onto Build B.
                self.resolved_char_name = None;
                self.stage_override = None;
                self.rotation_overrides.clear();
            }
            self.loaded_path = Some(xml_path);
            self.loaded_mtime = Some(mtime);
            self.cache_stamp = None;
            self.clear_compare_cache();
            self.clear_mod_removal_cache();
            self.refresh_snapshot()?;
            self.sync_local_or_cached_guide();
        }
        Ok(needs_reload)
    }

    pub fn ensure_build_fresh(&mut self) -> Result<(PathBuf, bool), PobError> {
        let reloaded = self.ensure_build_fresh_in_place()?;
        let xml_path = self.loaded_path.clone().ok_or_else(|| {
            PobError::Invalid(format!(
                "No saved PoB 2 build (.xml) found in {:?}",
                self.builds_dir
            ))
        })?;
        Ok((xml_path, reloaded))
    }
}

fn extract_snapshot_unique_name(info: &Value) -> Option<String> {
    let rarity = info.get("rarity").and_then(|v| v.as_str()).unwrap_or("");
    if !rarity.eq_ignore_ascii_case("unique") && !rarity.eq_ignore_ascii_case("relic") {
        return None;
    }
    if let Some(title) = info
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(title.to_string());
    }
    let name = info
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let base = info
        .get("base")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !base.is_empty() {
        let suffix = format!(", {base}");
        if let Some(stripped) = name.strip_suffix(&suffix) {
            let trimmed = stripped.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    Some(name.to_string())
}
