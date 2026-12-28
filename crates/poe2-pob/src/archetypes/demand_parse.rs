//! PoE 2 clipboard item parser -> canonical `ParsedDemandItem` affix strength map.

use super::ParsedDemandItem;
use poe2_core::text::{contains_ascii_ci, lowercase_into, starts_with_ascii_ci};
use std::borrow::Cow;
use std::collections::HashMap;

impl ParsedDemandItem {
    /// Parses raw PoE 2 clipboard text into a `ParsedDemandItem` using the same category mapping,
    /// property parsing, and downside filtering conventions as `src/pob/item_parse.rs`,
    /// `src/affix.rs`, and `src/price/estimator.rs`.
    pub fn from_clipboard(raw: &str) -> Self {
        let mut item = Self {
            affixes: HashMap::with_capacity(12),
            ..Self::default()
        };

        // 1. Parse header (Item Class / Rarity / Name / Base) without collecting lines into a Vec
        let mut header_lines = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .peekable();
        if let Some(&l) = header_lines.peek()
            && l.starts_with("Item Class:")
        {
            if let Some((_, v)) = l.split_once(':') {
                item.item_class = v.trim().to_string();
            }
            header_lines.next();
        }
        if let Some(&l) = header_lines.peek()
            && l.starts_with("Rarity:")
        {
            if let Some((_, v)) = l.split_once(':') {
                item.rarity = v.trim().to_string();
            }
            header_lines.next();
        }
        if let Some(&l) = header_lines.peek()
            && !l.starts_with("--------")
        {
            item.item_name = l.to_string();
            header_lines.next();
        }
        if let Some(&l) = header_lines.peek()
            && !l.starts_with("--------")
        {
            item.base_name = l.to_string();
        }
        item.is_unique =
            item.rarity.eq_ignore_ascii_case("unique") || item.rarity.eq_ignore_ascii_case("relic");
        item.category = map_item_class_to_category(&item.item_class, &item.base_name).to_string();

        // 2. Parse properties + positive modifiers
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;
        let mut armour = 0.0f64;
        let mut evasion = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut prop_block = 0.0f64;
        let mut mod_block = 0.0f64;
        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;

        let mut life = 0.0f64;
        let mut mana = 0.0f64;
        let mut ele_res = 0.0f64;
        let mut chaos_res = 0.0f64;
        let mut ms = 0.0f64;
        let mut atk_spd = 0.0f64;
        let mut cast_spd = 0.0f64;
        let mut crit = 0.0f64;
        let mut crit_dmg = 0.0f64;
        let mut spell_dmg = 0.0f64;
        let mut extra_dmg = 0.0f64;
        let mut flat_atk = 0.0f64;
        let mut accuracy = 0.0f64;
        let mut aoe = 0.0f64;
        let mut proj_spd = 0.0f64;
        let mut mana_reg = 0.0f64;
        let mut life_reg = 0.0f64;
        let mut leech = 0.0f64;
        let mut str_v = 0.0f64;
        let mut dex_v = 0.0f64;
        let mut int_v = 0.0f64;
        let mut attrs_v = 0.0f64;
        let mut rarity_v = 0.0f64;
        let mut light_rad = 0.0f64;
        let mut thorns = 0.0f64;
        let mut minion_dmg = 0.0f64;
        let mut trap = 0.0f64;
        let mut ailment = 0.0f64;
        let mut cdr = 0.0f64;
        let mut charm_slot = 0.0f64;
        let mut stun_brk = 0.0f64;
        let mut dur = 0.0f64;
        let mut armour_ele = 0.0f64;

        let mut melee_lvls = 0.0f64;
        let mut spell_lvls = 0.0f64;
        let mut proj_lvls = 0.0f64;
        let mut minion_lvls = 0.0f64;
        let mut all_lvls = 0.0f64;
        let mut low_buf = String::with_capacity(96);

        for raw_line in raw.lines() {
            let l = raw_line.trim();
            if l.is_empty() || l.starts_with("--------") || l.starts_with('{') {
                continue;
            }
            if l.eq_ignore_ascii_case("corrupted")
                || l.eq_ignore_ascii_case("twice corrupted")
                || l.eq_ignore_ascii_case("mirrored")
                || l.eq_ignore_ascii_case("sanctified")
            {
                item.corrupted = true;
                continue;
            }
            if let Some(rest) = l.strip_prefix("Item Level:") {
                if let Some(v) = first_number_opt(rest) {
                    item.ilvl = v.round() as i64;
                }
                continue;
            }
            if let Some(rest) = l.strip_prefix("Sockets:") {
                let c = rest
                    .split(|ch: char| ch.is_whitespace() || ch == '-')
                    .filter(|t| matches!(*t, "S" | "A"))
                    .count() as i64;
                item.sockets = item.sockets.max(c);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Armour:") {
                armour = first_number_opt(rest).unwrap_or(armour);
                continue;
            }
            if let Some(rest) =
                strip_prefix_ci(l, "Evasion Rating:").or_else(|| strip_prefix_ci(l, "Evasion:"))
            {
                evasion = first_number_opt(rest).unwrap_or(evasion);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Energy Shield:") {
                prop_es = first_number_opt(rest).unwrap_or(prop_es);
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Block chance:")
                .or_else(|| strip_prefix_ci(l, "Chance to Block:"))
            {
                prop_block = first_number_opt(rest).unwrap_or(prop_block);
                continue;
            }
            if let Some(rest) = l.strip_prefix("Spirit:") {
                prop_spirit = first_number_opt(rest).unwrap_or(prop_spirit);
                continue;
            }
            if let Some(rest) = l.strip_prefix("Physical Damage:") {
                phys_avg += parse_damage_ranges_avg(rest);
                continue;
            }
            if let Some(rest) = l
                .strip_prefix("Elemental Damage:")
                .or_else(|| l.strip_prefix("Fire Damage:"))
                .or_else(|| l.strip_prefix("Cold Damage:"))
                .or_else(|| l.strip_prefix("Lightning Damage:"))
            {
                ele_avg += parse_damage_ranges_avg(rest);
                continue;
            }
            if let Some(rest) = l.strip_prefix("Attacks per Second:") {
                aps = first_number_opt(rest).unwrap_or(aps);
                continue;
            }
            if is_non_mod_line(l) || l == item.item_name || l == item.base_name {
                continue;
            }

            lowercase_into(l, &mut low_buf);
            let m = low_buf.as_str();
            if is_downside_mod_line(m) {
                continue;
            }
            let val = first_number_opt(l).unwrap_or(0.0);

            // Separate minion / ally lines from player stats!
            let is_minion_or_ally = m.contains("minion")
                || m.contains("companion")
                || m.contains("allies in your presence");
            if is_minion_or_ally {
                if m.contains("level of all minion") {
                    minion_lvls += val;
                } else if m.contains("damage")
                    || m.contains("attack speed")
                    || m.contains("cast speed")
                    || m.contains("critical")
                    || m.contains("adds ")
                {
                    minion_dmg += val.max(15.0);
                }
                continue;
            }

            // Skill levels
            if m.contains("level of all") {
                if m.contains("melee") {
                    melee_lvls += val;
                } else if m.contains("spell")
                    || m.contains("lightning skill")
                    || m.contains("cold skill")
                    || m.contains("fire skill")
                    || m.contains("chaos skill")
                    || m.contains("physical spell")
                {
                    spell_lvls += val;
                } else if m.contains("projectile") {
                    proj_lvls += val;
                } else if m.contains("minion") {
                    minion_lvls += val;
                } else {
                    all_lvls += val;
                }
                continue;
            }

            // Armour applies to Elemental Damage (PoE 2 chase mod!)
            if m.contains("armour") && m.contains("elemental") && !m.contains("break") {
                armour_ele += val.max(20.0);
                continue;
            }
            if m.contains("armour break") || m.contains("stun buildup") || m.contains("heavy stun")
            {
                stun_brk += val.max(15.0);
                continue;
            }
            if m.contains("movement speed") {
                ms += val;
            } else if m.contains("spirit") && !m.contains("reservation") {
                mod_spirit += val;
            } else if m.contains("charm slot") {
                charm_slot += val.max(1.0);
            } else if m.contains("maximum life") {
                life += if m.contains('%') { val * 15.0 } else { val };
            } else if m.contains("maximum energy shield") || m.contains("increased energy shield") {
                mod_es += if m.contains('%') { val * 4.0 } else { val };
            } else if m.contains("maximum mana") {
                mana += if m.contains('%') { val * 15.0 } else { val };
            } else if m.contains("all elemental resistances") {
                if !m.contains("penetrates") && !m.contains("enemies") {
                    ele_res += val * 3.0;
                }
            } else if (m.contains("resistance") || m.contains("resistances"))
                && !m.contains("penetrates")
                && !m.contains("enemies")
            {
                if m.contains("fire") {
                    ele_res += val;
                }
                if m.contains("cold") {
                    ele_res += val;
                }
                if m.contains("lightning") {
                    ele_res += val;
                }
                if m.contains("chaos") {
                    chaos_res += val;
                }
            } else if m.contains("block chance") && !m.contains("recovery") {
                mod_block += val;
            } else if m.contains("trap") || m.contains("mine") {
                trap += val.max(12.0);
            } else if m.contains("attack speed") {
                atk_spd += val;
            } else if m.contains("cast speed") {
                cast_spd += val;
            } else if m.contains("critical damage bonus")
                || m.contains("critical strike multiplier")
            {
                crit_dmg += val;
            } else if m.contains("critical hit chance") || m.contains("critical strike chance") {
                crit += val;
            } else if m.contains("gain ") && m.contains("as extra ") {
                extra_dmg += val;
            } else if m.contains("adds ") && m.contains("damage") {
                let avg = parse_damage_ranges_avg(l);
                if m.contains("spell") {
                    spell_dmg += avg;
                } else if !item.category.starts_with("weapon.") {
                    flat_atk += avg.max(val);
                }
            } else if (m.contains("spell damage")
                || m.contains("lightning damage")
                || m.contains("cold damage")
                || m.contains("fire damage")
                || m.contains("chaos damage")
                || m.contains("elemental damage"))
                && !m.contains("taken")
                && !m.contains("recoup")
                && !m.contains("leech")
                && !m.contains("reflect")
            {
                if m.contains("with attack") {
                    flat_atk += val * 0.7;
                } else {
                    spell_dmg += val;
                }
            } else if m.contains("accuracy") {
                accuracy += val;
            } else if m.contains("area of effect") {
                aoe += val;
            } else if m.contains("projectile speed")
                || m.contains("additional projectile")
                || m.contains("chain")
                || m.contains("fork")
            {
                proj_spd += val.max(20.0);
            } else if m.contains("mana regeneration") {
                mana_reg += val;
            } else if m.contains("regenerate") && m.contains("life") {
                life_reg += val;
            } else if m.contains("leech") {
                leech += val.max(5.0);
            } else if m.contains("all attributes") {
                attrs_v += val;
            } else if (m.contains("strength")
                || m.contains("dexterity")
                || m.contains("intelligence"))
                && !m.contains("requirement")
                && !m.contains("per ")
                && !m.contains("damage")
            {
                if m.contains("strength") {
                    str_v += val;
                }
                if m.contains("dexterity") {
                    dex_v += val;
                }
                if m.contains("intelligence") {
                    int_v += val;
                }
            } else if m.contains("rarity of items") {
                rarity_v += val;
            } else if m.contains("light radius") {
                light_rad += val;
            } else if m.contains("thorns") {
                thorns += val.max(15.0);
            } else if m.contains("poison")
                || m.contains("bleed")
                || m.contains("ignite")
                || m.contains("ailment")
                || m.contains("damage over time")
            {
                if !m.contains("duration on you") && !m.contains("threshold") {
                    ailment += val.max(15.0);
                }
            } else if m.contains("cooldown recovery") {
                cdr += val;
            } else if m.contains("skill effect duration") {
                dur += val;
            }
        }

        let eff_aps = if aps > 0.0 { aps } else { 1.0 };
        let pdps = phys_avg * eff_aps;
        let edps = ele_avg * eff_aps;
        let es = if prop_es > 0.0 { prop_es } else { mod_es };
        let spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        // Normalize into canonical 0..1.5 strength scores (1.0 ≈ endgame T1/T2 roll for that slot)
        let mut put = |k: &str, v: f64, scale: f64| {
            if v > 0.0 && scale > 0.0 {
                let s = (v / scale).clamp(0.0, 1.5);
                if s >= 0.12 {
                    item.affixes.insert(k.to_string(), s);
                }
            }
        };

        let is_2h = matches!(
            item.category.as_str(),
            "weapon.twosword"
                | "weapon.twomace"
                | "weapon.twoaxe"
                | "weapon.bow"
                | "weapon.crossbow"
                | "weapon.warstaff"
                | "weapon.talisman"
        );
        let dps_scale = if is_2h { 480.0 } else { 280.0 };
        put("pdps", pdps, dps_scale);
        put("edps", edps, dps_scale);

        let is_chest = item.category == "armour.chest";
        let is_shield = item.category == "armour.shield";
        let def_scale = if is_chest {
            1100.0
        } else if is_shield {
            700.0
        } else {
            350.0
        };
        let es_scale = if is_chest {
            520.0
        } else if item.category == "armour.focus" || item.category == "armour.helmet" {
            260.0
        } else if item.category == "jewel" {
            15.0
        } else {
            160.0
        };
        put("armour", armour, def_scale);
        put("evasion", evasion, def_scale);
        put("es", es, es_scale);
        let eff_block = if prop_block > 0.0 {
            (prop_block - 15.0).max(0.0)
        } else {
            mod_block
        };
        put("block", eff_block, 20.0);

        let spi_scale = if item.category == "weapon.sceptre" {
            140.0
        } else {
            42.0
        };
        put("spirit", spirit, spi_scale);
        put(
            "life",
            life,
            if item.category == "jewel" {
                20.0
            } else {
                100.0
            },
        );
        put("mana", mana, 120.0);
        put(
            "ele_res",
            ele_res,
            if item.category == "jewel" { 25.0 } else { 85.0 },
        );
        put("chaos_res", chaos_res, 28.0);
        put("ms", ms, 30.0);

        let lvl_scale = if item.category.starts_with("weapon.") {
            4.0
        } else {
            2.0
        };
        put("melee_lvls", melee_lvls, lvl_scale);
        put("spell_lvls", spell_lvls, lvl_scale);
        put("proj_lvls", proj_lvls, lvl_scale);
        put("minion_lvls", minion_lvls, lvl_scale);
        put("all_lvls", all_lvls, lvl_scale);

        put(
            "atk_spd",
            atk_spd,
            if item.category == "jewel" { 6.0 } else { 14.0 },
        );
        put(
            "cast_spd",
            cast_spd,
            if item.category == "jewel" { 6.0 } else { 18.0 },
        );
        put(
            "crit",
            crit,
            if item.category == "jewel" { 15.0 } else { 30.0 },
        );
        put(
            "crit_dmg",
            crit_dmg,
            if item.category == "jewel" { 15.0 } else { 30.0 },
        );
        put(
            "spell_dmg",
            spell_dmg,
            if item.category == "jewel" { 15.0 } else { 65.0 },
        );
        put("extra_dmg", extra_dmg, 20.0);
        put("flat_atk", flat_atk, 28.0);
        put("accuracy", accuracy, 250.0);
        put("aoe", aoe, 15.0);
        put("proj_spd", proj_spd, 25.0);
        put("mana_reg", mana_reg, 45.0);
        put("life_reg", life_reg, 25.0);
        put("leech", leech, 6.0);
        put("str", str_v, 35.0);
        put("dex", dex_v, 35.0);
        put("int", int_v, 35.0);
        put("attrs", attrs_v, 22.0);
        put("rarity", rarity_v, 25.0);
        put("light_rad", light_rad, 15.0);
        put("thorns", thorns, 60.0);
        put("minion_dmg", minion_dmg, 25.0);
        put("trap", trap, 18.0);
        put("ailment", ailment, 20.0);
        put("cdr", cdr, 15.0);
        put("charm_slot", charm_slot, 1.0);
        put("stun_brk", stun_brk, 25.0);
        put("dur", dur, 18.0);
        put("armour_ele", armour_ele, 30.0);
        if item.sockets >= 2 {
            item.affixes
                .insert("sockets".to_string(), (item.sockets as f64 / 2.0).min(1.5));
        }

        item
    }
}

fn first_number_opt(s: &str) -> Option<f64> {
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
            return s[start..end].parse::<f64>().ok();
        }
        i += 1;
    }
    None
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn strip_parenthesized(s: &str) -> Cow<'_, str> {
    if !s.as_bytes().contains(&b'(') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    Cow::Owned(out)
}

