//! Extended Zero-AI live mechanic combo discovery rules (Rules 7–15).

use super::live_combos::{LiveComboSink, dedup_names, join_short};
use super::{BuildDetectionInput, ComboState, ComboStatus, DamageShares, LiveSkill};
use poe2_core::text::contains_ascii_ci;
use std::collections::HashSet;

fn curse_target_elements(skill: &LiveSkill) -> Option<(&'static str, &'static [&'static str])> {
    let n = skill.name.trim();
    if contains_ascii_ci(n, "enfeeble") || contains_ascii_ci(n, "temporal chains") {
        return None; // Defensive / utility curse
    }
    if contains_ascii_ci(n, "elemental weakness") {
        return Some(("Elemental", &["fire", "cold", "lightning"]));
    }
    if contains_ascii_ci(n, "flammability") || skill.has_type("Fire") {
        return Some(("Fire", &["fire"]));
    }
    if contains_ascii_ci(n, "hypothermia")
        || contains_ascii_ci(n, "frostbite")
        || contains_ascii_ci(n, "freezing mark")
        || skill.has_type("Cold")
    {
        return Some(("Cold", &["cold"]));
    }
    if contains_ascii_ci(n, "conductivity")
        || contains_ascii_ci(n, "voltaic mark")
        || skill.has_type("Lightning")
    {
        return Some(("Lightning", &["lightning"]));
    }
    if contains_ascii_ci(n, "despair") || skill.has_type("Chaos") {
        return Some(("Chaos", &["chaos"]));
    }
    if contains_ascii_ci(n, "vulnerability") || skill.has_type("Physical") {
        return Some(("Physical", &["phys"]));
    }
    None
}

fn share_for_elements(shares: &DamageShares, elems: &[&str]) -> f64 {
    let mut sum = 0.0;
    for e in elems {
        sum += match *e {
            "phys" => shares.phys,
            "fire" => shares.fire,
            "cold" => shares.cold,
            "lightning" => shares.lightning,
            "chaos" => shares.chaos,
            _ => 0.0,
        };
    }
    sum
}

fn recommended_curse_for_element(elem: &str) -> &'static str {
    match elem {
        "Physical" => "Vulnerability",
        "Fire" => "Flammability",
        "Cold" => "Hypothermia",
        "Lightning" => "Conductivity",
        "Chaos" => "Despair",
        _ => "Elemental Weakness",
    }
}

/// Rule 7: Readied Stance -> Readied Skill
pub(super) fn check_rule_readied_stance(real_skills: &[&LiveSkill], sink: &mut LiveComboSink<'_>) {
    let stance_enters: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["EntersReadiedStance", "ReadiedStance"]))
        .collect();
    let readied_skills: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["ReadiedSkill", "RequiresReadiedStance"]))
        .collect();
    if readied_skills.is_empty() {
        return;
    }

    let enter_names = dedup_names(stance_enters.iter().map(|s| s.name.clone()));
    let ready_names = dedup_names(readied_skills.iter().map(|s| s.name.clone()));
    if !enter_names.is_empty() {
        sink.combos.push(ComboStatus {
            name: format!(
                "Readied Stance: {} · {}",
                join_short(&enter_names, 2),
                join_short(&ready_names, 2)
            ),
            role: "clear".to_string(),
            state: ComboState::Active,
            matched_setup: enter_names.clone(),
            missing_setup: Vec::new(),
            matched_payoff: ready_names.clone(),
            missing_payoff: Vec::new(),
            mechanics: format!(
                "{} enters Readied Stance to unleash {}.",
                join_short(&enter_names, 2),
                join_short(&ready_names, 2)
            ),
            scaling_keys: vec!["atk_spd".into(), "all_lvls".into()],
        });
    } else if readied_skills
        .iter()
        .any(|s| s.has_type("RequiresReadiedStance"))
    {
        let mech = format!(
            "{} requires Readied Stance, but no Readied Stance skill is equipped.",
            join_short(&ready_names, 2)
        );
        sink.combos.push(ComboStatus {
            name: format!("Readied Stance · {}", join_short(&ready_names, 2)),
            role: "boss".to_string(),
            state: ComboState::Partial,
            matched_setup: Vec::new(),
            missing_setup: vec!["Readied Stance skill".to_string()],
            matched_payoff: ready_names,
            missing_payoff: Vec::new(),
            mechanics: mech.clone(),
            scaling_keys: vec!["atk_spd".into()],
        });
        sink.push_gap(
            "boss",
            "high",
            "Readied skill missing Readied Stance enabler".to_string(),
            mech,
        );
    }
}

