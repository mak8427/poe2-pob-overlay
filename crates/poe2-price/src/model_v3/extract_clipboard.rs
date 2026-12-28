//! PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard extractor (`extract_v3_from_clipboard`),
//! inline requirements parser, hybrid-mod skeleton-sum merger, and `evaluate_v3_from_clipboard`.

use std::borrow::Cow;
use std::collections::HashMap;

use poe2_core::item_text::{
    clean_mod_multiline, first_signed_num, normalize_mod_skeleton, parse_range_avg,
};

use super::features_pass1::{canonical_cat_id, parse_catalyst_key};
use super::{V3Prediction, V3RawExtract, evaluate_v3_raw};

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
        if !raw_sec.lines().any(|l| !l.trim().is_empty()) {
            continue;
        }
        let idx = sec_idx;
        sec_idx += 1;
        let mut in_reqs = false;
        let mut pending_adv_tag: Option<&'static str> = None;
        if idx == 0 {
            continue;
        }

        // Join wrapped multiline mods (e.g. `Bonded: ... gain an\nadditional ... (rune)` or
        // `Ambushing Hits ... Corrupted Blood on\nHit equal to 30% ... (implicit)`), plus
        // wrapped multi-line `(reminder ...)` text so it is discarded cleanly, while never
        // mangling complete `Bonded:` lines onto following `(rune)` lines.
        let is_non_exp_tag = |s: &str| {
            let l = s.to_ascii_lowercase();
            l.ends_with("(implicit)") || l.ends_with("(rune)") || l.ends_with("(enchant)")
        };
        let ends_dangling = |s: &str| {
            let l = s.to_ascii_lowercase();
            [
                " on", " to", " of", " an", " a", " the", " with", " in", " for", " from", " per",
                " and", " or", " if", " as",
            ]
            .iter()
            .any(|w| l.ends_with(w))
        };
        let raw_lines: Vec<&str> = raw_sec
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let mut merged_lines: Vec<String> = Vec::with_capacity(raw_lines.len());
        for rl in raw_lines {
            let starts_lower = rl
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_lowercase());
            if let Some(prev) = merged_lines.last_mut() {
                if prev.starts_with('(') && !prev.ends_with(')') {
                    if !rl.starts_with('{') && !rl.starts_with('(') {
                        prev.push(' ');
                        prev.push_str(rl);
                        continue;
                    }
                } else if !prev.ends_with(':') && !prev.starts_with('{') && !prev.starts_with('(') {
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
                    if starts_lower
                        || ends_dangling(prev)
                        || (is_non_exp_tag(rl)
                            && !is_non_exp_tag(prev)
                            && !prev_is_bonded
                            && !rl_starts_new_mod)
                    {
                        prev.push(' ');
                        prev.push_str(rl);
                        continue;
                    }
                }
            }
            merged_lines.push(rl.to_string());
        }

        for line_owned in &merged_lines {
            let line = line_owned.as_str();
            if in_flavor_or_note {
                continue;
            }
            let bytes = line.as_bytes();
            if bytes[0] == b'{' && bytes[bytes.len() - 1] == b'}' {
                saw_adv_headers = true;
                let low = line.to_ascii_lowercase();
                if low.contains("forgemarked") {
                    ext.is_forgemarked = true;
                    pending_adv_tag = Some("frac");
                } else if low.contains("fractured") {
                    pending_adv_tag = Some("frac");
                } else if low.contains("desecrated") {
                    pending_adv_tag = Some("desec");
                } else if low.contains("implicit") {
                    pending_adv_tag = Some("imp");
                } else if low.contains("enchant") {
                    pending_adv_tag = Some("ench");
                } else if low.contains("rune") {
                    pending_adv_tag = Some("rune");
                } else {
                    pending_adv_tag = Some("exp");
                }
                continue;
            }
            if bytes[0] == b'(' && bytes[bytes.len() - 1] == b')' {
                continue;
            }
            if line.eq_ignore_ascii_case("requirements:") {
                in_reqs = true;
                continue;
            }
            if line.eq_ignore_ascii_case("twice corrupted") {
                ext.double_corrupted = true;
                ext.corrupted = true;
                continue;
            }
            if line.eq_ignore_ascii_case("corrupted") {
                ext.corrupted = true;
                continue;
            }
            if line.eq_ignore_ascii_case("sanctified") {
                ext.sanctified = true;
                continue;
            }
            if line.eq_ignore_ascii_case("mirrored") {
                ext.mirrored = true;
                continue;
            }
            if line.eq_ignore_ascii_case("forgemarked") {
                ext.is_forgemarked = true;
                continue;
            }
            if line.eq_ignore_ascii_case("desecrated")
                || line.eq_ignore_ascii_case("desecrated prefix")
                || line.eq_ignore_ascii_case("desecrated suffix")
                || line.eq_ignore_ascii_case("unrevealed desecrated prefix")
                || line.eq_ignore_ascii_case("unrevealed desecrated suffix")
            {
                ext.desecrated = true;
                continue;
            }
            if line.eq_ignore_ascii_case("fractured item") {
                ext.fractured = true;
                continue;
            }
            if line.eq_ignore_ascii_case("unidentified") {
                return None;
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
                continue;
            }
            if let Some(rest) = line
                .get(..9)
                .filter(|h| h.eq_ignore_ascii_case("requires "))
                .map(|_| &line[9..])
            {
                parse_inline_requirements(rest, &mut ext);
                continue;
            }
            if let Some((k_raw, rest)) = line.split_once(':') {
                let k = k_raw.trim();
                let kl = k.to_ascii_lowercase();
                if kl == "note" {
                    in_flavor_or_note = true;
                    continue;
                } else if kl == "requires" || kl == "requirements" {
                    parse_inline_requirements(rest, &mut ext);
                    continue;
                } else if kl == "item level" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.ilvl = v.round() as i64;
                    }
                    continue;
                } else if kl == "quality" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.quality = ext.quality.max(v.abs());
                    }
                    continue;
                } else if let Some(cat_k) = parse_catalyst_key(k) {
                    if let Some(v) = first_signed_num(rest) {
                        ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                        ext.quality = ext.quality.max(v.abs());
                        ext.catalyst_type = cat_k;
                    }
                    continue;
                } else if kl == "radius" {
                    let rl = rest.trim().to_ascii_lowercase();
                    if rl.contains("large") {
                        ext.jewel_radius = 3.0;
                    } else if rl.contains("medium") {
                        ext.jewel_radius = 2.0;
                    } else if rl.contains("small") {
                        ext.jewel_radius = 1.0;
                    }
                    continue;
                } else if kl.contains("ward") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.runic_ward = ext.runic_ward.max(v.abs());
                    }
                    continue;
                } else if kl == "reload time" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.reload_time = ext.reload_time.max(v.abs());
                    }
                    continue;
                } else if kl == "sockets" {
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
                    continue;
                } else if kl == "armour" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.armour = v.abs();
                    }
                    continue;
                } else if kl == "evasion rating" || kl == "evasion" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.evasion = v.abs();
                    }
                    continue;
                } else if kl == "energy shield" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.prop_es = v.abs();
                    }
                    continue;
                } else if kl == "block chance" || kl == "chance to block" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.block = v.abs();
                    }
                    continue;
                } else if kl == "spirit" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.prop_spirit = v.abs();
                    }
                    continue;
                } else if kl == "physical damage" {
                    ext.phys_avg += parse_range_avg(rest);
                    continue;
                } else if kl == "elemental damage"
                    || kl == "fire damage"
                    || kl == "cold damage"
                    || kl == "lightning damage"
                {
                    ext.ele_avg += parse_range_avg(rest);
                    continue;
                } else if kl == "chaos damage" {
                    ext.chaos_avg += parse_range_avg(rest);
                    continue;
                } else if kl == "attacks per second" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.aps = v.abs();
                    }
                    continue;
                } else if kl == "critical hit chance" || kl == "critical strike chance" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.crit_base = v.abs();
                    }
                    continue;
                } else if kl == "grants skill" {
                    let rl = rest.to_ascii_lowercase();
                    let has_mod_tag = rl.contains("(fractured)")
                        || rl.contains("(forgemarked)")
                        || rl.contains("(desecrated)")
                        || rl.contains("(implicit)")
                        || rl.contains("(enchant)")
                        || rl.contains("(rune)");
                    if !has_mod_tag {
                        ext.has_granted_skill = true;
                        ext.granted_skills.push(rest.trim().to_string());
                        continue;
                    }
                } else if kl == "weapon range" || kl == "limited to" || kl == "stack size" {
                    continue;
                }
            }

            if line == name || line == base_type || poe2_core::affix::is_property_line(line) {
                continue;
            }
            let cleaned_adv = strip_adv_roll_annotations(line);
            let mod_line = cleaned_adv.as_ref();
            let low = mod_line.to_ascii_lowercase();
            let group = if low.contains("(forgemarked)") {
                ext.is_forgemarked = true;
                ext.n_forgemarked += 1;
                "frac"
            } else if low.contains("(fractured)") {
                "frac"
            } else if low.contains("(desecrated)") {
                "desec"
            } else if low.contains("(implicit)") {
                "imp"
            } else if low.contains("(enchant)") {
                "ench"
            } else if low.contains("(rune)") {
                "rune"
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