pub(super) fn parse_damage_ranges_avg(s: &str) -> f64 {
    let stripped = strip_parenthesized(s);
    let mut total = 0.0f64;
    for part in stripped.split(',') {
        let clean = part.trim();
        if let Some((lo_s, hi_s)) = clean.split_once(" to ").or_else(|| clean.split_once('-'))
            && let (Some(lo), Some(hi)) = (first_number_opt(lo_s), first_number_opt(hi_s))
        {
            total += 0.5 * (lo + hi);
        }
    }
    total
}

fn is_non_mod_line(l: &str) -> bool {
    l.ends_with(':')
        || starts_with_ascii_ci(l, "requires ")
        || starts_with_ascii_ci(l, "requirements")
        || starts_with_ascii_ci(l, "item class:")
        || starts_with_ascii_ci(l, "rarity:")
        || starts_with_ascii_ci(l, "quality:")
        || starts_with_ascii_ci(l, "critical hit chance:")
        || starts_with_ascii_ci(l, "weapon range:")
        || starts_with_ascii_ci(l, "reload time:")
        || starts_with_ascii_ci(l, "note:")
        || starts_with_ascii_ci(l, "place into ")
}

pub(super) fn is_downside_mod_line(m: &str) -> bool {
    let t = m.trim_start();
    if t.starts_with('-') {
        return true;
    }
    if m.contains("reduced ") || m.contains("less ") {
        let beneficial = m.contains("attribute requirement")
            || m.contains("mana cost")
            || m.contains("spirit reservation")
            || m.contains("damage taken")
            || m.contains("enemy")
            || m.contains("enemies")
            || m.contains("duration on you")
            || (m.contains("cooldown") && !m.contains("cooldown recovery"))
            || m.contains("delay");
        return !beneficial;
    }
    false
}

