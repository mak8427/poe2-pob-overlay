//! HUD verdicts, Hero KPIs, PoB stats, Build Doctor, Breakage, ROI, Anoints, Guide, and Controls tooltips.

use super::{
    RichTooltip, explain_craft_tab_button, explain_maps_header_btn, fmt_ex_plain, glossary_tooltip,
};
use crate::pob::archetypes::{
    BuildArchetypeReport, ComboState, ComboStatus, ItemDemandReport, OptimizationTip,
    WeaponSetAudit, human_affix_label,
};
use crate::types::{
    BreakageSeverity, ComparisonResult, DoctorCategory, DoctorSeverity, GuideItemMatch,
    GuidePassiveNode, GuideSkillGroupCheck, RoiCategory, SkillDelta, SlotEvaluation,
    UpgradeTierCode, WaystoneSeverity,
};
use crate::ui::format::{fmt_inf, fmt_num, fmt_pct, res_cap};

pub(crate) fn explain_verdict(
    res: &ComparisonResult,
    eval: Option<&SlotEvaluation>,
) -> RichTooltip {
    if let Some(ws) = &res.waystone {
        let bricks = ws
            .mods
            .iter()
            .filter(|m| m.severity == WaystoneSeverity::Brick)
            .count();
        let warns = ws
            .mods
            .iter()
            .filter(|m| m.severity == WaystoneSeverity::Warn)
            .count();
        let summary = if bricks > 0 {
            format!(
                "Skip or reroll this T{} [[waystone|Waystone]]: **{} brick mod(s)** counter your build.",
                ws.tier, bricks
            )
        } else if warns > 0 {
            format!(
                "Runnable T{} [[waystone|Waystone]] with **{} warning(s)** across {} explicit mods.",
                ws.tier,
                warns,
                ws.mods.len()
            )
        } else {
            format!(
                "Clean T{} [[waystone|Waystone]]: all **{} explicit mods** are safe for your build.",
                ws.tier,
                ws.mods.len()
            )
        };
        return RichTooltip::new(
            format!("Waystone Verdict: {}", ws.verdict),
            "waystone",
            summary,
        )
        .badge(format!("{bricks} Brick · {warns} Warn"))
        .section(
            "What To Do",
            if bricks > 0 {
                "✕ At least one **BRICK** mod hard-counters your build.\n⚒ Reroll it, sell it, or stash it for an alt."
            } else if warns > 0 {
                "⚠ Runnable with care.\n🛡 Hover each **WARN** row below to check the exact hazard before opening."
            } else {
                "✓ Zero brick or warning mods detected.\n✦ Safe to juice and run right away."
            },
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "max_hit", "resistances"]);
    }
    if res.price_only {
        return RichTooltip::new(
            "Market Valuation Card",
            "pricing",
            "Not equippable gear, so the HUD jumps straight to live [[fair_value|Fair Value]] pricing.",
        )
        .badge("Price-Only")
        .section(
            "How It Prices",
            "◈ Stackables and uniques use instant cached league rates (<1 ms).\n✓ Rare and non-stackable items pull live anti-fixer Trade2 comps.",
        )
        .keywords(&["fair_value", "price_fixer", "instant_buyout"]);
    }
    let Some(ev) = eval else {
        return RichTooltip::new(
            "Comparison Verdict",
            "build",
            "Overall upgrade or downgrade call simulated directly in Path of Building 2.",
        )
        .keywords(&["verdict_tiers"]);
    };
    if let Some(tr) = &ev.tier_report {
        let mut tip = RichTooltip::new(
            format!("{} ({})", tr.label, tr.tier_code),
            "build",
            format!(
                "PoB 2 call for your **{}** build: [[mapping_axis|Map]] {}, [[bossing_axis|Boss]] {}, [[tankiness_axis|Tank]] {}.",
                tr.archetype, tr.mapping.symbol, tr.bossing.symbol, tr.tankiness.symbol
            ),
        )
        .badge(format!("Score {:+.1}", ev.score))
        .section(
            "What To Do",
            if tr.label.starts_with('🔒') {
                "★ Future upgrade: beats your equipped gear once you meet its level or stat requirement.\n✓ Stash it now instead of vendoring."
            } else {
                match tr.tier_code {
                    UpgradeTierCode::U4 | UpgradeTierCode::U3 | UpgradeTierCode::U2 => {
                        "✓ Clear upgrade for your build: equip it.\n⚒ Check [[item_potential|Q20 & Rune Potential]] to see its full ceiling."
                    }
                    UpgradeTierCode::U1 | UpgradeTierCode::Side => {
                        "⚠ Close tradeoff between offense and defense.\n• Check Key Changes and the Map, Boss, and Tank chips before swapping."
                    }
                    UpgradeTierCode::D1 | UpgradeTierCode::D2 | UpgradeTierCode::D3 => {
                        "✕ Worse than your equipped gear.\n◈ Check the Price pill or [[sell_callout|SELL!]] banner before vendoring in case other builds buy it."
                    }
                    UpgradeTierCode::Blocked | UpgradeTierCode::Unspecified => {
                        "✕ Cannot be equipped right now.\n⚠ Breaks a hard Level, [[attributes|Attribute]], Weapon Type, or [[spirit]] requirement."
                    }
                }
            },
        )
        .keywords(&[
            "verdict_tiers",
            "mapping_axis",
            "bossing_axis",
            "tankiness_axis",
            "weakest_vector",
        ]);
        if let Some(note) = tr.tradeoff_note.as_deref().filter(|s| !s.is_empty()) {
            tip = tip.note(format!("⚠ Main tradeoff: {note}"));
        }
        tip
    } else {
        RichTooltip::new(
            format!("Verdict: {}", ev.badge),
            "build",
            "Combined PoB 2 call weighing [[combo_dps|DPS]], [[ehp|EHP]], [[max_hit|Max Hit]], and [[resistances|Resistances]] for your preset.",
        )
        .badge(format!("Score {:+.1}", ev.score))
        .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"])
    }
}

