pub use crate::guide::HttpClientError;
use poe2_core::platform::{AtomicWriteOptions, atomic_write_file_with};
use poe2_core::url::curl_escape_cfg;
use serde::Deserialize;
#[cfg(test)]
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const GGG_UA: &str = "OAuth pob/0.27.0 (contact: pob@pathofbuilding.community)";
const MAX_GGG_API_BYTES: &str = "2097152";
const MAX_BACKUP_XML_BYTES: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct PobOAuthTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expiry: u64,
}

#[derive(Debug, Clone)]
pub struct SyncRequest {
    pub settings_xml: PathBuf,
    pub char_name_hint: Option<String>,
    pub expected_hash: String,
    pub expected_league: String,
    pub loaded_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct FetchedCharacter {
    pub char_name: String,
    pub json_str: String,
    pub target_xml: PathBuf,
}

/// Minimal pure-Rust SHA-1 (RFC 3174) used solely to match PoB 2's `lastCharacterHash = sha1(name)`.
pub fn sha1_hex(input: &[u8]) -> String {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let mut compress = |chunk: &[u8; 64]| {
        let mut w = [0u32; 80];
        for (slot, word) in w[..16].iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    };

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let (full_chunks, rem) = input.as_chunks::<64>();
    for chunk in full_chunks {
        compress(chunk);
    }

    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total_tail = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail - 8..total_tail].copy_from_slice(&bit_len.to_be_bytes());
    for chunk in tail[..total_tail].as_chunks::<64>().0 {
        compress(chunk);
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(40);
    for w in [h0, h1, h2, h3, h4] {
        for shift in (0..8).rev() {
            out.push(HEX[((w >> (shift * 4)) & 0x0f) as usize] as char);
        }
    }
    out
}

fn xml_escape_attr_for_quote(s: &str, quote: u8) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' if quote == b'"' => out.push_str("&quot;"),
            '\'' if quote == b'\'' => out.push_str("&apos;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape_attr(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

fn find_attr_value_bounds(xml: &str, attr: &str) -> Option<(usize, usize)> {
    let bytes = xml.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if xml[i..].starts_with("<!--") {
            if let Some(end) = xml[i + 4..].find("-->") {
                i += 4 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if xml[i..].starts_with("<![CDATA[") {
            if let Some(end) = xml[i + 9..].find("]]>") {
                i += 9 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if xml[i..].starts_with("<?") {
            if let Some(end) = xml[i + 2..].find("?>") {
                i += 2 + end + 2;
            } else {
                break;
            }
            continue;
        }

        i += 1;
        if i >= len {
            break;
        }
        if bytes[i] == b'/' || bytes[i] == b'!' {
            while i < len && bytes[i] != b'>' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }

        // Skip element tag name
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'>' | b'/' | b'<' | b'"' | b'\'')
        {
            i += 1;
        }

        // Scan attributes within this opening / self-closing tag
        while i < len {
            let ws_start = i;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                break;
            }
            if bytes[i] == b'>' {
                i += 1;
                break;
            }
            if bytes[i] == b'/' {
                i += 1;
                if i < len && bytes[i] == b'>' {
                    i += 1;
                }
                break;
            }
            // Require whitespace separator before every attribute name
            if i == ws_start {
                i += 1;
                continue;
            }
            let name_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'=' | b'>' | b'/' | b'"' | b'\'')
            {
                i += 1;
            }
            let name_end = i;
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
                    let val_end = i;
                    if i < len {
                        i += 1;
                        if &xml[name_start..name_end] == attr {
                            return Some((val_start, val_end));
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_attr(xml: &str, attr: &str) -> Option<String> {
    let (val_start, val_end) = find_attr_value_bounds(xml, attr)?;
    Some(xml_unescape_attr(&xml[val_start..val_end]))
}

fn set_or_insert_attr(xml: &str, attr: &str, new_val: &str, anchor_attr: &str) -> String {
    if let Some((val_start, val_end)) = find_attr_value_bounds(xml, attr) {
        let quote = val_start
            .checked_sub(1)
            .and_then(|idx| xml.as_bytes().get(idx).copied())
            .filter(|&q| q == b'"' || q == b'\'')
            .unwrap_or(b'"');
        let escaped = xml_escape_attr_for_quote(new_val, quote);
        let mut out = String::with_capacity(xml.len() + escaped.len());
        out.push_str(&xml[..val_start]);
        out.push_str(&escaped);
        out.push_str(&xml[val_end..]);
        return out;
    }
    if let Some((_, anchor_end)) = find_attr_value_bounds(xml, anchor_attr) {
        let escaped = xml_escape_attr_for_quote(new_val, b'"');
        let mut out = String::with_capacity(xml.len() + attr.len() + escaped.len() + 4);
        out.push_str(&xml[..anchor_end + 1]);
        out.push(' ');
        out.push_str(attr);
        out.push_str("=\"");
        out.push_str(&escaped);
        out.push('"');
        out.push_str(&xml[anchor_end + 1..]);
        return out;
    }
    xml.to_string()
}

fn sanitize_error_snippet(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_space = true;
    let mut count = 0usize;
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
        } else {
            out.push(mapped);
            prev_space = false;
            count += 1;
        }
        if count >= max_chars {
            break;
        }
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out
}

#[derive(Deserialize)]
struct OAuthErrorDto {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

fn sanitize_oauth_error(code: u16, body: &str) -> String {
    if let Ok(dto) = serde_json::from_str::<OAuthErrorDto>(body)
        && let Some(err) = dto.error.as_deref()
    {
        let err_clean = sanitize_error_snippet(err, 80);
        if let Some(desc) = dto.error_description.as_deref() {
            let desc_clean = sanitize_error_snippet(desc, 160);
            if !desc_clean.is_empty() {
                return format!("HTTP {code}: {err_clean} ({desc_clean})");
            }
        }
        if !err_clean.is_empty() {
            return format!("HTTP {code}: {err_clean}");
        }
    }
    format!("HTTP {code} (invalid or unexpected OAuth response; re-authorize in PoB 2)")
}

/// Dedicated HTTPS-only, no-redirect `curl` transport for GGG OAuth token refresh
/// and authenticated character API calls. Credentials are passed strictly via stdin
/// (`-K -`) and never exposed in process arguments or redirected to third parties.
fn ggg_curl_request(cfg_stdin: &str, op: &str) -> Result<(u16, String), HttpClientError> {
    let mut child = Command::new("curl")
        .args([
            "-sS",
            "--proto",
            "=https",
            "--max-redirs",
            "0",
            "--max-time",
            "12",
            "--max-filesize",
            MAX_GGG_API_BYTES,
            "-g",
            "-w",
            "\n%{http_code}",
            "-K",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(HttpClientError::Spawn)?;

    let write_res = if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(cfg_stdin.as_bytes())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "curl stdin unavailable",
        ))
    };
    if let Err(e) = write_res {
        let _ = child.kill();
        let _ = child.wait();
        return Err(HttpClientError::Io(e));
    }

    let out = child.wait_with_output().map_err(HttpClientError::Io)?;
    if !out.status.success() {
        let stderr = sanitize_error_snippet(&String::from_utf8_lossy(&out.stderr), 160);
        return Err(HttpClientError::CurlFailed {
            status: out.status.code(),
            stderr: format!("{op}: {stderr}"),
        });
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code_str) = text
        .rsplit_once('\n')
        .ok_or(HttpClientError::MalformedResponse(
            "unexpected curl output from GGG API",
        ))?;
    let code: u16 = code_str.trim().parse().ok().filter(|&c| c > 0).ok_or(
        HttpClientError::MalformedResponse("invalid HTTP status from GGG API"),
    )?;
    Ok((code, body.to_string()))
}

fn ggg_api_get(url: &str, access_token: &str) -> Result<(u16, String), HttpClientError> {
    if !url.starts_with("https://api.pathofexile.com/") {
        return Err(HttpClientError::BlockedUrl {
            reason: "Refusing to send GGG OAuth Bearer token to untrusted URL".to_string(),
        });
    }
    let cfg_stdin = format!(
        "user-agent = \"{}\"\nheader = \"Authorization: Bearer {}\"\nheader = \"Accept: application/json\"\nurl = \"{}\"\n",
        curl_escape_cfg(GGG_UA),
        curl_escape_cfg(access_token),
        curl_escape_cfg(url),
    );
    ggg_curl_request(&cfg_stdin, "GGG character API")
}

fn atomic_write_bytes(path: &Path, content: &[u8]) -> Result<(), HttpClientError> {
    atomic_write_file_with(path, content, AtomicWriteOptions::PRIVATE)?;
    Ok(())
}

fn atomic_write(path: &Path, content: &str) -> Result<(), HttpClientError> {
    atomic_write_bytes(path, content.as_bytes())
}

/// Keeps a `.xml.bak` backup copy of an existing PoB 2 build XML before a destructive sync overwrite.
pub fn backup_build_xml(xml_path: &Path) -> Result<Option<PathBuf>, HttpClientError> {
    let meta = match fs::metadata(xml_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(HttpClientError::Io(e)),
    };
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > MAX_BACKUP_XML_BYTES {
        return Err(HttpClientError::Parse(format!(
            "Build XML exceeds backup size limit ({} bytes)",
            meta.len()
        )));
    }
    let bytes = fs::read(xml_path)?;
    let mut bak_os = xml_path.as_os_str().to_os_string();
    bak_os.push(".bak");
    let bak_path = PathBuf::from(bak_os);
    atomic_write_bytes(&bak_path, &bytes)?;
    Ok(Some(bak_path))
}

pub fn read_pob_tokens(settings_xml: &Path) -> Result<PobOAuthTokens, HttpClientError> {
    let raw = fs::read_to_string(settings_xml)?;
    let access_token = extract_attr(&raw, "lastToken").unwrap_or_default();
    let refresh_token = extract_attr(&raw, "lastRefreshToken").unwrap_or_default();
    if access_token.is_empty() && refresh_token.is_empty() {
        return Err(HttpClientError::Parse(
            "PoB 2 is not authorized with Path of Exile yet (authorize in PoB 2 Import tab first)"
                .to_string(),
        ));
    }
    let expiry = extract_attr(&raw, "tokenExpiry")
        .and_then(|s| {
            let t = s.trim();
            t.parse::<u64>().ok().or_else(|| {
                t.parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v >= 0.0 && *v <= u64::MAX as f64)
                    .map(|v| v.floor() as u64)
            })
        })
        .unwrap_or(0);
    Ok(PobOAuthTokens {
        access_token,
        refresh_token,
        expiry,
    })
}

fn refresh_pob_tokens(
    settings_xml: &Path,
    refresh_token: &str,
) -> Result<PobOAuthTokens, HttpClientError> {
    if refresh_token.is_empty() {
        return Err(HttpClientError::Parse(
            "Missing OAuth refresh token; re-authorize in PoB 2".to_string(),
        ));
    }
    let form = format!(
        "client_id=pob&grant_type=refresh_token&refresh_token={}",
        url_encode_segment(refresh_token)
    );
    let cfg_stdin = format!(
        "user-agent = \"{}\"\nrequest = \"POST\"\nheader = \"Accept: application/json\"\ndata = \"{}\"\nurl = \"https://www.pathofexile.com/oauth/token\"\n",
        curl_escape_cfg(GGG_UA),
        curl_escape_cfg(&form),
    );

    let (code, body) = ggg_curl_request(&cfg_stdin, "OAuth token refresh")?;
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!(
                "OAuth refresh failed: {}",
                sanitize_oauth_error(code, &body)
            ),
        });
    }

    #[derive(Deserialize)]
    struct OAuthTokenDto {
        #[serde(default)]
        access_token: Option<String>,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default)]
        expires_in: Option<u64>,
    }

