//! Shared zero-allocation ASCII case-insensitive text helpers and numeric utilities.

#[inline]
pub fn starts_with_ascii_ci(haystack: &str, prefix: &str) -> bool {
    haystack
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

#[inline]
pub fn ends_with_ascii_ci(haystack: &str, suffix: &str) -> bool {
    let h = haystack.as_bytes();
    let s = suffix.as_bytes();
    h.len() >= s.len() && h[h.len() - s.len()..].eq_ignore_ascii_case(s)
}

#[inline]
pub fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let n = needle.as_bytes();
    let h = haystack.as_bytes();
    if n.is_empty() {
        return Some(0);
    }
    if n.len() > h.len() {
        return None;
    }
    let first_lo = n[0].to_ascii_lowercase();
    let first_hi = n[0].to_ascii_uppercase();
    let limit = h.len() - n.len();
    let mut i = 0;
    while i <= limit {
        let b = h[i];
        if (b == first_lo || b == first_hi) && h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[inline]
pub fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    find_ascii_ci(haystack, needle).is_some()
}

/// Case-insensitively strips an ASCII prefix without unchecked UTF-8 byte slicing.
#[inline]
pub fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

/// Case-insensitively strips an ASCII suffix without unchecked UTF-8 byte slicing.
#[inline]
pub fn strip_ascii_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    let tail = s.get(split..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        s.get(..split)
    } else {
        None
    }
}

#[inline]
pub fn lowercase_into(src: &str, dst: &mut String) {
    dst.clear();
    if src.is_ascii() {
        dst.push_str(src);
        dst.make_ascii_lowercase();
    } else {
        for ch in src.chars() {
            for lc in ch.to_lowercase() {
                dst.push(lc);
            }
        }
    }
}

#[inline]
pub fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

#[inline]
pub fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

#[inline]
pub fn clamp_prob(p: f64) -> f64 {
    if p.is_finite() {
        p.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
pub fn median_f64_in_place(vals: &mut [f64]) -> f64 {
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    let mid = n / 2;
    let (left, &mut hi, _) = vals.select_nth_unstable_by(mid, f64::total_cmp);
    if n.is_multiple_of(2) {
        let lo = left.iter().copied().max_by(f64::total_cmp).unwrap_or(hi);
        0.5 * (lo + hi)
    } else {
        hi
    }
}

#[inline]
pub fn median_f64(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    let mut sorted = vals.to_vec();
    median_f64_in_place(&mut sorted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_ci_and_numeric_helpers_handle_edge_cases() {
        assert!(starts_with_ascii_ci("Item Class: Rings", "item class:"));
        assert!(ends_with_ascii_ci(
            "Fire Resistance (implicit)",
            "(IMPLICIT)"
        ));
        assert!(contains_ascii_ci("Expert Body Armour", "BODY ARMOUR"));
        assert_eq!(
            strip_ascii_prefix_ci("Note: ~price 5 ex", "note:"),
            Some(" ~price 5 ex")
        );
        assert_eq!(
            strip_ascii_suffix_ci("Life (Fractured)", "(fractured)"),
            Some("Life ")
        );
        let mut buf = String::new();
        lowercase_into("Fire RES", &mut buf);
        assert_eq!(buf, "fire res");
        assert_eq!(round1(1.26), 1.3);
        assert_eq!(round1(f64::NAN), 0.0);
        assert_eq!(round2(1.236), 1.24);
        assert_eq!(round2(f64::INFINITY), 0.0);
        assert_eq!(clamp_prob(1.5), 1.0);
        assert_eq!(clamp_prob(f64::NAN), 0.0);
        assert_eq!(median_f64(&[10.0, 2.0, 6.0]), 6.0);
        assert_eq!(median_f64(&[10.0, 2.0, 6.0, 4.0]), 5.0);
        assert_eq!(median_f64(&[42.0]), 42.0);
        assert_eq!(median_f64(&[9.0, 3.0]), 6.0);
        assert_eq!(median_f64(&[]), 0.0);

        // Verify O(M) select_nth median matches full sort bit-for-bit across odd & even lengths
        for input in [
            vec![7.0, 1.0, 9.0, 3.0, 5.0, 2.0, 8.0, 4.0],
            vec![7.0, 1.0, 9.0, 3.0, 5.0, 2.0, 8.0],
            vec![5.0, 5.0, 1.0, 9.0, 5.0, 2.0],
            vec![-3.5, 0.0, -0.0, 1.25],
        ] {
            let mut sorted = input.clone();
            sorted.sort_by(f64::total_cmp);
            let mid = sorted.len() / 2;
            let expected = if sorted.len().is_multiple_of(2) {
                0.5 * (sorted[mid - 1] + sorted[mid])
            } else {
                sorted[mid]
            };
            let mut work = input;
            let got = median_f64_in_place(&mut work);
            assert_eq!(got.to_bits(), expected.to_bits());
        }
    }
}
