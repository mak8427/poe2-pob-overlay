use super::affix_humanize::{
    RES_ALL_ELE, RES_CHAOS, RES_COLD, RES_FIRE, RES_LIGHT, extract_resist_mask, line_is_armour_mod,
    line_is_block_chance_mod, line_is_crit_chance_mod, line_is_crit_damage_mod,
    line_is_dot_damage_mod, line_is_gain_extra_damage_mod, line_is_skill_level_mod,
    line_is_stun_mod, normalize_pob_slot_str,
};
use super::{
    BuildSnapshotLite, ParsedGuide, ResolvedGemMeta, ResolvedNodeMeta, humanize_gem_id,
    with_lowercase,
};
use poe2_core::text::contains_ascii_ci;
use poe2_core::types::{
    GuideItemMatch, GuidePassiveNode, GuideProgress, GuideSkillCheck, GuideSkillGroupCheck,
    ItemMeta,
};
use std::collections::HashMap;
use std::fmt::Write as _;

pub fn pick_stage_index(
    guide: &ParsedGuide,
    char_level: i64,
    override_stage: Option<usize>,
) -> usize {
    if let Some(idx) = override_stage
        && idx < guide.stages.len()
    {
        return idx;
    }
    if char_level > 0 {
        // Prefer the narrowest / most-specific matching level range (e.g. "Pinnacle (91-100)"
        // beats catch-all "Endgame (65-100)" or "Overview (1-100)").
        if let Some((best_i, _)) = guide
            .stages
            .iter()
            .enumerate()
            .filter(|(_, st)| char_level >= st.min_level && char_level <= st.max_level)
            .min_by_key(|(i, st)| (st.max_level.saturating_sub(st.min_level), *i))
        {
            return best_i;
        }
        // Fallback to closest stage range if char_level lands in a gap between non-contiguous stages.
        if let Some((best_i, _)) = guide.stages.iter().enumerate().min_by_key(|(_, st)| {
            if char_level < st.min_level {
                st.min_level - char_level
            } else {
                char_level - st.max_level
            }
        }) {
            return best_i;
        }
    }
    0
}

pub fn compute_guide_progress(
    guide: &ParsedGuide,
    snap: &BuildSnapshotLite,
    stage_idx: usize,
    node_meta: &HashMap<i64, ResolvedNodeMeta>,
    gem_meta: &HashMap<String, ResolvedGemMeta>,
) -> GuideProgress {
    let stage = guide.stages.get(stage_idx).or_else(|| guide.stages.first());
    let Some(st) = stage else {
        return GuideProgress::default();
    };

    let mut allocated_in_stage = 0usize;
    let mut next_nodes = Vec::new();
    for &nid in &st.passive_order {
        if snap.allocated_node_ids.contains(&nid) {
            allocated_in_stage += 1;
        } else if next_nodes.len() < 8 {
            if let Some(m) = node_meta.get(&nid) {
                next_nodes.push(GuidePassiveNode {
                    id: m.id,
                    name: m.name.clone(),
                    node_type: m.node_type.clone(),
                    stats: m.stats.clone(),
                });
            } else {
                next_nodes.push(GuidePassiveNode {
                    id: nid,
                    name: format!("Node #{nid}"),
                    node_type: "Small".into(),
                    stats: Vec::new(),
                });
            }
        }
    }

    let mut skill_groups = Vec::new();
    for grp in &st.skill_groups {
        let active_name = gem_meta
            .get(&grp.active_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| humanize_gem_id(&grp.active_id));
        let active_eq = is_gem_equipped(snap, &grp.active_id, &active_name);
        let supports = grp
            .support_ids
            .iter()
            .map(|sid| {
                let sname = gem_meta
                    .get(sid)
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| humanize_gem_id(sid));
                let eq = is_gem_equipped(snap, sid, &sname);
                GuideSkillCheck {
                    name: sname,
                    is_support: true,
                    equipped: eq,
                }
            })
            .collect();
        skill_groups.push(GuideSkillGroupCheck {
            active_name,
            active_equipped: active_eq,
            supports,
        });
    }

    GuideProgress {
        guide_title: guide.title.clone(),
        provider: guide.provider.clone(),
        source_url: guide.source_url.clone(),
        stage_names: guide.stages.iter().map(|s| s.name.clone()).collect(),
        active_stage_index: stage_idx,
        active_stage_name: st.name.clone(),
        allocated_in_stage,
        total_in_stage: st.passive_order.len(),
        next_nodes,
        skill_groups,
        slot_target_affixes: st.slot_affixes.clone(),
        notes: st.notes.clone(),
    }
}