/// Rule 8: Curse / Mark / Exposure / Wither <-> Main Skill Damage Share
pub(super) fn check_rule_curses_and_marks(
    real_skills: &[&LiveSkill],
    input: &BuildDetectionInput,
    keystones: &HashSet<String>,
    primary_skill: Option<&LiveSkill>,
    main_shares: &DamageShares,
    sink: &mut LiveComboSink<'_>,
) {
    let curses_and_marks: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["Hex", "Mark", "AppliesCurse"]))
        .collect();
    let has_exposure_or_wither = real_skills.iter().any(|s| {
        s.has_support_ci("exposure")
            || s.has_support_ci("wither")
            || contains_ascii_ci(&s.name, "frost bomb")
            || contains_ascii_ci(&s.name, "withering")
    }) || keystones.iter().any(|k| k.contains("wither"));

    if !curses_and_marks.is_empty() {
        let target_name = primary_skill
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Main Skill".to_string());
        for cm in &curses_and_marks {
            if let Some((elem_lbl, elems)) = curse_target_elements(cm) {
                let share = share_for_elements(main_shares, elems);
                if main_shares.total() > 0.0 && share < 0.15 {
                    let dom_hint = main_shares
                        .dominant()
                        .map(|(d, p)| {
                            format!(
                                "{} deals {:.0}% {}: swap to {} instead.",
                                target_name,
                                p * 100.0,
                                d,
                                recommended_curse_for_element(d)
                            )
                        })
                        .unwrap_or_default();
                    let mech = format!(
                        "{} lowers {} resistance, but {} only deals {:.0}% {} damage. {}",
                        cm.name,
                        elem_lbl,
                        target_name,
                        share * 100.0,
                        elem_lbl,
                        dom_hint
                    );
                    sink.combos.push(ComboStatus {
                        name: format!("Mismatched Curse: {} vs {}", cm.name, target_name),
                        role: "boss".to_string(),
                        state: ComboState::Partial,
                        matched_setup: Vec::new(),
                        missing_setup: vec![format!(
                            "Matching {} curse",
                            main_shares
                                .dominant()
                                .map(|(d, _)| d)
                                .unwrap_or("element")
                        )],
                        matched_payoff: vec![target_name.clone()],
                        missing_payoff: Vec::new(),
                        mechanics: mech.clone(),
                        scaling_keys: vec!["all_lvls".into()],
                    });
                    sink.push_gap(
                        "boss",
                        "high",
                        format!("Mismatched Curse: {} vs {}", cm.name, target_name),
                        mech,
                    );
                } else {
                    let share_note = if share >= 0.25 {
                        format!(" (matches {:.0}% {} damage share)", share * 100.0, elem_lbl)
                    } else {
                        String::new()
                    };
                    sink.combos.push(ComboStatus {
                        name: format!("Boss Debuff: {} · {}", cm.name, target_name),
                        role: "boss".to_string(),
                        state: ComboState::Active,
                        matched_setup: vec![cm.name.clone()],
                        missing_setup: Vec::new(),
                        matched_payoff: vec![target_name.clone()],
                        missing_payoff: Vec::new(),
                        mechanics: format!(
                            "{} amplifies {} boss damage{}.",
                            cm.name, target_name, share_note
                        ),
                        scaling_keys: vec!["all_lvls".into()],
                    });
                }
            } else {
                // Defensive curse (Enfeeble / Temporal Chains) or generic Mark (Assassin's/Sniper's Mark)
                let role = if cm.has_type("Mark") {
                    "boss"
                } else {
                    "defense"
                };
                sink.combos.push(ComboStatus {
                    name: format!(
                        "{}: {} · {}",
                        if cm.has_type("Mark") { "Mark" } else { "Curse" },
                        cm.name,
                        target_name
                    ),
                    role: role.to_string(),
                    state: ComboState::Active,
                    matched_setup: vec![cm.name.clone()],
                    missing_setup: Vec::new(),
                    matched_payoff: vec![target_name.clone()],
                    missing_payoff: Vec::new(),
                    mechanics: format!("{} debuffs bosses alongside {}.", cm.name, target_name),
                    scaling_keys: vec!["all_lvls".into()],
                });
            }
        }
    } else if input.level >= 65
        && !has_exposure_or_wither
        && let Some(prim) = primary_skill
        && (prim.dps > 0.0 || prim.dot_dps > 0.0 || prim.average_damage > 0.0)
    {
        let (rec, elem_txt) = main_shares
            .dominant()
            .map(|(d, p)| {
                (
                    recommended_curse_for_element(d),
                    format!("{:.0}% {d}", p * 100.0),
                )
            })
            .unwrap_or(("a Curse / Mark", "your main damage type".to_string()));
        sink.push_gap(
            "boss",
            "medium",
            format!("No Boss Curse / Exposure at Lv {}", input.level),
            format!(
                "{} ({}) has no Curse, Mark, Exposure, or Wither. Add {} for a major boss DPS multiplier.",
                prim.name, elem_txt, rec
            ),
        );
    }
}

