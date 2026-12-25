#![allow(dead_code)]
//! 1-Click PoB Weighted-Sum Trade2 Search URL Generator.
//!
//! Converts a character's live PoB 2 `StatSensitivity` probes and resistance deficits into a real,
//! instant-buyout (`securable`) Path of Exile 2 Trade2 `type: "weight"` JSON query, URL-encoded
//! into `https://www.pathofexile.com/trade2/search/poe2/<league>?q=<json>` with zero HTTP calls.

use crate::affix::contains_ascii_ci;
use crate::craft::{CraftMod, CraftPool};
use crate::pob::archetypes::StatSensitivity;
use crate::price::economy::percent_encode_component;
use crate::types::SlotTradeLink;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const TRADE2_SEARCH_BASE: &str = "https://www.pathofexile.com/trade2/search/poe2";
const MAX_WEIGHT_FILTERS: usize = 11;

/// Maps a PoB 2 equipment slot or item type (plus optional PoB `base.subType`) into its
/// official GGG Trade2 category slug. Routes `Staff + Warstaff -> weapon.warstaff` and
/// `Shield + Evasion/Buckler -> armour.buckler` without breaking Targes (`Armour/Evasion`).
pub fn slot_to_trade2_category_with_subtype(slot: &str, sub_type: Option<&str>) -> &'static str {
    if let Some(st) = sub_type.map(str::trim).filter(|s| !s.is_empty()) {
        let s_low = slot.trim().to_ascii_lowercase();
        let st_low = st.to_ascii_lowercase();
        if (s_low == "staff" || s_low == "staves" || s_low == "weapon.staff")
            && (st_low.contains("warstaff") || st_low.contains("quarterstaff"))
        {
            return "weapon.warstaff";
        }
        if (s_low == "shield" || s_low == "shields" || s_low == "armour.shield")
            && (st_low == "evasion" || st_low.contains("buckler"))
        {
            return "armour.buckler";
        }
    }
    slot_to_trade2_category(slot)
}

/// Optional build context used to disambiguate slot sub-types (Quarterstaff/Buckler) and
/// Melee vs Projectile Amulets / Gloves.
#[derive(Debug, Clone, Default)]
pub struct TradeUrlContext<'a> {
    pub sub_type: Option<&'a str>,
    pub weapon_types: &'a [String],
    pub main_skill_types: &'a [String],
}

/// Maps a PoB 2 equipment slot or item type into its official GGG Trade2 category slug.
pub fn slot_to_trade2_category(slot: &str) -> &'static str {
    let s = slot.trim();
    match s {
        "armour.helmet" | "Helmet" | "Helmets" => return "armour.helmet",
        "armour.chest" | "Body Armour" | "Body Armours" | "Chest" => return "armour.chest",
        "armour.gloves" | "Gloves" => return "armour.gloves",
        "armour.boots" | "Boots" => return "armour.boots",
        "armour.shield" | "Shield" | "Shields" => return "armour.shield",
        "armour.buckler" | "Buckler" | "Bucklers" => return "armour.buckler",
        "armour.focus" | "Focus" | "Foci" => return "armour.focus",
        "armour.quiver" | "Quiver" | "Quivers" => return "armour.quiver",
        "accessory.ring" | "Ring" | "Rings" | "Ring 1" | "Ring 2" => return "accessory.ring",
        "accessory.amulet" | "Amulet" | "Amulets" => return "accessory.amulet",
        "accessory.belt" | "Belt" | "Belts" => return "accessory.belt",
        "weapon.onemace" | "One Hand Mace" | "One Hand Maces" => return "weapon.onemace",
        "weapon.twomace" | "Two Hand Mace" | "Two Hand Maces" => return "weapon.twomace",
        "weapon.oneaxe" | "One Hand Axe" | "One Hand Axes" => return "weapon.oneaxe",
        "weapon.twoaxe" | "Two Hand Axe" | "Two Hand Axes" => return "weapon.twoaxe",
        "weapon.onesword" | "One Hand Sword" | "One Hand Swords" => return "weapon.onesword",
        "weapon.twosword" | "Two Hand Sword" | "Two Hand Swords" => return "weapon.twosword",
        "weapon.bow" | "Bow" | "Bows" => return "weapon.bow",
        "weapon.crossbow" | "Crossbow" | "Crossbows" => return "weapon.crossbow",
        "weapon.wand" | "Wand" | "Wands" => return "weapon.wand",
        "weapon.staff" | "Staff" | "Staves" => return "weapon.staff",
        "weapon.warstaff" | "weapon.quarterstaff" | "Quarterstaff" | "Quarterstaves" | "Warstaff" => {
            return "weapon.warstaff";
        }
        "weapon.sceptre" | "Sceptre" | "Sceptres" => return "weapon.sceptre",
        "weapon.spear" | "Spear" | "Spears" => return "weapon.spear",
        "weapon.flail" | "Flail" | "Flails" => return "weapon.flail",
        "weapon.dagger" | "Dagger" | "Daggers" => return "weapon.dagger",
        "weapon.claw" | "Claw" | "Claws" => return "weapon.claw",
        "weapon.talisman" | "Talisman" | "Talismans" => return "weapon.talisman",
        "jewel" | "Jewel" | "Jewels" => return "jewel",
        _ => {}
    }

    let low = s.to_ascii_lowercase();
    if low.starts_with("armour.") || low.starts_with("accessory.") || low.starts_with("weapon.") {
        // Unlisted explicit category slug fallback
        if low.contains("quarterstaff") {
            return "weapon.warstaff";
        }
    }
    if low.contains("helmet") || low.contains("helm") {
        "armour.helmet"
    } else if low.contains("body") || low.contains("chest") {
        "armour.chest"
    } else if low.contains("glove") {
        "armour.gloves"
    } else if low.contains("boot") {
        "armour.boots"
    } else if low.contains("buckler") {
        "armour.buckler"
    } else if low.contains("shield") {
        "armour.shield"
    } else if low.contains("focus") || low.contains("foci") {
        "armour.focus"
    } else if low.contains("quiver") {
        "armour.quiver"
    } else if low.contains("ring") {
        "accessory.ring"
    } else if low.contains("amulet") {
        "accessory.amulet"
    } else if low.contains("belt") {
        "accessory.belt"
    } else if low.contains("crossbow") {
        "weapon.crossbow"
    } else if low.contains("bow") {
        "weapon.bow"
    } else if low.contains("quarterstaff") || low.contains("warstaff") {
        "weapon.warstaff"
    } else if low.contains("staff") || low.contains("stave") {
        "weapon.staff"
    } else if low.contains("wand") {
        "weapon.wand"
    } else if low.contains("sceptre") {
        "weapon.sceptre"
    } else if low.contains("spear") {
        "weapon.spear"
    } else if low.contains("flail") {
        "weapon.flail"
    } else if low.contains("dagger") {
        "weapon.dagger"
    } else if low.contains("claw") {
        "weapon.claw"
    } else if low.contains("talisman") {
        "weapon.talisman"
    } else if low.contains("two") && low.contains("mace") {
        "weapon.twomace"
    } else if low.contains("mace") {
        "weapon.onemace"
    } else if low.contains("two") && low.contains("axe") {
        "weapon.twoaxe"
    } else if low.contains("axe") {
        "weapon.oneaxe"
    } else if low.contains("two") && low.contains("sword") {
        "weapon.twosword"
    } else if low.contains("sword") {
        "weapon.onesword"
    } else if low.contains("jewel") {
        "jewel"
    } else if low.contains("weapon 2") {
        "armour.shield"
    } else {
        "weapon"
    }
}