    let dto: OAuthTokenDto = serde_json::from_str(&body).map_err(|_| {
        HttpClientError::Parse(format!(
            "OAuth refresh failed: {}",
            sanitize_oauth_error(code, &body)
        ))
    })?;
    let access = dto.access_token.filter(|s| !s.is_empty()).ok_or_else(|| {
        HttpClientError::Parse(format!(
            "OAuth refresh failed: {}",
            sanitize_oauth_error(code, &body)
        ))
    })?;
    let new_refresh = dto
        .refresh_token
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| refresh_token.to_string());
    let expires_in = dto.expires_in.unwrap_or(28800);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let expiry = now.saturating_add(expires_in);

    // Atomically persist refreshed tokens back into PoB 2 Settings.xml so PoB 2 stays signed in
    if let Ok(mut xml) = fs::read_to_string(settings_xml) {
        xml = set_or_insert_attr(&xml, "lastToken", &access, "lastRefreshToken");
        xml = set_or_insert_attr(&xml, "lastRefreshToken", &new_refresh, "lastToken");
        xml = set_or_insert_attr(&xml, "tokenExpiry", &expiry.to_string(), "lastToken");
        if let Err(e) = atomic_write(settings_xml, &xml) {
            eprintln!(
                "Warning: failed to persist refreshed OAuth tokens to {:?}: {e}",
                settings_xml
            );
        }
    }

    Ok(PobOAuthTokens {
        access_token: access,
        refresh_token: new_refresh,
        expiry,
    })
}

