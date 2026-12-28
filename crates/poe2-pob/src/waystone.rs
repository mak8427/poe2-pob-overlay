use crate::item_parse::{is_unidentified_item, parse_leading_f64};
use crate::scoring::stat;
use poe2_core::item_text::strip_numeric_ranges;
use poe2_core::text::{ends_with_ascii_ci, lowercase_into, starts_with_ascii_ci};
use poe2_core::types::{
    CharacterInfo, ComparisonResult, ItemHeader, ItemMeta, ItemProps, SlotDecision, SlotEvaluation,
    SyncInfo, WaystoneModRisk, WaystoneReport, WaystoneSeverity, WaystoneVerdict,
};
use std::collections::HashMap;

fn parse_first_number(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i].is_ascii_digit() {
            let start = if i > 0 && bytes[i - 1] == b'-' {
                i - 1
            } else {
                i
            };
            let mut end = i + 1;
            let mut seen_dot = false;
            while end < len {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.' && !seen_dot && end + 1 < len && bytes[end + 1].is_ascii_digit()
                {
                    seen_dot = true;
                    end += 1;
                } else {
                    break;
                }
            }
            return s[start..end].parse::<f64>().unwrap_or(0.0);
        }
        i += 1;
    }
    0.0
}

fn is_waystone_metadata_line(l: &str, header: &ItemHeader) -> bool {
    if l.is_empty()
        || l.starts_with("--------")
        || l.starts_with("{ ")
        || (l.starts_with('(') && l.ends_with(')'))
    {
        return true;
    }
    if l == header.name || l == header.base {
        return true;
    }
    l.eq_ignore_ascii_case("corrupted")
        || l.eq_ignore_ascii_case("twice corrupted")
        || l.eq_ignore_ascii_case("mirrored")
        || l.eq_ignore_ascii_case("sanctified")
        || l.eq_ignore_ascii_case("unidentified")
        || l.eq_ignore_ascii_case("split")
        || starts_with_ascii_ci(l, "item class:")
        || starts_with_ascii_ci(l, "rarity:")
        || starts_with_ascii_ci(l, "waystone tier:")
        || starts_with_ascii_ci(l, "area level:")
        || starts_with_ascii_ci(l, "item level:")
        || starts_with_ascii_ci(l, "item rarity:")
        || starts_with_ascii_ci(l, "item quantity:")
        || starts_with_ascii_ci(l, "monster pack size:")
        || starts_with_ascii_ci(l, "waystone drop chance:")
        || starts_with_ascii_ci(l, "magic monsters:")
        || starts_with_ascii_ci(l, "rare monsters:")
        || starts_with_ascii_ci(l, "gold found:")
        || starts_with_ascii_ci(l, "experience gain:")
        || starts_with_ascii_ci(l, "revives available:")
        || starts_with_ascii_ci(l, "quality:")
        || starts_with_ascii_ci(l, "note:")
        || starts_with_ascii_ci(l, "can be used in a")
        || starts_with_ascii_ci(l, "place in a map device")
}

