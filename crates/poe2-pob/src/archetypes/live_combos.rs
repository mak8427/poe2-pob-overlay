//! Zero-AI live mechanic combo discovery (dispatcher + Rules 1–6).

use super::live_combos_ext::{
    check_rule_banners, check_rule_coating_parry_corpse, check_rule_combo_stacking,
    check_rule_curses_and_marks, check_rule_glory_and_rage, check_rule_ground_effects,
    check_rule_infusions, check_rule_offerings_and_minions, check_rule_readied_stance,
};
use super::{
    BuildDetectionInput, ComboState, ComboStatus, DamageShares, LiveSkill, OptimizationTip,
};
use poe2_core::text::contains_ascii_ci;
use std::collections::HashSet;

pub(super) struct LiveComboSink<'a> {
    pub(super) combos: &'a mut Vec<ComboStatus>,
    aoe_clear_tips: &'a mut Vec<OptimizationTip>,
    single_target_tips: &'a mut Vec<OptimizationTip>,
    defense_sustain_tips: &'a mut Vec<OptimizationTip>,
}

impl LiveComboSink<'_> {
    pub(super) fn push_gap(&mut self, role: &str, severity: &str, title: String, detail: String) {
        let tip = OptimizationTip {
            kind: "combo_gap".to_string(),
            severity: severity.to_string(),
            title,
            detail,
        };
        match role {
            "clear" => self.aoe_clear_tips.push(tip),
            "defense" => self.defense_sustain_tips.push(tip),
            _ => self.single_target_tips.push(tip),
        }
    }
}

pub(super) fn pick_live_primary_skill(live: &[LiveSkill]) -> Option<&LiveSkill> {
    if let Some(m) = live.iter().find(|s| s.is_main && !s.name.trim().is_empty()) {
        return Some(m);
    }
    live.iter()
        .filter(|s| {
            !s.name.trim().is_empty()
                && !s.name.eq_ignore_ascii_case("thorns")
                && !s.is_travel_or_utility()
        })
        .max_by(|a, b| (a.dps + a.dot_dps).total_cmp(&(b.dps + b.dot_dps)))
        .or_else(|| {
            live.iter()
                .find(|s| !s.name.trim().is_empty() && !s.name.eq_ignore_ascii_case("thorns"))
        })
}

pub(super) fn dedup_names(iter: impl Iterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for s in iter {
        let t = s.trim();
        if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
            out.push(t.to_string());
        }
    }
    out
}

pub(super) fn join_short(names: &[String], max_items: usize) -> String {
    if names.len() <= max_items {
        names.join(" / ")
    } else {
        format!(
            "{} +{} more",
            names[..max_items].join(" / "),
            names.len() - max_items
        )
    }
}

fn main_build_damage_shares(live: &[LiveSkill]) -> DamageShares {
    // Prefer FullDPS skills if marked, else main skill, else highest-DPS non-utility skill
    let full_skills: Vec<&LiveSkill> = live
        .iter()
        .filter(|s| s.include_in_full_dps && s.damage_shares.total() > 0.0)
        .collect();
    if !full_skills.is_empty() {
        let mut p = 0.0;
        let mut f = 0.0;
        let mut c = 0.0;
        let mut l = 0.0;
        let mut ch = 0.0;
        let mut w_sum = 0.0;
        for s in full_skills {
            let w = (s.dps + s.dot_dps).max(1.0) * s.full_dps_count.max(1.0);
            p += s.damage_shares.phys * w;
            f += s.damage_shares.fire * w;
            c += s.damage_shares.cold * w;
            l += s.damage_shares.lightning * w;
            ch += s.damage_shares.chaos * w;
            w_sum += w;
        }
        if w_sum > 0.0 {
            return DamageShares {
                phys: p / w_sum,
                fire: f / w_sum,
                cold: c / w_sum,
                lightning: l / w_sum,
                chaos: ch / w_sum,
            };
        }
    }
    if let Some(m) = pick_live_primary_skill(live)
        && m.damage_shares.total() > 0.0
    {
        return m.damage_shares.clone();
    }
    DamageShares::default()
}

