//! Instant (`< 0.5 ms`) White / Magic / Rare base & `iLvl 81/82` crafting breakpoint evaluator.
//!
//! Works with zero startup overhead: uses `CraftPool` data-driven tier unlocks when loaded,
//! and cleanly falls back to verified PoE 2 1.0 iLvl breakpoints when `CraftPool` is not yet loaded.
//!
//! Designed to stay quiet on low-iLvl vendor junk and surface crisp gamer-English callouts only
//! for real crafting bases (`CRAFT BASE!`), high-tier 1–2 mod Magic canvases (`MAGIC CANVAS`),
//! Fracture targets (`FRACTURE BAIT`), near-miss iLvl warnings, and Unidentified Drop-Tier notes.

use crate::craft::data::{CraftPool, ModPoolKind};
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

    // Never call out Unique / Currency / Corrupted / Mirrored / Sanctified items as craft bases.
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
            drop_tier_note,
        };
    }

    let special_base_note = special_high_demand_base_note(&state.base_name);
    let (mut unlocked, mut missed) =
        evaluate_ilvl_breakpoints(state, pool);

    // Check Magic Canvas (1–2 mod high-tier Magic starter ready for Greater Essence / Regal)
    let is_magic_canvas = state.rarity == ItemRarity::Magic
        && (1..=2).contains(&state.explicit_mods.len())
        && has_high_tier_jackpot_mod(state)
        && state.ilvl >= 75;

    // Check Fracture Bait (Rare with 4+ mods or 3 + unrevealed Desecrated and a jackpot mod)
    let frac = evaluate_fracturing_orb(state);
    let is_fracture_bait = state.rarity == ItemRarity::Rare
        && frac.eligible
        && has_high_tier_jackpot_mod(state)
        && state.ilvl >= 78;

    let is_endgame_base = state.ilvl >= 81
        || (state.ilvl >= 80 && matches!(state.item_type.as_str(), "Body Armour" | "Wand"))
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
    } else if !unlocked.is_empty() && (state.ilvl >= 81 || special_base_note.is_some()) {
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
pub fn evaluate_base_craft_hint_raw(
    raw_text: &str,
    pool: Option<&CraftPool>,
) -> BaseCraftHint {
    let state = CraftItemState::parse(raw_text, pool);
    evaluate_base_craft_hint(&state, pool)
}

fn evaluate_ilvl_breakpoints(
    state: &CraftItemState,
    pool: Option<&CraftPool>,
) -> (Vec<String>, Vec<String>) {
    let mut unlocked = Vec::new();
    let mut missed = Vec::new();

    // 1. Always evaluate curated high-signal PoE 2 1.0 breakpoints for this item type.
    let curated = curated_breakpoints_for_type(&state.item_type);
    for bp in curated {
        if state.ilvl >= bp.ilvl {
            unlocked.push(format!("iLv {} ({})", bp.ilvl, bp.label));
        } else if state.ilvl + 2 >= bp.ilvl && state.ilvl >= 78 {
            let diff = bp.ilvl - state.ilvl;
            missed.push(format!(
                "iLv {} — {diff} short of {} (iLv {})",
                state.ilvl, bp.label, bp.ilvl
            ));
        }
    }

    // 2. When CraftPool is loaded, enrich with exact top-tier iLvl 81/82 unlocks on this exact base!
    if let Some(p) = pool {
        let tag_refs = state.effective_tag_refs();
        let all_top = p.eligible_mods_for_item(
            &tag_refs,
            100,
            &[ModPoolKind::Item],
            None,
            true,
        );
        let mut exact_81_82: Vec<(u8, String)> = all_top
            .into_iter()
            .filter(|em| em.tier_rank == 1 && em.mod_entry.level >= 81)
            .map(|em| {
                (
                    em.mod_entry.level,
                    compact_mod_highlight(em.mod_entry.primary_stat()),
                )
            })
            .collect();
        exact_81_82.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        exact_81_82.dedup();

        for (req_lvl, label) in exact_81_82.into_iter().take(4) {
            if state.ilvl >= req_lvl {
                if unlocked.len() < 4 {
                    unlocked.push(format!("iLv {req_lvl} ({label})"));
                }
            } else if state.ilvl + 2 >= req_lvl && state.ilvl >= 78 && missed.len() < 3 {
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

fn curated_breakpoints_for_type(item_type: &str) -> &'static [BreakpointDef] {
    match item_type {
        "Wand" | "Staff" | "Sceptre" => &[
            BreakpointDef {
                ilvl: 81,
                label: "+5 Skills",
            },
            BreakpointDef {
                ilvl: 82,
                label: "T1 Spirit / Presence Damage",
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

fn special_high_demand_base_note(base_name: &str) -> Option<&'static str> {
    match base_name.to_ascii_lowercase().as_str() {
        "dusk ring" | "dusk amulet" => Some("4P/2S asymmetric crafting base"),
        "gloam ring" | "gloam amulet" => Some("2P/4S asymmetric crafting base"),
        "penumbra ring" | "penumbra amulet" => Some("5P/1S asymmetric crafting base"),
        "tenebrous ring" | "tenebrous amulet" => Some("1P/5S asymmetric crafting base"),
        "breach ring" => Some("40% Max Quality Catalyst base"),
        "refined breach ring" => Some("45% Max Quality Catalyst base"),
        "stellar amulet" => Some("High-demand Chance / All-Attributes base"),
        "heavy belt" => Some("High-demand Chance / Strength Belt base"),
        "sapphire ring" => Some("High-demand Chance / Cold Res Ring base"),
        "amethyst ring" => Some("Chaos Resistance implicit base"),
        "solar amulet" => Some("Spirit implicit Amulet base"),
        "biostatic ring" => Some("+1% All Max Resistance implicit base"),
        "primordial wand" | "dueling wand" | "withered wand" | "attuned wand" => {
            Some("Top caster Wand base")
        }
        _ => None,
    }
}

fn has_high_tier_jackpot_mod(state: &CraftItemState) -> bool {
    for m in &state.explicit_mods {
        if m.tier_rank == Some(1) {
            return true;
        }
        if let Some(lvl) = m.tier_ilvl
            && lvl >= 80
        {
            return true;
        }
        let low = m.line.to_ascii_lowercase();
        if low.contains("35% increased movement speed")
            || low.contains("+5 to level of all")
            || low.contains("+4 to level of all")
            || low.contains("+3 to level of all spell")
            || low.contains("+3 to maximum ")
            || low.contains("loads 2 additional bolts")
            || low.contains("additional arrow")
            || (low.contains("% increased physical damage") && first_number(&low).unwrap_or(0.0) >= 155.0)
            || (low.contains("% more spell damage") && first_number(&low).unwrap_or(0.0) >= 47.0)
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
