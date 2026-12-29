use super::{DEFAULT_CHAOS_EXALT_RATE, DEFAULT_DIVINE_EXALT_RATE};
use poe2_core::text::{contains_ascii_ci, starts_with_ascii_ci};

fn parse_trade_number_bytes(bytes: &[u8], start: usize) -> Option<(f64, usize)> {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() || (b == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            break;
        }
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let mut stack = [0u8; 48];
    let mut len = 0usize;
    let mut overflow: Option<String> = None;
    let mut has_dot = false;
    let mut push_byte = |b: u8| {
        if let Some(ref mut s) = overflow {
            s.push(b as char);
        } else if len < stack.len() {
            stack[len] = b;
            len += 1;
        } else {
            let mut s = String::with_capacity(64);
            s.push_str(std::str::from_utf8(&stack[..len]).unwrap_or(""));
            s.push(b as char);
            overflow = Some(s);
        }
    };
    if bytes[i] == b'.' {
        push_byte(b'0');
    }
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            push_byte(b);
        } else if b == b'.' {
            if has_dot {
                break;
            }
            has_dot = true;
            push_byte(b'.');
        } else if b == b',' {
            let is_thousands = i + 3 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3].is_ascii_digit()
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_digit);
            if is_thousands {
                // strip thousands separator
            } else if bytes.get(i + 1).is_some_and(u8::is_ascii_digit) && !has_dot {
                // European decimal comma (e.g. "1,5 div")
                has_dot = true;
                push_byte(b'.');
            } else {
                break;
            }
        } else {
            break;
        }
        i += 1;
    }
    let num_str: &str = match overflow.as_deref() {
        Some(s) => s,
        None => std::str::from_utf8(&stack[..len]).ok()?,
    };
    let val = num_str.parse::<f64>().ok()?;
    if val.is_finite() && val > 0.0 {
        Some((val, i))
    } else {
        None
    }
}

