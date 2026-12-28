use crate::PobEngine;
use poe2_core::types::{ComparisonResult, ModRemovalDelta, SlotEvaluation};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

pub(crate) const COMPARE_CACHE_CAP: usize = 128;
pub(crate) const MOD_REMOVAL_CACHE_CAP: usize = 32;

const CACHED_NEW_STATS_KEYS: &[&str] = &[
    "ManaOnHitRate",
    "ManaPerSecondCost",
    "IgnoreAttributeRequirements",
    "EnergyShieldProtectsMana",
    "ChaosInoculation",
    "ChaosMaximumHitTaken",
    "Cooldown",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ModRemovalCacheKey {
    pub(crate) slot: String,
    pub(crate) item_text: String,
    pub(crate) mods_key: Vec<(usize, String)>,
}

trait ModRemovalKeyRef {
    fn as_parts(&self) -> (&str, &str, &[(usize, String)]);
}

impl ModRemovalKeyRef for ModRemovalCacheKey {
    fn as_parts(&self) -> (&str, &str, &[(usize, String)]) {
        (&self.slot, &self.item_text, &self.mods_key)
    }
}

struct ModRemovalKeyLookup<'a> {
    slot: &'a str,
    item_text: &'a str,
    mods_key: &'a [(usize, String)],
}

impl ModRemovalKeyRef for ModRemovalKeyLookup<'_> {
    fn as_parts(&self) -> (&str, &str, &[(usize, String)]) {
        (self.slot, self.item_text, self.mods_key)
    }
}

impl<'a> Borrow<dyn ModRemovalKeyRef + 'a> for ModRemovalCacheKey {
    fn borrow(&self) -> &(dyn ModRemovalKeyRef + 'a) {
        self
    }
}

impl PartialEq for dyn ModRemovalKeyRef + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.as_parts() == other.as_parts()
    }
}

impl Eq for dyn ModRemovalKeyRef + '_ {}

impl Hash for dyn ModRemovalKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let (slot, item_text, mods_key) = self.as_parts();
        slot.hash(state);
        item_text.hash(state);
        mods_key.hash(state);
    }
}

impl PobEngine {
    pub fn clear_compare_cache(&mut self) {
        self.cache_stamp = None;
        self.compare_cache.clear();
        self.last_active_comparison = None;
    }

    pub(super) fn cache_stamp_matches(&self, xml_path: &Path, mtime: SystemTime) -> bool {
        matches!(
            &self.cache_stamp,
            Some((p, mt, st)) if p == xml_path && *mt == mtime && *st == self.stage_override
        )
    }

    pub(super) fn cache_get(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        item_text: &str,
    ) -> Option<Arc<ComparisonResult>> {
        if !self.cache_stamp_matches(xml_path, mtime) {
            return None;
        }
        self.cache_tick = self.cache_tick.wrapping_add(1);
        let tick = self.cache_tick;
        if let Some(entry) = self.compare_cache.get_mut(item_text) {
            entry.0 = tick;
            return Some(Arc::clone(&entry.1));
        }
        None
    }

    pub(super) fn hydrate_cached_comparison(&self, cached: &mut ComparisonResult) {
        if cached.base_stats.is_empty() && !self.last_base_stats.is_empty() {
            cached.base_stats = self.last_base_stats.clone();
        }
        if cached.guide_progress.is_none() && self.cached_guide_progress.is_some() {
            cached.guide_progress = self.current_guide_progress();
        }
        if cached.archetype_report.is_none() && self.cached_archetype_report.is_some() {
            cached.archetype_report = self.current_archetype_report();
        }
        for slot in &mut cached.slots {
            rehydrate_trimmed_new_stats_if_needed(slot);
        }
    }

