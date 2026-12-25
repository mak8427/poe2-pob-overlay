//! Instant (`< 0.5 ms`) White / Magic / Rare base & `iLvl 81/82` crafting breakpoint evaluator.
//!
//! Works with zero startup overhead: uses `CraftPool` data-driven tier unlocks when loaded,
//! and cleanly falls back to verified PoE 2 1.0 iLvl breakpoints when `CraftPool` is not yet loaded.
//!
//! Designed to stay quiet on low-iLvl vendor junk and surface crisp gamer-English callouts only
//! for real crafting bases (`CRAFT BASE!`), high-tier 1–2 mod Magic canvases (`MAGIC CANVAS`),
//! Fracture targets (`FRACTURE BAIT`), near-miss iLvl warnings, and Unidentified Drop-Tier notes.

use crate::craft::data::{CraftPool, EligibleMod, ModPoolKind};
use crate::craft::item_state::{CraftItemState, ItemRarity};
use crate::craft::rules::evaluate_fracturing_orb;
use crate::types::BaseCraftHint;

struct BreakpointDef {
    ilvl: u8,
    label: &'static str,
}

/// Evaluates an already-parsed `CraftItemState` into a `crate::types::BaseCraftHint`.
pub fn evaluate_base_craft_hint(
    state: &CraftItemState,
    pool: Option<&CraftPool>,
) -> BaseCraftHint {
    evaluate_base_craft_hint_with_eligible(state, pool, None)
}

