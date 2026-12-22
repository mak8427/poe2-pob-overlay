use crate::affix::is_property_line;
use crate::types::{ItemHeader, ItemMeta, ItemProps};

fn is_non_equippable_class(item_class_low: &str) -> bool {
    const NON_GEAR: &[&str] = &[
        "currency",
        "skill gem",
        "support gem",
        "spirit gem",
        "meta gem",
        "uncut",
        "tablet",
        "precursor",
        "rune",
        "soul core",
        "omen",
        "quest",
        "divination",
        "fragment",
        "logbook",
        "expedition",
        "relic",
        "barya",
        "ultimatum",
        "inscribed",
        "catalyst",
        "distilled",
        "essence",
        "splinter",
        "breach",
        "simulacrum",
        "pinnacle",
        "vault key",
        "misc map",
        "socketable",
        "idol",
        "liquid emotion",
    ];
    NON_GEAR.iter().any(|k| item_class_low.contains(k))
}

pub fn is_poe_item(text: &str) -> bool {
    let t = text.trim_start();
    if !(t.starts_with("Item Class:") || t.starts_with("Rarity:")) {
        return false;
    }
    if let Some(first_line) = t.lines().next()
        && let Some((_, cls)) = first_line.split_once("Item Class:")
        && is_non_equippable_class(&cls.trim().to_lowercase())
    {
        return false;
    }
    true
}

pub(crate) fn is_unidentified_item(item_text: &str) -> bool {
    item_text.lines().any(|l| l.trim() == "Unidentified")
}

pub fn parse_item_header(item_text: &str) -> ItemHeader {
    let lines: Vec<&str> = item_text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let mut header = ItemHeader::default();
    let mut idx = 0;
    if idx < lines.len() && lines[idx].starts_with("Item Class:") {
        header.item_class = lines[idx]
            .split_once(':')
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default();
        idx += 1;
    }
    if idx < lines.len() && lines[idx].starts_with("Rarity:") {
        header.rarity = lines[idx]
            .split_once(':')
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default();
        idx += 1;
    }
    if idx < lines.len() && !lines[idx].starts_with("--------") {
        header.name = lines[idx].to_string();
        idx += 1;
    }
    if idx < lines.len() && !lines[idx].starts_with("--------") {
        header.base = lines[idx].to_string();
    }
    header
}

pub(crate) fn parse_clipboard_item_extras(item_text: &str) -> (bool, i64, i64, i64) {
    let mut corrupted = false;
    let mut item_level = 0i64;
    let mut sockets = 0i64;
    let mut rune_lines = 0i64;

    for raw in item_text.lines() {
        let l = raw.trim();
        if l.eq_ignore_ascii_case("corrupted") || l.eq_ignore_ascii_case("twice corrupted") {
            corrupted = true;
        } else if let Some(rest) = l.strip_prefix("Item Level:")
            && let Ok(ilvl) = rest.trim().parse::<i64>()
        {
            item_level = ilvl;
        } else if let Some(rest) = l.strip_prefix("Sockets:") {
            let s_count = rest.chars().filter(|&c| c == 'S').count() as i64;
            let tok_count = rest
                .split_whitespace()
                .filter(|tok| !tok.is_empty())
                .count() as i64;
            sockets = sockets.max(if s_count > 0 { s_count } else { tok_count });
        } else if l.ends_with("(rune)") && !l.starts_with("Bonded:") {
            rune_lines += 1;
        }
    }
    let est_runes = if sockets > 0 {
        estimate_used_rune_sockets(item_text, sockets)
    } else {
        rune_lines
    };
    (corrupted, item_level, sockets, est_runes)
}