pub(super) fn is_gem_equipped(snap: &BuildSnapshotLite, raw_id: &str, name: &str) -> bool {
    let id_t = raw_id.trim();
    if !id_t.is_empty() && with_lowercase(id_t, |idl| snap.equipped_gem_ids_lower.contains(idl)) {
        return true;
    }
    let name_t = name.trim();
    if name_t.is_empty() {
        return false;
    }
    with_lowercase(name_t, |nl| {
        let nl_nosup = nl.trim_end_matches(" support").trim();
        if nl_nosup.is_empty() {
            return false;
        }
        if snap.equipped_gem_names_lower.contains(nl)
            || snap.equipped_gem_names_lower.contains(nl_nosup)
        {
            return true;
        }
        snap.equipped_gem_names_lower.iter().any(|g| {
            let g_nosup = g.trim_end_matches(" support").trim();
            g == nl
                || g_nosup == nl_nosup
                || (nl_nosup.len() >= 3
                    && g.starts_with(nl_nosup)
                    && g.as_bytes().get(nl_nosup.len()) == Some(&b' '))
        })
    })
}

fn push_joined_prefix(out: &mut String, items: &[String], max_count: usize) {
    for (idx, item) in items.iter().take(max_count).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(item);
    }
}

pub fn evaluate_item_against_guide(
    guide: &ParsedGuide,
    stage_idx: usize,
    slot: &str,
    item_meta: &ItemMeta,
) -> Option<GuideItemMatch> {
    let st = guide.stages.get(stage_idx)?;
    let norm_slot = normalize_pob_slot_str(slot);
    let targets = st.slot_affixes.get(norm_slot)?;
    if targets.is_empty() {
        return None;
    }

    // Lowercase, split, and filter downside mods ONCE per item instead of once per target!
    let mut pos_lines: Vec<String> = Vec::with_capacity(item_meta.props.mods.len());
    let mut resist_union: u8 = 0;
    for raw_mod in &item_meta.props.mods {
        for sub in raw_mod.lines() {
            let trimmed = sub.trim();
            if trimmed.is_empty() {
                continue;
            }
            let low = trimmed.to_lowercase();
            if !poe2_core::affix::is_downside_mod(&low) {
                resist_union |= extract_resist_mask(&low);
                pos_lines.push(low);
            }
        }
    }

    let mut matched = Vec::with_capacity(targets.len());
    let mut missing = Vec::with_capacity(targets.len());
    for target in targets {
        let hit = if let Some(uname) = target.strip_prefix("Unique: ") {
            if uname.is_ascii() && item_meta.item_name.is_ascii() {
                with_lowercase(uname, |u_low| {
                    contains_ascii_ci(&item_meta.item_name, u_low)
                })
            } else {
                item_meta
                    .item_name
                    .to_lowercase()
                    .contains(&uname.to_lowercase())
            }
        } else {
            item_has_affix_preparsed(&pos_lines, resist_union, item_meta, target)
        };
        if hit {
            matched.push(target.clone());
        } else {
            missing.push(target.clone());
        }
    }

    let pct = ((matched.len() as f64 / targets.len() as f64) * 100.0).round() as i64;
    let mut summary = String::with_capacity(96);
    if matched.is_empty() {
        let _ = write!(summary, "0/{} {} goals (", targets.len(), st.name);
        push_joined_prefix(&mut summary, targets, 3);
        summary.push(')');
    } else if missing.is_empty() {
        let _ = write!(
            summary,
            "Perfect match ({}/{}) for {}!",
            matched.len(),
            targets.len(),
            st.name
        );
    } else {
        let _ = write!(summary, "Matches {}/{} (", matched.len(), targets.len());
        push_joined_prefix(&mut summary, &matched, 3);
        summary.push_str(") · wants ");
        push_joined_prefix(&mut summary, &missing, 2);
    }

    Some(GuideItemMatch {
        guide_name: guide.title.clone(),
        stage_name: st.name.clone(),
        slot_priorities: targets.clone(),
        matched_affixes: matched,
        missing_affixes: missing,
        match_pct: pct,
        summary,
    })
}

