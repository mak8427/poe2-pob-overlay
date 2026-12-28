//! Weapon-set audit, live scaling priorities, defense diagnostics, auto-targets, and token helpers.

use super::live_combos::{dedup_names, join_short, pick_live_primary_skill};
use super::{
    BuildArchetype, BuildDetectionInput, EquippedSkillGroup, LiveSkill, OptimizationTip,
    ScalingPriority, StatSensitivity, WeaponSetAudit,
};
use poe2_core::text::contains_ascii_ci;
use std::collections::{HashMap, HashSet};

pub(super) fn build_live_weapon_set_audit(
    live: &[LiveSkill],
    input: &BuildDetectionInput,
    single_target_tips: &mut Vec<OptimizationTip>,
) -> Option<WeaponSetAudit> {
    let set1_skills: Vec<String> = dedup_names(
        live.iter()
            .filter(|s| s.weapon_set == 1 && !s.name.eq_ignore_ascii_case("thorns"))
            .map(|s| s.name.clone()),
    );
    let set2_skills: Vec<String> = dedup_names(
        live.iter()
            .filter(|s| s.weapon_set == 2 && !s.name.eq_ignore_ascii_case("thorns"))
            .map(|s| s.name.clone()),
    );
    let has_set2_wep = !input.weapon_set2_types.is_empty();
    let has_set2_skill = !set2_skills.is_empty()
        || input
            .skill_groups
            .iter()
            .any(|g| g.enabled && g.weapon_set == Some(2));
    let swap_configured = has_set2_wep || has_set2_skill;

    if swap_configured {
        let set1_wep = if input.weapon_set1_types.is_empty() {
            "Set 1".to_string()
        } else {
            input.weapon_set1_types.join(" + ")
        };
        let set2_wep = if input.weapon_set2_types.is_empty() {
            "Set 2".to_string()
        } else {
            input.weapon_set2_types.join(" + ")
        };
        let s1_role = if set1_skills.is_empty() {
            "main_clear".to_string()
        } else {
            join_short(&set1_skills, 2)
        };
        let s2_role = if set2_skills.is_empty() {
            "boss_swap".to_string()
        } else {
            join_short(&set2_skills, 2)
        };
        return Some(WeaponSetAudit {
            set1_role: s1_role,
            set2_role: s2_role,
            swap_mechanic: format!("Set 1 ({set1_wep}) ↔ Set 2 ({set2_wep}) active swap."),
            swap_configured: true,
            tip: None,
        });
    }

    // Only suggest configuring Weapon Set 2 in endgame (>= Lv 60) when the player has real
    // utility/boss swap candidates (Curses, Warcries, Banners, Marks, Charge Generators).
    if input.level >= 60 {
        let swap_candidates: Vec<String> = dedup_names(
            live.iter()
                .filter(|s| {
                    !s.is_main
                        && s.has_any_type(&[
                            "Hex",
                            "Mark",
                            "AppliesCurse",
                            "Warcry",
                            "Banner",
                            "GeneratesCharges",
                            "Offering",
                        ])
                })
                .map(|s| s.name.clone()),
        );
        if !swap_candidates.is_empty() {
            let msg = format!(
                "Bind {} to Weapon Set 2 and invest Weapon Set passives (Curse, Warcry, Duration, or AoE) for free boss DPS.",
                join_short(&swap_candidates, 3)
            );
            single_target_tips.push(OptimizationTip {
                kind: "weapon_swap".to_string(),
                severity: "medium".to_string(),
                title: "Unused Weapon Set 2 Specialization".to_string(),
                detail: msg.clone(),
            });
            return Some(WeaponSetAudit {
                set1_role: "main_dps".to_string(),
                set2_role: "boss_debuff_swap".to_string(),
                swap_mechanic: msg.clone(),
                swap_configured: false,
                tip: Some(msg),
            });
        }
    }

    None
}

