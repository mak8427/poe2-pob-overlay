//! PoE 2 clipboard item parser -> canonical `ParsedDemandItem` affix strength map.

use super::ParsedDemandItem;
use poe2_core::text::{contains_ascii_ci, lowercase_into, starts_with_ascii_ci};
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(Default)]
struct RawAffixAccum {
    phys_avg: f64,
    ele_avg: f64,
    aps: f64,
    armour: f64,
    evasion: f64,
    prop_es: f64,
    mod_es: f64,
    prop_block: f64,
    mod_block: f64,
    prop_spirit: f64,
    mod_spirit: f64,
    life: f64,
    mana: f64,
    ele_res: f64,
    chaos_res: f64,
    ms: f64,
    atk_spd: f64,
    cast_spd: f64,
    crit: f64,
    crit_dmg: f64,
    spell_dmg: f64,
    extra_dmg: f64,
    flat_atk: f64,
    accuracy: f64,
    aoe: f64,
    proj_spd: f64,
    mana_reg: f64,
    life_reg: f64,
    leech: f64,
    str_v: f64,
    dex_v: f64,
    int_v: f64,
    attrs_v: f64,
    rarity_v: f64,
    light_rad: f64,
    thorns: f64,
    minion_dmg: f64,
    trap: f64,
    ailment: f64,
    cdr: f64,
    charm_slot: f64,
    stun_brk: f64,
    dur: f64,
    armour_ele: f64,
    melee_lvls: f64,
    spell_lvls: f64,
    proj_lvls: f64,
    minion_lvls: f64,
    all_lvls: f64,
}

fn parse_clipboard_header(raw: &str, item: &mut ParsedDemandItem) {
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
}

impl RawAffixAccum {
    fn parse_property_line(&mut self, l: &str, item: &mut ParsedDemandItem) -> bool {
        if l.eq_ignore_ascii_case("corrupted")
            || l.eq_ignore_ascii_case("twice corrupted")
            || l.eq_ignore_ascii_case("mirrored")
            || l.eq_ignore_ascii_case("sanctified")
        {
            item.corrupted = true;
            return true;
        }
        if let Some(rest) = l.strip_prefix("Item Level:") {
            if let Some(v) = first_number_opt(rest) {
                item.ilvl = v.round() as i64;
            }
            return true;
        }
        if let Some(rest) = l.strip_prefix("Sockets:") {
            let c = rest
                .split(|ch: char| ch.is_whitespace() || ch == '-')
                .filter(|t| matches!(*t, "S" | "A"))
                .count() as i64;
            item.sockets = item.sockets.max(c);
            return true;
        }
        if let Some(rest) = strip_prefix_ci(l, "Armour:") {
            self.armour = first_number_opt(rest).unwrap_or(self.armour);
            return true;
        }
        if let Some(rest) =
            strip_prefix_ci(l, "Evasion Rating:").or_else(|| strip_prefix_ci(l, "Evasion:"))
        {
            self.evasion = first_number_opt(rest).unwrap_or(self.evasion);
            return true;
        }
        if let Some(rest) = strip_prefix_ci(l, "Energy Shield:") {
            self.prop_es = first_number_opt(rest).unwrap_or(self.prop_es);
            return true;
        }
        if let Some(rest) =
            strip_prefix_ci(l, "Block chance:").or_else(|| strip_prefix_ci(l, "Chance to Block:"))
        {
            self.prop_block = first_number_opt(rest).unwrap_or(self.prop_block);
            return true;
        }
        if let Some(rest) = l.strip_prefix("Spirit:") {
            self.prop_spirit = first_number_opt(rest).unwrap_or(self.prop_spirit);
            return true;
        }
        if let Some(rest) = l.strip_prefix("Physical Damage:") {
            self.phys_avg += parse_damage_ranges_avg(rest);
            return true;
        }
        if let Some(rest) = l
            .strip_prefix("Elemental Damage:")
            .or_else(|| l.strip_prefix("Fire Damage:"))
            .or_else(|| l.strip_prefix("Cold Damage:"))
            .or_else(|| l.strip_prefix("Lightning Damage:"))
        {
            self.ele_avg += parse_damage_ranges_avg(rest);
            return true;
        }
        if let Some(rest) = l.strip_prefix("Attacks per Second:") {
            self.aps = first_number_opt(rest).unwrap_or(self.aps);
            return true;
        }
        false
    }

