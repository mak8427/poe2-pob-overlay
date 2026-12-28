//! Instant (`< 0.5 ms`) White / Magic / Rare base & `iLvl 81/82` crafting breakpoint evaluator.
//!
//! Works with zero startup overhead: uses `CraftPool` data-driven tier unlocks when loaded,
//! and cleanly falls back to verified PoE 2 1.0 iLvl breakpoints when `CraftPool` is not yet loaded.
//!
//! Designed to stay quiet on low-iLvl vendor junk and surface crisp gamer-English callouts only
//! for real crafting bases (`CRAFT BASE!`), high-tier 1–2 mod Magic canvases (`MAGIC CANVAS`),
//! Fracture targets (`FRACTURE BAIT`), near-miss iLvl warnings, and Unidentified Drop-Tier notes.

use crate::data::{CraftPool, EligibleMod, ModPoolKind};
use crate::item_state::{CraftItemState, ItemRarity};
use crate::rules::evaluate_fracturing_orb;
use poe2_core::types::BaseCraftHint;

struct BreakpointDef {
    ilvl: u8,
    label: &'static str,
}

/// Evaluates an already-parsed `CraftItemState` into a `crate::types::BaseCraftHint`.
pub fn evaluate_base_craft_hint(state: &CraftItemState, pool: Option<&CraftPool>) -> BaseCraftHint {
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
                    "Drop Tier (Tier {tier}) only boosts starting mods on ID. Future crafting always uses Item Level (iLv {}).",
                    state.ilvl
                )
            } else {
                format!(
                    "Drop Tier (Tier {tier}) only boosts starting mods on ID. Future crafting always uses Item Level."
                )
            }
        })
    } else {
        None
    };

    // Never call out Unique / Currency / Corrupted / Mirrored / Sanctified items as craft bases,
    // and return `drop_tier_note: None` when corrupted / mirrored / sanctified.
    if state.corrupted || state.mirrored || state.sanctified || !state.rarity.is_craftable() {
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
            open_prefixes: state.open_prefixes,
            open_suffixes: state.open_suffixes,
            is_craftable: false,
            rarity: state.rarity,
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

    // 1. Exceptional / Over-Cap Quality (>20%) / Extra-Socket drop (valuable even at iLv 65-80!)
    let has_overcap_quality = state.max_quality > 0 && state.quality > state.max_quality;
    let has_extra_sockets = state.max_sockets > 0 && state.sockets > state.max_sockets;
    let is_exceptional_base = (state.is_exceptional && state.ilvl >= 50)
        || ((has_overcap_quality || has_extra_sockets) && state.ilvl >= 65);

    // 2. Already-Fractured T1 / High-Tier Base (ready to Chaos / Essence / Annul craft!)
    let fractured_jackpot_line: Option<String> =
        if state.rarity == ItemRarity::Rare && state.has_fractured() && state.ilvl >= 70 {
            state
                .explicit_mods
                .iter()
                .find(|m| {
                    m.is_fractured
                        && !m.is_unrevealed_desecrated
                        && is_jackpot_mod(m, state, precomputed_ilvl100)
                })
                .map(|m| compact_mod_highlight(&m.line))
        } else {
            None
        };

    // 3. Magic Canvas (1-2 mod high-tier Magic starter ready for Greater Essence / Regal)
    let is_magic_canvas = state.rarity == ItemRarity::Magic
        && (1..=2).contains(&state.explicit_mods.len())
        && has_high_tier_jackpot_mod_with_eligible(state, precomputed_ilvl100)
        && state.ilvl >= 75;

    // 4. Fracture Bait (Rare with 4+ mods, 3+unrevealed Desecrated, hybrid-ambiguous 3+, or 3-mod stage)
    let frac = evaluate_fracturing_orb(state);
    let frac_min_ilvl: u8 = if matches!(state.item_type.as_str(), "Wand" | "Amulet") {
        75
    } else {
        78
    };
    let has_jackpot = has_high_tier_jackpot_mod_with_eligible(state, precomputed_ilvl100);
    let is_fracture_bait = state.rarity == ItemRarity::Rare
        && !state.has_fractured()
        && frac.eligible
        && has_jackpot
        && state.ilvl >= frac_min_ilvl;
    let is_hybrid_fracture_bait = !is_fracture_bait
        && state.rarity == ItemRarity::Rare
        && !state.has_fractured()
        && state.hybrid_ambiguous
        && state.explicit_mods.len() >= 3
        && has_jackpot
        && state.ilvl >= frac_min_ilvl;
    let is_three_mod_fracture_setup = !is_fracture_bait
        && !is_hybrid_fracture_bait
        && state.rarity == ItemRarity::Rare
        && !state.has_fractured()
        && !state.has_desecrated()
        && !state.item_type.eq_ignore_ascii_case("Jewel")
        && state.explicit_mods.len() == 3
        && state.ilvl >= frac_min_ilvl
        && has_ultra_fracture_target(state);

    // 5. Generic Endgame Craft Base — exclude full 6-mod Rares (no Orb of Scouring in PoE 2!)
    //    and low-tier Act 1 bases (when CraftPool provides `req_level > 0 && req_level < 48`).
    let is_full_bricked_rare = state.rarity == ItemRarity::Rare
        && !state.unidentified
        && state.open_prefixes == 0
        && state.open_suffixes == 0;
    let is_low_tier_base = special_base_note.is_none()
        && !matches!(
            state.item_type.as_str(),
            "Ring" | "Amulet" | "Belt" | "Quiver" | "Jewel"
        )
        && pool
            .and_then(|p| p.find_base(&state.base_name))
            .is_some_and(|b| b.req_level > 0 && b.req_level < 48);
    let is_ilvl_78_caster_or_sceptre = state.ilvl >= 78
        && ((state.item_type == "Staff" && !is_warstaff) || state.item_type == "Sceptre");
    let is_endgame_base = !is_full_bricked_rare
        && !is_low_tier_base
        && (state.ilvl >= 81
            || (state.ilvl >= 80 && is_ilvl_80_class)
            || is_ilvl_78_caster_or_sceptre
            || special_base_note.is_some());

    // Suppress noisy badges on low-iLvl vendor junk!
    if !is_exceptional_base
        && fractured_jackpot_line.is_none()
        && !is_magic_canvas
        && !is_fracture_bait
        && !is_hybrid_fracture_bait
        && !is_three_mod_fracture_setup
        && !is_endgame_base
        && missed.is_empty()
        && drop_tier_note.is_none()
    {
        return BaseCraftHint {
            badge: String::new(),
            headline: String::new(),
            ilvl,
            worth_crafting: false,
            unlocked_highlights: Vec::new(),
            missed_breakpoints: Vec::new(),
            drop_tier_note: None,
            open_prefixes: state.open_prefixes,
            open_suffixes: state.open_suffixes,
            is_craftable: true,
            rarity: state.rarity,
        };
    }

    if let Some(note) = special_base_note {
        unlocked.insert(0, note.to_string());
    }

    // Deduplicate while preserving order
    dedup_preserve_order(&mut unlocked);
    dedup_preserve_order(&mut missed);

    let (badge, headline, worth_crafting) = if let Some(ref frac_mod) = fractured_jackpot_line {
        (
            "FRACTURED BASE".to_string(),
            format!(
                "iLv {} {} · Fractured {frac_mod} (ready for Chaos or Essence craft)",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if is_exceptional_base {
        let mut perks: Vec<String> = Vec::new();
        if has_overcap_quality {
            perks.push(format!("{}% Quality", state.quality));
        }
        if has_extra_sockets {
            perks.push(format!("{} sockets", state.sockets));
        }
        let perk_str = if perks.is_empty() {
            "Exceptional base drop".to_string()
        } else {
            perks.join(" · ")
        };
        (
            "EXCEPTIONAL BASE".to_string(),
            format!(
                "iLv {} {} · {perk_str} (over-cap crafting base)",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if is_magic_canvas {
        (
            "MAGIC CANVAS".to_string(),
            format!(
                "iLv {} {} · Strong Magic starter (ready for Greater Essence or Regal)",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if is_fracture_bait {
        let odds = if frac.uses_unrevealed_desecrated_trick {
            "1-in-3 odds with unrevealed Desecrated"
        } else {
            "Fracturing Orb candidate"
        };
        (
            "FRACTURE BAIT".to_string(),
            format!(
                "iLv {} {} · Top-tier roll ({odds})",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if is_hybrid_fracture_bait {
        (
            "FRACTURE BAIT".to_string(),
            format!(
                "iLv {} {} · Top-tier roll (press Alt+Ctrl+C to confirm Fracture odds)",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if is_three_mod_fracture_setup {
        (
            "FRACTURE BAIT".to_string(),
            format!(
                "iLv {} {} · 3-mod T1 keeper (stage unrevealed Bone for 1-in-3 Fracture)",
                state.ilvl, state.base_name
            ),
            true,
        )
    } else if !unlocked.is_empty() && is_endgame_base {
        let top = unlocked.first().cloned().unwrap_or_default();
        (
            "CRAFT BASE!".to_string(),
            format!("iLv {} {} · Unlocks {top}", state.ilvl, state.base_name),
            true,
        )
    } else if !missed.is_empty() {
        let miss = missed[0].clone();
        (String::new(), miss, false)
    } else if let Some(ref dt_note) = drop_tier_note {
        (String::new(), dt_note.clone(), state.ilvl >= 79)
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
        open_prefixes: state.open_prefixes,
        open_suffixes: state.open_suffixes,
        is_craftable: true,
        rarity: state.rarity,
    }
}

/// Convenience helper that parses raw clipboard text and evaluates its `BaseCraftHint`.
///
/// Fast-paths low-iLvl items (`ilvl < 75`) without running pool-backed explicit mod / rune
/// resolution, since neither breakpoint evaluation nor Magic Canvas / Fracture Bait can trigger
/// below iLvl 75.
pub fn evaluate_base_craft_hint_raw(raw_text: &str, pool: Option<&CraftPool>) -> BaseCraftHint {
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
                "iLv {}: {diff} short of {} (needs iLv {})",
                state.ilvl, bp.label, bp.ilvl
            ));
        }
    }

    // 2. When CraftPool is loaded AND `ilvl >= min_miss_ilvl`, enrich with exact top-tier
    //    iLvl 80/81/82 unlocks on this exact base! (Zero pool scan on low-iLvl items!)
    if state.ilvl >= min_miss_ilvl && (precomputed_ilvl100.is_some() || pool.is_some()) {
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
                    "iLv {}: {diff} short of {label} (needs iLv {req_lvl})",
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
                label: "T1 41–45% Ele Res & T1 ES",
            },
            BreakpointDef {
                ilvl: 81,
                label: "+2/+3 Spell Skills & T1 Chaos Res",
            },
        ],
        "Amulet" => &[
            BreakpointDef {
                ilvl: 82,
                label: "+3 All Skills, T1 +50 Spirit & T1 Res",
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
                label: "+2 Proj Skills & T1 Proj Speed",
            },
            BreakpointDef {
                ilvl: 81,
                label: "T1 Bow Damage, Flat Ele & Crit",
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
        "prismatic ring" => Some("All Elemental Resistance implicit Ring base"),
        "gold ring" => Some("Item Rarity implicit Ring base"),
        "solar amulet" => Some("Spirit implicit Amulet base"),
        "biostatic ring" => Some("+1% All Max Resistance implicit base"),
        "utility belt" => Some("Instant-Recovery Utility Belt base"),
        "primordial wand" | "dueling wand" | "withered wand" | "attuned wand"
        | "siphoning wand" => Some("Top caster Wand base"),
        "omen sceptre" | "rattling sceptre" | "shrine sceptre" => Some("Top endgame Sceptre base"),
        "gelid staff" | "voltaic staff" | "chiming staff" => Some("Top caster Staff base"),
        "dualstring bow" | "gemini bow" => Some("Additional-Arrow crafting Bow base"),
        "warmonger bow" | "obliterator bow" => Some("Top high-pDPS Bow base"),
        "vile robe" | "falconer's jacket" | "ancestral mail" | "vaalian cuirass" => {
            Some("Top endgame Body Armour defence base")
        }
        _ if base_low.contains("time-lost") => Some("Time-Lost radius Jewel base"),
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

#[cfg(test)]
fn has_high_tier_jackpot_mod(state: &CraftItemState) -> bool {
    has_high_tier_jackpot_mod_with_eligible(state, None)
}

fn has_high_tier_jackpot_mod_with_eligible(
    state: &CraftItemState,
    precomputed_ilvl100: Option<&[EligibleMod<'_>]>,
) -> bool {
    state
        .explicit_mods
        .iter()
        .any(|m| !m.is_unrevealed_desecrated && is_jackpot_mod(m, state, precomputed_ilvl100))
}

/// Ultra-high-value Fracture targets (worth staging an unrevealed Bone on a 3-mod Rare for 1/3 odds).
fn has_ultra_fracture_target(state: &CraftItemState) -> bool {
    state.explicit_mods.iter().any(|m| {
        if m.is_unrevealed_desecrated {
            return false;
        }
        let low = m.line.to_ascii_lowercase();
        low.contains("35% increased movement speed")
            || low.contains("+5 to level of all")
            || low.contains("+4 to level of all")
            || low.contains("+3 to level of all")
            || (low.contains("+3% to maximum ") && low.contains("resistance"))
            || low.contains("loads 2 additional bolts")
            || low.contains("additional arrow")
            || low.contains("surpassing chance to fire an additional projectile")
            || (low.contains("to spirit")
                && !low.contains("reservation")
                && first_number(&low).unwrap_or(0.0) >= 48.0)
            || (low.contains("% increased physical damage")
                && first_number(&low).unwrap_or(0.0) >= 165.0)
    })
}

fn is_jackpot_mod(
    m: &crate::item_state::ResolvedCraftMod,
    state: &CraftItemState,
    precomputed_ilvl100: Option<&[EligibleMod<'_>]>,
) -> bool {
    let is_jewel = state.item_type.eq_ignore_ascii_case("Jewel");
    let is_boots = state.item_type.eq_ignore_ascii_case("Boots");
    let is_weapon = matches!(
        state.item_type.as_str(),
        "Bow"
            | "Crossbow"
            | "Wand"
            | "Staff"
            | "Quarterstaff"
            | "Sceptre"
            | "One Hand Mace"
            | "Two Hand Mace"
            | "One Hand Sword"
            | "Two Hand Sword"
            | "One Hand Axe"
            | "Two Hand Axe"
            | "Spear"
            | "Dagger"
            | "Claw"
            | "Flail"
            | "Talisman"
    );
    let is_two_hand = matches!(
        state.item_type.as_str(),
        "Bow"
            | "Crossbow"
            | "Staff"
            | "Quarterstaff"
            | "Two Hand Mace"
            | "Two Hand Sword"
            | "Two Hand Axe"
            | "Talisman"
    );
    let is_caster_staff = state.item_type == "Staff" && !is_warstaff_state(state);
    let spell_dmg_threshold = if is_caster_staff { 105.0 } else { 47.0 };
    let base_bucket = crate::weights::normalize_base_bucket(&state.item_type);

    let group_low = m.group.to_ascii_lowercase();
    let low = m.line.to_ascii_lowercase();
    let is_single_ele_res = (low.contains("to fire resistance")
        || low.contains("to cold resistance")
        || low.contains("to lightning resistance"))
        && !low.contains("maximum")
        && !low.contains("all elemental");

    if !is_jewel
        && (m.tier_rank == Some(1) || m.tier_ilvl.is_some_and(|lvl| lvl >= 80))
        && !is_dead_or_junk_jackpot_mod(&group_low, &low)
        && !(is_single_ele_res && (is_boots || is_weapon))
    {
        let univ =
            crate::advisor::universal_mod_score(&group_low, &low, &state.item_type, base_bucket);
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

    // Skill gem levels: +5, +4, +3 all / elemental / attack / melee / minion / projectile, Focus +2 Spell
    if low.contains("35% increased movement speed")
        || low.contains("+5 to level of all")
        || low.contains("+4 to level of all")
        || low.contains("+3 to level of all")
        || (state.item_type.eq_ignore_ascii_case("Focus")
            && low.contains("+2 to level of all")
            && low.contains("spell"))
        || (low.contains("+3% to maximum ") && low.contains("resistance"))
        || low.contains("loads 2 additional bolts")
        || low.contains("additional arrow")
        || low.contains("surpassing chance to fire an additional projectile")
    {
        return true;
    }

    // Spirit (Amulets / Body Armours flat >= 46; Sceptres % increased >= 45%)
    if (low.contains("to spirit")
        && !low.contains("reservation")
        && first_number(&low).unwrap_or(0.0) >= 46.0)
        || (low.contains("% increased spirit") && first_number(&low).unwrap_or(0.0) >= 45.0)
    {
        return true;
    }

    // Weapon Physical, Hybrid Physical + Accuracy, Flat Physical / Elemental
    if (low.contains("% increased physical damage") && first_number(&low).unwrap_or(0.0) >= 155.0)
        || (low.contains("% increased physical damage")
            && low.contains("accuracy")
            && first_number(&low).unwrap_or(0.0) >= 70.0)
        || (is_weapon
            && low.contains("adds ")
            && low.contains("physical damage")
            && range_avg(&low).unwrap_or(0.0) >= if is_two_hand { 78.0 } else { 46.0 })
        || (is_weapon
            && low.contains("adds ")
            && (low.contains("fire damage")
                || low.contains("cold damage")
                || low.contains("lightning damage"))
            && range_avg(&low).unwrap_or(0.0) >= if is_two_hand { 115.0 } else { 68.0 })
    {
        return true;
    }

    // Spell Damage, Defence %, Life, Chaos/All Res, Speed, Crit, Armour-to-Ele
    if ((low.contains("% more spell damage") || low.contains("% increased spell damage"))
        && first_number(&low).unwrap_or(0.0) >= spell_dmg_threshold)
        || ((low.contains("% increased energy shield")
            || low.contains("% increased armour")
            || low.contains("% increased evasion"))
            && !low.contains("recharge")
            && first_number(&low).unwrap_or(0.0) >= 100.0)
        || (low.contains("to maximum life") && first_number(&low).unwrap_or(0.0) >= 160.0)
        || (low.contains("to chaos resistance") && first_number(&low).unwrap_or(0.0) >= 24.0)
        || (low.contains("to all elemental resistances")
            && first_number(&low).unwrap_or(0.0) >= 16.0)
        || (low.contains("of armour also applies to elemental damage")
            && first_number(&low).unwrap_or(0.0) >= 30.0)
        || ((low.contains("% increased attack speed") || low.contains("% increased cast speed"))
            && first_number(&low).unwrap_or(0.0) >= 22.0)
        || (low.contains("to critical damage bonus") && first_number(&low).unwrap_or(0.0) >= 30.0)
        || (is_weapon
            && low.contains("to critical hit chance")
            && !low.contains("spell")
            && first_number(&low).unwrap_or(0.0) >= 4.0)
        || (!is_boots
            && !is_weapon
            && is_single_ele_res
            && first_number(&low).unwrap_or(0.0) >= 41.0)
    {
        return true;
    }

    false
}

fn range_avg(s: &str) -> Option<f64> {
    let mut nums = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let st = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = s[st..i].parse::<f64>() {
                nums.push(v);
                if nums.len() == 2 {
                    break;
                }
            }
        } else {
            i += 1;
        }
    }
    match nums.as_slice() {
        [a, b] => Some((a + b) * 0.5),
        [a] => Some(*a),
        _ => None,
    }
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
        assert!(
            wand80
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("T1 Spell"))
        );
        assert!(
            wand80
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("+4 Ele Spell"))
        );
        assert!(
            !wand80
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("+5 Skills"))
        );

        // Caster Staff iLv 80 -> +5 Ele Spell (iLv 78) + T1 Spell (iLv 80)
        let staff80 = evaluate_base_craft_hint_raw(
            "Item Class: Staves\nRarity: Normal\nGelid Staff\n--------\nItem Level: 80\n",
            None,
        );
        assert!(staff80.worth_crafting);
        assert_eq!(staff80.badge, "CRAFT BASE!");
        assert!(
            staff80
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("+5 Ele Spell"))
        );

        // Warstaff / Quarterstaff (even with Item Class: Staves when base is Quarterstaff)
        let qstaff82 = evaluate_base_craft_hint_raw(
            "Item Class: Staves\nRarity: Normal\nSlicing Quarterstaff\n--------\nItem Level: 82\n",
            None,
        );
        assert!(qstaff82.worth_crafting);
        assert!(
            qstaff82
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("170–179% Phys"))
        );
        assert!(
            qstaff82
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("+5 Melee Skills"))
        );

        // Sceptre iLv 82 -> T1 Spirit/Presence & +4 Minion Skills
        let sceptre82 = evaluate_base_craft_hint_raw(
            "Item Class: Sceptres\nRarity: Normal\nOmen Sceptre\n--------\nItem Level: 82\n",
            None,
        );
        assert!(sceptre82.worth_crafting);
        assert!(
            sceptre82
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("T1 Spirit"))
        );
        assert!(
            sceptre82
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("+4 Minion"))
        );

        // Body Armour iLv 80 -> CRAFT BASE! (aligned with is_endgame_base!)
        let body80 = evaluate_base_craft_hint_raw(
            "Item Class: Body Armours\nRarity: Normal\nVile Robe\n--------\nItem Level: 80\n",
            None,
        );
        assert!(body80.worth_crafting);
        assert_eq!(body80.badge, "CRAFT BASE!");
        assert!(
            body80
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("225–250 Life"))
        );
    }

    #[test]
    fn chance_bases_normal_only_and_craft_bases_ilvl_78_gate_and_corrupted_drop_tier_none() {
        // Chance base on Normal -> flagged; on Rare -> NOT flagged as Chance base!
        let normal_stellar = evaluate_base_craft_hint_raw(
            "Item Class: Amulets\nRarity: Normal\nStellar Amulet\n--------\nItem Level: 40\n",
            None,
        );
        assert!(normal_stellar.worth_crafting);
        assert!(
            normal_stellar
                .unlocked_highlights
                .iter()
                .any(|h| h.contains("Chance"))
        );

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

    #[test]
    fn fractured_exceptional_spirit_all_skills_and_no_bricked_6mod_craft_base() {
        // 1. Already-fractured T1 base -> FRACTURED BASE (even at iLv 78)
        let frac = evaluate_base_craft_hint_raw(
            "Item Class: Amulets\nRarity: Rare\nSpirit Torc\nSolar Amulet\n--------\nItem Level: 78\n--------\n+50 to Spirit (fractured)\n+12 to Dexterity\n",
            None,
        );
        assert!(frac.worth_crafting);
        assert_eq!(frac.badge, "FRACTURED BASE");

        // 2. Exceptional over-cap quality / extra-socket drop -> EXCEPTIONAL BASE
        let exc = evaluate_base_craft_hint_raw(
            "Item Class: Body Armours\nRarity: Normal\nExceptional Vile Robe\n--------\nQuality: +26% (augmented)\nSockets: S S S\n--------\nItem Level: 76\n",
            None,
        );
        assert!(exc.worth_crafting);
        assert_eq!(exc.badge, "EXCEPTIONAL BASE");

        // 3. +3 to Level of all Skills & +3 Fire Spell Skills recognized without pool
        let all_sk = evaluate_base_craft_hint_raw(
            "Item Class: Amulets\nRarity: Magic\nLunar Amulet\n--------\nItem Level: 78\n--------\n+3 to Level of all Skills\n",
            None,
        );
        assert_eq!(all_sk.badge, "MAGIC CANVAS");

        let fire_wand = evaluate_base_craft_hint_raw(
            "Item Class: Wands\nRarity: Magic\nAttuned Wand\n--------\nItem Level: 76\n--------\n+3 to Level of all Fire Spell Skills\n",
            None,
        );
        assert_eq!(fire_wand.badge, "MAGIC CANVAS");

        // 4. Full 6-mod bricked Rare (no fracture, no jackpot) must NOT flash CRAFT BASE!
        let bricked = evaluate_base_craft_hint_raw(
            "Item Class: Boots\nRarity: Rare\nBrick Walk\nSatin Slippers\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"A\" }\n+10 to maximum Life\n{ Prefix Modifier \"B\" }\n+10 to maximum Mana\n{ Prefix Modifier \"C\" }\n+10 to Evasion Rating\n{ Suffix Modifier \"D\" }\n+10% to Fire Resistance\n{ Suffix Modifier \"E\" }\n+10% to Cold Resistance\n{ Suffix Modifier \"F\" }\n+10% to Lightning Resistance\n",
            None,
        );
        assert!(!bricked.worth_crafting);
        assert_eq!(bricked.open_prefixes, 0);
        assert_eq!(bricked.open_suffixes, 0);
        assert!(bricked.is_craftable);
    }
}