/// Rule 9: Offering / Minion Command -> Minions.
/// Returns `true` if any active minion skill is present (used by Rule 15's corpse check).
pub(super) fn check_rule_offerings_and_minions(
    real_skills: &[&LiveSkill],
    sink: &mut LiveComboSink<'_>,
) -> bool {
    let minions: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_any_type(&[
                "CreatesMinion",
                "Minion",
                "CreatesSkeletonMinion",
                "CreatesUndeadMinion",
                "CreatesDemonMinion",
                "CreatesCompanion",
                "Companion",
            ]) && !s.has_type("Offering")
        })
        .collect();
    let minion_buffers: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["Offering", "CommandsMinions", "CommandableMinion"]))
        .collect();
    if !minion_buffers.is_empty() {
        let buf_names = dedup_names(minion_buffers.iter().map(|s| s.name.clone()));
        let min_names = dedup_names(minions.iter().map(|s| s.name.clone()));
        if !min_names.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!(
                    "Minion Loop: {} · {}",
                    join_short(&buf_names, 2),
                    join_short(&min_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: buf_names.clone(),
                missing_setup: Vec::new(),
                matched_payoff: min_names.clone(),
                missing_payoff: Vec::new(),
                mechanics: format!(
                    "{} buffs and commands {} for sustained boss and clear DPS.",
                    join_short(&buf_names, 2),
                    join_short(&min_names, 2)
                ),
                scaling_keys: vec!["minion_lvls".into(), "minion_dmg".into(), "spirit".into()],
            });
        } else if minion_buffers.iter().any(|s| s.has_type("Offering")) {
            let mech = format!(
                "{} is socketed without any active Minion skill.",
                join_short(&buf_names, 2)
            );
            sink.combos.push(ComboStatus {
                name: format!("Offering: {} (No Minions)", join_short(&buf_names, 2)),
                role: "boss".to_string(),
                state: ComboState::Partial,
                matched_setup: buf_names,
                missing_setup: Vec::new(),
                matched_payoff: Vec::new(),
                missing_payoff: vec!["Minion skill".to_string()],
                mechanics: mech,
                scaling_keys: vec!["minion_lvls".into()],
            });
        }
    }
    !minions.is_empty()
}