/// Evaluates an already-parsed `CraftItemState` reusing a precomputed `ilvl = 100` eligible mod
/// slice (avoiding a duplicate `eligible_mods_for_item` scan inside `CraftService`).
pub(crate) fn evaluate_base_craft_hint_with_eligible(
    state: &CraftItemState,
    pool: Option<&CraftPool>,
    precomputed_ilvl100: Option<&[EligibleMod<'_>]>,
) -> BaseCraftHint {
    let ilvl = state.ilvl as i64;

    // Unidentified Drop Tier `(Tier N)` clarity note (separate from mod iLvl!).
    let drop_tier_note = if state.unidentified {
        state.drop_tier.map(|tier| {
            if state.ilvl > 0 {
                format!(
                    "Drop Tier (Tier {tier}) only improves the starting mods on ID — future crafting always uses Item Level (iLv {}).",
                    state.ilvl
                )
            } else {
                format!(
                    "Drop Tier (Tier {tier}) only improves the starting mods on ID — future crafting always uses Item Level."
                )
            }
        })
    } else {
        None
    };

    // Never call out Unique / Currency / Corrupted / Mirrored / Sanctified items as craft bases,
    // and return `drop_tier_note: None` when corrupted / mirrored / sanctified.
    if state.corrupted
        || state.mirrored
        || state.sanctified
        || matches!(
            state.rarity,
            ItemRarity::Unique | ItemRarity::Currency | ItemRarity::Unknown
        )
    {
        return BaseCraftHint {
            badge: String::new(),
            headline: String::new(),
            ilvl,
            worth_crafting: false,
            unlocked_highlights: Vec::new(),
            missed_breakpoints: Vec::new(),
            drop_tier_note: if state.corrupted || state.mirrored || state.sanctified {
                None
            } else {
                drop_tier_note
            },
        };
    }

    let is_warstaff = is_warstaff_state(state);
    let is_ilvl_80_class = is_ilvl_80_endgame_class(state, is_warstaff);
    let special_base_note = special_high_demand_base_note(state);
    let (mut unlocked, mut missed) = evaluate_ilvl_breakpoints(
        state,
        pool,
        precomputed_ilvl100,
        is_warstaff,
        is_ilvl_80_class,
    );

    // Check Magic Canvas (1–2 mod high-tier Magic starter ready for Greater Essence / Regal)
    let is_magic_canvas = state.rarity == ItemRarity::Magic
        && (1..=2).contains(&state.explicit_mods.len())
        && has_high_tier_jackpot_mod_with_eligible(state, precomputed_ilvl100)
        && state.ilvl >= 75;

    // Check Fracture Bait (Rare with 4+ mods or 3 + unrevealed Desecrated and a jackpot mod)
    let frac = evaluate_fracturing_orb(state);
    let is_fracture_bait = state.rarity == ItemRarity::Rare
        && frac.eligible
        && has_high_tier_jackpot_mod_with_eligible(state, precomputed_ilvl100)
        && state.ilvl >= 78;

    let is_endgame_base = state.ilvl >= 81
        || (state.ilvl >= 80 && is_ilvl_80_class)
        || special_base_note.is_some();

    // Suppress noisy badges on low-iLvl vendor junk!
    if !is_magic_canvas && !is_fracture_bait && !is_endgame_base && missed.is_empty() && drop_tier_note.is_none() {
        return BaseCraftHint {
            badge: String::new(),
            headline: String::new(),
            ilvl,
            worth_crafting: false,
            unlocked_highlights: Vec::new(),
            missed_breakpoints: Vec::new(),
            drop_tier_note: None,
        };
    }

    if let Some(note) = special_base_note {
        unlocked.insert(0, note.to_string());
    }

    // Deduplicate while preserving order
    dedup_preserve_order(&mut unlocked);
    dedup_preserve_order(&mut missed);

    let (badge, headline, worth_crafting) = if is_magic_canvas {
        (
            "MAGIC CANVAS".to_string(),
            format!(
                "iLv {} {} — strong Magic starter (ready for Greater Essence / Regal)",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if is_fracture_bait {
        let odds = if frac.uses_unrevealed_desecrated_trick {
            "1/3 odds w/ unrevealed Desecrated"
        } else {
            "Fracturing Orb candidate"
        };
        (
            "FRACTURE BAIT".to_string(),
            format!(
                "iLv {} {} — top-tier roll ({odds})",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if !unlocked.is_empty() && is_endgame_base {
        let top = unlocked.first().cloned().unwrap_or_default();
        (
            "CRAFT BASE!".to_string(),
            format!("iLv {} {} — unlocks {top}", state.ilvl, state.base_name),
            true,
        )
    } else if !missed.is_empty() {
        let miss = missed[0].clone();
        (
            String::new(),
            miss,
            false,
        )
    } else if let Some(ref dt_note) = drop_tier_note {
        (
            String::new(),
            dt_note.clone(),
            state.ilvl >= 79,
        )
    } else {
        (String::new(), String::new(), false)
    };

    BaseCraftHint {
        badge,
        headline,
        ilvl,
        worth_crafting,
        unlocked_highlights: unlocked,
        missed_breakpoints: missed,
        drop_tier_note,
    }
}

/// Convenience helper that parses raw clipboard text and evaluates its `BaseCraftHint`.
///
/// Fast-paths low-iLvl items (`ilvl < 75`) without running pool-backed explicit mod / rune
/// resolution, since neither breakpoint evaluation nor Magic Canvas / Fracture Bait can trigger
/// below iLvl 75.
pub fn evaluate_base_craft_hint_raw(
    raw_text: &str,
    pool: Option<&CraftPool>,
) -> BaseCraftHint {
    let quick_ilvl = quick_extract_ilvl(raw_text);
    let parse_pool = if quick_ilvl.is_some_and(|v| v > 0 && v < 75) {
        None
    } else {
        pool
    };
    let state = CraftItemState::parse(raw_text, parse_pool);
    evaluate_base_craft_hint(&state, parse_pool)
}

fn quick_extract_ilvl(raw_text: &str) -> Option<u8> {
    for line in raw_text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Item Level:") {
            let digits: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            return digits.parse::<u8>().ok();
        }
    }
    None
}

fn is_warstaff_state(state: &CraftItemState) -> bool {
    let base_low = state.base_name.to_ascii_lowercase();
    state.item_type == "Quarterstaff"
        || state.effective_tags.contains("warstaff")
        || base_low.contains("quarterstaff")
}

fn is_ilvl_80_endgame_class(state: &CraftItemState, is_warstaff: bool) -> bool {
    matches!(state.item_type.as_str(), "Body Armour" | "Wand")
        || (state.item_type == "Staff" && !is_warstaff)
}

fn evaluate_ilvl_breakpoints(
    state: &CraftItemState,
    pool: Option<&CraftPool>,
    precomputed_ilvl100: Option<&[EligibleMod<'_>]>,
    is_warstaff: bool,
    is_ilvl_80_class: bool,
) -> (Vec<String>, Vec<String>) {
    let mut unlocked = Vec::new();
    let mut missed = Vec::new();

    // 1. Always evaluate curated high-signal PoE 2 1.0 breakpoints for this item type.
    let curated = curated_breakpoints_for_state(state, is_warstaff);
    let min_miss_ilvl: u8 = if is_ilvl_80_class { 76 } else { 78 };
    for bp in curated {
        if state.ilvl >= bp.ilvl {
            unlocked.push(format!("iLv {} ({})", bp.ilvl, bp.label));
        } else if state.ilvl + 2 >= bp.ilvl && state.ilvl >= min_miss_ilvl {
            let diff = bp.ilvl - state.ilvl;
            missed.push(format!(
                "iLv {} — {diff} short of {} (iLv {})",
                state.ilvl, bp.label, bp.ilvl
            ));
        }
    }

    // 2. When CraftPool is loaded AND `ilvl >= min_miss_ilvl`, enrich with exact top-tier
    //    iLvl 80/81/82 unlocks on this exact base! (Zero pool scan on low-iLvl items!)
    if state.ilvl >= min_miss_ilvl
        && (precomputed_ilvl100.is_some() || pool.is_some())
    {
        let min_top_lvl: u8 = if is_ilvl_80_class { 80 } else { 81 };
        let owned_top;
        let all_top: &[EligibleMod<'_>] = if let Some(pre) = precomputed_ilvl100 {
            pre
        } else {
            let p = pool.unwrap();
            let tag_refs = state.effective_tag_refs();
            owned_top = p.eligible_mods_for_item(&tag_refs, 100, &[ModPoolKind::Item], None, true);
            &owned_top
        };
        let mut exact_top: Vec<(u8, String)> = all_top
            .iter()
            .filter(|em| {
                em.mod_entry.pool == ModPoolKind::Item
                    && em.tier_rank == 1
                    && em.mod_entry.level >= min_top_lvl
            })
            .map(|em| {
                (
                    em.mod_entry.level,
                    compact_mod_highlight(em.mod_entry.primary_stat()),
                )
            })
            .collect();
        exact_top.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        exact_top.dedup();

        for (req_lvl, label) in exact_top.into_iter().take(4) {
            if state.ilvl >= req_lvl {
                if unlocked.len() < 4 {
                    unlocked.push(format!("iLv {req_lvl} ({label})"));
                }
            } else if state.ilvl + 2 >= req_lvl && state.ilvl >= min_miss_ilvl && missed.len() < 3 {
                let diff = req_lvl - state.ilvl;
                missed.push(format!(
                    "iLv {} — {diff} short of {label} (iLv {req_lvl})",
                    state.ilvl
                ));
            }
        }
    }

    (unlocked, missed)
}

fn curated_breakpoints_for_state(
    state: &CraftItemState,
    is_warstaff: bool,
) -> &'static [BreakpointDef] {
    if is_warstaff {
        return &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 170–179% Phys",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+5 Melee Skills & T1 Flat Ele",
            },
        ];
    }
    match state.item_type.as_str() {
        "Wand" => &[
            BreakpointDef {
                ilvl: 80,
                label: "T1 Spell / Extra Damage & Cast Speed",
            },
            BreakpointDef {
                ilvl: 75,
                label: "+4 Ele Spell Skills",
            },
        ],
        "Staff" => &[
            BreakpointDef {
                ilvl: 80,
                label: "T1 Spell / Extra Damage & Cast Speed",
            },
            BreakpointDef {
                ilvl: 78,
                label: "+5 Ele Spell Skills",
            },
        ],
        "Sceptre" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 Spirit / Presence Damage",
            },
            BreakpointDef {
                ilvl: 78,
                label: "+4 Minion Skills",
            },
        ],
        "Boots" => &[
            BreakpointDef {
                ilvl: 82,
                label: "35% Move Speed & T1 41–45% Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Chaos Res",
            },
        ],
        "Bow" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 170–179% Phys & Additional Arrow",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+4 Proj Skills & T1 Flat Ele",
            },
        ],
        "Crossbow" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 170–179% Phys & +2 Bolts",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+5 Proj Skills & T1 Flat Ele",
            },
        ],
        "Two Hand Mace" | "Two Hand Sword" | "Two Hand Axe" | "Quarterstaff" | "Talisman" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 170–179% Phys",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+5 Melee Skills & T1 Flat Ele",
            },
        ],
        "One Hand Mace" | "One Hand Sword" | "One Hand Axe" | "Spear" | "Dagger" | "Claw"
        | "Flail" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 170–179% Phys",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+4 Melee Skills & T1 Flat Ele",
            },
        ],
        "Body Armour" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Ele Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Chaos Res & Armour-to-Ele / Deflection",
            },
            BreakpointDef {
                ilvl: 80,
                label: "T1 225–250 Life",
            },
        ],
        "Helmet" | "Gloves" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Ele Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Chaos Res & T1 +34–36 Attribute",
            },
        ],
        "Shield" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Ele Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+3% Max Res & T1 Chaos Res",
            },
        ],
        "Focus" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Ele Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Chaos Res & ES Recharge",
            },
        ],
        "Amulet" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Res, T1 All Attr & T1 Mana",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Chaos Res",
            },
        ],
        "Ring" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Ele Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Chaos Res",
            },
        ],
        "Belt" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 41–45% Ele Res",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 +34–36 Str, Chaos Res & Flask/Charm",
            },
        ],
        "Quiver" => &[
            BreakpointDef {
                ilvl: 82,
                label: "T1 Projectile Speed",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Bow Damage",
            },
        ],
        _ => &[],
    }
}

