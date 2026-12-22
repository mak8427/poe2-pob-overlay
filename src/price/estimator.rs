use crate::affix::{is_downside_mod, is_property_line};
use crate::pob::parse_item_header;
use crate::types::{ComparableListing, PriceBucket};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Live exchange rates normalized into Exalted Orbs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrencyRates {
    pub divine_ex: f64,
    pub chaos_ex: f64,
}

impl Default for CurrencyRates {
    fn default() -> Self {
        Self {
            divine_ex: 100.0,
            chaos_ex: 3.0,
        }
    }
}

/// Formats a price in Exalted Orbs into a compact, player-friendly PoE 2 label (`45 Ex`, `1.5 Div`).
pub fn format_price_ex(ex: f64, div_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 {
        return "0 Ex".to_string();
    }
    if div_rate.is_finite() && div_rate > 1.0 && ex >= div_rate * 0.95 {
        let div = ex / div_rate;
        if div >= 100.0 {
            format!("{div:.0} Div")
        } else if div >= 10.0 {
            let s = format!("{div:.1}");
            format!("{} Div", trim_trailing_zero(&s))
        } else {
            let s = format!("{div:.2}");
            format!("{} Div", trim_trailing_zero(&s))
        }
    } else if ex >= 10.0 {
        format!("{ex:.0} Ex")
    } else if ex >= 1.0 {
        let s = format!("{ex:.1}");
        format!("{} Ex", trim_trailing_zero(&s))
    } else {
        format!("{ex:.2} Ex")
    }
}

fn trim_trailing_zero(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

/// Maps a PoE 2 `Item Class:` string to the official GGG Trade2 category slug.
pub fn map_item_class_to_category(item_class: &str) -> &'static str {
    let low = item_class.trim().to_lowercase();
    if low.is_empty() {
        return "";
    }
    if low.contains("body armour") {
        return "armour.chest";
    }
    if low.contains("helmet") {
        return "armour.helmet";
    }
    if low.contains("glove") {
        return "armour.gloves";
    }
    if low.contains("boot") {
        return "armour.boots";
    }
    if low.contains("buckler") {
        return "armour.buckler";
    }
    if low.contains("shield") {
        return "armour.shield";
    }
    if low.contains("foci") || low.contains("focus") {
        return "armour.focus";
    }
    if low.contains("quiver") {
        return "armour.quiver";
    }
    if low.contains("ring") {
        return "accessory.ring";
    }
    if low.contains("amulet") {
        return "accessory.amulet";
    }
    if low.contains("belt") {
        return "accessory.belt";
    }
    if low.contains("two hand mace") {
        return "weapon.twomace";
    }
    if low.contains("one hand mace") || low == "maces" || low == "mace" {
        return "weapon.onemace";
    }
    if low.contains("two hand axe") {
        return "weapon.twoaxe";
    }
    if low.contains("one hand axe") || low == "axes" || low == "axe" {
        return "weapon.oneaxe";
    }
    if low.contains("two hand sword") {
        return "weapon.twosword";
    }
    if low.contains("one hand sword") || low == "swords" || low == "sword" {
        return "weapon.onesword";
    }
    if low.contains("crossbow") {
        return "weapon.crossbow";
    }
    if low.contains("bow") {
        return "weapon.bow";
    }
    if low.contains("quartersta") || low.contains("warsta") {
        return "weapon.warstaff";
    }
    if low.contains("wand") {
        return "weapon.wand";
    }
    if low.contains("sceptre") {
        return "weapon.sceptre";
    }
    if low.contains("staves") || low.contains("staff") {
        return "weapon.staff";
    }
    if low.contains("spear") {
        return "weapon.spear";
    }
    if low.contains("flail") {
        return "weapon.flail";
    }
    if low.contains("dagger") {
        return "weapon.dagger";
    }
    if low.contains("claw") {
        return "weapon.claw";
    }
    if low.contains("talisman") {
        return "weapon.talisman";
    }
    if low.contains("jewel") {
        return "jewel";
    }
    if low.contains("waystone") {
        return "map.waystone";
    }
    if low.contains("tablet") {
        return "map.tablet";
    }
    if low.contains("flask") || low.contains("charm") {
        return "flask";
    }
    if low.contains("gem") {
        return "gem";
    }
    if low.contains("currency") {
        return "currency";
    }
    ""
}

/// Normalized feature vector extracted from either clipboard item text or a GGG Trade2 JSON item.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemFeatures {
    pub category: String,
    pub base_type: String,
    pub ilvl: i64,
    pub corrupted: bool,
    pub sockets: i64,
    pub pdps: f64,
    pub edps: f64,
    pub armour: f64,
    pub evasion: f64,
    pub es: f64,
    pub block: f64,
    pub spirit: f64,
    pub life: f64,
    pub mana: f64,
    pub total_ele_res: f64,
    pub chaos_res: f64,
    pub move_speed: f64,
    pub plus_skills: f64,
    pub attack_cast_speed: f64,
    pub crit: f64,
    pub total_attrs: f64,
    pub rarity_pct: f64,
    pub open_affixes: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemArchetype {
    Boots,
    BodyArmour,
    Helmet,
    Gloves,
    ShieldOrFocus,
    Quiver,
    MartialWeapon,
    CasterWeapon,
    Amulet,
    Ring,
    Belt,
    Jewel,
    Generic,
}

impl ItemFeatures {
    /// Extracts normalized features from raw PoE 2 clipboard item text.
    pub fn from_clipboard(raw: &str) -> Self {
        let hdr = parse_item_header(raw);
        let category = map_item_class_to_category(&hdr.item_class).to_string();
        let base_type = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };

