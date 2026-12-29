use poe2_core::text::contains_ascii_ci;
use poe2_core::types::*;
use std::collections::HashMap;
use std::fmt::Write as _;

pub(crate) const INF_SENTINEL: f64 = 1e14;

pub(crate) fn stat(m: &HashMap<String, f64>, key: &str) -> f64 {
    m.get(key).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

pub(crate) fn stat_or(m: &HashMap<String, f64>, key: &str, default: f64) -> f64 {
    m.get(key)
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

pub(crate) fn stat_pos_or(m: &HashMap<String, f64>, key: &str, default: f64) -> f64 {
    m.get(key)
        .copied()
        .filter(|&v| v.is_finite() && v > 0.0)
        .unwrap_or(default)
}

pub(crate) fn pick_dps(m: &HashMap<String, f64>) -> (&'static str, f64) {
    for k in [
        "FullDPS",
        "CombinedDPS",
        "TotalDPS",
        "WithIgniteDPS",
        "TotalDotDPS",
        "AverageDamage",
    ] {
        let v = stat(m, k);
        if v > 0.0 {
            return (k, v);
        }
    }
    ("CombinedDPS", stat(m, "CombinedDPS"))
}

fn finite_max_hit(m: &HashMap<String, f64>, key: &str) -> f64 {
    let v = stat(m, key);
    if v >= INF_SENTINEL { 0.0 } else { v }
}

pub(crate) fn min_ele_max_hit(m: &HashMap<String, f64>) -> f64 {
    let mut best: Option<f64> = None;
    for k in [
        "FireMaximumHitTaken",
        "ColdMaximumHitTaken",
        "LightningMaximumHitTaken",
    ] {
        let v = stat(m, k);
        if v > 0.0 && v < INF_SENTINEL {
            best = Some(best.map_or(v, |b| b.min(v)));
        }
    }
    best.unwrap_or(0.0)
}

pub(crate) fn worst_max_hit(m: &HashMap<String, f64>) -> f64 {
    let mut best: Option<f64> = None;
    for v in [
        stat(m, "PhysicalMaximumHitTaken"),
        min_ele_max_hit(m),
        stat(m, "ChaosMaximumHitTaken"),
    ] {
        if v > 0.0 && v < INF_SENTINEL {
            best = Some(best.map_or(v, |b| b.min(v)));
        }
    }
    best.unwrap_or(0.0)
}

pub(crate) fn avg_ele_armour(m: &HashMap<String, f64>) -> f64 {
    (stat(m, "FireEffectiveAppliedArmour")
        + stat(m, "ColdEffectiveAppliedArmour")
        + stat(m, "LightningEffectiveAppliedArmour"))
        / 3.0
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RotationContext<'a> {
    /// Lowercased skill name -> PoB 2 native `SkillType` names
    pub skill_types_by_name: &'a HashMap<String, Vec<String>>,
    /// Lowercased skill name -> explicit user override (`true` = pinned include, `false` = pinned exclude)
    pub user_overrides: &'a HashMap<String, bool>,
}

impl RotationContext<'_> {
    #[inline]
    fn with_lower_trimmed<R>(skill_name: &str, f: impl FnOnce(&str) -> R) -> R {
        let trimmed = skill_name.trim();
        if trimmed.is_ascii() {
            if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) {
                return f(trimmed);
            }
            if trimmed.len() <= 128 {
                let mut buf = [0u8; 128];
                for (dst, &src) in buf.iter_mut().zip(trimmed.as_bytes()) {
                    *dst = src.to_ascii_lowercase();
                }
                let lower = std::str::from_utf8(&buf[..trimmed.len()]).unwrap_or(trimmed);
                return f(lower);
            }
        }
        let owned = trimmed.to_ascii_lowercase();
        f(&owned)
    }

    pub(crate) fn user_override(&self, skill_name: &str) -> Option<bool> {
        if self.user_overrides.is_empty() {
            return None;
        }
        Self::with_lower_trimmed(skill_name, |key| self.user_overrides.get(key).copied())
    }

    fn skill_types(&self, skill_name: &str) -> Option<&[String]> {
        if self.skill_types_by_name.is_empty() {
            return None;
        }
        Self::with_lower_trimmed(skill_name, |key| {
            self.skill_types_by_name.get(key).map(Vec::as_slice)
        })
    }
}

fn has_excluded_rotation_skill_type(types: &[String]) -> bool {
    types.iter().any(|t| {
        t.eq_ignore_ascii_case("Travel")
            || t.eq_ignore_ascii_case("Blink")
            || t.eq_ignore_ascii_case("DodgeReplacement")
            || t.eq_ignore_ascii_case("Hex")
            || t.eq_ignore_ascii_case("Mark")
            || t.eq_ignore_ascii_case("AppliesCurse")
            || t.eq_ignore_ascii_case("IsBlasphemy")
            || t.eq_ignore_ascii_case("Aura")
            || t.eq_ignore_ascii_case("Banner")
            || t.eq_ignore_ascii_case("Guard")
            || t.eq_ignore_ascii_case("Offering")
            || t.eq_ignore_ascii_case("Warcry")
            || t.eq_ignore_ascii_case("Meta")
            || t.eq_ignore_ascii_case("Invocation")
    })
}

