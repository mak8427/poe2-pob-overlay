//! PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard extractor (`extract_v3_from_clipboard`),
//! inline requirements parser, hybrid-mod skeleton-sum merger, and `evaluate_v3_from_clipboard`.

use std::borrow::Cow;
use std::collections::HashMap;

use poe2_core::item_text::{
    clean_mod_multiline, first_signed_num, normalize_mod_skeleton, parse_range_avg,
};

use super::features_pass1::{canonical_cat_id, parse_catalyst_key};
use super::{V3Prediction, V3RawExtract, evaluate_v3_raw};

#[inline]
fn ends_with_ascii_ci(s: &str, suffix_lower: &[u8]) -> bool {
    let b = s.as_bytes();
    b.len() >= suffix_lower.len()
        && b[b.len() - suffix_lower.len()..].eq_ignore_ascii_case(suffix_lower)
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if h.len() < n {
        return false;
    }
    let first = needle_lower[0];
    let limit = h.len() - n;
    let mut i = 0usize;
    while i <= limit {
        if h[i].to_ascii_lowercase() == first && h[i..i + n].eq_ignore_ascii_case(needle_lower) {
            return true;
        }
        i += 1;
    }
    false
}

#[inline]
fn is_non_exp_tag(s: &str) -> bool {
    ends_with_ascii_ci(s, b"(implicit)")
        || ends_with_ascii_ci(s, b"(rune)")
        || ends_with_ascii_ci(s, b"(enchant)")
}

#[inline]
fn ends_dangling(s: &str) -> bool {
    const DANGLING: [&[u8]; 15] = [
        b" on", b" to", b" of", b" an", b" a", b" the", b" with", b" in", b" for", b" from",
        b" per", b" and", b" or", b" if", b" as",
    ];
    DANGLING.iter().any(|w| ends_with_ascii_ci(s, w))
}

#[inline]
fn should_merge_line(prev: &str, rl: &str) -> bool {
    let starts_lower = rl
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_lowercase());
    if prev.starts_with('(') && !prev.ends_with(')') {
        return !rl.starts_with('{') && !rl.starts_with('(');
    }
    if !prev.ends_with(':') && !prev.starts_with('{') && !prev.starts_with('(') {
        let prev_is_bonded = prev
            .get(..7)
            .is_some_and(|h| h.eq_ignore_ascii_case("bonded:"));
        let rl_starts_new_mod = rl
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'+' || b == b'-' || b.is_ascii_digit())
            || rl
                .get(..7)
                .is_some_and(|h| h.eq_ignore_ascii_case("bonded:"))
            || rl
                .get(..13)
                .is_some_and(|h| h.eq_ignore_ascii_case("grants skill:"));
        return starts_lower
            || ends_dangling(prev)
            || (is_non_exp_tag(rl)
                && !is_non_exp_tag(prev)
                && !prev_is_bonded
                && !rl_starts_new_mod);
    }
    false
}

