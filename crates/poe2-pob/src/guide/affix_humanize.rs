use std::collections::HashMap;

fn parse_explicit_level_range(low: &str) -> Option<(i64, i64)> {
    let norm = low.replace(['\u{2013}', '\u{2014}'], "-");
    let bytes = norm.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start_a = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let end_a = i;

        // Ignore decimal / patch numbers like "0.2" or "0.2.1"
        if start_a >= 2 && bytes[start_a - 1] == b'.' && bytes[start_a - 2].is_ascii_digit() {
            continue;
        }
        if end_a < len
            && bytes[end_a] == b'.'
            && end_a + 1 < len
            && bytes[end_a + 1].is_ascii_digit()
        {
            continue;
        }

        // Check immediately attached word (e.g. "lv22", "t1", "v2")
        let mut explicit_level = false;
        let mut excluded = false;
        if start_a > 0 && bytes[start_a - 1].is_ascii_alphabetic() {
            let mut w_start = start_a;
            while w_start > 0 && bytes[w_start - 1].is_ascii_alphabetic() {
                w_start -= 1;
            }
            let attached = &norm[w_start..start_a];
            if matches!(attached, "lv" | "lvl" | "level" | "levels") {
                explicit_level = true;
            } else {
                // Rejects "t1-15", "t1-t15", "v1-2", "a1-3", etc.
                continue;
            }
        } else {
            // Inspect preceding word (skipping spaces, brackets, colons, trailing dots like "lv.")
            let mut p = start_a;
            while p > 0
                && (bytes[p - 1].is_ascii_whitespace()
                    || matches!(bytes[p - 1], b'(' | b'[' | b':' | b'.'))
            {
                p -= 1;
            }
            let w_end = p;
            while p > 0 && bytes[p - 1].is_ascii_alphabetic() {
                p -= 1;
            }
            let prev_word = &norm[p..w_end];
            if matches!(prev_word, "lv" | "lvl" | "level" | "levels") {
                explicit_level = true;
            } else if matches!(
                prev_word,
                "act"
                    | "acts"
                    | "tier"
                    | "tiers"
                    | "t"
                    | "patch"
                    | "v"
                    | "ver"
                    | "version"
                    | "poe"
                    | "stage"
                    | "phase"
                    | "step"
                    | "part"
                    | "chapter"
                    | "set"
                    | "waystone"
                    | "waystones"
                    | "map"
                    | "maps"
            ) {
                excluded = true;
            }
        }
        if excluded {
            continue;
        }

        // Separator between num1 and num2: "-" (with optional spaces) or " to " with explicit level prefix
        let mut sep = end_a;
        while sep < len && bytes[sep].is_ascii_whitespace() {
            sep += 1;
        }
        let start_b = if sep < len && bytes[sep] == b'-' {
            sep += 1;
            while sep < len && bytes[sep].is_ascii_whitespace() {
                sep += 1;
            }
            sep
        } else if explicit_level
            && norm[sep..].starts_with("to")
            && sep + 2 < len
            && bytes[sep + 2].is_ascii_whitespace()
        {
            sep += 2;
            while sep < len && bytes[sep].is_ascii_whitespace() {
                sep += 1;
            }
            sep
        } else {
            continue;
        };

        if start_b >= len || !bytes[start_b].is_ascii_digit() {
            continue;
        }
        let mut end_b = start_b;
        while end_b < len && bytes[end_b].is_ascii_digit() {
            end_b += 1;
        }
        if end_b < len
            && ((bytes[end_b] == b'.' && end_b + 1 < len && bytes[end_b + 1].is_ascii_digit())
                || bytes[end_b].is_ascii_alphabetic())
        {
            continue;
        }

        // Exclude currency / budget / passive-point ranges like "10-20 Div", "50-100 Ex", "5-15 Chaos".
        if !explicit_level {
            let mut f = end_b;
            while f < len && (bytes[f].is_ascii_whitespace() || bytes[f] == b'+') {
                f += 1;
            }
            let fw_start = f;
            while f < len && bytes[f].is_ascii_alphabetic() {
                f += 1;
            }
            let next_word = &norm[fw_start..f];
            if matches!(
                next_word,
                "d" | "div"
                    | "divs"
                    | "divine"
                    | "divines"
                    | "ex"
                    | "exalt"
                    | "exalts"
                    | "exalted"
                    | "c"
                    | "chaos"
                    | "mir"
                    | "mirror"
                    | "mirrors"
                    | "alch"
                    | "alchs"
                    | "budget"
                    | "pts"
                    | "points"
                    | "passives"
            ) {
                continue;
            }
        }

        if let (Ok(a), Ok(b)) = (
            norm[start_a..end_a].parse::<i64>(),
            norm[start_b..end_b].parse::<i64>(),
        ) && (1..=100).contains(&a)
            && a < b
            && b <= 100
        {
            return Some((a, b));
        }
    }
    None
}