pub(crate) fn is_dps_rotation_skill_with_context(
    sk: &SkillDelta,
    rotation: Option<&RotationContext<'_>>,
) -> bool {
    if let Some(pinned) = rotation.and_then(|r| r.user_override(&sk.name)) {
        return pinned;
    }
    // Always include main skill or skills explicitly ticked in PoB's Include in Full DPS
    if sk.is_main || sk.include_in_full_dps {
        return true;
    }
    if sk.name.eq_ignore_ascii_case("default attack") {
        return false;
    }
    // Primary classification: PoB 2 native SkillType roles (zero hardcoded gem name lists!)
    if let Some(types) = rotation.and_then(|r| r.skill_types(&sk.name))
        && !types.is_empty()
    {
        if has_excluded_rotation_skill_type(types) {
            return false;
        }
        return sk.base_speed > 0.0 || sk.base_dot_dps > 0.0;
    }
    // Fallback heuristic when live SkillType metadata is unavailable
    if contains_ascii_ci(&sk.name, "leap slam")
        || contains_ascii_ci(&sk.name, "shield charge")
        || contains_ascii_ci(&sk.name, "blink")
        || contains_ascii_ci(&sk.name, "dodge")
    {
        return false;
    }
    sk.base_speed > 0.0 || sk.base_dot_dps > 0.0
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_slot(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    weights: &poe2_core::config::ScoringWeights,
    guide_match: Option<GuideItemMatch>,
    ranked_affixes: Vec<RankedAffix>,
    slot: String,
    equipped_name: String,
    unequips_offhand: Option<String>,
    old: &HashMap<String, f64>,
    new: HashMap<String, f64>,
    skills: Vec<SkillDelta>,
) -> SlotEvaluation {
    evaluate_slot_with_rotation(
        character,
        item_meta,
        weights,
        guide_match,
        ranked_affixes,
        slot,
        equipped_name,
        unequips_offhand,
        old,
        new,
        skills,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_slot_with_rotation(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    weights: &poe2_core::config::ScoringWeights,
    guide_match: Option<GuideItemMatch>,
    ranked_affixes: Vec<RankedAffix>,
    slot: String,
    equipped_name: String,
    unequips_offhand: Option<String>,
    old: &HashMap<String, f64>,
    new: HashMap<String, f64>,
    skills: Vec<SkillDelta>,
    rotation: Option<&RotationContext<'_>>,
) -> SlotEvaluation {
    evaluate_slot_with_rotation_opts(
        character,
        item_meta,
        weights,
        guide_match,
        ranked_affixes,
        slot,
        equipped_name,
        unequips_offhand,
        old,
        new,
        skills,
        rotation,
        true,
    )
}

fn populate_offense_deltas(
    d: &mut StatDeltas,
    old: &HashMap<String, f64>,
    new: &HashMap<String, f64>,
    skills: &mut [SkillDelta],
    rotation: Option<&RotationContext<'_>>,
) -> usize {
    // Compare `new_dps` using the EXACT same metric key as `old_dps` when `old_dps > 0.0`!
    let (dps_key, old_dps) = pick_dps(old);
    let new_dps = if old_dps > 0.0 {
        stat(new, dps_key)
    } else {
        pick_dps(new).1
    };
    let dps_delta = new_dps - old_dps;
    let dps_pct = if old_dps > 0.0 {
        dps_delta / old_dps * 100.0
    } else if new_dps > 0.0 {
        100.0
    } else {
        0.0
    };

    // Only sum genuine DPS skills (user overrides win > FullDPS-flagged > live SkillType role filter)
    let has_full_dps_skills = skills.iter().any(|s| s.include_in_full_dps);
    let mut rot_count = 0usize;
    let mut rotation_old_dps = 0.0f64;
    let mut rotation_new_dps = 0.0f64;
    for s in skills {
        let include = match rotation.and_then(|r| r.user_override(&s.name)) {
            Some(pinned) => pinned,
            None if has_full_dps_skills => s.include_in_full_dps,
            None => is_dps_rotation_skill_with_context(s, rotation),
        };
        s.in_rotation = include;
        if include {
            rot_count += 1;
            rotation_old_dps += s.base_dps;
            rotation_new_dps += s.new_dps;
        }
    }
    let rotation_dps_delta = rotation_new_dps - rotation_old_dps;
    let rotation_dps_pct = if rotation_old_dps > 0.0 {
        rotation_dps_delta / rotation_old_dps * 100.0
    } else if rotation_new_dps > 0.0 {
        100.0
    } else {
        0.0
    };

    d.dps_key = dps_key.to_string();
    d.old_dps = old_dps;
    d.new_dps = new_dps;
    d.dps_delta = dps_delta;
    d.dps_pct = dps_pct;
    d.rotation_old_dps = rotation_old_dps;
    d.rotation_new_dps = rotation_new_dps;
    d.rotation_dps_delta = rotation_dps_delta;
    d.rotation_dps_pct = rotation_dps_pct;
    d.old_avg_hit = stat(old, "AverageDamage");
    d.new_avg_hit = stat(new, "AverageDamage");
    d.old_dot_dps = stat(old, "TotalDotDPS");
    d.new_dot_dps = stat(new, "TotalDotDPS");
    d.old_hit_chance = stat(old, "HitChance");
    d.new_hit_chance = stat(new, "HitChance");
    d.old_speed = stat(old, "Speed");
    d.new_speed = stat(new, "Speed");
    d.old_action_speed = stat_or(old, "ActionSpeedMod", 1.0) * 100.0;
    d.new_action_speed = stat_or(new, "ActionSpeedMod", 1.0) * 100.0;
    d.old_crit = stat(old, "CritChance");
    d.new_crit = stat(new, "CritChance");
    d.old_crit_multi = stat(old, "CritMultiplier") * 100.0;
    d.new_crit_multi = stat(new, "CritMultiplier") * 100.0;
    d.old_aoe_mod = stat_or(old, "AreaOfEffectMod", 1.0) * 100.0;
    d.new_aoe_mod = stat_or(new, "AreaOfEffectMod", 1.0) * 100.0;
    d.old_armour_break = stat(old, "ArmourBreakPerHit");
    d.new_armour_break = stat(new, "ArmourBreakPerHit");
    d.old_stun_buildup = stat(old, "HeavyStunBuildupAvg");
    d.new_stun_buildup = stat(new, "HeavyStunBuildupAvg");
    d.old_mana_cost = stat(old, "ManaCost");
    d.new_mana_cost = stat(new, "ManaCost");
    rot_count
}

fn populate_defense_deltas(
    d: &mut StatDeltas,
    old: &HashMap<String, f64>,
    new: &HashMap<String, f64>,
) -> f64 {
    let raw_old_ehp = stat(old, "TotalEHP");
    let raw_new_ehp = stat(new, "TotalEHP");
    let old_ehp_inf = raw_old_ehp >= INF_SENTINEL;
    let new_ehp_inf = raw_new_ehp >= INF_SENTINEL;
    let old_ehp = if old_ehp_inf { 0.0 } else { raw_old_ehp };
    let new_ehp = if new_ehp_inf { 0.0 } else { raw_new_ehp };
    let (ehp, ehp_pct) = match (old_ehp_inf, new_ehp_inf) {
        (false, true) => (0.0, 100.0), // finite -> infinite EHP: massive defensive upgrade!
        (true, false) => (0.0, -50.0), // infinite -> finite EHP: major defensive drop
        (true, true) => (0.0, 0.0),
        (false, false) => {
            let diff = new_ehp - old_ehp;
            let pct = if old_ehp > 0.0 {
                diff / old_ehp * 100.0
            } else {
                0.0
            };
            (diff, pct)
        }
    };

    let raw_old_chaos_max = stat(old, "ChaosMaximumHitTaken");
    let raw_new_chaos_max = stat(new, "ChaosMaximumHitTaken");
    let old_chaos_max_hit_inf = raw_old_chaos_max >= INF_SENTINEL;
    let new_chaos_max_hit_inf = raw_new_chaos_max >= INF_SENTINEL;
    let old_worst = worst_max_hit(old);
    let new_worst = worst_max_hit(new);
    let worst_pct = if old_worst > 0.0 && old_worst < INF_SENTINEL && new_worst < INF_SENTINEL {
        (new_worst - old_worst) / old_worst * 100.0
    } else {
        0.0
    };

    d.old_ehp = old_ehp;
    d.new_ehp = new_ehp;
    d.ehp = ehp;
    d.ehp_pct = ehp_pct;
    d.old_ehp_inf = old_ehp_inf;
    d.new_ehp_inf = new_ehp_inf;
    d.old_phys_max = finite_max_hit(old, "PhysicalMaximumHitTaken");
    d.new_phys_max = finite_max_hit(new, "PhysicalMaximumHitTaken");
    d.old_fire_max = finite_max_hit(old, "FireMaximumHitTaken");
    d.new_fire_max = finite_max_hit(new, "FireMaximumHitTaken");
    d.old_cold_max = finite_max_hit(old, "ColdMaximumHitTaken");
    d.new_cold_max = finite_max_hit(new, "ColdMaximumHitTaken");
    d.old_light_max = finite_max_hit(old, "LightningMaximumHitTaken");
    d.new_light_max = finite_max_hit(new, "LightningMaximumHitTaken");
    d.old_ele_max = min_ele_max_hit(old);
    d.new_ele_max = min_ele_max_hit(new);
    d.old_chaos_max = if old_chaos_max_hit_inf {
        0.0
    } else {
        raw_old_chaos_max
    };
    d.new_chaos_max = if new_chaos_max_hit_inf {
        0.0
    } else {
        raw_new_chaos_max
    };
    d.old_chaos_max_hit_inf = old_chaos_max_hit_inf;
    d.new_chaos_max_hit_inf = new_chaos_max_hit_inf;
    d.old_worst_max_hit = old_worst;
    d.new_worst_max_hit = new_worst;

    d.old_life = stat(old, "Life");
    d.new_life = stat(new, "Life");
    d.life = d.new_life - d.old_life;
    d.old_es = stat(old, "EnergyShield");
    d.new_es = stat(new, "EnergyShield");
    d.es = d.new_es - d.old_es;
    d.old_mana = stat(old, "Mana");
    d.new_mana = stat(new, "Mana");
    d.mana = d.new_mana - d.old_mana;
    d.old_spirit = stat(old, "Spirit");
    d.new_spirit = stat(new, "Spirit");
    d.spirit = d.new_spirit - d.old_spirit;
    d.old_spirit_unreserved = stat(old, "SpiritUnreserved");
    d.new_spirit_unreserved = stat(new, "SpiritUnreserved");
    worst_pct
}

fn populate_mitigation_and_recovery_deltas(
    d: &mut StatDeltas,
    old: &HashMap<String, f64>,
    new: &HashMap<String, f64>,
) {
    d.old_armour = stat(old, "Armour");
    d.new_armour = stat(new, "Armour");
    d.armour = d.new_armour - d.old_armour;
    d.old_pdr = stat(old, "PhysicalDamageReduction");
    d.new_pdr = stat(new, "PhysicalDamageReduction");
    d.old_ele_armour = avg_ele_armour(old);
    d.new_ele_armour = avg_ele_armour(new);
    d.old_evasion = stat(old, "Evasion");
    d.new_evasion = stat(new, "Evasion");
    d.evasion = d.new_evasion - d.old_evasion;
    d.old_evade_chance = stat(old, "EvadeChance");
    d.new_evade_chance = stat(new, "EvadeChance");
    d.old_deflect_chance = stat(old, "DeflectChance");
    d.new_deflect_chance = stat(new, "DeflectChance");
    d.old_block = stat(old, "EffectiveBlockChance").max(stat(old, "BlockChance"));
    d.new_block = stat(new, "EffectiveBlockChance").max(stat(new, "BlockChance"));
    d.block = d.new_block - d.old_block;
    d.old_spell_block = stat(old, "EffectiveSpellBlockChance");
    d.new_spell_block = stat(new, "EffectiveSpellBlockChance");

    d.old_life_regen = stat(old, "LifeRegenRecovery");
    d.new_life_regen = stat(new, "LifeRegenRecovery");
    d.old_life_leech = stat(old, "LifeLeechRateTotal");
    d.new_life_leech = stat(new, "LifeLeechRateTotal");
    d.old_life_on_hit = stat(old, "LifeOnHitRate");
    d.new_life_on_hit = stat(new, "LifeOnHitRate");
    d.old_life_on_block = stat(old, "LifeOnBlock");
    d.new_life_on_block = stat(new, "LifeOnBlock");
    d.old_life_recoup = stat(old, "LifeRecoup");
    d.new_life_recoup = stat(new, "LifeRecoup");
    d.old_es_regen = stat(old, "EnergyShieldRegenRecovery");
    d.new_es_regen = stat(new, "EnergyShieldRegenRecovery");
    d.old_es_recharge = stat(old, "EnergyShieldRecharge");
    d.new_es_recharge = stat(new, "EnergyShieldRecharge");
    d.old_mana_regen = stat(old, "ManaRegenRecovery");
    d.new_mana_regen = stat(new, "ManaRegenRecovery");
    d.old_mana_leech = stat(old, "ManaLeechRateTotal");
    d.new_mana_leech = stat(new, "ManaLeechRateTotal");
}

fn populate_resist_and_utility_deltas(
    d: &mut StatDeltas,
    item_meta: &ItemMeta,
    old: &HashMap<String, f64>,
    new: &HashMap<String, f64>,
) -> bool {
    d.old_fire_res = stat(old, "FireResist");
    d.new_fire_res = stat(new, "FireResist");
    d.fire_res = d.new_fire_res - d.old_fire_res;
    d.new_fire_overcap = stat(new, "FireResistOverCap");
    d.old_cold_res = stat(old, "ColdResist");
    d.new_cold_res = stat(new, "ColdResist");
    d.cold_res = d.new_cold_res - d.old_cold_res;
    d.new_cold_overcap = stat(new, "ColdResistOverCap");
    d.old_light_res = stat(old, "LightningResist");
    d.new_light_res = stat(new, "LightningResist");
    d.light_res = d.new_light_res - d.old_light_res;
    d.new_light_overcap = stat(new, "LightningResistOverCap");
    d.old_chaos_res = stat(old, "ChaosResist");
    d.new_chaos_res = stat(new, "ChaosResist");
    d.chaos_res = d.new_chaos_res - d.old_chaos_res;
    d.new_chaos_overcap = stat(new, "ChaosResistOverCap");

    d.fire_res_max_old = stat_pos_or(old, "FireResistMax", 75.0);
    d.cold_res_max_old = stat_pos_or(old, "ColdResistMax", 75.0);
    d.light_res_max_old = stat_pos_or(old, "LightningResistMax", 75.0);
    d.chaos_res_max_old = stat_pos_or(old, "ChaosResistMax", 75.0);
    d.fire_res_max_new = stat_pos_or(new, "FireResistMax", 75.0);
    d.cold_res_max_new = stat_pos_or(new, "ColdResistMax", 75.0);
    d.light_res_max_new = stat_pos_or(new, "LightningResistMax", 75.0);
    d.chaos_res_max_new = stat_pos_or(new, "ChaosResistMax", 75.0);

    d.old_stun_thresh = stat(old, "StunThreshold");
    d.new_stun_thresh = stat(new, "StunThreshold");
    d.old_ailment_thresh = stat(old, "AilmentThreshold");
    d.new_ailment_thresh = stat(new, "AilmentThreshold");
    d.old_crit_dr = stat(old, "CritExtraDamageReduction");
    d.new_crit_dr = stat(new, "CritExtraDamageReduction");

    // Multiplicative modifiers default to 1.0 when omitted by PoB so missing stats never show -100%
    d.old_ms_pct = (stat_or(old, "EffectiveMovementSpeedMod", 1.0) - 1.0) * 100.0;
    d.new_ms_pct = (stat_or(new, "EffectiveMovementSpeedMod", 1.0) - 1.0) * 100.0;
    d.move_speed_pct = d.new_ms_pct - d.old_ms_pct;
    d.old_light_radius_pct = stat_or(old, "LightRadiusMod", 1.0) * 100.0;
    d.new_light_radius_pct = stat_or(new, "LightRadiusMod", 1.0) * 100.0;
    d.light_radius_pct = d.new_light_radius_pct - d.old_light_radius_pct;
    d.old_rarity_pct = (stat_or(old, "EffectiveLootRarityMod", 1.0) - 1.0) * 100.0;
    d.new_rarity_pct = (stat_or(new, "EffectiveLootRarityMod", 1.0) - 1.0) * 100.0;
    d.old_presence_m = stat(old, "PresenceRadiusMetres");
    d.new_presence_m = stat(new, "PresenceRadiusMetres");

    d.old_str = stat(old, "Str");
    d.new_str = stat(new, "Str");
    d.str_delta = d.new_str - d.old_str;
    d.old_dex = stat(old, "Dex");
    d.new_dex = stat(new, "Dex");
    d.dex_delta = d.new_dex - d.old_dex;
    d.old_int = stat(old, "Int");
    d.new_int = stat(new, "Int");
    d.int_delta = d.new_int - d.old_int;

    let ignore_attr_reqs = if !new.is_empty() {
        stat(new, "IgnoreAttributeRequirements") > 0.5
    } else {
        stat(old, "IgnoreAttributeRequirements") > 0.5
    };
    if !ignore_attr_reqs {
        d.build_req_str = stat(new, "ReqStr")
            .max(stat(new, "ReqStrString"))
            .max(item_meta.req_str.max(0) as f64);
        d.build_req_dex = stat(new, "ReqDex")
            .max(stat(new, "ReqDexString"))
            .max(item_meta.req_dex.max(0) as f64);
        d.build_req_int = stat(new, "ReqInt")
            .max(stat(new, "ReqIntString"))
            .max(item_meta.req_int.max(0) as f64);
    }
    ignore_attr_reqs
}

fn compute_slot_score_and_verdict(
    d: &StatDeltas,
    rot_count: usize,
    worst_pct: f64,
    weights: &poe2_core::config::ScoringWeights,
    guide_match: Option<&GuideItemMatch>,
) -> (f64, SlotVerdict, &'static str) {
    let eff_dps_pct = if rot_count > 1 && d.rotation_old_dps > 0.0 {
        (d.dps_pct + d.rotation_dps_pct) * 0.5
    } else {
        d.dps_pct
    };

    let mut res_cap_pen = 0.0;
    for (ov, nv, old_cap, new_cap) in [
        (
            d.old_fire_res,
            d.new_fire_res,
            d.fire_res_max_old,
            d.fire_res_max_new,
        ),
        (
            d.old_cold_res,
            d.new_cold_res,
            d.cold_res_max_old,
            d.cold_res_max_new,
        ),
        (
            d.old_light_res,
            d.new_light_res,
            d.light_res_max_old,
            d.light_res_max_new,
        ),
    ] {
        if ov >= old_cap && nv < ov && nv < new_cap {
            res_cap_pen += weights.resist_cap_penalty;
        }
    }

    let res_bonus = (d.fire_res + d.cold_res + d.light_res) * weights.resist
        + d.chaos_res * weights.chaos_resist
        - res_cap_pen;
    let guide_bonus = guide_match
        .map(|g| (g.match_pct as f64 - 50.0) * 0.15 * weights.guide_match)
        .unwrap_or(0.0);

    let mut score = eff_dps_pct * weights.dps
        + d.ehp_pct * weights.ehp
        + worst_pct * weights.max_hit
        + d.move_speed_pct * weights.move_speed
        + d.spirit * weights.spirit
        + d.light_radius_pct * weights.light_radius
        + res_bonus
        + guide_bonus;
    if !score.is_finite() {
        score = 0.0;
    }

    let (verdict, badge) = if d.old_dps > 0.0 && d.new_dps == 0.0 {
        score = -999.0;
        (SlotVerdict::Downgrade, "✕ INCOMPATIBLE")
    } else if score >= 3.5 && eff_dps_pct >= -1.5 && d.ehp_pct >= -3.0 {
        (SlotVerdict::Upgrade, "▲ UPGRADE")
    } else if score <= -3.5 && eff_dps_pct <= 1.5 && d.ehp_pct <= 3.0 {
        (SlotVerdict::Downgrade, "▼ DOWNGRADE")
    } else if score.abs() < 2.5 {
        (SlotVerdict::Sidegrade, "◆ SIDEGRADE")
    } else if score > 0.0 {
        (SlotVerdict::MixedUp, "▲ TRADE-OFF UP")
    } else {
        (SlotVerdict::MixedDown, "▼ TRADE-OFF DOWN")
    };
    (score, verdict, badge)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_slot_with_rotation_opts(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    weights: &poe2_core::config::ScoringWeights,
    guide_match: Option<GuideItemMatch>,
    ranked_affixes: Vec<RankedAffix>,
    slot: String,
    equipped_name: String,
    unequips_offhand: Option<String>,
    old: &HashMap<String, f64>,
    new: HashMap<String, f64>,
    mut skills: Vec<SkillDelta>,
    rotation: Option<&RotationContext<'_>>,
    include_advice: bool,
) -> SlotEvaluation {
    let mut d = StatDeltas::default();
    let rot_count = populate_offense_deltas(&mut d, old, &new, &mut skills, rotation);
    let worst_pct = populate_defense_deltas(&mut d, old, &new);
    populate_mitigation_and_recovery_deltas(&mut d, old, &new);
    let ignore_attr_reqs = populate_resist_and_utility_deltas(&mut d, item_meta, old, &new);

    let (score, verdict, badge) =
        compute_slot_score_and_verdict(&d, rot_count, worst_pct, weights, guide_match.as_ref());
    let old_caps = (d.fire_res_max_old, d.cold_res_max_old, d.light_res_max_old);

    let advice = if include_advice {
        build_advice(
            character,
            item_meta,
            guide_match.as_ref(),
            &slot,
            &equipped_name,
            unequips_offhand.as_deref(),
            &d,
            old_caps,
            &skills,
            verdict,
            ignore_attr_reqs,
        )
    } else {
        Vec::new()
    };

    let (decision, badge, blockers) = classify_decision(
        character,
        item_meta,
        &slot,
        &d,
        old_caps,
        &skills,
        verdict,
        badge,
        ignore_attr_reqs,
    );

    SlotEvaluation {
        slot,
        equipped_name,
        score,
        verdict,
        badge,
        decision,
        blockers,
        deltas: d,
        skills,
        advice,
        guide_match,
        ranked_affixes,
        new_stats: new,
        slot_base_stats: HashMap::new(),
        unequips_offhand,
        potential: None,
        tier_report: None,
        upgrade_focus: None,
        simulated_socket: false,
        copied_anoint: None,
        breakage: None,
    }
}

/// Maps the raw PoB verdict + hard/soft blockers into the four 0.5-second loot decisions:
/// - `good`     : clean upgrade with zero caveats  -> "equip now"
/// - `analyze`  : trade-off / sidegrade / upgrade-with-caveats -> "worth a look"
/// - `bad`      : net downgrade -> "vendor"
/// - `unusable` : can't equip (level/attributes) or disables the main skill -> "skip"
///
/// Hard blockers are prefixed with `!` so the UI can render them in red.
#[allow(clippy::too_many_arguments)]
fn classify_decision(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    slot: &str,
    d: &StatDeltas,
    old_caps: (f64, f64, f64),
    skills: &[SkillDelta],
    verdict: SlotVerdict,
    raw_badge: &str,
    ignore_attr_reqs: bool,
) -> (SlotDecision, String, Vec<String>) {
    let mut hard: Vec<String> = Vec::new();
    let mut soft: Vec<String> = Vec::new();

    let incompatible = d.old_dps > 0.0 && d.new_dps == 0.0;
    if incompatible {
        let main = skills
            .iter()
            .find(|s| s.is_main)
            .map(|s| s.name.as_str())
            .unwrap_or("main skill");
        hard.push(format!("!Disables {main} (0 DPS)"));
    }
    let too_low = item_meta.req_level > character.level && character.level > 0;
    if too_low {
        hard.push(format!(
            "!Needs Lv {} (you are Lv {})",
            item_meta.req_level, character.level
        ));
    }
    let mut cant_attr = Vec::new();
    if !ignore_attr_reqs {
        for (lbl, req, have) in [
            ("Str", item_meta.req_str, d.new_str as i64),
            ("Dex", item_meta.req_dex, d.new_dex as i64),
            ("Int", item_meta.req_int, d.new_int as i64),
        ] {
            if req > 0 && have < req {
                cant_attr.push(format!("{req} {lbl} (have {have})"));
            }
        }
    }
    if !cant_attr.is_empty() {
        hard.push(format!("!Can't equip: needs {}", cant_attr.join(", ")));
    }

    // Soft cautions: never allow a clean "UPGRADE" with one of these
    let mut short = Vec::new();
    if !ignore_attr_reqs {
        for (lbl, req, have) in [
            ("Str", d.build_req_str, d.new_str),
            ("Dex", d.build_req_dex, d.new_dex),
            ("Int", d.build_req_int, d.new_int),
        ] {
            if req > 0.0 && have < req {
                short.push(format!("{:.0} {lbl}", req - have));
            }
        }
    }
    if !short.is_empty() && cant_attr.is_empty() {
        soft.push(format!("Gem/gear reqs short by {}", short.join(", ")));
    }
    if d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0 {
        soft.push(format!(
            "Spirit overflows ({:.0}): a persistent buff turns off",
            d.new_spirit_unreserved
        ));
    }
    let mut capdrops = Vec::new();
    for (lbl, ov, nv, old_cap, new_cap) in [
        (
            "Fire",
            d.old_fire_res,
            d.new_fire_res,
            old_caps.0,
            d.fire_res_max_new,
        ),
        (
            "Cold",
            d.old_cold_res,
            d.new_cold_res,
            old_caps.1,
            d.cold_res_max_new,
        ),
        (
            "Lightning",
            d.old_light_res,
            d.new_light_res,
            old_caps.2,
            d.light_res_max_new,
        ),
    ] {
        if ov >= old_cap && nv < ov && nv < new_cap {
            capdrops.push(format!("{lbl} {nv:.0}%/{new_cap:.0}%"));
        }
    }
    if !capdrops.is_empty() {
        soft.push(format!("Uncaps resist: {}", capdrops.join(", ")));
    }
    if d.move_speed_pct <= -5.0 {
        soft.push(format!(
            "Loses {:.0}% movement speed",
            d.move_speed_pct.abs()
        ));
    }
    let _ = slot;

    let (decision, badge) = if incompatible {
        (SlotDecision::Unusable, "✕ INCOMPATIBLE".to_string())
    } else if !hard.is_empty() {
        (SlotDecision::Unusable, "✕ CAN'T EQUIP".to_string())
    } else {
        match verdict {
            SlotVerdict::Upgrade if soft.is_empty() => {
                (SlotDecision::Good, "▲ UPGRADE".to_string())
            }
            SlotVerdict::Upgrade => (SlotDecision::Analyze, "◆ UPGRADE · CHECK".to_string()),
            SlotVerdict::MixedUp => (SlotDecision::Analyze, "◆ TRADE-OFF".to_string()),
            SlotVerdict::Sidegrade => (SlotDecision::Analyze, "◆ SIDEGRADE".to_string()),
            SlotVerdict::MixedDown => (SlotDecision::Bad, "▼ MOSTLY WORSE".to_string()),
            SlotVerdict::Downgrade => (SlotDecision::Bad, "▼ DOWNGRADE".to_string()),
            _ => (SlotDecision::Analyze, raw_badge.to_string()),
        }
    };

    hard.extend(soft);
    (decision, badge, hard)
}

fn push_blocker_and_attr_advice(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    unequips_offhand: Option<&str>,
    d: &StatDeltas,
    main_skill: &str,
    ignore_attr_reqs: bool,
    tips: &mut Vec<String>,
) {
    if d.old_dps > 0.0 && d.new_dps == 0.0 {
        tips.push(format!(
            "Skip: {} disables {} (0 DPS).",
            if item_meta.item_type.is_empty() {
                "item"
            } else {
                &item_meta.item_type
            },
            main_skill
        ));
    }

    if let Some(oh) = unequips_offhand {
        tips.push(format!(
            "2H swap unequips {oh} (already factored into PoB stats)."
        ));
    }

    if item_meta.req_level > character.level && character.level > 0 {
        tips.push(format!(
            "Needs Lv {} (you are Lv {}, {} lvls away).",
            item_meta.req_level,
            character.level,
            item_meta.req_level - character.level
        ));
    }

    // Check BOTH candidate item requirements AND build-wide gem/gear requirements!
    let mut missing = Vec::new();
    if !ignore_attr_reqs {
        for (lbl, item_req, build_req, have) in [
            (
                "Str",
                item_meta.req_str,
                d.build_req_str as i64,
                d.new_str as i64,
            ),
            (
                "Dex",
                item_meta.req_dex,
                d.build_req_dex as i64,
                d.new_dex as i64,
            ),
            (
                "Int",
                item_meta.req_int,
                d.build_req_int as i64,
                d.new_int as i64,
            ),
        ] {
            let req = item_req.max(build_req);
            if req > 0 && have < req {
                missing.push(format!("{} {lbl}", req - have));
            }
        }
    }
    if !missing.is_empty() {
        tips.push(format!(
            "Breaks attribute reqs: short {}.",
            missing.join(", ")
        ));
    }
}

fn push_spirit_and_resist_advice(
    d: &StatDeltas,
    old_caps: (f64, f64, f64),
    tips: &mut Vec<String>,
) {
    // Spirit reservation check (critical in PoE 2!)
    if d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0 {
        tips.push(format!(
            "Spirit drops to {:.0}: a persistent buff turns off.",
            d.new_spirit_unreserved
        ));
    } else if d.spirit >= 10.0 {
        tips.push(format!(
            "+{:.0} Spirit: room for another persistent buff or support.",
            d.spirit
        ));
    }

    // Resistances check (using dynamic PoB max resists)
    let mut uncapped = Vec::new();
    let mut fixed_neg = Vec::new();
    for (lbl, ov, nv, dv, old_cap, new_cap) in [
        (
            "Fire",
            d.old_fire_res,
            d.new_fire_res,
            d.fire_res,
            old_caps.0,
            d.fire_res_max_new,
        ),
        (
            "Cold",
            d.old_cold_res,
            d.new_cold_res,
            d.cold_res,
            old_caps.1,
            d.cold_res_max_new,
        ),
        (
            "Light",
            d.old_light_res,
            d.new_light_res,
            d.light_res,
            old_caps.2,
            d.light_res_max_new,
        ),
    ] {
        if ov >= old_cap && nv < ov && nv < new_cap {
            uncapped.push(format!("{lbl} ({nv:.0}%/{new_cap:.0}%)"));
        } else if ov < 0.0 && dv >= 10.0 {
            fixed_neg.push(format!("{lbl} ({ov:.0}% to {nv:.0}%)"));
        }
    }
    if !uncapped.is_empty() {
        tips.push(format!(
            "Uncaps {}: cover it elsewhere before swapping.",
            uncapped.join(", ")
        ));
    } else if !fixed_neg.is_empty() {
        tips.push(format!("Patches weak resist: {}.", fixed_neg.join(", ")));
    }
}

fn build_verdict_headline(
    slot: &str,
    equipped_name: &str,
    d: &StatDeltas,
    skills: &[SkillDelta],
    verdict: SlotVerdict,
) -> String {
    match verdict {
        SlotVerdict::Upgrade => {
            let mut reasons = Vec::new();
            if d.rotation_dps_pct >= 2.0 && skills.iter().filter(|s| s.in_rotation).count() > 1 {
                reasons.push(format!("+{:.1}% combo DPS", d.rotation_dps_pct));
            } else if d.dps_pct >= 2.0 {
                reasons.push(format!("+{:.1}% DPS", d.dps_pct));
            }
            if d.new_ehp_inf && !d.old_ehp_inf {
                reasons.push("∞ EHP".to_string());
            } else if d.ehp_pct >= 3.0 {
                reasons.push(format!("+{:.1}% EHP", d.ehp_pct));
            }
            if d.life >= 15.0 {
                reasons.push(format!("+{:.0} Life", d.life));
            }
            if d.move_speed_pct >= 5.0 {
                reasons.push(format!("+{:.0}% MS", d.move_speed_pct));
            }
            if d.new_hit_chance - d.old_hit_chance >= 3.0 {
                reasons.push(format!(
                    "Hit {:.0}% to {:.0}%",
                    d.old_hit_chance, d.new_hit_chance
                ));
            }
            let why = if reasons.is_empty() {
                "better overall stats".to_string()
            } else {
                reasons.into_iter().take(3).collect::<Vec<_>>().join(", ")
            };
            let target = if equipped_name.is_empty() || equipped_name == "(empty)" {
                format!("into empty {slot}")
            } else {
                format!("over {equipped_name}")
            };
            format!("Equip {target}: {why}.")
        }
        SlotVerdict::MixedUp => {
            if d.dps_pct > 0.5 && d.ehp_pct < -0.5 {
                format!(
                    "DPS trade-off ({slot}): {:+.1}% DPS · {:+.1}% EHP.",
                    d.dps_pct, d.ehp_pct
                )
            } else if d.ehp_pct > 0.5 && d.dps_pct < -0.5 {
                format!(
                    "Defense trade-off ({slot}): {:+.1}% EHP · {:+.1}% DPS.",
                    d.ehp_pct, d.dps_pct
                )
            } else {
                format!(
                    "Trade-off upgrade ({slot}): {:+.1}% DPS · {:+.1}% EHP.",
                    d.dps_pct, d.ehp_pct
                )
            }
        }
        SlotVerdict::Sidegrade => {
            format!("Sidegrade ({slot}): swap only for resists, utility, or guide affixes.")
        }
        _ => format!(
            "Keep {equipped_name}: {:+.1}% DPS · {:+.1}% EHP.",
            d.dps_pct, d.ehp_pct
        ),
    }
}

fn push_crafting_and_gear_advice(
    item_meta: &ItemMeta,
    guide_match: Option<&GuideItemMatch>,
    slot: &str,
    d: &StatDeltas,
    skills: &[SkillDelta],
    verdict: SlotVerdict,
    tips: &mut Vec<String>,
) {
    // Crafting potential tip for uncorrupted viable items with open affixes or empty sockets
    if !item_meta.props.corrupted
        && matches!(
            verdict,
            SlotVerdict::Upgrade | SlotVerdict::MixedUp | SlotVerdict::Sidegrade
        )
    {
        let mut craft_parts = Vec::new();
        if let Some(op) = item_meta.props.open_prefixes.filter(|&n| n > 0) {
            craft_parts.push(format!(
                "{op} open {}",
                if op == 1 { "prefix" } else { "prefixes" }
            ));
        }
        if let Some(os) = item_meta.props.open_suffixes.filter(|&n| n > 0) {
            craft_parts.push(format!(
                "{os} open {}",
                if os == 1 { "suffix" } else { "suffixes" }
            ));
        }
        if item_meta.props.empty_sockets > 0 {
            let es = item_meta.props.empty_sockets;
            craft_parts.push(format!(
                "{es} empty {}",
                if es == 1 {
                    "rune socket"
                } else {
                    "rune sockets"
                }
            ));
        }
        if !craft_parts.is_empty() {
            tips.push(format!("Craft potential: {}.", craft_parts.join(", ")));
        }
    }

    // Guide insight
    if let Some(gm) = guide_match {
        tips.push(format!("Guide ({}): {}", gm.stage_name, gm.summary));
    }

    if d.move_speed_pct <= -5.0 {
        tips.push(format!(
            "Loses {:.0}% Move Speed (slower clear).",
            d.move_speed_pct.abs()
        ));
    }

    // Shield armour awareness (only mention Shield Wall if the character runs it)
    if slot.starts_with("Weapon 2")
        && contains_ascii_ci(&item_meta.item_type, "shield")
        && item_meta.props.armour >= 100.0
    {
        let uses_shield_wall = skills
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case("shield wall"));
        let note = if uses_shield_wall {
            "high Armour scales Shield Wall"
        } else {
            "high Armour shield"
        };
        tips.push(format!(
            "{:.0} base Armour · {:.0}% Block ({note}).",
            item_meta.props.armour, item_meta.props.block_chance
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn build_advice(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    guide_match: Option<&GuideItemMatch>,
    slot: &str,
    equipped_name: &str,
    unequips_offhand: Option<&str>,
    d: &StatDeltas,
    old_caps: (f64, f64, f64),
    skills: &[SkillDelta],
    verdict: SlotVerdict,
    ignore_attr_reqs: bool,
) -> Vec<String> {
    let mut tips = Vec::new();
    let main_skill = skills
        .iter()
        .find(|s| s.is_main)
        .map(|s| s.name.as_str())
        .unwrap_or("your main skill");

    push_blocker_and_attr_advice(
        character,
        item_meta,
        unequips_offhand,
        d,
        main_skill,
        ignore_attr_reqs,
        &mut tips,
    );
    push_spirit_and_resist_advice(d, old_caps, &mut tips);

    if !(d.old_dps > 0.0 && d.new_dps == 0.0) {
        tips.insert(
            0,
            build_verdict_headline(slot, equipped_name, d, skills, verdict),
        );
    }

    push_crafting_and_gear_advice(item_meta, guide_match, slot, d, skills, verdict, &mut tips);

    tips.truncate(4);
    tips
}

pub fn render_markdown(res: &ComparisonResult) -> String {
    if let Some(ws) = &res.waystone {
        let mut md = String::with_capacity(256 + ws.mods.len() * 64);
        let _ = write!(
            md,
            "# {} · {}\n\n_{:.1} ms · Tier {} (Area {}) · Rarity +{}% · Pack +{}% · Waystone +{}%_\n\n{}\n\n## Mod Risks\n",
            ws.verdict,
            ws.name,
            res.elapsed_ms,
            ws.tier,
            ws.area_level,
            ws.item_rarity_pct,
            ws.pack_size_pct,
            ws.waystone_drop_pct,
            ws.summary,
        );
        for m in &ws.mods {
            let tag = match m.severity {
                WaystoneSeverity::Brick => "[BRICK]",
                WaystoneSeverity::Warn => "[WARN]",
                WaystoneSeverity::Safe => "[SAFE]",
            };
            if m.reason.is_empty() {
                let _ = writeln!(md, "- {tag} {}", m.text);
            } else {
                let _ = writeln!(md, "- {tag} {}: {}", m.text, m.reason);
            }
        }
        return md;
    }

    let Some(best) = res.slots.get(res.best_slot_index) else {
        return String::new();
    };
    let headline_badge = best
        .tier_report
        .as_ref()
        .map(|tr| tr.label.as_str())
        .unwrap_or(best.badge.as_str());
    let mut md = String::with_capacity(
        768 + best.skills.len() * 64 + best.advice.len() * 64 + res.candidate_raw.len(),
    );
    let _ = write!(
        md,
        "# {} [{}] · {}\n\n_{:.1} ms · {} (Lv {} {}) vs {} · Preset: {}_\n\n",
        headline_badge,
        best.slot,
        if res.item_header.name.is_empty() {
            &res.item_meta.item_name
        } else {
            &res.item_header.name
        },
        res.elapsed_ms,
        res.build_name,
        res.character.level,
        res.character.class_name,
        best.equipped_name,
        res.preset_name,
    );
    if let Some(tr) = &best.tier_report {
        let _ = writeln!(
            md,
            "**Tier:** {} (`{}` · net {:+.1} · slot share {:.0}% · {})",
            tr.label, tr.tier_code, tr.net_score, tr.slot_leverage_pct, tr.archetype
        );
        let _ = write!(
            md,
            "- **Mapping:** {} {} ({:+.1}) · {}\n- **Bossing:** {} {} ({:+.1}) · {}\n- **Tankiness:** {} {} ({:+.1}) · {}\n",
            tr.mapping.symbol,
            tr.mapping.grade,
            tr.mapping.score,
            tr.mapping.summary,
            tr.bossing.symbol,
            tr.bossing.grade,
            tr.bossing.score,
            tr.bossing.summary,
            tr.tankiness.symbol,
            tr.tankiness.grade,
            tr.tankiness.score,
            tr.tankiness.summary,
        );
        if let Some(note) = &tr.tradeoff_note {
            let _ = writeln!(md, "- **Trade-off:** {note}");
        }
        if let Some(pot_lbl) = &tr.potential_tier_label {
            let _ = writeln!(md, "- **Potential Tier:** {pot_lbl}");
        }
        md.push('\n');
    }
    if let Some(pot) = &best.potential {
        let _ = write!(
            md,
            "**Potential ({}):** DPS {:+.1}% · EHP {:+.1}%\n\n",
            pot.label, pot.dps_pct, pot.ehp_pct
        );
    }
    if !best.skills.is_empty() {
        md.push_str("## Skills & Combo\n| Skill | Now | New | Diff |\n|---|---:|---:|---:|\n");
        for sk in &best.skills {
            let _ = writeln!(
                md,
                "| {}{} | {:.1} | {:.1} | {:+.1} ({:+.1}%) |",
                sk.name,
                if sk.is_main { " ★" } else { "" },
                sk.base_dps,
                sk.new_dps,
                sk.dps_delta,
                sk.dps_pct
            );
        }
        md.push('\n');
    }
    md.push_str("## Advice\n");
    for tip in &best.advice {
        let _ = writeln!(md, "- {tip}");
    }
    let _ = write!(
        md,
        "\n## Copied Item\n```\n{}\n```\n",
        res.candidate_raw.trim()
    );
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infinite_ehp_scores_as_upgrade_not_minus_100() {
        let mut old = HashMap::new();
        old.insert("CombinedDPS".into(), 1000.0);
        old.insert("TotalEHP".into(), 20_000.0);
        old.insert("PhysicalMaximumHitTaken".into(), 5000.0);
        old.insert("FireMaximumHitTaken".into(), 5000.0);
        old.insert("ColdMaximumHitTaken".into(), 5000.0);
        old.insert("LightningMaximumHitTaken".into(), 5000.0);
        old.insert("FireResist".into(), 75.0);
        old.insert("ColdResist".into(), 75.0);
        old.insert("LightningResist".into(), 75.0);

        let mut new = old.clone();
        new.insert("TotalEHP".into(), 1e15);

        let eval = evaluate_slot(
            &CharacterInfo::default(),
            &ItemMeta::default(),
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Helmet".into(),
            "Old Helm".into(),
            None,
            &old,
            new,
            Vec::new(),
        );
        assert!(eval.deltas.new_ehp_inf);
        assert!(!eval.deltas.old_ehp_inf);
        assert_eq!(eval.deltas.ehp_pct, 100.0);
        assert_eq!(eval.verdict, SlotVerdict::Upgrade);
    }

    #[test]
    fn dynamic_max_res_detects_drop_below_80_cap_and_populates_old_caps() {
        let mut old = HashMap::new();
        old.insert("CombinedDPS".into(), 1000.0);
        old.insert("TotalEHP".into(), 20_000.0);
        old.insert("FireResist".into(), 80.0);
        old.insert("FireResistMax".into(), 80.0);
        old.insert("ColdResist".into(), 75.0);
        old.insert("ColdResistMax".into(), 76.0);
        old.insert("LightningResist".into(), 75.0);
        old.insert("ChaosResistMax".into(), 75.0);

        let mut new = old.clone();
        new.insert("FireResist".into(), 77.0);

        let eval = evaluate_slot(
            &CharacterInfo::default(),
            &ItemMeta::default(),
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Ring 1".into(),
            "Old Ring".into(),
            None,
            &old,
            new,
            Vec::new(),
        );
        assert_eq!(eval.deltas.fire_res_max_old, 80.0);
        assert_eq!(eval.deltas.cold_res_max_old, 76.0);
        assert_eq!(eval.deltas.light_res_max_old, 75.0);
        assert_eq!(eval.deltas.chaos_res_max_old, 75.0);
        assert!(
            eval.blockers
                .iter()
                .any(|b| b.contains("Uncaps resist") && b.contains("Fire 77%/80%"))
        );
    }

    #[test]
    fn min_ele_max_hit_ignores_zero_and_inf_sentinel_and_markdown_renders_tier() {
        let mut m = HashMap::new();
        m.insert("FireMaximumHitTaken".into(), 1e15);
        m.insert("ColdMaximumHitTaken".into(), 0.0);
        m.insert("LightningMaximumHitTaken".into(), 9200.0);
        assert_eq!(min_ele_max_hit(&m), 9200.0);
        assert_eq!(worst_max_hit(&m), 9200.0);

        let slot = SlotEvaluation {
            slot: "Ring 1".into(),
            equipped_name: "Old Ring".into(),
            badge: "▲ UPGRADE".into(),
            tier_report: Some(UpgradeTierReport {
                tier_code: UpgradeTierCode::U3,
                label: "▲▲ MAJOR UPGRADE".into(),
                net_score: 15.2,
                archetype: "Armour".into(),
                slot_leverage_pct: 24.0,
                mapping: AxisGrade {
                    score: 12.0,
                    grade: "Up".into(),
                    symbol: "▲▲".into(),
                    summary: "+15% Clear DPS".into(),
                },
                bossing: AxisGrade {
                    score: 18.0,
                    grade: "Major+".into(),
                    symbol: "▲▲▲".into(),
                    summary: "+18% ST DPS".into(),
                },
                tankiness: AxisGrade {
                    score: 4.0,
                    grade: "Slight+".into(),
                    symbol: "▲".into(),
                    summary: "+5% Max Hit".into(),
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        let res = ComparisonResult {
            ok: true,
            best_slot_index: 0,
            slots: vec![slot],
            ..Default::default()
        };
        let md = render_markdown(&res);
        assert!(md.contains("▲▲ MAJOR UPGRADE"));
        assert!(md.contains("**Mapping:**"));
        assert!(md.contains("`U3`"));
    }

    #[test]
    fn average_damage_only_skill_detects_incompatibility_and_upgrades() {
        let mut old = HashMap::new();
        old.insert("AverageDamage".into(), 45_000.0);
        old.insert("TotalEHP".into(), 20_000.0);
        old.insert("PhysicalMaximumHitTaken".into(), 6000.0);
        old.insert("FireMaximumHitTaken".into(), 6000.0);
        old.insert("ColdMaximumHitTaken".into(), 6000.0);
        old.insert("LightningMaximumHitTaken".into(), 6000.0);

        let (k, v) = pick_dps(&old);
        assert_eq!(k, "AverageDamage");
        assert_eq!(v, 45_000.0);

        // Weapon that disables the cooldown/one-shot skill: AverageDamage 45000 -> 0
        let mut disabled = old.clone();
        disabled.insert("AverageDamage".into(), 0.0);
        let eval_bad = evaluate_slot(
            &CharacterInfo::default(),
            &ItemMeta {
                item_type: "Two Hand Sword".into(),
                ..Default::default()
            },
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Weapon 1".into(),
            "Old Mace".into(),
            None,
            &old,
            disabled,
            vec![SkillDelta {
                name: "Hammer of the Gods".into(),
                is_main: true,
                base_dps: 45_000.0,
                new_dps: 0.0,
                ..Default::default()
            }],
        );
        assert_eq!(eval_bad.deltas.dps_key, "AverageDamage");
        assert_eq!(eval_bad.deltas.old_dps, 45_000.0);
        assert_eq!(eval_bad.deltas.new_dps, 0.0);
        assert_eq!(eval_bad.verdict, SlotVerdict::Downgrade);
        assert_eq!(eval_bad.decision, SlotDecision::Unusable);
        assert_eq!(eval_bad.badge, "✕ INCOMPATIBLE");
        assert!(eval_bad.blockers.iter().any(|b| b.contains("Disables")));

        // Upgrade weapon: AverageDamage 45000 -> 54000 (+20%)
        let mut upgraded = old.clone();
        upgraded.insert("AverageDamage".into(), 54_000.0);
        let eval_up = evaluate_slot(
            &CharacterInfo::default(),
            &ItemMeta::default(),
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Weapon 1".into(),
            "Old Mace".into(),
            None,
            &old,
            upgraded,
            Vec::new(),
        );
        assert!((eval_up.deltas.dps_pct - 20.0).abs() < 1e-6);
        assert_eq!(eval_up.verdict, SlotVerdict::Upgrade);
    }

    #[test]
    fn rotation_role_detection_excludes_travel_hex_aura_warcry_by_tag_and_respects_overrides() {
        let mut skill_types_by_name = HashMap::new();
        let mut user_overrides = HashMap::new();
        skill_types_by_name.insert(
            "frost blink".into(),
            vec!["Spell".into(), "Travel".into(), "Blink".into()],
        );
        skill_types_by_name.insert(
            "custom dash".into(),
            vec!["Attack".into(), "DodgeReplacement".into()],
        );
        skill_types_by_name.insert(
            "flammability".into(),
            vec!["Spell".into(), "Hex".into(), "AppliesCurse".into()],
        );
        skill_types_by_name.insert("archmage".into(), vec!["Aura".into(), "Persistent".into()]);
        skill_types_by_name.insert("war banner".into(), vec!["Banner".into(), "Area".into()]);
        skill_types_by_name.insert(
            "infernal cry".into(),
            vec!["Warcry".into(), "EmpowersOtherSkill".into()],
        );
        skill_types_by_name.insert(
            "fortifying cry".into(),
            vec!["Warcry".into(), "Area".into()],
        );
        skill_types_by_name.insert(
            "shield wall".into(),
            vec!["Wall".into(), "Attack".into(), "Area".into()],
        );
        skill_types_by_name.insert(
            "sunder".into(),
            vec!["Slam".into(), "Attack".into(), "Area".into()],
        );
        let ctx = RotationContext {
            skill_types_by_name: &skill_types_by_name,
            user_overrides: &user_overrides,
        };

        let make_sk = |name: &str, is_main: bool, full: bool, dps: f64| SkillDelta {
            name: name.into(),
            is_main,
            include_in_full_dps: full,
            base_dps: dps,
            new_dps: dps * 1.1,
            base_speed: 1.5,
            ..Default::default()
        };

        // 1. Tag-based exclusions work on arbitrary skill names (not just 5 hardcoded names!)
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("Frost Blink", false, false, 500.0),
            Some(&ctx)
        ));
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("Custom Dash", false, false, 500.0),
            Some(&ctx)
        ));
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("Flammability", false, false, 500.0),
            Some(&ctx)
        ));
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("Archmage", false, false, 500.0),
            Some(&ctx)
        ));
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("War Banner", false, false, 500.0),
            Some(&ctx)
        ));
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("Infernal Cry", false, false, 500.0),
            Some(&ctx)
        ));

        // 2. Genuine DPS skills AND FullDPS-ticked warcries ARE included
        assert!(is_dps_rotation_skill_with_context(
            &make_sk("Shield Wall", true, false, 5000.0),
            Some(&ctx)
        ));
        assert!(is_dps_rotation_skill_with_context(
            &make_sk("Sunder", false, false, 3000.0),
            Some(&ctx)
        ));
        assert!(is_dps_rotation_skill_with_context(
            &make_sk("Fortifying Cry", false, true, 4000.0),
            Some(&ctx)
        ));

        // 3. Explicit user overrides take top precedence (pinned include & pinned exclude!)
        user_overrides.insert("infernal cry".into(), true);
        user_overrides.insert("sunder".into(), false);
        let ctx = RotationContext {
            skill_types_by_name: &skill_types_by_name,
            user_overrides: &user_overrides,
        };
        assert!(is_dps_rotation_skill_with_context(
            &make_sk("Infernal Cry", false, false, 500.0),
            Some(&ctx)
        ));
        assert!(!is_dps_rotation_skill_with_context(
            &make_sk("Sunder", false, true, 3000.0),
            Some(&ctx)
        ));

        // 4. Verify evaluate_slot_with_rotation sums ONLY the allowed rotation skills
        let mut old = HashMap::new();
        old.insert("CombinedDPS".into(), 5000.0);
        old.insert("TotalEHP".into(), 20000.0);
        let mut new = old.clone();
        new.insert("CombinedDPS".into(), 5500.0);
        let skills = vec![
            make_sk("Shield Wall", true, false, 5000.0),
            make_sk("Sunder", false, false, 3000.0), // excluded by user override
            make_sk("Infernal Cry", false, false, 1000.0), // included by user override
            make_sk("Flammability", false, false, 9999.0), // excluded by Hex tag
            make_sk("Custom Dash", false, false, 8888.0), // excluded by DodgeReplacement tag
        ];
        let eval = evaluate_slot_with_rotation(
            &CharacterInfo::default(),
            &ItemMeta::default(),
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Weapon 1".into(),
            "Old Mace".into(),
            None,
            &old,
            new,
            skills,
            Some(&ctx),
        );
        // Should sum Shield Wall (5000) + Infernal Cry (1000) = 6000 -> 6600 (+10%)
        assert!((eval.deltas.rotation_old_dps - 6000.0).abs() < 1e-6);
        assert!((eval.deltas.rotation_new_dps - 6600.0).abs() < 1e-6);
        assert!((eval.deltas.rotation_dps_pct - 10.0).abs() < 1e-6);
    }

    #[test]
    fn build_req_merges_item_meta_reqs_and_zero_to_positive_rotation_dps_returns_100_pct() {
        let mut old = HashMap::new();
        old.insert("CombinedDPS".into(), 0.0);
        old.insert("TotalEHP".into(), 5000.0);
        old.insert("Int".into(), 28.0);
        old.insert("ReqInt".into(), 121.0);
        let mut new = old.clone();
        new.insert("CombinedDPS".into(), 1500.0);
        new.insert("ReqInt".into(), 121.0);

        let meta = ItemMeta {
            req_int: 180,
            ..Default::default()
        };
        let skills = vec![SkillDelta {
            name: "Spark".into(),
            is_main: true,
            base_dps: 0.0,
            new_dps: 1500.0,
            base_speed: 2.0,
            new_speed: 2.0,
            ..Default::default()
        }];
        let eval = evaluate_slot(
            &CharacterInfo {
                level: 80,
                ..Default::default()
            },
            &meta,
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Body Armour".into(),
            "Old Robe".into(),
            None,
            &old,
            new,
            skills,
        );
        assert_eq!(eval.deltas.build_req_int, 180.0);
        assert!((eval.deltas.rotation_dps_pct - 100.0).abs() < 1e-6);
    }

    #[test]
    fn r07_sanitizes_inf_max_hits_and_uses_in_rotation_count_for_combo_headline() {
        let mut old = HashMap::new();
        old.insert("CombinedDPS".into(), 10_000.0);
        old.insert("TotalEHP".into(), 20_000.0);
        old.insert("FireMaximumHitTaken".into(), 1e15);
        old.insert("PhysicalMaximumHitTaken".into(), 6_000.0);
        let mut new = old.clone();
        new.insert("CombinedDPS".into(), 12_000.0);
        new.insert("FireMaximumHitTaken".into(), 1e15);
        let skills = vec![
            SkillDelta {
                name: "Main".into(),
                is_main: true,
                base_dps: 10_000.0,
                new_dps: 12_000.0,
                base_speed: 2.0,
                ..Default::default()
            },
            SkillDelta {
                name: "Blink".into(),
                is_main: false,
                base_dps: 100.0,
                new_dps: 100.0,
                base_speed: 1.0,
                ..Default::default()
            },
        ];
        let eval = evaluate_slot(
            &CharacterInfo::default(),
            &ItemMeta::default(),
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Ring 1".into(),
            "Old Ring".into(),
            None,
            &old,
            new,
            skills,
        );
        assert_eq!(
            eval.deltas.old_fire_max, 0.0,
            "INF_SENTINEL fire max hit must sanitize to 0.0"
        );
        assert_eq!(eval.deltas.new_fire_max, 0.0);
        assert!(
            eval.advice[0].contains("+20.0% DPS") && !eval.advice[0].contains("combo DPS"),
            "single in-rotation skill must not claim combo DPS: {:?}",
            eval.advice
        );
    }
}