pub(super) fn item_has_affix_preparsed(
    pos_lines: &[String],
    resist_union: u8,
    meta: &ItemMeta,
    target: &str,
) -> bool {
    let is_minion_line =
        |l: &str| l.contains("minions ") || l.contains("minion ") || l.contains("your minions");
    let any_player_contains = |needle: &str| {
        pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && l.contains(needle))
    };
    let any_player_line =
        |pred: fn(&str) -> bool| pos_lines.iter().any(|l| !is_minion_line(l) && pred(l));
    let is_all_skills = |l: &str| l.contains("all skills") || l.contains("all skill gems");

    match target {
        "Maximum Life" => any_player_contains("maximum life"),
        "Maximum Mana" => any_player_contains("maximum mana"),
        "Armour" => meta.props.armour > 0.0 || any_player_line(line_is_armour_mod),
        "Armour applies to Ele" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && line_is_armour_mod(l) && l.contains("elemental")),
        "Block Chance" => {
            meta.props.block_chance > 0.0 || any_player_line(line_is_block_chance_mod)
        }
        "Deflection" => any_player_contains("deflect"),
        "Movement Speed" => any_player_contains("movement speed"),
        "Fire Resistance" => (resist_union & (RES_FIRE | RES_ALL_ELE)) != 0,
        "Cold Resistance" => (resist_union & (RES_COLD | RES_ALL_ELE)) != 0,
        "Lightning Resistance" => (resist_union & (RES_LIGHT | RES_ALL_ELE)) != 0,
        "Chaos Resistance" => (resist_union & RES_CHAOS) != 0,
        "Elemental Resistances" => {
            (resist_union & (RES_ALL_ELE | RES_FIRE | RES_COLD | RES_LIGHT)) != 0
        }
        "Spirit" => {
            contains_ascii_ci(&meta.item_type, "sceptre")
                || contains_ascii_ci(&meta.base_name, "sceptre")
                || any_player_contains("spirit")
        }
        "Charm Slots" => any_player_contains("charm slot"),
        "Energy Shield" => meta.props.energy_shield > 0.0 || any_player_contains("energy shield"),
        "Evasion" => meta.props.evasion > 0.0 || any_player_contains("evasion"),
        "Attack Speed" => pos_lines.iter().any(|l| {
            !is_minion_line(l) && (l.contains("attack speed") || l.contains("skill speed"))
        }),
        "Cast Speed" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && (l.contains("cast speed") || l.contains("skill speed"))),
        "Cooldown Recovery" => any_player_contains("cooldown recovery"),
        "Projectile Speed" => any_player_contains("projectile speed"),
        "Critical Chance" => any_player_line(line_is_crit_chance_mod),
        "Critical Damage" => any_player_line(line_is_crit_damage_mod),
        "Accuracy" => any_player_contains("accuracy"),
        "Physical Damage" => meta.props.phys_dps > 0.0 || any_player_contains("physical damage"),
        "Elemental Damage" => {
            meta.props.ele_dps > 0.0
                || pos_lines.iter().any(|l| {
                    !is_minion_line(l)
                        && (l.contains("fire damage")
                            || l.contains("cold damage")
                            || l.contains("lightning damage")
                            || l.contains("elemental damage"))
                })
        }
        "Spell Damage" => any_player_contains("spell damage"),
        "Minion Damage" => pos_lines.iter().any(|l| {
            l.contains("minion") && (l.contains("damage") || l.contains("attack and cast speed"))
        }),
        "Damage over Time" => any_player_line(line_is_dot_damage_mod),
        "Gain Extra Damage" => any_player_line(line_is_gain_extra_damage_mod),
        "+Melee Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("melee") || is_all_skills(l))),
        "+Spell Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("spell") || is_all_skills(l))),
        "+Minion Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("minion") || is_all_skills(l))),
        "+Projectile Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("projectile") || is_all_skills(l))),
        "+Skill Levels" => pos_lines.iter().any(|l| line_is_skill_level_mod(l)),
        "Strength" => pos_lines.iter().any(|l| {
            !is_minion_line(l) && (l.contains("strength") || l.contains("all attributes"))
        }),
        "Dexterity" => pos_lines.iter().any(|l| {
            !is_minion_line(l) && (l.contains("dexterity") || l.contains("all attributes"))
        }),
        "Intelligence" => pos_lines.iter().any(|l| {
            !is_minion_line(l) && (l.contains("intelligence") || l.contains("all attributes"))
        }),
        "All Attributes" => any_player_contains("all attributes"),
        "Light Radius" => any_player_contains("light radius"),
        "Life Regen" => pos_lines.iter().any(|l| {
            !is_minion_line(l)
                && (l.contains("regenerate") || l.contains("life regeneration"))
                && l.contains("life")
        }),
        "Life Leech" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && l.contains("leech") && l.contains("life")),
        "Mana Regen" => pos_lines.iter().any(|l| {
            !is_minion_line(l)
                && (l.contains("mana regeneration")
                    || (l.contains("regenerate") && l.contains("mana")))
        }),
        "Mana Leech" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && l.contains("leech") && l.contains("mana")),
        "Recoup" => any_player_contains("recoup"),
        "Item Rarity" => any_player_contains("rarity of items"),
        "Area of Effect" => any_player_contains("area of effect"),
        "Thorns" => any_player_contains("thorns"),
        "Stun" => any_player_line(line_is_stun_mod),
        other => with_lowercase(other, |needle| {
            if needle.contains('\n') {
                pos_lines.join("\n").contains(needle)
            } else {
                pos_lines.iter().any(|l| l.contains(needle))
            }
        }),
    }
}
