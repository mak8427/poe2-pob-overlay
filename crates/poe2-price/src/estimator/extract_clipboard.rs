use super::{ItemFeatures, map_item_class_to_category};
use poe2_core::affix::{is_downside_mod, is_property_line, max_affix_caps_from_raw};
use poe2_core::item_text::{
    clean_mod_line_fast, first_signed_num as first_signed_number, parse_item_header_slices,
    strip_ascii_suffix_ci,
};
use poe2_core::text::{contains_ascii_ci, starts_with_ascii_ci};
use poe2_core::types::ItemHeader;

impl ItemFeatures {
    /// Extracts normalized features from raw PoE 2 clipboard item text (including `model_v3`).
    #[allow(dead_code)]
    pub fn from_clipboard(raw: &str) -> Self {
        let (item_class, rarity, name, base) = parse_item_header_slices(raw);
        Self::from_clipboard_parts(raw, item_class, rarity, name, base, true)
    }

    /// Extracts normalized features from raw PoE 2 clipboard item text WITHOUT evaluating the
    /// offline `POE2M4` pricing ensemble (for callers like Ange safety and build-wealth estimation
    /// that never consume `v3_pred`).
    pub fn from_clipboard_light(raw: &str) -> Self {
        let (item_class, rarity, name, base) = parse_item_header_slices(raw);
        Self::from_clipboard_parts(raw, item_class, rarity, name, base, false)
    }

    /// Extracts normalized features from raw PoE 2 clipboard item text reusing an already-parsed
    /// [`ItemHeader`] so `PriceService` avoids parsing the header twice on every `Ctrl+C`.
    pub(crate) fn from_clipboard_with_header(raw: &str, hdr: &ItemHeader) -> Self {
        Self::from_clipboard_parts(
            raw,
            &hdr.item_class,
            hdr.rarity.as_str(),
            &hdr.name,
            &hdr.base,
            true,
        )
    }

    fn from_clipboard_parts(
        raw: &str,
        hdr_item_class: &str,
        hdr_rarity: &str,
        hdr_name: &str,
        hdr_base: &str,
        eval_v3: bool,
    ) -> Self {
        let category = map_item_class_to_category(hdr_item_class).to_string();
        let base_type = if !hdr_base.is_empty() {
            hdr_base.to_string()
        } else {
            hdr_name.to_string()
        };

        let mut feat = Self {
            category,
            base_type,
            is_unique: hdr_rarity.eq_ignore_ascii_case("unique")
                || hdr_rarity.eq_ignore_ascii_case("relic"),
            ..Default::default()
        };
        let mut state = ClipboardParseState::default();
        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut bracket_buf = String::new();
        let mut clean_buf = String::new();
        let mut low_buf = String::new();
        let mut non_empty_sec_idx = 0usize;

        for raw_sec in raw.split("--------") {
            if !raw_sec.lines().any(|l| !l.trim().is_empty()) {
                continue;
            }
            let sec_idx = non_empty_sec_idx;
            non_empty_sec_idx += 1;
            if sec_idx == 0 || (feat.is_unique && is_unique_flavor_section(raw_sec)) {
                continue;
            }
            let mut in_rune_adv_block = false;
            let mut prev_was_desecrated_hdr = false;
            for line in raw_sec.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if state.in_flavor_or_note {
                    continue;
                }
                if handle_clipboard_meta_or_prop_line(
                    line,
                    &mut feat,
                    &mut state,
                    &mut in_rune_adv_block,
                    &mut prev_was_desecrated_hdr,
                ) {
                    continue;
                }
                if is_property_line(line) || line == hdr_name || line == hdr_base {
                    continue;
                }
                let cleaned = clean_mod_line_fast(
                    line,
                    &mut b_stack,
                    &mut c_stack,
                    &mut bracket_buf,
                    &mut clean_buf,
                );
                if is_ignored_clean_mod(cleaned) {
                    continue;
                }
                let is_rune_or_bonded = in_rune_adv_block
                    || strip_ascii_suffix_ci(line, "(rune)").is_some()
                    || starts_with_ascii_ci(line, "bonded:");
                let is_non_explicit = strip_ascii_suffix_ci(line, "(implicit)").is_some()
                    || strip_ascii_suffix_ci(line, "(enchant)").is_some()
                    || is_rune_or_bonded;
                if !is_non_explicit {
                    state.explicit_mod_count += 1;
                }
                if is_rune_or_bonded {
                    continue;
                }
                accumulate_mod_line_clean(
                    &mut feat,
                    cleaned,
                    &mut state.mod_spirit,
                    &mut state.mod_es,
                    &mut low_buf,
                );
            }
        }

