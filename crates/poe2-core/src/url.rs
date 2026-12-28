//! Trade2 / Wiki / Forum URL validation, RFC 3986 percent-encoding, and curl config escaping.

use serde_json::Value;

pub const TRADE2_SEARCH_BASE: &str = "https://www.pathofexile.com/trade2/search/poe2";
pub const MAX_TRADE_PATH_URL_LEN: usize = 2048;
pub const MAX_WIKI_URL_LEN: usize = 1024;
const MAX_WEIGHTED_TRADE_URL_LEN: usize = 16384;

pub fn percent_encode_component(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub fn curl_escape_cfg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_control() {
            continue;
        }
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly validates an RFC 3986 ASCII unreserved + `%XX` component and returns its decoded bytes.
/// Rejects non-ASCII, shell metacharacters, malformed `%XX`, and encoded control characters
/// (`0x00..=0x1F`, `0x7F`). When `forbid_path_escapes` is true (path segments), also rejects
/// `.`, `..`, literal `..`, and percent-encoded `.` (`%2e`), `/` (`%2f`), `\` (`%5c`), `%` (`%25`).
fn validate_and_decode_rfc3986_component(s: &str, forbid_path_escapes: bool) -> Option<Vec<u8>> {
    if s.is_empty() || !s.is_ascii() {
        return None;
    }
    if forbid_path_escapes && (s == "." || s == ".." || s.contains("..")) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            let val = (hi << 4) | lo;
            if val <= 0x1F || val == 0x7F {
                return None;
            }
            if forbid_path_escapes && matches!(val, b'.' | b'/' | b'\\' | b'%') {
                return None;
            }
            decoded.push(val);
            i += 3;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            decoded.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    Some(decoded)
}

pub fn is_safe_trade_url(url: &str) -> bool {
    const PREFIX: &str = "https://www.pathofexile.com/trade2/";
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return false;
    };
    if rest.is_empty() || url.len() > MAX_TRADE_PATH_URL_LEN {
        return false;
    }
    rest.split('/').enumerate().all(|(idx, seg)| {
        // GGG PoE 2 stateless `H4sI...=` query-ID path segments may carry base64 `=` padding.
        if idx >= 3
            && !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
        {
            true
        } else {
            validate_and_decode_rfc3986_component(seg, true).is_some()
        }
    })
}

/// Validates PoB Weighted-Sum Trade2 search URLs (`.../trade2/search/poe2/<league>?q=%7B...%7D`).
pub fn is_safe_weighted_trade_url(url: &str) -> bool {
    const PREFIX: &str = "https://www.pathofexile.com/trade2/search/poe2/";
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return false;
    };
    if url.len() > MAX_WEIGHTED_TRADE_URL_LEN {
        return false;
    }
    let Some((league_seg, query_val)) = rest.split_once("?q=") else {
        return false;
    };
    if validate_and_decode_rfc3986_component(league_seg, true).is_none() {
        return false;
    }
    let q_bytes = query_val.as_bytes();
    if !query_val.is_ascii()
        || q_bytes.len() < 6
        || !q_bytes[..3].eq_ignore_ascii_case(b"%7b")
        || !q_bytes[q_bytes.len() - 3..].eq_ignore_ascii_case(b"%7d")
    {
        return false;
    }
    let Some(decoded_bytes) = validate_and_decode_rfc3986_component(query_val, false) else {
        return false;
    };
    let Ok(decoded_str) = std::str::from_utf8(&decoded_bytes) else {
        return false;
    };
    matches!(
        serde_json::from_str::<Value>(decoded_str),
        Ok(Value::Object(_))
    )
}

pub fn is_safe_wiki_url(url: &str) -> bool {
    const PREFIX: &str = "https://www.poe2wiki.net/wiki/";
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return false;
    };
    if rest.is_empty() || url.len() > MAX_WIKI_URL_LEN {
        return false;
    }
    rest.split('/')
        .all(|seg| validate_and_decode_rfc3986_component(seg, true).is_some())
}

pub fn is_safe_forum_url(url: &str) -> bool {
    const PREFIXES: [&str; 2] = [
        "https://www.pathofexile.com/forum/view-forum/",
        "https://www.pathofexile.com/forum/view-thread/",
    ];
    let Some(rest) = PREFIXES.iter().find_map(|p| url.strip_prefix(p)) else {
        return false;
    };
    if rest.is_empty() || url.len() > MAX_WIKI_URL_LEN {
        return false;
    }
    rest.split('/')
        .all(|seg| validate_and_decode_rfc3986_component(seg, true).is_some())
}

pub fn is_safe_open_url(url: &str) -> bool {
    is_safe_trade_url(url)
        || is_safe_weighted_trade_url(url)
        || is_safe_wiki_url(url)
        || is_safe_forum_url(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_escape_cfg_strips_all_ascii_control_chars_and_escapes_quotes_backslashes() {
        let mut raw = String::from("ok");
        for b in 0u8..=0x1F {
            raw.push(b as char);
        }
        raw.push(0x7F as char);
        raw.push_str(r#"a"b\c"#);
        raw.push_str("—é");

        let escaped = curl_escape_cfg(&raw);
        assert_eq!(escaped, r#"oka\"b\\c—é"#);
        assert!(!escaped.chars().any(|c| c.is_ascii_control()));
    }
}
