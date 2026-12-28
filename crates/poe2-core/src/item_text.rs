//! Shared Path of Exile 2 item text, header/slot mapping, modifier cleaning, and numeric parsing helpers.
//!
//! Used across pricing (`poe2-price`), crafting (`poe2-craft`), endgame maps (`poe2-maps`),
//! Path of Building (`poe2-pob`), and the overlay HUD. Keeping these primitives in one module
//! guarantees consistent bracket stripping, tag removal, category mapping, and UTF-8-safe
//! slicing across every parser path.

use crate::text::contains_ascii_ci;
pub use crate::text::strip_ascii_suffix_ci;
use crate::types::{ItemHeader, ItemRarity};
use std::borrow::Cow;

/// Trailing PoE 2 modifier source tags stripped by `clean_mod_line_fast` and `clean_mod_multiline`.
pub const MOD_TAG_SUFFIXES: [&str; 12] = [
    "(implicit)",
    "(fractured)",
    "(forgemarked)",
    "(desecrated)",
    "(enchant)",
    "(rune)",
    "(crafted)",
    "(augmented)",
    "(unmet)",
    "(scourged)",
    "(mutated)",
    "(unscalable)",
];

/// Returns `true` iff `inside` (the trimmed content inside `(...)`) is a PoE 2 `Alt+Ctrl+C`
/// numeric roll range `(lo-hi)` / `(-10--5)` or fixed single-number annotation `(3)` / `(35)`.
/// Strictly rejects prose parentheticals such as `(if you've Killed Recently)` or `(Tier 1)`.
#[inline]
fn is_numeric_paren_annotation(inside: &str) -> bool {
    if inside.is_empty() || !inside.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    let is_range = inside.contains('-')
        && inside
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b' '));
    let is_fixed_num = inside.parse::<f64>().is_ok_and(f64::is_finite);
    is_range || is_fixed_num
}

/// Zero-allocation PoE 2 clipboard item header parser returning `(item_class, rarity, name, base)`.
#[inline]
pub fn parse_item_header_slices(item_text: &str) -> (&str, &str, &str, &str) {
    let mut lines = item_text
        .trim_start()
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .peekable();
    let mut item_class = "";
    let mut rarity = "";
    let mut name = "";
    let mut base = "";
    if let Some(&first) = lines.peek()
        && first.starts_with("Item Class:")
    {
        if let Some((_, v)) = first.split_once(':') {
            item_class = v.trim();
        }
        lines.next();
    }
    if let Some(&next) = lines.peek()
        && next.starts_with("Rarity:")
    {
        if let Some((_, v)) = next.split_once(':') {
            rarity = v.trim();
        }
        lines.next();
    }
    if let Some(&next) = lines.peek()
        && !next.starts_with("--------")
    {
        name = next;
        lines.next();
    }
    if let Some(&next) = lines.peek()
        && !next.starts_with("--------")
    {
        base = next;
    }
    (item_class, rarity, name, base)
}

/// Parses a PoE 2 clipboard item header into an owned [`ItemHeader`].
pub fn parse_item_header(item_text: &str) -> ItemHeader {
    let (item_class, rarity, name, base) = parse_item_header_slices(item_text);
    ItemHeader {
        item_class: item_class.to_string(),
        rarity: if rarity.is_empty() {
            ItemRarity::default()
        } else {
            ItemRarity::from_str_lossy(rarity)
        },
        name: name.to_string(),
        base: base.to_string(),
    }
}

/// Parses `Stack Size: 14/20` (or `Stack Size: 1,250/5,000`) from PoE 2 clipboard text
/// with zero heap allocations.
pub fn parse_stack_size(raw_text: &str) -> Option<u64> {
    for raw in raw_text.lines() {
        let l = raw.trim();
        if let Some(rest) = l.strip_prefix("Stack Size:") {
            let num_part = rest.trim().split('/').next().unwrap_or("").trim();
            let mut acc: u64 = 0;
            let mut any_digit = false;
            let mut overflow = false;
            for b in num_part.bytes() {
                if b.is_ascii_digit() {
                    any_digit = true;
                    match acc
                        .checked_mul(10)
                        .and_then(|v| v.checked_add((b - b'0') as u64))
                    {
                        Some(next) => acc = next,
                        None => {
                            overflow = true;
                            break;
                        }
                    }
                }
            }
            if any_digit && !overflow && acc > 0 {
                return Some(acc);
            }
        }
    }
    None
}