        finalize_clipboard_features(
            &mut feat, &state, raw, hdr_rarity, hdr_name, hdr_base, eval_v3,
        );
        feat
    }
}

#[derive(Default)]
struct ClipboardParseState {
    prop_spirit: f64,
    mod_spirit: f64,
    prop_es: f64,
    mod_es: f64,
    phys_avg: f64,
    ele_avg: f64,
    aps: f64,
    explicit_mod_count: usize,
    adv_block_count: usize,
    unrevealed_desecrated_lines: usize,
    in_flavor_or_note: bool,
    unidentified: bool,
}

fn is_unique_flavor_section(raw_sec: &str) -> bool {
    raw_sec
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .all(|l| {
            !l.as_bytes().iter().any(u8::is_ascii_digit)
                && !starts_with_ascii_ci(l, "sockets:")
                && !l.eq_ignore_ascii_case("corrupted")
                && !l.eq_ignore_ascii_case("twice corrupted")
                && !l.eq_ignore_ascii_case("mirrored")
                && !l.eq_ignore_ascii_case("sanctified")
                && !l.eq_ignore_ascii_case("unidentified")
        })
}

fn try_apply_clipboard_property(
    prop_key: &str,
    rest: &str,
    feat: &mut ItemFeatures,
    state: &mut ClipboardParseState,
) -> bool {
    if prop_key.eq_ignore_ascii_case("note") {
        state.in_flavor_or_note = true;
    } else if prop_key.eq_ignore_ascii_case("item level") {
        if let Some(v) = parse_leading_number(rest) {
            feat.ilvl = v.round() as i64;
        }
    } else if prop_key.eq_ignore_ascii_case("requires")
        || prop_key.eq_ignore_ascii_case("requirements")
    {
        if let Some(lv) = parse_inline_req_level(rest) {
            feat.req_lvl = lv;
        }
    } else if prop_key.eq_ignore_ascii_case("level") {
        if let Some(v) = parse_leading_number(rest) {
            feat.req_lvl = v.round() as i64;
        }
    } else if prop_key.eq_ignore_ascii_case("sockets") {
        let sa_count = rest
            .split(|c: char| c.is_whitespace() || c == '-')
            .filter(|tok| matches!(*tok, "S" | "A"))
            .count() as i64;
        feat.sockets = feat.sockets.max(sa_count);
    } else if prop_key.eq_ignore_ascii_case("armour") {
        if let Some(v) = parse_leading_number(rest) {
            feat.armour = v;
        }
    } else if prop_key.eq_ignore_ascii_case("evasion rating")
        || prop_key.eq_ignore_ascii_case("evasion")
    {
        if let Some(v) = parse_leading_number(rest) {
            feat.evasion = v;
        }
    } else if prop_key.eq_ignore_ascii_case("energy shield") {
        if let Some(v) = parse_leading_number(rest) {
            state.prop_es = v;
        }
    } else if prop_key.eq_ignore_ascii_case("block chance")
        || prop_key.eq_ignore_ascii_case("chance to block")
    {
        if let Some(v) = parse_leading_number(rest) {
            feat.block = v;
        }
    } else if prop_key.eq_ignore_ascii_case("spirit") {
        if let Some(v) = parse_leading_number(rest) {
            state.prop_spirit = v;
        }
    } else if prop_key.eq_ignore_ascii_case("physical damage") {
        state.phys_avg += parse_damage_ranges_avg(rest);
    } else if prop_key.eq_ignore_ascii_case("elemental damage")
        || prop_key.eq_ignore_ascii_case("fire damage")
        || prop_key.eq_ignore_ascii_case("cold damage")
        || prop_key.eq_ignore_ascii_case("lightning damage")
        || prop_key.eq_ignore_ascii_case("chaos damage")
    {
        state.ele_avg += parse_damage_ranges_avg(rest);
    } else if prop_key.eq_ignore_ascii_case("attacks per second") {
        if let Some(v) = parse_leading_number(rest) {
            state.aps = v;
        }
    } else {
        return false;
    }
    true
}