fn sensitivity_to_affix_key(sens_key: &str, primary_skill: Option<&LiveSkill>) -> &'static str {
    match sens_key {
        "all_lvls" => {
            if let Some(s) = primary_skill {
                if s.has_any_type(&["CreatesMinion", "Minion"]) {
                    "minion_lvls"
                } else if s.has_type("Spell") {
                    "spell_lvls"
                } else if s.has_type("Melee") {
                    "melee_lvls"
                } else if s.has_type("Projectile") {
                    "proj_lvls"
                } else {
                    "all_lvls"
                }
            } else {
                "all_lvls"
            }
        }
        "phys_dmg" => "pdps",
        "ele_dmg" => "edps",
        "spell_dmg" => "spell_dmg",
        "minion_dmg" => "minion_dmg",
        "dot_dmg" => "ailment",
        "atk_spd" => "atk_spd",
        "cast_spd" => "cast_spd",
        "crit" => "crit",
        "crit_dmg" => "crit_dmg",
        "life" => "life",
        "es" => "es",
        "armour" => "armour",
        "evasion" => "evasion",
        "block" => "block",
        "armour_ele" => "armour_ele",
        "spirit" => "spirit",
        "ele_res" => "ele_res",
        "chaos_res" => "chaos_res",
        _ => "all_lvls",
    }
}