pub fn parse_price_exalt_with_rates(
    price_text: &str,
    div_rate: f64,
    chaos_rate: f64,
) -> (Option<f64>, Option<f64>) {
    let bytes = price_text.as_bytes();
    let Some((mut val, i)) = parse_trade_number_bytes(bytes, 0) else {
        return (None, None);
    };
    // Support fractional prices such as "1/2 divine" or "3 / 4 div"
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'/' {
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len()
            && (bytes[j].is_ascii_digit()
                || (bytes[j] == b'.' && bytes.get(j + 1).is_some_and(u8::is_ascii_digit)))
            && let Some((den, _)) = parse_trade_number_bytes(bytes, j)
            && den > 0.0
        {
            val /= den;
        }
    }
    if !val.is_finite() || val <= 0.0 {
        return (None, None);
    }

    let d_rate = if div_rate.is_finite() && div_rate > 0.0 {
        div_rate
    } else {
        DEFAULT_DIVINE_EXALT_RATE
    };
    let c_rate = if chaos_rate.is_finite() && chaos_rate > 0.0 {
        chaos_rate
    } else {
        DEFAULT_CHAOS_EXALT_RATE
    };

    const B_SHARD: u16 = 1 << 0;
    const B_DIVINE: u16 = 1 << 1;
    const B_MIRROR: u16 = 1 << 2;
    const B_ANNUL: u16 = 1 << 3;
    const B_EXALT: u16 = 1 << 4;
    const B_CHAOS: u16 = 1 << 5;
    const B_CHANCE: u16 = 1 << 6;
    const B_VAAL: u16 = 1 << 7;
    const B_REGAL: u16 = 1 << 8;
    const B_ALCH: u16 = 1 << 9;
    const B_SMALL: u16 = 1 << 10;

    let mut mask: u16 = 0;
    for w in price_text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
    {
        if w.eq_ignore_ascii_case("shard") || w.eq_ignore_ascii_case("shards") {
            mask |= B_SHARD;
        } else if w.eq_ignore_ascii_case("divine")
            || w.eq_ignore_ascii_case("divines")
            || w.eq_ignore_ascii_case("div")
        {
            mask |= B_DIVINE;
        } else if w.eq_ignore_ascii_case("mirror") || w.eq_ignore_ascii_case("mirrors") {
            mask |= B_MIRROR;
        } else if w.eq_ignore_ascii_case("annul")
            || w.eq_ignore_ascii_case("annulment")
            || w.eq_ignore_ascii_case("annuls")
        {
            mask |= B_ANNUL;
        } else if w.eq_ignore_ascii_case("exalted")
            || w.eq_ignore_ascii_case("exalt")
            || w.eq_ignore_ascii_case("exalts")
            || w.eq_ignore_ascii_case("ex")
        {
            mask |= B_EXALT;
        } else if w.eq_ignore_ascii_case("chaos") {
            mask |= B_CHAOS;
        } else if w.eq_ignore_ascii_case("chance") {
            mask |= B_CHANCE;
        } else if w.eq_ignore_ascii_case("vaal") || w.eq_ignore_ascii_case("vaals") {
            mask |= B_VAAL;
        } else if w.eq_ignore_ascii_case("regal") || w.eq_ignore_ascii_case("regals") {
            mask |= B_REGAL;
        } else if w.eq_ignore_ascii_case("alchemy")
            || w.eq_ignore_ascii_case("alch")
            || w.eq_ignore_ascii_case("alchs")
        {
            mask |= B_ALCH;
        } else if w.eq_ignore_ascii_case("augmentation")
            || w.eq_ignore_ascii_case("transmutation")
            || w.eq_ignore_ascii_case("transmute")
            || w.eq_ignore_ascii_case("transmutes")
            || w.eq_ignore_ascii_case("aug")
            || w.eq_ignore_ascii_case("augs")
        {
            mask |= B_SMALL;
        }
    }

    let shard_div = if (mask & B_SHARD) != 0 { 20.0 } else { 1.0 };
    // Check trade currencies BEFORE rejecting "gold" so instant-buyout DOM strings like
    // "20× Exalted Orb Fee: 1,500 Gold" still parse as 20.0 Ex while pure "50000 Gold" returns None.
    if (mask & B_DIVINE) != 0 {
        let eff_div = val / shard_div;
        let raw_div = (eff_div * 10_000.0).round() / 10_000.0;
        return (
            Some((eff_div * d_rate * 100.0).round() / 100.0),
            Some(raw_div),
        );
    }
    let mult = if (mask & B_MIRROR) != 0 {
        50000.0
    } else if (mask & B_ANNUL) != 0 {
        15.0
    } else if (mask & B_EXALT) != 0 {
        1.0
    } else if (mask & B_CHAOS) != 0 {
        c_rate
    } else if (mask & B_CHANCE) != 0 {
        0.4
    } else if (mask & B_VAAL) != 0 {
        0.35
    } else if (mask & B_REGAL) != 0 {
        0.25
    } else if (mask & B_ALCH) != 0 {
        0.2
    } else if (mask & B_SMALL) != 0 {
        0.05
    } else {
        // Pure Gold prices (e.g. "50000 Gold") and unknown currencies fall through here.
        return (None, None);
    };
    (
        Some((val * (mult / shard_div) * 100.0).round() / 100.0),
        None,
    )
}