pub(super) fn discover_live_combos(
    live: &[LiveSkill],
    input: &BuildDetectionInput,
    keystones: &HashSet<String>,
    combos: &mut Vec<ComboStatus>,
    aoe_clear_tips: &mut Vec<OptimizationTip>,
    single_target_tips: &mut Vec<OptimizationTip>,
    defense_sustain_tips: &mut Vec<OptimizationTip>,
) {
    if live.is_empty() {
        return;
    }

    let real_skills: Vec<&LiveSkill> = live
        .iter()
        .filter(|s| !s.name.trim().is_empty() && !s.name.eq_ignore_ascii_case("thorns"))
        .collect();
    if real_skills.is_empty() {
        return;
    }

    let primary_skill = pick_live_primary_skill(live);
    let main_shares = main_build_damage_shares(live);
    let mut sink = LiveComboSink {
        combos,
        aoe_clear_tips,
        single_target_tips,
        defense_sustain_tips,
    };

    // -------------------------------------------------------------------------
    // Rule 1: Wall / Fissure / Ice Crystal / Hazard / Gas Cloud -> Detonator / Slam / Warcry
    // -------------------------------------------------------------------------
    let wall_or_crystal: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["Wall", "IceCrystal", "IceFragment"]))
        .collect();
    if !wall_or_crystal.is_empty() {
        let setup_names = dedup_names(wall_or_crystal.iter().map(|s| s.name.clone()));
        let wall_set: HashSet<String> =
            setup_names.iter().map(|s| s.to_ascii_lowercase()).collect();

        let warcry_shatterers = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    s.has_type("Warcry") && !wall_set.contains(&s.name.to_ascii_lowercase())
                })
                .map(|s| s.name.clone()),
        );
        let slam_or_det_shatterers = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !wall_set.contains(&s.name.to_ascii_lowercase())
                        && (s.has_any_type(&["Detonator", "Slam"])
                            || (s.has_type("ShieldSkill")
                                && s.has_any_type(&["Travel", "Movement"]))
                            || (wall_or_crystal.iter().any(|w| w.has_type("IceCrystal"))
                                && s.has_type("Spell")
                                && s.has_type("Area")))
                })
                .map(|s| s.name.clone()),
        );

        if !warcry_shatterers.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!(
                    "{} · {}",
                    join_short(&setup_names, 2),
                    join_short(&warcry_shatterers, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: setup_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: warcry_shatterers.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} shatters {} segments for overlapping AoE boss bursts.",
                    join_short(&warcry_shatterers, 2),
                    join_short(&setup_names, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "aoe".into(), "armour".into()],
            });
        }
        if !slam_or_det_shatterers.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!(
                    "{} · {}",
                    join_short(&setup_names, 2),
                    join_short(&slam_or_det_shatterers, 2)
                ),
                role: "clear".to_string(),
                state: ComboState::Active,
                matched_setup: setup_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: slam_or_det_shatterers.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} detonates {} segments on contact for instant AoE clear.",
                    join_short(&slam_or_det_shatterers, 2),
                    join_short(&setup_names, 2)
                ),
                scaling_keys: vec!["aoe".into(), "atk_spd".into(), "ms".into()],
            });
        }
        if warcry_shatterers.is_empty() && slam_or_det_shatterers.is_empty() {
            let mech = format!(
                "{} creates destructible segments. Pair with a Warcry, Slam, or Detonator skill to shatter them on demand.",
                join_short(&setup_names, 2)
            );
            sink.combos.push(ComboStatus {
                name: format!("{} · Shatter Payoff", join_short(&setup_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: setup_names,
                missing_setup: Vec::new(),
                matched_payoff: Vec::new(),
                missing_payoff: vec!["Warcry / Slam / Detonator".to_string()],
                mechanics: mech.clone(),
                scaling_keys: vec!["aoe".into(), "all_lvls".into()],
            });
            sink.push_gap(
                "boss",
                "high",
                "Wall / Ice Crystal has no shatter skill".to_string(),
                mech,
            );
        }
    }

    let fissures_or_hazards: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_any_type(&[
                "CreatesFissure",
                "Hazard",
                "CreatesBuriedBlades",
                "CreatesGasCloud",
            ])
        })
        .collect();
    if !fissures_or_hazards.is_empty() {
        let setup_names = dedup_names(fissures_or_hazards.iter().map(|s| s.name.clone()));
        let haz_set: HashSet<String> = setup_names.iter().map(|s| s.to_ascii_lowercase()).collect();
        let has_gas = fissures_or_hazards
            .iter()
            .any(|s| s.has_type("CreatesGasCloud"));
        let detonators = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !haz_set.contains(&s.name.to_ascii_lowercase())
                        && (s.has_any_type(&["Detonator", "Slam", "Warcry"])
                            || (has_gas && (s.has_type("Fire") || s.ignite_chance > 0.0)))
                })
                .map(|s| s.name.clone()),
        );
        if !detonators.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!("Hazard / Fissure · {}", join_short(&detonators, 2)),
                role: "clear".to_string(),
                state: ComboState::Active,
                matched_setup: setup_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: detonators.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} triggers or detonates {} for chained area bursts.",
                    join_short(&detonators, 2),
                    join_short(&setup_names, 2)
                ),
                scaling_keys: vec!["aoe".into(), "all_lvls".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 2: Warcry / Empower / ModifiesNextSkill -> Slam / Attack / Spell
    // -------------------------------------------------------------------------
    let warcries: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("Warcry"))
        .collect();
    if !warcries.is_empty() {
        let wc_names = dedup_names(warcries.iter().map(|s| s.name.clone()));
        let slams_or_atks = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !s.has_type("Warcry")
                        && !s.is_travel_or_utility()
                        && (s.has_type("Slam") || s.has_type("Attack"))
                })
                .map(|s| s.name.clone()),
        );
        if !slams_or_atks.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!(
                    "Warcry Empower: {} · {}",
                    join_short(&wc_names, 2),
                    join_short(&slams_or_atks, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: wc_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: slams_or_atks.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} empowers {} hits with amplified damage and warcry bonuses.",
                    join_short(&wc_names, 2),
                    join_short(&slams_or_atks, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "phys_dmg".into(), "cdr".into()],
            });
        }
    }

    let non_wc_empowers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            !s.has_type("Warcry") && s.has_any_type(&["EmpowersOtherSkill", "ModifiesNextSkill"])
        })
        .collect();
    if !non_wc_empowers.is_empty() {
        let emp_names = dedup_names(non_wc_empowers.iter().map(|s| s.name.clone()));
        let emp_set: HashSet<String> = emp_names.iter().map(|s| s.to_ascii_lowercase()).collect();
        let targets = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !emp_set.contains(&s.name.to_ascii_lowercase())
                        && !s.is_travel_or_utility()
                        && s.has_any_type(&["Attack", "Spell", "Projectile", "Slam"])
                })
                .map(|s| s.name.clone()),
        );
        if !targets.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!(
                    "Empower: {} · {}",
                    join_short(&emp_names, 2),
                    join_short(&targets, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: emp_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: targets.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} empowers the next cast or attack of {} for burst windows.",
                    join_short(&emp_names, 2),
                    join_short(&targets, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "cdr".into()],
            });
        }
    }

    // -------------------------------------------------------------------------
    // Rule 3: Armour Break Producer -> Armour Break Consumer
    // -------------------------------------------------------------------------
    let has_anvils_weight = keystones
        .iter()
        .any(|k| k.contains("anvil's weight") || k.contains("anvils weight"));
    let ab_producers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.armour_break > 0.0
                || s.has_type("NonDamageArmourBreak")
                || s.has_support_ci("splinter")
                || s.has_support_ci("corrosion")
                || s.has_support_ci("demolisher")
                || s.has_support_ci("armour break")
                || (has_anvils_weight
                    && s.has_any_type(&["Attack", "Spell"])
                    && !s.is_travel_or_utility())
        })
        .collect();
    let ab_consumers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_type("ConsumesFullyBrokenArmour")
                || s.has_support_ci("exploit weakness")
                || s.has_support_ci("armour explosion")
                || s.has_support_ci("break endurance")
        })
        .collect();

    if !ab_consumers.is_empty() {
        let cons_names = dedup_names(ab_consumers.iter().map(|s| s.name.clone()));
        let prod_names = dedup_names(ab_producers.iter().map(|s| s.name.clone()));
        if !prod_names.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!("Armour Break · {}", join_short(&cons_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: prod_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: cons_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} breaks enemy armour for {} to consume for heavy burst damage.",
                    join_short(&prod_names, 2),
                    join_short(&cons_names, 2)
                ),
                scaling_keys: vec!["stun_brk".into(), "phys_dmg".into(), "all_lvls".into()],
            });
        } else {
            let mech = format!(
                "{} consumes Fully Broken Armour, but nothing breaks Armour yet. Add Armour Breaker, Splinter or Corrosion support, or Anvil's Weight.",
                join_short(&cons_names, 2)
            );
            sink.combos.push(ComboStatus {
                name: format!("Armour Break · {}", join_short(&cons_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Armour Break skill or support".to_string()],
                matched_payoff: cons_names,
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["stun_brk".into(), "phys_dmg".into()],
            });
            sink.push_gap(
                "boss",
                "high",
                "Armour Break consumer missing a break source".to_string(),
                mech,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 4: Charge Generator -> Charge Spender (flags RequiresCharges gap!)
    // -------------------------------------------------------------------------
    let charge_gens: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_type("GeneratesCharges")
                || s.has_support_ci("break endurance")
                || s.has_support_ci("profusion")
                || s.has_support_ci("perpetual charge")
                || s.has_support_ci("power charge on")
        })
        .collect();
    let charge_spenders: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_any_type(&[
                "RequiresCharges",
                "ConsumesCharges",
                "SkillConsumesPowerChargesOnUse",
                "SkillConsumesFrenzyChargesOnUse",
                "SkillConsumesEnduranceChargesOnUse",
            ]) || s.has_support_ci("ferocity")
                || s.has_support_ci("potential")
                || s.has_support_ci("charge infusion")
        })
        .collect();
    let has_charge_keystone = keystones
        .iter()
        .any(|k| k.contains("resonance") || k.contains("redblade"));

    if !charge_spenders.is_empty() {
        let gen_names = dedup_names(charge_gens.iter().map(|s| s.name.clone()));
        let spend_names = dedup_names(charge_spenders.iter().map(|s| s.name.clone()));
        let requires_hard = charge_spenders
            .iter()
            .any(|s| s.has_type("RequiresCharges"));

        if !gen_names.is_empty() || has_charge_keystone {
            let setup_list = if !gen_names.is_empty() {
                gen_names.clone()
            } else {
                vec!["Passive/Keystone Charge Gen".to_string()]
            };
            sink.combos.push(ComboStatus {
                name: format!(
                    "Charge Loop: {} · {}",
                    join_short(&setup_list, 2),
                    join_short(&spend_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: setup_list.clone(),
                missing_setup: Vec::new(),
                matched_payoff: spend_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} generates Charges spent by {} for amplified scaling.",
                    join_short(&setup_list, 2),
                    join_short(&spend_names, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "atk_spd".into()],
            });
        } else if requires_hard {
            let req_names = dedup_names(
                charge_spenders
                    .iter()
                    .filter(|s| s.has_type("RequiresCharges"))
                    .map(|s| s.name.clone()),
            );
            let mech = format!(
                "{} requires Charges, but no charge generator is equipped. Add Combat Frenzy, Siphoning Strike, Profane Ritual, or a charge-generating support.",
                join_short(&req_names, 2)
            );
            sink.combos.push(ComboStatus {
                name: format!("Charge Loop · {}", join_short(&req_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec!["Charge-generating skill or support".to_string()],
                matched_payoff: req_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["all_lvls".into()],
            });
            sink.push_gap(
                "boss",
                "high",
                format!(
                    "{} requires charges (no generator equipped)",
                    join_short(&req_names, 2)
                ),
                mech,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 5: Ailment Inflictor -> Ailment Consumer / Matching Herald
    // -------------------------------------------------------------------------
    struct AilmentSpec {
        label: &'static str,
        consume_tag: &'static str,
        herald_elem_tag: &'static str,
        herald_name_hint: &'static str,
    }
    const AILMENTS: [AilmentSpec; 5] = [
        AilmentSpec {
            label: "Freeze",
            consume_tag: "SkillConsumesFreeze",
            herald_elem_tag: "Cold",
            herald_name_hint: "ice",
        },
        AilmentSpec {
            label: "Shock",
            consume_tag: "SkillConsumesShock",
            herald_elem_tag: "Lightning",
            herald_name_hint: "thunder",
        },
        AilmentSpec {
            label: "Ignite",
            consume_tag: "SkillConsumesIgnite",
            herald_elem_tag: "Fire",
            herald_name_hint: "ash",
        },
        AilmentSpec {
            label: "Bleed",
            consume_tag: "SkillConsumesBleeding",
            herald_elem_tag: "Physical",
            herald_name_hint: "blood",
        },
        AilmentSpec {
            label: "Poison",
            consume_tag: "SkillConsumesPoison",
            herald_elem_tag: "Chaos",
            herald_name_hint: "plague",
        },
    ];
    for ail in &AILMENTS {
        let is_self_enabling_support = |s: &LiveSkill| match ail.label {
            "Freeze" => s.has_support_ci("ice bite"),
            "Shock" => s.has_support_ci("innervate"),
            "Ignite" => s.has_support_ci("immolate"),
            _ => false,
        };
        let is_external_consumer = |s: &LiveSkill| {
            s.has_type(ail.consume_tag)
                || (s.has_type("Herald")
                    && (s.has_type(ail.herald_elem_tag)
                        || contains_ascii_ci(&s.name, ail.herald_name_hint)))
                || (ail.label == "Freeze" && s.has_support_ci("biting frost"))
        };
        let consumers: Vec<&LiveSkill> = real_skills
            .iter()
            .copied()
            .filter(|s| is_external_consumer(s) || is_self_enabling_support(s))
            .collect();
        if consumers.is_empty() {
            continue;
        }
        let cons_names = dedup_names(consumers.iter().map(|s| s.name.clone()));
        let ext_cons_set: HashSet<String> = consumers
            .iter()
            .filter(|s| is_external_consumer(s))
            .map(|s| s.name.to_ascii_lowercase())
            .collect();
        let inflictors: Vec<&LiveSkill> = real_skills
            .iter()
            .copied()
            .filter(|s| {
                !ext_cons_set.contains(&s.name.to_ascii_lowercase())
                    && !s.has_type("Herald")
                    && match ail.label {
                        "Freeze" => {
                            s.freeze_buildup > 0.0
                                || (s.damage_shares.cold >= 0.25
                                    && (s.dps > 0.0 || s.average_damage > 0.0))
                                || s.has_any_type(&["ChillingArea", "NonHitChill"])
                        }
                        "Shock" => {
                            s.shock_chance > 0.0
                                || (s.damage_shares.lightning >= 0.25
                                    && (s.dps > 0.0 || s.average_damage > 0.0))
                        }
                        "Ignite" => {
                            s.ignite_chance > 0.0
                                || s.has_type("CausesBurning")
                                || (s.damage_shares.fire >= 0.25
                                    && (s.dps > 0.0 || s.average_damage > 0.0))
                                || (s.damage_shares.phys >= 0.25
                                    && s.dps > 0.0
                                    && consumers.iter().any(|c| c.has_type("Herald")))
                        }
                        "Bleed" => {
                            s.bleed_chance > 0.0
                                || s.has_support_ci("lacerate")
                                || s.has_support_ci("deep cuts")
                                || (s.damage_shares.phys >= 0.40
                                    && (s.dps > 0.0 || s.average_damage > 0.0)
                                    && consumers.iter().any(|c| c.has_type("Herald")))
                        }
                        "Poison" => {
                            s.poison_chance > 0.0
                                || s.has_support_ci("envenom")
                                || s.has_support_ci("bursting plague")
                                || (s.damage_shares.chaos >= 0.25
                                    && (s.dps > 0.0 || s.average_damage > 0.0))
                        }
                        _ => false,
                    }
            })
            .collect();

        let is_herald_clear = consumers.iter().any(|s| s.has_type("Herald"));
        let role = if is_herald_clear { "clear" } else { "boss" };
        if !inflictors.is_empty() {
            let inf_names = dedup_names(inflictors.iter().map(|s| s.name.clone()));
            sink.combos.push(ComboStatus {
                name: format!(
                    "{}: {} · {}",
                    ail.label,
                    join_short(&inf_names, 2),
                    join_short(&cons_names, 2)
                ),
                role: role.to_string(),
                state: ComboState::Active,
                matched_setup: inf_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: cons_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} applies {} to trigger {} payoffs.",
                    join_short(&inf_names, 2),
                    ail.label,
                    join_short(&cons_names, 2)
                ),
                scaling_keys: vec!["aoe".into(), "ailment".into()],
            });
        } else {
            let mech = format!(
                "{} relies on {}, but no active skill reliably inflicts {}. Check damage conversion or ailment chance.",
                join_short(&cons_names, 2),
                ail.label,
                ail.label
            );
            sink.combos.push(ComboStatus {
                name: format!("{} · {}", ail.label, join_short(&cons_names, 2)),
                role: role.to_string(),
                state: ComboState::Partial,
                matched_setup: Vec::new(),
                missing_setup: vec![format!("{} inflictor skill", ail.label)],
                matched_payoff: cons_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: mech.clone(),
                scaling_keys: vec!["ailment".into()],
            });
            sink.push_gap(
                role,
                "high",
                format!(
                    "{} has no {} inflictor",
                    join_short(&cons_names, 2),
                    ail.label
                ),
                mech,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rule 6: Verified Trigger / Meta Loop (same socketGroupIndex or triggeredBy!)
    // -------------------------------------------------------------------------
    let meta_skills: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.is_meta_trigger())
        .collect();
    for meta in &meta_skills {
        let linked_payoffs: Vec<&LiveSkill> = real_skills
            .iter()
            .copied()
            .filter(|s| {
                !s.name.eq_ignore_ascii_case(&meta.name)
                    && (s
                        .triggered_by
                        .as_deref()
                        .is_some_and(|tb| tb.eq_ignore_ascii_case(&meta.name))
                        || (meta.socket_group_index > 0
                            && s.socket_group_index == meta.socket_group_index
                            && !s.is_meta_trigger()))
            })
            .collect();

        if !linked_payoffs.is_empty() {
            let p_names = dedup_names(linked_payoffs.iter().map(|s| s.name.clone()));
            let energy_gens = dedup_names(
                real_skills
                    .iter()
                    .filter(|s| {
                        !s.name.eq_ignore_ascii_case(&meta.name)
                            && !linked_payoffs.iter().any(|p| p.name == s.name)
                            && (s.has_type("GeneratesEnergy")
                                || (!s.is_travel_or_utility()
                                    && (s.dps > 0.0 || s.average_damage > 0.0)))
                    })
                    .map(|s| s.name.clone()),
            );
            let mut setup = vec![meta.name.clone()];
            if let Some(eg) = energy_gens.first() {
                setup.push(eg.clone());
            }
            sink.combos.push(ComboStatus {
                name: format!("Trigger: {} · {}", meta.name, join_short(&p_names, 2)),
                role: if meta.has_type("IsBlasphemy") {
                    "defense".to_string()
                } else {
                    "boss".to_string()
                },
                state: ComboState::Active,
                matched_setup: setup,
                missing_setup: Vec::new(),
                matched_payoff: p_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "Verified link (group #{}): {} automatically triggers {}.",
                    meta.socket_group_index,
                    meta.name,
                    join_short(&p_names, 2)
                ),
                scaling_keys: vec!["all_lvls".into(), "crit".into(), "cast_spd".into()],
            });
        } else {
            // Find any unlinked candidate spells/curses in OTHER socket groups for a helpful hint
            let unlinked_hint = real_skills
                .iter()
                .find(|s| {
                    !s.name.eq_ignore_ascii_case(&meta.name)
                        && s.socket_group_index != meta.socket_group_index
                        && if meta.has_type("IsBlasphemy") {
                            s.has_any_type(&["Hex", "AppliesCurse"])
                        } else {
                            s.has_type("Spell") && !s.is_meta_trigger()
                        }
                })
                .map(|s| {
                    format!(
                        " (e.g. move {} into group #{})",
                        s.name, meta.socket_group_index
                    )
                })
                .unwrap_or_default();
            let mech = format!(
                "{} (group #{}) has NO linked triggered skill in the same socket group{}. Socket the payoff gem directly inside {}.",
                meta.name, meta.socket_group_index, unlinked_hint, meta.name
            );
            sink.combos.push(ComboStatus {
                name: format!("Unlinked Trigger: {}", meta.name),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: vec![meta.name.clone()],
                missing_setup: Vec::new(),
                matched_payoff: Vec::new(),
                missing_payoff: vec![format!("Link triggered skill inside {}", meta.name)],
                mechanics: mech.clone(),
                scaling_keys: vec!["all_lvls".into()],
            });
            sink.push_gap(
                "boss",
                "high",
                format!("Unlinked Meta trigger: {}", meta.name),
                mech,
            );
        }
    }

    // -------------------------------------------------------------------------
    // Rules 7–15 (extended combo rules in `live_combos_ext`)
    // -------------------------------------------------------------------------
    check_rule_readied_stance(&real_skills, &mut sink);
    check_rule_curses_and_marks(
        &real_skills,
        input,
        keystones,
        primary_skill,
        &main_shares,
        &mut sink,
    );
    let has_minions = check_rule_offerings_and_minions(&real_skills, &mut sink);
    check_rule_banners(&real_skills, &mut sink);
    check_rule_infusions(&real_skills, &mut sink);
    check_rule_ground_effects(&real_skills, &mut sink);
    check_rule_combo_stacking(&real_skills, &mut sink);
    check_rule_glory_and_rage(&real_skills, &mut sink);
    check_rule_coating_parry_corpse(&real_skills, input, has_minions, &mut sink);
}