fn strip_trailing_mod_tags(line: &str) -> &str {
    let mut s = line.trim();
    loop {
        let mut stripped = false;
        for tag in [
            "(implicit)",
            "(enchant)",
            "(fractured)",
            "(desecrated)",
            "(mutated)",
            "(crafted)",
            "(augmented)",
        ] {
            if ends_with_ascii_ci(s, tag) {
                s = s[..s.len() - tag.len()].trim_end();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    s
}

#[derive(Clone, Copy)]
struct WaystoneBuildStats {
    has_stats: bool,
    min_ele_overcap: f64,
    chaos_res: f64,
    ci: bool,
    armour: f64,
    pdr: f64,
    evasion: f64,
    es: f64,
    pool: f64,
    life_regen: f64,
    life_leech: f64,
    es_regen: f64,
    es_recharge: f64,
    mana_regen: f64,
    mana_leech: f64,
    crit_dr: f64,
    block: f64,
}

impl WaystoneBuildStats {
    fn from_base_stats(base_stats: &HashMap<String, f64>) -> Self {
        if base_stats.is_empty() {
            return Self {
                has_stats: false,
                min_ele_overcap: 0.0,
                chaos_res: 0.0,
                ci: false,
                armour: 0.0,
                pdr: 0.0,
                evasion: 0.0,
                es: 0.0,
                pool: 1.0,
                life_regen: 0.0,
                life_leech: 0.0,
                es_regen: 0.0,
                es_recharge: 0.0,
                mana_regen: 0.0,
                mana_leech: 0.0,
                crit_dr: 0.0,
                block: 0.0,
            };
        }
        let fire_oc = stat(base_stats, "FireResistOverCap");
        let cold_oc = stat(base_stats, "ColdResistOverCap");
        let light_oc = stat(base_stats, "LightningResistOverCap");
        let life = stat(base_stats, "Life");
        let es = stat(base_stats, "EnergyShield");
        let chaos_res = stat(base_stats, "ChaosResist");
        let ci = chaos_res >= 99.5
            || stat(base_stats, "ChaosInoculation") > 0.5
            || stat(base_stats, "ChaosMaximumHitTaken") >= 1e14
            || (life > 0.0 && life <= 5.0 && es > 100.0);
        Self {
            has_stats: true,
            min_ele_overcap: fire_oc.min(cold_oc).min(light_oc),
            chaos_res,
            ci,
            armour: stat(base_stats, "Armour"),
            pdr: stat(base_stats, "PhysicalDamageReduction"),
            evasion: stat(base_stats, "Evasion"),
            es,
            pool: (life + es).max(1.0),
            life_regen: stat(base_stats, "LifeRegenRecovery"),
            life_leech: stat(base_stats, "LifeLeechRateTotal"),
            es_regen: stat(base_stats, "EnergyShieldRegenRecovery"),
            es_recharge: stat(base_stats, "EnergyShieldRecharge"),
            mana_regen: stat(base_stats, "ManaRegenRecovery"),
            mana_leech: stat(base_stats, "ManaLeechRateTotal"),
            crit_dr: stat(base_stats, "CritExtraDamageReduction"),
            block: stat(base_stats, "EffectiveBlockChance").max(stat(base_stats, "BlockChance")),
        }
    }
}

fn classify_waystone_mod(
    mod_line: &str,
    bs: &WaystoneBuildStats,
    danger_mods: &[(&str, String)],
    m_buf: &mut String,
) -> WaystoneModRisk {
    let clean = strip_trailing_mod_tags(mod_line);
    let stripped = strip_numeric_ranges(clean);
    lowercase_into(&stripped, m_buf);
    let m = m_buf.as_str();

    // 1. User-configured danger_mods always brick
    for (p, p_low) in danger_mods {
        if m.contains(p_low.as_str()) {
            return WaystoneModRisk {
                text: clean.to_string(),
                severity: WaystoneSeverity::Brick,
                reason: format!("Matches danger_mods rule \"{p}\""),
            };
        }
    }

    let has_stats = bs.has_stats;
    let min_ele_overcap = bs.min_ele_overcap;
    let chaos_res = bs.chaos_res;
    let is_ci = bs.ci;
    let armour = bs.armour;
    let pdr = bs.pdr;
    let evasion = bs.evasion;
    let es = bs.es;
    let pool = bs.pool;
    let life_regen = bs.life_regen;
    let life_leech = bs.life_leech;
    let es_regen = bs.es_regen;
    let es_recharge = bs.es_recharge;
    let mana_regen = bs.mana_regen;
    let mana_leech = bs.mana_leech;
    let crit_dr = bs.crit_dr;
    let block = bs.block;
    let clean = clean.to_string();

    // 2. Brick checks
    if m.contains("no damage for 3") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Brick,
            reason: "Periodic 3s zero-damage window disrupts DPS & leech sustain".to_string(),
        };
    }

    if m.contains("marked for death") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Brick,
            reason: "Marked for Death severely amplifies damage taken after killing Rares"
                .to_string(),
        };
    }

    let is_neg_max_res = m.contains('-') || m.contains("reduced") || m.contains("less");
    if !m.contains("monster")
        && is_neg_max_res
        && (m.contains("maximum player resistance")
            || (m.contains("maximum") && m.contains("resistance")))
    {
        let val = parse_first_number(m).abs();
        if val >= 8.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!(
                    "-{val:.0}% max resists severely amplifies elemental hits (overcap cannot mitigate)"
                ),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: format!("-{val:.0}% max resists increases elemental burst"),
        };
    }

    if m.contains("cannot be leeched") || m.contains("cannot leech") {
        let is_leech_build = !has_stats || life_leech >= 50.0 || mana_leech >= 20.0;
        return WaystoneModRisk {
            text: clean,
            severity: if is_leech_build {
                WaystoneSeverity::Brick
            } else {
                WaystoneSeverity::Warn
            },
            reason: if is_leech_build {
                "Disables leech sustain".to_string()
            } else {
                "Monsters cannot be leeched from".to_string()
            },
        };
    }

    if m.contains("cannot regenerate") || m.contains("less recovery rate") {
        let is_regen_build = m.contains("cannot regenerate")
            || !has_stats
            || life_regen >= 50.0
            || es_regen >= 50.0
            || es_recharge >= 100.0
            || life_leech >= 50.0
            || mana_regen >= 40.0
            || mana_leech >= 20.0;
        return WaystoneModRisk {
            text: clean,
            severity: if is_regen_build {
                WaystoneSeverity::Brick
            } else {
                WaystoneSeverity::Warn
            },
            reason: "Severely cuts Life/ES/Mana recovery".to_string(),
        };
    }

    if m.contains("elemental weakness") {
        if !has_stats || min_ele_overcap < 15.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!(
                    "Elemental Weakness uncaps resists (min overcap {min_ele_overcap:.0}% < 15%)"
                ),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: format!("Elemental Weakness curse (overcap {min_ele_overcap:.0}% helps)"),
        };
    }

    let is_all_defences_mod = !m.contains("monster")
        && (m.contains("less defences")
            || m.contains("reduced defences")
            || (m.contains("armour")
                && m.contains("evasion")
                && m.contains("energy shield")
                && (m.contains("less ") || m.contains("reduced "))));
    if is_all_defences_mod {
        let armour_heavy =
            has_stats && armour > 0.0 && (armour >= 1500.0 || pdr >= 15.0 || armour / pool >= 0.45);
        let evasion_heavy =
            has_stats && evasion > 0.0 && (evasion >= 1500.0 || evasion / pool >= 0.6);
        let es_heavy = has_stats && es > 0.0 && (es >= 1500.0 || es / pool >= 0.25);
        if armour_heavy || evasion_heavy || es_heavy {
            let mut parts = Vec::new();
            if armour_heavy {
                parts.push(format!("{armour:.0} Armour"));
            }
            if evasion_heavy {
                parts.push(format!("{evasion:.0} Evasion"));
            }
            if es_heavy {
                parts.push(format!("{es:.0} ES"));
            }
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Shreds all Player Defences ({})", parts.join(", ")),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Reduces Armour, Evasion, and Energy Shield".to_string(),
        };
    }

    if m.contains("less armour") && !m.contains("monster") {
        let armour_heavy =
            has_stats && armour > 0.0 && (armour >= 1500.0 || pdr >= 15.0 || armour / pool >= 0.45);
        if armour_heavy {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Shreds Armour mitigation (build has {armour:.0} Armour)"),
            };
        }
        if !has_stats || armour >= 400.0 || (armour >= 100.0 && armour / pool >= 0.15) {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Warn,
                reason: if has_stats {
                    format!("Reduces Armour mitigation (build has {armour:.0} Armour)")
                } else {
                    "Reduces Player Armour".to_string()
                },
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Safe,
            reason: "Low impact (non-Armour build)".to_string(),
        };
    }

    if m.contains("less evasion") && !m.contains("monster") {
        let evasion_heavy =
            has_stats && evasion > 0.0 && (evasion >= 1500.0 || evasion / pool >= 0.6);
        if evasion_heavy {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Shreds Evasion defense (build has {evasion:.0} Evasion)"),
            };
        }
        if !has_stats || evasion >= 400.0 || (evasion >= 100.0 && evasion / pool >= 0.20) {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Warn,
                reason: if has_stats {
                    format!("Reduces Evasion defense (build has {evasion:.0} Evasion)")
                } else {
                    "Reduces Player Evasion".to_string()
                },
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Safe,
            reason: "Low impact (non-Evasion build)".to_string(),
        };
    }

    if !m.contains("monster")
        && m.contains("energy shield")
        && (m.contains("less ")
            || m.contains("reduced ")
            || m.contains("slower")
            || m.contains("less recharge"))
    {
        let es_heavy = has_stats
            && ((es > 0.0 && (es >= 1500.0 || es / pool >= 0.25)) || es_recharge >= 400.0);
        if es_heavy {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Weakens Energy Shield defense/recharge (build has {es:.0} ES)"),
            };
        }
        if !has_stats || (es >= 200.0 && es / pool >= 0.10) || es_recharge >= 100.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Warn,
                reason: if has_stats {
                    format!("Reduces Energy Shield defense/recharge (build has {es:.0} ES)")
                } else {
                    "Reduces Energy Shield defense/recharge".to_string()
                },
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Safe,
            reason: "Low impact (non-ES build)".to_string(),
        };
    }

    if m.contains("penetrate") && m.contains("resistance") {
        if m.contains("chaos") && !m.contains("elemental") {
            if has_stats && (is_ci || chaos_res >= 99.5) {
                return WaystoneModRisk {
                    text: clean,
                    severity: WaystoneSeverity::Safe,
                    reason: "Immune to Chaos Penetration (CI)".to_string(),
                };
            }
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: "Monsters penetrate Chaos Resistance".to_string(),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Brick,
            reason: "Monsters penetrate Elemental Resistances".to_string(),
        };
    }

    let is_defensive_crit = m.contains("monsters take")
        || m.contains("reduced extra damage from critical")
        || m.contains("less extra damage from critical");
    let is_monster_offensive_crit = !is_defensive_crit
        && (m.contains("critical strike")
            || m.contains("critical hit")
            || m.contains("critical damage bonus"))
        && (m.contains("monsters have")
            || m.contains("monster critical")
            || m.contains("monsters gain")
            || m.contains("monsters deal")
            || m.contains("critical hit chance")
            || m.contains("critical strike chance")
            || m.contains("critical damage bonus")
            || m.contains("critical strike multiplier"));
    if is_monster_offensive_crit {
        if !has_stats || crit_dr < 50.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("High monster crit spike risk (Crit DR {crit_dr:.0}%)"),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: format!("Monster crits partially mitigated ({crit_dr:.0}% Crit DR)"),
        };
    }

    if (m.contains("less block") || m.contains("reduced block")) && !m.contains("monster") {
        if has_stats && block >= 25.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Weakens Block defense (build has {block:.0}% Block)"),
            };
        }
        if !has_stats || block >= 10.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Warn,
                reason: if has_stats {
                    format!("Reduces Block chance (build has {block:.0}% Block)")
                } else {
                    "Reduces Player Block chance".to_string()
                },
            };
        }
    }

    // 3. Warn checks
    if m.contains("extra damage as chaos") || m.contains("as extra chaos") {
        if has_stats && (is_ci || chaos_res >= 99.5) {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Safe,
                reason: if is_ci {
                    "Immune via Chaos Inoculation".to_string()
                } else {
                    format!("Mitigated by {chaos_res:.0}% Chaos Res")
                },
            };
        }
        if has_stats && chaos_res < 0.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Extra Chaos damage vs negative Chaos Res ({chaos_res:.0}%)"),
            };
        }
        if !has_stats || chaos_res < 25.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Warn,
                reason: format!("Extra Chaos damage (Chaos Res {chaos_res:.0}%)"),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Safe,
            reason: format!("Mitigated by {chaos_res:.0}% Chaos Res"),
        };
    }

    if m.contains("extra damage as fire")
        || m.contains("as extra fire")
        || m.contains("extra damage as cold")
        || m.contains("as extra cold")
        || m.contains("extra damage as lightning")
        || m.contains("as extra lightning")
        || m.contains("extra elemental damage")
    {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Added elemental monster damage".to_string(),
        };
    }

    if (m.contains("monster") && m.contains("increased damage"))
        || (m.contains("monsters deal") && m.contains("damage"))
    {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Increased monster damage".to_string(),
        };
    }

    if m.contains("attack") && m.contains("speed")
        || m.contains("cast speed")
        || (m.contains("monsters have") && m.contains("movement speed"))
        || m.contains("hasted")
    {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Faster monster attack/cast speed".to_string(),
        };
    }

    if m.contains("desecrated ground") {
        if has_stats && (is_ci || chaos_res >= 99.5) {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Safe,
                reason: "Immune to Desecrated Ground (CI)".to_string(),
            };
        }
        if has_stats && chaos_res < 0.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!(
                    "Desecrated Ground Chaos DoT vs negative Chaos Res ({chaos_res:.0}%)"
                ),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Hazardous Desecrated Ground (Chaos DoT)".to_string(),
        };
    }

    if m.contains("mana siphoning ground") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Mana Siphoning Ground drains Mana & deals Lightning DoT".to_string(),
        };
    }

    if m.contains("burning ground")
        || m.contains("chilled ground")
        || m.contains("shocked ground")
        || m.contains("ignited ground")
    {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Hazardous ground patches".to_string(),
        };
    }

    if m.contains("less cooldown recovery") || m.contains("reduced cooldown recovery") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Slows skill & guard cooldown recovery".to_string(),
        };
    }

    if m.contains("reduced flask charges") || m.contains("less flask charges") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Reduces Flask charge generation".to_string(),
        };
    }

    if m.contains("grasping vine") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Grasping Vines slow movement on hit".to_string(),
        };
    }

    if m.contains("poison on hit") {
        if has_stats && (is_ci || chaos_res >= 99.5) {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Safe,
                reason: "Immune to Poison (CI)".to_string(),
            };
        }
        if has_stats && chaos_res < 0.0 {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Brick,
                reason: format!("Monster Poison on hit vs negative Chaos Res ({chaos_res:.0}%)"),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Monsters inflict Poison on hit".to_string(),
        };
    }

    if m.contains("bleeding on hit") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Monsters inflict Bleeding on hit".to_string(),
        };
    }

    if m.contains("eat the souls") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Soul Eater Rares scale speed & damage rapidly".to_string(),
        };
    }

    if m.contains("temporal chains") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Temporal Chains slows action speed".to_string(),
        };
    }

    if m.contains("enfeeble") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Enfeeble lowers damage & accuracy".to_string(),
        };
    }

    if m.contains("ailment threshold") || m.contains("stun threshold") {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Monsters resist stuns/ailments".to_string(),
        };
    }

    if m.contains("break armour") || m.contains("armour break") {
        if !has_stats
            || (armour > 0.0 && (armour >= 1500.0 || pdr >= 15.0 || armour / pool >= 0.45))
        {
            return WaystoneModRisk {
                text: clean,
                severity: WaystoneSeverity::Warn,
                reason: "Monsters break Armour on hit".to_string(),
            };
        }
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Safe,
            reason: "Low impact (non-Armour build)".to_string(),
        };
    }

    let is_proj_chain = (m.contains("chain") && m.contains("additional"))
        || m.contains("skills chain")
        || m.contains("projectiles chain")
        || m.contains("hits chain")
        || (m.contains("monster") && m.contains("chaining"));
    if m.contains("additional projectile") || is_proj_chain {
        return WaystoneModRisk {
            text: clean,
            severity: WaystoneSeverity::Warn,
            reason: "Extra monster projectile overlap risk".to_string(),
        };
    }

    // 4. Safe / beneficial mods
    WaystoneModRisk {
        text: clean,
        severity: WaystoneSeverity::Safe,
        reason: String::new(),
    }
}