pub(crate) fn parse_lightweight_item_meta(raw_item: &str) -> ItemMeta {
    let hdr = parse_item_header(raw_item);
    let mut props = ItemProps::default();
    let mut mods = Vec::new();
    for raw in raw_item.lines() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with("--------") {
            continue;
        }
        if let Some(rest) = l.strip_prefix("Armour:") {
            if let Some(v) = parse_leading_f64(rest) {
                props.armour = v;
            }
            continue;
        }
        if let Some(rest) = l.strip_prefix("Evasion Rating:") {
            if let Some(v) = parse_leading_f64(rest) {
                props.evasion = v;
            }
            continue;
        }
        if let Some(rest) = l.strip_prefix("Energy Shield:") {
            if let Some(v) = parse_leading_f64(rest) {
                props.energy_shield = v;
            }
            continue;
        }
        if let Some(rest) = l
            .strip_prefix("Block chance:")
            .or_else(|| l.strip_prefix("Chance to Block:"))
        {
            if let Some(v) = parse_leading_f64(rest) {
                props.block_chance = v;
            }
            continue;
        }
        if l.starts_with("Physical Damage:") {
            props.phys_dps = 1.0;
            continue;
        }
        if l.starts_with("Elemental Damage:") {
            props.ele_dps = 1.0;
            continue;
        }
        if !is_property_line(l) && l != hdr.name && l != hdr.base {
            mods.push(l.to_string());
        }
    }
    props.mods = mods;
    ItemMeta {
        item_name: if !hdr.name.is_empty() {
            hdr.name
        } else {
            hdr.base.clone()
        },
        base_name: hdr.base,
        item_type: hdr.item_class,
        rarity: hdr.rarity,
        props,
        ..Default::default()
    }
}

pub(crate) fn parse_leading_f64(s: &str) -> Option<f64> {
    let t = s.trim_start().trim_start_matches('+');
    let end = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    if end == 0 {
        return None;
    }
    t[..end].parse::<f64>().ok()
}