pub(super) fn infer_stage_level_range(name: &str, idx: usize, total: usize) -> (i64, i64) {
    let low = name.to_lowercase();
    if let Some(range) = parse_explicit_level_range(&low) {
        return range;
    }
    // Check "cruel" BEFORE "act 1-3" / "act 1..3" so "Act 1-3 Cruel" / "Act 1 Cruel" map to Cruel levels!
    if low.contains("cruel") {
        if low.contains("act 1-3")
            || low.contains("acts 1-3")
            || low.contains("act 1 - 3")
            || low.contains("act 1 to 3")
        {
            return (43, 64);
        }
        if low.contains("act 1") || low.contains("act1") {
            return (43, 52);
        }
        if low.contains("act 2") || low.contains("act2") {
            return (53, 58);
        }
        if low.contains("act 3")
            || low.contains("act3")
            || low.contains("act 6")
            || low.contains("act6")
        {
            return (59, 64);
        }
        return (43, 64);
    }
    // Check multi-act ranges (e.g. "Act 1-3 Campaign") before single-act labels.
    if low.contains("act 1-3")
        || low.contains("acts 1-3")
        || low.contains("act 1 - 3")
        || low.contains("act 1 to 3")
    {
        return (1, 42);
    }
    if low.contains("act 4-6") || low.contains("acts 4-6") || low.contains("act 4 - 6") {
        return (43, 64);
    }
    // Distinct non-overlapping Act & Endgame progression bands (aligned with poe2_build_stage_rank_and_levels).
    if low.contains("act 1") || low.contains("act1") {
        return (1, 15);
    }
    if low.contains("act 2") || low.contains("act2") {
        return (16, 28);
    }
    if low.contains("act 3") || low.contains("act3") {
        return (29, 42);
    }
    if low.contains("act 4") || low.contains("act4") {
        return (43, 52);
    }
    if low.contains("act 5") || low.contains("act5") {
        return (53, 58);
    }
    if low.contains("act 6") || low.contains("act6") {
        return (59, 64);
    }
    if low.contains("early endgame")
        || low.contains("starter endgame")
        || low.contains("pre endgame")
        || low.contains("pre-endgame")
        || low.contains("white map")
        || low.contains("early map")
    {
        return (65, 74);
    }
    if low.contains("pinnacle")
        || low.contains("uber")
        || low.contains("high budget")
        || low.contains("min-max")
        || low.contains("minmax")
    {
        return (91, 100);
    }
    if low.contains("midgame")
        || low.contains("mid-game")
        || low.contains("mid endgame")
        || low.contains("mid-endgame")
        || low.contains("mid budget")
        || low.contains("yellow map")
        || has_word(&low, "mid")
    {
        return (83, 90);
    }
    if low.contains("endgame") || low.contains("t15") || low.contains("t16") {
        return (65, 100);
    }
    if low.contains("campaign") {
        return (22, 64);
    }
    if low.contains("swap") {
        return (75, 82);
    }
    if idx == 0 && total > 1 {
        return (1, 21);
    }
    if total > 1 && idx + 1 == total {
        return (65, 100);
    }
    (1, 100)
}