pub(super) fn parse_age_hours_static(
    age_text: &str,
    online_status: &str,
) -> (Option<f64>, &'static str) {
    let hours = extract_hours_only(age_text);
    // Prioritize Instant Buyout (merchant) over AFK/DND/Offline since buyouts work regardless of seller status.
    if contains_ascii_ci(online_status, "instant") {
        return (hours, "INSTANT");
    }
    if contains_ascii_ci(online_status, "offline") {
        return (hours, "OFFLINE");
    }
    if contains_ascii_ci(online_status, "do not disturb")
        || online_status
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|w| w.eq_ignore_ascii_case("dnd"))
    {
        return (hours, "DND");
    }
    if contains_ascii_ci(online_status, "afk") {
        return (hours, "AFK");
    }
    let tag = match hours {
        Some(h) if h <= 3.0 => "HOT",
        Some(h) if h <= 24.5 => "FRESH",
        Some(h) if h <= 72.5 => "RECENT",
        Some(_) => "STALE",
        None => "RECENT",
    };
    (hours, tag)
}

#[cfg(test)]
pub fn parse_age_hours(age_text: &str, online_status: &str) -> (Option<f64>, String) {
    let (h, tag) = parse_age_hours_static(age_text, online_status);
    (h, tag.to_string())
}

fn extract_hours_only(age_text: &str) -> Option<f64> {
    if contains_ascii_ci(age_text, "just now")
        || contains_ascii_ci(age_text, "few moments")
        || contains_ascii_ci(age_text, "a few seconds")
    {
        return Some(0.05);
    }
    let mut prev: Option<&str> = None;
    let mut saw_a_min = false;
    let mut saw_an_hour = false;
    let mut saw_a_day = false;
    let mut saw_a_week = false;
    let mut saw_a_month = false;
    let mut saw_a_year = false;

    for tok in age_text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
        .filter(|t| !t.is_empty())
    {
        if let Some(p) = prev {
            if p.as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
                && let Ok(n) = p.parse::<f64>()
                && n.is_finite()
                && n >= 0.0
            {
                if starts_with_ascii_ci(tok, "sec") {
                    return Some(n / 3600.0);
                } else if starts_with_ascii_ci(tok, "min") {
                    return Some(n / 60.0);
                } else if starts_with_ascii_ci(tok, "hour") || starts_with_ascii_ci(tok, "hr") {
                    return Some(n);
                } else if starts_with_ascii_ci(tok, "day") {
                    return Some(n * 24.0);
                } else if starts_with_ascii_ci(tok, "week") {
                    return Some(n * 168.0);
                } else if starts_with_ascii_ci(tok, "month") {
                    return Some(n * 720.0);
                } else if starts_with_ascii_ci(tok, "year")
                    || tok.eq_ignore_ascii_case("yr")
                    || tok.eq_ignore_ascii_case("yrs")
                {
                    return Some(n * 8760.0);
                }
            } else if p.eq_ignore_ascii_case("a") {
                if starts_with_ascii_ci(tok, "min") {
                    saw_a_min = true;
                } else if starts_with_ascii_ci(tok, "day") {
                    saw_a_day = true;
                } else if starts_with_ascii_ci(tok, "week") {
                    saw_a_week = true;
                } else if starts_with_ascii_ci(tok, "month") {
                    saw_a_month = true;
                } else if starts_with_ascii_ci(tok, "year") || tok.eq_ignore_ascii_case("yr") {
                    saw_a_year = true;
                }
            } else if p.eq_ignore_ascii_case("an")
                && (starts_with_ascii_ci(tok, "hour") || starts_with_ascii_ci(tok, "hr"))
            {
                saw_an_hour = true;
            }
        }
        prev = Some(tok);
    }
    if contains_ascii_ci(age_text, "second") {
        return Some(0.05);
    }
    if saw_a_min {
        return Some(1.0 / 60.0);
    }
    if saw_an_hour {
        return Some(1.0);
    }
    if saw_a_day || contains_ascii_ci(age_text, "yesterday") {
        return Some(24.0);
    }
    if saw_a_week || contains_ascii_ci(age_text, "last week") {
        return Some(168.0);
    }
    if saw_a_month || contains_ascii_ci(age_text, "last month") {
        return Some(720.0);
    }
    if saw_a_year || contains_ascii_ci(age_text, "last year") {
        return Some(8760.0);
    }
    None
}