pub(super) fn derive_live_scaling_priorities(
    live: &[LiveSkill],
    sensitivities: &[StatSensitivity],
    _defense_layers: &[String],
    aoe_clear_tips: &mut Vec<OptimizationTip>,
    single_target_tips: &mut Vec<OptimizationTip>,
) -> (Vec<ScalingPriority>, Vec<ScalingPriority>) {
    let primary = pick_live_primary_skill(live);
    let mut clear_prios: Vec<ScalingPriority> = Vec::new();
    let mut boss_prios: Vec<ScalingPriority> = Vec::new();

    // 1. Single-Target priorities ranked directly by live PoB measured % DPS gain!
    let mut off_ranked: Vec<&StatSensitivity> =
        sensitivities.iter().filter(|s| s.dps_pct >= 0.8).collect();
    off_ranked.sort_by(|a, b| b.dps_pct.total_cmp(&a.dps_pct));

    for s in off_ranked.iter().take(4) {
        let key = sensitivity_to_affix_key(&s.key, primary);
        let reason = format!("{} adds {:+.1}% DPS (measured in PoB).", s.unit, s.dps_pct);
        if !boss_prios.iter().any(|p| p.key() == key) {
            boss_prios.push(ScalingPriority(key.to_string(), reason.clone()));
        }
        single_target_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: format!("Top DPS Scaler: {} ({:+.1}% DPS)", s.label, s.dps_pct),
            detail: reason,
        });
    }

    // Fallback when sensitivities weren't provided (e.g. liveSkills-only unit tests)
    if boss_prios.is_empty()
        && let Some(p) = primary
    {
        let lvl_key = sensitivity_to_affix_key("all_lvls", Some(p));
        boss_prios.push(ScalingPriority(
            lvl_key.to_string(),
            format!("Scales {} base skill damage", p.name),
        ));
        if p.has_type("Attack") {
            let dmg_key = if p.damage_shares.phys >= 0.45 {
                "pdps"
            } else {
                "edps"
            };
            boss_prios.push(ScalingPriority(
                dmg_key.to_string(),
                format!("Primary damage scaler for {}", p.name),
            ));
            boss_prios.push(ScalingPriority(
                "atk_spd".to_string(),
                format!("Faster {} attack rate", p.name),
            ));
        } else if p.has_type("Spell") {
            boss_prios.push(ScalingPriority(
                "spell_dmg".to_string(),
                format!("Scales {} spell hits", p.name),
            ));
            boss_prios.push(ScalingPriority(
                "cast_spd".to_string(),
                format!("Faster {} cast rate", p.name),
            ));
        } else if p.has_any_type(&["CreatesMinion", "Minion"]) {
            boss_prios.push(ScalingPriority(
                "minion_dmg".to_string(),
                "Multiplies minion output".to_string(),
            ));
            boss_prios.push(ScalingPriority(
                "spirit".to_string(),
                "Raises active minion count".to_string(),
            ));
        }
        for pr in &boss_prios {
            single_target_tips.push(OptimizationTip {
                kind: "scaling".to_string(),
                severity: "info".to_string(),
                title: format!("Boss Priority: {}", human_affix_label(pr.key())),
                detail: pr.reason().to_string(),
            });
        }
    }

    // 2. AoE / Clear priorities derived from live skill tags + measured speed/damage sensitivities
    let speed_sens = sensitivities
        .iter()
        .filter(|s| matches!(s.key.as_str(), "atk_spd" | "cast_spd") && s.dps_pct >= 0.8)
        .max_by(|a, b| a.dps_pct.total_cmp(&b.dps_pct));
    if let Some(sp) = speed_sens {
        let reason = format!(
            "{} adds {:+.1}% faster clear speed (measured in PoB).",
            sp.unit, sp.dps_pct
        );
        clear_prios.push(ScalingPriority(sp.key.clone(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: format!("Clear Cadence: {} ({:+.1}% DPS)", sp.label, sp.dps_pct),
            detail: reason,
        });
    }

    let has_area_or_herald = live.iter().any(|s| {
        s.has_any_type(&["Area", "Slam", "Wall", "Herald", "CreatesFissure", "Hazard"])
            && !s.has_any_type(&["Aura", "Hex", "Mark"])
    });
    let has_proj = primary.is_some_and(|p| p.has_type("Projectile"));
    let has_minion = primary.is_some_and(|p| p.has_any_type(&["CreatesMinion", "Minion"]));

    if has_area_or_herald {
        let reason = "Expands AoE coverage and overlap across packs.".to_string();
        clear_prios.push(ScalingPriority("aoe".to_string(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: "Clear Coverage: Area of Effect".to_string(),
            detail: reason,
        });
    }
    if has_proj {
        let reason = "Improves projectile screen reach, chain, and pack clear.".to_string();
        clear_prios.push(ScalingPriority("proj_spd".to_string(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: "Clear Reach: Projectile Speed / Chain".to_string(),
            detail: reason,
        });
    }
    if has_minion {
        let reason =
            "More Spirit unlocks extra summons and aura coverage while mapping.".to_string();
        clear_prios.push(ScalingPriority("spirit".to_string(), reason.clone()));
        aoe_clear_tips.push(OptimizationTip {
            kind: "scaling".to_string(),
            severity: "info".to_string(),
            title: "Clear Army: Spirit & Minion Speed".to_string(),
            detail: reason,
        });
    }

    let ms_reason = "Movement Speed on boots shortens pack-to-pack travel time.".to_string();
    clear_prios.push(ScalingPriority("ms".to_string(), ms_reason.clone()));
    aoe_clear_tips.push(OptimizationTip {
        kind: "scaling".to_string(),
        severity: "info".to_string(),
        title: "Clear Tempo: Movement Speed".to_string(),
        detail: ms_reason,
    });

    (clear_prios, boss_prios)
}

pub(super) fn collect_live_defense_diagnostics(
    input: &BuildDetectionInput,
    detected: &[String],
    sensitivities: &[StatSensitivity],
    tips: &mut Vec<OptimizationTip>,
) {
    let s = &input.base_stats;
    if !s.is_empty() {
        for (lbl, key, cap_key) in [
            ("Fire", "FireResist", "FireResistMax"),
            ("Cold", "ColdResist", "ColdResistMax"),
            ("Lightning", "LightningResist", "LightningResistMax"),
        ] {
            if let Some(&v) = s.get(key) {
                let cap = s.get(cap_key).copied().filter(|&c| c > 0.0).unwrap_or(75.0);
                if v < cap {
                    tips.push(OptimizationTip {
                        kind: "defense".to_string(),
                        severity: "high".to_string(),
                        title: format!("{lbl} Resistance uncapped ({v:.0}%/{cap:.0}%)"),
                        detail: "Cap elemental resists first for the largest survival jump."
                            .to_string(),
                    });
                }
            }
        }
        let is_ci = detected.iter().any(|d| d == "ci");
        if !is_ci
            && let Some(&ch) = s.get("ChaosResist")
            && ch < 0.0
            && input.level >= 65
        {
            tips.push(OptimizationTip {
                kind: "defense".to_string(),
                severity: "medium".to_string(),
                title: format!("Negative Chaos Resistance ({ch:.0}%)"),
                detail: "Ritual and Delirium spike Chaos damage hard. Aim for 35%+ Chaos Res."
                    .to_string(),
            });
        }
        if let Some(&unres) = s.get("SpiritUnreserved") {
            if unres < 0.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "high".to_string(),
                    title: format!("Spirit overflow ({unres:.0})"),
                    detail: "A persistent buff, Herald, or trigger is turned off. Add Spirit on Body Armour, Amulet, or Sceptre.".to_string(),
                });
            } else if unres >= 30.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!("{unres:.0} unreserved Spirit unused"),
                    detail: "Slot an extra persistent buff, Herald, or support reservation."
                        .to_string(),
                });
            }
        }
    }

    // Surface top live defensive scalers directly from PoB's statSensitivities!
    let mut def_ranked: Vec<&StatSensitivity> = sensitivities
        .iter()
        .filter(|p| p.ehp_pct >= 1.0 || p.max_hit_pct >= 2.0)
        .collect();
    def_ranked.sort_by(|a, b| {
        let sa = a.ehp_pct.max(0.0) + a.max_hit_pct.max(0.0) * 0.65;
        let sb = b.ehp_pct.max(0.0) + b.max_hit_pct.max(0.0) * 0.65;
        sb.total_cmp(&sa)
    });
    for p in def_ranked.into_iter().take(3) {
        let metric = if p.max_hit_pct >= 1.0 && p.ehp_pct >= 1.0 {
            format!("{:+.1}% EHP, {:+.1}% Max Hit", p.ehp_pct, p.max_hit_pct)
        } else if p.max_hit_pct >= 1.0 {
            format!("{:+.1}% Max Hit", p.max_hit_pct)
        } else {
            format!("{:+.1}% EHP", p.ehp_pct)
        };
        tips.push(OptimizationTip {
            kind: "defense".to_string(),
            severity: "info".to_string(),
            title: format!("Top Defense Scaler: {} ({metric})", p.label),
            detail: format!("{} measured directly on your active PoB 2 build.", p.unit),
        });
    }
}