#[inline]
fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

#[inline]
fn finite_stat(map: &HashMap<String, f64>, key: &str) -> f64 {
    map.get(key).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

#[inline]
fn is_ci_stats(base_stats: &HashMap<String, f64>) -> bool {
    if finite_stat(base_stats, "ChaosInoculation") > 0.5
        || finite_stat(base_stats, "ChaosMaximumHitTaken") >= 1e14
    {
        return true;
    }
    let life = finite_stat(base_stats, "Life");
    let es = finite_stat(base_stats, "EnergyShield");
    (life > 0.0 && life <= 5.0 && es > 100.0) || finite_stat(base_stats, "ChaosResist") >= 99.5
}

/// Resolves a PoE 2 `explicit.stat_<hash>` ID from `craft_pool`'s `tradeHashes` metadata first,
/// falling back to verified PoE 2 explicit stat hashes from `src/price/trade_api.rs`.
/// Strictly requires pure single-stat mods (`stats.len() == 1 && trade_hashes.len() == 1`) so
/// hybrid mods with sorted multi-hashes never resolve to the wrong secondary stat hash.
fn resolve_stat_id(
    craft_pool: Option<&CraftPool>,
    group_hints: &[&str],
    stat_needle_lower: &str,
    preferred_tag: Option<&str>,
    fallback_id: &'static str,
) -> String {
    if let Some(pool) = craft_pool {
        let mut fallback_match: Option<&CraftMod> = None;
        for &group in group_hints {
            for m in pool.mods_in_group(group) {
                if m.pool != crate::craft::ModPoolKind::Item
                    || m.stats.len() != 1
                    || m.trade_hashes.len() != 1
                {
                    continue;
                }
                let stat_ok = stat_needle_lower.is_empty()
                    || contains_ascii_ci(&m.stats[0], stat_needle_lower);
                if !stat_ok {
                    continue;
                }
                if let Some(tag) = preferred_tag
                    && m.weight_keys.iter().any(|k| k == tag)
                    && let Some(&h) = m.trade_hashes.first().filter(|&&h| h > 0)
                {
                    return format!("explicit.stat_{h}");
                }
                if fallback_match.is_none() {
                    fallback_match = Some(m);
                }
            }
        }
        if let Some(m) = fallback_match
            && let Some(&h) = m.trade_hashes.first().filter(|&&h| h > 0)
        {
            return format!("explicit.stat_{h}");
        }
    }
    fallback_id.to_string()
}

struct WeightedEntry {
    id: String,
    label: String,
    weight: f64,
    priority_score: f64,
}

fn push_or_boost(entries: &mut Vec<WeightedEntry>, id: String, label: &str, weight: f64, priority: f64) {
    if !weight.is_finite() || weight <= 0.01 {
        return;
    }
    let w = round2(weight.clamp(0.05, 30.0));
    if let Some(existing) = entries.iter_mut().find(|e| e.id == id) {
        existing.weight = round2((existing.weight + w).min(30.0));
        existing.priority_score = existing.priority_score.max(priority);
    } else {
        entries.push(WeightedEntry {
            id,
            label: label.to_string(),
            weight: w,
            priority_score: priority,
        });
    }
}

fn probe_unit_scale(key: &str) -> f64 {
    match key {
        "life" => 100.0,
        "es" => 200.0,
        "armour" | "evasion" => 500.0,
        "armour_ele" => 20.0,
        "spirit" => 30.0,
        "ele_res" => 75.0, // +25% to all 3 elemental resists = 75 total resist points
        "chaos_res" => 20.0,
        "block" => 10.0,
        "atk_spd" | "cast_spd" => 15.0,
        "crit" | "phys_dmg" | "ele_dmg" | "spell_dmg" | "dot_dmg" | "minion_dmg" => 40.0,
        "crit_dmg" => 35.0,
        "all_lvls" => 1.0,
        _ => 25.0,
    }
}

/// Builds a 1-click PoB Weighted-Sum Trade2 search URL for `slot`, capped at `budget_ex`
/// (automatically formatted in `divine` when `>= 1.5 Div`, otherwise `exalted`), using
/// `status: "securable"` (Instant Buyout / Ange-ready) and weights derived directly from
/// live PoB 2 `stat_sensitivities` plus resistance deficit boosts.
pub fn build_weighted_sum_trade_url(
    slot: &str,
    league: &str,
    sensitivities: &[StatSensitivity],
    base_stats: &HashMap<String, f64>,
    budget_ex: f64,
    div_rate: f64,
    craft_pool: Option<&CraftPool>,
) -> SlotTradeLink {
    build_weighted_sum_trade_url_with_context(
        slot,
        league,
        sensitivities,
        base_stats,
        budget_ex,
        div_rate,
        craft_pool,
        &TradeUrlContext::default(),
    )
}

/// Like [`build_weighted_sum_trade_url`], with PoB `sub_type`, equipped weapon types, and
/// main skill tags to accurately route Quarterstaves/Bucklers and Melee vs Projectile Amulets.
#[allow(clippy::too_many_arguments)]
pub fn build_weighted_sum_trade_url_with_context(
    slot: &str,
    league: &str,
    sensitivities: &[StatSensitivity],
    base_stats: &HashMap<String, f64>,
    budget_ex: f64,
    div_rate: f64,
    craft_pool: Option<&CraftPool>,
    ctx: &TradeUrlContext<'_>,
) -> SlotTradeLink {
    let category = slot_to_trade2_category_with_subtype(slot, ctx.sub_type);
    let is_boots = category == "armour.boots";
    let is_chest = category == "armour.chest";
    let is_helm = category == "armour.helmet";
    let is_gloves = category == "armour.gloves";
    let is_amulet = category == "accessory.amulet";
    let is_ring = category == "accessory.ring";
    let is_belt = category == "accessory.belt";
    let is_quiver = category == "armour.quiver";
    let is_shield = matches!(category, "armour.shield" | "armour.buckler");
    let is_focus = category == "armour.focus";
    let is_armour = category.starts_with("armour.") && !is_quiver;
    let is_sceptre = category == "weapon.sceptre";
    let is_caster_weapon = matches!(category, "weapon.wand" | "weapon.staff" | "weapon.sceptre");
    let is_martial_weapon = (category.starts_with("weapon.") || category == "weapon") && !is_caster_weapon;
    let is_weapon = category.starts_with("weapon.") || category == "weapon";
    let is_accessory = category.starts_with("accessory.");

    let ci = is_ci_stats(base_stats);
    let sens_map: HashMap<&str, &StatSensitivity> = sensitivities
        .iter()
        .map(|s| (s.key.as_str(), s))
        .collect();

    let combined_pct = |key: &str| -> f64 {
        sens_map
            .get(key)
            .map(|s| {
                s.dps_pct.max(0.0) * 1.15
                    + s.ehp_pct.max(0.0) * 0.90
                    + s.max_hit_pct.max(0.0) * 0.65
            })
            .unwrap_or(0.0)
    };
    let per_unit_weight = |key: &str, mult: f64| -> (f64, f64) {
        let pct = combined_pct(key);
        if pct <= 0.15 {
            return (0.0, 0.0);
        }
        let unit = probe_unit_scale(key);
        // Scale marginal % impact per 1 unit by 20 so Life ~0.5-1.5, Res ~1.5-3.0, +Lvls ~12-25
        let w = (pct / unit) * 20.0 * mult;
        (w, pct)
    };

    let mut entries: Vec<WeightedEntry> = Vec::with_capacity(14);

    // 1. Slot anchors: Movement Speed on Boots, Spirit on Chest/Amulet/Sceptre
    if is_boots {
        let ms_id = resolve_stat_id(
            craft_pool,
            &["MovementVelocity"],
            "movement speed",
            Some("boots"),
            "explicit.stat_2250533757",
        );
        push_or_boost(&mut entries, ms_id, "Move Speed", 3.5, 22.0);
    }

    if is_chest || is_amulet || is_sceptre {
        let spirit_unres = finite_stat(base_stats, "SpiritUnreserved");
        let (sw, sprio) = per_unit_weight("spirit", 1.2);
        let deficit_boost = if spirit_unres < 0.0 {
            3.0
        } else if spirit_unres < 30.0 || is_sceptre {
            1.4
        } else {
            0.0
        };
        let total_sw = sw + deficit_boost;
        if total_sw > 0.2 {
            let (sp_id, sp_lbl) = if is_sceptre {
                (
                    resolve_stat_id(
                        craft_pool,
                        &["LocalIncreasedSpiritPercent"],
                        "increased spirit",
                        Some("sceptre"),
                        "explicit.stat_3984865854",
                    ),
                    "% Spirit",
                )
            } else {
                (
                    resolve_stat_id(
                        craft_pool,
                        &["BaseSpirit"],
                        "to spirit",
                        None,
                        "explicit.stat_3981240776",
                    ),
                    "Spirit",
                )
            };
            push_or_boost(&mut entries, sp_id, sp_lbl, total_sw, sprio.max(deficit_boost * 4.0));
        }
    }

    // 2. Core defensive pools & mitigation mapped from live PoB sensitivities
    if !is_weapon && !is_quiver {
        // Maximum Life (skip for CI)
        if !ci {
            let (lw, lprio) = per_unit_weight("life", 1.0);
            let base_w = if lw > 0.05 { lw } else { 0.8 };
            let life_id = resolve_stat_id(
                craft_pool,
                &["IncreasedLife"],
                "maximum life",
                None,
                "explicit.stat_3299347043",
            );
            push_or_boost(&mut entries, life_id, "Life", base_w, lprio.max(6.0));
        }

        // Energy Shield
        let (esw, esprio) = per_unit_weight("es", 1.0);
        if esw > 0.05 || ci {
            let w = if esw > 0.05 { esw } else { 1.0 };
            let es_id = if is_armour {
                "explicit.stat_4052037485".to_string() // +# to maximum Energy Shield (Local)
            } else {
                resolve_stat_id(
                    craft_pool,
                    &["EnergyShield"],
                    "maximum energy shield",
                    None,
                    "explicit.stat_3489782002",
                )
            };
            push_or_boost(&mut entries, es_id, "ES", w, esprio.max(if ci { 14.0 } else { 4.0 }));
        }

        // Armour / Evasion / Block / Armour-applies-to-Ele on armour slots
        if is_armour {
            let (aw, aprio) = per_unit_weight("armour", 1.0);
            if aw > 0.05 {
                push_or_boost(
                    &mut entries,
                    "explicit.stat_3484657501".to_string(),
                    "Armour",
                    aw,
                    aprio,
                );
            }
            let (ew, eprio) = per_unit_weight("evasion", 1.0);
            if ew > 0.05 {
                push_or_boost(
                    &mut entries,
                    "explicit.stat_53045048".to_string(),
                    "Evasion",
                    ew,
                    eprio,
                );
            }
            let (aew, aeprio) = per_unit_weight("armour_ele", 1.0);
            if aew > 0.05 {
                let id = resolve_stat_id(
                    craft_pool,
                    &["ArmourAppliesToElementalDamage"],
                    "armour also applies to elemental",
                    None,
                    "explicit.stat_3362812763",
                );
                push_or_boost(&mut entries, id, "Armour→Ele", aew, aeprio);
            }
            if is_shield {
                let (bw, bprio) = per_unit_weight("block", 1.1);
                if bw > 0.05 {
                    push_or_boost(
                        &mut entries,
                        "explicit.stat_2481353198".to_string(),
                        "Block",
                        bw,
                        bprio,
                    );
                }
            }
        }
    }

    // 3. Offensive sensitivities mapped per compatible slot
    let has_skill_type = |needle: &str| {
        ctx.main_skill_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case(needle))
    };
    let has_melee_weapon = ctx.weapon_types.iter().any(|w| {
        let l = w.to_ascii_lowercase();
        l.contains("mace")
            || l.contains("axe")
            || l.contains("sword")
            || l.contains("quarterstaff")
            || l.contains("warstaff")
            || l.contains("flail")
            || l.contains("dagger")
            || l.contains("claw")
            || l.contains("talisman")
            || l.contains("spear")
    });
    let has_proj_weapon = ctx.weapon_types.iter().any(|w| {
        let l = w.to_ascii_lowercase();
        l.contains("bow") || l.contains("crossbow") || l.contains("quiver")
    });
    let is_melee_build = has_skill_type("Melee")
        || (has_melee_weapon && !has_skill_type("Projectile") && !has_proj_weapon);
    let is_proj_build = has_skill_type("Projectile") || has_proj_weapon;

    let can_roll_atk = is_martial_weapon || is_gloves || is_ring || is_quiver || is_amulet;
    let can_roll_spell = (is_caster_weapon && !is_sceptre) || is_focus || is_amulet || is_ring;
    let can_roll_levels = is_weapon || is_amulet || is_gloves || is_helm || is_focus || is_quiver;

    if can_roll_levels {
        let (lv_w, lv_prio) = per_unit_weight("all_lvls", 0.65);
        if lv_w > 0.5 {
            let is_minion = combined_pct("minion_dmg") >= 1.5;
            let is_spell = combined_pct("spell_dmg") >= 1.5
                || combined_pct("cast_spd") >= 1.5
                || has_skill_type("Spell");
            let lvl_opt: Option<(&'static str, &'static str)> = if is_helm {
                // PoE 2 Helmets can only roll +Minion Skills, never +Spell/+Melee/+Proj
                is_minion.then_some(("explicit.stat_2162097452", "+Minion Lvls"))
            } else if is_sceptre {
                is_minion.then_some(("explicit.stat_2162097452", "+Minion Lvls"))
            } else if is_focus {
                is_spell.then_some(("explicit.stat_124131830", "+Spell Lvls"))
            } else if is_caster_weapon {
                Some(("explicit.stat_124131830", "+Spell Lvls"))
            } else if matches!(category, "weapon.bow" | "weapon.crossbow" | "armour.quiver") {
                Some(("explicit.stat_1202301673", "+Proj Lvls"))
            } else if is_gloves {
                (!is_spell && (!is_proj_build || is_melee_build))
                    .then_some(("explicit.stat_9187492", "+Melee Lvls"))
            } else if is_martial_weapon {
                Some(("explicit.stat_9187492", "+Melee Lvls"))
            } else if is_amulet {
                if is_minion {
                    Some(("explicit.stat_2162097452", "+Minion Lvls"))
                } else if is_spell && !is_melee_build {
                    Some(("explicit.stat_124131830", "+Spell Lvls"))
                } else if has_skill_type("Melee") {
                    Some(("explicit.stat_9187492", "+Melee Lvls"))
                } else if is_proj_build {
                    Some(("explicit.stat_1202301673", "+Proj Lvls"))
                } else if is_melee_build {
                    Some(("explicit.stat_9187492", "+Melee Lvls"))
                } else {
                    Some(("explicit.stat_1202301673", "+Proj Lvls"))
                }
            } else {
                None
            };
            if let Some((lvl_id, lvl_lbl)) = lvl_opt {
                push_or_boost(&mut entries, lvl_id.to_string(), lvl_lbl, lv_w, lv_prio);
            }
        }
    }

    if can_roll_atk {
        let (as_w, as_prio) = per_unit_weight("atk_spd", 1.0);
        if as_w > 0.05 {
            let as_id = if is_martial_weapon {
                "explicit.stat_210067635".to_string() // #% increased Attack Speed (Local)
            } else {
                "explicit.stat_681332047".to_string()
            };
            push_or_boost(&mut entries, as_id, "Atk Spd", as_w, as_prio);
        }
        let (pw, pprio) = per_unit_weight("phys_dmg", 1.0);
        if pw > 0.05 {
            if is_martial_weapon {
                push_or_boost(
                    &mut entries,
                    "explicit.stat_1509134228".to_string(),
                    "Phys Dmg",
                    pw,
                    pprio,
                );
            } else if is_quiver || is_ring || is_gloves {
                push_or_boost(
                    &mut entries,
                    "explicit.stat_3032590688".to_string(),
                    "Flat Phys",
                    pw,
                    pprio,
                );
            }
        }
        let (ew, eprio) = per_unit_weight("ele_dmg", 1.0);
        if ew > 0.05 && (is_martial_weapon || is_quiver || is_ring || is_belt) {
            push_or_boost(
                &mut entries,
                "explicit.stat_387439868".to_string(),
                "Ele Atk Dmg",
                ew,
                eprio,
            );
        }
    }

    if can_roll_spell {
        let (cs_w, cs_prio) = per_unit_weight("cast_spd", 1.0);
        if cs_w > 0.05 {
            push_or_boost(
                &mut entries,
                "explicit.stat_2891184298".to_string(),
                "Cast Spd",
                cs_w,
                cs_prio,
            );
        }
        let (sp_w, sp_prio) = per_unit_weight("spell_dmg", 1.0);
        if sp_w > 0.05 {
            push_or_boost(
                &mut entries,
                "explicit.stat_2974417149".to_string(),
                "Spell Dmg",
                sp_w,
                sp_prio,
            );
        }
    }

    if (is_weapon && !is_sceptre) || is_focus || is_quiver || is_amulet || is_gloves || is_helm {
        let (cw, cprio) = per_unit_weight("crit", 1.0);
        if cw > 0.05 {
            let (crit_id, crit_lbl) = if is_martial_weapon {
                ("explicit.stat_518292764", "Crit Chance")
            } else if is_caster_weapon || is_focus {
                ("explicit.stat_737908626", "Spell Crit")
            } else {
                ("explicit.stat_587431675", "Crit Chance")
            };
            push_or_boost(&mut entries, crit_id.to_string(), crit_lbl, cw, cprio);
        }
        let (cdw, cdprio) = per_unit_weight("crit_dmg", 1.0);
        if cdw > 0.05 {
            let cd_id = if is_martial_weapon {
                "explicit.stat_2694482655"
            } else {
                "explicit.stat_3556824919"
            };
            push_or_boost(&mut entries, cd_id.to_string(), "Crit Dmg", cdw, cdprio);
        }
    }

    if is_sceptre || is_helm || is_amulet || is_focus {
        let (mw, mprio) = per_unit_weight("minion_dmg", 1.0);
        if mw > 0.05 {
            let (m_id, m_lbl) = if is_sceptre {
                ("explicit.stat_1798257884", "Ally Dmg")
            } else {
                ("explicit.stat_1589917703", "Minion Dmg")
            };
            push_or_boost(&mut entries, m_id.to_string(), m_lbl, mw, mprio);
        }
    }

    // 4. Resistances + Automatic Deficit Boost (Armour & Accessories!)
    if !is_weapon && !is_quiver {
        let fire_res = finite_stat(base_stats, "FireResist");
        let cold_res = finite_stat(base_stats, "ColdResist");
        let light_res = finite_stat(base_stats, "LightningResist");
        let fire_cap = base_stats
            .get("FireResistMax")
            .copied()
            .filter(|&v| v.is_finite() && v > 1.0)
            .unwrap_or(75.0);
        let cold_cap = base_stats
            .get("ColdResistMax")
            .copied()
            .filter(|&v| v.is_finite() && v > 1.0)
            .unwrap_or(75.0);
        let light_cap = base_stats
            .get("LightningResistMax")
            .copied()
            .filter(|&v| v.is_finite() && v > 1.0)
            .unwrap_or(75.0);

        let has_res_stats = base_stats.contains_key("FireResist")
            || base_stats.contains_key("ColdResist")
            || base_stats.contains_key("LightningResist");

        let fire_def = if has_res_stats { (fire_cap - fire_res).max(0.0) } else { 0.0 };
        let cold_def = if has_res_stats { (cold_cap - cold_res).max(0.0) } else { 0.0 };
        let light_def = if has_res_stats { (light_cap - light_res).max(0.0) } else { 0.0 };

        let (er_w, er_prio) = per_unit_weight("ele_res", 1.0);
        let base_ele_w = er_w.max(0.6);

        let fire_w = base_ele_w + (fire_def * 0.12).min(4.5);
        let cold_w = base_ele_w + (cold_def * 0.12).min(4.5);
        let light_w = base_ele_w + (light_def * 0.12).min(4.5);

        let fire_id = resolve_stat_id(
            craft_pool,
            &["FireResistance"],
            "fire resistance",
            None,
            "explicit.stat_3372524247",
        );
        let cold_id = resolve_stat_id(
            craft_pool,
            &["ColdResistance"],
            "cold resistance",
            None,
            "explicit.stat_4220027924",
        );
        let light_id = resolve_stat_id(
            craft_pool,
            &["LightningResistance"],
            "lightning resistance",
            None,
            "explicit.stat_1671376347",
        );

        if fire_def > 0.5 || er_w > 0.1 || is_accessory || is_armour {
            push_or_boost(
                &mut entries,
                fire_id,
                if fire_def > 0.5 { "Fire Res★" } else { "Fire Res" },
                fire_w,
                er_prio + fire_def * 0.45,
            );
        }
        if cold_def > 0.5 || er_w > 0.1 || is_accessory || is_armour {
            push_or_boost(
                &mut entries,
                cold_id,
                if cold_def > 0.5 { "Cold Res★" } else { "Cold Res" },
                cold_w,
                er_prio + cold_def * 0.45,
            );
        }
        if light_def > 0.5 || er_w > 0.1 || is_accessory || is_armour {
            push_or_boost(
                &mut entries,
                light_id,
                if light_def > 0.5 { "Light Res★" } else { "Light Res" },
                light_w,
                er_prio + light_def * 0.45,
            );
        }

        if is_ring || is_amulet || is_shield {
            let all_id = resolve_stat_id(
                craft_pool,
                &["AllResistances"],
                "all elemental resistances",
                None,
                "explicit.stat_2901986750",
            );
            let all_w = fire_w + cold_w + light_w;
            push_or_boost(
                &mut entries,
                all_id,
                "All Ele Res",
                all_w,
                er_prio + (fire_def + cold_def + light_def) * 0.25,
            );
        }

        if !ci {
            let chaos_res = finite_stat(base_stats, "ChaosResist");
            let chaos_def = if base_stats.contains_key("ChaosResist") && chaos_res < 35.0 {
                (35.0 - chaos_res).max(0.0)
            } else {
                0.0
            };
            let (ch_w, ch_prio) = per_unit_weight("chaos_res", 1.0);
            let total_ch = ch_w + (chaos_def * 0.10).min(3.5);
            if total_ch > 0.2 {
                let ch_id = resolve_stat_id(
                    craft_pool,
                    &["ChaosResistance"],
                    "chaos resistance",
                    None,
                    "explicit.stat_2923486259",
                );
                push_or_boost(
                    &mut entries,
                    ch_id,
                    if chaos_def > 0.5 { "Chaos Res★" } else { "Chaos Res" },
                    total_ch,
                    ch_prio + chaos_def * 0.35,
                );
            }
        }
    }

    // Ensure weapon/quiver queries always have at least 2 meaningful weighted entries even if sensitivities are empty
    if entries.is_empty() {
        if is_sceptre {
            push_or_boost(&mut entries, "explicit.stat_3984865854".into(), "% Spirit", 2.0, 12.0);
            push_or_boost(&mut entries, "explicit.stat_1798257884".into(), "Ally Dmg", 1.5, 10.0);
            push_or_boost(&mut entries, "explicit.stat_2162097452".into(), "+Minion Lvls", 15.0, 11.0);
        } else if is_caster_weapon {
            push_or_boost(&mut entries, "explicit.stat_2974417149".into(), "Spell Dmg", 1.5, 10.0);
            push_or_boost(&mut entries, "explicit.stat_2891184298".into(), "Cast Spd", 2.0, 9.0);
            push_or_boost(&mut entries, "explicit.stat_124131830".into(), "+Spell Lvls", 15.0, 12.0);
        } else if is_quiver {
            push_or_boost(&mut entries, "explicit.stat_3032590688".into(), "Flat Phys", 1.5, 10.0);
            push_or_boost(&mut entries, "explicit.stat_681332047".into(), "Atk Spd", 2.5, 9.0);
            push_or_boost(&mut entries, "explicit.stat_1202301673".into(), "+Proj Lvls", 15.0, 12.0);
        } else {
            push_or_boost(&mut entries, "explicit.stat_1509134228".into(), "Phys Dmg", 1.5, 10.0);
            push_or_boost(&mut entries, "explicit.stat_210067635".into(), "Atk Spd", 2.5, 9.0);
            push_or_boost(&mut entries, "explicit.stat_518292764".into(), "Crit Chance", 1.5, 8.0);
        }
    }

    // Rank highest-signal weights first, cap to Trade2-friendly size
    entries.sort_by(|a, b| {
        b.priority_score
            .total_cmp(&a.priority_score)
            .then_with(|| b.weight.total_cmp(&a.weight))
            .then_with(|| a.id.cmp(&b.id))
    });
    entries.truncate(MAX_WEIGHT_FILTERS);

    let top_weights_summary = entries
        .iter()
        .take(4)
        .map(|e| e.label.as_str())
        .collect::<Vec<_>>()
        .join(" · ");

    let weight_filters: Vec<Value> = entries
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "value": { "weight": e.weight }
            })
        })
        .collect();

    // Price cap in trade_filters (exalted or divine when >= 1.5 Div)
    let eff_div = if div_rate.is_finite() && div_rate > 0.0 {
        div_rate
    } else {
        100.0
    };
    let eff_budget = if budget_ex.is_finite() && budget_ex > 0.0 {
        budget_ex
    } else {
        50.0
    };
    let mut trade_f = Map::new();
    trade_f.insert("collapse".to_string(), json!({ "option": "true" }));
    if eff_budget >= 1.5 * eff_div {
        let div_max = ((eff_budget / eff_div) * 10.0).round() / 10.0;
        trade_f.insert(
            "price".to_string(),
            json!({ "option": "divine", "max": div_max }),
        );
    } else {
        let ex_max = eff_budget.ceil().max(1.0) as i64;
        trade_f.insert(
            "price".to_string(),
            json!({ "option": "exalted", "max": ex_max }),
        );
    }

    let query = json!({
        "query": {
            "status": { "option": "securable" },
            "stats": [
                {
                    "type": "weight",
                    "filters": weight_filters,
                    "value": { "min": 1 }
                }
            ],
            "filters": {
                "type_filters": {
                    "filters": {
                        "category": { "option": category },
                        "rarity": { "option": "nonunique" }
                    }
                },
                "trade_filters": {
                    "filters": Value::Object(trade_f)
                }
            }
        },
        "sort": { "statgroup.0": "desc" }
    });

    let compact_json = serde_json::to_string(&query).unwrap_or_else(|_| "{}".to_string());
    let clean_league = if league.trim().is_empty() {
        "Standard"
    } else {
        league.trim()
    };
    let enc_league = percent_encode_component(clean_league);
    let enc_query = percent_encode_component(&compact_json);
    let trade_url = format!("{TRADE2_SEARCH_BASE}/{enc_league}?q={enc_query}");

    let budget_label = if eff_budget >= 1.5 * eff_div {
        let d = ((eff_budget / eff_div) * 10.0).round() / 10.0;
        format!("≤{d:.1} Div")
    } else {
        format!("≤{:.0} Ex", eff_budget.ceil())
    };
    let label = format!("{slot} ({budget_label})");

    SlotTradeLink {
        slot: slot.to_string(),
        label,
        trade_url,
        top_weights_summary,
        budget_ex: eff_budget,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn percent_decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(v) = u8::from_str_radix(hex, 16)
            {
                out.push(v);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8(out).expect("valid utf8 decoded query")
    }

    fn decode_query_from_url(url: &str) -> Value {
        let (_, q_part) = url.split_once("?q=").expect("URL must contain ?q=");
        let raw_json = percent_decode(q_part);
        serde_json::from_str(&raw_json).expect("query param must decode to valid JSON")
    }

    #[test]
    fn generates_valid_securable_weighted_sum_url_with_exalt_and_divine_caps() {
        let sens = vec![
            StatSensitivity {
                key: "life".into(),
                label: "+100 Max Life".into(),
                unit: "+100 max Life".into(),
                dps_pct: 0.0,
                ehp_pct: 5.0,
                max_hit_pct: 4.5,
            },
            StatSensitivity {
                key: "armour".into(),
                label: "+500 Armour".into(),
                unit: "+500 Armour".into(),
                dps_pct: 0.0,
                ehp_pct: 4.0,
                max_hit_pct: 3.0,
            },
        ];
        let mut base = HashMap::new();
        base.insert("Life".into(), 2800.0);
        base.insert("FireResist".into(), 75.0);
        base.insert("ColdResist".into(), 75.0);
        base.insert("LightningResist".into(), 75.0);

        // Exalt budget (< 1.5 Div)
        let boots = build_weighted_sum_trade_url(
            "Boots",
            "Conquerors of Wraeclast",
            &sens,
            &base,
            60.0,
            100.0,
            None,
        );
        assert!(boots.trade_url.starts_with(
            "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q="
        ));
        let q = decode_query_from_url(&boots.trade_url);
        assert_eq!(q["query"]["status"]["option"], "securable");
        assert_eq!(q["query"]["filters"]["type_filters"]["filters"]["category"]["option"], "armour.boots");
        assert_eq!(q["query"]["filters"]["trade_filters"]["filters"]["price"]["option"], "exalted");
        assert_eq!(q["query"]["filters"]["trade_filters"]["filters"]["price"]["max"], 60);
        assert_eq!(q["query"]["stats"][0]["type"], "weight");
        let filters = q["query"]["stats"][0]["filters"].as_array().unwrap();
        assert!(
            filters.iter().any(|f| f["id"] == "explicit.stat_2250533757"),
            "Boots weighted sum must include Movement Speed hash"
        );
        assert!(
            filters.iter().any(|f| f["id"] == "explicit.stat_3299347043"),
            "Boots weighted sum must include Life hash"
        );

        // Divine budget (>= 1.5 Div)
        let chest = build_weighted_sum_trade_url(
            "Body Armour",
            "Standard",
            &sens,
            &base,
            250.0,
            100.0,
            None,
        );
        let cq = decode_query_from_url(&chest.trade_url);
        assert_eq!(cq["query"]["filters"]["trade_filters"]["filters"]["price"]["option"], "divine");
        assert_eq!(cq["query"]["filters"]["trade_filters"]["filters"]["price"]["max"], 2.5);
    }

    #[test]
    fn uncapped_resist_deficit_boosts_matching_resist_weight() {
        let sens = vec![StatSensitivity {
            key: "life".into(),
            ehp_pct: 4.0,
            ..Default::default()
        }];
        let mut base_capped = HashMap::new();
        base_capped.insert("Life".into(), 2500.0);
        base_capped.insert("FireResist".into(), 75.0);
        base_capped.insert("ColdResist".into(), 75.0);
        base_capped.insert("LightningResist".into(), 75.0);

        let mut base_uncapped = base_capped.clone();
        base_uncapped.insert("ColdResist".into(), 45.0); // 30% Cold deficit!

        let link_cap = build_weighted_sum_trade_url("Ring 1", "Standard", &sens, &base_capped, 40.0, 100.0, None);
        let link_uncap = build_weighted_sum_trade_url("Ring 1", "Standard", &sens, &base_uncapped, 40.0, 100.0, None);

        let q_cap = decode_query_from_url(&link_cap.trade_url);
        let q_uncap = decode_query_from_url(&link_uncap.trade_url);
        let weight_of = |q: &Value, id: &str| -> f64 {
            q["query"]["stats"][0]["filters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["id"] == id)
                .and_then(|f| f["value"]["weight"].as_f64())
                .unwrap_or(0.0)
        };
        let cold_cap = weight_of(&q_cap, "explicit.stat_4220027924");
        let cold_uncap = weight_of(&q_uncap, "explicit.stat_4220027924");
        let fire_uncap = weight_of(&q_uncap, "explicit.stat_3372524247");
        assert!(
            cold_uncap > cold_cap + 1.5,
            "Cold deficit must boost Cold Res weight: cap={cold_cap}, uncap={cold_uncap}"
        );
        assert!(
            cold_uncap > fire_uncap + 1.5,
            "Uncapped Cold Res ({cold_uncap}) must outweigh capped Fire Res ({fire_uncap})"
        );
    }

    #[test]
    fn resolves_real_trade_hashes_from_craft_pool_and_maps_all_weapon_categories() {
        assert_eq!(slot_to_trade2_category("Quarterstaff"), "weapon.warstaff");
        assert_eq!(slot_to_trade2_category("Crossbow"), "weapon.crossbow");
        assert_eq!(slot_to_trade2_category("Two Hand Mace"), "weapon.twomace");
        assert_eq!(slot_to_trade2_category("Spear"), "weapon.spear");
        assert_eq!(slot_to_trade2_category("Focus"), "armour.focus");
        assert_eq!(slot_to_trade2_category("Buckler"), "armour.buckler");

        let mut export = crate::craft::CraftPoolExport::default();
        export.mods.push(CraftMod {
            id: "IncreasedLife8".into(),
            pool: crate::craft::ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Virile".into(),
            group: "IncreasedLife".into(),
            level: 54,
            stats: vec!["+(120-139) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![3299347043],
        });
        let pool = CraftPool::from_export(export);
        let link = build_weighted_sum_trade_url(
            "Ring 1",
            "Standard",
            &[],
            &HashMap::new(),
            30.0,
            100.0,
            Some(&pool),
        );
        let q = decode_query_from_url(&link.trade_url);
        let filters = q["query"]["stats"][0]["filters"].as_array().unwrap();
        assert!(filters.iter().any(|f| f["id"] == "explicit.stat_3299347043"));

        // CI build skips Life & Chaos Res and includes ES + Spirit on Body Armour with Spirit deficit
        let mut ci_base = HashMap::new();
        ci_base.insert("Life".into(), 1.0);
        ci_base.insert("EnergyShield".into(), 6000.0);
        ci_base.insert("SpiritUnreserved".into(), -10.0);
        let ci_chest = build_weighted_sum_trade_url(
            "Body Armour",
            "Standard",
            &[],
            &ci_base,
            100.0,
            100.0,
            None,
        );
        let ci_q = decode_query_from_url(&ci_chest.trade_url);
        let ci_filters = ci_q["query"]["stats"][0]["filters"].as_array().unwrap();
        assert!(ci_filters.iter().any(|f| f["id"] == "explicit.stat_3981240776"), "Spirit deficit chest must weight +Spirit");
        assert!(ci_filters.iter().any(|f| f["id"] == "explicit.stat_4052037485"), "CI chest must weight local ES");
        assert!(!ci_filters.iter().any(|f| f["id"] == "explicit.stat_3299347043"), "CI chest must NOT weight Life");
        assert!(!ci_filters.iter().any(|f| f["id"] == "explicit.stat_2923486259"), "CI chest must NOT weight Chaos Res");
    }

    #[test]
    fn routes_quarterstaff_buckler_and_slot_accurate_poe2_1_0_hashes() {
        // 1. SubType routing: Staff + Warstaff -> weapon.warstaff; Shield + Evasion -> armour.buckler; Targe stays armour.shield
        assert_eq!(slot_to_trade2_category_with_subtype("Staff", Some("Warstaff")), "weapon.warstaff");
        assert_eq!(slot_to_trade2_category_with_subtype("Staff", None), "weapon.staff");
        assert_eq!(slot_to_trade2_category_with_subtype("Shield", Some("Evasion")), "armour.buckler");
        assert_eq!(slot_to_trade2_category_with_subtype("Shield", Some("Buckler")), "armour.buckler");
        assert_eq!(slot_to_trade2_category_with_subtype("Shield", Some("Armour/Evasion")), "armour.shield");

        let sens = vec![
            StatSensitivity { key: "all_lvls".into(), dps_pct: 12.0, ..Default::default() },
            StatSensitivity { key: "phys_dmg".into(), dps_pct: 8.0, ..Default::default() },
            StatSensitivity { key: "crit".into(), dps_pct: 7.0, ..Default::default() },
            StatSensitivity { key: "crit_dmg".into(), dps_pct: 7.0, ..Default::default() },
            StatSensitivity { key: "dot_dmg".into(), dps_pct: 6.0, ..Default::default() },
            StatSensitivity { key: "minion_dmg".into(), dps_pct: 0.0, ..Default::default() },
        ];

        // 2. Quarterstaff (Staff + subType Warstaff) -> weapon.warstaff with melee/weapon crit hashes, NO Spell Lvls, NO 967627487
        let qstaff = build_weighted_sum_trade_url_with_context(
            "Staff",
            "Standard",
            &sens,
            &HashMap::new(),
            100.0,
            100.0,
            None,
            &TradeUrlContext { sub_type: Some("Warstaff"), ..Default::default() },
        );
        let qq = decode_query_from_url(&qstaff.trade_url);
        assert_eq!(qq["query"]["filters"]["type_filters"]["filters"]["category"]["option"], "weapon.warstaff");
        let qf = qq["query"]["stats"][0]["filters"].as_array().unwrap();
        assert!(qf.iter().any(|f| f["id"] == "explicit.stat_9187492"), "Quarterstaff must weight +Melee Lvls");
        assert!(qf.iter().any(|f| f["id"] == "explicit.stat_518292764"), "Weapon must weight local Crit Chance");
        assert!(qf.iter().any(|f| f["id"] == "explicit.stat_2694482655"), "Weapon must weight local Crit Dmg Bonus");
        assert!(!qf.iter().any(|f| f["id"] == "explicit.stat_124131830"), "Quarterstaff must NOT weight +Spell Lvls");
        assert!(!qf.iter().any(|f| f["id"] == "explicit.stat_967627487"), "Non-rollable DoT hash must never be emitted");

        // 3. Melee vs Projectile Amulet disambiguation
        let melee_am = build_weighted_sum_trade_url_with_context(
            "Amulet",
            "Standard",
            &sens,
            &HashMap::new(),
            80.0,
            100.0,
            None,
            &TradeUrlContext {
                weapon_types: &["Two Hand Mace".into()],
                main_skill_types: &["Attack".into(), "Melee".into(), "Slam".into()],
                ..Default::default()
            },
        );
        let melee_am_f = decode_query_from_url(&melee_am.trade_url)["query"]["stats"][0]["filters"].clone();
        assert!(melee_am_f.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_9187492"));
        assert!(!melee_am_f.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_1202301673"));

        let proj_am = build_weighted_sum_trade_url_with_context(
            "Amulet",
            "Standard",
            &sens,
            &HashMap::new(),
            80.0,
            100.0,
            None,
            &TradeUrlContext {
                weapon_types: &["Bow".into()],
                main_skill_types: &["Attack".into(), "Projectile".into()],
                ..Default::default()
            },
        );
        let proj_am_f = decode_query_from_url(&proj_am.trade_url)["query"]["stats"][0]["filters"].clone();
        assert!(proj_am_f.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_1202301673"));

        // 4. Ring / Quiver Phys maps to flat 3032590688; Non-minion Helmet excludes +Skill Lvls
        let ring = build_weighted_sum_trade_url("Ring 1", "Standard", &sens, &HashMap::new(), 50.0, 100.0, None);
        let rf = decode_query_from_url(&ring.trade_url)["query"]["stats"][0]["filters"].clone();
        assert!(rf.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_3032590688"));
        assert!(!rf.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_1509134228"));

        let helm = build_weighted_sum_trade_url("Helmet", "Standard", &sens, &HashMap::new(), 50.0, 100.0, None);
        let hf = decode_query_from_url(&helm.trade_url)["query"]["stats"][0]["filters"].clone();
        assert!(!hf.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_124131830" || f["id"] == "explicit.stat_2162097452"));

        // 5. Sceptre uses %Spirit (3984865854) and Ally Dmg (1798257884); Focus uses Spell Crit (737908626)
        let minion_sens = vec![
            StatSensitivity { key: "minion_dmg".into(), dps_pct: 10.0, ..Default::default() },
            StatSensitivity { key: "spirit".into(), dps_pct: 8.0, ..Default::default() },
            StatSensitivity { key: "all_lvls".into(), dps_pct: 12.0, ..Default::default() },
        ];
        let sceptre = build_weighted_sum_trade_url("Sceptre", "Standard", &minion_sens, &HashMap::new(), 80.0, 100.0, None);
        let sf = decode_query_from_url(&sceptre.trade_url)["query"]["stats"][0]["filters"].clone();
        assert!(sf.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_3984865854"));
        assert!(sf.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_1798257884"));

        let spell_sens = vec![
            StatSensitivity { key: "spell_dmg".into(), dps_pct: 9.0, ..Default::default() },
            StatSensitivity { key: "crit".into(), dps_pct: 7.0, ..Default::default() },
        ];
        let focus = build_weighted_sum_trade_url("Focus", "Standard", &spell_sens, &HashMap::new(), 80.0, 100.0, None);
        let ff = decode_query_from_url(&focus.trade_url)["query"]["stats"][0]["filters"].clone();
        assert!(ff.as_array().unwrap().iter().any(|f| f["id"] == "explicit.stat_737908626"));

        // 6. resolve_stat_id ignores hybrid multi-stat/multi-hash mods and matches EnergyShield / LocalIncreasedSpiritPercent
        let mut export = crate::craft::CraftPoolExport::default();
        export.mods.push(CraftMod {
            id: "HybridESStun".into(),
            pool: crate::craft::ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Hybrid".into(),
            group: "EnergyShield".into(),
            level: 10,
            stats: vec!["+(10-15) to maximum Energy Shield".into(), "+20 to Stun Threshold".into()],
            weight_keys: vec!["amulet".into()],
            weight_vals: vec![1],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![111111, 3489782002],
        });
        export.mods.push(CraftMod {
            id: "PureES".into(),
            pool: crate::craft::ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Shining".into(),
            group: "EnergyShield".into(),
            level: 10,
            stats: vec!["+(10-15) to maximum Energy Shield".into()],
            weight_keys: vec!["amulet".into()],
            weight_vals: vec![1],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![3489782002],
        });
        let pool = CraftPool::from_export(export);
        assert_eq!(
            resolve_stat_id(Some(&pool), &["EnergyShield"], "maximum energy shield", None, "fallback"),
            "explicit.stat_3489782002"
        );
    }
}