    fn accumulate_defense_and_level_mod(&mut self, m: &str, val: f64) -> bool {
        // Separate minion / ally lines from player stats!
        if m.contains("minion") || m.contains("companion") || m.contains("allies in your presence")
        {
            if m.contains("level of all minion") {
                self.minion_lvls += val;
            } else if m.contains("damage")
                || m.contains("attack speed")
                || m.contains("cast speed")
                || m.contains("critical")
                || m.contains("adds ")
            {
                self.minion_dmg += val.max(15.0);
            }
            return true;
        }

        // Skill levels
        if m.contains("level of all") {
            if m.contains("melee") {
                self.melee_lvls += val;
            } else if m.contains("spell")
                || m.contains("lightning skill")
                || m.contains("cold skill")
                || m.contains("fire skill")
                || m.contains("chaos skill")
                || m.contains("physical spell")
            {
                self.spell_lvls += val;
            } else if m.contains("projectile") {
                self.proj_lvls += val;
            } else if m.contains("minion") {
                self.minion_lvls += val;
            } else {
                self.all_lvls += val;
            }
            return true;
        }

        // Armour applies to Elemental Damage (PoE 2 chase mod!)
        if m.contains("armour") && m.contains("elemental") && !m.contains("break") {
            self.armour_ele += val.max(20.0);
            return true;
        }
        if m.contains("armour break") || m.contains("stun buildup") || m.contains("heavy stun") {
            self.stun_brk += val.max(15.0);
            return true;
        }
        if m.contains("movement speed") {
            self.ms += val;
        } else if m.contains("spirit") && !m.contains("reservation") {
            self.mod_spirit += val;
        } else if m.contains("charm slot") {
            self.charm_slot += val.max(1.0);
        } else if m.contains("maximum life") {
            self.life += if m.contains('%') { val * 15.0 } else { val };
        } else if m.contains("maximum energy shield") || m.contains("increased energy shield") {
            self.mod_es += if m.contains('%') { val * 4.0 } else { val };
        } else if m.contains("maximum mana") {
            self.mana += if m.contains('%') { val * 15.0 } else { val };
        } else if m.contains("all elemental resistances") {
            if !m.contains("penetrates") && !m.contains("enemies") {
                self.ele_res += val * 3.0;
            }
        } else if (m.contains("resistance") || m.contains("resistances"))
            && !m.contains("penetrates")
            && !m.contains("enemies")
        {
            if m.contains("fire") {
                self.ele_res += val;
            }
            if m.contains("cold") {
                self.ele_res += val;
            }
            if m.contains("lightning") {
                self.ele_res += val;
            }
            if m.contains("chaos") {
                self.chaos_res += val;
            }
        } else if m.contains("block chance") && !m.contains("recovery") {
            self.mod_block += val;
        } else {
            return false;
        }
        true
    }