pub(crate) fn is_two_hand_type(item_type_low: &str) -> bool {
    item_type_low.contains("two hand")
        || item_type_low.contains("bow")
        || item_type_low.contains("crossbow")
        || item_type_low.contains("quarterstaff")
        || item_type_low.contains("staff")
        || item_type_low.contains("talisman")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PotentialClass {
    MartialWeapon,
    ArmourOrOffhand,
}

fn classify_potential_item(item_class_low: &str) -> Option<PotentialClass> {
    if item_class_low.is_empty() {
        return None;
    }
    if item_class_low.contains("mace")
        || item_class_low.contains("axe")
        || item_class_low.contains("sword")
        || item_class_low.contains("bow")
        || item_class_low.contains("crossbow")
        || item_class_low.contains("quartersta")
        || item_class_low.contains("warstaff")
        || item_class_low.contains("spear")
        || item_class_low.contains("flail")
        || item_class_low.contains("dagger")
        || item_class_low.contains("claw")
        || item_class_low.contains("talisman")
    {
        return Some(PotentialClass::MartialWeapon);
    }
    if item_class_low.contains("body armour")
        || item_class_low.contains("helmet")
        || item_class_low.contains("gloves")
        || item_class_low.contains("boots")
        || item_class_low.contains("shield")
        || item_class_low.contains("buckler")
        || item_class_low.contains("focus")
        || item_class_low.contains("foci")
    {
        return Some(PotentialClass::ArmourOrOffhand);
    }
    None
}

fn parse_range_upper_f64(s: &str) -> Option<f64> {
    let (_, rest) = s.split_once(" to ")?;
    parse_leading_f64(rest)
}

/// Returns `(single_rune_max, use_upper_range)` for common PoE 2 socketable runes / soul cores
/// so identical runes summed onto a single `(rune)` clipboard line are counted accurately.
fn single_rune_cap(low: &str) -> Option<(f64, bool)> {
    if low.contains("increased physical damage")
        || low.contains("increased armour, evasion and energy shield")
    {
        return Some((25.0, false));
    }
    if low.contains("to all elemental resistances") {
        return Some((10.0, false));
    }
    if low.contains("to fire resistance")
        || low.contains("to cold resistance")
        || low.contains("to lightning resistance")
    {
        return Some((15.0, false));
    }
    if low.contains("to chaos resistance") {
        return Some((10.0, false));
    }
    if low.contains("increased maximum life") || low.contains("increased maximum mana") {
        return Some((3.0, false));
    }
    if low.contains("to maximum life") || low.contains("to maximum mana") {
        return Some((30.0, false));
    }
    if low.contains("increased maximum energy shield") {
        return Some((20.0, false));
    }
    if low.contains("to maximum energy shield") {
        return Some((25.0, false));
    }
    if low.contains("adds ") && low.contains("damage") {
        let cap = if low.contains("lightning") { 30.0 } else { 20.0 };
        return Some((cap, true));
    }
    if low.contains("increased attack speed") || low.contains("increased cast speed") {
        return Some((8.0, false));
    }
    if low.contains("increased critical") {
        let cap = if low.contains("damage") { 15.0 } else { 20.0 };
        return Some((cap, false));
    }
    if low.contains("increased rarity") {
        return Some((12.0, false));
    }
    if low.contains("to all attributes") {
        return Some((6.0, false));
    }
    if low.contains("to strength")
        || low.contains("to dexterity")
        || low.contains("to intelligence")
    {
        return Some((12.0, false));
    }
    if low.contains("increased movement speed") {
        return Some((5.0, false));
    }
    if low.contains("increased armour")
        || low.contains("increased evasion")
        || low.contains("increased energy shield")
    {
        return Some((25.0, false));
    }
    None
}

/// Estimates how many sockets are currently occupied by `(rune)` lines.
/// Accounts for PoE 2 combining identical runes onto a single summed line
/// (e.g. `40% increased Physical Damage (rune)` or `24% to Fire Resistance (rune)` occupies 2 sockets).
fn estimate_used_rune_sockets(raw_text: &str, total_sockets: i64) -> i64 {
    if total_sockets <= 0 {
        return 0;
    }
    let mut used = 0i64;
    for raw in raw_text.lines() {
        let l = raw.trim();
        if !l.ends_with("(rune)") || l.starts_with("Bonded:") {
            continue;
        }
        let low = l.to_lowercase();
        let count = if let Some((cap, use_upper)) = single_rune_cap(&low) {
            let val = if use_upper {
                parse_range_upper_f64(l)
                    .or_else(|| parse_leading_f64(l))
                    .unwrap_or(0.0)
            } else {
                parse_leading_f64(l).unwrap_or(0.0)
            };
            if val > cap {
                ((val / cap).ceil() as i64).max(2)
            } else {
                1
            }
        } else {
            1
        };
        used += count;
    }
    used.min(total_sockets)
}

/// Normalizes an uncorrupted weapon, shield, buckler, focus, or armour piece to its
/// Q20 + Iron Rune potential (20% Quality + 1 Perfect Iron Rune per empty rune socket).
///
/// Returns `Some((normalized_raw_text, label))` (e.g. `"Q20 + 2× Iron Rune"` or `"Q20"`),
/// or `None` if the item is corrupted/mirrored/unidentified, not an eligible equipment class,
/// or already at `>= 20%` quality with `0` empty sockets.
pub fn normalize_item_potential(raw_text: &str) -> Option<(String, String)> {
    if is_unidentified_item(raw_text) {
        return None;
    }
    let header = parse_item_header(raw_text);
    let pot_class = classify_potential_item(&header.item_class.to_lowercase())?;

    let mut corrupted = false;
    let mut quality: i64 = 0;
    let mut sockets: i64 = 0;

    for raw in raw_text.lines() {
        let l = raw.trim();
        if l.eq_ignore_ascii_case("corrupted")
            || l.eq_ignore_ascii_case("twice corrupted")
            || l.eq_ignore_ascii_case("mirrored")
        {
            corrupted = true;
        } else if let Some(rest) = l.strip_prefix("Quality:")
            && let Some(q) = parse_leading_f64(rest)
        {
            quality = q.round() as i64;
        } else if let Some(rest) = l.strip_prefix("Sockets:") {
            let s_count = rest.chars().filter(|&c| c == 'S').count() as i64;
            sockets = sockets.max(s_count);
        }
    }

    if corrupted {
        return None;
    }

    let used_runes = estimate_used_rune_sockets(raw_text, sockets);
    let empty_sockets = (sockets - used_runes).max(0);
    let needs_q20 = quality < 20;

    if !needs_q20 && empty_sockets == 0 {
        return None;
    }

    let label = match (needs_q20, empty_sockets) {
        (true, n) if n > 0 => format!("Q20 + {n}× Iron Rune"),
        (true, _) => "Q20".to_string(),
        (false, n) => format!("+{n}× Iron Rune"),
    };

    let mut lines: Vec<String> = raw_text.lines().map(|l| l.to_string()).collect();

    // 1. Set Quality: +20% in the properties section (before explicit mods)
    if needs_q20 {
        lines.retain(|l| !l.trim().starts_with("Quality:"));
        if let Some(first_sep) = lines.iter().position(|l| l.trim() == "--------") {
            lines.insert(first_sep + 1, "Quality: +20% (augmented)".to_string());
        } else {
            let insert_at = lines.len().min(4);
            lines.insert(insert_at, "--------".to_string());
            lines.insert(insert_at + 1, "Quality: +20% (augmented)".to_string());
        }
    }

    // 2. Fill empty sockets with Perfect Iron Runes (+20% local phys or +20% local defences).
    // PoB 2's Item:ParseRaw infers socketed runes by matching each summed `(rune)` line
    // against data.itemMods.Runes via findRuneCombination(), so we combine identical Iron Rune
    // lines into a single summed percentage line just like PoE 2's in-game clipboard format.
    if empty_sockets > 0 {
        let (rune_stat_needle, rune_stat_text) = match pot_class {
            PotentialClass::MartialWeapon => (
                "increased physical damage",
                "increased Physical Damage",
            ),
            PotentialClass::ArmourOrOffhand => (
                "increased armour, evasion and energy shield",
                "increased Armour, Evasion and Energy Shield",
            ),
        };
        let bonus_pct = empty_sockets * 20;

        // If an Iron Rune line already exists, add bonus_pct into it in-place
        let existing_idx = lines.iter().position(|l| {
            let t = l.trim();
            t.ends_with("(rune)")
                && !t.starts_with("Bonded:")
                && t.to_lowercase().contains(rune_stat_needle)
        });

        if let Some(idx) = existing_idx {
            let cur_val = parse_leading_f64(lines[idx].trim()).unwrap_or(0.0).round() as i64;
            lines[idx] = format!("{}% {} (rune)", cur_val + bonus_pct, rune_stat_text);
        } else {
            let new_rune_line = format!("{bonus_pct}% {rune_stat_text} (rune)");
            if let Some(last_rune_idx) = lines.iter().rposition(|l| l.trim().ends_with("(rune)")) {
                lines.insert(last_rune_idx + 1, new_rune_line);
            } else {
                // Insert a dedicated rune section right after Item Level (or Sockets) section,
                // matching PoE 2's native clipboard section order so PoB 2's gameModeStage stays exact.
                let anchor = lines
                    .iter()
                    .position(|l| l.trim().starts_with("Item Level:"))
                    .or_else(|| lines.iter().position(|l| l.trim().starts_with("Sockets:")));
                if let Some(anchor_idx) = anchor {
                    if let Some(rel_sep) = lines[anchor_idx + 1..]
                        .iter()
                        .position(|l| l.trim() == "--------")
                    {
                        let sep_idx = anchor_idx + 1 + rel_sep;
                        lines.insert(sep_idx + 1, new_rune_line);
                        lines.insert(sep_idx + 2, "--------".to_string());
                    } else {
                        lines.push("--------".to_string());
                        lines.push(new_rune_line);
                    }
                } else {
                    lines.push("--------".to_string());
                    lines.push(new_rune_line);
                }
            }
        }
    }

    Some((lines.join("\n"), label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_poe_item_filters_non_equippable_classes_and_allows_waystones() {
        assert!(!is_poe_item(
            "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n"
        ));
        assert!(!is_poe_item(
            "Item Class: Skill Gems\nRarity: Gem\nShield Wall\n"
        ));
        assert!(is_poe_item(
            "Item Class: Waystones\nRarity: Rare\nDoom Waystone\nWaystone (Tier 15)\n"
        ));
        assert!(is_poe_item(
            "Item Class: Talismans\nRarity: Rare\nFeral Talisman\n"
        ));
        assert!(is_poe_item(
            "Item Class: Shields\nRarity: Rare\nBraced Tower Shield\n"
        ));
    }

    #[test]
    fn normalize_item_potential_weapon_q20_and_two_iron_runes() {
        let raw = r#"Item Class: Two Hand Maces
Rarity: Rare
Doom Maul
Cultist Greathammer
--------
Physical Damage: 120-210
Attacks per Second: 1.15
--------
Requirements:
Level: 65
Str: 150
--------
Sockets: S S
--------
Item Level: 75
--------
120% increased Physical Damage
+30 to Strength"#;

        let (norm, label) = normalize_item_potential(raw).expect("should normalize");
        assert_eq!(label, "Q20 + 2× Iron Rune");
        assert!(norm.contains("Quality: +20% (augmented)"));
        assert!(norm.contains("40% increased Physical Damage (rune)"));
        // Rune section must come after Item Level and before explicit mods
        let ilvl_pos = norm.find("Item Level: 75").unwrap();
        let rune_pos = norm.find("40% increased Physical Damage (rune)").unwrap();
        let exp_pos = norm.find("120% increased Physical Damage").unwrap();
        assert!(ilvl_pos < rune_pos && rune_pos < exp_pos);
    }

    #[test]
    fn normalize_item_potential_merges_existing_iron_rune_and_skips_full() {
        let one_rune = r#"Item Class: One Hand Maces
Rarity: Rare
Iron Fist
Warpick
--------
Quality: +20% (augmented)
Physical Damage: 80-120
--------
Sockets: S S
--------
Item Level: 70
--------
20% increased Physical Damage (rune)
--------
80% increased Physical Damage"#;

        let (norm, label) = normalize_item_potential(one_rune).expect("should fill 1 empty socket");
        assert_eq!(label, "+1× Iron Rune");
        assert!(norm.contains("40% increased Physical Damage (rune)"));
        // Re-running on already Q20 + 2x Iron Rune returns None
        assert!(normalize_item_potential(&norm).is_none());
    }

    #[test]
    fn normalize_item_potential_shield_q20_and_skips_corrupted_or_jewelry() {
        let shield = r#"Item Class: Shields
Rarity: Rare
Bastion Wall
Tower Shield
--------
Armour: 300
--------
Item Level: 72
--------
+90 to maximum Life"#;
        let (norm, label) = normalize_item_potential(shield).expect("should add Q20");
        assert_eq!(label, "Q20");
        assert!(norm.contains("Quality: +20% (augmented)"));

        let corrupted_shield = format!("{shield}\n--------\nCorrupted");
        assert!(normalize_item_potential(&corrupted_shield).is_none());

        let unid_shield = format!("{shield}\n--------\nUnidentified");
        assert!(normalize_item_potential(&unid_shield).is_none());

        let ring = "Item Class: Rings\nRarity: Rare\nBand\nIron Ring\n--------\n+50 to maximum Life";
        assert!(normalize_item_potential(ring).is_none());

        let waystone = "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\nWaystone Tier: 15";
        assert!(normalize_item_potential(waystone).is_none());
    }

    #[test]
    fn estimate_used_rune_sockets_counts_summed_non_iron_runes() {
        let armour_two_fire = r#"Item Class: Body Armours
Rarity: Rare
Ember Plate
Steel Plate
--------
Quality: +20% (augmented)
Armour: 420
--------
Sockets: S S
--------
Item Level: 75
--------
+24% to Fire Resistance (rune)
--------
+100 to maximum Life"#;

        assert_eq!(estimate_used_rune_sockets(armour_two_fire, 2), 2);
        // Already Q20 with 2/2 sockets filled by 2x Fire Resistance runes -> no phantom Iron Rune!
        assert!(normalize_item_potential(armour_two_fire).is_none());

        // Same item at Q0 should only normalize Q20, NOT inject "+1x Iron Rune"
        let armour_q0 = armour_two_fire.replace("Quality: +20% (augmented)\n", "");
        let (norm, label) = normalize_item_potential(&armour_q0).expect("should add Q20 only");
        assert_eq!(label, "Q20");
        assert!(!norm.contains("increased Armour, Evasion and Energy Shield (rune)"));

        // Summed life/chaos/flat damage runes also count as 2 sockets
        let two_life = "Sockets: S S\n+50 to maximum Life (rune)";
        assert_eq!(estimate_used_rune_sockets(two_life, 2), 2);
        let two_chaos = "Sockets: S S\n+14% to Chaos Resistance (rune)";
        assert_eq!(estimate_used_rune_sockets(two_chaos, 2), 2);
        let two_fire_dmg = "Sockets: S S\nAdds 14 to 22 Fire Damage (rune)";
        assert_eq!(estimate_used_rune_sockets(two_fire_dmg, 2), 2);
        // Single 12% Fire Res rune only occupies 1 socket
        let one_fire = "Sockets: S S\n+12% to Fire Resistance (rune)";
        assert_eq!(estimate_used_rune_sockets(one_fire, 2), 1);
    }
}