    pub(super) fn cache_insert(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        item_text: String,
        res: &ComparisonResult,
    ) {
        if !self.cache_stamp_matches(xml_path, mtime) {
            self.compare_cache.clear();
            self.last_active_comparison = None;
            self.cache_stamp = Some((xml_path.to_path_buf(), mtime, self.stage_override));
        }
        if self.compare_cache.len() >= COMPARE_CACHE_CAP
            && !self.compare_cache.contains_key(&item_text)
            && let Some(oldest_key) = self
                .compare_cache
                .iter()
                .min_by_key(|(_, (tick, _))| *tick)
                .map(|(k, _)| k.clone())
        {
            self.compare_cache.remove(&oldest_key);
        }
        let stripped = strip_comparison_for_cache(res);
        self.cache_tick = self.cache_tick.wrapping_add(1);
        self.compare_cache
            .insert(item_text, (self.cache_tick, stripped));
    }

    pub(super) fn clear_mod_removal_cache(&mut self) {
        self.mod_removal_stamp = None;
        self.mod_removal_cache.clear();
    }

    fn mod_removal_stamp_matches(&self, xml_path: &Path, mtime: SystemTime) -> bool {
        matches!(&self.mod_removal_stamp, Some((p, mt)) if p == xml_path && *mt == mtime)
    }

    pub(super) fn mod_removal_cache_get(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        slot: &str,
        item_text: &str,
        mods_key: &[(usize, String)],
    ) -> Option<Vec<ModRemovalDelta>> {
        if !self.mod_removal_stamp_matches(xml_path, mtime) {
            return None;
        }
        let lookup = ModRemovalKeyLookup {
            slot,
            item_text,
            mods_key,
        };
        let lookup_ref: &dyn ModRemovalKeyRef = &lookup;
        self.mod_removal_tick = self.mod_removal_tick.wrapping_add(1);
        let tick = self.mod_removal_tick;
        if let Some(entry) = self.mod_removal_cache.get_mut(lookup_ref) {
            entry.0 = tick;
            return Some(entry.1.clone());
        }
        None
    }

    pub(super) fn mod_removal_cache_insert(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        slot: String,
        item_text: String,
        mods_key: Vec<(usize, String)>,
        deltas: Vec<ModRemovalDelta>,
    ) {
        if !self.mod_removal_stamp_matches(xml_path, mtime) {
            self.mod_removal_cache.clear();
            self.mod_removal_stamp = Some((xml_path.to_path_buf(), mtime));
        }
        let key = ModRemovalCacheKey {
            slot,
            item_text,
            mods_key,
        };
        if self.mod_removal_cache.len() >= MOD_REMOVAL_CACHE_CAP
            && !self.mod_removal_cache.contains_key(&key)
            && let Some(oldest_key) = self
                .mod_removal_cache
                .iter()
                .min_by_key(|(_, (tick, _))| *tick)
                .map(|(k, _)| k.clone())
        {
            self.mod_removal_cache.remove(&oldest_key);
        }
        self.mod_removal_tick = self.mod_removal_tick.wrapping_add(1);
        self.mod_removal_cache
            .insert(key, (self.mod_removal_tick, deltas));
    }
}

pub(crate) fn trim_cached_slot_new_stats(stats: &mut HashMap<String, f64>) {
    stats.retain(|k, _| CACHED_NEW_STATS_KEYS.contains(&k.as_str()));
    stats.shrink_to_fit();
}

fn clone_trimmed_new_stats(stats: &HashMap<String, f64>) -> HashMap<String, f64> {
    if stats.is_empty() {
        return HashMap::new();
    }
    let mut out = HashMap::with_capacity(CACHED_NEW_STATS_KEYS.len().min(stats.len()));
    for &key in CACHED_NEW_STATS_KEYS {
        if let Some(&val) = stats.get(key) {
            out.insert(key.to_string(), val);
        }
    }
    out
}