/// Evaluates a PoE 2 Waystone clipboard item against the character's live PoB `base_stats`
/// and user-configured `danger_mods` in pure Rust (< 1 ms, zero LuaJIT calls).
pub fn evaluate_waystone(
    raw_text: &str,
    header: &ItemHeader,
    base_stats: &HashMap<String, f64>,
    danger_mods: &[String],
) -> WaystoneReport {
    let mut tier = 0i64;
    let mut area_level = 0i64;
    let mut item_rarity_pct = 0i64;
    let mut pack_size_pct = 0i64;
    let mut waystone_drop_pct = 0i64;
    let bs = WaystoneBuildStats::from_base_stats(base_stats);
    let danger_prepared: Vec<(&str, String)> = danger_mods
        .iter()
        .filter_map(|pat| {
            let p = pat.trim();
            if p.is_empty() {
                None
            } else {
                Some((p, p.to_lowercase()))
            }
        })
        .collect();
    let mut m_buf = String::with_capacity(96);
    let mut joined_lines: Vec<String> = Vec::with_capacity(8);
    let mut can_continue = false;

    for raw in raw_text.lines() {
        let l = raw.trim();
        if let Some(rest) = l.strip_prefix("Waystone Tier:") {
            if let Some(v) = parse_leading_f64(rest) {
                tier = v.round() as i64;
            }
            can_continue = false;
            continue;
        }
        if let Some(rest) = l.strip_prefix("Area Level:") {
            if let Some(v) = parse_leading_f64(rest) {
                area_level = v.round() as i64;
            }
            can_continue = false;
            continue;
        }
        if let Some(rest) = l.strip_prefix("Item Rarity:") {
            if let Some(v) = parse_leading_f64(rest) {
                item_rarity_pct = v.round() as i64;
            }
            can_continue = false;
            continue;
        }
        if let Some(rest) = l.strip_prefix("Monster Pack Size:") {
            if let Some(v) = parse_leading_f64(rest) {
                pack_size_pct = v.round() as i64;
            }
            can_continue = false;
            continue;
        }
        if let Some(rest) = l.strip_prefix("Waystone Drop Chance:") {
            if let Some(v) = parse_leading_f64(rest) {
                waystone_drop_pct = v.round() as i64;
            }
            can_continue = false;
            continue;
        }
        if is_waystone_metadata_line(l, header) {
            can_continue = false;
            continue;
        }
        let starts_lower = l.chars().next().is_some_and(|c| c.is_ascii_lowercase());
        if can_continue
            && starts_lower
            && let Some(prev) = joined_lines.last_mut()
        {
            prev.push(' ');
            prev.push_str(l);
        } else {
            joined_lines.push(l.to_string());
            can_continue = true;
        }
    }

    let mut mods = Vec::with_capacity(joined_lines.len());
    for line in &joined_lines {
        mods.push(classify_waystone_mod(
            line,
            &bs,
            &danger_prepared,
            &mut m_buf,
        ));
    }

    if tier == 0 {
        for s in [&header.base, &header.name] {
            if let Some((_, rest)) = s.split_once("Tier ")
                && let Some(v) = parse_leading_f64(rest)
            {
                tier = v.round() as i64;
                break;
            }
        }
    }
    if area_level == 0 && tier > 0 {
        area_level = tier.saturating_add(64);
    }

    // Order bricks first, then warnings, then safe mods
    mods.sort_by_key(|m| m.severity.sort_order());

    let unidentified = is_unidentified_item(raw_text);
    let brick_count = mods
        .iter()
        .filter(|m| m.severity == WaystoneSeverity::Brick)
        .count();
    let warn_count = mods
        .iter()
        .filter(|m| m.severity == WaystoneSeverity::Warn)
        .count();

    let (decision, verdict, summary) = if unidentified {
        (
            SlotDecision::Analyze,
            WaystoneVerdict::Unidentified,
            "Unidentified waystone: identify before running (mods hidden).".to_string(),
        )
    } else if brick_count > 0 {
        (
            SlotDecision::Unusable,
            WaystoneVerdict::BrickReroll,
            format!(
                "{brick_count} brick mod{}{}",
                if brick_count == 1 { "" } else { "s" },
                if warn_count > 0 {
                    format!(" · {warn_count} caution (reroll or skip)")
                } else {
                    " (reroll or skip)".to_string()
                }
            ),
        )
    } else if warn_count > 0 {
        (
            SlotDecision::Analyze,
            WaystoneVerdict::Caution,
            format!(
                "{warn_count} caution mod{} (runnable with care)",
                if warn_count == 1 { "" } else { "s" }
            ),
        )
    } else {
        (
            SlotDecision::Good,
            WaystoneVerdict::SafeToRun,
            "No dangerous mods detected for your build".to_string(),
        )
    };

    let name = if !header.name.is_empty() && !header.base.is_empty() {
        format!("{} ({})", header.name, header.base)
    } else if !header.name.is_empty() {
        header.name.clone()
    } else if tier > 0 {
        format!("Waystone (Tier {tier})")
    } else {
        "Waystone".to_string()
    };

    WaystoneReport {
        name,
        tier,
        area_level,
        item_rarity_pct,
        pack_size_pct,
        waystone_drop_pct,
        decision,
        verdict,
        summary,
        mods,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_waystone_comparison(
    raw_text: &str,
    header: ItemHeader,
    report: WaystoneReport,
    base_stats: HashMap<String, f64>,
    character: CharacterInfo,
    build_file: String,
    build_name: String,
    profile_name: String,
    preset_name: String,
    pinned_stats: Vec<String>,
    sync_info: SyncInfo,
    timestamp: f64,
    elapsed_ms: f64,
) -> ComparisonResult {
    let (score, badge) = if report.verdict == WaystoneVerdict::Unidentified {
        (0.0, "◆ UNIDENTIFIED".to_string())
    } else {
        match report.decision {
            SlotDecision::Good => (100.0, "✓ SAFE TO RUN".to_string()),
            SlotDecision::Analyze => (0.0, "◆ CAUTION".to_string()),
            _ => (-100.0, "✕ BRICK / REROLL".to_string()),
        }
    };

    let mut blockers = Vec::new();
    let mut advice = vec![report.summary.clone()];
    for m in &report.mods {
        if m.severity == WaystoneSeverity::Brick {
            blockers.push(format!(
                "!{}",
                if m.reason.is_empty() {
                    &m.text
                } else {
                    &m.reason
                }
            ));
        } else if m.severity == WaystoneSeverity::Warn {
            blockers.push(if m.reason.is_empty() {
                m.text.clone()
            } else {
                m.reason.clone()
            });
        }
    }
    if report.waystone_drop_pct > 0 || report.item_rarity_pct > 0 || report.pack_size_pct > 0 {
        advice.push(format!(
            "Tier {} (Area {}) · Rarity +{}% · Pack Size +{}% · Waystone Drop +{}%",
            report.tier,
            report.area_level,
            report.item_rarity_pct,
            report.pack_size_pct,
            report.waystone_drop_pct
        ));
    }

    let slot = SlotEvaluation {
        slot: "Waystone".to_string(),
        equipped_name: format!("Tier {} (Area {})", report.tier, report.area_level),
        score,
        verdict: report.verdict.into(),
        badge,
        decision: report.decision,
        blockers,
        advice,
        ..Default::default()
    };

    let item_meta = ItemMeta {
        item_name: report.name.clone(),
        base_name: header.base.clone(),
        item_type: "Waystone".to_string(),
        rarity: header.rarity,
        props: ItemProps {
            mods: report.mods.iter().map(|m| m.text.clone()).collect(),
            ..Default::default()
        },
        ..Default::default()
    };

    ComparisonResult {
        ok: true,
        error: None,
        timestamp,
        elapsed_ms,
        reloaded_build: false,
        build_file,
        build_name,
        profile_name,
        preset_name,
        pinned_stats,
        character,
        item_header: header,
        item_meta,
        candidate_raw: raw_text.to_string(),
        best_slot_index: 0,
        slots: vec![slot],
        base_stats,
        guide_progress: None,
        sync_info,
        waystone: Some(report),
        price: None,
        price_only: false,
        sell_threshold_ex: None,
        sell_hint: None,
        sell_strictness: None,
        archetype_report: None,
        item_demand: None,
        base_craft_hint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_parse::parse_item_header;

    fn armour_build_stats() -> HashMap<String, f64> {
        let mut m = HashMap::new();
        m.insert("Armour".into(), 12000.0);
        m.insert("Evasion".into(), 0.0);
        m.insert("EnergyShield".into(), 0.0);
        m.insert("FireResistOverCap".into(), 30.0);
        m.insert("ColdResistOverCap".into(), 25.0);
        m.insert("LightningResistOverCap".into(), 20.0);
        m.insert("ChaosResist".into(), 10.0);
        m.insert("LifeRegenRecovery".into(), 200.0);
        m.insert("CritExtraDamageReduction".into(), 0.0);
        m
    }

    #[test]
    fn waystone_safe_report() {
        let raw = r#"Item Class: Waystones
Rarity: Rare
Gilded Path
Waystone (Tier 15)
--------
Waystone Tier: 15
Area Level: 79
Item Rarity: +65% (augmented)
Monster Pack Size: +24% (augmented)
Waystone Drop Chance: +180% (augmented)
--------
Item Level: 79
--------
24% increased Magic Monsters
30% increased Rare Monsters
35% increased Gold found in this Area"#;

        let hdr = parse_item_header(raw);
        let rep = evaluate_waystone(raw, &hdr, &armour_build_stats(), &[]);
        assert_eq!(rep.tier, 15);
        assert_eq!(rep.area_level, 79);
        assert_eq!(rep.item_rarity_pct, 65);
        assert_eq!(rep.pack_size_pct, 24);
        assert_eq!(rep.waystone_drop_pct, 180);
        assert_eq!(rep.decision, SlotDecision::Good);
        assert_eq!(rep.verdict, WaystoneVerdict::SafeToRun);
        assert!(
            rep.mods
                .iter()
                .all(|m| m.severity == WaystoneSeverity::Safe)
        );
    }

    #[test]
    fn waystone_caution_report() {
        let raw = r#"Item Class: Waystones
Rarity: Rare
Scorched Trial
Waystone (Tier 14)
--------
Waystone Tier: 14
--------
Monsters deal 25% of Damage as Extra Chaos Damage
Area has patches of Burning Ground
Monsters have 20% increased Attack and Cast Speed"#;

        let hdr = parse_item_header(raw);
        let rep = evaluate_waystone(raw, &hdr, &armour_build_stats(), &[]);
        assert_eq!(rep.decision, SlotDecision::Analyze);
        assert_eq!(rep.verdict, WaystoneVerdict::Caution);
        assert_eq!(
            rep.mods
                .iter()
                .filter(|m| m.severity == WaystoneSeverity::Warn)
                .count(),
            3
        );
    }

    #[test]
    fn waystone_brick_report_and_build_awareness() {
        let raw = r#"Item Class: Waystones
Rarity: Rare
Shattered Vault
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
-14% maximum Player Resistances
Players have 40% less Armour
Monsters Penetrate 25% Elemental Resistances"#;

        let hdr = parse_item_header(raw);
        let rep = evaluate_waystone(raw, &hdr, &armour_build_stats(), &[]);
        assert_eq!(rep.decision, SlotDecision::Unusable);
        assert_eq!(rep.verdict, WaystoneVerdict::BrickReroll);
        assert_eq!(
            rep.mods
                .iter()
                .filter(|m| m.severity == WaystoneSeverity::Brick)
                .count(),
            3
        );

        // On a pure Evasion build (Armour = 0), "Players have 40% less Armour" is safe!
        let mut eva_stats = HashMap::new();
        eva_stats.insert("Armour".into(), 0.0);
        eva_stats.insert("Evasion".into(), 10000.0);
        let armour_only = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nPlayers have 40% less Armour";
        let rep_eva = evaluate_waystone(
            armour_only,
            &parse_item_header(armour_only),
            &eva_stats,
            &[],
        );
        assert_eq!(rep_eva.decision, SlotDecision::Good);

        // User-configured danger_mods overrides even safe mods into brick
        let custom = vec!["less armour".to_string()];
        let rep_custom = evaluate_waystone(
            armour_only,
            &parse_item_header(armour_only),
            &eva_stats,
            &custom,
        );
        assert_eq!(rep_custom.decision, SlotDecision::Unusable);
        assert_eq!(rep_custom.verdict, WaystoneVerdict::BrickReroll);
    }

    #[test]
    fn waystone_minus_max_res_bricks_even_with_high_overcap() {
        let mut stats = HashMap::new();
        stats.insert("Life".into(), 3000.0);
        stats.insert("FireResistOverCap".into(), 60.0);
        stats.insert("ColdResistOverCap".into(), 60.0);
        stats.insert("LightningResistOverCap".into(), 60.0);

        let raw = "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\n-10% maximum Player Resistances";
        let rep = evaluate_waystone(raw, &parse_item_header(raw), &stats, &[]);
        assert_eq!(rep.decision, SlotDecision::Unusable);
        assert_eq!(rep.verdict, WaystoneVerdict::BrickReroll);
        assert_eq!(rep.mods[0].severity, WaystoneSeverity::Brick);

        // Mild -5% max res is warn rather than brick
        let mild = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 5)\n--------\n-5% maximum Player Resistances";
        let rep_mild = evaluate_waystone(mild, &parse_item_header(mild), &stats, &[]);
        assert_eq!(rep_mild.decision, SlotDecision::Analyze);
        assert_eq!(rep_mild.mods[0].severity, WaystoneSeverity::Warn);
    }

    #[test]
    fn waystone_proportional_defences_handle_hybrid_and_leveling_builds() {
        // Endgame hybrid build with 3000 Life and 500 incidental Armour + 500 ES should NOT brick
        let mut hybrid = HashMap::new();
        hybrid.insert("Life".into(), 3000.0);
        hybrid.insert("Armour".into(), 500.0);
        hybrid.insert("PhysicalDamageReduction".into(), 5.0);
        hybrid.insert("EnergyShield".into(), 500.0);
        let ws = "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\nPlayers have 40% less Armour\nPlayers have 40% less Energy Shield";
        let rep_hybrid = evaluate_waystone(ws, &parse_item_header(ws), &hybrid, &[]);
        assert_eq!(rep_hybrid.decision, SlotDecision::Analyze);
        assert!(
            rep_hybrid
                .mods
                .iter()
                .all(|m| m.severity == WaystoneSeverity::Warn)
        );

        // Leveling Lv 22 Warrior (400 Life, 300 Armour -> 0.75 ratio) still bricks on less Armour
        let mut low_war = HashMap::new();
        low_war.insert("Life".into(), 400.0);
        low_war.insert("Armour".into(), 300.0);
        let armour_ws = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nPlayers have 30% less Armour";
        let rep_war = evaluate_waystone(armour_ws, &parse_item_header(armour_ws), &low_war, &[]);
        assert_eq!(rep_war.decision, SlotDecision::Unusable);
        assert_eq!(rep_war.verdict, WaystoneVerdict::BrickReroll);
    }

    #[test]
    fn waystone_unidentified_is_never_safe_to_run() {
        let raw = r#"Item Class: Waystones
Rarity: Rare
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
Unidentified"#;
        let hdr = parse_item_header(raw);
        let rep = evaluate_waystone(raw, &hdr, &armour_build_stats(), &[]);
        assert_eq!(rep.decision, SlotDecision::Analyze);
        assert_eq!(rep.verdict, WaystoneVerdict::Unidentified);
        assert_ne!(rep.verdict, WaystoneVerdict::SafeToRun);

        let cmp = build_waystone_comparison(
            raw,
            hdr,
            rep,
            HashMap::new(),
            CharacterInfo::default(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
            SyncInfo::default(),
            0.0,
            0.0,
        );
        assert_eq!(cmp.slots[0].decision, SlotDecision::Analyze);
        assert!(cmp.slots[0].badge.contains("UNIDENTIFIED"));
    }

    #[test]
    fn waystone_defensive_crit_not_bricked_and_new_mod_variants_handled() {
        let raw = r#"Item Class: Waystones
Rarity: Rare
Stone Bastion
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
Monsters take 35(30-40)% reduced Extra Damage from Critical Hits (desecrated)
Monsters have +30(25-35)% to Maximum Elemental Resistances (mutated)
(Monster Damage and Life are scaled by Waystone Tier)"#;
        let hdr = parse_item_header(raw);
        let rep = evaluate_waystone(raw, &hdr, &armour_build_stats(), &[]);
        assert_eq!(
            rep.decision,
            SlotDecision::Good,
            "defensive crit and monster max res should not brick"
        );
        assert_eq!(
            rep.mods.len(),
            2,
            "reminder line in parens should be skipped"
        );
        assert!(!rep.mods[0].text.contains("(desecrated)"));
        assert!(!rep.mods[1].text.contains("(mutated)"));

        // Offensive monster crit still bricks when Crit DR < 50%
        let crit_ws = "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\nMonsters have 300% increased Critical Hit Chance";
        let rep_crit = evaluate_waystone(
            crit_ws,
            &parse_item_header(crit_ws),
            &armour_build_stats(),
            &[],
        );
        assert_eq!(rep_crit.decision, SlotDecision::Unusable);
        assert_eq!(rep_crit.mods[0].severity, WaystoneSeverity::Brick);

        // Less maximum energy shield & less defences
        let mut es_stats = HashMap::new();
        es_stats.insert("Life".into(), 1.0);
        es_stats.insert("EnergyShield".into(), 6000.0);
        let es_ws = "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\nPlayers have 40% less Maximum Energy Shield\nPlayers have 30% less Defences";
        let rep_es = evaluate_waystone(es_ws, &parse_item_header(es_ws), &es_stats, &[]);
        assert_eq!(rep_es.decision, SlotDecision::Unusable);
        assert_eq!(
            rep_es
                .mods
                .iter()
                .filter(|m| m.severity == WaystoneSeverity::Brick)
                .count(),
            2
        );

        // Less block warns even when base_stats is empty
        let block_ws = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nPlayers have 40% less Block Chance";
        let rep_block =
            evaluate_waystone(block_ws, &parse_item_header(block_ws), &HashMap::new(), &[]);
        assert_eq!(rep_block.decision, SlotDecision::Analyze);
        assert_eq!(rep_block.mods[0].severity, WaystoneSeverity::Warn);
    }

    #[test]
    fn huge_waystone_tier_saturates_area_level_without_overflow() {
        let raw = "\
Item Class: Waystones
Rarity: Rare
Waystone (Tier 99999999999999999999)
--------
Waystone Tier: 99999999999999999999";
        let hdr = parse_item_header(raw);
        let rep = evaluate_waystone(raw, &hdr, &HashMap::new(), &[]);
        assert_eq!(rep.area_level, i64::MAX);
    }

    #[test]
    fn r08_combined_all_defences_wrapped_lines_poe2_1_0_mods_ci_chaos_pen_and_metadata() {
        // R08-01 (P1): "Players have 40% less Armour, Evasion and Energy Shield" must brick pure ES
        // and pure Evasion builds instead of hitting single-stat `less armour` -> safe!
        let mut ci_stats = HashMap::new();
        ci_stats.insert("Life".into(), 1.0);
        ci_stats.insert("EnergyShield".into(), 7500.0);
        ci_stats.insert("EnergyShieldRecharge".into(), 1200.0);
        ci_stats.insert("Armour".into(), 0.0);
        ci_stats.insert("ChaosResist".into(), 100.0);

        let all_def_ws = "\
Item Class: Waystones
Rarity: Rare
Waystone (Tier 15)
--------
Waystone Tier: 15
Magic Monsters: +24% (augmented)
Rare Monsters: +30% (augmented)
Gold Found: +35% (augmented)
Experience Gain: +15% (augmented)
--------
Players have 40% less Armour, Evasion and Energy Shield
Monsters Penetrate 25% Chaos Resistance
Area has patches of Desecrated Ground
Monsters Poison on Hit
Players are Marked for Death for 10 seconds
after killing a Rare or Unique Monster
Players deal no Damage for 3 out of every 10 seconds
Players have 40% slower start of Energy Shield Recharge
+5% maximum Player Resistances
Area has chained altars";

        let rep = evaluate_waystone(all_def_ws, &parse_item_header(all_def_ws), &ci_stats, &[]);
        assert_eq!(rep.decision, SlotDecision::Unusable);
        // R08-14: header metadata lines skipped (only 9 real mods, with 2 wrapped lines joined!)
        assert_eq!(rep.mods.len(), 9, "got mods: {:?}", rep.mods);
        // R08-01: less Armour, Evasion and Energy Shield bricks pure ES build
        assert!(rep.mods.iter().any(
            |m| m.text.contains("less Armour, Evasion and Energy Shield")
                && m.severity == WaystoneSeverity::Brick
        ));
        // R08-05: wrapped "Marked for Death ... after killing ..." joined & bricked
        assert!(rep.mods.iter().any(|m| m.text.contains("Marked for Death")
            && m.text.contains("after killing")
            && m.severity == WaystoneSeverity::Brick));
        // R08-05: no damage for 3 bricks, slower ES recharge bricks ES build
        assert!(
            rep.mods.iter().any(
                |m| m.text.contains("no Damage for 3") && m.severity == WaystoneSeverity::Brick
            )
        );
        assert!(rep.mods.iter().any(
            |m| m.text.contains("slower start of Energy Shield Recharge")
                && m.severity == WaystoneSeverity::Brick
        ));
        // R08-05: CI (chaos_res >= 99.5) safely ignores Chaos Pen, Desecrated Ground, Poison on Hit
        assert!(rep.mods.iter().any(
            |m| m.text.contains("Penetrate 25% Chaos") && m.severity == WaystoneSeverity::Safe
        ));
        assert!(
            rep.mods
                .iter()
                .any(|m| m.text.contains("Desecrated Ground")
                    && m.severity == WaystoneSeverity::Safe)
        );
        assert!(
            rep.mods
                .iter()
                .any(|m| m.text.contains("Poison on Hit") && m.severity == WaystoneSeverity::Safe)
        );
        // R08-05: positive +5% max res and unrelated "chained" are safe
        assert!(
            rep.mods
                .iter()
                .any(|m| m.text.contains("+5% maximum") && m.severity == WaystoneSeverity::Safe)
        );
        assert!(
            rep.mods
                .iter()
                .any(|m| m.text.contains("chained altars") && m.severity == WaystoneSeverity::Safe)
        );
    }

    #[test]
    fn r9_7b_ci_build_ignores_extra_chaos_damage_even_when_chaos_res_is_zero() {
        let mut ci_stats = HashMap::new();
        ci_stats.insert("ChaosInoculation".to_string(), 1.0);
        ci_stats.insert("Life".to_string(), 1.0);
        ci_stats.insert("EnergyShield".to_string(), 6500.0);
        ci_stats.insert("ChaosResist".to_string(), 0.0);

        let ws = "\
Item Class: Waystones
Rarity: Rare
Blighted Path
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
Monsters gain 25% of Damage as Extra Chaos Damage";
        let rep = evaluate_waystone(ws, &parse_item_header(ws), &ci_stats, &[]);
        assert_eq!(rep.mods.len(), 1);
        assert_eq!(rep.mods[0].severity, WaystoneSeverity::Safe);
        assert!(
            rep.mods[0].reason.contains("Chaos Inoculation"),
            "unexpected reason: {}",
            rep.mods[0].reason
        );
    }
}