fn ensure_valid_token(settings_xml: &Path) -> Result<PobOAuthTokens, HttpClientError> {
    let tok = read_pob_tokens(settings_xml)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if tok.access_token.is_empty() || (tok.expiry > 0 && tok.expiry <= now.saturating_add(60)) {
        refresh_pob_tokens(settings_xml, &tok.refresh_token)
    } else {
        Ok(tok)
    }
}

fn url_encode_segment(s: &str) -> String {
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

fn match_character_name_by_hash<'a>(
    names: impl Iterator<Item = &'a str>,
    expected_hash: &str,
    expected_league: &str,
) -> Result<String, HttpClientError> {
    let hash = expected_hash.trim();
    if hash.is_empty() {
        return Err(HttpClientError::Parse(
            "Refusing to auto-sync: active PoB 2 build has no linked character hash (theorycraft or guide XML?). Import & save your character once in PoB 2, or set `character_name` in config.toml.".to_string(),
        ));
    }

    for name in names {
        if sha1_hex(name.as_bytes()).eq_ignore_ascii_case(hash) {
            return Ok(name.to_string());
        }
    }

    let league_note = if expected_league.trim().is_empty() {
        String::new()
    } else {
        format!(" (league '{}')", expected_league.trim())
    };
    Err(HttpClientError::Parse(format!(
        "Refusing to auto-sync: no PoE 2 character on your account matches this PoB build's character hash{league_note}. Import & save your character once in PoB 2, or set `character_name` in config.toml."
    )))
}