fn strip_slot_for_cache(slot: &SlotEvaluation) -> SlotEvaluation {
    SlotEvaluation {
        slot: slot.slot.clone(),
        equipped_name: slot.equipped_name.clone(),
        score: slot.score,
        verdict: slot.verdict,
        badge: slot.badge.clone(),
        decision: slot.decision,
        blockers: slot.blockers.clone(),
        deltas: slot.deltas.clone(),
        skills: slot.skills.clone(),
        advice: slot.advice.clone(),
        guide_match: slot.guide_match.clone(),
        ranked_affixes: slot.ranked_affixes.clone(),
        new_stats: clone_trimmed_new_stats(&slot.new_stats),
        slot_base_stats: slot.slot_base_stats.clone(),
        unequips_offhand: slot.unequips_offhand.clone(),
        potential: slot.potential.clone(),
        tier_report: slot.tier_report.clone(),
        upgrade_focus: slot.upgrade_focus.clone(),
        simulated_socket: slot.simulated_socket,
        copied_anoint: slot.copied_anoint.clone(),
        breakage: slot.breakage.clone(),
    }
}

fn strip_comparison_for_cache(res: &ComparisonResult) -> Arc<ComparisonResult> {
    Arc::new(ComparisonResult {
        ok: res.ok,
        error: res.error.clone(),
        timestamp: res.timestamp,
        elapsed_ms: res.elapsed_ms,
        reloaded_build: res.reloaded_build,
        build_file: res.build_file.clone(),
        build_name: res.build_name.clone(),
        profile_name: res.profile_name.clone(),
        preset_name: res.preset_name.clone(),
        pinned_stats: res.pinned_stats.clone(),
        character: res.character.clone(),
        item_header: res.item_header.clone(),
        item_meta: res.item_meta.clone(),
        candidate_raw: res.candidate_raw.clone(),
        best_slot_index: res.best_slot_index,
        slots: res.slots.iter().map(strip_slot_for_cache).collect(),
        base_stats: HashMap::new(),
        guide_progress: None,
        sync_info: res.sync_info.clone(),
        waystone: res.waystone.clone(),
        price: res.price.clone(),
        price_only: res.price_only,
        sell_threshold_ex: res.sell_threshold_ex,
        sell_hint: res.sell_hint.clone(),
        sell_strictness: res.sell_strictness.clone(),
        archetype_report: None,
        item_demand: res.item_demand.clone(),
        base_craft_hint: res.base_craft_hint.clone(),
    })
}