/// Derives slot-specific canonical target affixes (matching `crate::guide`'s exact affix matcher)
/// directly from PoB 2's live `statSensitivities`, serving as a zero-guide fallback whenever
/// no guide is linked or a guide leaves a slot empty.
pub(crate) fn auto_target_affixes_from_sensitivities(
    norm_slot: &str,
    sensitivities: &[StatSensitivity],
    base_stats: &HashMap<String, f64>,
    live_skills: &[LiveSkill],
) -> Vec<String> {
    if sensitivities.is_empty() {
        return Vec::new();
    }

    let mut targets: Vec<String> = Vec::with_capacity(4);
    let mut push_unique = |label: &str| {
        if targets.len() < 4 && !targets.iter().any(|t| t == label) {
            targets.push(label.to_string());
        }
    };

    let sens_map: HashMap<&str, &StatSensitivity> =
        sensitivities.iter().map(|s| (s.key.as_str(), s)).collect();
    let dps_of = |k: &str| sens_map.get(k).map(|s| s.dps_pct).unwrap_or(0.0);
    let ehp_of = |k: &str| {
        sens_map
            .get(k)
            .map(|s| s.ehp_pct + s.max_hit_pct * 0.65)
            .unwrap_or(0.0)
    };

    let any_ele_uncapped = ["FireResist", "ColdResist", "LightningResist"]
        .iter()
        .zip(["FireResistMax", "ColdResistMax", "LightningResistMax"])
        .any(|(rk, ck)| {
            base_stats.get(*rk).is_some_and(|&v| {
                v < base_stats
                    .get(ck)
                    .copied()
                    .filter(|&c| c > 0.0)
                    .unwrap_or(75.0)
            })
        });

    let mut off_ranked: Vec<(&str, f64)> = [
        ("+Skill Levels", dps_of("all_lvls")),
        ("Physical Damage", dps_of("phys_dmg")),
        ("Elemental Damage", dps_of("ele_dmg")),
        ("Spell Damage", dps_of("spell_dmg")),
        ("Minion Damage", dps_of("minion_dmg")),
        ("Attack Speed", dps_of("atk_spd")),
        ("Cast Speed", dps_of("cast_spd")),
        ("Critical Chance", dps_of("crit")),
        ("Critical Damage", dps_of("crit_dmg")),
        ("Damage over Time", dps_of("dot_dmg")),
    ]
    .into_iter()
    .filter(|(_, v)| *v >= 0.8)
    .collect();
    off_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut def_ranked: Vec<(&str, f64)> = [
        (
            "Elemental Resistances",
            ehp_of("ele_res") + if any_ele_uncapped { 5.0 } else { 0.0 },
        ),
        ("Maximum Life", ehp_of("life")),
        ("Energy Shield", ehp_of("es")),
        ("Block Chance", ehp_of("block")),
        ("Armour", ehp_of("armour")),
        ("Armour applies to Ele", ehp_of("armour_ele")),
        ("Evasion", ehp_of("evasion")),
        ("Chaos Resistance", ehp_of("chaos_res")),
    ]
    .into_iter()
    .filter(|(_, v)| *v >= 1.0)
    .collect();
    def_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let uses_shield_wall = live_skills
        .iter()
        .any(|s| s.has_type("Wall") && s.has_type("ShieldSkill"));

    match norm_slot {
        "Weapon 1" => {
            for (lbl, _) in &off_ranked {
                push_unique(lbl);
            }
            if dps_of("minion_dmg") >= 1.0 {
                push_unique("Spirit");
            }
        }
        "Weapon 2" => {
            if uses_shield_wall {
                push_unique("Armour");
                push_unique("Block Chance");
            }
            if ehp_of("block") >= 1.0 {
                push_unique("Block Chance");
            }
            if dps_of("spell_dmg") >= 1.0 || dps_of("cast_spd") >= 1.0 {
                for (lbl, _) in off_ranked.iter().take(2) {
                    push_unique(lbl);
                }
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Boots" => {
            push_unique("Movement Speed");
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Body Armour" | "Helmet" | "Belt" => {
            if norm_slot == "Body Armour"
                && base_stats
                    .get("SpiritUnreserved")
                    .is_some_and(|&u| u < 30.0)
            {
                push_unique("Spirit");
            }
            if norm_slot == "Helmet" && dps_of("minion_dmg") >= 1.0 {
                push_unique("+Skill Levels");
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Gloves" => {
            for (lbl, _) in off_ranked
                .iter()
                .filter(|(l, _)| {
                    matches!(
                        *l,
                        "+Skill Levels"
                            | "Attack Speed"
                            | "Physical Damage"
                            | "Elemental Damage"
                            | "Critical Damage"
                    )
                })
                .take(2)
            {
                push_unique(lbl);
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        "Amulet" => {
            if dps_of("all_lvls") >= 1.0 {
                push_unique("+Skill Levels");
            }
            if base_stats
                .get("SpiritUnreserved")
                .is_some_and(|&u| u < 30.0)
                || dps_of("minion_dmg") >= 1.0
            {
                push_unique("Spirit");
            }
            for (lbl, _) in def_ranked.iter().take(2) {
                push_unique(lbl);
            }
            for (lbl, _) in &off_ranked {
                push_unique(lbl);
            }
        }
        "Ring" => {
            if any_ele_uncapped {
                push_unique("Elemental Resistances");
            }
            for (lbl, _) in off_ranked
                .iter()
                .filter(|(l, _)| {
                    matches!(
                        *l,
                        "Physical Damage" | "Elemental Damage" | "Cast Speed" | "Attack Speed"
                    )
                })
                .take(1)
            {
                push_unique(lbl);
            }
            for (lbl, _) in &def_ranked {
                push_unique(lbl);
            }
        }
        _ => {
            for (lbl, _) in off_ranked.iter().take(2) {
                push_unique(lbl);
            }
            for (lbl, _) in def_ranked.iter().take(2) {
                push_unique(lbl);
            }
        }
    }

    targets
}

// =============================================================================
// Skill, Weapon, Defense & Token Helpers
// =============================================================================

pub(super) fn weapon_token_matches(
    wanted_low: &str,
    weapon_types_all: &[&str],
    uniques: &HashSet<String>,
) -> bool {
    if wanted_low.is_empty() {
        return false;
    }
    // 1. Exact case-insensitive weapon type match ("crossbow" never matches "bow", "quarterstaff" never matches "staff")
    if weapon_types_all
        .iter()
        .any(|ew| ew.eq_ignore_ascii_case(wanted_low))
    {
        return true;
    }
    // 2. Buckler subtype / base-tag match (PoB 2 reports Bucklers as type="Shield" + baseName="... Buckler")
    if wanted_low == "buckler"
        && weapon_types_all
            .iter()
            .any(|ew| contains_ascii_ci(ew, "buckler"))
    {
        return true;
    }
    // 3. Unique item names listed in weapon_sets (e.g. "Greentusk")
    let norm = normalize_gem_token(wanted_low);
    norm_token_present_in_set(&norm, uniques)
}

pub(super) fn is_trigger_or_meta_token(norm: &str) -> bool {
    matches!(
        norm,
        "cast on critical"
            | "cast on freeze"
            | "cast on shock"
            | "cast on ignite"
            | "cast on minion death"
            | "cast on elemental ailment"
            | "cast on dodge"
            | "elemental invocation"
            | "reaper's invocation"
            | "barrier invocation"
            | "blasphemy"
    )
}

pub(super) fn collect_token_socket_groups(
    groups: &[EquippedSkillGroup],
) -> HashMap<String, Vec<i64>> {
    let mut map: HashMap<String, Vec<i64>> = HashMap::new();
    for g in groups {
        if !g.enabled || g.socket_group_index <= 0 {
            continue;
        }
        let idx = g.socket_group_index;
        if !g.active_skill.trim().is_empty() {
            let norm = normalize_gem_token(&g.active_skill);
            if !norm.is_empty() {
                let entry = map.entry(norm).or_default();
                if !entry.contains(&idx) {
                    entry.push(idx);
                }
            }
        }
        for s in &g.supports {
            if !s.trim().is_empty() {
                let norm = normalize_gem_token(s);
                if !norm.is_empty() {
                    let entry = map.entry(norm).or_default();
                    if !entry.contains(&idx) {
                        entry.push(idx);
                    }
                }
            }
        }
    }
    map
}

pub(super) fn collect_enabled_skills(groups: &[EquippedSkillGroup]) -> HashSet<String> {
    let mut set = HashSet::new();
    for g in groups {
        if g.enabled && !g.active_skill.trim().is_empty() {
            set.insert(normalize_gem_token(&g.active_skill));
        }
    }
    set
}

pub(super) fn collect_main_skills(groups: &[EquippedSkillGroup]) -> HashSet<String> {
    let mut set = HashSet::new();
    for g in groups {
        if g.enabled && g.is_main && !g.active_skill.trim().is_empty() {
            set.insert(normalize_gem_token(&g.active_skill));
        }
    }
    set
}

pub(super) fn collect_enabled_supports(groups: &[EquippedSkillGroup]) -> HashSet<String> {
    let mut set = HashSet::new();
    for g in groups {
        if !g.enabled {
            continue;
        }
        for s in &g.supports {
            if !s.trim().is_empty() {
                set.insert(normalize_gem_token(s));
            }
        }
    }
    set
}

pub(super) fn normalize_set(items: &[String]) -> HashSet<String> {
    items
        .iter()
        .map(|s| normalize_gem_token(s))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Normalizes gem/unique/keystone names for robust matching:
/// - lowercases, strips trailing `" support"` and PoE 2 Roman tier suffixes (`" i"`, `" ii"`, `" iii"`, `" iv"`),
/// - strips dynamic PoB placeholders like `": {0}"` (e.g., `"Spectre: {0}"` / `"Summon Spectre"` -> `"spectre"`,
///   `"Companion: {0}"` / `"Tamed Companion"` -> `"companion"`).
pub(super) fn normalize_gem_token(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some((prefix, _)) = s.split_once(": {0}") {
        s = prefix.trim().to_string();
    } else if let Some((prefix, _)) = s.split_once(':') {
        let p = prefix.trim();
        if matches!(
            p,
            "spectre" | "summon spectre" | "companion" | "tamed companion"
        ) {
            s = p.to_string();
        }
    }
    for suf in [" support", " iv", " iii", " ii", " i"] {
        if let Some(stripped) = s.strip_suffix(suf) {
            s = stripped.trim().to_string();
        }
    }
    if s == "summon spectre" {
        s = "spectre".to_string();
    } else if s == "tamed companion" {
        s = "companion".to_string();
    }
    s
}

#[inline]
pub(super) fn norm_token_present_in_set(norm: &str, set: &HashSet<String>) -> bool {
    if norm.is_empty() || set.is_empty() {
        return false;
    }
    if set.contains(norm) {
        return true;
    }
    // Prefix match for dynamic Spectre/Companion names (e.g. "spectre: vaal guard" matches "spectre")
    if norm == "spectre" || norm == "companion" {
        return set.iter().any(|x| {
            x.strip_prefix(norm).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(':') || rest.starts_with(' ')
            })
        });
    }
    false
}

pub(super) fn token_present_in_set(raw: &str, set: &HashSet<String>) -> bool {
    if set.is_empty() {
        return false;
    }
    let norm = normalize_gem_token(raw);
    norm_token_present_in_set(&norm, set)
}

pub(super) fn infer_defense_layers(
    stats: &HashMap<String, f64>,
    keystones: &HashSet<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let life = stat_f(stats, "Life");
    let es = stat_f(stats, "EnergyShield");
    let armour = stat_f(stats, "Armour");
    let evasion = stat_f(stats, "Evasion");
    let block = stat_f(stats, "EffectiveBlockChance").max(stat_f(stats, "BlockChance"));
    let mana = stat_f(stats, "Mana");
    let ci = stat_f(stats, "ChaosInoculation") > 0.5
        || keystones.contains("chaos inoculation")
        || (es >= 500.0 && life > 0.0 && life <= 5.0);
    let mom =
        keystones.contains("mind over matter") || (mana >= 1200.0 && mana >= life.max(es) * 0.9);

    if ci {
        out.push("ci".to_string());
        out.push("es".to_string());
    } else {
        if life >= 300.0 || (life > 0.0 && es < life * 2.0) {
            out.push("life".to_string());
        }
        if es >= 350.0 && (life <= 0.0 || es >= life * 0.30) {
            out.push("es".to_string());
        }
    }
    if mom {
        out.push("mom".to_string());
    }
    if armour >= 400.0 && armour >= evasion * 0.5 {
        out.push("armour".to_string());
    }
    if evasion >= 400.0 && evasion >= armour * 0.5 {
        out.push("evasion".to_string());
    }
    if block >= 20.0 {
        out.push("block".to_string());
    }
    out
}

pub(super) fn collect_defense_diagnostics(
    arch: &BuildArchetype,
    input: &BuildDetectionInput,
    detected: &[String],
    tips: &mut Vec<OptimizationTip>,
) {
    let s = &input.base_stats;
    if !s.is_empty() {
        for (lbl, key, cap_key) in [
            ("Fire", "FireResist", "FireResistMax"),
            ("Cold", "ColdResist", "ColdResistMax"),
            ("Lightning", "LightningResist", "LightningResistMax"),
        ] {
            if let Some(&v) = s.get(key) {
                let cap = s.get(cap_key).copied().filter(|&c| c > 0.0).unwrap_or(75.0);
                if v < cap {
                    tips.push(OptimizationTip {
                        kind: "defense".to_string(),
                        severity: "high".to_string(),
                        title: format!("{lbl} Resistance uncapped ({v:.0}%/{cap:.0}%)"),
                        detail: "Cap elemental resists before scaling extra DPS.".to_string(),
                    });
                }
            }
        }
        let is_ci = detected.iter().any(|d| d == "ci");
        if !is_ci
            && let Some(&ch) = s.get("ChaosResist")
            && ch < 0.0
            && input.level >= 65
        {
            tips.push(OptimizationTip {
                kind: "defense".to_string(),
                severity: "medium".to_string(),
                title: format!("Negative Chaos Resistance ({ch:.0}%)"),
                detail: "T12+ Ritual and Delirium spike Chaos damage hard. Aim for 35%+ Chaos Res."
                    .to_string(),
            });
        }
        if let Some(&unres) = s.get("SpiritUnreserved") {
            if unres < 0.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "high".to_string(),
                    title: format!("Spirit overflow ({unres:.0})"),
                    detail: "A persistent buff, Herald, or trigger is turned off. Add Spirit on Body Armour, Amulet, or Sceptre.".to_string(),
                });
            } else if unres >= 40.0 {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!("{unres:.0} unreserved Spirit unused"),
                    detail: "Slot a defensive buff (Wind Dancer, Ghost Dance, Scavenged Plating, Grim Feast) or Herald.".to_string(),
                });
            }
        }
    }

    // Archetype defense-layer alignment hint
    for expected in &arch.defense_layer {
        if !detected.is_empty() && !detected.iter().any(|d| d == expected) {
            let msg = match expected.as_str() {
                "block" => Some(
                    "Archetype relies on Block (Tower Shield or Buckler) for multi-hit survival.",
                ),
                "ci" => Some("Endgame version transitions to Chaos Inoculation (CI) + high ES."),
                "mom" => {
                    Some("Pair Mind Over Matter with high Mana Regen to scale both DPS and EHP.")
                }
                "armour" => {
                    Some("Stack Armour + '% of Armour applies to Elemental' to survive boss slams.")
                }
                "evasion" => {
                    Some("Pair Evasion with Wind Dancer or Ghost Dance for deflection mitigation.")
                }
                _ => None,
            };
            if let Some(detail) = msg {
                tips.push(OptimizationTip {
                    kind: "defense".to_string(),
                    severity: "info".to_string(),
                    title: format!(
                        "Defense layer opportunity: {}",
                        expected.to_ascii_uppercase()
                    ),
                    detail: detail.to_string(),
                });
            }
        }
    }
}