    fn accumulate_offense_and_attr_mod(&mut self, l: &str, m: &str, val: f64, category: &str) {
        if m.contains("trap") || m.contains("mine") {
            self.trap += val.max(12.0);
        } else if m.contains("attack speed") {
            self.atk_spd += val;
        } else if m.contains("cast speed") {
            self.cast_spd += val;
        } else if m.contains("critical damage bonus") || m.contains("critical strike multiplier") {
            self.crit_dmg += val;
        } else if m.contains("critical hit chance") || m.contains("critical strike chance") {
            self.crit += val;
        } else if m.contains("gain ") && m.contains("as extra ") {
            self.extra_dmg += val;
        } else if m.contains("adds ") && m.contains("damage") {
            let avg = parse_damage_ranges_avg(l);
            if m.contains("spell") {
                self.spell_dmg += avg;
            } else if !category.starts_with("weapon.") {
                self.flat_atk += avg.max(val);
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
                self.flat_atk += val * 0.7;
            } else {
                self.spell_dmg += val;
            }
        } else if m.contains("accuracy") {
            self.accuracy += val;
        } else if m.contains("area of effect") {
            self.aoe += val;
        } else if m.contains("projectile speed")
            || m.contains("additional projectile")
            || m.contains("chain")
            || m.contains("fork")
        {
            self.proj_spd += val.max(20.0);
        } else if m.contains("mana regeneration") {
            self.mana_reg += val;
        } else if m.contains("regenerate") && m.contains("life") {
            self.life_reg += val;
        } else if m.contains("leech") {
            self.leech += val.max(5.0);
        } else if m.contains("all attributes") {
            self.attrs_v += val;
        } else if (m.contains("strength") || m.contains("dexterity") || m.contains("intelligence"))
            && !m.contains("requirement")
            && !m.contains("per ")
            && !m.contains("damage")
        {
            if m.contains("strength") {
                self.str_v += val;
            }
            if m.contains("dexterity") {
                self.dex_v += val;
            }
            if m.contains("intelligence") {
                self.int_v += val;
            }
        } else if m.contains("rarity of items") {
            self.rarity_v += val;
        } else if m.contains("light radius") {
            self.light_rad += val;
        } else if m.contains("thorns") {
            self.thorns += val.max(15.0);
        } else if m.contains("poison")
            || m.contains("bleed")
            || m.contains("ignite")
            || m.contains("ailment")
            || m.contains("damage over time")
        {
            if !m.contains("duration on you") && !m.contains("threshold") {
                self.ailment += val.max(15.0);
            }
        } else if m.contains("cooldown recovery") {
            self.cdr += val;
        } else if m.contains("skill effect duration") {
            self.dur += val;
        }
    }