pub(super) fn rehydrate_trimmed_new_stats_if_needed(slot: &mut SlotEvaluation) {
    let d = &slot.deltas;
    if slot.new_stats.contains_key("TotalEHP") || slot.new_stats.contains_key("Life") {
        return;
    }
    if d.new_dps <= 0.0
        && d.new_ehp <= 0.0
        && d.new_life <= 0.0
        && d.new_es <= 0.0
        && d.new_str <= 0.0
        && d.new_dex <= 0.0
        && d.new_int <= 0.0
    {
        return;
    }
    let m = &mut slot.new_stats;
    m.reserve(64);
    if !d.dps_key.is_empty() {
        m.insert(d.dps_key.clone(), d.new_dps);
    }
    m.insert("AverageDamage".into(), d.new_avg_hit);
    m.insert("TotalDotDPS".into(), d.new_dot_dps);
    m.insert("HitChance".into(), d.new_hit_chance);
    m.insert("Speed".into(), d.new_speed);
    m.insert("ActionSpeedMod".into(), d.new_action_speed / 100.0);
    m.insert("CritChance".into(), d.new_crit);
    m.insert("CritMultiplier".into(), d.new_crit_multi / 100.0);
    m.insert("AreaOfEffectMod".into(), d.new_aoe_mod / 100.0);
    m.insert("ArmourBreakPerHit".into(), d.new_armour_break);
    m.insert("HeavyStunBuildupAvg".into(), d.new_stun_buildup);
    m.insert("ManaCost".into(), d.new_mana_cost);
    m.insert(
        "TotalEHP".into(),
        if d.new_ehp_inf { 1e15 } else { d.new_ehp },
    );
    m.insert("PhysicalMaximumHitTaken".into(), d.new_phys_max);
    m.insert("FireMaximumHitTaken".into(), d.new_fire_max);
    m.insert("ColdMaximumHitTaken".into(), d.new_cold_max);
    m.insert("LightningMaximumHitTaken".into(), d.new_light_max);
    m.entry("ChaosMaximumHitTaken".into()).or_insert_with(|| {
        if d.new_chaos_max_hit_inf {
            1e15
        } else {
            d.new_chaos_max
        }
    });
    m.insert("Life".into(), d.new_life);
    m.insert("EnergyShield".into(), d.new_es);
    m.insert("Mana".into(), d.new_mana);
    m.insert("Spirit".into(), d.new_spirit);
    m.insert("SpiritUnreserved".into(), d.new_spirit_unreserved);
    m.insert("Armour".into(), d.new_armour);
    m.insert("PhysicalDamageReduction".into(), d.new_pdr);
    m.insert("FireEffectiveAppliedArmour".into(), d.new_ele_armour);
    m.insert("ColdEffectiveAppliedArmour".into(), d.new_ele_armour);
    m.insert("LightningEffectiveAppliedArmour".into(), d.new_ele_armour);
    m.insert("Evasion".into(), d.new_evasion);
    m.insert("EvadeChance".into(), d.new_evade_chance);
    m.insert("DeflectChance".into(), d.new_deflect_chance);
    m.insert("EffectiveBlockChance".into(), d.new_block);
    m.insert("BlockChance".into(), d.new_block);
    m.insert("EffectiveSpellBlockChance".into(), d.new_spell_block);
    m.insert("LifeRegenRecovery".into(), d.new_life_regen);
    m.insert("LifeLeechRateTotal".into(), d.new_life_leech);
    m.insert("LifeOnHitRate".into(), d.new_life_on_hit);
    m.insert("LifeOnBlock".into(), d.new_life_on_block);
    m.insert("LifeRecoup".into(), d.new_life_recoup);
    m.insert("EnergyShieldRegenRecovery".into(), d.new_es_regen);
    m.insert("EnergyShieldRecharge".into(), d.new_es_recharge);
    m.insert("ManaRegenRecovery".into(), d.new_mana_regen);
    m.insert("ManaLeechRateTotal".into(), d.new_mana_leech);
    m.insert("FireResist".into(), d.new_fire_res);
    m.insert("ColdResist".into(), d.new_cold_res);
    m.insert("LightningResist".into(), d.new_light_res);
    m.insert("ChaosResist".into(), d.new_chaos_res);
    m.insert("FireResistMax".into(), d.fire_res_max_new);
    m.insert("ColdResistMax".into(), d.cold_res_max_new);
    m.insert("LightningResistMax".into(), d.light_res_max_new);
    m.insert("ChaosResistMax".into(), d.chaos_res_max_new);
    m.insert("FireResistOverCap".into(), d.new_fire_overcap);
    m.insert("ColdResistOverCap".into(), d.new_cold_overcap);
    m.insert("LightningResistOverCap".into(), d.new_light_overcap);
    m.insert("ChaosResistOverCap".into(), d.new_chaos_overcap);
    m.insert("StunThreshold".into(), d.new_stun_thresh);
    m.insert("AilmentThreshold".into(), d.new_ailment_thresh);
    m.insert("CritExtraDamageReduction".into(), d.new_crit_dr);
    m.insert("Str".into(), d.new_str);
    m.insert("Dex".into(), d.new_dex);
    m.insert("Int".into(), d.new_int);
    m.insert("ReqStr".into(), d.build_req_str);
    m.insert("ReqDex".into(), d.build_req_dex);
    m.insert("ReqInt".into(), d.build_req_int);
    m.insert(
        "EffectiveMovementSpeedMod".into(),
        1.0 + d.new_ms_pct / 100.0,
    );
    m.insert("LightRadiusMod".into(), d.new_light_radius_pct / 100.0);
    m.insert(
        "EffectiveLootRarityMod".into(),
        1.0 + d.new_rarity_pct / 100.0,
    );
    m.insert("PresenceRadiusMetres".into(), d.new_presence_m);
}