#[cfg(test)]
fn match_character_by_hash(
    chars: &[Value],
    expected_hash: &str,
    expected_league: &str,
) -> Result<String, HttpClientError> {
    match_character_name_by_hash(
        chars
            .iter()
            .filter_map(|c| c.get("name").and_then(|v| v.as_str())),
        expected_hash,
        expected_league,
    )
}

#[derive(Deserialize)]
struct CharacterEntryDto {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct CharacterListDto {
    #[serde(default)]
    characters: Option<Vec<CharacterEntryDto>>,
}

fn resolve_character_name_with_token(
    settings_xml: &Path,
    tok: &mut PobOAuthTokens,
    expected_hash: &str,
    expected_league: &str,
) -> Result<String, HttpClientError> {
    if expected_hash.trim().is_empty() {
        return match_character_name_by_hash(std::iter::empty(), expected_hash, expected_league);
    }

    let (mut code, mut body) = ggg_api_get(
        "https://api.pathofexile.com/character/poe2",
        &tok.access_token,
    )?;
    if code == 401 {
        *tok = refresh_pob_tokens(settings_xml, &tok.refresh_token)?;
        let res = ggg_api_get(
            "https://api.pathofexile.com/character/poe2",
            &tok.access_token,
        )?;
        code = res.0;
        body = res.1;
    }
    if code == 429 {
        return Err(HttpClientError::HttpStatus {
            status: 429,
            detail: "GGG API rate-limited (HTTP 429); retrying later".to_string(),
        });
    }
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("GGG character list API returned HTTP {code}"),
        });
    }
    let dto: CharacterListDto = serde_json::from_str(&body).map_err(|_| {
        HttpClientError::Parse("GGG character list API returned invalid JSON".to_string())
    })?;
    let chars = dto
        .characters
        .ok_or_else(|| HttpClientError::Parse("No characters in GGG API response".to_string()))?;

    match_character_name_by_hash(
        chars.iter().filter_map(|c| c.name.as_deref()),
        expected_hash,
        expected_league,
    )
}