pub(crate) fn explain_item_plate(rarity: &str, is_waystone: bool) -> RichTooltip {
    if is_waystone {
        return glossary_tooltip("waystone").unwrap();
    }
    match rarity.trim().to_ascii_lowercase().as_str() {
        "unique" => glossary_tooltip("unique_item").unwrap(),
        "rare" => glossary_tooltip("rare_item").unwrap(),
        "magic" => glossary_tooltip("magic_item").unwrap(),
        "currency" => RichTooltip::new(
            "Currency / Stackable",
            "pricing",
            "Stackable orb, Rune, Soul Core, or Essence priced from live league rates.",
        )
        .badge("Currency")
        .section(
            "In Practice",
            "◈ Uses live [[fair_value|Fair Value]] and [[divine_exalt_rate|Divine/Exalt]] rates with zero Trade2 wait.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["fair_value", "divine_exalt_rate"]),
        "gem" => RichTooltip::new(
            "Skill / Support Gem",
            "build",
            "Active skill, persistent buff, or Support gem (active and Spirit gems scale with [[skill_level|Gem Level]]).",
        )
        .badge("Gem")
        .section(
            "Check Before Equipping",
            "⚔ Higher gem levels scale damage and [[mana_cost]].\n✦ Persistent buffs and minions reserve [[spirit]].",
        )
        .keywords(&["skill_level", "spirit", "mana_cost"]),
        _ => RichTooltip::new(
            "Normal / Base Item",
            "mechanic",
            "Blank white base with no modifiers yet, ready to craft if [[item_level|Item Level]] is high.",
        )
        .badge("Normal")
        .section(
            "Crafting Check",
            "✦ Look for **iLv 81+** bases to unlock top [[mod_tier|Mod Tier]] brackets.\n⚒ Add [[quality|Q20]] and [[sockets_runes|Sockets]] while the base is cheap.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["item_level", "quality", "sockets_runes"]),
    }
}

/// Explains an individual property chip from the item props strip (`153 AR`, `26% Blk`, `Lv 20`,
/// `1P/2S open`, `Q0`, `iLv 39`, `Corrupted`, `1 empty socket`, etc.).
pub(crate) fn explain_prop_chip(chip_text: &str) -> RichTooltip {
    let t = chip_text.trim();
    if t.ends_with(" DPS") {
        RichTooltip::new(
            format!("Weapon Base DPS ({t})"),
            "offense",
            "Weapon's own damage per second (Physical + Elemental + Chaos times Attacks per Second).",
        )
        .section(
            "How It Scales",
            "⚔ Drives Attack skills before passive tree multipliers apply.\n⚒ Boost directly with [[local_vs_global|local % Phys/Flat/Speed]], [[quality|Q20 Whetstones]], and [[sockets_runes|Iron Runes]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Weapon")
        .keywords(&["local_vs_global", "quality", "sockets_runes"])
    } else if t.ends_with(" AR") {
        RichTooltip::new(
            format!("Base Armour ({t})"),
            "defense",
            "Local [[armour]] on this piece of gear before passive tree % scaling applies.",
        )
        .section(
            "How It Scales",
            "🛡 Multiplied by your passive tree and global % Armour.\n⚒ Boost with multiplicative [[quality|Armourer's Scraps (Q20)]] and [[sockets_runes|Iron Runes (+20% local)]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Armour")
        .keywords(&["armour", "local_vs_global", "quality"])
    } else if t.ends_with(" EV") {
        RichTooltip::new(
            format!("Base Evasion ({t})"),
            "defense",
            "Local [[evasion]] on this item before passive tree % Evasion scaling.",
        )
        .section(
            "How It Scales",
            "🛡 Multiplied by your passive tree and global % Evasion.\n⚒ Boost with multiplicative [[quality|Armourer's Scraps (Q20)]] and [[sockets_runes|Iron Runes (+20% local)]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Evasion")
        .keywords(&["evasion", "local_vs_global", "quality"])
    } else if t.ends_with(" ES") {
        RichTooltip::new(
            format!("Base Energy Shield ({t})"),
            "defense",
            "Local [[energy_shield]] on this item before passive tree % ES scaling.",
        )
        .section(
            "How It Scales",
            "🛡 Multiplied by your passive tree and global % ES.\n⚒ Boost with multiplicative [[quality|Armourer's Scraps (Q20)]] and [[sockets_runes|Iron Runes (+20% local)]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Energy_Shield")
        .keywords(&["energy_shield", "local_vs_global", "quality"])
    } else if t.ends_with("% Blk") {
        RichTooltip::new(
            format!("Shield Block Chance ({t})"),
            "defense",
            "Base [[block|Block Chance]] on this shield before passive tree scaling.",
        )
        .section(
            "In Practice",
            "🛡 Scaled by passive 'Increased Block Chance' nodes up to the **50%** cap.\n⚠ Blocked hits still build your [[heavy_stun]] gauge against big slams.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Block")
        .keywords(&["block", "heavy_stun", "stun_threshold"])
    } else if t.starts_with("Lv ") {
        RichTooltip::new(
            format!("Required Level ({t})"),
            "mechanic",
            "Minimum character level needed to equip this item.",
        )
        .section(
            "In Practice",
            "• Separate from [[item_level|Item Level (iLv)]], which controls mod tier ceilings.\n★ If you are under this level on an upgrade, the HUD marks **FUTURE UPGRADE** so you stash it.",
        )
        .keywords(&["item_level", "verdict_tiers"])
    } else if t.ends_with(" open") {
        RichTooltip::new(
            format!("Open Affix Slots ({t})"),
            "mechanic",
            format!("**{t}** shows empty [[prefix|Prefix (P)]] and [[suffix|Suffix (S)]] slots left on this Rare."),
        )
        .section(
            "Crafting Upside",
            "⚒ Each open slot can still take an Exalted Orb, Omen, or [[desecrated_mods|Abyssal Bone]].\n• Full 6-mod items (0P/0S) have zero open slots left.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Modifier")
        .keywords(&["open_affix", "prefix", "suffix"])
    } else if t.contains("empty socket") {
        RichTooltip::new(
            format!("Empty Rune Socket ({t})"),
            "mechanic",
            "Open [[sockets_runes|Rune / Soul Core]] socket holding free stats you can slot anytime.",
        )
        .section(
            "Quick Picks",
            "⚒ Iron Runes add **+20% local** Weapon Damage or Armour/EV/ES.\n🛡 Resistance Runes add **+12% Elemental** or **+7% Chaos** Resist.\n✓ You can overwrite socketed Runes later.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rune")
        .keywords(&["sockets_runes", "item_potential"])
    } else if t.starts_with('Q') && t[1..].chars().all(|c| c.is_ascii_digit()) {
        let q: u32 = t[1..].parse().unwrap_or(0);
        let mut tip = RichTooltip::new(
            format!("Item Quality ({t}%)"),
            "mechanic",
            if q == 0 {
                "Currently **0%** [[quality|Quality]]: add up to **+20%** multiplicative base stats with Whetstones or Scraps."
            } else if q < 20 {
                "Partially upgraded [[quality|Quality]] that can still reach **Q20** (+20% multiplicative base stats)."
            } else {
                "Maxed **Q20** [[quality|Quality]] granting **+20%** multiplicative local base stats."
            },
        )
        .wiki("https://www.poe2wiki.net/wiki/Quality")
        .keywords(&["quality", "item_potential", "corrupted", "sanctification"]);
        if q < 20 {
            tip = tip.note(
                "⚒ Raise to **Q20** before corrupting or using [[sanctification|Omen of Sanctification]].",
            );
        }
        tip
    } else if t.starts_with("iLv ") {
        RichTooltip::new(
            format!("Item Level ({t})"),
            "mechanic",
            "Sets the highest [[mod_tier|Mod Tier]] brackets this base can roll when crafted ([[item_level|iLv]]).",
        )
        .section(
            "Benchmarks",
            "• **iLv 75+**: unlocks solid mapping tiers.\n✦ **iLv 81–84+**: unlocks top T1 rolls on most bases.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Item_level")
        .keywords(&["item_level", "mod_tier", "ilvl_breakpoints"])
    } else if t.eq_ignore_ascii_case("Corrupted") {
        glossary_tooltip("corrupted").unwrap()
    } else if t.eq_ignore_ascii_case("Equipped") {
        RichTooltip::new(
            "Currently Equipped",
            "build",
            "This item is already equipped in this slot on your active Path of Building 2 character.",
        )
        .keywords(&["hud_sync"])
    } else if t.starts_with("Stack:") {
        RichTooltip::new(
            format!("Stack Size ({t})"),
            "pricing",
            "Total items in this stack, priced both per unit and as a full stack.",
        )
        .section(
            "In Practice",
            "◈ Open the Price tab to compare unit [[fair_value|Fair Value]] against full stack value.",
        )
        .keywords(&["fair_value"])
    } else if t.starts_with("Area Lv ") {
        RichTooltip::new(
            format!("Map Area Level ({t})"),
            "waystone",
            "Monster level inside this [[waystone|Waystone]], setting XP, boss strength, and dropped [[item_level|Item Level]].",
        )
        .section(
            "Benchmarks",
            "✦ Area Lv **81–82+** drops top-tier crafting bases (Rare and Unique mobs roll +1/+2 iLv).",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "item_level"])
    } else if t.starts_with("Rarity +") {
        RichTooltip::new(
            format!("Map Item Rarity ({t})"),
            "waystone",
            "Extra [[item_rarity|Item Rarity]] applied to all monsters inside this [[waystone|Waystone]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["item_rarity", "waystone"])
    } else if t.starts_with("Pack +") {
        RichTooltip::new(
            format!("Monster Pack Size ({t})"),
            "waystone",
            "Spawns larger monster packs inside this [[waystone|Waystone]] for extra XP and loot.",
        )
        .section(
            "In Practice",
            "✦ More monsters means faster flask and charm refills plus higher [[mapping_axis|mapping]] returns.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "mapping_axis"])
    } else if t.starts_with("Drop +") {
        RichTooltip::new(
            format!("Waystone Drop Chance ({t})"),
            "waystone",
            "Boosts how many new [[waystone|Waystones]] drop in this map to sustain your map pool.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone"])
    } else {
        RichTooltip::new(t, "mechanic", format!("Item property: **{t}**."))
    }
}

pub(crate) fn explain_hero_kpi(kpi_label: &str, eval: &SlotEvaluation) -> RichTooltip {
    let d = &eval.deltas;
    match kpi_label {
        "COMBO DPS" | "DPS" => {
            let mut tip = RichTooltip::new(
                if kpi_label == "COMBO DPS" {
                    "Combo Rotation DPS"
                } else {
                    "Primary Skill DPS"
                },
                "offense",
                if kpi_label == "COMBO DPS" {
                    "Total simulated [[combo_dps]] across every active skill in your PoB 2 rotation."
                } else {
                    "Simulated [[dps|DPS]] of your active main skill in Path of Building 2."
                },
            )
            .badge(format!(
                "{} → {}",
                fmt_num(if kpi_label == "COMBO DPS" {
                    d.rotation_old_dps
                } else {
                    d.old_dps
                }),
                fmt_num(if kpi_label == "COMBO DPS" {
                    d.rotation_new_dps
                } else {
                    d.new_dps
                })
            ))
            .section(
                "What It Includes",
                "⚔ Enemy resistances, [[hit_chance]], [[attack_cast_speed]], [[crit_chance]], [[crit_damage]], and [[dot]].\n• Open Breakdown to inspect every individual skill.",
            )
            .keywords(&["combo_dps", "dps", "hit_chance", "attack_cast_speed"]);
            if d.old_dps > 0.0 && d.new_dps == 0.0 {
                tip = tip.note(
                    "✕ Showing OFF: this swap disables your main skill (wrong weapon type or broken attribute/Spirit requirement).",
                );
            }
            tip
        }
        "EFF. HP" => RichTooltip::new(
            "Effective HP (Sustained Tankiness)",
            "defense",
            "Average raw damage you can soak across repeated hits before dying ([[ehp|EHP]]).",
        )
        .badge(format!(
            "{} → {}",
            fmt_inf(d.old_ehp, d.old_ehp_inf),
            fmt_inf(d.new_ehp, d.new_ehp_inf)
        ))
        .section(
            "What It Combines",
            "🛡 Your [[life|Life]] + [[energy_shield]] pool scaled by [[resistances|Resistances]], Armour, Evasion, and Block.",
        )
        .note(
            "⚠ Check [[max_hit|MAX HIT]] beside it: high EHP from Block or Evasion will not stop a single boss slam.",
        )
        .keywords(&["ehp", "max_hit", "armour", "evasion", "block"]),
        "MAX HIT" => {
            let weak = eval
                .tier_report
                .as_ref()
                .map(|t| t.weakest_vector.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("lowest damage type");
            RichTooltip::new(
                "Worst Single-Hit Survival (Max Hit)",
                "defense",
                "Largest single hit you survive when Evasion and Block fail ([[max_hit]]).",
            )
            .badge(format!(
                "{} → {}",
                fmt_num(d.old_worst_max_hit),
                fmt_num(d.new_worst_max_hit)
            ))
            .section(
                "Current Weakest Link",
                format!(
                    "⚠ Limited by: **{weak}**\n🛡 Phys **{}** · Ele **{}** · Chaos **{}**",
                    fmt_num(d.new_phys_max),
                    fmt_num(d.new_ele_max),
                    if d.new_chaos_max_hit_inf {
                        "∞".to_string()
                    } else {
                        fmt_num(d.new_chaos_max)
                    }
                ),
            )
            .note("🛡 Raising your weakest Max Hit prevents boss one-shots better than padding EHP.")
            .keywords(&[
                "max_hit",
                "phys_max_hit",
                "ele_max_hit",
                "chaos_max_hit",
                "weakest_vector",
            ])
        }
        "RESISTS" | "RESISTS ⚠" => {
            let fcap = res_cap(d.fire_res_max_new);
            let ccap = res_cap(d.cold_res_max_new);
            let lcap = res_cap(d.light_res_max_new);
            let mut tip = RichTooltip::new(
                "Elemental & Chaos Resistances",
                "defense",
                "Net change to Fire, Cold, Lightning, and Chaos [[resistances|Resistances]] after equipping this item.",
            )
            .badge(format!(
                "F{:.0}/{fcap:.0} C{:.0}/{ccap:.0} L{:.0}/{lcap:.0} Ch{:.0}",
                d.new_fire_res, d.new_cold_res, d.new_light_res, d.new_chaos_res
            ))
            .section(
                "Why 75% Cap Matters",
                "🛡 At the [[resistance_cap|75% Resistance Cap]] you take **25%** of elemental damage.\n⚠ Dropping to **65%** means taking **35%**: **40% more elemental damage**, not 10%.",
            )
            .wiki("https://www.poe2wiki.net/wiki/Resistance")
            .keywords(&["resistances", "resistance_cap", "overcap", "chaos_resistance"]);
            if kpi_label.contains('⚠') {
                tip = tip.note(
                    "⚠ UNCAP WARNING: This swap drops an elemental resist below cap. Patch it with a Resistance Rune or another slot first.",
                );
            }
            tip
        }
        "SPIRIT" | "SPIRIT ⚠" => {
            let mut tip = RichTooltip::new(
                "Spirit Pool & Unreserved Spirit",
                "mechanic",
                "Your [[spirit]] pool used to keep persistent Auras, Heralds, Meta buffs, and Minions active.",
            )
            .badge(format!(
                "{:.0} total ({:.0} free)",
                d.new_spirit, d.new_spirit_unreserved
            ))
            .section(
                "In Practice",
                "⚠ If free Spirit drops below **0**, PoE 2 turns off active persistent buffs or minions.",
            )
            .wiki("https://www.poe2wiki.net/wiki/Spirit")
            .keywords(&["spirit", "minion_damage"]);
            if kpi_label.contains('⚠') {
                tip = tip.note(
                    "✕ SPIRIT DEFICIT: Equipping this disables active Spirit skills until you free Spirit elsewhere.",
                );
            }
            tip
        }
        _ => RichTooltip::new(kpi_label, "stat", "Simulated Path of Building 2 stat change."),
    }
}

/// Explains any stat label appearing in `KEY CHANGES`, `Breakdown`, or `Full PoB`.
pub(crate) fn explain_stat_metric(
    name: &str,
    now_s: Option<&str>,
    new_s: Option<&str>,
) -> RichTooltip {
    let clean = name.trim().trim_start_matches(['★', '↳', ' ']).trim();
    // Stack-buffered ASCII lowercase (covers 100% of PoB stat names with zero heap allocation).
    let mut stack_buf = [0u8; 64];
    let owned_lower;
    let lower: &str = if clean.is_ascii() && clean.len() <= stack_buf.len() {
        for (dst, &src) in stack_buf.iter_mut().zip(clean.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        std::str::from_utf8(&stack_buf[..clean.len()]).unwrap_or(clean)
    } else {
        owned_lower = clean.to_ascii_lowercase();
        owned_lower.as_str()
    };

    let key: Option<&'static str> = if lower.starts_with("primary dps") {
        Some("dps")
    } else if lower.contains("combo total") {
        Some("combo_dps")
    } else if lower.contains("average hit") {
        Some("average_hit")
    } else if lower.contains("dot") || lower.contains("ailment dps") {
        Some("dot")
    } else if lower.contains("attack / cast") || lower.contains("atk/cast") {
        Some("attack_cast_speed")
    } else if lower.contains("hit chance") {
        Some("hit_chance")
    } else if lower.contains("crit chance") {
        Some("crit_chance")
    } else if lower.contains("crit damage") || lower.contains("crit multi") {
        Some("crit_damage")
    } else if lower.contains("area of effect") {
        Some("aoe")
    } else if lower.contains("mana cost") {
        Some("mana_cost")
    } else if lower == "life" || lower == "max life" {
        Some("life")
    } else if lower == "energy shield" {
        Some("energy_shield")
    } else if lower == "mana" {
        Some("mana")
    } else if lower.starts_with("spirit") {
        Some("spirit")
    } else if lower.contains("total ehp") {
        Some("ehp")
    } else if lower.contains("phys max hit") {
        Some("phys_max_hit")
    } else if lower.contains("chaos max hit") {
        Some("chaos_max_hit")
    } else if lower.contains("max hit") {
        Some("ele_max_hit")
    } else if lower.contains("armour vs ele") {
        Some("armour_vs_ele")
    } else if lower.starts_with("armour") {
        Some("armour")
    } else if lower.starts_with("evasion") {
        Some("evasion")
    } else if lower.starts_with("block") {
        Some("block")
    } else if lower.starts_with("deflect") {
        Some("deflect")
    } else if lower.contains("stun") {
        Some("stun_threshold")
    } else if lower.contains("presence") {
        Some("presence")
    } else if lower.contains("chaos res") {
        Some("chaos_resistance")
    } else if lower.contains("resist") || lower.ends_with(" res") {
        Some("resistances")
    } else if lower.contains("life regen") {
        Some("life_regen")
    } else if lower.contains("life leech") || lower.contains("mana leech") {
        Some("leech")
    } else if lower.contains("on hit") || lower.contains("recoup") {
        Some("life_on_hit")
    } else if lower.contains("mana regen") {
        Some("mana_loop")
    } else if lower.starts_with("strength") {
        Some("strength")
    } else if lower.starts_with("dexterity") {
        Some("dexterity")
    } else if lower.starts_with("intelligence") {
        Some("intelligence")
    } else if lower.contains("move speed") {
        Some("move_speed")
    } else if lower.contains("light radius") {
        Some("light_radius")
    } else if lower.contains("item rarity") {
        Some("item_rarity")
    } else {
        None
    };

    let mut tip = key.and_then(glossary_tooltip).unwrap_or_else(|| {
        RichTooltip::new(
            clean,
            "stat",
            format!(
                "Path of Building 2 value for **{clean}** before and after equipping this item."
            ),
        )
        .keywords(&["dps", "ehp"])
    });

    if let (Some(now), Some(new)) = (now_s, new_s) {
        tip.badge = Some(format!("{now} → {new}"));
    } else if let Some(val) = new_s {
        tip.badge = Some(val.to_string());
    }
    tip
}

pub(crate) fn explain_skill_row(sk: &SkillDelta) -> RichTooltip {
    let mut tip = RichTooltip::new(
        if sk.is_main {
            format!("{} (Main Skill)", sk.name)
        } else {
            sk.name.clone()
        },
        "offense",
        format!(
            "Simulated **{}** DPS changes from **{}** to **{}** (**{}**).",
            sk.name,
            fmt_num(sk.base_dps),
            fmt_num(sk.new_dps),
            fmt_pct(sk.dps_pct)
        ),
    )
    .badge(if sk.is_main && sk.in_rotation {
        "★ Main · In Combo"
    } else if sk.in_rotation {
        "✓ In Combo DPS"
    } else {
        "• Excluded (Utility / Off)"
    })
    .section(
        "Combat Snapshot",
        format!(
            "⚔ Avg Hit: **{}** to **{}** · Speed: **{:.2}** to **{:.2}/s**\n⚔ Hit Chance: **{:.0}%** to **{:.0}%** · Crit: **{:.1}%** to **{:.1}%**",
            fmt_num(sk.base_avg_hit),
            fmt_num(sk.new_avg_hit),
            sk.base_speed,
            sk.new_speed,
            sk.base_hit_chance,
            sk.new_hit_chance,
            sk.base_crit_chance,
            sk.new_crit_chance
        ),
    )
    .section(
        "Combo Rotation Toggle",
        if sk.in_rotation {
            "✓ Counted in Σ [[combo_dps|Combo Total]] (auto-detected or pinned).\n• Click the skill name to exclude it from Combo DPS."
        } else {
            "• Excluded from Σ [[combo_dps|Combo Total]] (travel, warcry, curse, or unchecked).\n• Click the skill name to include it in Combo DPS."
        },
    )
    .keywords(&[
        "combo_dps",
        "average_hit",
        "attack_cast_speed",
        "hit_chance",
        "crit_chance",
    ]);

    if sk.base_dps > 0.0 && sk.new_dps == 0.0 {
        tip = tip.note(
            "✕ DISABLED: Equipping this item breaks this skill (wrong weapon type or unmet requirements).",
        );
    } else if sk.new_mana_cost > sk.base_mana_cost + 0.5 {
        tip = tip.note(format!(
            "⚠ [[mana_cost|Mana cost]] rises from **{:.0}** to **{:.0}** per cast. Check your [[mana_loop]].",
            sk.base_mana_cost, sk.new_mana_cost
        ));
    }
    tip
}

pub(crate) fn explain_axis_chip(
    axis_name: &str,
    grade: &str,
    score: f64,
    summary: &str,
) -> RichTooltip {
    let (key, title) = match axis_name {
        "Map" => ("mapping_axis", "Mapping Axis (Clear Speed & Flow)"),
        "Boss" => ("bossing_axis", "Bossing Axis (Single-Target & Slams)"),
        _ => ("tankiness_axis", "Tankiness Axis (Survival & Caps)"),
    };
    let base_desc = glossary_tooltip(key).map(|g| g.summary).unwrap_or_default();
    RichTooltip::new(title, "build", base_desc)
        .badge(format!("{grade} ({score:+.1})"))
        .section("For This Item", summary)
        .keywords(&[key, "verdict_tiers", "weakest_vector"])
}

pub(crate) fn explain_meta_demand(
    demand: &ItemDemandReport,
    cross_build_callout: bool,
) -> RichTooltip {
    let pct = if demand.features.meta_demand_share.is_finite() {
        (demand.features.meta_demand_share * 100.0).max(0.0)
    } else {
        0.0
    };
    let is_enabler = demand.features.combo_enabler_score >= 0.72;
    let mut buyer_lines = Vec::new();
    for m in demand.matches.iter().take(4) {
        let affixes: Vec<&str> = m
            .matched_affixes
            .iter()
            .take(4)
            .map(|a| {
                a.strip_prefix("Unique: ")
                    .unwrap_or_else(|| human_affix_label(a))
            })
            .collect();
        if affixes.is_empty() {
            buyer_lines.push(format!(
                "• **{}** ({}, {:.1}% ladder) · **{:.0}% fit**",
                m.archetype_name,
                m.ascendancy,
                m.meta_share_pct,
                m.fit_score * 100.0,
            ));
        } else {
            buyer_lines.push(format!(
                "• **{}** ({}, {:.1}% ladder) · **{:.0}% fit** ({})",
                m.archetype_name,
                m.ascendancy,
                m.meta_share_pct,
                m.fit_score * 100.0,
                affixes.join(", ")
            ));
        }
    }
    let role = demand.features.primary_role.trim();
    let summary = if role.is_empty() {
        format!(
            "Fits **{pct:.1}% of the PoE 2 ladder**, showing which other builds buy these stats ([[meta_demand]])."
        )
    } else {
        format!(
            "Fits **{pct:.1}% of the PoE 2 ladder** ({role}), showing which builds buy these stats ([[meta_demand]])."
        )
    };
    let mut tip = RichTooltip::new(
        if is_enabler {
            "Combo-Enabler & Meta Demand"
        } else {
            "Cross-Build Meta Demand"
        },
        "pricing",
        summary,
    )
    .badge(format!(
        "{} Builds",
        demand
            .features
            .matching_build_count
            .max(demand.matches.len())
    ))
    .section("Top Buyer Builds", buyer_lines.join("\n"))
    .keywords(&["meta_demand", "combo_enabler", "sell_callout", "fair_value"]);

    if cross_build_callout {
        tip = tip.note(
            "◈ Not an upgrade for your build, but popular meta builds want these stats. Price-check before vendoring.",
        );
    }
    tip
}

pub(crate) fn explain_archetype_banner(rep: &BuildArchetypeReport) -> RichTooltip {
    let Some(p) = &rep.primary else {
        return RichTooltip::new(
            "Build Archetype Detection",
            "build",
            "Matches your PoB 2 skills, ascendancy, keystones, and uniques against 35 live PoE 2 meta builds.",
        );
    };
    let mut details = Vec::new();
    if !p.matched_skills.is_empty() {
        details.push(format!("⚔ Skills: {}", p.matched_skills.join(", ")));
    }
    if !p.matched_uniques.is_empty() {
        details.push(format!("★ Key Uniques: {}", p.matched_uniques.join(", ")));
    }
    if !p.matched_keystones.is_empty() {
        details.push(format!("✦ Keystones: {}", p.matched_keystones.join(", ")));
    }
    if rep.candidates.len() > 1 {
        let alts: Vec<String> = rep
            .candidates
            .iter()
            .skip(1)
            .map(|c| format!("{} ({:.0}%)", c.name, c.confidence))
            .collect();
        details.push(format!("• Runner-ups: {}", alts.join(" · ")));
    }
    RichTooltip::new(
        format!("Detected Build: {}", p.name),
        "build",
        format!(
            "Matched your **{}** setup (**{:.0}%** match, **{:.1}%** ladder share) for combos and [[weapon_set_swap]] audits.",
            p.ascendancy, p.confidence, p.meta_share_pct
        ),
    )
    .badge(format!("{:.0}% Match", p.confidence))
    .section("Matched Signals", details.join("\n"))
    .keywords(&["skill_combo", "weapon_set_swap", "meta_demand"])
}

pub(crate) fn explain_combo_card(combo: &ComboStatus) -> RichTooltip {
    let (state_lbl, practical) = match combo.state {
        ComboState::Active => (
            "✓ Active Combo",
            "Both Setup and Payoff pieces are equipped, so this [[skill_combo|skill combo]] is live right now.",
        ),
        ComboState::Partial => (
            "⚠ Partial Combo",
            "Half of this [[skill_combo|skill combo]] is equipped, and adding its partner skill unlocks a major damage spike.",
        ),
        ComboState::Missing => (
            "✕ Not Equipped",
            "Common [[skill_combo|skill combo]] for this archetype that is not socketed in your build yet.",
        ),
    };
    let mut tip = RichTooltip::new(&combo.name, "build", practical)
        .badge(state_lbl)
        .keywords(&["skill_combo", "weapon_set_swap"]);
    if !combo.mechanics.trim().is_empty() {
        tip = tip.section("How It Works", &combo.mechanics);
    }
    if combo.state != ComboState::Active {
        let mut missing: Vec<&str> = Vec::new();
        if combo.matched_setup.is_empty() {
            missing.extend(combo.missing_setup.iter().map(String::as_str));
        }
        if combo.matched_payoff.is_empty() {
            missing.extend(combo.missing_payoff.iter().map(String::as_str));
        }
        if !missing.is_empty() {
            tip = tip.note(format!(
                "⚔ Socket **{}** to turn this combo on.",
                missing.join(" + ")
            ));
        }
    }
    tip
}

pub(crate) fn explain_weapon_set_audit(wsa: &WeaponSetAudit) -> RichTooltip {
    let mut tip = RichTooltip::new(
        "Weapon Set 1 ↔ Set 2 Audit",
        "build",
        "Audits automatic [[weapon_set_swap|Weapon Set 1 ↔ Set 2 swapping]] and dual passive points for separate clear and boss setups.",
    )
    .badge(if wsa.swap_configured {
        "✓ Swap Active"
    } else {
        "⚠ Unused Set 2"
    })
    .section("Swap Mechanic", &wsa.swap_mechanic)
    .keywords(&["weapon_set_swap", "skill_combo", "bossing_axis"]);
    if let Some(t) = wsa.tip.as_deref().filter(|s| !s.is_empty()) {
        tip = tip.note(t);
    }
    tip
}

pub(crate) fn explain_opt_tip(opt: &OptimizationTip) -> RichTooltip {
    RichTooltip::new(
        &opt.title,
        "build",
        if opt.detail.trim().is_empty() {
            "Practical tip matched to your detected PoE 2 build."
        } else {
            opt.detail.as_str()
        },
    )
    .badge(match opt.severity.as_str() {
        "high" => "★ High Impact",
        "medium" => "✦ Recommended",
        _ => "• Tip",
    })
    .keywords(&["skill_combo", "mapping_axis", "bossing_axis"])
}

pub(crate) fn explain_guide_node(node: &GuidePassiveNode) -> RichTooltip {
    let kw = match node.node_type.as_str() {
        "Keystone" => "keystone",
        "Notable" | "Ascendancy" => "notable",
        _ => "build_guide",
    };
    let mut tip = RichTooltip::new(
        &node.name,
        "build",
        format!(
            "Next recommended **{}** node along your [[build_guide|Linked Build Guide]] passive path.",
            node.node_type
        ),
    )
    .badge(&node.node_type)
    .keywords(&[kw, "build_guide"]);
    if !node.stats.is_empty() {
        let lines: Vec<String> = node.stats.iter().map(|s| format!("• {s}")).collect();
        tip = tip.section("Node Stats", lines.join("\n"));
    }
    tip
}

pub(crate) fn explain_guide_skill_group(grp: &GuideSkillGroupCheck) -> RichTooltip {
    let missing: Vec<&str> = grp
        .supports
        .iter()
        .filter(|s| !s.equipped)
        .map(|s| s.name.as_str())
        .collect();
    let status = if grp.active_equipped && missing.is_empty() {
        "✓ Fully Matched"
    } else if grp.active_equipped {
        "⚠ Missing Supports"
    } else {
        "✕ Not Equipped"
    };
    let mut tip = RichTooltip::new(
        &grp.active_name,
        "build",
        "Checks your socketed active skill and Support Gems against your [[build_guide|Linked Build Guide]].",
    )
    .badge(status)
    .keywords(&["build_guide", "skill_combo"]);
    if !missing.is_empty() {
        tip = tip.note(format!(
            "⚠ Missing Support Gems: **{}**.",
            missing.join(", ")
        ));
    }
    tip
}

pub(crate) fn explain_guide_match(gm: &GuideItemMatch, slot: &str) -> RichTooltip {
    let mut tip = RichTooltip::new(
        format!("Guide Fit for {slot} ({}%)", gm.match_pct),
        "build",
        &gm.summary,
    )
    .badge(format!("{}% Match", gm.match_pct))
    .keywords(&["build_guide", "pinned_stat"]);
    if !gm.matched_affixes.is_empty() {
        tip = tip.section(
            "Matched Target Affixes",
            format!("✓ {}", gm.matched_affixes.join(" · ")),
        );
    }
    if !gm.missing_affixes.is_empty() {
        tip = tip.section(
            "Still Looking For",
            format!("• {}", gm.missing_affixes.join(" · ")),
        );
    }
    tip
}

pub(crate) fn explain_control(control_id: &str, detail: Option<&str>) -> RichTooltip {
    match control_id {
        "drag" => glossary_tooltip("hud_move").unwrap(),
        "scale" => {
            let mut tip = glossary_tooltip("hud_scale").unwrap();
            if let Some(d) = detail {
                tip = tip.section("Current Display Scaling", d);
            }
            tip
        }
        "vs" => glossary_tooltip("baseline_vs").unwrap(),
        "dock" => RichTooltip::new(
            "Flip HUD Dock (Left / Right)",
            "control",
            "Snaps the overlay to the opposite screen edge, clear of Inventory or Stash.",
        )
        .note("✓ Clears any dragged offset and saves your corner dock automatically.")
        .keywords(&["hud_move"]),
        "pin" => glossary_tooltip("hud_pin").unwrap(),
        "sync" => glossary_tooltip("hud_sync").unwrap(),
        "compact" => RichTooltip::new(
            "Compact / Detailed Mode",
            "control",
            "Shrinks the HUD to Verdict, 4 Hero KPIs, and Takeaway while speed-mapping.",
        )
        .note("• Click again anytime to expand Affixes, Key Changes, and Meta Demand."),
        "close" => RichTooltip::new(
            "Hide Overlay",
            "control",
            "Hides the HUD immediately while keeping the background listener active.",
        )
        .note("✓ Press Ctrl+C on any item in PoE 2 to open it right back."),
        "hist_prev" | "hist_next" => RichTooltip::new(
            "Comparison History",
            "control",
            "Steps backward or forward through the last **8** items you Ctrl+C compared.",
        )
        .note("✓ Reuses cached PoB 2 and Trade results immediately."),
        "equip" => RichTooltip::new(
            "Equip In Path of Building 2",
            "control",
            "Saves this item into your active PoB 2 build XML for future comparisons.",
        )
        .note("✓ Updates only your local PoB build file, never the PoE 2 game client."),
        "tab_summary" => RichTooltip::new(
            "Summary Tab",
            "control",
            "Fast loot verdict with Map, Boss, and Tank impact, Q20 upside, and Key Changes.",
        )
        .section(
            "Includes",
            "• [[verdict_tiers|Verdict]] and [[item_potential|Q20 + Rune Potential]]\n• [[sell_callout|SELL!]] alert, Ranked Affixes, and [[meta_demand|Meta Demand]]",
        )
        .keywords(&["verdict_tiers", "item_potential", "meta_demand"]),
        "tab_breakdown" => RichTooltip::new(
            "Breakdown Tab",
            "control",
            "Full diff of every skill, defense, resistance, and affix changed by this swap.",
        )
        .section(
            "Includes",
            "⚔ Per-skill [[combo_dps|Combo DPS]] rotation breakdown\n🛡 Defenses, [[overcap|resistance overcap]], full affixes, and PoB notes",
        )
        .keywords(&["combo_dps", "overcap"]),
        "tab_full_pob" => RichTooltip::new(
            "Full PoB Stat Sheet",
            "control",
            "Complete Path of Building 2 table, including unchanged stats across all layers.",
        )
        .section(
            "Includes",
            "🛡 All 5 [[max_hit|Max Hits]], [[stun_threshold]], and [[ailment_threshold]]\n• Recovery, attributes, speed, and utility stats",
        )
        .keywords(&["max_hit", "stun_threshold", "ailment_threshold"]),
        "tab_guide" => RichTooltip::new(
            "Build Archetypes, Combos & Guide",
            "build",
            "Auto-detected PoE 2 archetype, [[skill_combo|Skill Combos]], [[weapon_set_swap]] audit, and [[build_guide]] progress.",
        )
        .keywords(&["skill_combo", "weapon_set_swap", "build_guide"]),
        "tab_price" => RichTooltip::new(
            "Market Price & Trade Comps",
            "pricing",
            "Anti-fixer [[fair_value|Fair Value]], Quick-Sell to Patient spread, [[histogram|price histogram]], and live comparable listings.",
        )
        .section(
            "Tools",
            "◈ Toggle modifiers, edit ≥ min roll floors, and open official Trade2 searches.",
        )
        .keywords(&["fair_value", "price_fixer", "roll_floor"]),
        "opt_same_base" => glossary_tooltip("same_base").unwrap(),
        "opt_instant" => RichTooltip::new(
            "Instant Buyout Only Filter",
            "pricing",
            "Searches only [[instant_buyout|Instant Buyout]] listings and hides all whisper-trade sellers.",
        )
        .note("✓ Blocks [[price_fixer|price-fixer]] bait. Turn off on rare niche items if few comps appear.")
        .keywords(&["instant_buyout", "price_fixer"]),
        "opt_corrupted" => RichTooltip::new(
            "Match Corrupted State",
            "pricing",
            "Matches your item's exact [[corrupted|Corrupted]] status (corrupted vs clean) in Trade comps.",
        )
        .note("✦ Enable when pricing corrupted items with Vaal implicits or extra sockets.")
        .keywords(&["corrupted"]),
        "opt_roll" => glossary_tooltip("roll_floor").unwrap(),
        "act_reprice" => RichTooltip::new(
            "Re-query Live Trade Comps",
            "pricing",
            "Runs a fresh PoE 2 Trade search using your checked mods and edited minimums.",
        )
        .note("✓ Pressing Enter inside any ≥ min box re-prices right away."),
        "act_open_trade" => RichTooltip::new(
            "Open Search on Official Trade2",
            "pricing",
            "Opens this exact search on pathofexile.com/trade2 in your browser.",
        )
        .note("◈ Inspect full comparable rolls or whisper and buy listings directly."),
        "act_sell_strict" => {
            let mut tip = glossary_tooltip("sell_strictness").unwrap();
            if let Some(h) = detail {
                tip = tip.section("Active Threshold", h);
            }
            tip
        }
        "guide_toggle_source" => RichTooltip::new(
            "Link or Change Build Guide",
            "build",
            "Opens the guide bar to link a URL, PoB share code, or local build file.",
        )
        .section(
            "Supported Sources",
            "• Maxroll, pobb.in, poe.ninja, poe2db, pob.codes, raw PoB codes, or local .xml/.build paths.",
        )
        .note("✓ Saves automatically to your active character profile.")
        .keywords(&["build_guide"]),
        "guide_source_entry" => RichTooltip::new(
            "Build Guide URL, Code, or File Path",
            "control",
            "Paste any supported [[build_guide|Build Guide]] URL, PoB share code, or local path, then press Enter.",
        )
        .section(
            "Supported Formats",
            "• Maxroll, pobb.in, poe.ninja, poe2db, pob.codes, raw PoB codes, or .xml/.build files.",
        )
        .note("✓ Click Paste & Load below to import your clipboard in 1 click.")
        .keywords(&["build_guide"]),
        "guide_paste_load" => RichTooltip::new(
            "Paste & Load From Clipboard",
            "build",
            "Reads your clipboard and links the [[build_guide|Build Guide]] to your active character in 1 click.",
        )
        .section(
            "Accepted Inputs",
            "• Maxroll links, pobb.in, poe.ninja character URLs, raw PoB codes, and .xml/.build paths.",
        )
        .keywords(&["build_guide"]),
        "guide_load" => RichTooltip::new(
            "Load Entered Guide Source",
            "build",
            "Saves and loads the guide URL, PoB share code, or file path typed above.",
        )
        .keywords(&["build_guide"]),
        "guide_refresh" => RichTooltip::new(
            "Refresh Linked Guide",
            "build",
            "Re-fetches your [[build_guide|Linked Build Guide]] now, bypassing the 24-hour local cache.",
        )
        .note("✓ Pulls recent guide author updates right away.")
        .keywords(&["build_guide"]),
        "guide_clear" => RichTooltip::new(
            "Unlink Build Guide",
            "control",
            "Removes your [[build_guide|Linked Build Guide]] and saved stage pin from this character.",
        )
        .note("• You can link a different guide anytime from this tab.")
        .keywords(&["build_guide"]),
        "guide_stage_auto" => RichTooltip::new(
            "Auto-Select Stage By Level",
            "build",
            "Unlocks manual stage pinning so your [[build_guide|Build Guide]] advances as your character levels up.",
        )
        .note("• Click any stage pill beside Auto to pin that stage across restarts.")
        .keywords(&["build_guide"]),
        "guide_preset" => {
            let mut tip = RichTooltip::new(
                "Cycle Scoring Preset",
                "control",
                "Cycles how verdicts weigh offense, defense, and speed (Balanced, Tank, DPS, Speed).",
            )
            .section(
                "Presets",
                "• **Balanced**: all-rounder mix of damage and survival\n🛡 **Tank**: favors [[ehp|EHP]], [[max_hit|Max Hit]], and [[resistances|Resistances]]\n⚔ **DPS**: favors raw damage and bossing output\n✦ **Speed**: favors [[move_speed|Movement Speed]] and clear flow",
            )
            .note("✓ Saves to your active profile and re-scores the current item immediately.")
            .keywords(&["verdict_tiers", "ehp", "max_hit"]);
            if let Some(d) = detail {
                tip = tip.badge(d);
            }
            tip
        }
        "guide_notes_toggle" => RichTooltip::new(
            "Expand / Collapse Guide Notes",
            "build",
            "Toggles author notes parsed from your [[build_guide|Linked Build Guide]].",
        )
        .keywords(&["build_guide"]),
        "tab_craft" => explain_craft_tab_button(),
        "maps" => explain_maps_header_btn(false, "", 0.0, 0, 100.0),
        _ => RichTooltip::new(control_id, "control", detail.unwrap_or("HUD control.")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. POE 2 1.0 DETERMINISTIC CRAFTING & REFORGE TOOLTIPS
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_copied_anoint(notable: &str) -> RichTooltip {
    let clean = notable.trim();
    let (title, summary) = if clean.is_empty() {
        (
            "Carried-Over Equipped Anoint".to_string(),
            "PoB 2 copied your equipped Amulet's [[amulet_anoint|Anoint]] onto this raw Amulet for a fair diff."
                .to_string(),
        )
    } else {
        (
            format!("Carried-Over Anoint: {clean}"),
            format!(
                "PoB 2 temporarily copied **Allocates {clean}** onto this raw Amulet for a fair [[amulet_anoint|Anoint]] diff."
            ),
        )
    };

    RichTooltip::new(title, "build", summary)
        .badge("Fair Amulet Diff")
        .section(
            "Why This Happens",
            "★ Anointed [[notable|Notables]] are large DPS or defense multipliers.\n✓ Carrying yours over stops raw ground Amulets from showing as fake downgrades.",
        )
        .note(
            "⚒ Instill with 3 Liquid Emotions before equipping, and always BEFORE a Vaal Orb or [[sanctification|Omen of Sanctification]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Liquid_Emotion")
        .keywords(&["amulet_anoint", "notable", "sanctification", "corrupted"])
}

pub(crate) fn explain_build_breakage(rep: &crate::types::BuildBreakageReport) -> RichTooltip {
    let hard_cnt = rep
        .issues
        .iter()
        .filter(|i| i.severity == BreakageSeverity::Hard)
        .count();
    let soft_cnt = rep.issues.len().saturating_sub(hard_cnt);

    let title = if rep.has_hard_break || hard_cnt > 0 {
        "Hard Build Breakage"
    } else if !rep.issues.is_empty() {
        "Soft Build Caution"
    } else {
        "Clean Equip Audit"
    };

    let badge = if hard_cnt > 0 && soft_cnt > 0 {
        format!("{hard_cnt} Hard · {soft_cnt} Soft")
    } else if hard_cnt > 0 {
        if hard_cnt == 1 {
            "1 Hard Break".to_string()
        } else {
            format!("{hard_cnt} Hard Breaks")
        }
    } else if soft_cnt > 0 {
        if soft_cnt == 1 {
            "1 Caution".to_string()
        } else {
            format!("{soft_cnt} Cautions")
        }
    } else {
        "✓ Clean Swap".to_string()
    };

    let summary = if !rep.summary.trim().is_empty() {
        format!(
            "{} ([[build_breakage|Pre-Equip Audit]]).",
            rep.summary.trim().trim_end_matches('.')
        )
    } else if rep.has_hard_break || hard_cnt > 0 {
        "Equipping this item breaks a hard [[attributes|Attribute]], [[spirit]], or gem requirement ([[build_breakage|Pre-Equip Audit]])."
            .to_string()
    } else if !rep.issues.is_empty() {
        "Gems stay active, but this swap drops your [[resistance_cap|75% Resistance Cap]] or [[spirit]] margin ([[build_breakage|Pre-Equip Audit]])."
            .to_string()
    } else {
        "Safe swap: [[attributes|Attributes]], [[spirit]], active gems, and [[resistance_cap|75% Resistance Cap]] stay intact ([[build_breakage|Pre-Equip Audit]])."
            .to_string()
    };

    let mut tip = RichTooltip::new(title, "build", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Attribute")
        .keywords(&[
            "build_breakage",
            "attributes",
            "resistance_cap",
            "spirit",
            "sockets_runes",
        ]);

    if !rep.issues.is_empty() {
        let lines: Vec<String> = rep
            .issues
            .iter()
            .map(|iss| {
                let (sym, sev) = if iss.severity == BreakageSeverity::Hard {
                    ("✕", "HARD")
                } else {
                    ("⚠", "SOFT")
                };
                let lbl = iss.label.trim();
                let det = iss.detail.trim();
                match (lbl.is_empty(), det.is_empty()) {
                    (false, false) => format!("{sym} [{sev}] **{lbl}**: {det}"),
                    (false, true) => format!("{sym} [{sev}] **{lbl}**"),
                    (true, false) => format!("{sym} [{sev}] {det}"),
                    (true, true) => format!("{sym} [{sev}] Build requirement shortfall"),
                }
            })
            .collect();
        tip = tip.section("What Breaks", lines.join("\n"));
    }

    if !rep.fixes.is_empty() {
        let lines: Vec<String> = rep
            .fixes
            .iter()
            .map(|fix| {
                let sym = if fix.solves_all { "✓" } else { "⚒" };
                let lbl = if fix.label.trim().is_empty() {
                    "Recovery option"
                } else {
                    fix.label.trim()
                };
                let cost = if !fix.estimated_ex.is_finite() || fix.estimated_ex <= 0.0 {
                    "Free / gold respec".to_string()
                } else {
                    format!("~{}", fmt_ex_plain(fix.estimated_ex))
                };
                let full_tag = if fix.solves_all { " · fixes all" } else { "" };
                let det = fix.detail.trim();
                if det.is_empty() {
                    format!("{sym} **{lbl}** ({cost}{full_tag})")
                } else {
                    format!("{sym} **{lbl}** ({cost}{full_tag}): {det}")
                }
            })
            .collect();
        tip = tip.section("Cheapest Recovery Options", lines.join("\n"));
    }

    let note = if rep.has_hard_break || hard_cnt > 0 {
        "⚒ Have your [[sockets_runes|Rune / Soul Core]] swap or passive travel respec ready before equipping so skills never go dark."
    } else if !rep.issues.is_empty() {
        "🛡 Patch uncapped resistances with a cheap Resistance Rune before running high-tier Waystones."
    } else {
        "✓ No hidden attribute, Spirit, or resist breakage found. Safe to equip right away."
    };
    tip.note(note)
}

pub(crate) fn explain_doctor_finding(f: &crate::types::DoctorFinding) -> RichTooltip {
    let (tip_cat, wiki, kws): (&'static str, Option<&'static str>, &'static [&'static str]) =
        match f.category {
            DoctorCategory::Defense => (
                "defense",
                Some("https://www.poe2wiki.net/wiki/Armour"),
                &["max_hit", "ehp", "weakest_vector", "life", "energy_shield"],
            ),
            DoctorCategory::Resists => (
                "defense",
                Some("https://www.poe2wiki.net/wiki/Resistance"),
                &[
                    "resistance_cap",
                    "overcap",
                    "chaos_resistance",
                    "resistances",
                ],
            ),
            DoctorCategory::StunFreeze => (
                "defense",
                Some("https://www.poe2wiki.net/wiki/Stun"),
                &[
                    "ci_stun_freeze",
                    "stun_threshold",
                    "ailment_threshold",
                    "chaos_inoculation",
                ],
            ),
            DoctorCategory::Spirit => (
                "mechanic",
                Some("https://www.poe2wiki.net/wiki/Spirit"),
                &["spirit", "build_breakage"],
            ),
            DoctorCategory::Sockets => (
                "mechanic",
                Some("https://www.poe2wiki.net/wiki/Rune"),
                &["sockets_runes", "quality", "resistance_cap"],
            ),
            DoctorCategory::Campaign => (
                "build",
                None,
                &["max_hit", "resistance_cap", "spirit", "ci_stun_freeze"],
            ),
        };

    let badge = match f.severity {
        DoctorSeverity::Critical => "✕ Critical",
        DoctorSeverity::Warn => "⚠ Watch",
        DoctorSeverity::Good => "✓ Healthy",
    };

    let title = if f.title.trim().is_empty() {
        "Build Doctor Check"
    } else {
        f.title.trim()
    };
    let summary = if f.detail.trim().is_empty() {
        "Live Path of Building 2 audit of your active character's defenses, resists, Spirit, and sockets."
    } else {
        f.detail.trim()
    };

    let mut tip = RichTooltip::new(title, tip_cat, summary)
        .badge(badge)
        .keywords(kws);
    if let Some(url) = wiki {
        tip = tip.wiki(url);
    }

    if let Some(fix_txt) = f
        .cheapest_fix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut lines = vec![format!("⚒ {fix_txt}")];
        match f.fix_cost_ex.filter(|c| c.is_finite() && *c >= 0.0) {
            Some(c) if c > 0.0 => lines.push(format!("◈ Estimated cost: **~{}**", fmt_ex_plain(c))),
            Some(_) => lines.push("◈ Estimated cost: **Free / gold or quest reward**".to_string()),
            None => {}
        }
        tip = tip.section("Cheapest Fix", lines.join("\n"));
    }

    let note = match f.severity {
        DoctorSeverity::Critical => {
            "✕ Fix this before pushing higher [[waystone|Waystone]] tiers to avoid sudden one-shots or stalled clears."
        }
        DoctorSeverity::Warn => {
            "⚠ Easy weakness to fix on your next Rune swap, passive respec, or gear upgrade."
        }
        DoctorSeverity::Good => {
            "✓ This defensive layer is healthy for your current level and map tier."
        }
    };
    tip.note(note)
}

pub(crate) fn explain_upgrade_roi(u: &crate::types::UpgradeRoiItem) -> RichTooltip {
    let rank = u.rank.max(1);
    let (cat_lbl, mut kws): (&'static str, Vec<&'static str>) = match u.category {
        RoiCategory::Anoint => (
            "Amulet Anoint",
            vec!["amulet_anoint", "notable", "weighted_sum_trade", "max_hit"],
        ),
        RoiCategory::Gem => (
            "Skill Gem",
            vec![
                "skill_level",
                "combo_dps",
                "mana_cost",
                "weighted_sum_trade",
            ],
        ),
        RoiCategory::Rune => (
            "Rune / Socket",
            vec!["sockets_runes", "resistance_cap", "quality", "max_hit"],
        ),
        RoiCategory::Jewel => (
            "Jewel Slot",
            vec!["weighted_sum_trade", "ehp", "max_hit", "ci_stun_freeze"],
        ),
        RoiCategory::Slot => (
            "Gear Slot",
            vec!["weighted_sum_trade", "build_breakage", "ehp", "max_hit"],
        ),
    };
    if !kws.contains(&"fair_value") {
        kws.push("fair_value");
    }

    let title = if u.title.trim().is_empty() {
        format!("Upgrade Lever #{rank} ({cat_lbl})")
    } else {
        u.title.trim().to_string()
    };
    let cost = if u.est_cost_ex.is_finite() && u.est_cost_ex > 0.0 {
        u.est_cost_ex
    } else {
        0.0
    };
    let cost_str = if cost > 0.0 {
        format!("~{}", fmt_ex_plain(cost))
    } else {
        "Free / minimal".to_string()
    };
    let impact = if u.impact_label.trim().is_empty() {
        "Meaningful DPS / EHP gain"
    } else {
        u.impact_label.trim()
    };

    let summary = format!(
        "Ranked **#{rank}** for power per Exalt: **{impact}** at **{cost_str}** ({cat_lbl})."
    );

    let mut lines = vec![
        format!("★ Expected gain: **{impact}**"),
        format!("◈ Estimated cost: **{cost_str}**"),
    ];
    if u.roi_score.is_finite() && u.roi_score > 0.0 {
        lines.push(format!("✦ ROI score: **{:.1}**", u.roi_score));
    }
    if !u.detail.trim().is_empty() {
        lines.push(format!("• {}", u.detail.trim()));
    }

    let note = if u.trade_url.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        "◈ Click Trade on this row for a pre-built [[weighted_sum_trade|Weighted Sum Trade2 Search]] tuned to your PoB 2 build."
    } else {
        "✓ Apply this upgrade in game and sync your character to verify the exact PoB 2 gain."
    };

    RichTooltip::new(title, "build", summary)
        .badge(format!("#{rank} · {cat_lbl}"))
        .section("Impact vs Cost", lines.join("\n"))
        .section(
            "How ROI Ranking Works",
            "⚒ Ranks cheap guaranteed wins (Runes, Artificer Sockets, [[amulet_anoint|Amulet Anoints]], gem levels) alongside full gear slots.\n⚔ Surfaces the biggest real DPS and [[max_hit|Max Hit]] jump per Exalt spent.",
        )
        .note(note)
        .keywords(&kws)
}

pub(crate) fn explain_anoint_option(a: &crate::types::AnointOption) -> RichTooltip {
    let notable = if a.notable.trim().is_empty() {
        "Amulet Notable"
    } else {
        a.notable.trim()
    };
    let cost = if a.cost_ex.is_finite() && a.cost_ex > 0.0 {
        a.cost_ex
    } else {
        0.0
    };
    let cost_str = if cost > 0.0 {
        format!("~{}", fmt_ex_plain(cost))
    } else {
        "Check market price".to_string()
    };

    let badge = if a.already_allocated {
        "Already On Tree".to_string()
    } else if cost > 0.0 {
        format!("~{}", fmt_ex_plain(cost))
    } else {
        "Amulet Instill".to_string()
    };

    let summary = if a.already_allocated {
        format!(
            "**{notable}** is already allocated on your tree and will not stack via [[amulet_anoint|Amulet Anoint]]."
        )
    } else {
        format!(
            "[[amulet_anoint|Instills]] **{notable}** onto your Amulet for **{cost_str}** using 3 Liquid Emotions, saving passive points."
        )
    };

    let mut tip = RichTooltip::new(format!("Anoint: {notable}"), "build", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Liquid_Emotion")
        .keywords(&["amulet_anoint", "notable", "sanctification", "corrupted"]);

    let recipe_parts: Vec<&str> = a
        .recipe
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !recipe_parts.is_empty() {
        tip = tip.section(
            "Liquid Emotion Recipe",
            format!(
                "⚒ {}\n◈ Total cost: **{cost_str}**",
                recipe_parts.join(" + ")
            ),
        );
    }

    if !a.stats_summary.trim().is_empty() {
        tip = tip.section("Stats Granted", format!("✦ {}", a.stats_summary.trim()));
    }

    let note = if !a.note.trim().is_empty() {
        format!(
            "{} Always instill BEFORE a Vaal Orb or [[sanctification|Omen of Sanctification]].",
            a.note.trim()
        )
    } else if a.already_allocated {
        "⚠ Only anoint this if you refund those passive travel points afterward. Otherwise pick an unallocated [[notable|Notable]]."
            .to_string()
    } else {
        "⚠ Always instill BEFORE corrupting or using [[sanctification|Omen of Sanctification]]. Locked Amulets cannot be anointed."
            .to_string()
    };
    tip.note(note)
}

pub(crate) fn explain_weighted_trade_link(link: &crate::types::SlotTradeLink) -> RichTooltip {
    let slot = link.slot.trim();
    let title = if !link.label.trim().is_empty() {
        link.label.trim().to_string()
    } else if !slot.is_empty() {
        format!("Weighted Trade2: {slot}")
    } else {
        "Weighted Sum Trade2 Search".to_string()
    };

    let budget = if link.budget_ex.is_finite() && link.budget_ex > 0.0 {
        link.budget_ex
    } else {
        0.0
    };
    let badge = if budget > 0.0 {
        format!("Budget ≤ {}", fmt_ex_plain(budget))
    } else {
        "Weighted Sum".to_string()
    };

    let slot_phrase = if slot.is_empty() {
        "this gear slot".to_string()
    } else {
        format!("**{slot}**")
    };
    let summary = format!(
        "Opens a [[weighted_sum_trade]] for {slot_phrase} scored by your PoB 2 DPS, [[ehp|EHP]], and [[resistances|Resistances]] weights."
    );

    let mut tip = RichTooltip::new(title, "pricing", summary)
        .badge(badge)
        .keywords(&[
            "weighted_sum_trade",
            "build_breakage",
            "fair_value",
            "instant_buyout",
        ]);

    let mut details = Vec::new();
    if !link.top_weights_summary.trim().is_empty() {
        details.push(format!(
            "★ Top stat weights: {}",
            link.top_weights_summary.trim()
        ));
    }
    if budget > 0.0 {
        details.push(format!("◈ Max buyout filter: **{}**", fmt_ex_plain(budget)));
    }
    if !details.is_empty() {
        tip = tip.section("Search Weights & Cap", details.join("\n"));
    }

    tip.note(
        "✓ Press Ctrl+C on top Trade listings to check exact PoB 2 deltas and [[build_breakage|build breakage]] before buying.",
    )
}