fn special_high_demand_base_note(state: &CraftItemState) -> Option<&'static str> {
    let base_low = state.base_name.to_ascii_lowercase();

    // Chance-base notes apply strictly to Normal (white) bases!
    if state.rarity == ItemRarity::Normal {
        match base_low.as_str() {
            "stellar amulet" => return Some("High-demand Chance / All-Attributes base"),
            "heavy belt" => return Some("High-demand Chance / Strength Belt base"),
            "sapphire ring" => return Some("High-demand Chance / Cold Res Ring base"),
            _ => {}
        }
    }

    // Crafting-base notes require endgame item level (>= 78).
    if state.ilvl < 78 {
        return None;
    }

    match base_low.as_str() {
        "dusk ring" | "dusk amulet" => Some("4P/2S asymmetric crafting base"),
        "gloam ring" | "gloam amulet" => Some("2P/4S asymmetric crafting base"),
        "penumbra ring" | "penumbra amulet" => Some("5P/1S asymmetric crafting base"),
        "tenebrous ring" | "tenebrous amulet" => Some("1P/5S asymmetric crafting base"),
        "breach ring" => Some("40% Max Quality Catalyst base"),
        "refined breach ring" => Some("45% Max Quality Catalyst base"),
        "amethyst ring" => Some("Chaos Resistance implicit base"),
        "solar amulet" => Some("Spirit implicit Amulet base"),
        "biostatic ring" => Some("+1% All Max Resistance implicit base"),
        "primordial wand" | "dueling wand" | "withered wand" | "attuned wand"
        | "siphoning wand" => Some("Top caster Wand base"),
        "dualstring bow" | "gemini bow" => Some("Additional-Arrow crafting Bow base"),
        _ => None,
    }
}