fn fetch_character_json_with_token(
    settings_xml: &Path,
    tok: &mut PobOAuthTokens,
    char_name: &str,
) -> Result<String, HttpClientError> {
    let url = format!(
        "https://api.pathofexile.com/character/poe2/{}",
        url_encode_segment(char_name)
    );
    let (mut code, mut body) = ggg_api_get(&url, &tok.access_token)?;
    if code == 401 {
        *tok = refresh_pob_tokens(settings_xml, &tok.refresh_token)?;
        let res = ggg_api_get(&url, &tok.access_token)?;
        code = res.0;
        body = res.1;
    }
    if code == 429 {
        return Err(HttpClientError::HttpStatus {
            status: 429,
            detail: "GGG API rate-limited (HTTP 429); retrying later".to_string(),
        });
    }
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("GGG character API returned HTTP {code} for {char_name}"),
        });
    }
    Ok(body)
}

/// Runs all GGG OAuth + HTTP character fetches without holding any `PobEngine` mutex,
/// serialized by `sync_lock` so concurrent daemon sync triggers never race on OAuth token refresh.
/// Reads `Settings.xml` at most once and reuses any refreshed token across both API calls.
pub fn fetch_character_for_sync(
    req: &SyncRequest,
    sync_lock: &Mutex<()>,
) -> Result<FetchedCharacter, HttpClientError> {
    let _sync_guard = sync_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut tok = ensure_valid_token(&req.settings_xml)?;
    let char_name = match req
        .char_name_hint
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(name) => name.trim().to_string(),
        None => resolve_character_name_with_token(
            &req.settings_xml,
            &mut tok,
            &req.expected_hash,
            &req.expected_league,
        )?,
    };
    let json_str = fetch_character_json_with_token(&req.settings_xml, &mut tok, &char_name)?;
    Ok(FetchedCharacter {
        char_name,
        json_str,
        target_xml: req.loaded_path.clone(),
    })
}

fn classify_client_log_line(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    // 1. Anchor gameplay system messages strictly at `] : ` so whisper (`@From`), global (`#`),
    //    trade (`$`), party (`%`), guild (`&`), and local town chat (`Player: ...`) can never
    //    spoof zone changes or level-ups and trigger GGG OAuth syncs.
    if let Some((_, msg)) = trimmed.split_once("] : ") {
        let msg = msg.trim_start();
        if msg.starts_with("You have entered ") {
            return Some("zone change");
        }
        if let Some((who, rest)) = msg.split_once(" is now level ")
            && !who.is_empty()
            && !who.contains(':')
            && !who.starts_with(['@', '#', '$', '%', '&', '<'])
            && rest
                .trim_start()
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
        {
            return Some("level up");
        }
        return None;
    }

    // 2. Engine-level transition lines appear immediately after `] ` (never prefixed by chat symbols).
    if let Some((_, after)) = trimmed.split_once("] ") {
        let after = after.trim_start();
        if after.starts_with("Connecting to instance server")
            || (after.starts_with("[SCENE] Set Source [")
                && !after.contains("[(null)]")
                && !after.contains("[Login]"))
        {
            return Some("zone change");
        }
    }
    None
}

