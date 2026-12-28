//! Practical modifier explainer, affix/slot/subtitle/header/column tooltips.

use super::{RichTooltip, glossary_tooltip};
use crate::types::{AffixType, ComparisonResult, RankedAffix};

fn slot_has_local_defenses(slot_or_class: &str) -> bool {
    let l = slot_or_class.to_ascii_lowercase();
    l.contains("helmet")
        || l.contains("body")
        || l.contains("armour")
        || l.contains("glove")
        || l.contains("boot")
        || l.contains("shield")
        || l.contains("buckler")
        || l.contains("focus")
        || l.contains("weapon 2")
}

fn slot_is_weapon(slot_or_class: &str) -> bool {
    let l = slot_or_class.to_ascii_lowercase();
    l.contains("weapon 1")
        || l.contains("bow")
        || l.contains("crossbow")
        || l.contains("mace")
        || l.contains("axe")
        || l.contains("sword")
        || l.contains("spear")
        || l.contains("quarterstaff")
        || l.contains("staff")
        || l.contains("wand")
        || l.contains("sceptre")
        || l.contains("dagger")
        || l.contains("claw")
        || l.contains("flail")
}

/// Generates a plain-English EU5 tooltip explaining what an item modifier (`RankedAffix`
/// or Trade search filter line) actually does in Path of Exile 2 combat and crafting.
pub(crate) fn explain_modifier_line(
    raw_text: &str,
    affix_type: Option<&str>,
    mod_tier: Option<u8>,
    roll_pct: Option<u8>,
    tag: Option<&str>,
    slot_hint: Option<&str>,
) -> RichTooltip {
    let clean = raw_text.trim();
    let lower = clean.to_ascii_lowercase();
    let slot = slot_hint.unwrap_or("");
    let is_armour_slot = slot_has_local_defenses(slot);
    let is_weapon_slot = slot_is_weapon(slot);

    let mut badge_parts: Vec<String> = Vec::new();
    if let Some(kind) = affix_type {
        let k = match kind {
            "CORR" => "Corrupted",
            other if !other.is_empty() => match AffixType::from_wire_str(other) {
                AffixType::Prefix => "Prefix",
                AffixType::Suffix => "Suffix",
                AffixType::Implicit => "Implicit",
                AffixType::Enchant => "Enchant",
                AffixType::Rune => "Rune",
                AffixType::Fractured => "Fractured",
                AffixType::Crafted => "Crafted",
                AffixType::Mod => other,
            },
            _ => "",
        };
        if !k.is_empty() {
            badge_parts.push(k.to_string());
        }
    }
    if let Some(t) = mod_tier {
        badge_parts.push(format!("T{t}"));
    }
    if let Some(r) = roll_pct {
        badge_parts.push(format!("{r}% roll"));
    }
    let badge = (!badge_parts.is_empty()).then(|| badge_parts.join(" · "));

    let (title, summary, practice, note, wiki, kws): (
        &str,
        String,
        String,
        Option<String>,
        Option<&'static str>,
        Vec<&'static str>,
    ) = if lower.contains("armour also applies to elemental")
        || (lower.contains("armour") && lower.contains("elemental damage"))
    {
        (
            "Armour Applies to Elemental Damage",
            "Lets part of your [[armour]] mitigate Fire, Cold, and Lightning hits after [[resistances]].".into(),
            "🛡 Applies **after** resistances cut the hit (at **75%** resist, only **25%** remains for Armour to crush).\n✦ Major boost to [[ele_max_hit]] against elemental slams.\n◈ High-demand endgame defensive roll on Armour bases.".into(),
            Some("Top survival roll for Armour builds once resistances hit the **75%** cap.".into()),
            Some("https://www.poe2wiki.net/wiki/Armour"),
            vec!["armour_vs_ele", "armour", "resistances", "ele_max_hit"],
        )
    } else if lower.contains("to level of all")
        || (lower.contains("to level of") && lower.contains("skill"))
    {
        (
            "+Level of Skills",
            "Raises matching Gem Levels for roughly **+10–15% more DPS** per level via base scaling.".into(),
            "⚔ Acts like a true multiplicative boost (see [[increased_vs_more]]) on Weapons, Amulets, Helmets, Focuses, and Gloves.\n⚠ Raises [[mana_cost]] steeply with each level; verify your [[mana_loop]] in Breakdown.\n◈ **+3/+4/+5** skill level rolls are prime chase mods on Trade.".into(),
            Some("Protect high [[skill_level|+Skill Level]] rolls before risky crafting steps.".into()),
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["skill_level", "increased_vs_more", "mana_cost", "mana_loop"],
        )
    } else if lower.contains("minion") || lower.contains("allies in your presence") {
        (
            "Minion / Ally Modifier",
            "Directly scales your minions and nearby allies; player Attack and Spell mods do not.".into(),
            "⚔ Core summoner scaling alongside [[spirit]] and [[skill_level|+Level of Minion Skills]].\n✕ Regular player damage and speed lines never transfer to [[minion_damage|Minions]].\n◈ Strong trade value on Sceptres, Helmets, and Amulets.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Minion"),
            vec!["minion_damage", "spirit", "skill_level"],
        )
    } else if lower.contains("energy shield recharge") {
        (
            "Energy Shield Recharge",
            "Shortens the delay before [[energy_shield]] refills or speeds up its automatic recharge rate.".into(),
            "🛡 **Faster Start** cuts the pause after taking damage so ES refills between boss swings.\n✓ Keeps [[es_recharge]] responsive while kiting packs and dodging mechanics.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
            vec!["es_recharge", "energy_shield"],
        )
    } else if lower.contains("armour break")
        || lower.contains("break armour")
        || (lower.contains("break") && lower.contains("armour"))
    {
        (
            "Armour Break",
            "Strips enemy Armour faster so Fully Broken targets take **+20% increased** Physical damage.".into(),
            "⚔ Enables [[armour_break]] payoff combos on melee and crossbow bossing setups.\n✦ Payoff skills consume Fully Broken Armour for burst damage or explosions.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Armour_Break"),
            vec!["armour_break", "skill_combo"],
        )
    } else if lower.contains("regeneration") || lower.contains("regenerate") {
        let is_mana = lower.contains("mana");
        (
            if is_mana {
                "Mana Regeneration"
            } else {
                "Life Regeneration"
            },
            if is_mana {
                "Restores [[mana|Mana]] steadily every second to sustain skills in long boss fights.".into()
            } else {
                "Passively restores [[life|Life]] every second to counter DoTs and chip damage while dodging.".into()
            },
            if is_mana {
                "✓ **% increased Mana Regeneration Rate** scales off your base regen, which grows with Maximum Mana.\n⚔ Keeps your [[mana_loop]] positive when high [[mana_cost]] skills drain pools fast.".into()
            } else {
                "🛡 Keeps ticking between packs and during boss phases when [[leech]] is inactive.\n✓ Directly offsets burning ground, [[bleed]], and [[poison]] damage over time.".into()
            },
            None,
            Some(if is_mana {
                "https://www.poe2wiki.net/wiki/Mana"
            } else {
                "https://www.poe2wiki.net/wiki/Life"
            }),
            if is_mana {
                vec!["mana_loop", "mana", "mana_cost"]
            } else {
                vec!["life_regen", "life"]
            },
        )
    } else if lower.contains("penetrates") || lower.contains("penetration") {
        (
            "Resistance Penetration",
            "Ignores enemy Elemental Resistance on hits, down to a **0%** floor.".into(),
            "⚔ Strong against **50–75%** resist bosses and map mods (see [[penetration]]).\n✕ Stops at **0%** in PoE 2; use [[exposure]] or Curses to push resists negative.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["penetration", "exposure", "bossing_axis"],
        )
    } else if lower.contains("exposure") {
        (
            "Elemental Exposure",
            "Lowers enemy Elemental Resistances and can push them **below 0%** for bonus damage.".into(),
            "⚔ Boosts both hit DPS and elemental [[dot|Ailment DoTs]] on bosses (unlike [[penetration]]).\n✓ Stacks cleanly with Curses to amplify [[bossing_axis|Bossing]] damage.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Exposure"),
            vec!["exposure", "penetration", "dot"],
        )
    } else if (lower.contains("life") || lower.contains("mana") || lower.contains("energy shield"))
        && (lower.contains("on hit")
            || lower.contains("on kill")
            || lower.contains("per enemy hit")
            || lower.contains("per enemy killed"))
    {
        (
            "Life / Mana on Hit or Kill",
            "Instantly restores flat Life or Mana whenever you hit or kill enemies.".into(),
            "✓ **On Kill** smooths out pack clearing across maps ([[life_on_hit]]).\n🛡 **On Hit** also sustains you during single-target boss fights without waiting for [[leech]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Life"),
            vec!["life_on_hit", "mapping_axis", "bossing_axis"],
        )
    } else if lower.contains("maximum life") {
        (
            "Maximum Life",
            "Expands your [[life|Maximum Life]] pool against Physical, Elemental, Chaos, and DoT damage.".into(),
            "🛡 Raises your [[max_hit]] across every damage type at once.\n✓ Automatically raises base [[stun_threshold]] (equals Max Life), cutting down stun-locks.\n◈ Global stat; high-tier Life rolls hold strong trade value on non-CI gear.".into(),
            Some("Useful on almost every build except [[chaos_inoculation|CI]].".into()),
            Some("https://www.poe2wiki.net/wiki/Life"),
            vec!["life", "max_hit", "stun_threshold", "chaos_inoculation"],
        )
    } else if lower.contains("maximum energy shield") || lower.contains("increased energy shield") {
        let practice = if is_armour_slot {
            "⚒ **LOCAL** on armour and focuses: boosts this item's base ES before your passive tree multiplies it ([[local_vs_global]]).\n⚠ Chaos deals **2× damage** to ES in PoE 2 unless you allocate [[chaos_inoculation]].\n◈ High local ES with [[quality|Q20]] drives endgame ES base value."
        } else {
            "• **GLOBAL** on jewellery and belts: adds to your character ES pool before passive tree % ES scales it ([[local_vs_global]]).\n⚠ Chaos deals **2× damage** to ES in PoE 2 unless you allocate [[chaos_inoculation]]."
        };
        (
            "Energy Shield",
            "Grows your rechargeable [[energy_shield]] barrier, directly raising [[max_hit]] against one-shots.".into(),
            practice.into(),
            Some("Pair with [[es_recharge]] or Ghost Dance so ES refills quickly in combat.".into()),
            Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
            vec!["energy_shield", "local_vs_global", "max_hit", "es_recharge"],
        )
    } else if lower.contains("to armour") || lower.contains("increased armour") {
        let practice = if is_armour_slot {
            "⚒ **LOCAL** on this slot: scales this item's base Armour before your passive tree multiplies it ([[local_vs_global]]).\n🛡 Strong against swarms and medium hits; pair with [[life]] or [[block]] for giant boss slams.\n✕ Does not cut Damage over Time or elemental hits without [[armour_vs_ele]]."
        } else {
            "• **GLOBAL** on this slot: adds directly to your character Armour total ([[local_vs_global]]).\n🛡 Strong against swarms and medium hits; pair with [[life]] or [[block]] for giant boss slams."
        };
        (
            "Armour Rating",
            "Raises your [[armour]] to cut incoming Physical hit damage from mobs and projectiles."
                .into(),
            practice.into(),
            Some("Adding [[quality|Quality (Q20)]] multiplies local Armour even further.".into()),
            Some("https://www.poe2wiki.net/wiki/Armour"),
            vec!["armour", "local_vs_global", "pdr", "quality"],
        )
    } else if lower.contains("to evasion") || lower.contains("increased evasion") {
        let practice = if is_armour_slot {
            "⚒ **LOCAL** on this slot: scales this item's base Evasion before your passive tree multiplies it ([[local_vs_global]]).\n⚠ Raises [[ehp]] strongly, but does not raise [[max_hit]] when a hit gets through.\n🛡 Always pair with enough [[life]] or [[energy_shield]] to survive an un-evaded slam."
        } else {
            "• **GLOBAL** on this slot: adds to your character Evasion pool ([[local_vs_global]]).\n⚠ Raises [[ehp]] strongly, but does not raise [[max_hit]]; keep enough [[life]] or [[energy_shield]]."
        };
        (
            "Evasion Rating",
            "Raises [[evasion]] chance (up to **95%**) so hits deal zero damage and apply no ailments.".into(),
            practice.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Evasion"),
            vec!["evasion", "local_vs_global", "ehp", "max_hit"],
        )
    } else if lower.contains("block chance") || lower.contains("chance to block") {
        (
            "Block Chance",
            "Raises [[block|Block Chance]] so your shield completely negates incoming attacks and spells.".into(),
            "🛡 Default cap is **50%** in PoE 2 (going from **25% to 50%** cuts unblocked hits by a third).\n✦ **+% to Maximum Block Chance** pushes your cap past **50%**.\n⚠ Blocked hits still build stagger; keep [[stun_threshold]] high to avoid [[heavy_stun]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Block"),
            vec!["block", "heavy_stun", "stun_threshold", "ehp"],
        )
    } else if lower.contains("deflect") {
        (
            "Deflection",
            "Improves [[deflect|Deflection]] chance to take reduced damage from incoming hits.".into(),
            "🛡 Compares Deflection Rating against enemy Accuracy Rating to smooth out spike hits.\n✓ Layers cleanly alongside [[evasion]] to raise overall [[ehp]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Deflection"),
            vec!["deflect", "evasion", "ehp"],
        )
    } else if lower.contains("maximum") && lower.contains("resistance") {
        (
            "Maximum Resistance",
            "Raises your [[resistance_cap|Resistance Cap]] above **75%** (hard cap **90%**) against elemental damage.".into(),
            "🛡 Moving from **75% to 78%** cuts damage taken from **25% to 22%** (a true **12% less** taken).\n✓ Protects against both hits and elemental [[dot|Damage over Time]].\n◈ One of the strongest, highest-value endgame defensive rolls.".into(),
            Some("Only active once your uncapped resistance actually reaches the higher cap.".into()),
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistance_cap", "resistances", "ele_max_hit"],
        )
    } else if lower.contains("chaos resistance") {
        (
            "Chaos Resistance",
            "Reduces Chaos hit and Poison damage, patching the most common endgame [[weakest_vector]].".into(),
            "🛡 Going from **0% to 50%** Chaos Resist doubles your [[chaos_max_hit]] (default cap **75%**).\n◈ Much rarer on gear than elemental resists, so T1–T2 rolls carry strong trade value.".into(),
            Some("Only unnecessary if you run [[chaos_inoculation]].".into()),
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["chaos_resistance", "chaos_max_hit", "chaos_inoculation"],
        )
    } else if lower.contains("all elemental resistances") {
        (
            "All Elemental Resistances",
            "Adds Fire, Cold, and Lightning resistance together for **3×** its value in total resist.".into(),
            "🛡 A **+15%** All Res roll gives **+45%** total resistance in one [[suffix]] slot.\n✓ Makes hitting the [[resistance_cap|75% Resistance Cap]] and building [[overcap]] far easier.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistances", "resistance_cap", "overcap", "suffix"],
        )
    } else if lower.contains("fire resistance")
        || lower.contains("cold resistance")
        || lower.contains("lightning resistance")
    {
        let elem = if lower.contains("fire") {
            "Fire"
        } else if lower.contains("cold") {
            "Cold"
        } else {
            "Lightning"
        };
        (
            "Elemental Resistance",
            format!("Reduces incoming {elem} hits and DoTs toward your [[resistance_cap|75% Resistance Cap]]."),
            "🛡 Every point near cap works harder (**65% to 75%** cuts damage taken by **29%**).\n✓ Points past **75%** build [[overcap]] to absorb curses and [[exposure]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistances", "resistance_cap", "overcap", "ele_max_hit"],
        )
    } else if lower.contains("gain") && lower.contains("as extra") {
        (
            "Gain Damage as Extra",
            "Adds bonus Elemental or Chaos damage from your base hit like a pure MORE multiplier.".into(),
            "⚔ Multiplies total hit damage directly instead of diluting into '% increased' (see [[extra_damage]]).\n✦ Lets physical skills trigger [[shock]], [[freeze]], or [[ignite]].\n◈ Top-tier damage roll on weapons, rings, quivers, and focuses.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Damage_conversion"),
            vec!["extra_damage", "increased_vs_more", "shock", "freeze"],
        )
    } else if lower.contains("increased physical damage") {
        let practice = if is_weapon_slot {
            "⚒ **LOCAL** weapon mod: multiplies this weapon's base Physical DPS before tree and supports scale it ([[local_vs_global]]).\n★ The #1 damage roll on physical attack weapons.\n◈ High % Phys + flat Phys + [[quality|Q20]] drives top weapon trade value."
        } else {
            "• **GLOBAL** on this slot: adds together with other '% increased' damage on your tree ([[increased_vs_more]]).\n⚔ Scales both Physical hits and Bleed base hit damage."
        };
        (
            "Physical Damage (%)",
            "Boosts Physical hit damage and Physical ailments such as [[bleed]].".into(),
            practice.into(),
            if is_weapon_slot {
                Some("Pair with flat Added Physical Damage, **Q20**, and [[sockets_runes|Iron Runes]] for peak weapon pDPS.".into())
            } else {
                None
            },
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["local_vs_global", "increased_vs_more", "quality", "bleed"],
        )
    } else if lower.starts_with("adds ") && lower.contains("damage") {
        let practice = if is_weapon_slot {
            "⚒ **LOCAL** on weapons: adds straight onto base weapon damage before local Attack Speed and your tree multiply it (flat Phys also scales with local % Phys and [[quality|Q20]]).\n⚔ [[local_vs_global|Local]] base damage pairs strongly with local Attack Speed."
        } else {
            "• **GLOBAL** on rings, gloves, and quivers: adds flat damage to every matching hit before % increased and MORE multipliers ([[local_vs_global]]).\n⚔ Scales best with fast [[attack_cast_speed]] and high [[increased_vs_more|MORE]] supports."
        };
        (
            "Added Flat Damage",
            "Adds flat base damage to matching hits before % multipliers apply.".into(),
            practice.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["local_vs_global", "increased_vs_more", "attack_cast_speed"],
        )
    } else if lower.contains("spell damage") {
        (
            "Spell Damage",
            "Increases Spell hit damage additively with other '% increased' modifiers on your tree.".into(),
            "• **GLOBAL** spell scaling; compare [[increased_vs_more]] against [[skill_level|+Skill Levels]] and [[extra_damage]].\n✕ Does not apply to Attacks or [[minion_damage|Minions]] unless a passive specifically says so.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["increased_vs_more", "dps", "minion_damage"],
        )
    } else if lower.contains("elemental damage with attacks") {
        (
            "Elemental Damage with Attacks",
            "Increases Fire, Cold, and Lightning damage dealt by your Attack skills.".into(),
            "• **GLOBAL** additive '% increased' damage for elemental attack setups ([[increased_vs_more]]).\n✕ Does not scale pure Physical damage or Spells; shines with elemental weapons or converted skills.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["increased_vs_more", "extra_damage", "dps"],
        )
    } else if lower.contains("attack speed")
        || lower.contains("cast speed")
        || lower.contains("skill speed")
    {
        let is_atk = lower.contains("attack speed");
        let practice = if is_atk && is_weapon_slot {
            "⚒ **LOCAL** on weapons: multiplies base Attacks/sec before global speed, acting like a true MORE DPS multiplier ([[local_vs_global]]).\n⚠ Faster attacks spend [[mana_cost|Mana]] faster; verify your [[mana_loop]]."
        } else {
            "• **GLOBAL** [[attack_cast_speed]]: shortens skill animations so you stay mobile against boss attacks.\n⚠ Faster casting spends [[mana_cost|Mana]] faster; verify your [[mana_loop]]."
        };
        (
            "Attack / Cast / Skill Speed",
            "Speeds up skill animations, boosting DPS, responsiveness, and [[life_on_hit]] or [[leech]] triggers.".into(),
            practice.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["attack_cast_speed", "local_vs_global", "mana_loop"],
        )
    } else if lower.contains("critical hit chance") || lower.contains("critical strike chance") {
        let practice = if is_weapon_slot && !lower.contains("spell") {
            "⚒ **LOCAL** on weapons: raises this weapon's base crit before your passive tree multiplies it ([[local_vs_global]]).\n⚔ Far stronger than global % crit on attack crit builds; pair with [[crit_damage]]."
        } else {
            "• **GLOBAL** multiplier on your skill or weapon's base [[crit_chance]] (typically **5–15%** base).\n⚔ Strongest on builds already investing in [[crit_damage]]."
        };
        (
            "Critical Hit Chance",
            "Makes your hits land Critical Strikes more often for multiplied damage.".into(),
            practice.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Critical_hit"),
            vec!["crit_chance", "crit_damage", "local_vs_global"],
        )
    } else if lower.contains("critical damage bonus")
        || lower.contains("critical strike multiplier")
    {
        (
            "Critical Damage Bonus",
            "Raises Critical Hit damage by adding onto your base **+100%** (2×) [[crit_damage|Critical Damage]] bonus.".into(),
            "⚔ Premier late-game scaler once [[crit_chance]] reaches **35%+**.\n✕ Minimal value on non-crit or Resolute Technique builds.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Critical_hit"),
            vec!["crit_damage", "crit_chance", "increased_vs_more"],
        )
    } else if lower.contains("movement speed") {
        (
            "Movement Speed",
            "Speeds up walking, running, and dodge roll speed together.".into(),
            "★ Endgame boots target **+25–35%** [[move_speed]] (**+35%** requires **iLv 82+**).\n◈ Trade buyers filter boots by Movement Speed first; low-speed rare boots rarely sell.".into(),
            Some("Rare boots without **+25–35%** Movement Speed are hard to sell.".into()),
            Some("https://www.poe2wiki.net/wiki/Movement_speed"),
            vec!["move_speed", "mapping_axis", "ilvl_breakpoints"],
        )
    } else if lower.contains("spirit") {
        (
            "Spirit",
            "Expands your [[spirit]] pool to run more Auras, Heralds, Meta gems, or Minions.".into(),
            "✦ Only rolls on Body Armour, Amulet, Sceptre, and select Uniques (campaign grants **100** base).\n◈ High Spirit rolls are scarce and command a steady trade premium.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Spirit"),
            vec!["spirit", "minion_damage"],
        )
    } else if lower.contains("stun threshold") {
        (
            "Stun Threshold",
            "Raises [[stun_threshold]] so enemy hits and blocked blows rarely interrupt or stun-lock you.".into(),
            "🛡 Base Stun Threshold equals Maximum Life (hits at or under **15%** chance never stun).\n★ Essential for [[ci_stun_freeze|CI / low-Life ES]] and [[block|Shield]] builds facing [[heavy_stun]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Stun"),
            vec!["stun_threshold", "heavy_stun", "block", "ci_stun_freeze"],
        )
    } else if lower.contains("ailment threshold") {
        (
            "Ailment Threshold",
            "Makes it harder for enemies to [[freeze]], [[shock]], or [[ignite]] you.".into(),
            "🛡 Shrinks how much Freeze and Shock buildup enemy hits fill per blow ([[ailment_threshold]]).\n✓ Prevents freeze-locks and **+20%** Shock damage amplification in tough maps.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Ailment"),
            vec!["ailment_threshold", "freeze", "shock"],
        )
    } else if lower.contains("accuracy") {
        (
            "Accuracy Rating",
            "Raises Attack [[hit_chance]] and helps confirm Critical Hits, which roll Accuracy twice.".into(),
            "⚔ Ranged attacks lose [[accuracy]] past **2m** in PoE 2; flat rolls fix sub-**95%** Hit Chance fast.\n✕ Spells always have **100%** Hit Chance and ignore Accuracy.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Accuracy"),
            vec!["accuracy", "hit_chance", "crit_chance"],
        )
    } else if lower.contains("leech") {
        (
            "Life / Mana Leech",
            "Restores Life or Mana over time from a percentage of matching hit damage dealt.".into(),
            "⚠ Check the damage tag: **Physical Attack Damage Leeched** gives zero [[leech]] to Spells or 100%-elemental skills.\n✓ Check Breakdown to confirm active recovery for your [[mana_loop]] or Life pool.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Leech"),
            vec!["leech", "mana_loop"],
        )
    } else if lower.contains("recouped") || lower.contains("recoup") {
        (
            "Damage Recouped",
            "Returns a percentage of hit damage taken as Life or Mana over **8 seconds**.".into(),
            "🛡 Stacks per hit and keeps ticking even at full life ([[recoup]]).\n✕ Only triggers from hits; does not trigger from [[dot|Damage over Time]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Recoup"),
            vec!["recoup", "life", "dot"],
        )
    } else if lower.contains("rarity of items found") {
        (
            "Item Rarity (IIR)",
            "Upgrades gear drop rarity and improves higher-tier currency drops in PoE 2 ([[item_rarity|Item Rarity]]).".into(),
            "◈ Popular farming stat on endgame rings, amulets, and helmets (typical sweet spot **80–150%**).\n⚠ Cap [[resistances]] and keep clear speed smooth before stacking Rarity.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Rarity"),
            vec!["item_rarity", "mapping_axis", "resistances"],
        )
    } else if lower.contains("charm slot") {
        (
            "Charm Slots",
            "Lets your Belt hold more reactive Charms (Freeze, Stun, Bleed, or Rarity) at once.".into(),
            "✦ Most belts roll only **1** slot; belts with **2–3** [[charm_slots]] are rare.\n◈ Extra Charm Slots add major trade value on endgame belts.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Charm"),
            vec!["charm_slots"],
        )
    } else if lower.contains("all attributes")
        || lower.contains("to strength")
        || lower.contains("to dexterity")
        || lower.contains("to intelligence")
    {
        (
            "Attribute Bonus",
            "Meets gear and gem requirements while granting STR = +2 [[life]], DEX = +6 [[accuracy]], INT = +2 [[mana]].".into(),
            "✓ Frees travel nodes on your passive tree and prevents gear or gem lockouts.\n◈ High All Attributes or dual-attribute rolls sell well for hybrid and stacker builds ([[attributes|Attributes]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attribute"),
            vec!["attributes", "strength", "dexterity", "intelligence"],
        )
    } else if lower.contains("maximum mana") {
        (
            "Maximum Mana",
            "Expands your [[mana]] pool and automatically raises your base Mana Regeneration rate.".into(),
            "✓ Sustains casters, high-[[skill_level|Skill Level]] gems, and Archmage or Mind over Matter setups.\n• Scales further with [[intelligence]] (**+2** Max Mana per point) and % Mana Regen.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Mana"),
            vec!["mana", "mana_loop", "intelligence"],
        )
    } else if lower.contains("mana cost") || lower.contains("cost efficiency") {
        (
            "Mana Cost Reduction",
            "Lowers [[mana_cost]] per skill use, taking direct pressure off your [[mana_loop]].".into(),
            "✓ High value on fast-casting builds and **+Skill Level** setups that burn mana rapidly.\n⚔ Lets you drop mana passives or flasks for extra damage or defense.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Mana"),
            vec!["mana_cost", "mana_loop"],
        )
    } else if lower.contains("area of effect") {
        (
            "Area of Effect",
            "Enlarges your skill's hit zone ([[aoe|AoE]]), clearing bigger packs and overlapping explosions.".into(),
            "⚔ Strong boost to [[mapping_axis|Mapping]] pace on slams, novas, and fissure skills.\n• Area scales with radius squared, so bigger % stacks visibly widen the blast zone.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Area_of_effect"),
            vec!["aoe", "mapping_axis"],
        )
    } else if lower.contains("presence") {
        (
            "Presence Area",
            "Expands your [[presence|Presence Radius]] (base **4m**) for aura buffs, minions, and enemy debuffs.".into(),
            "✓ Keeps Sceptre auras reaching distant [[minion_damage|Minions]] during boss fights.\n🛡 Lets close-range enemy debuffs apply from safer kiting distance.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Distance"),
            vec!["presence", "minion_damage"],
        )
    } else if lower.contains("stun buildup") || lower.contains("stun duration") {
        (
            "Heavy Stun Buildup",
            "Fills enemy [[heavy_stun]] stagger bars faster to knock bosses down for free burst windows.".into(),
            "⚔ Pairs with big [[average_hit]] slams and Boneshatter or Hammer of the Gods payoffs.\n🛡 Interrupts dangerous enemy animations before they finish swinging.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Stun"),
            vec!["heavy_stun", "average_hit"],
        )
    } else if lower.contains("thorns") {
        (
            "Thorns Retaliation",
            "Deals retaliation damage back to enemies whenever they hit you in melee ([[thorns]]).".into(),
            "✕ Not scaled by Attack or Spell damage modifiers.\n◈ Only valuable on dedicated Thorns builds (usually paired with [[block]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Thorns"),
            vec!["thorns", "block"],
        )
    } else if lower.contains("light radius") {
        (
            "Light Radius",
            "Widens visibility in dark maps; mostly visual comfort unless a build scales it.".into(),
            "⚠ Usually a low-impact [[suffix]] or [[prefix]] slot on rare gear ([[light_radius]]).\n⚒ Common target to remove with [[whittling|Omen of Whittling]] when crafting.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Light_Radius"),
            vec!["light_radius", "whittling"],
        )
    } else if lower.contains("reduced attribute requirements") {
        (
            "Reduced Attribute Requirements",
            "Lowers the STR, DEX, or INT needed to equip this item.".into(),
            "✓ Helps equip high-level bases when slightly short on [[attributes]].\n⚠ Occupies a [[suffix]] slot where resistances, crit, or speed could roll instead.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attribute"),
            vec!["attributes", "suffix"],
        )
    } else if lower.contains("unwavering stance") {
        (
            "Unwavering Stance (Keystone)",
            "Grants complete Stun immunity, at the cost of never being able to Evade attacks.".into(),
            "🛡 Great for Armour and Block setups that skip [[evasion]] entirely ([[keystone]]).\n✕ Avoid on Evasion characters; removes all dodge chance.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Stun"),
            vec!["keystone", "stun_threshold", "evasion"],
        )
    } else if lower.contains("grants skill:") {
        (
            "Item-Granted Skill",
            "Grants a built-in active skill while equipped without using a skill gem.".into(),
            "✦ Built-in skill level scales with the item's [[item_level]].\n✓ Open your Skills panel in-game to socket Support Gems directly into it.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Item"),
            vec!["item_level", "skill_combo"],
        )
    } else if lower.contains("ignite") || lower.contains("burning") {
        (
            "Ignite / Burning Modifier",
            "Applies [[ignite]] more reliably or increases its Fire Damage over Time.".into(),
            "⚔ Scales from single-hit Fire [[average_hit]] (only the strongest active Ignite burns).\n✕ Little value if your main skill deals no Fire damage (see [[dot]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Ignite"),
            vec!["ignite", "dot", "average_hit"],
        )
    } else if lower.contains("bleed") {
        (
            "Bleed Modifier",
            "Boosts [[bleed]] chance or Physical Damage over Time, ignoring enemy Armour completely.".into(),
            "⚔ Scales from single-hit Physical [[average_hit]] (not attack speed).\n✦ Deals bonus [[dot|DoT]] damage while targets move or when Bleed is Aggravated.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Bleeding"),
            vec!["bleed", "dot", "average_hit"],
        )
    } else if lower.contains("poison") {
        (
            "Poison Modifier",
            "Boosts [[poison]] chance or Chaos DoT damage; unlike Ignite and Bleed, Poison stacks.".into(),
            "⚔ Applied by Physical and Chaos hits up to your Poison stack limit.\n✦ Scales strongly with fast [[attack_cast_speed]] plus extra stack limits ([[dot]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Poison"),
            vec!["poison", "dot", "attack_cast_speed"],
        )
    } else if lower.contains("shock") {
        (
            "Shock Modifier",
            "Applies [[shock]] more easily or scales its debuff (base **+20% increased** damage taken).".into(),
            "⚔ Universal damage multiplier against bosses ([[bossing_axis|Bossing]]).\n✦ Higher Shock Magnitude pushes enemy damage taken well past **+20%**.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Shock"),
            vec!["shock", "bossing_axis"],
        )
    } else if lower.contains("freeze") || lower.contains("chill") {
        (
            "Freeze / Chill Modifier",
            "Fills Cold [[freeze|Freeze & Chill]] buildup faster to slow and lock down dangerous enemies.".into(),
            "🛡 Acts as hard crowd control on dangerous rares and bosses.\n⚔ Opens safe burst windows and enables Freeze-consumption combo payoffs.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Freeze"),
            vec!["freeze", "ailment_threshold"],
        )
    } else if lower.contains("electrocute") {
        (
            "Electrocute Modifier",
            "Builds [[electrocute]] faster on Lightning hits to lock enemies in place.".into(),
            "🛡 Sets enemy action speed to **0**, stopping dangerous rare and boss attacks.\n⚔ Pairs with [[shock]] for safe Lightning burst windows.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Electrocute"),
            vec!["electrocute", "shock"],
        )
    } else if lower.contains("projectile")
        || lower.contains("pierce")
        || lower.contains("chain")
        || lower.contains("fork")
    {
        (
            "Projectile Behavior",
            "Expands projectile multi-target coverage for a major boost to [[mapping_axis|Mapping]] clear speed.".into(),
            "⚔ Extra projectiles, Chain, Fork, and Pierce multiply pack coverage per cast.\n✦ Check whether your skill can overlap or shotgun bosses for extra [[dps|DPS]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["mapping_axis", "dps"],
        )
    } else if lower.contains("cooldown") {
        (
            "Cooldown Recovery",
            "Shortens wait times on cooldown skills like nukes, warcries, and guard skills.".into(),
            "⚔ Raises uptime on burst [[skill_combo|Combo]] payoffs in [[bossing_axis|Bossing]] fights.\n🛡 Brings guard and travel cooldowns back sooner under pressure.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["skill_combo", "bossing_axis"],
        )
    } else if lower == "armour" {
        (
            "Armour Rating (Base Filter)",
            "Matches comparable armour pieces with at least this total [[armour]] rating.".into(),
            "⚒ Total includes local flat/+% Armour rolls, [[quality|Quality]], and Iron Runes ([[local_vs_global]]).\n◈ Main Trade2 price filter for pure Armour chests, helmets, and shields.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Armour"),
            vec!["armour", "quality", "local_vs_global"],
        )
    } else if lower == "evasion" || lower == "evasion rating" {
        (
            "Evasion Rating (Base Filter)",
            "Matches comparable armour pieces with at least this total [[evasion]] rating.".into(),
            "⚒ Total includes local flat/+% Evasion rolls and [[quality|Quality]] ([[local_vs_global]]).\n◈ Key Trade2 price filter when pricing high-EV bases.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Evasion"),
            vec!["evasion", "quality", "local_vs_global"],
        )
    } else if lower == "energy shield" {
        (
            "Energy Shield (Base Filter)",
            "Matches comparable armour or focus items with at least this total [[energy_shield]].".into(),
            "⚒ Total includes local flat/+% ES rolls and [[quality|Quality]] ([[local_vs_global]]).\n◈ Primary Trade2 price driver on CI and ES chests, helmets, and focuses.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
            vec!["energy_shield", "quality", "local_vs_global"],
        )
    } else if lower == "physical dps" || lower == "elemental dps" || lower == "dps" {
        (
            "Weapon DPS (Base Filter)",
            "Matches comparable weapons with at least this total hit damage per second.".into(),
            "⚔ Combines local flat damage, local % damage, and [[attack_cast_speed|Attack Speed]] into [[dps|weapon DPS]].\n◈ The #1 Trade2 price driver on attack weapons (factor in [[quality|Q20]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Weapon"),
            vec!["dps", "attack_cast_speed", "quality"],
        )
    } else if lower == "attacks per second" {
        (
            "Attacks per Second (Base Filter)",
            "Matches comparable weapons with at least this base [[attack_cast_speed|Attack Speed]].".into(),
            "⚔ Faster base weapon speed multiplies both [[dps|weapon DPS]] and animation feel.\n◈ High-speed bases command a premium for flat-damage stacking builds.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attack"),
            vec!["attack_cast_speed", "dps"],
        )
    } else if lower == "item level" {
        (
            "Item Level (Base Filter)",
            "Matches items at or above this [[item_level]], gating the highest rollable modifier tiers.".into(),
            "✦ High bases (**iLv 79–82+**) unlock top [[mod_tier|T1]] rolls (see [[ilvl_breakpoints]]).\n◈ Endgame crafting bases sell at a steep premium above key breakpoints.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Item_level"),
            vec!["item_level", "mod_tier", "ilvl_breakpoints"],
        )
    } else if lower == "spirit" {
        (
            "Spirit (Base Filter)",
            "Matches items with at least this much [[spirit]] for auras, heralds, and minions.".into(),
            "✦ Only rolls on Body Armour, Amulets, and Sceptres.\n◈ Scarce stat that heavily drives Trade2 pricing for [[minion_damage|Minion]] and Meta builds.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Spirit"),
            vec!["spirit", "minion_damage"],
        )
    } else if lower.contains("total elemental resistance") {
        (
            "Total Elemental Resistance (Pseudo Filter)",
            "Sums Fire, Cold, and Lightning resistance into one Trade2 search filter ([[resistances]]).".into(),
            "✓ Matches equivalent total resist items without locking comps to one exact element.\n🛡 Helps price flexible gear used to hit [[resistance_cap]] and [[overcap]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistances", "resistance_cap", "overcap"],
        )
    } else if lower.contains("total attributes") {
        (
            "Total Attributes (Pseudo Filter)",
            "Sums Strength, Dexterity, and Intelligence into one Trade2 search filter ([[attributes|Attributes]]).".into(),
            "✓ Prices stat-heavy rings and amulets without locking comps to one exact attribute.\n• Covers [[strength]], [[dexterity]], and [[intelligence]] rolls together.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attribute"),
            vec!["attributes", "strength", "dexterity", "intelligence"],
        )
    } else {
        let practice = if is_weapon_slot || is_armour_slot {
            "⚒ Check whether this scales the item's top base numbers ([[local_vs_global|Local]]) or your whole character (Global).\n✓ PoB 2 has already simulated its exact DPS and survival impact in the KPI strip above."
        } else {
            "• Applies **GLOBAL** to your character while equipped ([[local_vs_global]]).\n✓ PoB 2 has already simulated its exact DPS and survival impact in the KPI strip above."
        };
        (
            "Item Modifier",
            format!("Item effect: \"{clean}\"."),
            practice.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["local_vs_global", "increased_vs_more"],
        )
    };

    let mut tip = RichTooltip::new(title, "modifier", summary)
        .section("Exact Mod Line", clean)
        .section("In Practice", practice)
        .keywords(&kws);

    if let Some(w) = wiki {
        tip = tip.wiki(w);
    }
    if let Some(b) = badge {
        tip = tip.badge(b);
    }
    if let Some(t) = tag.map(str::trim).filter(|s| !s.is_empty()) {
        let tag_meaning = match t {
            "Pinned" => "Matches one of your profile's [[pinned_stat|Pinned Stats]].",
            "Guide" => "Matches a target affix from your [[build_guide|Linked Build Guide]].",
            "Unique" => "Signature [[unique_item|Unique]] effect that Rare items cannot roll.",
            "Core" => "Core high-impact stat for this equipment slot.",
            "Fixes Res" => {
                "Helps patch an uncapped elemental resistance toward your [[resistance_cap|75% Resistance Cap]]."
            }
            _ => "Flagged as a notable affix for this item.",
        };
        tip = tip.section("Why It's Highlighted", format!("★ **{t}:** {tag_meaning}"));
    }
    if mod_tier.is_some() || roll_pct.is_some() {
        let mut qparts = Vec::new();
        if let Some(t) = mod_tier {
            qparts.push(format!("[[mod_tier|Tier T{t}]] (**T1** is best)"));
        }
        if let Some(r) = roll_pct {
            qparts.push(format!("[[roll_pct|{r}% roll]] within tier range"));
        }
        tip = tip.section("Roll Quality", format!("✦ {}", qparts.join(" · ")));
    }
    if let Some(n) = note {
        tip = tip.note(n);
    }
    tip
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. DYNAMIC CONTEXT-AWARE TOOLTIP BUILDERS (FULL HUD COVERAGE)
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_affix(af: &RankedAffix, slot_hint: Option<&str>) -> RichTooltip {
    explain_modifier_line(
        &af.text,
        Some(af.affix_type.as_str()),
        af.mod_tier,
        af.roll_pct,
        if af.tag.is_empty() {
            None
        } else {
            Some(af.tag.as_str())
        },
        slot_hint,
    )
}