/// Maps a PoB 2 equipment slot or item type (plus optional PoB `base.subType`) into its
/// official GGG Trade2 category slug. Routes `Staff + Warstaff -> weapon.warstaff` and
/// `Shield + Evasion/Buckler -> armour.buckler` without breaking Targes (`Armour/Evasion`).
pub fn slot_to_trade2_category_with_subtype(slot: &str, sub_type: Option<&str>) -> &'static str {
    if let Some(st) = sub_type.map(str::trim).filter(|s| !s.is_empty()) {
        let s_low = slot.trim().to_ascii_lowercase();
        let st_low = st.to_ascii_lowercase();
        if (s_low == "staff" || s_low == "staves" || s_low == "weapon.staff")
            && (st_low.contains("warsta") || st_low.contains("quartersta"))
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
        "weapon.warstaff"
        | "weapon.quarterstaff"
        | "Quarterstaff"
        | "Quarterstaves"
        | "Warstaff"
        | "Warstaves" => {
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
        if low.contains("quartersta") || low.contains("warsta") {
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
    } else if low.contains("quartersta") || low.contains("warsta") {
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

/// Maps a PoE 2 `Item Class:` string to the official GGG Trade2 category slug.
pub fn map_item_class_to_category(item_class: &str) -> &'static str {
    let s = item_class.trim();
    if s.is_empty() {
        return "";
    }
    // Fast exact path for standard PoE 2 English Item Class strings (zero scan).
    match s {
        "Body Armours" => return "armour.chest",
        "Helmets" => return "armour.helmet",
        "Gloves" => return "armour.gloves",
        "Boots" => return "armour.boots",
        "Bucklers" => return "armour.buckler",
        "Shields" => return "armour.shield",
        "Foci" => return "armour.focus",
        "Quivers" => return "armour.quiver",
        "Rings" => return "accessory.ring",
        "Amulets" => return "accessory.amulet",
        "Belts" => return "accessory.belt",
        "Two Hand Maces" => return "weapon.twomace",
        "One Hand Maces" => return "weapon.onemace",
        "Two Hand Axes" => return "weapon.twoaxe",
        "One Hand Axes" => return "weapon.oneaxe",
        "Two Hand Swords" => return "weapon.twosword",
        "One Hand Swords" => return "weapon.onesword",
        "Crossbows" => return "weapon.crossbow",
        "Bows" => return "weapon.bow",
        "Quarterstaves" | "Warstaves" => return "weapon.warstaff",
        "Wands" => return "weapon.wand",
        "Sceptres" => return "weapon.sceptre",
        "Staves" => return "weapon.staff",
        "Spears" => return "weapon.spear",
        "Flails" => return "weapon.flail",
        "Daggers" => return "weapon.dagger",
        "Claws" => return "weapon.claw",
        "Talismans" => return "weapon.talisman",
        "Jewels" => return "jewel",
        "Waystones" => return "map.waystone",
        "Stackable Currency" => return "currency",
        _ => {}
    }
    if contains_ascii_ci(s, "body armour") {
        return "armour.chest";
    }
    if contains_ascii_ci(s, "helmet") {
        return "armour.helmet";
    }
    if contains_ascii_ci(s, "glove") {
        return "armour.gloves";
    }
    if contains_ascii_ci(s, "boot") {
        return "armour.boots";
    }
    if contains_ascii_ci(s, "buckler") {
        return "armour.buckler";
    }
    if contains_ascii_ci(s, "shield") {
        return "armour.shield";
    }
    if contains_ascii_ci(s, "foci") || contains_ascii_ci(s, "focus") {
        return "armour.focus";
    }
    if contains_ascii_ci(s, "quiver") {
        return "armour.quiver";
    }
    if contains_ascii_ci(s, "ring") {
        return "accessory.ring";
    }
    if contains_ascii_ci(s, "amulet") {
        return "accessory.amulet";
    }
    if contains_ascii_ci(s, "belt") {
        return "accessory.belt";
    }
    if contains_ascii_ci(s, "two hand mace") {
        return "weapon.twomace";
    }
    if contains_ascii_ci(s, "one hand mace")
        || s.eq_ignore_ascii_case("maces")
        || s.eq_ignore_ascii_case("mace")
    {
        return "weapon.onemace";
    }
    if contains_ascii_ci(s, "two hand axe") {
        return "weapon.twoaxe";
    }
    if contains_ascii_ci(s, "one hand axe")
        || s.eq_ignore_ascii_case("axes")
        || s.eq_ignore_ascii_case("axe")
    {
        return "weapon.oneaxe";
    }
    if contains_ascii_ci(s, "two hand sword") {
        return "weapon.twosword";
    }
    if contains_ascii_ci(s, "one hand sword")
        || s.eq_ignore_ascii_case("swords")
        || s.eq_ignore_ascii_case("sword")
    {
        return "weapon.onesword";
    }
    if contains_ascii_ci(s, "crossbow") {
        return "weapon.crossbow";
    }
    if contains_ascii_ci(s, "bow") {
        return "weapon.bow";
    }
    if contains_ascii_ci(s, "quartersta") || contains_ascii_ci(s, "warsta") {
        return "weapon.warstaff";
    }
    if contains_ascii_ci(s, "wand") {
        return "weapon.wand";
    }
    if contains_ascii_ci(s, "sceptre") {
        return "weapon.sceptre";
    }
    if contains_ascii_ci(s, "staves") || contains_ascii_ci(s, "staff") {
        return "weapon.staff";
    }
    if contains_ascii_ci(s, "spear") {
        return "weapon.spear";
    }
    if contains_ascii_ci(s, "flail") {
        return "weapon.flail";
    }
    if contains_ascii_ci(s, "dagger") {
        return "weapon.dagger";
    }
    if contains_ascii_ci(s, "claw") {
        return "weapon.claw";
    }
    if contains_ascii_ci(s, "talisman") {
        return "weapon.talisman";
    }
    if contains_ascii_ci(s, "jewel") {
        return "jewel";
    }
    if contains_ascii_ci(s, "waystone") {
        return "map.waystone";
    }
    if contains_ascii_ci(s, "tablet") {
        return "map.tablet";
    }
    if contains_ascii_ci(s, "charm") {
        return "flask.charm";
    }
    if contains_ascii_ci(s, "life flask") {
        return "flask.life";
    }
    if contains_ascii_ci(s, "mana flask") {
        return "flask.mana";
    }
    if contains_ascii_ci(s, "flask") {
        return "flask";
    }
    if contains_ascii_ci(s, "gem") {
        return "gem";
    }
    if contains_ascii_ci(s, "currency") {
        return "currency";
    }
    ""
}

/// Strips PoE 2 trade2 bracket wiki-link markup into `out`:
/// `[Resistances|Fire Resistance]` -> `Fire Resistance`, `[Physical] Damage` -> `Physical Damage`.
pub fn strip_bracket_markup_into(s: &str, out: &mut String) {
    out.clear();
    if !s.contains('[') {
        out.push_str(s);
        return;
    }
    out.reserve(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(']') {
            let inside = &after_open[..close];
            let display = inside.rsplit('|').next().unwrap_or(inside);
            out.push_str(display);
            rest = &after_open[close + 1..];
        } else {
            out.push('[');
            rest = after_open;
        }
    }
    out.push_str(rest);
}

/// Zero-heap stack-backed bracket markup stripper for lines <= 256 bytes (output <= input len).
pub fn strip_bracket_markup_fast<'a>(
    s: &'a str,
    stack: &'a mut [u8; 256],
    heap: &'a mut String,
) -> &'a str {
    if s.len() <= stack.len() {
        let mut len = 0usize;
        let mut rest = s;
        while let Some(open) = rest.find('[') {
            let head = &rest.as_bytes()[..open];
            stack[len..len + head.len()].copy_from_slice(head);
            len += head.len();
            let after_open = &rest[open + 1..];
            if let Some(close) = after_open.find(']') {
                let inside = &after_open[..close];
                let display = inside.rsplit('|').next().unwrap_or(inside).as_bytes();
                stack[len..len + display.len()].copy_from_slice(display);
                len += display.len();
                rest = &after_open[close + 1..];
            } else {
                stack[len] = b'[';
                len += 1;
                rest = after_open;
            }
        }
        let tail = rest.as_bytes();
        stack[len..len + tail.len()].copy_from_slice(tail);
        len += tail.len();
        return std::str::from_utf8(&stack[..len]).unwrap_or("");
    }
    strip_bracket_markup_into(s, heap);
    heap.as_str()
}