    fn normalize_into_affixes(&self, item: &mut ParsedDemandItem) {
        let eff_aps = if self.aps > 0.0 { self.aps } else { 1.0 };
        let pdps = self.phys_avg * eff_aps;
        let edps = self.ele_avg * eff_aps;
        let es = if self.prop_es > 0.0 {
            self.prop_es
        } else {
            self.mod_es
        };
        let spirit = if self.prop_spirit > 0.0 {
            self.prop_spirit
        } else {
            self.mod_spirit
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

        let cat = item.category.as_str();
        let is_jewel = cat == "jewel";
        let is_2h = matches!(
            cat,
            "weapon.twosword"
                | "weapon.twomace"
                | "weapon.twoaxe"
                | "weapon.bow"
                | "weapon.crossbow"
                | "weapon.warstaff"
                | "weapon.talisman"
        );
        let dps_scale = if is_2h { 480.0 } else { 280.0 };
        let def_scale = if cat == "armour.chest" {
            1100.0
        } else if cat == "armour.shield" {
            700.0
        } else {
            350.0
        };
        let es_scale = if cat == "armour.chest" {
            520.0
        } else if cat == "armour.focus" || cat == "armour.helmet" {
            260.0
        } else if is_jewel {
            15.0
        } else {
            160.0
        };
        let eff_block = if self.prop_block > 0.0 {
            (self.prop_block - 15.0).max(0.0)
        } else {
            self.mod_block
        };
        let spi_scale = if cat == "weapon.sceptre" { 140.0 } else { 42.0 };
        let lvl_scale = if cat.starts_with("weapon.") { 4.0 } else { 2.0 };

        for (k, v, scale) in [
            ("pdps", pdps, dps_scale),
            ("edps", edps, dps_scale),
            ("armour", self.armour, def_scale),
            ("evasion", self.evasion, def_scale),
            ("es", es, es_scale),
            ("block", eff_block, 20.0),
            ("spirit", spirit, spi_scale),
            ("life", self.life, if is_jewel { 20.0 } else { 100.0 }),
            ("mana", self.mana, 120.0),
            ("ele_res", self.ele_res, if is_jewel { 25.0 } else { 85.0 }),
            ("chaos_res", self.chaos_res, 28.0),
            ("ms", self.ms, 30.0),
            ("melee_lvls", self.melee_lvls, lvl_scale),
            ("spell_lvls", self.spell_lvls, lvl_scale),
            ("proj_lvls", self.proj_lvls, lvl_scale),
            ("minion_lvls", self.minion_lvls, lvl_scale),
            ("all_lvls", self.all_lvls, lvl_scale),
            ("atk_spd", self.atk_spd, if is_jewel { 6.0 } else { 14.0 }),
            ("cast_spd", self.cast_spd, if is_jewel { 6.0 } else { 18.0 }),
            ("crit", self.crit, if is_jewel { 15.0 } else { 30.0 }),
            (
                "crit_dmg",
                self.crit_dmg,
                if is_jewel { 15.0 } else { 30.0 },
            ),
            (
                "spell_dmg",
                self.spell_dmg,
                if is_jewel { 15.0 } else { 65.0 },
            ),
            ("extra_dmg", self.extra_dmg, 20.0),
            ("flat_atk", self.flat_atk, 28.0),
            ("accuracy", self.accuracy, 250.0),
            ("aoe", self.aoe, 15.0),
            ("proj_spd", self.proj_spd, 25.0),
            ("mana_reg", self.mana_reg, 45.0),
            ("life_reg", self.life_reg, 25.0),
            ("leech", self.leech, 6.0),
            ("str", self.str_v, 35.0),
            ("dex", self.dex_v, 35.0),
            ("int", self.int_v, 35.0),
            ("attrs", self.attrs_v, 22.0),
            ("rarity", self.rarity_v, 25.0),
            ("light_rad", self.light_rad, 15.0),
            ("thorns", self.thorns, 60.0),
            ("minion_dmg", self.minion_dmg, 25.0),
            ("trap", self.trap, 18.0),
            ("ailment", self.ailment, 20.0),
            ("cdr", self.cdr, 15.0),
            ("charm_slot", self.charm_slot, 1.0),
            ("stun_brk", self.stun_brk, 25.0),
            ("dur", self.dur, 18.0),
            ("armour_ele", self.armour_ele, 30.0),
        ] {
            put(k, v, scale);
        }
        if item.sockets >= 2 {
            item.affixes
                .insert("sockets".to_string(), (item.sockets as f64 / 2.0).min(1.5));
        }
    }
}

impl ParsedDemandItem {
    /// Parses raw PoE 2 clipboard text into a `ParsedDemandItem` using the same category mapping,
    /// property parsing, and downside filtering conventions as `src/pob/item_parse.rs`,
    /// `src/affix.rs`, and `src/price/estimator.rs`.
    pub fn from_clipboard(raw: &str) -> Self {
        let mut item = Self {
            affixes: HashMap::with_capacity(12),
            ..Self::default()
        };

        parse_clipboard_header(raw, &mut item);

        let mut acc = RawAffixAccum::default();
        let mut low_buf = String::with_capacity(96);

        for raw_line in raw.lines() {
            let l = raw_line.trim();
            if l.is_empty() || l.starts_with("--------") || l.starts_with('{') {
                continue;
            }
            if acc.parse_property_line(l, &mut item)
                || is_non_mod_line(l)
                || l == item.item_name
                || l == item.base_name
            {
                continue;
            }

            lowercase_into(l, &mut low_buf);
            let m = low_buf.as_str();
            if is_downside_mod_line(m) {
                continue;
            }
            let val = first_number_opt(l).unwrap_or(0.0);
            if !acc.accumulate_defense_and_level_mod(m, val) {
                acc.accumulate_offense_and_attr_mod(l, m, val, &item.category);
            }
        }

        acc.normalize_into_affixes(&mut item);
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