/// Parses PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard text into a reusable `V3RawExtract`
/// (shared by both offline pricing and profit-crafting simulation).
pub fn extract_v3_from_clipboard(
    raw: &str,
    category: &str,
    rarity: &str,
    name: &str,
    base_type: &str,
) -> Option<V3RawExtract> {
    let is_unique = rarity.eq_ignore_ascii_case("unique") || rarity.eq_ignore_ascii_case("relic");
    if is_unique || canonical_cat_id(category).0 < 0 {
        return None;
    }
    let effective_base = if !base_type.trim().is_empty() {
        base_type
    } else {
        name
    };
    let mut ext = V3RawExtract {
        category: category.to_string(),
        base_type: effective_base.to_string(),
        rarity: rarity.to_string(),
        is_unique,
        ..Default::default()
    };

    let mut in_flavor_or_note = false;
    let mut saw_adv_headers = false;
    let mut sec_idx = 0usize;

    for raw_sec in raw.split("--------") {
        let mut lines_iter = raw_sec.lines().map(str::trim).filter(|l| !l.is_empty());
        let Some(first_line) = lines_iter.next() else {
            continue;
        };
        let idx = sec_idx;
        sec_idx += 1;
        if idx == 0 {
            continue;
        }
        let mut in_reqs = false;
        let mut pending_adv_tag: Option<&'static str> = None;

        // Streaming `Option<Cow<'_, str>>` line merger: non-wrapped lines stay `Cow::Borrowed`
        // (zero heap allocations per line), only allocating when a multiline wrap occurs.
        let mut pending: Option<Cow<'_, str>> = Some(Cow::Borrowed(first_line));
        let mut process_line = |line: &str| -> bool {
            if in_flavor_or_note {
                return true;
            }
            let bytes = line.as_bytes();
            if bytes[0] == b'{' && bytes[bytes.len() - 1] == b'}' {
                saw_adv_headers = true;
                if contains_ascii_ci(line, b"forgemarked") {
                    ext.is_forgemarked = true;
                    pending_adv_tag = Some("frac");
                } else if contains_ascii_ci(line, b"fractured") {
                    pending_adv_tag = Some("frac");
                } else if contains_ascii_ci(line, b"desecrated") {
                    pending_adv_tag = Some("desec");
                } else if contains_ascii_ci(line, b"prefix modifier")
                    || contains_ascii_ci(line, b"suffix modifier")
                {
                    // Check explicit `{ Prefix Modifier ... }` / `{ Suffix Modifier ... }` BEFORE
                    // `implicit`/`enchant`/`rune` so mod names like "Trenchant", "Enchanter's",
                    // or "of Enchanting" route to `pure_exp_mods`, never `ench_mods` (R5-3).
                    pending_adv_tag = Some("exp");
                } else if contains_ascii_ci(line, b"implicit") {
                    pending_adv_tag = Some("imp");
                } else if contains_ascii_ci(line, b"enchant") {
                    pending_adv_tag = Some("ench");
                } else if contains_ascii_ci(line, b"rune") {
                    pending_adv_tag = Some("rune");
                } else {
                    pending_adv_tag = Some("exp");
                }
                return true;
            }
            if bytes[0] == b'(' && bytes[bytes.len() - 1] == b')' {
                return true;
            }
            if line.eq_ignore_ascii_case("requirements:") {
                in_reqs = true;
                return true;
            }
            if line.eq_ignore_ascii_case("twice corrupted") {
                ext.double_corrupted = true;
                ext.corrupted = true;
                return true;
            }
            if line.eq_ignore_ascii_case("corrupted") {
                ext.corrupted = true;
                return true;
            }
            if line.eq_ignore_ascii_case("sanctified") {
                ext.sanctified = true;
                return true;
            }
            if line.eq_ignore_ascii_case("mirrored") {
                ext.mirrored = true;
                return true;
            }
            if line.eq_ignore_ascii_case("forgemarked") {
                ext.is_forgemarked = true;
                return true;
            }
            if line.eq_ignore_ascii_case("desecrated")
                || line.eq_ignore_ascii_case("desecrated prefix")
                || line.eq_ignore_ascii_case("desecrated suffix")
                || line.eq_ignore_ascii_case("unrevealed desecrated prefix")
                || line.eq_ignore_ascii_case("unrevealed desecrated suffix")
            {
                ext.desecrated = true;
                return true;
            }
            if line.eq_ignore_ascii_case("fractured item") {
                ext.fractured = true;
                return true;
            }
            if line.eq_ignore_ascii_case("unidentified") {
                return false;
            }
            if in_reqs {
                if let Some((k_raw, rest)) = line.split_once(':') {
                    let k = k_raw.trim();
                    if k.eq_ignore_ascii_case("level") {
                        if let Some(v) = first_signed_num(rest) {
                            ext.req_level = v.abs().round() as i64;
                        }
                    } else if k.eq_ignore_ascii_case("str") || k.eq_ignore_ascii_case("strength") {
                        if let Some(v) = first_signed_num(rest) {
                            ext.req_str = v.abs().round() as i64;
                        }
                    } else if k.eq_ignore_ascii_case("dex") || k.eq_ignore_ascii_case("dexterity") {
                        if let Some(v) = first_signed_num(rest) {
                            ext.req_dex = v.abs().round() as i64;
                        }
                    } else if (k.eq_ignore_ascii_case("int")
                        || k.eq_ignore_ascii_case("intelligence"))
                        && let Some(v) = first_signed_num(rest)
                    {
                        ext.req_int = v.abs().round() as i64;
                    }
                }
                return true;
            }
            if let Some(rest) = line
                .get(..9)
                .filter(|h| h.eq_ignore_ascii_case("requires "))
                .map(|_| &line[9..])
            {
                parse_inline_requirements(rest, &mut ext);
                return true;
            }
            if let Some((k_raw, rest)) = line.split_once(':') {
                let k = k_raw.trim();
                if k.eq_ignore_ascii_case("note") {
                    in_flavor_or_note = true;
                    return true;
                } else if k.eq_ignore_ascii_case("requires")
                    || k.eq_ignore_ascii_case("requirements")
                {
                    parse_inline_requirements(rest, &mut ext);
                    return true;
                } else if k.eq_ignore_ascii_case("item level") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.ilvl = v.round() as i64;
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("quality") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.quality = ext.quality.max(v.abs());
                    }
                    return true;
                } else if let Some(cat_k) = parse_catalyst_key(k) {
                    if let Some(v) = first_signed_num(rest) {
                        ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                        ext.quality = ext.quality.max(v.abs());
                        ext.catalyst_type = cat_k;
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("radius") {
                    if contains_ascii_ci(rest, b"large") {
                        ext.jewel_radius = 3.0;
                    } else if contains_ascii_ci(rest, b"medium") {
                        ext.jewel_radius = 2.0;
                    } else if contains_ascii_ci(rest, b"small") {
                        ext.jewel_radius = 1.0;
                    }
                    return true;
                } else if contains_ascii_ci(k, b"ward") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.runic_ward = ext.runic_ward.max(v.abs());
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("reload time") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.reload_time = ext.reload_time.max(v.abs());
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("sockets") {
                    let mut sa = 0i64;
                    let mut jw = 0i64;
                    for tok in rest.split(|c: char| c.is_whitespace() || c == '-') {
                        if matches!(tok, "S" | "A") {
                            sa += 1;
                        } else if tok == "J" {
                            jw += 1;
                        }
                    }
                    ext.sockets = ext.sockets.max(sa);
                    ext.jewel_sockets = ext.jewel_sockets.max(jw);
                    return true;
                } else if k.eq_ignore_ascii_case("armour") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.armour = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("evasion rating")
                    || k.eq_ignore_ascii_case("evasion")
                {
                    if let Some(v) = first_signed_num(rest) {
                        ext.evasion = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("energy shield") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.prop_es = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("block chance")
                    || k.eq_ignore_ascii_case("chance to block")
                {
                    if let Some(v) = first_signed_num(rest) {
                        ext.block = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("spirit") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.prop_spirit = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("physical damage") {
                    ext.phys_avg += parse_range_avg(rest);
                    return true;
                } else if k.eq_ignore_ascii_case("elemental damage")
                    || k.eq_ignore_ascii_case("fire damage")
                    || k.eq_ignore_ascii_case("cold damage")
                    || k.eq_ignore_ascii_case("lightning damage")
                {
                    ext.ele_avg += parse_range_avg(rest);
                    return true;
                } else if k.eq_ignore_ascii_case("chaos damage") {
                    ext.chaos_avg += parse_range_avg(rest);
                    return true;
                } else if k.eq_ignore_ascii_case("attacks per second") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.aps = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("critical hit chance")
                    || k.eq_ignore_ascii_case("critical strike chance")
                {
                    if let Some(v) = first_signed_num(rest) {
                        ext.crit_base = v.abs();
                    }
                    return true;
                } else if k.eq_ignore_ascii_case("grants skill") {
                    let has_mod_tag = contains_ascii_ci(rest, b"(fractured)")
                        || contains_ascii_ci(rest, b"(forgemarked)")
                        || contains_ascii_ci(rest, b"(desecrated)")
                        || contains_ascii_ci(rest, b"(implicit)")
                        || contains_ascii_ci(rest, b"(enchant)")
                        || contains_ascii_ci(rest, b"(rune)");
                    if !has_mod_tag {
                        ext.has_granted_skill = true;
                        ext.granted_skills.push(rest.trim().to_string());
                        return true;
                    }
                } else if k.eq_ignore_ascii_case("weapon range")
                    || k.eq_ignore_ascii_case("limited to")
                    || k.eq_ignore_ascii_case("stack size")
                {
                    return true;
                }
            }

            if line == name || line == base_type || poe2_core::affix::is_property_line(line) {
                return true;
            }
            let cleaned_adv = strip_adv_roll_annotations(line);
            let mod_line = cleaned_adv.as_ref();
            let group = if mod_line.contains('(') {
                if contains_ascii_ci(mod_line, b"(forgemarked)") {
                    ext.is_forgemarked = true;
                    ext.n_forgemarked += 1;
                    "frac"
                } else if contains_ascii_ci(mod_line, b"(fractured)") {
                    "frac"
                } else if contains_ascii_ci(mod_line, b"(desecrated)") {
                    "desec"
                } else if contains_ascii_ci(mod_line, b"(implicit)") {
                    "imp"
                } else if contains_ascii_ci(mod_line, b"(enchant)") {
                    "ench"
                } else if contains_ascii_ci(mod_line, b"(rune)") {
                    "rune"
                } else {
                    pending_adv_tag.unwrap_or("exp")
                }
            } else {
                pending_adv_tag.unwrap_or("exp")
            };
            match group {
                "frac" => ext.frac_mods.push(mod_line.to_string()),
                "desec" => ext.desec_mods.push(mod_line.to_string()),
                "imp" => ext.imp_mods.push(mod_line.to_string()),
                "ench" => ext.ench_mods.push(mod_line.to_string()),
                "rune" => ext.rune_mods.push(mod_line.to_string()),
                _ => ext.pure_exp_mods.push(mod_line.to_string()),
            }
            true
        };

        for rl in lines_iter {
            if let Some(prev) = pending.as_mut()
                && should_merge_line(prev.as_ref(), rl)
            {
                let buf = prev.to_mut();
                buf.push(' ');
                buf.push_str(rl);
                continue;
            }
            if let Some(done) = pending.replace(Cow::Borrowed(rl))
                && !process_line(done.as_ref())
            {
                return None;
            }
        }
        if let Some(done) = pending
            && !process_line(done.as_ref())
        {
            return None;
        }
    }

    if saw_adv_headers && ext.pure_exp_mods.len() >= 2 {
        merge_identical_skeleton_mods(&mut ext.pure_exp_mods);
    }

    Some(ext)
}

/// Parses single-line PoE 2 `Requires: Level 60, 121 Int` (and inline `Requirements: ...`).
fn parse_inline_requirements(rest: &str, ext: &mut V3RawExtract) {
    for part in rest.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some(v) = first_signed_num(p) else {
            continue;
        };
        let iv = v.abs().round() as i64;
        for tok in p.split(|c: char| c.is_whitespace() || matches!(c, ':' | '(' | ')')) {
            if tok.is_empty() {
                continue;
            }
            if tok.eq_ignore_ascii_case("level") {
                ext.req_level = iv;
                break;
            }
            if tok.eq_ignore_ascii_case("str") || tok.eq_ignore_ascii_case("strength") {
                ext.req_str = iv;
                break;
            }
            if tok.eq_ignore_ascii_case("dex") || tok.eq_ignore_ascii_case("dexterity") {
                ext.req_dex = iv;
                break;
            }
            if tok.eq_ignore_ascii_case("int") || tok.eq_ignore_ascii_case("intelligence") {
                ext.req_int = iv;
                break;
            }
        }
    }
}

/// Strips `Alt+Ctrl+C` inline numeric roll annotations like `(64-79)`, `(-10--5)`, `(3)` and
/// `(unscalable)` while leaving plain `Ctrl+C` lines untouched (zero-copy `Cow::Borrowed`).
fn strip_adv_roll_annotations(s: &str) -> Cow<'_, str> {
    if !s.contains('(') {
        return Cow::Borrowed(s);
    }
    let bytes = s.as_bytes();
    let mut out: Option<String> = None;
    let mut last_copy = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_close) = s[i + 1..].find(')')
        {
            let inside = s[i + 1..i + 1 + rel_close].trim();
            let is_unscalable = inside.eq_ignore_ascii_case("unscalable");
            let is_fixed_num = !inside.is_empty()
                && inside.bytes().any(|b| b.is_ascii_digit())
                && inside.parse::<f64>().is_ok_and(f64::is_finite);
            let is_range = !inside.is_empty()
                && inside.contains('-')
                && inside.bytes().any(|b| b.is_ascii_digit())
                && inside
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b' '));
            if is_unscalable || is_fixed_num || is_range {
                let buf = out.get_or_insert_with(|| String::with_capacity(s.len()));
                buf.push_str(&s[last_copy..i]);
                let next_i = i + rel_close + 2;
                if is_unscalable && buf.ends_with(' ') && s[next_i..].starts_with(' ') {
                    buf.pop();
                }
                i = next_i;
                last_copy = i;
                continue;
            }
        }
        let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&s[last_copy..]);
            let trimmed_end = buf.trim_end().len();
            buf.truncate(trimmed_end);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(s),
    }
}