/// Strips PoE 2 bracket markup into an owned `String`.
pub fn strip_bracket_markup(s: &str) -> String {
    if !s.contains('[') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    strip_bracket_markup_into(s, &mut out);
    out
}

/// Zero-copy when no `[` is present; otherwise strips PoE 2 bracket markup into an owned `String`.
pub fn strip_bracket_markup_cow(s: &str) -> Cow<'_, str> {
    if !s.contains('[') {
        return Cow::Borrowed(s);
    }
    Cow::Owned(strip_bracket_markup(s))
}

/// Collapses runs of Unicode whitespace into single ASCII spaces and trims leading/trailing space.
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Stack-backed zero-heap mirror of `clean_mod_line` for lines <= 256 bytes.
///
/// Strips PoE 2 `Alt+Ctrl+C` roll ranges `(80-89)` / `(-10--5)`, fixed annotations `+3(3)`,
/// `(unscalable)` markers, trailing tags like `(implicit)`, and bracket markup `[A|B]`.
pub fn clean_mod_line_fast<'a>(
    line: &'a str,
    b_stack: &'a mut [u8; 256],
    c_stack: &'a mut [u8; 256],
    bracket_buf: &'a mut String,
    clean_buf: &'a mut String,
) -> &'a str {
    let trimmed = line.trim();
    let mut s: &str = if trimmed.contains('[') {
        strip_bracket_markup_fast(trimmed, b_stack, bracket_buf)
    } else {
        trimmed
    };
    if s.ends_with(')') {
        loop {
            let mut stripped_any = false;
            for tag in MOD_TAG_SUFFIXES {
                if let Some(prefix) = strip_ascii_suffix_ci(s, tag) {
                    s = prefix.trim_end();
                    stripped_any = true;
                }
            }
            if !stripped_any || !s.ends_with(')') {
                break;
            }
        }
    }
    if !s.contains('(') {
        return s.trim();
    }
    let bytes = s.as_bytes();
    if bytes.len() <= c_stack.len() {
        let mut out_len = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'('
                && let Some(rel_close) = s[i + 1..].find(')')
            {
                let inside = s[i + 1..i + 1 + rel_close].trim();
                let is_unscalable = inside.eq_ignore_ascii_case("unscalable");
                if is_numeric_paren_annotation(inside) || is_unscalable {
                    let next_i = i + rel_close + 2;
                    if is_unscalable
                        && out_len > 0
                        && c_stack[out_len - 1] == b' '
                        && s[next_i..].starts_with(' ')
                    {
                        out_len -= 1;
                    }
                    i = next_i;
                    continue;
                }
            }
            let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
            c_stack[out_len..out_len + ch_len].copy_from_slice(&bytes[i..i + ch_len]);
            out_len += ch_len;
            i += ch_len;
        }
        return std::str::from_utf8(&c_stack[..out_len])
            .unwrap_or("")
            .trim();
    }

    clean_buf.clear();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_close) = s[i + 1..].find(')')
        {
            let inside = s[i + 1..i + 1 + rel_close].trim();
            let is_unscalable = inside.eq_ignore_ascii_case("unscalable");
            if is_numeric_paren_annotation(inside) || is_unscalable {
                let next_i = i + rel_close + 2;
                if is_unscalable && clean_buf.ends_with(' ') && s[next_i..].starts_with(' ') {
                    clean_buf.pop();
                }
                i = next_i;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        clean_buf.push(ch);
        i += ch.len_utf8();
    }
    clean_buf.trim()
}