        let mut feat = Self {
            category,
            base_type,
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;
        let mut explicit_mod_count = 0usize;
        let mut adv_block_count = 0usize;
        let mut in_flavor_or_note = false;

        let sections: Vec<Vec<&str>> = raw
            .split("--------")
            .map(|sec| {
                sec.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .collect();

        for (sec_idx, sec) in sections.iter().enumerate() {
            // Skip header block (section 0)
            if sec_idx == 0 {
                continue;
            }
            // Skip pure unique flavor-text block (lines enclosed in quotes or long prose with no digits)
            if hdr.rarity.eq_ignore_ascii_case("unique")
                && sec.iter().all(|l| {
                    !l.chars().any(|c| c.is_ascii_digit())
                        && !l.eq_ignore_ascii_case("corrupted")
                        && !l.eq_ignore_ascii_case("twice corrupted")
                })
            {
                continue;
            }

            for &line in sec {
                if line.starts_with('{') && line.ends_with('}') {
                    let low = line.to_lowercase();
                    if low.contains("prefix modifier") || low.contains("suffix modifier") {
                        adv_block_count += 1;
                    }
                    continue;
                }
                if line.starts_with('(') && line.ends_with(')') {
                    // Reminder text
                    continue;
                }
                if line.eq_ignore_ascii_case("corrupted")
                    || line.eq_ignore_ascii_case("twice corrupted")
                {
                    feat.corrupted = true;
                    continue;
                }
                if line.starts_with("Note:") {
                    in_flavor_or_note = true;
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Item Level:") {
                    if let Some(v) = parse_leading_number(rest) {
                        feat.ilvl = v.round() as i64;
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Sockets:") {
                    let s_count = rest.chars().filter(|&c| c == 'S').count() as i64;
                    let tok_count = rest.split_whitespace().count() as i64;
                    feat.sockets = feat
                        .sockets
                        .max(if s_count > 0 { s_count } else { tok_count });
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Armour:") {
                    if let Some(v) = parse_leading_number(rest) {
                        feat.armour = v;
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Evasion Rating:") {
                    if let Some(v) = parse_leading_number(rest) {
                        feat.evasion = v;
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Energy Shield:") {
                    if let Some(v) = parse_leading_number(rest) {
                        feat.es = v;
                    }
                    continue;
                }
                if let Some(rest) = line
                    .strip_prefix("Block chance:")
                    .or_else(|| line.strip_prefix("Chance to Block:"))
                {
                    if let Some(v) = parse_leading_number(rest) {
                        feat.block = v;
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Spirit:") {
                    if let Some(v) = parse_leading_number(rest) {
                        prop_spirit = v;
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Physical Damage:") {
                    phys_avg += parse_damage_ranges_avg(rest);
                    continue;
                }
                if let Some(rest) = line
                    .strip_prefix("Elemental Damage:")
                    .or_else(|| line.strip_prefix("Fire Damage:"))
                    .or_else(|| line.strip_prefix("Cold Damage:"))
                    .or_else(|| line.strip_prefix("Lightning Damage:"))
                {
                    ele_avg += parse_damage_ranges_avg(rest);
                    continue;
                }
                if let Some(rest) = line.strip_prefix("Attacks per Second:") {
                    if let Some(v) = parse_leading_number(rest) {
                        aps = v;
                    }
                    continue;
                }

                if in_flavor_or_note || is_property_line(line) || line == hdr.name || line == hdr.base
                {
                    continue;
                }

                let is_non_explicit = line.ends_with("(implicit)")
                    || line.ends_with("(rune)")
                    || line.ends_with("(enchant)");
                if !is_non_explicit {
                    explicit_mod_count += 1;
                }
                accumulate_mod_line(&mut feat, line, &mut mod_spirit);
            }
        }

        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }
        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let affix_cap = affix_cap_for(&hdr.rarity, &feat.category);
        if affix_cap > 0 {
            let used = if adv_block_count > 0 {
                adv_block_count
            } else {
                explicit_mod_count
            };
            feat.open_affixes = affix_cap.saturating_sub(used) as f64;
        }

        feat.clamp_non_negative();
        feat
    }

    /// Extracts normalized features from a GGG Trade2 JSON `item` object using the same stat rules.
    pub fn from_trade_json(item: &Value, fallback_category: &str) -> Self {
        let base_type = item
            .get("baseType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| item.get("typeLine").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();

        let ilvl = item.get("ilvl").and_then(Value::as_i64).unwrap_or(0);
        let corrupted = item
            .get("corrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sockets = item
            .get("sockets")
            .and_then(Value::as_array)
            .map_or(0, |a| a.len() as i64);

        let category = extract_trade_json_category(item, fallback_category);

        let mut feat = Self {
            category,
            base_type,
            ilvl,
            corrupted,
            sockets,
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;

        if let Some(props) = item.get("properties").and_then(Value::as_array) {
            for prop in props {
                let name = prop
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let values = prop.get("values").and_then(Value::as_array);
                let first_val = values
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_array)
                    .and_then(|pair| pair.first())
                    .and_then(Value::as_str)
                    .unwrap_or("");

                match name {
                    "Armour" => {
                        if let Some(v) = parse_leading_number(first_val) {
                            feat.armour = v;
                        }
                    }
                    "Evasion Rating" => {
                        if let Some(v) = parse_leading_number(first_val) {
                            feat.evasion = v;
                        }
                    }
                    "Energy Shield" => {
                        if let Some(v) = parse_leading_number(first_val) {
                            feat.es = v;
                        }
                    }
                    "Block chance" | "Chance to Block" => {
                        if let Some(v) = parse_leading_number(first_val) {
                            feat.block = v;
                        }
                    }
                    "Spirit" => {
                        if let Some(v) = parse_leading_number(first_val) {
                            prop_spirit = v;
                        }
                    }
                    "Physical Damage" => {
                        if let Some(arr) = values {
                            for pair in arr {
                                if let Some(s) = pair
                                    .as_array()
                                    .and_then(|p| p.first())
                                    .and_then(Value::as_str)
                                {
                                    phys_avg += parse_damage_ranges_avg(s);
                                }
                            }
                        }
                    }
                    "Elemental Damage" | "Fire Damage" | "Cold Damage" | "Lightning Damage" => {
                        if let Some(arr) = values {
                            for pair in arr {
                                if let Some(s) = pair
                                    .as_array()
                                    .and_then(|p| p.first())
                                    .and_then(Value::as_str)
                                {
                                    ele_avg += parse_damage_ranges_avg(s);
                                }
                            }
                        }
                    }
                    "Attacks per Second" => {
                        if let Some(v) = parse_leading_number(first_val) {
                            aps = v;
                        }
                    }
                    _ => {}
                }
            }
        }

        // Prefer GGG's precomputed `extended` stats when available and positive.
        if let Some(ext) = item.get("extended") {
            if let Some(v) = ext.get("pdps").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.pdps = v;
            }
            if let Some(v) = ext.get("edps").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.edps = v;
            }
            if let Some(v) = ext.get("ar").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.armour = v;
            }
            if let Some(v) = ext.get("ev").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.evasion = v;
            }
            if let Some(v) = ext.get("es").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.es = v;
            }
        }

        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if feat.pdps <= 0.0 && phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if feat.edps <= 0.0 && ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }

        let mut explicit_count = 0usize;
        for key in [
            "implicitMods",
            "enchantMods",
            "runeMods",
            "fracturedMods",
            "explicitMods",
            "craftedMods",
            "desecratedMods",
        ] {
            if let Some(arr) = item.get(key).and_then(Value::as_array) {
                if matches!(
                    key,
                    "explicitMods" | "fracturedMods" | "craftedMods" | "desecratedMods"
                ) {
                    explicit_count += arr.len();
                }
                for m in arr {
                    if let Some(line) = m.as_str() {
                        accumulate_mod_line(&mut feat, line, &mut mod_spirit);
                    }
                }
            }
        }

        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let rarity_label = match item.get("frameType").and_then(Value::as_u64) {
            Some(1) => "Magic",
            Some(2) => "Rare",
            Some(3) => "Unique",
            _ => item.get("rarity").and_then(Value::as_str).unwrap_or(""),
        };
        let affix_cap = affix_cap_for(rarity_label, &feat.category);
        if affix_cap > 0 {
            feat.open_affixes = affix_cap.saturating_sub(explicit_count) as f64;
        }

        feat.clamp_non_negative();
        feat
    }

    fn clamp_non_negative(&mut self) {
        self.pdps = self.pdps.max(0.0);
        self.edps = self.edps.max(0.0);
        self.armour = self.armour.max(0.0);
        self.evasion = self.evasion.max(0.0);
        self.es = self.es.max(0.0);
        self.block = self.block.max(0.0);
        self.spirit = self.spirit.max(0.0);
        self.life = self.life.max(0.0);
        self.mana = self.mana.max(0.0);
        self.total_ele_res = self.total_ele_res.max(0.0);
        self.chaos_res = self.chaos_res.max(0.0);
        self.move_speed = self.move_speed.max(0.0);
        self.plus_skills = self.plus_skills.max(0.0);
        self.attack_cast_speed = self.attack_cast_speed.max(0.0);
        self.crit = self.crit.max(0.0);
        self.total_attrs = self.total_attrs.max(0.0);
        self.rarity_pct = self.rarity_pct.max(0.0);
        self.open_affixes = self.open_affixes.max(0.0);
    }

    fn archetype(&self) -> ItemArchetype {
        let cat = self.category.to_lowercase();
        if cat == "armour.boots" || cat.contains("boot") {
            ItemArchetype::Boots
        } else if cat == "armour.chest" || cat.contains("chest") || cat.contains("body") {
            ItemArchetype::BodyArmour
        } else if cat == "armour.helmet" || cat.contains("helmet") {
            ItemArchetype::Helmet
        } else if cat == "armour.gloves" || cat.contains("glove") {
            ItemArchetype::Gloves
        } else if cat == "armour.shield"
            || cat == "armour.buckler"
            || cat == "armour.focus"
            || cat.contains("shield")
            || cat.contains("buckler")
            || cat.contains("focus")
        {
            ItemArchetype::ShieldOrFocus
        } else if cat == "armour.quiver" || cat.contains("quiver") {
            ItemArchetype::Quiver
        } else if cat == "weapon.wand"
            || cat == "weapon.staff"
            || cat == "weapon.sceptre"
            || cat.contains("wand")
            || cat.contains("sceptre")
            || (cat.contains("staff") && !cat.contains("warstaff") && !cat.contains("quarter"))
        {
            ItemArchetype::CasterWeapon
        } else if cat.starts_with("weapon") {
            ItemArchetype::MartialWeapon
        } else if cat == "accessory.amulet" || cat.contains("amulet") {
            ItemArchetype::Amulet
        } else if cat == "accessory.ring" || cat.contains("ring") {
            ItemArchetype::Ring
        } else if cat == "accessory.belt" || cat.contains("belt") {
            ItemArchetype::Belt
        } else if cat.starts_with("jewel") {
            ItemArchetype::Jewel
        } else {
            ItemArchetype::Generic
        }
    }

    /// Returns `(value_self, value_other, scale, weight)` entries strictly for features relevant
    /// to this item's category archetype. Irrelevant stats (e.g. pDPS on boots, Armour on rings)
    /// are completely excluded.
    fn relevant_profile(&self, other: Option<&Self>) -> Vec<(f64, f64, f64, f64)> {
        let pick = |f: fn(&Self) -> f64, scale: f64, weight: f64| {
            let a = f(self);
            let b = other.map_or(0.0, f);
            (a, b, scale, weight)
        };
        let sockets = |s: &Self| s.sockets.max(0) as f64;
        let ilvl_bonus = |s: &Self| (s.ilvl.saturating_sub(65)).max(0) as f64;

        match self.archetype() {
            ItemArchetype::Boots => vec![
                pick(|s| s.move_speed, 35.0, 3.0),
                pick(|s| s.life, 120.0, 2.0),
                pick(|s| s.total_ele_res, 90.0, 2.0),
                pick(|s| s.chaos_res, 30.0, 1.4),
                pick(|s| s.es, 200.0, 1.2),
                pick(|s| s.armour, 400.0, 0.8),
                pick(|s| s.evasion, 400.0, 0.8),
                pick(|s| s.mana, 120.0, 0.5),
                pick(|s| s.total_attrs, 50.0, 0.6),
                pick(|s| s.rarity_pct, 25.0, 0.8),
                pick(|s| s.open_affixes, 2.0, 0.35),
                pick(ilvl_bonus, 20.0, 0.2),
            ],
            ItemArchetype::BodyArmour => vec![
                pick(|s| s.es, 650.0, 2.2),
                pick(|s| s.armour, 1400.0, 1.5),
                pick(|s| s.evasion, 1400.0, 1.5),
                pick(|s| s.spirit, 60.0, 2.0),
                pick(|s| s.life, 160.0, 2.2),
                pick(|s| s.total_ele_res, 100.0, 2.0),
                pick(|s| s.chaos_res, 35.0, 1.4),
                pick(|s| s.total_attrs, 60.0, 0.7),
                pick(sockets, 2.0, 0.5),
                pick(|s| s.open_affixes, 2.0, 0.35),
                pick(ilvl_bonus, 20.0, 0.2),
            ],
            ItemArchetype::Helmet => vec![
                pick(|s| s.plus_skills, 2.0, 2.5),
                pick(|s| s.es, 350.0, 2.0),
                pick(|s| s.life, 140.0, 2.0),
                pick(|s| s.total_ele_res, 90.0, 1.8),
                pick(|s| s.chaos_res, 30.0, 1.3),
                pick(|s| s.rarity_pct, 30.0, 1.5),
                pick(|s| s.armour, 500.0, 1.0),
                pick(|s| s.evasion, 500.0, 1.0),
                pick(|s| s.crit, 30.0, 1.0),
                pick(|s| s.mana, 140.0, 0.7),
                pick(|s| s.total_attrs, 50.0, 0.6),
                pick(|s| s.open_affixes, 2.0, 0.35),
            ],
            ItemArchetype::Gloves => vec![
                pick(|s| s.plus_skills, 2.0, 2.8),
                pick(|s| s.attack_cast_speed, 16.0, 1.8),
                pick(|s| s.life, 120.0, 1.8),
                pick(|s| s.total_ele_res, 90.0, 1.7),
                pick(|s| s.chaos_res, 30.0, 1.2),
                pick(|s| s.es, 220.0, 1.3),
                pick(|s| s.armour, 400.0, 0.8),
                pick(|s| s.evasion, 400.0, 0.8),
                pick(|s| s.crit, 30.0, 0.9),
                pick(|s| s.rarity_pct, 25.0, 0.9),
                pick(|s| s.total_attrs, 50.0, 0.6),
                pick(|s| s.open_affixes, 2.0, 0.35),
            ],
            ItemArchetype::ShieldOrFocus => vec![
                pick(|s| s.plus_skills, 2.0, 2.6),
                pick(|s| s.es, 350.0, 2.0),
                pick(|s| s.block, 35.0, 1.8),
                pick(|s| s.armour, 700.0, 1.4),
                pick(|s| s.evasion, 600.0, 1.2),
                pick(|s| s.life, 140.0, 1.8),
                pick(|s| s.total_ele_res, 90.0, 1.8),
                pick(|s| s.chaos_res, 30.0, 1.2),
                pick(|s| s.attack_cast_speed, 20.0, 1.2),
                pick(|s| s.crit, 40.0, 1.0),
                pick(|s| s.spirit, 40.0, 1.0),
                pick(|s| s.open_affixes, 2.0, 0.35),
            ],
            ItemArchetype::Quiver => vec![
                pick(|s| s.plus_skills, 2.0, 3.0),
                pick(|s| s.attack_cast_speed, 16.0, 1.8),
                pick(|s| s.crit, 40.0, 1.6),
                pick(|s| s.pdps, 40.0, 1.2),
                pick(|s| s.edps, 60.0, 1.2),
                pick(|s| s.life, 100.0, 1.2),
                pick(|s| s.total_attrs, 50.0, 0.8),
                pick(|s| s.open_affixes, 2.0, 0.35),
            ],
            ItemArchetype::MartialWeapon => vec![
                pick(|s| s.pdps, 450.0, 3.2),
                pick(|s| s.edps, 450.0, 2.8),
                pick(|s| s.plus_skills, 4.0, 2.5),
                pick(|s| s.crit, 40.0, 1.5),
                pick(|s| s.attack_cast_speed, 25.0, 1.2),
                pick(sockets, 2.0, 0.6),
                pick(|s| s.total_attrs, 50.0, 0.5),
                pick(|s| s.open_affixes, 2.0, 0.3),
                pick(ilvl_bonus, 20.0, 0.25),
            ],
            ItemArchetype::CasterWeapon => vec![
                pick(|s| s.plus_skills, 4.0, 3.5),
                pick(|s| s.spirit, 140.0, 2.4),
                pick(|s| s.attack_cast_speed, 25.0, 1.8),
                pick(|s| s.crit, 60.0, 1.5),
                pick(|s| s.mana, 150.0, 1.0),
                pick(|s| s.total_attrs, 50.0, 0.7),
                pick(|s| s.open_affixes, 2.0, 0.3),
                pick(ilvl_bonus, 20.0, 0.25),
            ],
            ItemArchetype::Amulet => vec![
                pick(|s| s.plus_skills, 3.0, 3.5),
                pick(|s| s.spirit, 50.0, 2.6),
                pick(|s| s.life, 130.0, 1.8),
                pick(|s| s.total_ele_res, 90.0, 1.6),
                pick(|s| s.total_attrs, 70.0, 1.5),
                pick(|s| s.rarity_pct, 35.0, 1.4),
                pick(|s| s.chaos_res, 30.0, 1.3),
                pick(|s| s.es, 60.0, 1.2),
                pick(|s| s.crit, 35.0, 1.0),
                pick(|s| s.mana, 140.0, 0.8),
                pick(|s| s.open_affixes, 2.0, 0.35),
            ],
            ItemArchetype::Ring => vec![
                pick(|s| s.total_ele_res, 100.0, 2.2),
                pick(|s| s.life, 120.0, 2.0),
                pick(|s| s.rarity_pct, 35.0, 1.8),
                pick(|s| s.chaos_res, 30.0, 1.6),
                pick(|s| s.total_attrs, 65.0, 1.5),
                pick(|s| s.attack_cast_speed, 12.0, 1.2),
                pick(|s| s.mana, 130.0, 1.0),
                pick(|s| s.pdps, 30.0, 0.8),
                pick(|s| s.edps, 40.0, 0.8),
                pick(|s| s.open_affixes, 2.0, 0.3),
            ],
            ItemArchetype::Belt => vec![
                pick(|s| s.life, 140.0, 2.2),
                pick(|s| s.total_ele_res, 90.0, 2.0),
                pick(|s| s.chaos_res, 30.0, 1.5),
                pick(|s| s.total_attrs, 50.0, 1.2),
                pick(|s| s.mana, 120.0, 0.8),
                pick(|s| s.rarity_pct, 25.0, 0.8),
                pick(|s| s.armour, 250.0, 0.6),
                pick(|s| s.open_affixes, 2.0, 0.3),
            ],
            ItemArchetype::Jewel => vec![
                pick(|s| s.crit, 30.0, 1.8),
                pick(|s| s.attack_cast_speed, 8.0, 1.8),
                pick(|s| s.es, 20.0, 1.6),
                pick(|s| s.move_speed, 5.0, 1.5),
                pick(|s| s.life, 20.0, 1.4),
                pick(|s| s.total_ele_res, 30.0, 1.2),
                pick(|s| s.chaos_res, 15.0, 1.2),
                pick(|s| s.total_attrs, 20.0, 1.0),
                pick(|s| s.rarity_pct, 15.0, 1.0),
                pick(|s| s.open_affixes, 2.0, 0.3),
            ],
            ItemArchetype::Generic => vec![
                pick(|s| s.plus_skills, 3.0, 2.5),
                pick(|s| s.pdps, 450.0, 2.0),
                pick(|s| s.edps, 450.0, 2.0),
                pick(|s| s.move_speed, 35.0, 2.0),
                pick(|s| s.spirit, 60.0, 2.0),
                pick(|s| s.life, 130.0, 1.8),
                pick(|s| s.total_ele_res, 90.0, 1.8),
                pick(|s| s.chaos_res, 30.0, 1.3),
                pick(|s| s.es, 300.0, 1.2),
                pick(|s| s.armour, 600.0, 1.0),
                pick(|s| s.evasion, 600.0, 1.0),
                pick(|s| s.attack_cast_speed, 20.0, 1.2),
                pick(|s| s.crit, 40.0, 1.2),
                pick(|s| s.total_attrs, 60.0, 1.0),
                pick(|s| s.rarity_pct, 30.0, 1.0),
            ],
        }
    }

    /// Clean category-aware scalar quality metric combining the relevant normalized stats.
    /// Typically ranges from ~0.3 (low rare) to ~3.5 (mirror-tier rare), so roll upgrades
    /// cleanly exceed the `0.12` Theil-Sen separation threshold.
    pub fn quality_score(&self) -> f64 {
        let profile = self.relevant_profile(None);
        let weighted_sum: f64 = profile
            .iter()
            .map(|&(val, _, scale, weight)| weight * (val / scale).clamp(0.0, 3.0))
            .sum();
        // Divide by a stable category normalization constant (~4.5) so typical items span ~0.5..3.0.
        weighted_sum / 4.5
    }

    /// Weighted normalized L2 distance across category-relevant features, ignoring irrelevant
    /// stats (like pDPS on boots or Armour on rings).
    pub fn feature_distance(&self, other: &ItemFeatures) -> f64 {
        let profile = self.relevant_profile(Some(other));
        let mut sq_sum = 0.0f64;
        let mut active_w = 0.0f64;
        for (a, b, scale, weight) in profile {
            if a > 0.0 || b > 0.0 {
                let diff = (a - b) / scale;
                sq_sum += weight * diff * diff;
                active_w += weight;
            }
        }
        // Mild structural penalty for corrupted mismatch or base-type mismatch on defense/weapon bases
        if self.corrupted != other.corrupted {
            sq_sum += 0.25;
            active_w += 0.5;
        }
        if !self.base_type.is_empty()
            && !other.base_type.is_empty()
            && !self.base_type.eq_ignore_ascii_case(&other.base_type)
            && matches!(
                self.archetype(),
                ItemArchetype::MartialWeapon
                    | ItemArchetype::CasterWeapon
                    | ItemArchetype::BodyArmour
                    | ItemArchetype::ShieldOrFocus
            )
        {
            sq_sum += 0.16;
            active_w += 0.4;
        }

        let denom = active_w.max(4.0);
        (sq_sum / denom).sqrt()
    }

    /// Concise one-line stat summary for display in comparable listing rows.
    pub fn summarize(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match self.archetype() {
            ItemArchetype::MartialWeapon => {
                if self.pdps >= 20.0 {
                    parts.push(format!("{:.0} pDPS", self.pdps));
                }
                if self.edps >= 20.0 {
                    parts.push(format!("{:.0} eDPS", self.edps));
                }
                if self.plus_skills >= 1.0 {
                    parts.push(format!("+{:.0} Skills", self.plus_skills));
                }
                if self.crit >= 10.0 {
                    parts.push(format!("{:.0} Crit", self.crit));
                }
            }
            ItemArchetype::CasterWeapon => {
                if self.plus_skills >= 1.0 {
                    parts.push(format!("+{:.0} Skills", self.plus_skills));
                }
                if self.spirit >= 10.0 {
                    parts.push(format!("{:.0} Spirit", self.spirit));
                }
                if self.attack_cast_speed >= 5.0 {
                    parts.push(format!("{:.0}% Speed", self.attack_cast_speed));
                }
                if self.crit >= 10.0 {
                    parts.push(format!("{:.0} Crit", self.crit));
                }
            }
            _ => {
                if self.move_speed >= 5.0 {
                    parts.push(format!("{:.0}% MS", self.move_speed));
                }
                if self.plus_skills >= 1.0 {
                    parts.push(format!("+{:.0} Skills", self.plus_skills));
                }
                if self.spirit >= 10.0 {
                    parts.push(format!("{:.0} Spirit", self.spirit));
                }
                if self.life >= 20.0 {
                    parts.push(format!("{:.0} Life", self.life));
                }
                if self.es >= 80.0 {
                    parts.push(format!("{:.0} ES", self.es));
                } else if self.armour >= 200.0 {
                    parts.push(format!("{:.0} AR", self.armour));
                } else if self.evasion >= 200.0 {
                    parts.push(format!("{:.0} EV", self.evasion));
                }
                if self.block >= 20.0 {
                    parts.push(format!("{:.0}% Blk", self.block));
                }
                if self.total_ele_res >= 15.0 {
                    parts.push(format!("{:.0}% Res", self.total_ele_res));
                }
                if self.chaos_res >= 10.0 {
                    parts.push(format!("{:.0}% Chaos", self.chaos_res));
                }
                if self.rarity_pct >= 12.0 && parts.len() < 4 {
                    parts.push(format!("{:.0}% IIR", self.rarity_pct));
                }
                if self.total_attrs >= 25.0 && parts.len() < 4 {
                    parts.push(format!("{:.0} Attrs", self.total_attrs));
                }
            }
        }
        if self.corrupted && parts.len() < 5 {
            parts.push("Corrupted".to_string());
        }
        if parts.is_empty() {
            if !self.base_type.is_empty() {
                format!("{} (iLvl {})", self.base_type, self.ilvl)
            } else {
                "Comparable listing".to_string()
            }
        } else {
            parts.truncate(4);
            parts.join(" · ")
        }
    }
}

/// Normalized market listing input to the robust valuation estimator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketListing {
    pub price_ex: f64,
    pub price_display: String,
    pub seller_hash: String,
    pub is_instant: bool,
    pub is_online: bool,
    pub is_afk: bool,
    pub age_hours: f64,
    pub age_label: String,
    pub features: ItemFeatures,
    pub summary: String,
}

/// Tunable parameters for the 5-stage SOTA robust market valuation pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EstimatorParams {
    pub fixer_ratio: f64,
    pub fixer_min_age_hours: f64,
    pub mad_floor: f64,
    pub mad_z_low: f64,
    pub mad_z_high: f64,
    pub in_person_weight: f64,
    pub afk_weight: f64,
    pub instant_age_decay: f64,
    pub in_person_age_decay: f64,
    pub sim_sigma: f64,
    pub theil_sen_min_dq: f64,
    pub theil_sen_max_slope: f64,
    pub theil_sen_max_shift: f64,
}