pub fn drain_client_log_lines(
    log_path: &Path,
    pos: &mut u64,
    open_reader: &mut Option<(u64, BufReader<File>)>,
    byte_buf: &mut Vec<u8>,
) -> Option<&'static str> {
    let Ok(meta) = fs::metadata(log_path) else {
        *open_reader = None;
        return None;
    };
    let len = meta.len();
    let ino = meta.ino();

    // Reopen on first poll, inode replacement (log rotation), or truncation
    let needs_reopen = match open_reader.as_ref() {
        None => true,
        Some((open_ino, _)) => *open_ino != ino || len < *pos,
    };
    if needs_reopen {
        if open_reader
            .as_ref()
            .is_some_and(|(open_ino, _)| *open_ino != ino)
            || len < *pos
        {
            *pos = 0;
        }
        match File::open(log_path) {
            Ok(mut f) => {
                if f.seek(SeekFrom::Start(*pos)).is_ok() {
                    *open_reader = Some((ino, BufReader::new(f)));
                } else {
                    *open_reader = None;
                    return None;
                }
            }
            Err(_) => {
                *open_reader = None;
                return None;
            }
        }
    }

    let mut trigger_reason: Option<&'static str> = None;
    if let Some((_, reader)) = open_reader.as_mut()
        && len > *pos
    {
        loop {
            byte_buf.clear();
            match reader.read_until(b'\n', byte_buf) {
                Ok(0) => break,
                Ok(n) => {
                    if !byte_buf.ends_with(b"\n") {
                        // Incomplete line mid-write; rewind so we read it cleanly next poll
                        let _ = reader.seek(SeekFrom::Start(*pos));
                        break;
                    }
                    *pos += n as u64;
                    let line = String::from_utf8_lossy(byte_buf);
                    if let Some(reason) = classify_client_log_line(&line)
                        && trigger_reason != Some("level up")
                    {
                        trigger_reason = Some(reason);
                    }
                }
                Err(_) => {
                    *open_reader = None;
                    break;
                }
            }
        }
    }
    trigger_reason
}