fn is_dead_or_junk_jackpot_mod(group_low: &str, line_low: &str) -> bool {
    group_low.contains("stunthreshold")
        || group_low.contains("stunrecovery")
        || group_low.contains("lightradius")
        || group_low.contains("attributerequirements")
        || group_low.contains("thorns")
        || group_low.contains("reflect")
        || group_low.contains("liferegeneration")
        || group_low.contains("manaregeneration")
        || group_low.contains("onkill")
        || group_low.contains("flask")
        || group_low.contains("charm")
        || group_low.contains("ailmentthreshold")
        || group_low.contains("reducedduration")
        || line_low.contains("thorns")
        || line_low.contains("light radius")
        || line_low.contains("stun threshold")
        || line_low.contains("stun recovery")
        || line_low.contains("reduced attribute requirements")
        || line_low.contains("per enemy killed")
        || line_low.contains("life regeneration")
        || line_low.contains("bleed duration")
        || line_low.contains("ignite duration")
        || line_low.contains("chill duration")
        || line_low.contains("shock duration")
}

fn has_high_tier_jackpot_mod(state: &CraftItemState) -> bool {
    has_high_tier_jackpot_mod_with_eligible(state, None)
}

fn has_high_tier_jackpot_mod_with_eligible(
    state: &CraftItemState,
    precomputed_ilvl100: Option<&[EligibleMod<'_>]>,
) -> bool {
    let is_jewel = state.item_type.eq_ignore_ascii_case("Jewel");
    let is_caster_staff = state.item_type == "Staff" && !is_warstaff_state(state);
    let spell_dmg_threshold = if is_caster_staff { 105.0 } else { 47.0 };
    let base_bucket = crate::craft::weights::normalize_base_bucket(&state.item_type);

    for m in &state.explicit_mods {
        if m.is_unrevealed_desecrated {
            continue;
        }
        let group_low = m.group.to_ascii_lowercase();
        let low = m.line.to_ascii_lowercase();
        if !is_jewel
            && (m.tier_rank == Some(1) || m.tier_ilvl.is_some_and(|lvl| lvl >= 80))
            && !is_dead_or_junk_jackpot_mod(&group_low, &low)
        {
            let univ = crate::craft::advisor::universal_mod_score(
                &group_low,
                &low,
                &state.item_type,
                base_bucket,
            );
            let is_single_tier = precomputed_ilvl100.is_some_and(|elig| {
                m.mod_id.as_deref().is_some_and(|mid| {
                    elig.iter()
                        .find(|em| em.mod_entry.id == mid)
                        .is_some_and(|em| em.total_tiers_for_base <= 1)
                })
            });
            if univ >= 0.70 && (!is_single_tier || univ >= 0.88) {
                return true;
            }
        }
        if low.contains("35% increased movement speed")
            || low.contains("+5 to level of all")
            || low.contains("+4 to level of all")
            || low.contains("+3 to level of all spell")
            || low.contains("+3 to level of all melee")
            || low.contains("+3 to level of all minion")
            || low.contains("+3 to level of all projectile")
            || (low.contains("+3% to maximum ") && low.contains("resistance"))
            || low.contains("loads 2 additional bolts")
            || low.contains("additional arrow")
            || low.contains("surpassing chance to fire an additional projectile")
            || (low.contains("% increased physical damage") && first_number(&low).unwrap_or(0.0) >= 155.0)
            || ((low.contains("% more spell damage") || low.contains("% increased spell damage"))
                && first_number(&low).unwrap_or(0.0) >= spell_dmg_threshold)
            || (low.contains("to maximum life") && first_number(&low).unwrap_or(0.0) >= 160.0)
            || (low.contains("to fire resistance") && first_number(&low).unwrap_or(0.0) >= 41.0)
            || (low.contains("to cold resistance") && first_number(&low).unwrap_or(0.0) >= 41.0)
            || (low.contains("to lightning resistance") && first_number(&low).unwrap_or(0.0) >= 41.0)
            || (low.contains("to chaos resistance") && first_number(&low).unwrap_or(0.0) >= 24.0)
        {
            return true;
        }
    }
    false
}

fn first_number(s: &str) -> Option<f64> {
    let mut start = None;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b.is_ascii_digit() {
            start = Some(i);
            break;
        }
    }
    let st = start?;
    let mut end = st;
    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
        end += 1;
    }
    s[st..end].parse::<f64>().ok()
}