pub(super) fn normalize_maxroll_slot(slot: &str) -> String {
    match slot {
        "Helm" | "Helm1" | "Helmet" => "Helmet",
        "BodyArmour" | "BodyArmour1" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" | "Weapon2" => "Weapon 1",
        "Offhand" | "Offhand1" | "Offhand2" | "Weapon 2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring3" | "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Amulet" | "Amulet1" => "Amulet",
        "Belt" | "Belt1" => "Belt",
        "Gloves" | "Gloves1" => "Gloves",
        "Boots" | "Boots1" => "Boots",
        s if s.starts_with("Jewel") => "Jewel",
        other => other,
    }
    .to_string()
}

#[inline]
pub(super) fn normalize_pob_slot_str(slot: &str) -> &str {
    match slot {
        "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Weapon 1 Swap" | "Weapon 1 Set 3" => "Weapon 1",
        "Weapon 2 Swap" | "Weapon 2 Set 3" => "Weapon 2",
        s if s.starts_with("Jewel") => "Jewel",
        other => other,
    }
}

pub fn normalize_pob_slot(slot: &str) -> String {
    normalize_pob_slot_str(slot).to_string()
}

pub(super) fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

fn is_minion_mod_line(m: &str) -> bool {
    m.starts_with("minions ")
        || m.contains("minions have ")
        || m.contains("minions gain ")
        || m.contains("minions deal ")
        || m.contains("minions take ")
}

fn is_enemy_or_penetration_res_line(m: &str) -> bool {
    m.contains("penetrates")
        || m.contains("penetrate ")
        || m.contains("enemies have -")
        || (m.contains("enemies ") && m.contains("resistance"))
        || (m.contains("enemy ") && m.contains("resistance"))
        || (m.contains("ignore ") && m.contains("resistance"))
        || is_minion_mod_line(m)
}

pub(super) const RES_FIRE: u8 = 1 << 0;
pub(super) const RES_COLD: u8 = 1 << 1;
pub(super) const RES_LIGHT: u8 = 1 << 2;
pub(super) const RES_CHAOS: u8 = 1 << 3;
pub(super) const RES_ALL_ELE: u8 = 1 << 4;

pub(super) fn extract_resist_mask(m: &str) -> u8 {
    if !m.contains("resistance") || is_enemy_or_penetration_res_line(m) {
        return 0;
    }
    if m.contains("all elemental resistance") || m.contains("all maximum elemental resistance") {
        return RES_ALL_ELE;
    }
    let mut mask = 0u8;
    let mut cursor = m;
    while let Some(pos) = cursor.find("resistance") {
        let before = &cursor[..pos];
        let clause = before
            .rsplit_once(',')
            .or_else(|| before.rsplit_once(';'))
            .map_or(before, |(_, tail)| tail);
        let clause = clause.rsplit_once(" to ").map_or(clause, |(_, tail)| tail);
        if has_word(clause, "fire") {
            mask |= RES_FIRE;
        }
        if has_word(clause, "cold") {
            mask |= RES_COLD;
        }
        if has_word(clause, "lightning") {
            mask |= RES_LIGHT;
        }
        if has_word(clause, "chaos") {
            mask |= RES_CHAOS;
        }
        if has_word(clause, "elemental") && mask == 0 {
            mask |= RES_ALL_ELE;
        }
        cursor = &cursor[pos + "resistance".len()..];
    }
    mask
}