impl Default for EstimatorParams {
    fn default() -> Self {
        Self {
            fixer_ratio: 0.48,
            fixer_min_age_hours: 0.75,
            mad_floor: 0.16,
            mad_z_low: 2.5,
            mad_z_high: 3.05,
            in_person_weight: 0.65,
            afk_weight: 0.25,
            instant_age_decay: 0.12,
            in_person_age_decay: 0.05,
            sim_sigma: 0.55,
            theil_sen_min_dq: 0.08,
            theil_sen_max_slope: 2.5,
            theil_sen_max_shift: 1.25,
        }
    }
}

/// Output produced by [`estimate_market_price`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EstimatorOutput {
    pub ok: bool,
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    pub confidence: String,
    pub confidence_pct: u8,
    pub comp_count: usize,
    pub instant_count: usize,
    pub in_person_count: usize,
    pub filtered_outliers: usize,
    pub fixer_warning: Option<String>,
    pub histogram: Vec<PriceBucket>,
    pub comps: Vec<ComparableListing>,
}

struct DedupEntry {
    listing: MarketListing,
    seller_count: usize,
    rejected_reason: Option<String>,
}

/// Runs the deterministic 5-stage SOTA robust market valuation pipeline:
/// 1. Account deduplication (1 vote per `seller_hash`, median price, instant preserved)
/// 2. Preliminary log-median + asymmetric stale/AFK lowball price-fixer rejection
/// 3. Log-space MAD outlier rejection (50% breakdown point)
/// 4. Multi-factor similarity × binding × survival weighting
/// 5. Weighted log-quantiles (`q25`/`q50`/`q75`) + monotonic clamped Theil-Sen local hedonic adjustment
/// 6. 6-bucket price histogram + calibrated `N_eff` / log-IQR confidence score
pub fn estimate_market_price(
    target: &ItemFeatures,
    listings: &[MarketListing],
    rates: &CurrencyRates,
    params: &EstimatorParams,
) -> EstimatorOutput {
    let valid: Vec<(usize, &MarketListing)> = listings
        .iter()
        .enumerate()
        .filter(|(_, l)| l.price_ex.is_finite() && l.price_ex > 0.0)
        .collect();

    if valid.is_empty() {
        return EstimatorOutput {
            ok: false,
            confidence: "LOW".to_string(),
            confidence_pct: 0,
            ..Default::default()
        };
    }

    // -------------------------------------------------------------------------
    // Stage 1: Deterministic Account Deduplication (1 vote per seller_hash)
    // -------------------------------------------------------------------------
    let mut by_seller: BTreeMap<String, Vec<(usize, &MarketListing)>> = BTreeMap::new();
    for (idx, l) in valid {
        let key = if l.seller_hash.trim().is_empty() {
            format!("__anon_{idx:06}")
        } else {
            l.seller_hash.trim().to_string()
        };
        by_seller.entry(key).or_default().push((idx, l));
    }

    let mut deduped_total = 0usize;
    let mut deduped_max_per_seller = 1usize;
    let mut dedup_with_order: Vec<(usize, DedupEntry)> = Vec::with_capacity(by_seller.len());

    for (_seller, mut group) in by_seller {
        let first_idx = group.iter().map(|(i, _)| *i).min().unwrap_or(0);
        let group_len = group.len();
        deduped_max_per_seller = deduped_max_per_seller.max(group_len);
        deduped_total += group_len.saturating_sub(1);

        let any_instant = group.iter().any(|(_, l)| l.is_instant);
        group.sort_by(|(_, a), (_, b)| a.price_ex.total_cmp(&b.price_ex));
        let mut rep = group[group_len / 2].1.clone();
        if any_instant {
            rep.is_instant = true;
        }
        dedup_with_order.push((
            first_idx,
            DedupEntry {
                listing: rep,
                seller_count: group_len,
                rejected_reason: None,
            },
        ));
    }
    dedup_with_order.sort_by_key(|(idx, _)| *idx);
    let mut entries: Vec<DedupEntry> = dedup_with_order.into_iter().map(|(_, e)| e).collect();

    // -------------------------------------------------------------------------
    // Stage 2: Quality-Adjusted Binding Anchor & Asymmetric Stale/AFK Fixer Killer
    // -------------------------------------------------------------------------
    let target_q = target.quality_score();
    let entry_quals: Vec<f64> = entries.iter().map(|e| e.listing.features.quality_score()).collect();
    let max_slope_cap = params.theil_sen_max_slope.max(0.0);

    let mut filtered_fixers = 0usize;
    if entries.len() >= 3 {
        let inst_indices: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.listing.is_instant)
            .map(|(i, _)| i)
            .collect();
        let fresh_online_indices: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.listing.is_online && !e.listing.is_afk && e.listing.age_hours < 2.0)
            .map(|(i, _)| i)
            .collect();

        let (anchor_log, anchor_q, bind_slope) = if inst_indices.len() >= 3 {
            let ilogs: Vec<f64> = inst_indices.iter().map(|&i| entries[i].listing.price_ex.ln()).collect();
            let iquals: Vec<f64> = inst_indices.iter().map(|&i| entry_quals[i]).collect();
            let iw: Vec<f64> = inst_indices
                .iter()
                .map(|&i| (-params.instant_age_decay * entries[i].listing.age_hours.clamp(0.0, 72.0)).exp())
                .collect();
            let bslope = core_trimmed_theil_sen_slope(&ilogs, &iquals, max_slope_cap.min(2.2));
            let mut adj_lw: Vec<(f64, f64)> = ilogs
                .iter()
                .zip(iquals.iter())
                .zip(iw.iter())
                .map(|((&y, &q), &w)| (y + bslope * (target_q - q).clamp(-1.25, 1.25), w))
                .collect();
            adj_lw.sort_by(|a, b| a.0.total_cmp(&b.0));
            (weighted_quantile(&adj_lw, 0.50), target_q, bslope)
        } else if fresh_online_indices.len() >= 3 {
            let flogs: Vec<f64> = fresh_online_indices
                .iter()
                .map(|&i| entries[i].listing.price_ex.ln())
                .collect();
            let fquals: Vec<f64> = fresh_online_indices.iter().map(|&i| entry_quals[i]).collect();
            let bslope = core_trimmed_theil_sen_slope(&flogs, &fquals, max_slope_cap.min(2.0));
            let adj: Vec<f64> = flogs
                .iter()
                .zip(fquals.iter())
                .map(|(&y, &q)| y + bslope * (target_q - q).clamp(-1.25, 1.25))
                .collect();
            (median_f64(&adj), target_q, bslope)
        } else {
            let mut all_lw: Vec<(f64, f64)> = entries
                .iter()
                .map(|e| (e.listing.price_ex.ln(), 1.0))
                .collect();
            all_lw.sort_by(|a, b| a.0.total_cmp(&b.0));
            (weighted_quantile(&all_lw, 0.60), median_f64(&entry_quals), 0.0)
        };

        let stale_log_thresh = params.fixer_ratio.clamp(0.10, 0.90).ln();
        let is_fixer = |idx: usize, e: &DedupEntry| {
            let l = &e.listing;
            let expected_y = anchor_log + bind_slope * (entry_quals[idx] - anchor_q).clamp(-1.25, 1.25);
            let delta = l.price_ex.ln() - expected_y;
            let spam_lowball = e.seller_count >= 3 && delta < -0.60;
            let stale_or_afk_lowball = !l.is_instant
                && (l.age_hours >= params.fixer_min_age_hours || l.is_afk || !l.is_online)
                && delta < stale_log_thresh;
            let extreme_ip_bait = !l.is_instant && delta < -1.05;
            stale_or_afk_lowball || spam_lowball || extreme_ip_bait
        };
        let would_survive = entries
            .iter()
            .enumerate()
            .filter(|(idx, e)| !is_fixer(*idx, e))
            .count();

        if would_survive >= 1 {
            let flags: Vec<bool> = entries
                .iter()
                .enumerate()
                .map(|(idx, e)| is_fixer(idx, e))
                .collect();
            for (e, flagged) in entries.iter_mut().zip(flags) {
                if flagged {
                    e.rejected_reason = Some("Likely price-fixer (stale/AFK lowball)".to_string());
                    filtered_fixers += 1;
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Stage 3: Hedonic-Residualized Asymmetric Log-MAD Outlier Rejection (2-Pass)
    // -------------------------------------------------------------------------
    let mut filtered_low_outliers = 0usize;
    let mut filtered_high_outliers = 0usize;
    let mad_z_low_base = params.mad_z_low.max(1.0);
    let mad_z_high_base = params.mad_z_high.max(2.6).min(mad_z_low_base + 0.65);

    let mut run_mad_pass =
        |entries: &mut [DedupEntry], min_survivors: usize, z_low: f64, z_high: f64| -> usize {
            let survivor_indices: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.rejected_reason.is_none())
                .map(|(i, _)| i)
                .collect();
            if survivor_indices.len() < min_survivors {
                return 0;
            }
            let surv_lns: Vec<f64> = survivor_indices
                .iter()
                .map(|&i| entries[i].listing.price_ex.ln())
                .collect();
            let surv_qs: Vec<f64> = survivor_indices.iter().map(|&i| entry_quals[i]).collect();
            let beta_mad = core_trimmed_theil_sen_slope(&surv_lns, &surv_qs, max_slope_cap.max(2.5));
            let res: Vec<f64> = surv_lns
                .iter()
                .zip(surv_qs.iter())
                .map(|(&y, &q)| y - beta_mad * (q - target_q))
                .collect();

            let med_r = median_f64(&res);
            let abs_devs: Vec<f64> = res.iter().map(|&r| (r - med_r).abs()).collect();
            let sigma_r = (1.4826 * median_f64(&abs_devs)).max(params.mad_floor.max(1e-6));

            let mut flags: Vec<(usize, Option<&'static str>)> =
                Vec::with_capacity(survivor_indices.len());
            let mut remaining = 0usize;
            for (&idx, &r) in survivor_indices.iter().zip(res.iter()) {
                let z = (r - med_r) / sigma_r;
                if z < -z_low {
                    flags.push((idx, Some("Outlier (lowball tail)")));
                } else if z > z_high {
                    flags.push((idx, Some("Outlier (extreme high listing)")));
                } else {
                    flags.push((idx, None));
                    remaining += 1;
                }
            }

            let mut dropped = 0usize;
            if remaining >= 1 {
                for (idx, reason) in flags {
                    if let Some(msg) = reason {
                        entries[idx].rejected_reason = Some(msg.to_string());
                        dropped += 1;
                        if msg.contains("lowball") {
                            filtered_low_outliers += 1;
                        } else {
                            filtered_high_outliers += 1;
                        }
                    }
                }
            }
            dropped
        };

    let pass1_dropped = run_mad_pass(&mut entries, 3, mad_z_low_base, mad_z_high_base);
    // Second pass sweeps stragglers hidden when a large adversarial tail inflated Pass-1 MAD.
    let z_low2 = mad_z_low_base + if pass1_dropped > 0 { 0.0 } else { 0.15 };
    let z_high2 = mad_z_high_base + if pass1_dropped > 0 { 0.0 } else { 0.25 };
    let _ = run_mad_pass(&mut entries, 5, z_low2, z_high2);

    let filtered_outliers = filtered_fixers + filtered_low_outliers + filtered_high_outliers;
    let fixer_warning = if filtered_fixers > 0 && filtered_low_outliers > 0 {
        Some(format!(
            "Filtered {filtered_fixers} likely price-fixer(s) and {filtered_low_outliers} lowball outlier(s)"
        ))
    } else if filtered_fixers > 0 {
        Some(format!(
            "Filtered {filtered_fixers} likely price-fixer(s) (stale/AFK lowballs)"
        ))
    } else if filtered_low_outliers > 0 {
        Some(format!(
            "Filtered {filtered_low_outliers} suspiciously low outlier listing(s)"
        ))
    } else if deduped_max_per_seller >= 4 {
        Some(format!(
            "Collapsed {deduped_total} multi-listing duplicate(s) from same seller account"
        ))
    } else {
        None
    };

    // -------------------------------------------------------------------------
    // Stage 4: Multi-Factor Similarity + Binding + Survival Weighting
    // -------------------------------------------------------------------------
    let sigma = params.sim_sigma.max(0.1);
    let two_sigma_sq = 2.0 * sigma * sigma;

    struct WeightedInlier {
        ln_price: f64,
        price_ex: f64,
        weight: f64,
        quality: f64,
        is_instant: bool,
    }

    let mut inliers: Vec<WeightedInlier> = Vec::new();
    let mut comps_inlier: Vec<ComparableListing> = Vec::new();
    let mut comps_rejected: Vec<ComparableListing> = Vec::new();
    let mut instant_count = 0usize;
    let mut in_person_count = 0usize;

    for e in &entries {
        let dist = target.feature_distance(&e.listing.features);
        let sim_raw = (-dist * dist / two_sigma_sq).exp();
        let similarity_pct = (sim_raw * 100.0).round().clamp(1.0, 100.0) as u8;
        let price_display = if e.listing.price_display.trim().is_empty() {
            format_price_ex(e.listing.price_ex, rates.divine_ex)
        } else {
            e.listing.price_display.clone()
        };
        let summary = if e.listing.summary.trim().is_empty() {
            e.listing.features.summarize()
        } else {
            e.listing.summary.clone()
        };
        let age_label = if e.listing.age_label.trim().is_empty() {
            format_age_hours(e.listing.age_hours)
        } else {
            e.listing.age_label.clone()
        };

        let comp = ComparableListing {
            price_ex: e.listing.price_ex,
            price_display,
            similarity_pct,
            is_instant: e.listing.is_instant,
            is_afk: e.listing.is_afk,
            age_label,
            age_hours: e.listing.age_hours,
            seller_hash: e.listing.seller_hash.clone(),
            base_type: e.listing.features.base_type.clone(),
            summary,
            rejected_reason: e.rejected_reason.clone(),
        };

        if e.rejected_reason.is_some() {
            comps_rejected.push(comp);
            continue;
        }

        if e.listing.is_instant {
            instant_count += 1;
        } else {
            in_person_count += 1;
        }

        let w_bind = if e.listing.is_instant {
            1.0
        } else if e.listing.is_afk {
            params.afk_weight
        } else if e.listing.is_online {
            params.in_person_weight
        } else {
            params.afk_weight * 0.5
        };

        let age = e.listing.age_hours.clamp(0.0, 96.0);
        let w_survival = if e.listing.is_instant {
            (-params.instant_age_decay * age.min(72.0)).exp().max(0.06)
        } else {
            (-params.in_person_age_decay * age).exp().max(0.08)
        };

        let w_sim = sim_raw.max(1e-6);
        let weight = (w_bind * w_survival * w_sim).max(1e-9);

        inliers.push(WeightedInlier {
            ln_price: e.listing.price_ex.ln(),
            price_ex: e.listing.price_ex,
            weight,
            quality: e.listing.features.quality_score(),
            is_instant: e.listing.is_instant,
        });
        comps_inlier.push(comp);
    }

    if inliers.is_empty() {
        return EstimatorOutput {
            ok: false,
            confidence: "LOW".to_string(),
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    // Weight concentration guard: prevent a single comp from capturing >25% total weight
    // and collapsing the [Q25, Q75] range when >= 6 comps are available.
    if inliers.len() >= 6 {
        for _ in 0..3 {
            let tot_w: f64 = inliers.iter().map(|x| x.weight).sum();
            let cap = 0.25 * tot_w;
            let max_w = inliers
                .iter()
                .map(|x| x.weight)
                .fold(0.0f64, f64::max);
            if max_w <= cap * 1.001 {
                break;
            }
            for x in &mut inliers {
                if x.weight > cap {
                    x.weight = cap;
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Stage 5: Weighted Local Theil-Sen Slope + Per-Comp Residualized Predictive Quantiles
    // -------------------------------------------------------------------------
    let mut beta = 0.0f64;
    if inliers.len() >= 5 && max_slope_cap > 0.0 {
        let min_dq = params.theil_sen_min_dq.max(0.01);
        let mut weighted_slopes: Vec<(f64, f64)> = Vec::new();
        for (a, item_a) in inliers.iter().enumerate() {
            for item_b in &inliers[(a + 1)..] {
                let dq = item_b.quality - item_a.quality;
                if dq.abs() >= min_dq {
                    let s = (item_b.ln_price - item_a.ln_price) / dq;
                    let w = (item_a.weight * item_b.weight).sqrt() * dq.abs();
                    weighted_slopes.push((s, w));
                }
            }
        }
        if !weighted_slopes.is_empty() {
            weighted_slopes.sort_by(|a, b| a.0.total_cmp(&b.0));
            beta = weighted_quantile(&weighted_slopes, 0.50).clamp(0.0, max_slope_cap);
        }
    }

    let dq_clamp = params.theil_sen_max_shift.abs().max(0.45);
    let mut sorted_lw: Vec<(f64, f64)> = inliers
        .iter()
        .map(|x| {
            let adj_ln = if beta > 1e-9 {
                x.ln_price + beta * (target_q - x.quality).clamp(-dq_clamp, dq_clamp)
            } else {
                x.ln_price
            };
            (adj_ln, x.weight)
        })
        .collect();
    sorted_lw.sort_by(|a, b| a.0.total_cmp(&b.0));

    let raw_q25_ln = weighted_quantile(&sorted_lw, 0.25);
    let q50_ln = weighted_quantile(&sorted_lw, 0.50);
    let raw_q75_ln = weighted_quantile(&sorted_lw, 0.75);

    let sum_w: f64 = inliers.iter().map(|x| x.weight).sum();
    let sum_w2: f64 = inliers.iter().map(|x| x.weight * x.weight).sum();
    let n_eff = if sum_w2 > 0.0 {
        (sum_w * sum_w) / sum_w2
    } else {
        0.0
    };
    // Finite-sample predictive variance inflation sqrt(1 + 1 / n_eff) around Q50
    let infl = (1.0 + 1.0 / n_eff.max(2.0)).sqrt();
    let q25_ln = q50_ln - infl * (q50_ln - raw_q25_ln);
    let q75_ln = q50_ln + infl * (raw_q75_ln - q50_ln);

    let quick_sell_ex = q25_ln.exp();
    let fair_ex = q50_ln.exp();
    let patient_ex = q75_ln.exp();

    // -------------------------------------------------------------------------
    // Stage 6: 6-Bucket Price Histogram + Calibrated Confidence
    // -------------------------------------------------------------------------
    let hist_points: Vec<(f64, bool)> = inliers
        .iter()
        .map(|x| (x.price_ex, x.is_instant))
        .collect();
    let histogram = build_price_histogram(&hist_points, rates.divine_ex);

    let log_iqr = (q75_ln - q25_ln).max(0.0);

    let s_n = 1.0 - (-n_eff / 6.0).exp();
    let s_spread = (-0.85 * log_iqr).exp();
    let s_inst = if instant_count >= 3 {
        1.0
    } else if instant_count >= 1 {
        0.85
    } else {
        0.72
    };

    let mut conf_raw = (0.55 * s_n + 0.35 * s_spread + 0.10 * s_inst) * 100.0;
    if inliers.len() == 1 {
        conf_raw = conf_raw.min(40.0);
    } else if inliers.len() == 2 {
        conf_raw = conf_raw.min(58.0);
    }
    let confidence_pct = conf_raw.round().clamp(5.0, 98.0) as u8;
    let confidence = if confidence_pct >= 72 {
        "HIGH"
    } else if confidence_pct >= 45 {
        "MEDIUM"
    } else {
        "LOW"
    }
    .to_string();

    // Sort comps: legitimate inliers by ascending price first, then rejected listings at bottom.
    comps_inlier.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    comps_rejected.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    let mut comps = comps_inlier;
    comps.extend(comps_rejected);

    EstimatorOutput {
        ok: true,
        quick_sell_ex,
        fair_ex,
        patient_ex,
        confidence,
        confidence_pct,
        comp_count: inliers.len(),
        instant_count,
        in_person_count,
        filtered_outliers,
        fixer_warning,
        histogram,
        comps,
    }
}

fn build_price_histogram(inliers: &[(f64, bool)], div_rate: f64) -> Vec<PriceBucket> {
    if inliers.is_empty() {
        return Vec::new();
    }
    let min_p = inliers
        .iter()
        .map(|(p, _)| *p)
        .fold(f64::INFINITY, f64::min);
    let max_p = inliers
        .iter()
        .map(|(p, _)| *p)
        .fold(0.0f64, f64::max);

    if inliers.len() == 1 || (max_p - min_p).abs() <= 1e-6 * max_p.max(1.0) {
        let instant_count = inliers.iter().filter(|(_, inst)| *inst).count();
        return vec![PriceBucket {
            label: format_price_ex(min_p, div_rate),
            min_ex: min_p,
            max_ex: max_p,
            count: inliers.len(),
            instant_count,
        }];
    }

    const NUM_BUCKETS: usize = 6;
    let use_log = min_p > 0.0 && (max_p / min_p) > 2.5;
    let lo_coord = if use_log { min_p.ln() } else { min_p };
    let hi_coord = if use_log { max_p.ln() } else { max_p };
    let span = (hi_coord - lo_coord).max(1e-9);

    let mut buckets: Vec<PriceBucket> = (0..NUM_BUCKETS)
        .map(|i| {
            let c0 = lo_coord + span * (i as f64) / (NUM_BUCKETS as f64);
            let c1 = lo_coord + span * ((i + 1) as f64) / (NUM_BUCKETS as f64);
            let b_min = if use_log { c0.exp() } else { c0 };
            let b_max = if use_log { c1.exp() } else { c1 };
            let l0 = format_price_ex(b_min, div_rate);
            let l1 = format_price_ex(b_max, div_rate);
            let label = if l0 == l1 { l0 } else { format!("{l0}–{l1}") };
            PriceBucket {
                label,
                min_ex: b_min,
                max_ex: b_max,
                count: 0,
                instant_count: 0,
            }
        })
        .collect();

    for &(p, is_instant) in inliers {
        let c = if use_log { p.ln() } else { p };
        let frac = ((c - lo_coord) / span).clamp(0.0, 1.0);
        let idx = ((frac * (NUM_BUCKETS as f64)).floor() as usize).min(NUM_BUCKETS - 1);
        buckets[idx].count += 1;
        if is_instant {
            buckets[idx].instant_count += 1;
        }
    }

    buckets
}

pub(crate) fn format_age_hours(age_hours: f64) -> String {
    if !age_hours.is_finite() || age_hours < 0.0 {
        return "now".to_string();
    }
    let mins = age_hours * 60.0;
    if mins < 1.0 {
        "<1m".to_string()
    } else if mins < 60.0 {
        format!("{}m", mins.round() as u64)
    } else if age_hours < 24.0 {
        format!("{}h", age_hours.round() as u64)
    } else {
        format!("{}d", (age_hours / 24.0).round() as u64)
    }
}

/// Outlier-immune preliminary Theil-Sen slope estimated on the `[10%, 75%]` price core.
/// Excluding the bottom 10% (lowball snipes) and top 25% (upper-tail troll dump tabs)
/// prevents large coordinated attacks from contaminating hedonic residual MAD estimation.
fn core_trimmed_theil_sen_slope(logs: &[f64], quals: &[f64], max_slope: f64) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| logs[a].total_cmp(&logs[b]));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((0.75 * (n as f64)) as usize).max(lo + 4).min(n);
    let core = &order[lo..hi];
    let mut slopes: Vec<f64> = Vec::new();
    for (a, &ia) in core.iter().enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        for &ib in &core[(a + 1)..] {
            let dq = quals[ib] - qa;
            if dq.abs() >= 0.12 {
                slopes.push((logs[ib] - ya) / dq);
            }
        }
    }
    if slopes.is_empty() {
        return 0.0;
    }
    median_f64(&slopes).clamp(0.0, max_slope)
}

fn median_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if !sorted.len().is_multiple_of(2) {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    }
}

/// Symmetric midpoint-interpolated weighted quantile over ascending `(value, weight)` pairs.
fn weighted_quantile(sorted: &[(f64, f64)], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0].0;
    }
    let q = q.clamp(0.0, 1.0);
    let total_w: f64 = sorted.iter().map(|(_, w)| *w).sum();
    if total_w <= 0.0 {
        let vals: Vec<f64> = sorted.iter().map(|(x, _)| *x).collect();
        return median_f64(&vals);
    }

    let mut cum = 0.0f64;
    let mut prev_c = 0.0f64;
    let mut prev_x = sorted[0].0;

    for (idx, &(x, w)) in sorted.iter().enumerate() {
        let c = (cum + 0.5 * w) / total_w;
        if idx == 0 {
            if q <= c {
                return x;
            }
        } else if q <= c {
            let denom = (c - prev_c).max(1e-12);
            let t = ((q - prev_c) / denom).clamp(0.0, 1.0);
            return prev_x + t * (x - prev_x);
        }
        cum += w;
        prev_c = c;
        prev_x = x;
    }
    sorted.last().map_or(0.0, |(x, _)| *x)
}

fn affix_cap_for(rarity: &str, category: &str) -> usize {
    if rarity.eq_ignore_ascii_case("rare") {
        if category.starts_with("jewel") { 4 } else { 6 }
    } else if rarity.eq_ignore_ascii_case("magic") {
        2
    } else {
        0
    }
}

fn extract_trade_json_category(item: &Value, fallback_category: &str) -> String {
    if let Some(cat_str) = item.get("category").and_then(Value::as_str)
        && !cat_str.is_empty()
    {
        return cat_str.to_string();
    }
    if let Some(ext_cat) = item
        .get("extended")
        .and_then(|e| e.get("category"))
        .and_then(Value::as_str)
        && !ext_cat.is_empty()
    {
        if let Some(sub) = item
            .get("extended")
            .and_then(|e| e.get("subcategories"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            && !sub.is_empty()
        {
            return format!("{ext_cat}.{sub}");
        }
        return ext_cat.to_string();
    }
    fallback_category.to_string()
}

/// Strips PoE 2 `Alt+Ctrl+C` advanced roll ranges like `(80-89)` and trailing tags like `(implicit)`.
pub(crate) fn clean_mod_line(line: &str) -> String {
    let mut s = line.trim().to_string();
    for tag in [
        "(implicit)",
        "(rune)",
        "(enchant)",
        "(fractured)",
        "(crafted)",
        "(desecrated)",
        "(augmented)",
    ] {
        if let Some(stripped) = s.strip_suffix(tag) {
            s = stripped.trim_end().to_string();
        }
    }
    // Strip numeric range annotations such as `(80-89)` or `(-10--5)` embedded by Alt+Ctrl+C.
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_close) = s[i + 1..].find(')')
        {
            let inside = &s[i + 1..i + 1 + rel_close];
            let is_range = !inside.is_empty()
                && inside.contains('-')
                && inside
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b' '));
            if is_range {
                i += rel_close + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

pub(crate) fn parse_leading_number(s: &str) -> Option<f64> {
    let t = s.trim_start().trim_start_matches('+');
    let mut end = 0;
    let bytes = t.as_bytes();
    if bytes.first() == Some(&b'-') {
        end = 1;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_digit() {
            seen_digit = true;
            end += 1;
        } else if b == b'.' && !seen_dot && end + 1 < bytes.len() && bytes[end + 1].is_ascii_digit()
        {
            seen_dot = true;
            end += 1;
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    t[..end].parse::<f64>().ok()
}

pub(crate) fn first_signed_number(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = if i > 0 && bytes[i - 1] == b'-' {
                i - 1
            } else {
                i
            };
            let mut end = i + 1;
            let mut seen_dot = false;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.'
                    && !seen_dot
                    && end + 1 < bytes.len()
                    && bytes[end + 1].is_ascii_digit()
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

fn parse_damage_ranges_avg(s: &str) -> f64 {
    let mut total = 0.0;
    for part in s.split(',') {
        let cleaned = part
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_ascii_digit() && c != '-' && c != '.');
        if let Some((lo_s, hi_s)) = cleaned.split_once('-')
            && let (Ok(lo), Ok(hi)) = (lo_s.parse::<f64>(), hi_s.parse::<f64>())
        {
            total += 0.5 * (lo + hi);
        } else if let Some(v) = parse_leading_number(cleaned) {
            total += v;
        }
    }
    total
}

/// Extracts and accumulates normalized PoE 2 modifier contributions into `feat`.
/// Shared identically by `ItemFeatures::from_clipboard` and `ItemFeatures::from_trade_json`.
fn accumulate_mod_line(feat: &mut ItemFeatures, raw_line: &str, mod_spirit: &mut f64) {
    let cleaned = clean_mod_line(raw_line);
    if cleaned.is_empty() {
        return;
    }
    let low = cleaned.to_lowercase();
    let Some(val) = first_signed_number(&cleaned) else {
        return;
    };
    let downside = is_downside_mod(&low);

    // Movement speed
    if low.contains("movement speed") && !low.contains("penalty") {
        if downside {
            feat.move_speed -= val.abs();
        } else {
            feat.move_speed += val;
        }
        return;
    }

    // +Level of all ... Skills / Gems
    if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
        if !downside {
            feat.plus_skills += val;
        }
        return;
    }

    // Maximum Life / Mana
    if low.contains("to maximum life") && !low.contains("minion") && !low.contains("leech") {
        feat.life += val;
        return;
    }
    if low.contains("to maximum mana") && !low.contains("leech") {
        feat.mana += val;
        return;
    }

    // Spirit
    if low.contains("to spirit") && !low.contains("reservation") && !low.contains("efficiency") {
        *mod_spirit += val;
        return;
    }

    // Resistances (exclude "maximum X resistance", "penetrates", "enemies")
    if low.contains("resistance")
        && !low.contains("maximum")
        && !low.contains("penetrates")
        && !low.contains("enemies")
        && !low.contains("enemy")
    {
        if low.contains("all elemental resistances") {
            feat.total_ele_res += val * 3.0;
            return;
        }
        let has_fire = low.contains("fire");
        let has_cold = low.contains("cold");
        let has_light = low.contains("lightning");
        let ele_hits = usize::from(has_fire) + usize::from(has_cold) + usize::from(has_light);
        if ele_hits > 0 {
            feat.total_ele_res += val * (ele_hits as f64);
            return;
        }
        if low.contains("chaos resistance") {
            feat.chaos_res += val;
            return;
        }
    }

    // Attack / Cast speed
    if (low.contains("attack speed") || low.contains("cast speed")) && !low.contains("minion") {
        if downside {
            feat.attack_cast_speed -= val.abs();
        } else {
            feat.attack_cast_speed += val;
        }
        return;
    }

    // Critical strike chance / bonus
    if (low.contains("critical hit chance")
        || low.contains("critical strike chance")
        || low.contains("critical damage bonus")
        || low.contains("critical strike multiplier"))
        && !low.contains("taken")
    {
        if !downside {
            if low.contains("to critical hit chance") || low.contains("to critical strike chance") {
                feat.crit += val * 12.0;
            } else {
                feat.crit += val;
            }
        }
        return;
    }

    // Attributes
    if !low.contains("requirement") {
        if low.contains("to all attributes") {
            feat.total_attrs += val * 3.0;
            return;
        }
        let has_str = low.contains("to strength") || low.contains("strength and ");
        let has_dex = low.contains("to dexterity") || low.contains("dexterity and ") || low.contains("and dexterity");
        let has_int = low.contains("to intelligence") || low.contains("and intelligence");
        let attr_hits = usize::from(has_str) + usize::from(has_dex) + usize::from(has_int);
        if attr_hits > 0 && low.contains("to ") {
            feat.total_attrs += val * (attr_hits as f64);
            return;
        }
    }

    // Flat added attack damage on non-weapons (rings, gloves, quivers)
    if !feat.category.starts_with("weapon")
        && low.starts_with("adds ")
        && low.contains("damage")
        && !low.contains("spell")
        && let Some((left, right)) = low.split_once(" to ")
        && let (Some(a), Some(b)) = (first_signed_number(left), first_signed_number(right))
        && !downside
    {
        let avg = 0.5 * (a + b);
        if low.contains("physical") {
            feat.pdps += avg;
            return;
        }
        if low.contains("fire") || low.contains("cold") || low.contains("lightning") {
            feat.edps += avg;
            return;
        }
    }

    // Rarity
    if low.contains("rarity of items found") && !downside {
        feat.rarity_pct += val;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_boots(ms: f64, life: f64, res: f64, es: f64) -> ItemFeatures {
        ItemFeatures {
            category: "armour.boots".to_string(),
            base_type: "Expert Silk Slippers".to_string(),
            ilvl: 82,
            move_speed: ms,
            life,
            total_ele_res: res,
            es,
            ..Default::default()
        }
    }

    fn mk_listing(
        price_ex: f64,
        seller: &str,
        is_instant: bool,
        is_afk: bool,
        age_hours: f64,
        features: ItemFeatures,
    ) -> MarketListing {
        MarketListing {
            price_ex,
            price_display: format_price_ex(price_ex, 100.0),
            seller_hash: seller.to_string(),
            is_instant,
            is_online: true,
            is_afk,
            age_hours,
            age_label: format_age_hours(age_hours),
            summary: features.summarize(),
            features,
        }
    }

    #[test]
    fn bot_swarm_dedup_and_outlier_keeps_price_in_real_band() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let mut listings = Vec::new();
        // 1 bot account spamming 10 listings at 1 Ex
        for _ in 0..10 {
            listings.push(mk_listing(1.0, "bot_account_1", false, false, 0.2, target.clone()));
        }
        // 8 real players listing at 40-60 Ex
        for (i, &p) in [40.0, 44.0, 47.0, 50.0, 52.0, 55.0, 57.0, 60.0]
            .iter()
            .enumerate()
        {
            listings.push(mk_listing(
                p,
                &format!("real_player_{i}"),
                true,
                false,
                2.0,
                target.clone(),
            ));
        }

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        assert!(
            (40.0..=60.0).contains(&out.fair_ex),
            "fair_ex={} escaped 40..=60",
            out.fair_ex
        );
        assert!(out.quick_sell_ex <= out.fair_ex && out.fair_ex <= out.patient_ex);
        assert_eq!(out.comp_count, 8);
        assert!(out.filtered_outliers >= 1);
        assert!(out.fixer_warning.is_some());
    }

    #[test]
    fn stale_afk_lowball_cartel_is_flagged_and_filtered() {
        let target = sample_boots(30.0, 95.0, 80.0, 140.0);
        let mut listings = Vec::new();
        // 3 distinct cartel accounts (25% of 12) posting stale/AFK lowballs at 15-20 Ex
        listings.push(mk_listing(15.0, "fixer_1", false, true, 0.5, target.clone()));
        listings.push(mk_listing(18.0, "fixer_2", false, false, 4.0, target.clone()));
        listings.push(mk_listing(20.0, "fixer_3", false, true, 6.0, target.clone()));
        // 9 legitimate listings at 80-110 Ex (mix of instant & online in-person)
        for (i, &p) in [80.0, 85.0, 90.0, 92.0, 95.0, 98.0, 102.0, 105.0, 110.0]
            .iter()
            .enumerate()
        {
            listings.push(mk_listing(
                p,
                &format!("seller_{i}"),
                i.is_multiple_of(2),
                false,
                1.5,
                target.clone(),
            ));
        }

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        assert_eq!(out.comp_count, 9);
        assert_eq!(out.filtered_outliers, 3);
        assert!(out.fixer_warning.as_deref().unwrap_or("").contains("price-fixer"));
        assert!((85.0..=105.0).contains(&out.fair_ex), "fair_ex={}", out.fair_ex);
        let rejected_fixers = out
            .comps
            .iter()
            .filter(|c| {
                c.rejected_reason
                    .as_deref()
                    .is_some_and(|r| r.contains("price-fixer"))
            })
            .count();
        assert_eq!(rejected_fixers, 3);
    }

    #[test]
    fn troll_upper_outlier_is_rejected() {
        let target = sample_boots(30.0, 85.0, 70.0, 100.0);
        let mut listings = Vec::new();
        for (i, &p) in [45.0, 48.0, 50.0, 52.0, 55.0, 58.0, 60.0].iter().enumerate() {
            listings.push(mk_listing(p, &format!("p_{i}"), true, false, 1.0, target.clone()));
        }
        // Troll listing at 999 Divines (99,900 Ex)
        listings.push(mk_listing(99_900.0, "troll_1", true, false, 1.0, target.clone()));

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        assert_eq!(out.comp_count, 7);
        assert_eq!(out.filtered_outliers, 1);
        assert!(out.fair_ex < 65.0 && out.patient_ex < 70.0, "fair={}", out.fair_ex);
    }

    #[test]
    fn theil_sen_adjustment_is_monotonic_with_item_quality() {
        // Pool of 8 boots spanning low -> high quality and 30 -> 200 Ex
        let pool_specs = [
            (20.0, 40.0, 30.0, 50.0, 30.0),
            (20.0, 60.0, 45.0, 70.0, 42.0),
            (25.0, 70.0, 55.0, 90.0, 60.0),
            (25.0, 85.0, 70.0, 110.0, 80.0),
            (30.0, 95.0, 80.0, 130.0, 110.0),
            (30.0, 110.0, 95.0, 150.0, 140.0),
            (35.0, 115.0, 105.0, 175.0, 175.0),
            (35.0, 125.0, 120.0, 200.0, 220.0),
        ];
        let listings: Vec<MarketListing> = pool_specs
            .iter()
            .enumerate()
            .map(|(i, &(ms, life, res, es, price))| {
                mk_listing(
                    price,
                    &format!("s_{i}"),
                    true,
                    false,
                    1.0,
                    sample_boots(ms, life, res, es),
                )
            })
            .collect();

        let low_target = sample_boots(20.0, 45.0, 35.0, 60.0);
        let high_target = sample_boots(35.0, 120.0, 115.0, 190.0);
        assert!(high_target.quality_score() > low_target.quality_score() + 0.5);

        let est_low = estimate_market_price(
            &low_target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        let est_high = estimate_market_price(
            &high_target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(est_low.ok && est_high.ok);
        assert!(
            est_high.fair_ex > est_low.fair_ex * 1.4,
            "expected high target ({}) >> low target ({})",
            est_high.fair_ex,
            est_low.fair_ex
        );
    }

    #[test]
    fn histogram_bucket_counts_sum_to_inlier_count() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let prices = [25.0, 32.0, 40.0, 45.0, 50.0, 58.0, 72.0, 95.0, 130.0, 180.0];
        let listings: Vec<MarketListing> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                mk_listing(
                    p,
                    &format!("s_{i}"),
                    !i.is_multiple_of(3),
                    false,
                    1.0,
                    target.clone(),
                )
            })
            .collect();

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        let total_hist: usize = out.histogram.iter().map(|b| b.count).sum();
        let inst_hist: usize = out.histogram.iter().map(|b| b.instant_count).sum();
        assert_eq!(total_hist, out.comp_count);
        assert_eq!(inst_hist, out.instant_count);
        assert_eq!(out.histogram.len(), 6);
    }

    #[test]
    fn feature_distance_ignores_irrelevant_category_stats() {
        let mut b1 = sample_boots(30.0, 90.0, 70.0, 120.0);
        let mut b2 = b1.clone();
        b1.pdps = 0.0;
        b2.pdps = 999.0; // irrelevant on boots!
        assert!(b1.feature_distance(&b2) < 1e-9);

        let r1 = ItemFeatures {
            category: "accessory.ring".to_string(),
            life: 90.0,
            total_ele_res: 80.0,
            armour: 0.0,
            ..Default::default()
        };
        let mut r2 = r1.clone();
        r2.armour = 1500.0; // irrelevant on rings!
        assert!(r1.feature_distance(&r2) < 1e-9);
    }

    #[test]
    fn clipboard_and_trade_json_extract_matching_features() {
        let clip = "\
Item Class: Boots
Rarity: Rare
Storm Tread
Expert Silk Slippers
--------
Energy Shield: 145 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+19% to Chaos Resistance
";
        let trade_item = json!({
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "extended": { "category": "armour", "subcategories": ["boots"], "es": 145.0 },
            "properties": [
                { "name": "Energy Shield", "values": [["145", 1]] }
            ],
            "explicitMods": [
                "30% increased Movement Speed",
                "+92 to maximum Life",
                "+35% to Fire Resistance",
                "+40% to Cold Resistance",
                "+19% to Chaos Resistance"
            ]
        });

        let f_clip = ItemFeatures::from_clipboard(clip);
        let f_json = ItemFeatures::from_trade_json(&trade_item, "armour.boots");
        assert_eq!(f_clip.category, "armour.boots");
        assert_eq!(f_json.category, "armour.boots");
        assert!((f_clip.move_speed - 30.0).abs() < 1e-6);
        assert!((f_json.move_speed - 30.0).abs() < 1e-6);
        assert!((f_clip.life - 92.0).abs() < 1e-6);
        assert!((f_json.life - 92.0).abs() < 1e-6);
        assert!((f_clip.total_ele_res - 75.0).abs() < 1e-6);
        assert!((f_json.total_ele_res - 75.0).abs() < 1e-6);
        assert!((f_clip.chaos_res - 19.0).abs() < 1e-6);
        assert!((f_json.chaos_res - 19.0).abs() < 1e-6);
        assert!(f_clip.feature_distance(&f_json) < 1e-9);
    }
}