/// Extracts all signed numeric token spans `(start, end, val, had_plus, is_float)` from `s`.
fn extract_numeric_spans(s: &str) -> Vec<(usize, usize, f64, bool, bool)> {
    let bytes = s.as_bytes();
    let mut spans = Vec::with_capacity(2);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let is_num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit());
        if is_num_start {
            let start = i;
            let had_plus = b == b'+';
            if b == b'+' || b == b'-' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let mut is_float = false;
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if let Ok(val) = s[start..i].parse::<f64>()
                && val.is_finite()
            {
                spans.push((start, i, val, had_plus, is_float));
            }
        } else {
            i += 1;
        }
    }
    spans
}

fn try_sum_same_skeleton_lines(a: &str, b: &str) -> Option<String> {
    let sa = extract_numeric_spans(a);
    let sb = extract_numeric_spans(b);
    if sa.is_empty() || sa.len() != sb.len() {
        return None;
    }
    let mut out = String::with_capacity(a.len() + 4);
    let mut cursor = 0usize;
    for (pa, pb) in sa.iter().zip(sb.iter()) {
        out.push_str(&a[cursor..pa.0]);
        let sum = pa.2 + pb.2;
        if (pa.3 || pb.3) && sum >= 0.0 {
            out.push('+');
        }
        if !pa.4 && !pb.4 && (sum - sum.round()).abs() < 1e-6 {
            use std::fmt::Write as _;
            let _ = write!(out, "{}", sum.round() as i64);
        } else {
            let s = format!("{sum:.2}");
            let trimmed = s.trim_end_matches('0').trim_end_matches('.');
            out.push_str(trimmed);
        }
        cursor = pa.1;
    }
    out.push_str(&a[cursor..]);
    Some(out)
}