/// Watches PoE 2's Client.txt for zone changes and level-ups and invokes `on_trigger`
/// with cooldown + settle delay so GGG's character API has flushed the latest gear/passives.
#[allow(dead_code)]
pub fn spawn_client_log_watcher<F>(
    log_path: PathBuf,
    cooldown_secs: u64,
    settle_ms: u64,
    mut on_trigger: F,
) where
    F: FnMut(&str) + Send + 'static,
{
    let stack_bytes = if cfg!(debug_assertions) {
        512 * 1024
    } else {
        256 * 1024
    };
    let _ = thread::Builder::new()
        .name("client-log-sync".to_string())
        .stack_size(stack_bytes)
        .spawn(move || {
            let mut last_sync: Option<Instant> = None;
            let mut pending_reason: Option<&'static str> = None;
            let mut pos: u64 = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
            let mut open_reader: Option<(u64, BufReader<File>)> = None;
            let mut byte_buf: Vec<u8> = Vec::with_capacity(1024);

            loop {
                thread::sleep(Duration::from_millis(1500));
                if let Some(reason) =
                    drain_client_log_lines(&log_path, &mut pos, &mut open_reader, &mut byte_buf)
                    && pending_reason != Some("level up")
                {
                    pending_reason = Some(reason);
                }

                if let Some(reason) = pending_reason {
                    let cooldown_ok =
                        last_sync.is_none_or(|t| t.elapsed() >= Duration::from_secs(cooldown_secs));
                    if cooldown_ok {
                        pending_reason = None;
                        // Wait briefly for GGG backend to commit the character snapshot
                        thread::sleep(Duration::from_millis(settle_ms));
                        // Drain any follow-up zone-load lines emitted during settle_ms so a single
                        // zone transition does not re-trigger another sync immediately after cooldown.
                        let effective_reason = match drain_client_log_lines(
                            &log_path,
                            &mut pos,
                            &mut open_reader,
                            &mut byte_buf,
                        ) {
                            Some("level up") => "level up",
                            _ => reason,
                        };
                        on_trigger(effective_reason);
                        last_sync = Some(Instant::now());
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_standard_vector() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn url_encodes_oauth_special_chars() {
        assert_eq!(url_encode_segment("a+b/c=d&e f"), "a%2Bb%2Fc%3Dd%26e%20f");
    }

    #[test]
    fn set_or_insert_attr_replaces_and_inserts_with_escaping() {
        let xml = r#"<Misc lastToken="old" foo="bar"/>"#;
        let xml = set_or_insert_attr(xml, "lastToken", "a&b\"c<d>e", "lastToken");
        assert!(xml.contains(r#"lastToken="a&amp;b&quot;c&lt;d&gt;e""#));
        assert_eq!(
            extract_attr(&xml, "lastToken").as_deref(),
            Some("a&b\"c<d>e")
        );
        assert_eq!(
            extract_attr(r#"<Misc k="x&amp;quot;&apos;y"/>"#, "k").as_deref(),
            Some("x&quot;'y")
        );
        let xml = set_or_insert_attr(&xml, "lastRefreshToken", "ref123", "lastToken");
        assert!(xml.contains(r#"lastRefreshToken="ref123""#));
        let xml = set_or_insert_attr(&xml, "tokenExpiry", "99999", "lastToken");
        assert!(xml.contains(r#"tokenExpiry="99999""#));
    }

    #[test]
    fn client_log_classifier_handles_lossy_utf8_and_blocks_chat_spoofing() {
        let raw = b"2026/01/01 12:00:00 100 a [INFO Client 1] : You have entered Clearfell \xff\xfe Encampment.\n";
        let line = String::from_utf8_lossy(raw);
        assert_eq!(classify_client_log_line(&line), Some("zone change"));
        assert_eq!(
            classify_client_log_line(
                "2026/01/01 12:00:00 100 a [INFO Client 1] [SCENE] Set Source [Login]"
            ),
            None
        );
        assert_eq!(
            classify_client_log_line(
                "2026/01/01 12:00:00 100 a [INFO Client 1] [SCENE] Set Source [Act2_Town]"
            ),
            Some("zone change")
        );
        assert_eq!(
            classify_client_log_line(
                "2026/01/01 12:00:00 100 a [INFO Client 1] Connecting to instance server at 1.2.3.4:6112"
            ),
            Some("zone change")
        );
        assert_eq!(
            classify_client_log_line(
                "2026/01/01 12:00:00 100 a [INFO Client 1] : Hero (Titan) is now level 42"
            ),
            Some("level up")
        );
        // Chat lines MUST NEVER trigger GGG OAuth syncs!
        for spoof in [
            "2026/01/01 12:00:00 100 a [INFO Client 1] #Global: You have entered Clearfell Encampment.",
            "2026/01/01 12:00:00 100 a [INFO Client 1] @From Troll: Hero is now level 99",
            "2026/01/01 12:00:00 100 a [INFO Client 1] &Guildie: [SCENE] Set Source [Act2_Town]",
            "2026/01/01 12:00:00 100 a [INFO Client 1] $Trade: Connecting to instance server",
            "2026/01/01 12:00:00 100 a [INFO Client 1] : SomeTroll: Bob is now level 100",
            "2026/01/01 12:00:00 100 a [INFO Client 1] You have entered Clearfell Encampment.",
        ] {
            assert_eq!(
                classify_client_log_line(spoof),
                None,
                "spoof must be ignored: {spoof}"
            );
        }
    }

    #[test]
    fn xml_attr_parser_skips_comments_and_quotes_and_supports_single_quotes_and_refresh_only() {
        let xml = r#"<!-- <Misc lastToken="commented"/> -->
<PathOfBuilding>
  <Note text="lastToken=&quot;quoted&quot;" mylastToken="wrong"/>
  <Misc lastToken='' lastRefreshToken='ref&apos;tok' tokenExpiry='1740000000.5'/>
</PathOfBuilding>"#;
        assert_eq!(extract_attr(xml, "lastToken").as_deref(), Some(""));
        assert_eq!(
            extract_attr(xml, "lastRefreshToken").as_deref(),
            Some("ref'tok")
        );
        assert_eq!(
            extract_attr(xml, "tokenExpiry").as_deref(),
            Some("1740000000.5")
        );

        let updated = set_or_insert_attr(xml, "lastToken", "a'b", "lastRefreshToken");
        assert_eq!(extract_attr(&updated, "lastToken").as_deref(), Some("a'b"));
        assert!(updated.contains("lastToken='a&apos;b'"));

        let tmp =
            std::env::temp_dir().join(format!("poe2_sync_tok_test_{}.xml", std::process::id()));
        fs::write(&tmp, xml).unwrap();
        let tok = read_pob_tokens(&tmp).expect("refresh-only Settings.xml should load");
        let _ = fs::remove_file(&tmp);
        assert_eq!(tok.access_token, "");
        assert_eq!(tok.refresh_token, "ref'tok");
        assert_eq!(tok.expiry, 1_740_000_000);
    }

    #[test]
    fn character_resolution_never_guesses_without_exact_hash_match() {
        let chars = vec![
            serde_json::json!({ "name": "HighLevelMain", "league": "Standard", "level": 95 }),
            serde_json::json!({ "name": "LeagueAlt", "league": "Dawn", "level": 80 }),
        ];

        // Exact hash matches cleanly
        let expected = sha1_hex(b"LeagueAlt");
        assert_eq!(
            match_character_by_hash(&chars, &expected, "Dawn").unwrap(),
            "LeagueAlt"
        );

        // Empty hash (theorycraft / guide XML) must error rather than overwriting with highest level
        let err_empty = match_character_by_hash(&chars, "", "Dawn").unwrap_err();
        assert!(err_empty.to_string().contains("character_name"));

        // Unmatched hash must error even when same-league characters exist
        let err_miss =
            match_character_by_hash(&chars, "0000000000000000000000000000000000000000", "Dawn")
                .unwrap_err();
        assert!(err_miss.to_string().contains("character_name"));
    }

    #[test]
    fn sanitize_oauth_error_never_leaks_html_or_tokens() {
        let json_err = r#"{"error":"invalid_grant","error_description":"Refresh token expired","access_token":"SECRET_TOK"}"#;
        let msg = sanitize_oauth_error(400, json_err);
        assert!(msg.contains("invalid_grant"));
        assert!(msg.contains("Refresh token expired"));
        assert!(!msg.contains("SECRET_TOK"));

        let html_err = "<html><body><h1>502 Bad Gateway</h1> secret_cookie=xyz</body></html>";
        let msg2 = sanitize_oauth_error(502, html_err);
        assert!(msg2.contains("HTTP 502"));
        assert!(!msg2.contains("<html>"));
        assert!(!msg2.contains("secret_cookie"));
    }

    #[test]
    fn backup_build_xml_creates_bak_and_skips_missing() {
        let dir = std::env::temp_dir().join(format!("poe2_sync_bak_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let xml_path = dir.join("MyBuild.xml");
        let missing_path = dir.join("Missing.xml");
        let _ = fs::remove_file(&missing_path);

        assert!(backup_build_xml(&missing_path).unwrap().is_none());

        fs::write(
            &xml_path,
            "<PathOfBuilding2><Build level=\"50\"/></PathOfBuilding2>",
        )
        .unwrap();
        let bak = backup_build_xml(&xml_path).unwrap().unwrap();
        assert_eq!(bak, dir.join("MyBuild.xml.bak"));
        assert_eq!(
            fs::read_to_string(&bak).unwrap(),
            "<PathOfBuilding2><Build level=\"50\"/></PathOfBuilding2>"
        );

        let _ = fs::remove_file(&xml_path);
        let _ = fs::remove_file(&bak);
        let _ = fs::remove_dir(&dir);
    }
}