/// Replaces raw ASCII arrows from embedded atlas JSON with crisp middot separators for display.
pub(super) fn clean_display_arrows(s: &str) -> String {
    let sep = concat!("-", ">");
    if !s.contains(sep) {
        return s.to_string();
    }
    let spaced = concat!(" -", "> ");
    s.replace(spaced, " · ").replace(sep, " · ")
}

fn stat_f(m: &HashMap<String, f64>, k: &str) -> f64 {
    m.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

pub fn human_affix_label(key: &str) -> &'static str {
    match key {
        "pdps" => "Physical DPS",
        "edps" => "Elemental DPS",
        "phys_dmg" => "Physical Damage",
        "ele_dmg" => "Elemental Damage",
        "dot_dmg" => "Damage over Time",
        "melee_lvls" => "+Melee Skill Levels",
        "spell_lvls" => "+Spell Skill Levels",
        "proj_lvls" => "+Projectile Skill Levels",
        "minion_lvls" => "+Minion Skill Levels",
        "all_lvls" => "+All Skill Levels",
        "atk_spd" => "Attack Speed",
        "cast_spd" => "Cast Speed",
        "crit" => "Critical Hit Chance",
        "crit_dmg" => "Critical Damage Bonus",
        "spell_dmg" => "Spell / Elemental Damage",
        "extra_dmg" => "Gain % as Extra Damage",
        "flat_atk" => "Flat Attack Damage",
        "accuracy" => "Accuracy Rating",
        "aoe" => "Area of Effect",
        "proj_spd" => "Projectile Speed / Chain",
        "ms" => "Movement Speed",
        "spirit" => "Spirit",
        "life" => "Maximum Life",
        "es" => "Energy Shield",
        "armour" => "Armour",
        "armour_ele" => "Armour applies to Elemental",
        "evasion" => "Evasion",
        "block" => "Block Chance",
        "ele_res" => "Elemental Resistances",
        "chaos_res" => "Chaos Resistance",
        "mana" => "Maximum Mana",
        "mana_reg" => "Mana Regeneration",
        "life_reg" => "Life Regeneration",
        "leech" => "Life/Mana Leech",
        "str" => "Strength",
        "dex" => "Dexterity",
        "int" => "Intelligence",
        "attrs" => "All Attributes",
        "rarity" => "Item Rarity",
        "light_rad" => "Light Radius (Presence)",
        "thorns" => "Thorns Damage",
        "minion_dmg" => "Minion / Presence Damage",
        "trap" => "Trap Speed / Damage",
        "ailment" => "Ailment / DoT Magnitude",
        "cdr" => "Cooldown Recovery",
        "charm_slot" => "+Charm Slot",
        "stun_brk" => "Stun / Armour Break",
        "dur" => "Skill Effect Duration",
        "sockets" => "Rune Sockets",
        _ => "Scaling Stat",
    }
}