/// Rule 10: Banner -> Attack / Slam
pub(super) fn check_rule_banners(real_skills: &[&LiveSkill], sink: &mut LiveComboSink<'_>) {
    let banners: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("Banner"))
        .collect();
    if banners.is_empty() {
        return;
    }

    let ban_names = dedup_names(banners.iter().map(|s| s.name.clone()));
    let targets = dedup_names(
        real_skills
            .iter()
            .filter(|s| {
                !s.has_type("Banner")
                    && !s.is_travel_or_utility()
                    && s.has_any_type(&["Attack", "Slam", "Melee", "Minion"])
            })
            .map(|s| s.name.clone()),
    );
    if !targets.is_empty() {
        let role = if ban_names
            .iter()
            .any(|b| contains_ascii_ci(b, "defiance") || contains_ascii_ci(b, "dread"))
            && !ban_names.iter().any(|b| contains_ascii_ci(b, "war"))
        {
            "defense"
        } else {
            "boss"
        };
        sink.combos.push(ComboStatus {
            name: format!(
                "Banner: {} · {}",
                join_short(&ban_names, 2),
                join_short(&targets, 2)
            ),
            role: role.to_string(),
            state: ComboState::Active,
            matched_setup: ban_names.clone(),
            missing_setup: Vec::new(),
            matched_payoff: targets.clone(),
            missing_payoff: Vec::new(),
            mechanics: format!(
                "{} builds Valour from attacks and plants a high-uptime burst aura for {}.",
                join_short(&ban_names, 2),
                join_short(&targets, 2)
            ),
            scaling_keys: vec!["all_lvls".into(), "aoe".into()],
        });
    }
}

/// Rule 11: Infusion Generator -> Infusion Consumer
pub(super) fn check_rule_infusions(real_skills: &[&LiveSkill], sink: &mut LiveComboSink<'_>) {
    let inf_gens: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("GeneratesInfusion"))
        .collect();
    let inf_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ConsumesInfusion"))
        .collect();
    if inf_cons.is_empty() {
        return;
    }

    let g_names = dedup_names(inf_gens.iter().map(|s| s.name.clone()));
    let c_names = dedup_names(inf_cons.iter().map(|s| s.name.clone()));
    if !g_names.is_empty() {
        sink.combos.push(ComboStatus {
            name: format!(
                "Infusion: {} · {}",
                join_short(&g_names, 2),
                join_short(&c_names, 2)
            ),
            role: "boss".to_string(),
            state: ComboState::Active,
            matched_setup: g_names,
            missing_setup: Vec::new(),
            matched_payoff: c_names,
            missing_payoff: Vec::new(),
            mechanics: "Generates elemental Infusions spent for upgraded skill variants."
                .to_string(),
            scaling_keys: vec!["all_lvls".into(), "ele_dmg".into()],
        });
    } else {
        let mech = format!(
            "{} consumes Infusions, but no Infusion generator is equipped.",
            join_short(&c_names, 2)
        );
        sink.combos.push(ComboStatus {
            name: format!("Infusion · {}", join_short(&c_names, 2)),
            role: "boss".to_string(),
            state: ComboState::Partial,
            matched_setup: Vec::new(),
            missing_setup: vec!["Infusion-generating skill".to_string()],
            matched_payoff: c_names,
            missing_payoff: Vec::new(),
            mechanics: mech.clone(),
            scaling_keys: vec!["ele_dmg".into()],
        });
        sink.push_gap(
            "boss",
            "high",
            "Infusion consumer missing Infusion generator".to_string(),
            mech,
        );
    }
}

/// Rule 12: Ground Effect -> Elemental Ground Consumer
pub(super) fn check_rule_ground_effects(real_skills: &[&LiveSkill], sink: &mut LiveComboSink<'_>) {
    let ground_prods: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_any_type(&["CreatesGroundEffect", "CreatesGroundRune", "ChillingArea"]))
        .collect();
    let ground_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("InteractsWithElementalGround"))
        .collect();
    if ground_cons.is_empty() {
        return;
    }

    let p_names = dedup_names(ground_prods.iter().map(|s| s.name.clone()));
    let c_names = dedup_names(ground_cons.iter().map(|s| s.name.clone()));
    if !p_names.is_empty() {
        sink.combos.push(ComboStatus {
            name: format!(
                "Ground Synergy: {} · {}",
                join_short(&p_names, 2),
                join_short(&c_names, 2)
            ),
            role: "clear".to_string(),
            state: ComboState::Active,
            matched_setup: p_names,
            missing_setup: Vec::new(),
            matched_payoff: c_names,
            missing_payoff: Vec::new(),
            mechanics: "Elemental ground surfaces boost and spread payoff skills.".to_string(),
            scaling_keys: vec!["aoe".into(), "dur".into()],
        });
    } else {
        sink.combos.push(ComboStatus {
            name: format!("Elemental Ground · {}", join_short(&c_names, 2)),
            role: "clear".to_string(),
            state: ComboState::Partial,
            matched_setup: Vec::new(),
            missing_setup: vec!["Elemental ground generator".to_string()],
            matched_payoff: c_names,
            missing_payoff: Vec::new(),
            mechanics: "Interacts with elemental ground, but no ground-creating skill is socketed."
                .to_string(),
            scaling_keys: vec!["aoe".into()],
        });
    }
}