fn compact_mod_highlight(stat: &str) -> String {
    let trimmed = stat.trim();
    if trimmed.chars().count() <= 44 {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(41).collect();
        format!("{prefix}...")
    }
}

fn dedup_preserve_order(v: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| seen.insert(x.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wand_staff_warstaff_sceptre_split_and_ilvl80_craft_base() {
        // Wand iLv 80 -> CRAFT BASE! unlocking iLv 80 T1 Spell/Extra/Cast & iLv 75 +4 Ele Spell
        let wand80 = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Normal\nBone Wand\n--------\nItem Level: 80\n",
            None,
        );
        assert!(wand80.worth_crafting);
        assert_eq!(wand80.badge, "CRAFT BASE!");
        assert!(wand80.unlocked_highlights.iter().any(|h| h.contains("T1 Spell")));
        assert!(wand80.unlocked_highlights.iter().any(|h| h.contains("+4 Ele Spell")));
        assert!(!wand80.unlocked_highlights.iter().any(|h| h.contains("+5 Skills")));

        // Caster Staff iLv 80 -> +5 Ele Spell (iLv 78) + T1 Spell (iLv 80)
        let staff80 = evaluate_base_craft_hint_raw(
            "Item Class: Staves\nRarity: Normal\nGelid Staff\n--------\nItem Level: 80\n",
            None,
        );
        assert!(staff80.worth_crafting);
        assert_eq!(staff80.badge, "CRAFT BASE!");
        assert!(staff80.unlocked_highlights.iter().any(|h| h.contains("+5 Ele Spell")));

        // Warstaff / Quarterstaff (even with Item Class: Staves when base is Quarterstaff)
        let qstaff82 = evaluate_base_craft_hint_raw(
            "Item Class: Staves\nRarity: Normal\nSlicing Quarterstaff\n--------\nItem Level: 82\n",
            None,
        );
        assert!(qstaff82.worth_crafting);
        assert!(qstaff82.unlocked_highlights.iter().any(|h| h.contains("170–179% Phys")));
        assert!(qstaff82.unlocked_highlights.iter().any(|h| h.contains("+5 Melee Skills")));

        // Sceptre iLv 82 -> T1 Spirit/Presence & +4 Minion Skills
        let sceptre82 = evaluate_base_craft_hint_raw(
            "Item Class: Sceptres\nRarity: Normal\nOmen Sceptre\n--------\nItem Level: 82\n",
            None,
        );
        assert!(sceptre82.worth_crafting);
        assert!(sceptre82.unlocked_highlights.iter().any(|h| h.contains("T1 Spirit")));
        assert!(sceptre82.unlocked_highlights.iter().any(|h| h.contains("+4 Minion")));

        // Body Armour iLv 80 -> CRAFT BASE! (aligned with is_endgame_base!)
        let body80 = evaluate_base_craft_hint_raw(
            "Item Class: Body Armours\nRarity: Normal\nVile Robe\n--------\nItem Level: 80\n",
            None,
        );
        assert!(body80.worth_crafting);
        assert_eq!(body80.badge, "CRAFT BASE!");
        assert!(body80.unlocked_highlights.iter().any(|h| h.contains("225–250 Life")));
    }

    #[test]
    fn chance_bases_normal_only_and_craft_bases_ilvl_78_gate_and_corrupted_drop_tier_none() {
        // Chance base on Normal -> flagged; on Rare -> NOT flagged as Chance base!
        let normal_stellar = evaluate_base_craft_hint_raw(
            "Item Class: Amulets\nRarity: Normal\nStellar Amulet\n--------\nItem Level: 40\n",
            None,
        );
        assert!(normal_stellar.worth_crafting);
        assert!(normal_stellar.unlocked_highlights.iter().any(|h| h.contains("Chance")));

        let rare_stellar = evaluate_base_craft_hint_raw(
            "Item Class: Amulets\nRarity: Rare\nDoom Torc\nStellar Amulet\n--------\nItem Level: 60\n--------\n+20 to maximum Life\n",
            None,
        );
        assert!(!rare_stellar.worth_crafting);
        assert!(rare_stellar.unlocked_highlights.is_empty());

        // Low-iLvl crafting base (< 78) stays silent!
        let low_wand = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Normal\nAttuned Wand\n--------\nItem Level: 55\n",
            None,
        );
        assert!(!low_wand.worth_crafting);
        assert!(low_wand.badge.is_empty());

        // Corrupted unidentified drop-tier item -> drop_tier_note MUST be None!
        let corr_unid = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Rare\nWithered Wand (Tier 5)\n--------\nItem Level: 81\n--------\nUnidentified\n--------\nCorrupted\n",
            None,
        );
        assert!(corr_unid.drop_tier_note.is_none());
    }

    #[test]
    fn jackpot_mods_surpassing_proj_amulet_skills_and_staff_vs_wand_spell_dmg() {
        let bow = evaluate_base_craft_hint_raw(
            "Item Class: Bows\nRarity: Magic\nGemini Bow\n--------\nItem Level: 82\n--------\nBow Attacks have +180% Surpassing chance to fire an additional Projectile\n",
            None,
        );
        assert_eq!(bow.badge, "MAGIC CANVAS");

        let amu = evaluate_base_craft_hint_raw(
            "Item Class: Amulets\nRarity: Magic\nSolar Amulet\n--------\nItem Level: 80\n--------\n+3 to Level of all Projectile Skills\n",
            None,
        );
        assert_eq!(amu.badge, "MAGIC CANVAS");

        // 75% spell damage on Staff is NOT jackpot (< 105%), whereas 120% IS jackpot; 50% on Wand IS jackpot (>= 47%).
        let weak_staff = CraftItemState::parse(
            "Item Class: Staves\nRarity: Magic\nGelid Staff\n--------\nItem Level: 80\n--------\n75% more Spell Damage\n",
            None,
        );
        assert!(!has_high_tier_jackpot_mod(&weak_staff));

        let strong_staff = CraftItemState::parse(
            "Item Class: Staves\nRarity: Magic\nGelid Staff\n--------\nItem Level: 80\n--------\n110% increased Spell Damage\n",
            None,
        );
        assert!(has_high_tier_jackpot_mod(&strong_staff));

        let strong_wand = CraftItemState::parse(
            "Item Class: Wands\nRarity: Magic\nAttuned Wand\n--------\nItem Level: 80\n--------\n50% more Spell Damage\n",
            None,
        );
        assert!(has_high_tier_jackpot_mod(&strong_wand));
    }

    #[test]
    fn r03_09_jackpot_excludes_dead_mods_jewels_and_flat_plus3_non_max_res() {
        // 1. T1 / iLvl 80+ dead mods (Stun Threshold, Light Radius, Thorns) are NOT jackpots!
        let mut dead_magic = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Magic\nVile Robe\n--------\nItem Level: 82\n--------\n+120 to Stun Threshold\n",
            None,
        );
        dead_magic.explicit_mods[0].group = "StunThreshold".into();
        dead_magic.explicit_mods[0].tier_rank = Some(1);
        dead_magic.explicit_mods[0].tier_ilvl = Some(81);
        assert!(
            !has_high_tier_jackpot_mod(&dead_magic),
            "T1 Stun Threshold must NOT qualify as a jackpot mod"
        );

        let mut thorns_magic = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Magic\nVile Robe\n--------\nItem Level: 82\n--------\n40 to 60 Physical Thorns damage\n",
            None,
        );
        thorns_magic.explicit_mods[0].group = "Thorns".into();
        thorns_magic.explicit_mods[0].tier_rank = Some(1);
        thorns_magic.explicit_mods[0].tier_ilvl = Some(82);
        assert!(!has_high_tier_jackpot_mod(&thorns_magic));

        // 2. Single-tier Jewel mods with tier_rank == Some(1) must NOT trigger jackpot shortcut!
        let mut jewel = CraftItemState::parse(
            "Item Class: Jewels\nRarity: Magic\nCrimson Jewel\n--------\nItem Level: 82\n--------\n10% increased Maximum Life\n",
            None,
        );
        jewel.item_type = "Jewel".into();
        jewel.explicit_mods[0].group = "IncreasedLife".into();
        jewel.explicit_mods[0].tier_rank = Some(1);
        jewel.explicit_mods[0].tier_ilvl = Some(82);
        assert!(
            !has_high_tier_jackpot_mod(&jewel),
            "Single-tier Jewel T1 must NOT trigger MAGIC CANVAS jackpot shortcut"
        );

        // 3. `+3 to maximum Energy Shield` is NOT a jackpot, while `+3% to maximum Fire Resistance` IS!
        let flat_3_es = CraftItemState::parse(
            "Item Class: Shields\nRarity: Magic\nTower Shield\n--------\nItem Level: 82\n--------\n+3 to maximum Energy Shield\n",
            None,
        );
        assert!(!has_high_tier_jackpot_mod(&flat_3_es));

        let max_res = CraftItemState::parse(
            "Item Class: Shields\nRarity: Magic\nTower Shield\n--------\nItem Level: 82\n--------\n+3% to maximum Fire Resistance\n",
            None,
        );
        assert!(has_high_tier_jackpot_mod(&max_res));
    }
}