/// Strips PoE 2 `Alt+Ctrl+C` advanced roll ranges like `(80-89)`, fixed single-value
/// annotations like `+3(3)` / `35(35)%`, `(unscalable)` markers, trailing tags like `(implicit)`,
/// and PoE 2 trade2 bracket markup like `[Resistances|Fire Resistance]`.
pub fn clean_mod_line(line: &str) -> String {
    let mut b_stack = [0u8; 256];
    let mut c_stack = [0u8; 256];
    let mut bracket_buf = String::new();
    let mut clean_buf = String::new();
    clean_mod_line_fast(
        line,
        &mut b_stack,
        &mut c_stack,
        &mut bracket_buf,
        &mut clean_buf,
    )
    .to_string()
}

/// Strips `Alt+Ctrl+C` parenthesized numeric ranges and fixed numeric annotations
/// (e.g. `(10-20)`, `(-15--5)`, `(3)`) from `line` in a UTF-8-safe pass, leaving prose
/// parentheticals intact.
pub fn strip_numeric_ranges(line: &str) -> String {
    if !line.as_bytes().contains(&b'(') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'('
            && let Some(rel_end) = line[i + 1..].find(')')
        {
            let inner = line[i + 1..i + 1 + rel_end].trim();
            if is_numeric_paren_annotation(inner) {
                i += rel_end + 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Checks if `line` ends with `tag` (e.g. `"(implicit)"`, `"(rune)"`, `"(enchant)"`),
/// stripping trailing neutral modifier tags like `(unscalable)` or `(augmented)` first.
pub fn has_trailing_source_tag(line: &str, tag: &str) -> bool {
    let mut s = line.trim();
    loop {
        if crate::text::ends_with_ascii_ci(s, tag) {
            return true;
        }
        let mut stripped = false;
        for neutral in [
            "(unscalable)",
            "(augmented)",
            "(unmet)",
            "(scourged)",
            "(mutated)",
        ] {
            if let Some(prefix) = strip_ascii_suffix_ci(s, neutral) {
                s = prefix.trim_end();
                stripped = true;
                break;
            }
        }
        if !stripped {
            return false;
        }
    }
}

fn extract_xml_attr_raw<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        let prev_i = i;
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/' || bytes[i] == b'<') {
            i += 1;
        }
        let name_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        let name = &tag[name_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                if i < len {
                    let val = &tag[val_start..i];
                    i += 1;
                    if name == attr {
                        return Some(val);
                    }
                }
            }
        } else if i < len && bytes[i] == b'>' {
            i += 1;
        }
        if i == prev_i {
            i += tag[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    None
}

fn parse_weapon_set_from_tag_attrs(attrs: &str) -> Option<u8> {
    if let Some(ws) = extract_xml_attr_raw(attrs, "weaponSet") {
        match ws.trim() {
            "2" => return Some(2),
            "3" => return Some(3),
            "1" => return Some(1),
            _ => {}
        }
    }
    if let Some(use_second) = extract_xml_attr_raw(attrs, "useSecondWeaponSet") {
        let trimmed = use_second.trim();
        if trimmed.eq_ignore_ascii_case("true") {
            return Some(2);
        }
        if trimmed.eq_ignore_ascii_case("false") {
            return Some(1);
        }
    }
    None
}

/// Resolves the active PoB 2 weapon set (`1`, `2`, or `3`) from `<ItemSet>` and `<Items>`
/// attribute slices, honoring an explicit `weaponSet` or `useSecondWeaponSet` on the active
/// `<ItemSet>` before falling back to `<Items>` (default `1`).
pub fn parse_active_weapon_set_attrs(item_set_attrs: Option<&str>, items_attrs: &str) -> u8 {
    item_set_attrs
        .and_then(parse_weapon_set_from_tag_attrs)
        .or_else(|| parse_weapon_set_from_tag_attrs(items_attrs))
        .unwrap_or(1)
}

fn find_open_tag_header<'a>(xml: &'a str, tag_name: &str) -> Option<(&'a str, usize)> {
    let mut offset = 0usize;
    let needle_len = tag_name.len();
    while let Some(rel) = xml[offset..].find('<') {
        let start = offset + rel + 1;
        let rest = &xml[start..];
        if rest.len() >= needle_len
            && rest.is_char_boundary(needle_len)
            && &rest[..needle_len] == tag_name
        {
            let next_byte = rest.as_bytes().get(needle_len).copied();
            if next_byte.is_none_or(|b| b.is_ascii_whitespace() || b == b'>' || b == b'/') {
                let after_name = &rest[needle_len..];
                if let Some(gt) = after_name.find('>') {
                    let hdr = &after_name[..gt];
                    return Some((hdr, start + needle_len + gt + 1));
                }
            }
        }
        offset = start;
    }
    None
}

/// Parses the active PoB 2 weapon set (`1`, `2`, or `3`) from either a PoB XML snippet/document
/// containing `<Items>` / `<ItemSet>` tags or a raw tag attribute string.
///
/// Honors an explicit `weaponSet` or `useSecondWeaponSet` on the active `<ItemSet>` (matching
/// `activeItemSet` on `<Items>`, or the first `<ItemSet>` when unset) before falling back to
/// `<Items>` attributes and finally defaulting to `1`.
pub fn parse_active_weapon_set(xml: &str) -> u8 {
    if let Some((items_hdr, body_start)) = find_open_tag_header(xml, "Items") {
        let active_id = extract_xml_attr_raw(items_hdr, "activeItemSet")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let scope = xml[body_start..]
            .find("</Items>")
            .map_or(&xml[body_start..], |end| &xml[body_start..body_start + end]);

        let mut first_set: Option<&str> = None;
        let mut active_set: Option<&str> = None;
        let mut pos = 0usize;
        while let Some((set_hdr, next_pos)) = find_open_tag_header(&scope[pos..], "ItemSet") {
            if first_set.is_none() {
                first_set = Some(set_hdr);
            }
            if let Some(want_id) = active_id
                && extract_xml_attr_raw(set_hdr, "id").is_some_and(|id| id.trim() == want_id)
            {
                active_set = Some(set_hdr);
                break;
            }
            pos += next_pos;
        }
        return parse_active_weapon_set_attrs(active_set.or(first_set), items_hdr);
    }
    if let Some((set_hdr, _)) = find_open_tag_header(xml, "ItemSet") {
        return parse_weapon_set_from_tag_attrs(set_hdr).unwrap_or(1);
    }
    parse_weapon_set_from_tag_attrs(xml).unwrap_or(1)
}

struct ModNumericSpan {
    start: usize,
    end: usize,
    val: f64,
    had_plus: bool,
    was_neg: bool,
    is_float: bool,
}

fn extract_mod_numeric_spans(s: &str) -> Vec<ModNumericSpan> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        let is_signed = (b == b'+' || b == b'-')
            && i + 1 < len
            && bytes[i + 1].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_digit());
        if b.is_ascii_digit() || is_signed {
            let start = i;
            let had_plus = b == b'+';
            let was_neg = b == b'-';
            if had_plus || was_neg {
                i += 1;
            }
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let mut is_float = false;
            if i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if let Ok(val) = s[start..i].parse::<f64>()
                && val.is_finite()
            {
                spans.push(ModNumericSpan {
                    start,
                    end: i,
                    val,
                    had_plus,
                    was_neg,
                    is_float,
                });
            }
        } else {
            i += 1;
        }
    }
    spans
}