/// Rule 13: ComboStacking -> Tempest Bell / Combo Finisher
pub(super) fn check_rule_combo_stacking(real_skills: &[&LiveSkill], sink: &mut LiveComboSink<'_>) {
    let combo_builders: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ComboStacking"))
        .collect();
    let combo_payoffs: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| {
            s.has_type("IsTempestBell")
                || (s.has_type("SupportedByComboFinisher") && s.has_support_ci("culmination"))
        })
        .collect();
    if combo_payoffs.is_empty() {
        return;
    }

    let b_names = dedup_names(
        combo_builders.iter().map(|s| s.name.clone()).chain(
            real_skills
                .iter()
                .filter(|s| s.has_type("Strike") && !s.has_type("IsTempestBell"))
                .map(|s| s.name.clone()),
        ),
    );
    let p_names = dedup_names(combo_payoffs.iter().map(|s| s.name.clone()));
    if !b_names.is_empty() {
        sink.combos.push(ComboStatus {
            name: format!(
                "Combo Stack: {} · {}",
                join_short(&b_names, 2),
                join_short(&p_names, 2)
            ),
            role: "boss".to_string(),
            state: ComboState::Active,
            matched_setup: b_names,
            missing_setup: Vec::new(),
            matched_payoff: p_names,
            missing_payoff: Vec::new(),
            mechanics: "Fast melee strikes stack Combo and detonate the finisher on bosses."
                .to_string(),
            scaling_keys: vec!["atk_spd".into(), "all_lvls".into()],
        });
    }
}

/// Rule 14: Glory / Rage Loop
pub(super) fn check_rule_glory_and_rage(real_skills: &[&LiveSkill], sink: &mut LiveComboSink<'_>) {
    let glory_skills: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("CanGainGlory"))
        .collect();
    if !glory_skills.is_empty() {
        let g_names = dedup_names(glory_skills.iter().map(|s| s.name.clone()));
        let builders = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    !s.has_type("CanGainGlory")
                        && !s.is_travel_or_utility()
                        && (s.dps > 0.0 || s.has_type("Attack"))
                })
                .map(|s| s.name.clone()),
        );
        sink.combos.push(ComboStatus {
            name: format!("Glory Burst: {}", join_short(&g_names, 2)),
            role: "boss".to_string(),
            state: ComboState::Active,
            matched_setup: builders,
            missing_setup: Vec::new(),
            matched_payoff: g_names,
            missing_payoff: Vec::new(),
            mechanics: "Builds Glory during combat to unleash high-impact Glory skills."
                .to_string(),
            scaling_keys: vec!["all_lvls".into(), "aoe".into()],
        });
    }

    let rage_spenders: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ConsumesRage"))
        .collect();
    if !rage_spenders.is_empty() {
        let rs_names = dedup_names(rage_spenders.iter().map(|s| s.name.clone()));
        let rage_gens = dedup_names(
            real_skills
                .iter()
                .filter(|s| {
                    s.has_support_ci("rage")
                        || s.has_support_ci("raging cry")
                        || contains_ascii_ci(&s.name, "maul")
                        || contains_ascii_ci(&s.name, "berserk")
                })
                .map(|s| s.name.clone()),
        );
        if !rage_gens.is_empty() {
            sink.combos.push(ComboStatus {
                name: format!(
                    "Rage Loop: {} · {}",
                    join_short(&rage_gens, 2),
                    join_short(&rs_names, 2)
                ),
                role: "boss".to_string(),
                state: ComboState::Active,
                matched_setup: rage_gens,
                missing_setup: Vec::new(),
                matched_payoff: rs_names,
                missing_payoff: Vec::new(),
                mechanics: "Generates Rage spent for amplified bursts.".to_string(),
                scaling_keys: vec!["atk_spd".into(), "phys_dmg".into()],
            });
        }
    }
}