fn map_item_class_to_category(item_class: &str, base_name: &str) -> &'static str {
    let cls = item_class.trim();
    let base = base_name.trim();
    // Exact-match fast-path for standard PoE 2 Item Class headers (0 substring scans)
    match cls {
        "Body Armours" | "Body Armour" => return "armour.chest",
        "Helmets" | "Helmet" => return "armour.helmet",
        "Gloves" => return "armour.gloves",
        "Boots" => return "armour.boots",
        "Bucklers" | "Buckler" => return "armour.buckler",
        "Foci" | "Focus" => return "armour.focus",
        "Shields" | "Shield" => {
            return if contains_ascii_ci(base, "buckler") {
                "armour.buckler"
            } else {
                "armour.shield"
            };
        }
        "Quivers" | "Quiver" => return "armour.quiver",
        "Rings" | "Ring" => return "accessory.ring",
        "Amulets" | "Amulet" => return "accessory.amulet",
        "Belts" | "Belt" => return "accessory.belt",
        "Two Hand Maces" | "Two Hand Mace" => return "weapon.twomace",
        "One Hand Maces" | "One Hand Mace" | "Maces" => return "weapon.onemace",
        "Two Hand Swords" | "Two Hand Sword" => return "weapon.twosword",
        "One Hand Swords" | "One Hand Sword" | "Swords" => return "weapon.onesword",
        "Two Hand Axes" | "Two Hand Axe" => return "weapon.twoaxe",
        "One Hand Axes" | "One Hand Axe" | "Axes" => return "weapon.oneaxe",
        "Crossbows" | "Crossbow" => return "weapon.crossbow",
        "Bows" | "Bow" => return "weapon.bow",
        "Quarterstaves" | "Quarterstaff" | "Warstaves" | "Warstaff" => return "weapon.warstaff",
        "Flails" | "Flail" => return "weapon.flail",
        "Claws" | "Claw" => return "weapon.claw",
        "Wands" | "Wand" => return "weapon.wand",
        "Sceptres" | "Sceptre" => return "weapon.sceptre",
        "Staves" | "Staff" => return "weapon.staff",
        "Spears" | "Spear" => return "weapon.spear",
        "Daggers" | "Dagger" => return "weapon.dagger",
        "Talismans" | "Talisman" => return "weapon.talisman",
        "Jewels" | "Jewel" => return "jewel",
        _ => {}
    }

    let src = if !cls.is_empty() { cls } else { base };
    if contains_ascii_ci(src, "body armour") {
        "armour.chest"
    } else if contains_ascii_ci(src, "helmet") {
        "armour.helmet"
    } else if contains_ascii_ci(src, "glove") {
        "armour.gloves"
    } else if contains_ascii_ci(src, "boot") {
        "armour.boots"
    } else if contains_ascii_ci(src, "buckler") || contains_ascii_ci(base, "buckler") {
        "armour.buckler"
    } else if contains_ascii_ci(src, "foci")
        || contains_ascii_ci(src, "focus")
        || contains_ascii_ci(base, "focus")
    {
        "armour.focus"
    } else if contains_ascii_ci(src, "shield") {
        "armour.shield"
    } else if contains_ascii_ci(src, "quiver") {
        "armour.quiver"
    } else if contains_ascii_ci(src, "ringmail") {
        "armour.chest"
    } else if contains_ascii_ci(src, "two hand mace") {
        "weapon.twomace"
    } else if contains_ascii_ci(src, "one hand mace") || src.eq_ignore_ascii_case("maces") {
        "weapon.onemace"
    } else if contains_ascii_ci(src, "two hand sword") {
        "weapon.twosword"
    } else if contains_ascii_ci(src, "one hand sword") || src.eq_ignore_ascii_case("swords") {
        "weapon.onesword"
    } else if contains_ascii_ci(src, "two hand axe") {
        "weapon.twoaxe"
    } else if contains_ascii_ci(src, "one hand axe") || src.eq_ignore_ascii_case("axes") {
        "weapon.oneaxe"
    } else if contains_ascii_ci(src, "crossbow") {
        "weapon.crossbow"
    } else if contains_ascii_ci(src, "bow") {
        "weapon.bow"
    } else if contains_ascii_ci(src, "quartersta") || contains_ascii_ci(src, "warsta") {
        "weapon.warstaff"
    } else if contains_ascii_ci(src, "flail") {
        "weapon.flail"
    } else if contains_ascii_ci(src, "claw") {
        "weapon.claw"
    } else if contains_ascii_ci(src, "wand") {
        "weapon.wand"
    } else if contains_ascii_ci(src, "sceptre") {
        "weapon.sceptre"
    } else if contains_ascii_ci(src, "staves") || contains_ascii_ci(src, "staff") {
        "weapon.staff"
    } else if contains_ascii_ci(src, "spear") {
        "weapon.spear"
    } else if contains_ascii_ci(src, "dagger") {
        "weapon.dagger"
    } else if contains_ascii_ci(src, "talisman") {
        "weapon.talisman"
    } else if contains_ascii_ci(src, "ring") {
        "accessory.ring"
    } else if contains_ascii_ci(src, "amulet") {
        "accessory.amulet"
    } else if contains_ascii_ci(src, "belt") {
        "accessory.belt"
    } else if contains_ascii_ci(src, "jewel") {
        "jewel"
    } else {
        ""
    }
}