/// UTF-8-safe arithmetic merge/subtraction of two same-skeleton PoE 2 modifier lines
/// (`a + sign * b` for each numeric span).
///
/// Returns `None` if the lines have no numbers or different numeric span counts.
/// When `sign < 0.0` and every resulting value cancels to ~0 (`|v| <= 0.05`), returns
/// `Some(String::new())` to signal full removal of the modifier line.
pub fn add_same_skeleton_mod_lines(a: &str, b: &str, sign: f64) -> Option<String> {
    use std::fmt::Write as _;

    if !sign.is_finite() {
        return None;
    }
    let sa = extract_mod_numeric_spans(a);
    let sb = extract_mod_numeric_spans(b);
    if sa.is_empty() || sa.len() != sb.len() {
        return None;
    }

    let mut out = String::with_capacity(a.len() + 8);
    let mut cursor = 0usize;
    let mut any_nonzero = false;

    for (pa, pb) in sa.iter().zip(sb.iter()) {
        out.push_str(&a[cursor..pa.start]);
        let raw_val = pa.val + sign * pb.val;
        let val = if pa.was_neg || pa.val < 0.0 || pb.val < 0.0 {
            raw_val
        } else {
            raw_val.max(0.0)
        };
        if val.abs() > 0.05 {
            any_nonzero = true;
        }
        let clean_val = if val.abs() < 1e-9 { 0.0 } else { val };
        if (pa.had_plus || pb.had_plus) && clean_val >= 0.0 {
            out.push('+');
        }
        if !pa.is_float && !pb.is_float && (clean_val - clean_val.round()).abs() < 1e-6 {
            let _ = write!(out, "{}", clean_val.round() as i64);
        } else {
            let formatted = format!("{clean_val:.2}");
            let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
            if trimmed == "-0" {
                out.push('0');
            } else {
                out.push_str(trimmed);
            }
        }
        cursor = pa.end;
    }
    out.push_str(&a[cursor..]);

    if sign < 0.0 && !any_nonzero {
        return Some(String::new());
    }
    Some(out)
}