/// Rule 15: Coating / Parry / Corpse Consumers
pub(super) fn check_rule_coating_parry_corpse(
    real_skills: &[&LiveSkill],
    input: &BuildDetectionInput,
    has_minions: bool,
    sink: &mut LiveComboSink<'_>,
) {
    let coat_gens: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("AppliesCoating"))
        .collect();
    let coat_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("ConsumesCoating"))
        .collect();
    if !coat_cons.is_empty() {
        let g = dedup_names(coat_gens.iter().map(|s| s.name.clone()));
        let c = dedup_names(coat_cons.iter().map(|s| s.name.clone()));
        let active = !g.is_empty();
        sink.combos.push(ComboStatus {
            name: format!("Coating · {}", join_short(&c, 2)),
            role: "boss".to_string(),
            state: if active {
                ComboState::Active
            } else {
                ComboState::Partial
            },
            matched_setup: g,
            missing_setup: if active {
                Vec::new()
            } else {
                vec!["Weapon Coating skill".to_string()]
            },
            matched_payoff: c,
            missing_payoff: Vec::new(),
            mechanics: "Consumes weapon Coating stacks for bonus damage.".to_string(),
            scaling_keys: vec!["all_lvls".into()],
        });
    }

    let parry_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("SkillConsumesParried"))
        .collect();
    if !parry_cons.is_empty() {
        let parry_gens = dedup_names(
            real_skills
                .iter()
                .filter(|s| s.has_any_type(&["AppliesParried", "RequiresBuckler"]))
                .map(|s| s.name.clone()),
        );
        let c = dedup_names(parry_cons.iter().map(|s| s.name.clone()));
        let active = !parry_gens.is_empty()
            || input
                .weapon_set1_types
                .iter()
                .chain(input.weapon_set2_types.iter())
                .any(|w| contains_ascii_ci(w, "buckler"));
        sink.combos.push(ComboStatus {
            name: format!("Parry Payoff · {}", join_short(&c, 2)),
            role: "boss".to_string(),
            state: if active {
                ComboState::Active
            } else {
                ComboState::Partial
            },
            matched_setup: if active && parry_gens.is_empty() {
                vec!["Buckler Parry".to_string()]
            } else {
                parry_gens
            },
            missing_setup: if active {
                Vec::new()
            } else {
                vec!["Buckler or Parry skill".to_string()]
            },
            matched_payoff: c,
            missing_payoff: Vec::new(),
            mechanics: "Consumes Parried debuff for guaranteed burst payoff.".to_string(),
            scaling_keys: vec!["block".into(), "all_lvls".into()],
        });
    }

    let corpse_cons: Vec<&LiveSkill> = real_skills
        .iter()
        .copied()
        .filter(|s| s.has_type("TargetsDestructibleCorpses") && !s.has_type("Offering"))
        .collect();
    if !corpse_cons.is_empty() {
        let c = dedup_names(corpse_cons.iter().map(|s| s.name.clone()));
        let has_boss_corpses = has_minions
            || real_skills.iter().any(|s| {
                contains_ascii_ci(&s.name, "sacrifice") || contains_ascii_ci(&s.name, "unearth")
            });
        sink.combos.push(ComboStatus {
            name: format!("Corpse Payoff: {}", join_short(&c, 2)),
            role: "clear".to_string(),
            state: ComboState::Active,
            matched_setup: if has_boss_corpses {
                vec!["Corpses / Minions".to_string()]
            } else {
                vec!["Enemy Corpses".to_string()]
            },
            missing_setup: Vec::new(),
            matched_payoff: c,
            missing_payoff: Vec::new(),
            mechanics: if has_boss_corpses {
                "Consumes corpses or minions reliably in both maps and boss arenas.".to_string()
            } else {
                "Explodes enemy corpses while mapping. Add Sacrifice or Unearth to keep corpses up in boss arenas.".to_string()
            },
            scaling_keys: vec!["aoe".into(), "all_lvls".into()],
        });
    }
}