fn resist_mask_to_stack(mask: u8) -> ([&'static str; 4], usize) {
    let mut out = [""; 4];
    let mut len = 0usize;
    if mask == RES_ALL_ELE {
        out[0] = "Elemental Resistances";
        return (out, 1);
    }
    for (bit, label) in [
        (RES_FIRE, "Fire Resistance"),
        (RES_COLD, "Cold Resistance"),
        (RES_LIGHT, "Lightning Resistance"),
        (RES_CHAOS, "Chaos Resistance"),
    ] {
        if (mask & bit) != 0 {
            out[len] = label;
            len += 1;
        }
    }
    if len == 0 && (mask & RES_ALL_ELE) != 0 {
        out[0] = "Elemental Resistances";
        len = 1;
    }
    (out, len)
}

pub(super) fn line_is_armour_mod(m: &str) -> bool {
    m.contains("armour")
        && !m.contains("armour break")
        && !(m.contains("break") && m.contains("armour"))
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

pub(super) fn line_is_block_chance_mod(m: &str) -> bool {
    m.contains("block")
        && !m.contains("stun and block recovery")
        && !m.contains("block recovery")
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

pub(super) fn line_is_crit_chance_mod(m: &str) -> bool {
    (m.contains("critical hit chance")
        || m.contains("critical strike chance")
        || m.contains("critical spell chance"))
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

pub(super) fn line_is_crit_damage_mod(m: &str) -> bool {
    (m.contains("critical damage") || m.contains("critical strike multiplier"))
        && !m.contains("damage from critical")
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

pub(super) fn line_is_stun_mod(m: &str) -> bool {
    m.contains("stun") && !m.contains("stun and block recovery") && !m.contains("block recovery")
}

pub(super) fn line_is_skill_level_mod(m: &str) -> bool {
    m.contains("level of all")
        || (m.contains("to level of") && (m.contains("skill") || m.contains("gem")))
}

pub(super) fn classify_skill_level_tag(m: &str) -> &'static str {
    if m.contains("melee") {
        "+Melee Skill Levels"
    } else if m.contains("spell") {
        "+Spell Skill Levels"
    } else if m.contains("minion") {
        "+Minion Skill Levels"
    } else if m.contains("projectile") {
        "+Projectile Skill Levels"
    } else {
        "+Skill Levels"
    }
}

pub(super) fn line_is_dot_damage_mod(m: &str) -> bool {
    m.contains("damage over time")
        || (m.contains("bleed") && m.contains("damage"))
        || (m.contains("bleeding") && m.contains("damage"))
        || (m.contains("poison") && m.contains("damage"))
        || (m.contains("ignite") && m.contains("damage"))
        || (m.contains("magnitude of")
            && (m.contains("bleed")
                || m.contains("poison")
                || m.contains("ignite")
                || m.contains("ailment")))
}

pub(super) fn line_is_gain_extra_damage_mod(m: &str) -> bool {
    m.contains("gain ") && m.contains("as extra ") && m.contains("damage")
}

pub(super) fn humanize_pob_mod_lower_stack(m: &str) -> ([&'static str; 6], usize) {
    let mut out = [""; 6];
    let mut len = 0usize;
    if m.is_empty() || m.starts_with('-') || m.starts_with('{') {
        return (out, 0);
    }
    if m.starts_with("rarity:")
        || m.starts_with("item class:")
        || m.starts_with("item level:")
        || m.starts_with("levelreq:")
        || m.starts_with("implicits:")
        || m.starts_with("sockets:")
        || m.starts_with("quality:")
        || m.starts_with("requires ")
        || m.starts_with("unique id:")
        || m.starts_with("crafted:")
    {
        return (out, 0);
    }

    // Minion-scoped lines (e.g. "Minions have +20% to all Elemental Resistances") must NEVER
    // pollute player resistances or defenses; map offensive minion lines to Minion Damage.
    if is_minion_mod_line(m) {
        if m.contains("damage") || m.contains("attack and cast speed") || m.contains("attack speed")
        {
            out[0] = "Minion Damage";
            return (out, 1);
        }
        return (out, 0);
    }

    let mut push = |tag: &'static str| {
        if len < out.len() && !out[..len].contains(&tag) {
            out[len] = tag;
            len += 1;
        }
    };

    let res_mask = extract_resist_mask(m);
    if res_mask != 0 {
        let (res_tags, res_len) = resist_mask_to_stack(res_mask);
        for &t in &res_tags[..res_len] {
            push(t);
        }
    } else if m.contains("resistance") && is_enemy_or_penetration_res_line(m) {
        return (out, 0);
    }

    if line_is_skill_level_mod(m) {
        push(classify_skill_level_tag(m));
    }
    if m.contains("maximum life") {
        push("Maximum Life");
    }
    if m.contains("maximum mana") {
        push("Maximum Mana");
    }
    let is_armour_to_ele = line_is_armour_mod(m) && m.contains("elemental");
    if is_armour_to_ele {
        push("Armour applies to Ele");
    } else if line_is_armour_mod(m) {
        push("Armour");
    }
    if line_is_block_chance_mod(m) {
        push("Block Chance");
    }
    if m.contains("deflect") {
        push("Deflection");
    }
    if m.contains("movement speed") {
        push("Movement Speed");
    }
    if m.contains("spirit") {
        push("Spirit");
    }
    if m.contains("charm slot") {
        push("Charm Slots");
    }
    if m.contains("energy shield") {
        push("Energy Shield");
    }
    if m.contains("evasion") {
        push("Evasion");
    }
    if m.contains("attack and cast speed") {
        push("Attack Speed");
        push("Cast Speed");
    } else {
        if m.contains("attack speed") || m.contains("skill speed") {
            push("Attack Speed");
        }
        if m.contains("cast speed") {
            push("Cast Speed");
        }
    }
    if m.contains("cooldown recovery") {
        push("Cooldown Recovery");
    }
    if m.contains("projectile speed") {
        push("Projectile Speed");
    }
    if line_is_crit_damage_mod(m) {
        push("Critical Damage");
    }
    if line_is_crit_chance_mod(m) {
        push("Critical Chance");
    }
    if m.contains("accuracy") {
        push("Accuracy");
    }
    if m.contains("recoup") {
        push("Recoup");
    }
    let is_leech_line = m.contains("leech");
    if is_leech_line && m.contains("life") {
        push("Life Leech");
    }
    if is_leech_line && m.contains("mana") {
        push("Mana Leech");
    }
    let is_gain_extra = line_is_gain_extra_damage_mod(m);
    if m.contains("spell damage") {
        push("Spell Damage");
    }
    if m.contains("minion") && m.contains("damage") {
        push("Minion Damage");
    }
    if line_is_dot_damage_mod(m) {
        push("Damage over Time");
    }
    if is_gain_extra {
        push("Gain Extra Damage");
    }
    if !is_leech_line && !is_gain_extra && m.contains("physical damage") {
        push("Physical Damage");
    }
    if !is_leech_line
        && !is_gain_extra
        && !is_armour_to_ele
        && (m.contains("fire damage")
            || m.contains("cold damage")
            || m.contains("lightning damage")
            || m.contains("elemental damage"))
    {
        push("Elemental Damage");
    }
    if m.contains("all attributes") {
        push("All Attributes");
    }
    if m.contains("strength") {
        push("Strength");
    }
    if m.contains("dexterity") {
        push("Dexterity");
    }
    if m.contains("intelligence") {
        push("Intelligence");
    }
    if m.contains("light radius") {
        push("Light Radius");
    }
    if (m.contains("regenerate") || m.contains("life regeneration")) && m.contains("life") {
        push("Life Regen");
    }
    if m.contains("mana regeneration") || (m.contains("regenerate") && m.contains("mana")) {
        push("Mana Regen");
    }
    if m.contains("rarity of items") {
        push("Item Rarity");
    }
    if m.contains("area of effect") {
        push("Area of Effect");
    }
    if m.contains("thorns") {
        push("Thorns");
    }
    if line_is_stun_mod(m) {
        push("Stun");
    }
    (out, len)
}

pub(super) fn push_unique_affix(dst: &mut Vec<String>, label: &str) {
    if !dst.iter().any(|x| x == label) {
        dst.push(label.to_string());
    }
}

fn ring_affix_priority(tag: &str) -> i32 {
    if tag.starts_with("Unique: ") {
        100
    } else {
        match tag {
            "Maximum Life" => 95,
            "Elemental Resistances" | "Chaos Resistance" => 90,
            "Fire Resistance" | "Cold Resistance" | "Lightning Resistance" => 84,
            "+Skill Levels"
            | "+Melee Skill Levels"
            | "+Spell Skill Levels"
            | "+Minion Skill Levels"
            | "+Projectile Skill Levels"
            | "Spirit" => 88,
            "Attack Speed" | "Cast Speed" | "Critical Chance" | "Critical Damage" => 82,
            "Physical Damage" | "Elemental Damage" | "Spell Damage" | "Minion Damage"
            | "Damage over Time" | "Gain Extra Damage" => 80,
            "Energy Shield" => 76,
            "Life Leech" | "Mana Leech" | "Life Regen" | "Mana Regen" | "Recoup" => 72,
            "All Attributes" | "Strength" | "Dexterity" | "Intelligence" | "Accuracy" => 68,
            "Maximum Mana" | "Item Rarity" => 62,
            "Armour" | "Evasion" => 40,
            _ => 50,
        }
    }
}

/// Merges `Ring 1` / `Ring 2` / `Ring 3` affix lists into a focused <= 6-affix `Ring` priority
/// list, preferring shared affixes across both rings and stripping stray single-ring defense noise
/// (e.g. a lone `Evasion` line on one ring in a pure Armour build).
pub(super) fn merge_ring_affixes(
    ring_lists: &[Vec<String>],
    other_slots: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    if ring_lists.is_empty() {
        return Vec::new();
    }
    let count_defense_across_armour = |def_tag: &str| -> usize {
        ["Helmet", "Body Armour", "Gloves", "Boots", "Weapon 2"]
            .iter()
            .filter(|&&slot| {
                other_slots
                    .get(slot)
                    .is_some_and(|v| v.iter().any(|s| s == def_tag))
            })
            .count()
    };
    let armour_slots = count_defense_across_armour("Armour");
    let evasion_slots = count_defense_across_armour("Evasion");
    let es_slots = count_defense_across_armour("Energy Shield");

    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut seq = 0usize;
    for ring in ring_lists {
        for tag in ring {
            let e = counts.entry(tag.as_str()).or_insert((0, seq));
            e.0 += 1;
            seq += 1;
        }
    }

    let multi_ring = ring_lists.len() >= 2;
    let mut scored: Vec<(&str, usize, i32, usize)> = counts
        .into_iter()
        .filter(|&(tag, (cnt, _))| {
            // Drop single-ring off-archetype defense noise when non-ring armour clearly uses a different defense.
            if cnt == 1 {
                if tag == "Evasion" && evasion_slots == 0 && (armour_slots >= 2 || es_slots >= 2) {
                    return false;
                }
                if tag == "Armour" && armour_slots == 0 && (evasion_slots >= 2 || es_slots >= 2) {
                    return false;
                }
                if tag == "Energy Shield"
                    && es_slots == 0
                    && (armour_slots >= 2 || evasion_slots >= 2)
                {
                    return false;
                }
            }
            true
        })
        .map(|(tag, (cnt, first_idx))| {
            let shared_bonus = if multi_ring && cnt >= 2 { 1 } else { 0 };
            (tag, shared_bonus, ring_affix_priority(tag), first_idx)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    scored.truncate(6);
    scored
        .into_iter()
        .map(|(tag, _, _, _)| tag.to_string())
        .collect()
}