/// Zero-allocation (once `scratch_a`/`scratch_b` have capacity) multi-line PoE 2 mod cleaner
/// matching [`clean_mod_multiline`] bit-for-bit.
pub fn clean_mod_multiline_into<'a>(
    raw: &'a str,
    scratch_a: &'a mut String,
    scratch_b: &'a mut String,
) -> &'a str {
    scratch_a.clear();
    let mut prev_ws = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                scratch_a.push(' ');
                prev_ws = true;
            }
        } else {
            scratch_a.push(ch);
            prev_ws = false;
        }
    }
    if scratch_a.ends_with(' ') {
        scratch_a.pop();
    }

    let (src, dst): (&str, &mut String) = if scratch_a.contains('[') {
        strip_bracket_markup_into(scratch_a, scratch_b);
        (scratch_b.as_str(), scratch_a)
    } else {
        (scratch_a.as_str(), scratch_b)
    };

    let mut s = src.trim();
    if s.ends_with(')') {
        loop {
            let mut stripped = false;
            for suf in MOD_TAG_SUFFIXES {
                if let Some(prefix) = strip_ascii_suffix_ci(s, suf) {
                    s = prefix.trim_end();
                    stripped = true;
                    break;
                }
            }
            if !stripped || !s.ends_with(')') {
                break;
            }
        }
    }
    if !s.contains('(') {
        return s;
    }

    dst.clear();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'('
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && let Some(rel_close) = s[i + 1..].find(')')
        {
            let inside = s[i + 1..i + 1 + rel_close].trim();
            if is_numeric_paren_annotation(inside) {
                i += rel_close + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        dst.push(ch);
        i += ch.len_utf8();
    }
    dst.trim()
}

/// Cleans a potentially multi-line PoE 2 mod string for the `v3` feature extractor:
/// collapses whitespace, strips bracket markup, removes trailing `MOD_TAG_SUFFIXES`,
/// and strips `Alt+Ctrl+C` inline numeric roll ranges `(lo-hi)` / fixed single-number
/// annotations `(N)` immediately following a digit.
/// (Intentionally preserves prose parentheticals and non-digit-adjacent parens to remain
/// 100% bit-identical to `train_pricing_v3.py` on plain `Ctrl+C` and Trade2 JSON lines.)
pub fn clean_mod_multiline(raw: &str) -> String {
    let mut scratch_a = String::with_capacity(raw.len());
    let mut scratch_b = String::new();
    clean_mod_multiline_into(raw, &mut scratch_a, &mut scratch_b).to_string()
}