/// Practical guide to what stats usually matter most on a given PoE 2 slot/category badge.
pub(crate) fn explain_slot_badge(slot_label: &str) -> RichTooltip {
    let up = slot_label.trim();
    let low = up.to_ascii_lowercase();
    let (summary, look_for, kws): (&str, &str, &[&'static str]) = if low.contains("waystone") {
        (
            "Endgame Atlas map item slotted into the Map Device ([[waystone|Waystone]]).",
            "⚠ Check for **BRICK** mods against your build first.\n✦ Prioritize Pack Size, [[item_rarity|Item Rarity]], and Waystone Drop %.",
            &["waystone", "item_rarity"],
        )
    } else if low.contains("helmet") {
        (
            "Primary defense slot plus key utility and summoner rolls.",
            "🛡 High local Armour, Evasion, or ES ([[local_vs_global]]) with [[life]] and [[resistances]].\n✦ Chase rolls: [[skill_level|+Level of Minion Skills]] and [[item_rarity]].",
            &["life", "resistances", "local_vs_global"],
        )
    } else if low.contains("body") {
        (
            "Your largest single source of base defenses and [[spirit]].",
            "🛡 Big [[local_vs_global|local]] Armour, Evasion, or ES, high [[life]], [[armour_vs_ele]], and [[resistances]].\n★ High Spirit rolls are rare and drive top trade value.",
            &["spirit", "armour", "energy_shield", "life"],
        )
    } else if low.contains("boot") {
        (
            "The main gear slot for [[move_speed]] in Path of Exile 2.",
            "★ Prioritize **+25–35%** Movement Speed first (**+35%** needs **iLv 82+**).\n🛡 Follow with [[life]] or [[energy_shield]], [[resistances]], and local defenses.",
            &["move_speed", "life", "resistances"],
        )
    } else if low.contains("glove") {
        (
            "Hybrid offense and defense slot for attack and utility rolls.",
            "⚔ Flat Added Damage to Attacks, [[attack_cast_speed|Attack Speed]], [[accuracy]], and [[skill_level|+Melee Levels]].\n🛡 Pair with [[life]] and [[resistances]] to round out the slot.",
            &["attack_cast_speed", "accuracy", "skill_level", "life"],
        )
    } else if low.contains("belt") {
        (
            "Pure survival slot dedicated to flasks, life, and [[charm_slots]].",
            "★ **2–3** Charm Slots are rare and add major trade value.\n🛡 Stack [[life]], [[resistances]], [[chaos_resistance]], [[strength]], and stun or flask mods.",
            &["charm_slots", "life", "chaos_resistance"],
        )
    } else if low.contains("ring") {
        (
            "Flexible dual slot for flat damage, resists, and attributes.",
            "⚔ Flat Added Damage, [[leech]], and [[item_rarity]].\n🛡 High [[life]] or [[mana]], big [[resistances]], and [[attributes]] to fix build caps.",
            &["resistances", "life", "attributes", "item_rarity"],
        )
    } else if low.contains("amulet") {
        (
            "High-impact scaling slot for skill levels, Spirit, and anoints.",
            "★ [[skill_level|+Level of Skills]], [[spirit]], [[crit_chance|Crit]], and high [[attributes]].\n⚒ Supports an [[amulet_anoint|Anointed]] [[notable|Notable]]; fill with Life or ES.",
            &["skill_level", "spirit", "notable"],
        )
    } else if low.contains("weapon 2")
        || low.contains("shield")
        || low.contains("focus")
        || low.contains("quiver")
    {
        (
            "Off-hand slot for Shields, Bucklers, Focuses, Quivers, or dual-wield weapons.",
            "🛡 Shields: [[block]], local [[armour]] or [[energy_shield]], [[life]], and [[resistances]].\n⚔ Focuses: [[skill_level|+Spell Levels]], Spell Damage, Cast Speed, and local ES.\n⚔ Quivers: flat Damage, Bow Damage, Speed, Crit, and +Projectile Levels.",
            &["block", "skill_level", "local_vs_global"],
        )
    } else if low.contains("weapon") {
        (
            "Main weapon slot and usually the #1 driver of [[combo_dps]].",
            "⚔ Attack weapons: local % Phys, flat Damage, local Attack Speed, Crit, and [[quality|Q20 + Iron Runes]] ([[local_vs_global]]).\n⚔ Caster weapons: [[skill_level|+Skill Levels]], [[extra_damage]], Spell Damage, and Cast Speed.",
            &["local_vs_global", "skill_level", "extra_damage", "quality"],
        )
    } else {
        (
            "Equipment slot or market category detected from your clipboard copy.",
            "• Hover any KPI, stat row, or affix below for PoE 2 combat and trade details.",
            &["verdict_tiers", "fair_value"],
        )
    };
    RichTooltip::new(format!("Slot: {up}"), "build", summary)
        .section("What Usually Matters Here", look_for)
        .keywords(kws)
}

pub(crate) fn explain_subtitle(
    sub_text: &str,
    is_vs_diff: bool,
    is_price_only: bool,
) -> RichTooltip {
    if is_vs_diff {
        RichTooltip::new(
            "Item B vs Baseline A",
            "control",
            "Every delta below equals **B minus A**: positive favors this item, negative favors Baseline A.",
        )
        .section("Active Comparison", sub_text)
        .note("Click **VS ★** in the top bar anytime to return to comparing against equipped gear.")
        .keywords(&["baseline_vs"])
    } else if is_price_only {
        RichTooltip::new(
            "Market Quote Source",
            "pricing",
            "Live data source, 7-day trend, and active [[divine_exalt_rate]] powering this market quote.",
        )
        .section("Details", sub_text)
        .keywords(&["fair_value", "divine_exalt_rate"])
    } else {
        RichTooltip::new(
            "Equipped Baseline",
            "build",
            "The exact item currently equipped in your Path of Building 2 profile that this swap replaces.",
        )
        .section("Replacing", sub_text)
        .note("Click **Sync** in the top bar if your in-game gear changed recently.")
        .keywords(&["hud_sync", "baseline_vs"])
    }
}

pub(crate) fn explain_footer(res: &ComparisonResult) -> RichTooltip {
    if res.price_only {
        return RichTooltip::new(
            "Market Overlay Status",
            "control",
            "Active trade league and live [[divine_exalt_rate]] used for every price conversion.",
        )
        .note("Drag the top grip to move; drag any corner (or Ctrl + Scroll) to resize.")
        .keywords(&["divine_exalt_rate", "hud_move", "hud_scale"]);
    }
    let class_lbl = match res.character.ascend_class_name.as_deref() {
        Some(a) if !a.is_empty() && a != "None" => a,
        _ => &res.character.class_name,
    };
    let mut tip = RichTooltip::new(
        "Active PoB 2 Build & Timing",
        "build",
        format!(
            "Simulating **{}** (Lv {} {}) on the **{}** preset ({:.0} ms).",
            res.build_name, res.character.level, class_lbl, res.preset_name, res.elapsed_ms
        ),
    )
    .section(
        "Scoring Presets",
        "• **Balanced:** all-round upgrade weights.\n• **Tank:** favors [[ehp]], [[max_hit]], and [[resistances]].\n• **DPS:** favors raw [[combo_dps]].\n• **Speed:** favors [[move_speed]] and clear pace.",
    )
    .keywords(&["hud_sync", "verdict_tiers"]);
    if !res.sync_info.last_sync_status.is_empty() {
        tip = tip.note(format!(
            "✓ Sync status: {} · Click Preset in Guide to switch.",
            res.sync_info.last_sync_status
        ));
    } else {
        tip = tip.note("Click the **Preset** pill in the Guide tab to switch anytime.");
    }
    tip
}

pub(crate) fn explain_section_header(title: &str) -> RichTooltip {
    let up = title.to_ascii_uppercase();
    if up.contains("KEY CHANGES") {
        RichTooltip::new(
            "Key Stat Changes",
            "stat",
            "Top stat deltas outside the 4 hero KPIs, ranked by impact on caps and combat.",
        )
        .note("Hover any stat row to see its exact PoE 2 mechanics.")
        .keywords(&["resistance_cap", "move_speed", "life"])
    } else if up.contains("LINKED BUILD GUIDE") || up.contains("TARGET AFFIXES") {
        RichTooltip::new(
            "Linked Build Guide Targets",
            "build",
            "Matches this item and your character against target affixes, passives, and gems from your guide.",
        )
        .keywords(&["build_guide", "pinned_stat"])
    } else if up.contains("AFFIX") {
        RichTooltip::new(
            "Item Affixes Ranked By Importance",
            "modifier",
            "Every item modifier sorted from highest to lowest impact for your active build.",
        )
        .section(
            "Reading Tags",
            "• Colors rank impact: amber > gold > blue > grey.\n• **PRE** = [[prefix|Prefix]] · **SUF** = [[suffix|Suffix]] · **T1** = top [[mod_tier|Mod Tier]].",
        )
        .note("Hover any modifier line for combat, local/global, and crafting details.")
        .keywords(&["prefix", "suffix", "mod_tier", "roll_pct"])
    } else if up.contains("SKILLS & COMBO") {
        RichTooltip::new(
            "Per-Skill & Rotation DPS",
            "offense",
            "Individual DPS change for every active skill in your PoB 2 rotation (★ marks main skill).",
        )
        .keywords(&["combo_dps", "dps", "dot"])
    } else if up.contains("DEFENSES") {
        RichTooltip::new(
            "Defenses, Resistances & Key Stats",
            "defense",
            "All defensive, resistance, recovery, and attribute stats changed by this swap.",
        )
        .keywords(&["ehp", "max_hit", "resistances", "overcap"])
    } else if up.contains("PRICE DISTRIBUTION") {
        glossary_tooltip("histogram").unwrap()
    } else if up.contains("SEARCH CRITERIA") {
        RichTooltip::new(
            "Trade Search Modifiers",
            "pricing",
            "Controls which modifiers and minimum rolls are queried on PoE 2 Trade.",
        )
        .section(
            "Quick Controls",
            "• Shows top **2** active filters by default; click **Edit all** to expand every mod.\n• Starts strict (AND) and auto-tightens or auto-relaxes iteratively; drop [[roll_floor|Roll %]] to **75%** if comps are scarce.",
        )
        .keywords(&["roll_floor", "same_base"])
    } else if up.contains("COMPARABLE") {
        RichTooltip::new(
            "Top Comparable Listings",
            "pricing",
            "Live PoE 2 Trade listings closest to your item, filtered against [[price_fixer|price-fixer]] outliers.",
        )
        .note("Dimmed red rows were excluded as price outliers or suspected fixer bait.")
        .keywords(&["comp_similarity", "instant_buyout", "price_fixer"])
    } else if up.contains("ARCHETYPE") {
        RichTooltip::new(
            "Build Archetype",
            "build",
            "Matches your skills, ascendancy, keystones, and uniques against **35** live endgame archetypes.",
        )
        .note("Surfaces missing [[skill_combo|Skill Combos]] and tailored gearing priorities.")
        .keywords(&["skill_combo", "weapon_set_swap"])
    } else if up.contains("COMBO MATRIX") {
        glossary_tooltip("skill_combo").unwrap()
    } else if up.contains("WEAPON SET") {
        glossary_tooltip("weapon_set_swap").unwrap()
    } else if up.contains("WAYSTONE") {
        glossary_tooltip("waystone").unwrap()
    } else if up.contains("PASSIVE NODES") {
        RichTooltip::new(
            "Next Passive Tree Nodes",
            "build",
            "Next unallocated passive nodes from your [[build_guide|Linked Build Guide]] for the active stage.",
        )
        .keywords(&["keystone", "notable", "build_guide"])
    } else if up.contains("CHECKLIST") {
        RichTooltip::new(
            "Skill & Support Gem Checklist",
            "build",
            "Tracks which active skills (✓) and Support Gems from your guide are already socketed.",
        )
        .keywords(&["build_guide", "skill_combo"])
    } else if up.contains("GUIDE NOTES") {
        RichTooltip::new(
            "Build Guide Notes",
            "build",
            "Author tips, leveling breakpoints, and gearing notes from your [[build_guide|Linked Build Guide]].",
        )
        .keywords(&["build_guide"])
    } else if up.contains("NOTES") {
        RichTooltip::new(
            "PoB 2 Evaluation Notes",
            "build",
            "Plain-English takeaways covering the biggest gains, losses, and caveats from this swap.",
        )
        .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"])
    } else if up.contains("OFFENSE") {
        RichTooltip::new(
            "Offense & Skill Mechanics",
            "offense",
            "Full PoB 2 offense breakdown for your active skill: DPS, hit size, speed, and crit.",
        )
        .section(
            "Included Metrics",
            "⚔ [[dps]], [[average_hit]], DoTs, [[attack_cast_speed|Speed]], Hit Chance, [[crit_chance]], AoE, and [[mana_cost]].",
        )
        .keywords(&["dps", "average_hit", "attack_cast_speed", "hit_chance", "crit_chance"])
    } else if up.contains("POOLS") {
        RichTooltip::new(
            "Health & Resource Pools",
            "defense",
            "Your [[life]], [[energy_shield]], [[mana]], and [[spirit]] totals before and after equipping this item.",
        )
        .keywords(&["life", "energy_shield", "mana", "spirit"])
    } else if up.contains("MITIGATION") {
        RichTooltip::new(
            "Mitigation, Max Hits & Thresholds",
            "defense",
            "Your [[ehp]], all **5** single-hit survival caps, avoidance layers, and stun or ailment thresholds.",
        )
        .section(
            "Included Metrics",
            "🛡 Phys, Fire, Cold, Lightning, and Chaos [[max_hit|Max Hits]] plus [[armour]], [[evasion]], [[block]], and [[stun_threshold]].",
        )
        .keywords(&["ehp", "max_hit", "armour", "evasion", "block", "stun_threshold"])
    } else if up.contains("RESISTANCES") {
        RichTooltip::new(
            "Resistances & Recovery",
            "defense",
            "Capped [[resistances]] with ([[overcap|+Overcap]]) buffer alongside Life and Mana recovery rates.",
        )
        .section(
            "Included Metrics",
            "🛡 Tracks [[life_regen]], [[leech]], [[life_on_hit]], and [[recoup]].",
        )
        .keywords(&["resistances", "overcap", "life_regen", "leech", "recoup"])
    } else if up.contains("ATTRIBUTES") {
        RichTooltip::new(
            "Attributes & Utility",
            "stat",
            "STR, DEX, and INT versus gear requirements, plus [[move_speed]], [[item_rarity]], and [[presence]].",
        )
        .keywords(&["attributes", "move_speed", "item_rarity", "presence"])
    } else if up.contains("AOE CLEAR") {
        RichTooltip::new(
            "AoE Clear Optimization",
            "offense",
            "Practical upgrades to speed up pack clearing and map flow for your archetype.",
        )
        .keywords(&["mapping_axis", "aoe", "move_speed"])
    } else if up.contains("SINGLE-TARGET") {
        RichTooltip::new(
            "Single-Target Bossing Tips",
            "offense",
            "Targeted ways to raise map and pinnacle boss DPS for your archetype.",
        )
        .keywords(&["bossing_axis", "skill_combo", "exposure"])
    } else if up.contains("DEFENSE & SUSTAIN") {
        RichTooltip::new(
            "Defense & Sustain Tips",
            "defense",
            "Survival and recovery checks matched to your archetype's active defense layers.",
        )
        .keywords(&["tankiness_axis", "max_hit", "mana_loop"])
    } else if up.contains("QUERYING MOD FILTERS") {
        RichTooltip::new(
            "Active Trade Search Filters",
            "pricing",
            "Exact modifiers currently queried on PoE 2 Trade to pull comparable listings.",
        )
        .keywords(&["roll_floor", "same_base"])
    } else {
        RichTooltip::new(
            title,
            "stat",
            "Hover any row below for a plain-English PoE 2 explanation.",
        )
    }
}

/// Plain-English explanation of the compact verdict action hint (`equip now`, `stash for later`,
/// `worth a look`, `vendor`, `skip`, `reroll`, `B beats A`, etc.).
pub(crate) fn explain_verdict_hint(hint: &str) -> RichTooltip {
    let clean = hint.trim();
    let lower = clean.to_ascii_lowercase();
    let (title, summary, note, kws): (&str, String, Option<&'static str>, &[&'static str]) =
        match lower.as_str() {
            "equip now" => (
                "Recommended Action: Equip",
                "Clear overall upgrade in PoB 2 for your active character.".into(),
                Some("✓ Click **Equip** after swapping in-game to keep your local PoB profile synced."),
                &["verdict_tiers", "combo_dps", "ehp"],
            ),
            "stash for later" => (
                "Recommended Action: Stash For Later",
                "Beats your current gear once you meet its level or attribute requirements.".into(),
                Some("★ Stash it for a future upgrade instead of vendoring or underpricing it."),
                &["verdict_tiers", "attributes"],
            ),
            "worth a look" => (
                "Recommended Action: Sidegrade / Check Tradeoffs",
                "Close overall score with real give-and-take between offense and defense.".into(),
                Some("⚠ Check Key Changes plus [[mapping_axis|Map]], [[bossing_axis|Boss]], and [[tankiness_axis|Tank]] before swapping."),
                &["verdict_tiers", "mapping_axis", "bossing_axis", "tankiness_axis"],
            ),
            "vendor" => (
                "Recommended Action: Vendor / Salvage (Check Price First)",
                "Clear downgrade for your current build, though other builds may still buy it.".into(),
                Some("◈ If the Price pill or green **SELL!** callout lights up, list it on Trade instead of vendoring."),
                &["sell_callout", "fair_value", "meta_demand"],
            ),
            "skip" => (
                "Recommended Action: Skip / Unusable",
                "Unusable right now or a strict downgrade (wrong weapon, Spirit, or attributes).".into(),
                Some("✕ Review the red blockers below to see what breaks."),
                &["verdict_tiers", "attributes", "spirit"],
            ),
            "safe map" => (
                "Waystone Call: Safe To Run",
                "No brick or high-risk [[waystone|Waystone]] mods detected against your defenses and sustain.".into(),
                Some("✓ Clear to open the portal."),
                &["waystone"],
            ),
            "check mods" => (
                "Waystone Call: Caution",
                "Runnable map, but warning mods raise spike damage or slow your build.".into(),
                Some("⚠ Hover the **WARN** rows below before opening the portal."),
                &["waystone", "max_hit"],
            ),
            "reroll" => (
                "Waystone Call: Reroll Or Sell",
                "Contains a **BRICK** mod that hard-counters your active build.".into(),
                Some("✕ Save for another character, sell it, or run a different Waystone."),
                &["waystone", "max_hit", "resistances"],
            ),
            "valuable" => (
                "Market Call: Valuable Item",
                "Live market value is high enough to list carefully instead of dumping.".into(),
                Some("◈ Compare [[quick_sell|Quick-Sell]], [[fair_value|Fair Value]], and [[patient_price|Patient]] prices below."),
                &["fair_value", "quick_sell", "patient_price"],
            ),
            "market price" | "market" | "pricing…" | "check trade" => (
                "Market Valuation Mode",
                "Direct quote for a stackable, currency, or non-equippable item from live league rates.".into(),
                Some("◈ Check [[confidence]] and [[price_fixer|fixer-filtered]] comps in the Price tab."),
                &["fair_value", "confidence", "price_fixer"],
            ),
            "b beats a" | "close vs a" | "keep a" => (
                "Direct Item B vs Baseline A Comparison",
                format!("Comparing this item directly against your pinned Baseline A (**{clean}**)."),
                Some("Click **VS ★** in the top bar to switch back to comparing against equipped gear."),
                &["baseline_vs", "verdict_tiers"],
            ),
            _ => (
                "Verdict Tradeoff Note",
                format!("Key caveat highlighted by PoB 2 for this swap: **{clean}**."),
                None,
                &["verdict_tiers", "weakest_vector", "resistance_cap"],
            ),
        };
    let mut tip = RichTooltip::new(title, "build", summary).keywords(kws);
    if let Some(n) = note {
        tip = tip.note(n);
    }
    tip
}

pub(crate) fn explain_table_column(col: &str) -> RichTooltip {
    match col {
        "Now" => RichTooltip::new(
            "Now (Current Build)",
            "stat",
            "Your current PoB 2 stat with your existing equipped gear.",
        ),
        "New" => RichTooltip::new(
            "New (After Swap)",
            "stat",
            "Projected stat after equipping this item (or Item B in VS mode).",
        ),
        "Change" => RichTooltip::new(
            "Net Change (New − Now)",
            "stat",
            "Exact gain (green), loss (red), or cap/requirement warning (amber).",
        ),
        _ => RichTooltip::new(
            "Stat Name",
            "stat",
            "Hover any stat row below for its Path of Exile 2 mechanics.",
        ),
    }
}