/// Merges identical-skeleton split hybrid+pure explicit lines produced by `Alt+Ctrl+C`
/// (e.g. `60% increased Energy Shield` + `24% increased Energy Shield` -> `84% increased Energy Shield`).
fn merge_identical_skeleton_mods(mods: &mut Vec<String>) {
    let mut out: Vec<String> = Vec::with_capacity(mods.len());
    let mut skel_to_idx: HashMap<String, usize> = HashMap::with_capacity(mods.len());
    for line in mods.drain(..) {
        let skel = normalize_mod_skeleton(&clean_mod_multiline(&line));
        if skel.is_empty() {
            out.push(line);
            continue;
        }
        if let Some(&prev_idx) = skel_to_idx.get(&skel)
            && let Some(merged) = try_sum_same_skeleton_lines(&out[prev_idx], &line)
        {
            out[prev_idx] = merged;
            continue;
        }
        let idx = out.len();
        skel_to_idx.insert(skel, idx);
        out.push(line);
    }
    *mods = out;
}

/// Parses PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard text directly into `V3RawExtract` and evaluates `model_v3`.
pub fn evaluate_v3_from_clipboard(
    raw: &str,
    category: &str,
    rarity: &str,
    name: &str,
    base_type: &str,
) -> Option<V3Prediction> {
    let ext = extract_v3_from_clipboard(raw, category, rarity, name, base_type)?;
    evaluate_v3_raw(&ext)
}