/// Normalizes an already-lowercased modifier string into its `#`-placeholder skeleton
/// inside `out` with zero heap allocations once `out` has capacity.
pub fn normalize_mod_skeleton_from_low_into(low: &str, out: &mut String) {
    out.clear();
    let bytes = low.as_bytes();
    let mut i = 0usize;
    let mut prev_ws = true;
    while i < bytes.len() {
        let b = bytes[i];
        let is_num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit());
        if is_num_start {
            if b == b'+' || b == b'-' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            out.push('#');
            prev_ws = false;
        } else if b.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            i += 1;
        } else {
            let ch = low[i..].chars().next().unwrap();
            out.push(ch);
            prev_ws = false;
            i += ch.len_utf8();
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
}

/// Normalizes a cleaned modifier string into its lowercase `#`-placeholder skeleton
/// (exact mirror of `tests/pricing_common.py::normalize_mod_skeleton`).
pub fn normalize_mod_skeleton(cleaned: &str) -> String {
    let low = cleaned.to_lowercase();
    let mut out = String::with_capacity(low.len());
    normalize_mod_skeleton_from_low_into(&low, &mut out);
    out
}

/// Extracts the first signed integer or decimal number from `s`, returning `None` if absent
/// or non-finite.
pub fn first_signed_num(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit());
        if num_start {
            let start = i;
            if b == b'+' || b == b'-' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if let Ok(v) = s[start..i].parse::<f64>()
                && v.is_finite()
            {
                return Some(v);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Sums the midpoints of all `A-B` or `A to B` numeric ranges in `s`, falling back to the
/// absolute value of the first signed number (or `0.0`).
pub fn parse_range_avg(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut total = 0.0f64;
    let mut found = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let a_start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let a_str = &s[a_start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let sep_len = if j < bytes.len() && bytes[j] == b'-' {
                1
            } else if j + 2 <= bytes.len() && bytes[j..j + 2].eq_ignore_ascii_case(b"to") {
                2
            } else {
                0
            };
            if sep_len > 0 {
                j += sep_len;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_digit() {
                    let b_start = j;
                    while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
                        j += 1;
                    }
                    if let (Ok(fa), Ok(fb)) = (a_str.parse::<f64>(), s[b_start..j].parse::<f64>())
                        && fa.is_finite()
                        && fb.is_finite()
                    {
                        total += 0.5 * (fa + fb);
                        found = true;
                        i = j;
                        continue;
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    if found {
        total
    } else {
        first_signed_num(s).map_or(0.0, f64::abs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracket_stripping_handles_pipes_unmatched_and_cow() {
        assert_eq!(
            strip_bracket_markup("[Resistances|Fire Resistance]"),
            "Fire Resistance"
        );
        assert_eq!(strip_bracket_markup("[Physical] Damage"), "Physical Damage");
        assert_eq!(
            strip_bracket_markup("unclosed [bracket"),
            "unclosed [bracket"
        );
        assert!(matches!(
            strip_bracket_markup_cow("plain"),
            Cow::Borrowed("plain")
        ));
        assert!(matches!(
            strip_bracket_markup_cow("[Cold]"),
            Cow::Owned(ref s) if s == "Cold"
        ));
    }

    #[test]
    fn clean_mod_multiline_and_skeleton_match_v3_contract() {
        let cleaned = clean_mod_multiline("  +45% to [Resistances|Fire Resistance]\n (fractured) ");
        assert_eq!(cleaned, "+45% to Fire Resistance");
        assert_eq!(normalize_mod_skeleton(&cleaned), "#% to fire resistance");
    }

    #[test]
    fn clean_mod_line_and_multiline_unify_tags_and_strip_alt_ctrl_c_only() {
        for tag in [
            "(forgemarked)",
            "(mutated)",
            "(scourged)",
            "(unmet)",
            "(unscalable)",
        ] {
            let line = format!("+75 to maximum Life {tag}");
            assert_eq!(clean_mod_line(&line), "+75 to maximum Life");
            assert_eq!(clean_mod_multiline(&line), "+75 to maximum Life");
        }
        // Alt+Ctrl+C roll ranges and fixed annotations immediately following digits are stripped.
        assert_eq!(
            clean_mod_multiline("+75(70-80) to maximum Life (forgemarked)"),
            "+75 to maximum Life"
        );
        assert_eq!(
            clean_mod_multiline("+3(3) to Level of all Spell Skills (unscalable)"),
            "+3 to Level of all Spell Skills"
        );
        assert_eq!(
            clean_mod_multiline("-12(-15--10)% to Fire Resistance (mutated)"),
            "-12% to Fire Resistance"
        );
        // Prose parentheticals and non-digit-adjacent parens remain 100% untouched for v3 parity!
        let prose = "15% increased Attack Speed (if you've Killed Recently)";
        assert_eq!(clean_mod_multiline(prose), prose);
        let spaced_num = "Grants 10 Spirit (2 second cooldown)";
        assert_eq!(clean_mod_multiline(spaced_num), spaced_num);
    }

    #[test]
    fn signed_num_and_range_avg_parse_accurately() {
        assert_eq!(first_signed_num("+39 to maximum Life"), Some(39.0));
        assert_eq!(first_signed_num("-12.5% to Fire Resistance"), Some(-12.5));
        assert_eq!(first_signed_num("no numbers here"), None);
        assert!((parse_range_avg("Adds 10 to 20 Fire Damage") - 15.0).abs() < 1e-9);
        assert!((parse_range_avg("10-20, 30-50") - 55.0).abs() < 1e-9);
    }

    #[test]
    fn warstaves_and_quarterstaves_map_to_weapon_warstaff() {
        for input in [
            "Warstaves",
            "Warstaff",
            "warstaves",
            "Quarterstaves",
            "Quarterstaff",
            "Expert Warstaves",
            "weapon.warstaves",
            "weapon.quarterstaves",
        ] {
            assert_eq!(
                slot_to_trade2_category(input),
                "weapon.warstaff",
                "slot_to_trade2_category({input:?})"
            );
        }
        assert_eq!(
            slot_to_trade2_category_with_subtype("Staves", Some("Warstaves")),
            "weapon.warstaff"
        );
        assert_eq!(slot_to_trade2_category("Staves"), "weapon.staff");
        assert_eq!(slot_to_trade2_category("Staff"), "weapon.staff");
        assert_eq!(map_item_class_to_category("Warstaves"), "weapon.warstaff");
    }

    #[test]
    fn shared_utf8_mod_helpers_and_weapon_set_parser() {
        // strip_numeric_ranges preserves UTF-8 and prose parentheticals
        assert_eq!(
            strip_numeric_ranges("+75(70-80) to maximum Life — Über (if you've Killed Recently)"),
            "+75 to maximum Life — Über (if you've Killed Recently)"
        );

        // has_trailing_source_tag strips neutral markers first
        assert!(has_trailing_source_tag(
            "+30 to maximum Life (implicit) (unscalable) (augmented)",
            "(implicit)"
        ));
        assert!(has_trailing_source_tag(
            "+12% to Fire Resistance (rune) (mutated)",
            "(rune)"
        ));
        assert!(!has_trailing_source_tag(
            "+30 to maximum Life (fractured)",
            "(implicit)"
        ));

        // parse_active_weapon_set honors active ItemSet override over Items parent
        let xml_override = r#"<PathOfBuilding>
  <Items activeItemSet="1" useSecondWeaponSet="true">
    <ItemSet id="1" useSecondWeaponSet="false"/>
  </Items>
</PathOfBuilding>"#;
        assert_eq!(parse_active_weapon_set(xml_override), 1);

        let xml_set2 = r#"<Items activeItemSet="2" useSecondWeaponSet="false">
    <ItemSet id="1" weaponSet="1"/>
    <ItemSet id="2" weaponSet="2"/>
</Items>"#;
        assert_eq!(parse_active_weapon_set(xml_set2), 2);
        assert_eq!(parse_active_weapon_set(r#"useSecondWeaponSet="true""#), 2);

        // add_same_skeleton_mod_lines is 100% UTF-8 safe (em-dash, multiplication sign, accented chars)
        assert_eq!(
            add_same_skeleton_mod_lines(
                "+45 to maximum Life — Über ×2",
                "+30 to maximum Life — Über ×1",
                1.0,
            ),
            Some("+75 to maximum Life — Über ×3".to_string())
        );
        assert_eq!(
            add_same_skeleton_mod_lines(
                "Adds 10 to 20 Fire Damage",
                "Adds 5 to 15 Fire Damage",
                1.0
            ),
            Some("Adds 15 to 35 Fire Damage".to_string())
        );
        assert_eq!(
            add_same_skeleton_mod_lines("+50 to maximum Life — é", "+50 to maximum Life — é", -1.0),
            Some(String::new())
        );
        assert_eq!(
            add_same_skeleton_mod_lines("No numbers", "Still none", 1.0),
            None
        );

        // Zero-alloc clean_mod_multiline_into + normalize_mod_skeleton_from_low_into parity
        let mut a = String::new();
        let mut b = String::new();
        let mut skel = String::new();
        for raw in [
            "  +45% to [Resistances|Fire Resistance]\n (fractured) ",
            "+75(70-80) to maximum Life (forgemarked)",
            "15% increased Attack Speed (if you've Killed Recently)",
        ] {
            let expected_clean = clean_mod_multiline(raw);
            let got_clean = clean_mod_multiline_into(raw, &mut a, &mut b);
            assert_eq!(got_clean, expected_clean);
            let low = got_clean.to_lowercase();
            normalize_mod_skeleton_from_low_into(&low, &mut skel);
            assert_eq!(skel, normalize_mod_skeleton(&expected_clean));
        }
    }
}
