//! Shared Path of Exile 2 item text, modifier cleaning, and numeric parsing helpers.
//!
//! Used across the offline `v3` pricing extractor (`crate::price::model_v3`), the
//! clipboard/live pricing estimator (`crate::price::estimator`), the Trade2 stat
//! matcher (`crate::price::trade_api`), and the pricing service (`crate::price`).
//! Keeping these primitives in one module guarantees consistent bracket stripping,
//! tag removal, and UTF-8-safe slicing across every parser path.

use std::borrow::Cow;

/// Trailing PoE 2 modifier source tags stripped by `clean_mod_line_fast` and `clean_mod_multiline`.
pub(crate) const MOD_TAG_SUFFIXES: [&str; 12] = [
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

/// Case-insensitively strips an ASCII suffix without unchecked UTF-8 byte slicing.
pub(crate) fn strip_ascii_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    let tail = s.get(split..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        s.get(..split)
    } else {
        None
    }
}

/// Strips PoE 2 trade2 bracket wiki-link markup into `out`:
/// `[Resistances|Fire Resistance]` -> `Fire Resistance`, `[Physical] Damage` -> `Physical Damage`.
pub(crate) fn strip_bracket_markup_into(s: &str, out: &mut String) {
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
pub(crate) fn strip_bracket_markup_fast<'a>(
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
pub(crate) fn strip_bracket_markup(s: &str) -> String {
    if !s.contains('[') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    strip_bracket_markup_into(s, &mut out);
    out
}

/// Zero-copy when no `[` is present; otherwise strips PoE 2 bracket markup into an owned `String`.
pub(crate) fn strip_bracket_markup_cow(s: &str) -> Cow<'_, str> {
    if !s.contains('[') {
        return Cow::Borrowed(s);
    }
    Cow::Owned(strip_bracket_markup(s))
}

/// Collapses runs of Unicode whitespace into single ASCII spaces and trims leading/trailing space.
pub(crate) fn collapse_ws(s: &str) -> String {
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
pub(crate) fn clean_mod_line_fast<'a>(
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
pub(crate) fn clean_mod_line(line: &str) -> String {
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

/// Cleans a potentially multi-line PoE 2 mod string for the `v3` feature extractor:
/// collapses whitespace, strips bracket markup, removes trailing `MOD_TAG_SUFFIXES`,
/// and strips `Alt+Ctrl+C` inline numeric roll ranges `(lo-hi)` / fixed single-number
/// annotations `(N)` immediately following a digit.
/// (Intentionally preserves prose parentheticals and non-digit-adjacent parens to remain
/// 100% bit-identical to `train_pricing_v3.py` on plain `Ctrl+C` and Trade2 JSON lines.)
pub(crate) fn clean_mod_multiline(raw: &str) -> String {
    let collapsed = collapse_ws(raw);
    let owned = strip_bracket_markup(&collapsed);
    let mut s: &str = owned.trim();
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
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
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
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

/// Normalizes a cleaned modifier string into its lowercase `#`-placeholder skeleton
/// (exact mirror of `tests/pricing_common.py::normalize_mod_skeleton`).
pub(crate) fn normalize_mod_skeleton(cleaned: &str) -> String {
    let low = cleaned.to_lowercase();
    let bytes = low.as_bytes();
    let mut out = String::with_capacity(low.len());
    let mut i = 0usize;
    let mut prev_ws = true;
    while i < bytes.len() {
        let b = bytes[i];
        let is_num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit());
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
    out
}

/// Extracts the first signed integer or decimal number from `s`, returning `None` if absent
/// or non-finite.
pub(crate) fn first_signed_num(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit());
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
pub(crate) fn parse_range_avg(s: &str) -> f64 {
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
        assert_eq!(
            strip_bracket_markup("[Physical] Damage"),
            "Physical Damage"
        );
        assert_eq!(strip_bracket_markup("unclosed [bracket"), "unclosed [bracket");
        assert!(matches!(strip_bracket_markup_cow("plain"), Cow::Borrowed("plain")));
        assert!(matches!(
            strip_bracket_markup_cow("[Cold]"),
            Cow::Owned(ref s) if s == "Cold"
        ));
    }

    #[test]
    fn clean_mod_multiline_and_skeleton_match_v3_contract() {
        let cleaned = clean_mod_multiline("  +45% to [Resistances|Fire Resistance]\n (fractured) ");
        assert_eq!(cleaned, "+45% to Fire Resistance");
        assert_eq!(
            normalize_mod_skeleton(&cleaned),
            "#% to fire resistance"
        );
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
}