fn handle_clipboard_meta_or_prop_line(
    line: &str,
    feat: &mut ItemFeatures,
    state: &mut ClipboardParseState,
    in_rune_adv_block: &mut bool,
    prev_was_desecrated_hdr: &mut bool,
) -> bool {
    let bytes = line.as_bytes();
    let first_b = bytes[0];
    let last_b = bytes[bytes.len() - 1];
    if first_b == b'{' && last_b == b'}' {
        *in_rune_adv_block = contains_ascii_ci(line, "rune modifier");
        let is_desecrated_hdr = contains_ascii_ci(line, "desecrated prefix")
            || contains_ascii_ci(line, "desecrated suffix");
        *prev_was_desecrated_hdr = is_desecrated_hdr;
        if contains_ascii_ci(line, "prefix modifier")
            || contains_ascii_ci(line, "suffix modifier")
            || is_desecrated_hdr
        {
            state.adv_block_count += 1;
        }
        return true;
    }
    let was_desecrated_hdr = *prev_was_desecrated_hdr;
    *prev_was_desecrated_hdr = false;
    if first_b == b'(' && last_b == b')' {
        return true;
    }
    if line.eq_ignore_ascii_case("desecrated prefix")
        || line.eq_ignore_ascii_case("desecrated suffix")
        || line.eq_ignore_ascii_case("unrevealed desecrated prefix")
        || line.eq_ignore_ascii_case("unrevealed desecrated suffix")
    {
        if !was_desecrated_hdr {
            state.unrevealed_desecrated_lines += 1;
        }
        return true;
    }
    if line.eq_ignore_ascii_case("corrupted") || line.eq_ignore_ascii_case("twice corrupted") {
        feat.corrupted = true;
        return true;
    }
    if line.eq_ignore_ascii_case("mirrored") {
        feat.mirrored = true;
        return true;
    }
    if line.eq_ignore_ascii_case("sanctified") {
        feat.sanctified = true;
        return true;
    }
    if line.eq_ignore_ascii_case("unidentified") {
        state.unidentified = true;
        return true;
    }
    if let Some((prop_key_raw, rest)) = line.split_once(':')
        && try_apply_clipboard_property(prop_key_raw.trim(), rest, feat, state)
    {
        return true;
    }
    if starts_with_ascii_ci(line, "requires ") {
        if let Some(lv) = parse_inline_req_level(&line["requires ".len()..]) {
            feat.req_lvl = lv;
        }
        return true;
    }
    false
}

fn finalize_clipboard_features(
    feat: &mut ItemFeatures,
    state: &ClipboardParseState,
    raw: &str,
    hdr_rarity: &str,
    hdr_name: &str,
    hdr_base: &str,
    eval_v3: bool,
) {
    let effective_aps = if state.aps > 0.0 { state.aps } else { 1.0 };
    if state.phys_avg > 0.0 {
        feat.pdps = state.phys_avg * effective_aps;
    }
    if state.ele_avg > 0.0 {
        feat.edps = state.ele_avg * effective_aps;
    }
    feat.es = if state.prop_es > 0.0 {
        state.prop_es
    } else {
        state.mod_es
    };
    feat.spirit = if state.prop_spirit > 0.0 {
        state.prop_spirit
    } else {
        state.mod_spirit
    };

    let affix_cap = affix_cap_for(hdr_rarity, &feat.category, &feat.base_type, raw);
    if affix_cap > 0 && !state.unidentified {
        let used = if state.adv_block_count > 0 {
            state.adv_block_count + state.unrevealed_desecrated_lines
        } else {
            state.explicit_mod_count + state.unrevealed_desecrated_lines
        };
        if used > 0 {
            feat.open_affixes = affix_cap.saturating_sub(used) as f64;
        }
    }

    feat.unidentified = state.unidentified;
    feat.clamp_non_negative();
    if eval_v3 && !state.unidentified {
        feat.v3_pred = crate::model_v3::evaluate_v3_from_clipboard(
            raw,
            &feat.category,
            hdr_rarity,
            hdr_name,
            hdr_base,
        );
    }
}

pub(super) fn affix_cap_for(
    rarity: &str,
    category: &str,
    base_type: &str,
    raw_text: &str,
) -> usize {
    if !rarity.eq_ignore_ascii_case("rare") && !rarity.eq_ignore_ascii_case("magic") {
        return 0;
    }
    let base_hint = if !base_type.is_empty() {
        base_type
    } else if category.starts_with("jewel") {
        "Jewel"
    } else {
        ""
    };
    let (max_p, max_s) = max_affix_caps_from_raw(raw_text, base_hint);
    usize::from(max_p) + usize::from(max_s)
}

fn parse_inline_req_level(rest: &str) -> Option<i64> {
    for part in rest.split(',') {
        let p = part.trim();
        let mut saw_level = false;
        for tok in p.split(|c: char| c.is_whitespace() || matches!(c, ':' | '(' | ')')) {
            if tok.is_empty() {
                continue;
            }
            if tok.eq_ignore_ascii_case("level") {
                saw_level = true;
                continue;
            }
            if saw_level && let Some(v) = parse_leading_number(tok) {
                return Some(v.round() as i64);
            }
        }
    }
    None
}

pub(super) fn parse_leading_number(s: &str) -> Option<f64> {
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

pub(super) fn parse_damage_ranges_avg(s: &str) -> f64 {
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

#[inline]
pub(super) fn is_ignored_clean_mod(cleaned: &str) -> bool {
    starts_with_ascii_ci(cleaned, "bonded:") || starts_with_ascii_ci(cleaned, "grants skill:")
}

#[inline]
fn is_non_player_target_mod(low: &str) -> bool {
    low.contains("minion")
        || low.contains("allies")
        || low.contains("ally")
        || low.contains("totem")
        || low.contains("enemy")
        || low.contains("enemies")
}

fn try_accumulate_core_defensive_mod(
    feat: &mut ItemFeatures,
    low: &str,
    val: f64,
    signed: f64,
    downside: bool,
    mod_spirit: &mut f64,
    mod_es: &mut f64,
) -> bool {
    if low.contains("movement speed") && !low.contains("penalty") && !is_non_player_target_mod(low)
    {
        feat.move_speed += signed;
        return true;
    }
    if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
        if !downside {
            feat.plus_skills += val;
        }
        return true;
    }
    if low.contains("maximum ") {
        if (low.contains("to maximum life") || low.contains("increased maximum life"))
            && !is_non_player_target_mod(low)
            && !low.contains("leech")
            && !low.contains("recovered")
            && !low.contains("regenerat")
        {
            feat.life += signed;
            return true;
        }
        if low.contains("to maximum mana")
            && !is_non_player_target_mod(low)
            && !low.contains("leech")
        {
            feat.mana += signed;
            return true;
        }
        if (low.contains("to maximum energy shield")
            || low.contains("increased maximum energy shield"))
            && !is_non_player_target_mod(low)
            && !low.contains("leech")
            && !low.contains("recharge")
            && !low.contains("recovered")
        {
            *mod_es += signed;
            return true;
        }
    }
    if low.contains("to spirit")
        && !is_non_player_target_mod(low)
        && !low.contains("reservation")
        && !low.contains("efficiency")
    {
        *mod_spirit += signed;
        return true;
    }
    if low.contains("resistance")
        && !low.contains("maximum")
        && !low.contains("penetrates")
        && !is_non_player_target_mod(low)
    {
        let mut matched_res = false;
        if low.contains("all elemental resistances") {
            feat.total_ele_res += signed * 3.0;
            matched_res = true;
        } else {
            let ele_hits = usize::from(low.contains("fire"))
                + usize::from(low.contains("cold"))
                + usize::from(low.contains("lightning"));
            if ele_hits > 0 {
                feat.total_ele_res += signed * (ele_hits as f64);
                matched_res = true;
            }
        }
        if low.contains("chaos") {
            feat.chaos_res += signed;
            matched_res = true;
        }
        if matched_res {
            return true;
        }
    }
    false
}

fn accumulate_offense_and_attr_mod(
    feat: &mut ItemFeatures,
    low: &str,
    val: f64,
    signed: f64,
    downside: bool,
) {
    if low.contains(" speed")
        && (low.contains("attack speed")
            || low.contains("cast speed")
            || low.contains("skill speed"))
        && !is_non_player_target_mod(low)
    {
        feat.attack_cast_speed += signed;
        return;
    }
    if low.contains("critical ")
        && (low.contains("critical hit chance")
            || low.contains("critical strike chance")
            || low.contains("critical spell chance")
            || low.contains("critical damage bonus")
            || low.contains("critical spell damage bonus")
            || low.contains("critical strike multiplier"))
        && !low.contains("taken")
        && !low.contains("against you")
        && !is_non_player_target_mod(low)
    {
        if !downside {
            if low.contains("to critical hit chance")
                || low.contains("to critical strike chance")
                || low.contains("to critical spell chance")
            {
                feat.crit += val * 12.0;
            } else {
                feat.crit += val;
            }
        }
        return;
    }
    if low.contains("to ") && !low.contains("requirement") && !is_non_player_target_mod(low) {
        if low.contains("to all attributes") {
            feat.total_attrs += signed * 3.0;
            return;
        }
        let has_str = low.contains("to strength") || low.contains("strength and ");
        let has_dex = low.contains("to dexterity")
            || low.contains("dexterity and ")
            || low.contains("and dexterity");
        let has_int = low.contains("to intelligence") || low.contains("and intelligence");
        let attr_hits = usize::from(has_str) + usize::from(has_dex) + usize::from(has_int);
        if attr_hits > 0 {
            feat.total_attrs += signed * (attr_hits as f64);
            return;
        }
    }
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
    if low.contains("rarity of items found") && !downside {
        feat.rarity_pct += val;
    }
}

/// Extracts and accumulates normalized PoE 2 modifier contributions into `feat` from an
/// already-cleaned mod line with zero heap allocations for ASCII lines <= 256 bytes.
pub(super) fn accumulate_mod_line_clean(
    feat: &mut ItemFeatures,
    cleaned: &str,
    mod_spirit: &mut f64,
    mod_es: &mut f64,
    low_buf: &mut String,
) {
    if cleaned.is_empty() || is_ignored_clean_mod(cleaned) {
        return;
    }
    let Some(val) = first_signed_number(cleaned) else {
        return;
    };

    let mut stack_low = [0u8; 256];
    let low: &str = if cleaned.is_ascii() && cleaned.len() <= stack_low.len() {
        let bytes = cleaned.as_bytes();
        let len = bytes.len();
        for i in 0..len {
            stack_low[i] = bytes[i].to_ascii_lowercase();
        }
        std::str::from_utf8(&stack_low[..len]).unwrap_or("")
    } else {
        low_buf.clear();
        for ch in cleaned.chars() {
            if ch.is_ascii() {
                low_buf.push(ch.to_ascii_lowercase());
            } else {
                for lc in ch.to_lowercase() {
                    low_buf.push(lc);
                }
            }
        }
        low_buf.as_str()
    };

    let downside = is_downside_mod(low);
    let signed = if downside { -val.abs() } else { val };
    if try_accumulate_core_defensive_mod(feat, low, val, signed, downside, mod_spirit, mod_es) {
        return;
    }
    accumulate_offense_and_attr_mod(feat, low, val, signed, downside);
}
