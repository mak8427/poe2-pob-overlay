use crate::guide::http_get;
use anyhow::{Context, Result, anyhow};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SYNC_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

const GGG_UA: &str = "OAuth pob/0.27.0 (contact: pob@pathofbuilding.community)";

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

    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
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
    }
    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

fn xml_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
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

fn extract_attr(xml: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let (_, rest) = xml.split_once(&needle)?;
    let (val, _) = rest.split_once('"')?;
    Some(xml_unescape_attr(val))
}

fn set_or_insert_attr(xml: &str, attr: &str, new_val: &str, anchor_attr: &str) -> String {
    let escaped = xml_escape_attr(new_val);
    let needle = format!("{attr}=\"");
    if let Some((before, rest)) = xml.split_once(&needle)
        && let Some((_, after)) = rest.split_once('"')
    {
        return format!("{before}{needle}{escaped}\"{after}");
    }
    // Insert right after anchor attribute (e.g. lastToken="...") if missing
    let anchor = format!("{anchor_attr}=\"");
    if let Some((before, rest)) = xml.split_once(&anchor)
        && let Some((aval, after)) = rest.split_once('"')
    {
        return format!("{before}{anchor}{aval}\" {attr}=\"{escaped}\"{after}");
    }
    xml.to_string()
}

fn curl_escape_cfg(s: &str) -> String {
    s.replace(['\r', '\n', '\0'], "")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn atomic_write(path: &Path, content: &str) -> Result<()> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Settings.xml"),
        std::process::id(),
        seq
    );
    let tmp_path = path.with_file_name(tmp_name);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)?;
    if let Err(e) = f.write_all(content.as_bytes()).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    Ok(())
}

pub fn read_pob_tokens(settings_xml: &Path) -> Result<PobOAuthTokens> {
    let raw = fs::read_to_string(settings_xml)
        .with_context(|| format!("Cannot read PoB 2 Settings.xml at {:?}", settings_xml))?;
    let access_token = extract_attr(&raw, "lastToken")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "PoB 2 is not authorized with Path of Exile yet (authorize in PoB 2 Import tab first)"
            )
        })?;
    let refresh_token = extract_attr(&raw, "lastRefreshToken").unwrap_or_default();
    let expiry = extract_attr(&raw, "tokenExpiry")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    Ok(PobOAuthTokens {
        access_token,
        refresh_token,
        expiry,
    })
}

fn refresh_pob_tokens(settings_xml: &Path, refresh_token: &str) -> Result<PobOAuthTokens> {
    if refresh_token.is_empty() {
        return Err(anyhow!(
            "Missing OAuth refresh token; re-authorize in PoB 2"
        ));
    }
    let form = format!(
        "client_id=pob&grant_type=refresh_token&refresh_token={}",
        url_encode_segment(refresh_token)
    );
    let cfg_stdin = format!(
        "user-agent = \"{}\"\nrequest = \"POST\"\ndata = \"{}\"\nurl = \"https://www.pathofexile.com/oauth/token\"\n",
        curl_escape_cfg(GGG_UA),
        curl_escape_cfg(&form),
    );

    let mut child = Command::new("curl")
        .args(["-sS", "--max-time", "12", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn curl for PoE OAuth token refresh")?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(cfg_stdin.as_bytes());
    }
    let out = child
        .wait_with_output()
        .context("failed to refresh PoE OAuth token")?;
    if !out.status.success() {
        return Err(anyhow!(
            "OAuth token refresh curl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    let body = String::from_utf8_lossy(&out.stdout);
    let val: Value = serde_json::from_str(&body)
        .with_context(|| format!("OAuth token refresh returned invalid JSON: {body}"))?;
    let access = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("OAuth refresh failed: {body}"))?
        .to_string();
    let new_refresh = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or(refresh_token)
        .to_string();
    let expires_in = val
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(28800);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let expiry = now + expires_in;

    // Atomically persist refreshed tokens back into PoB 2 Settings.xml so PoB 2 stays signed in
    if let Ok(mut xml) = fs::read_to_string(settings_xml) {
        xml = set_or_insert_attr(&xml, "lastToken", &access, "lastToken");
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

fn ensure_valid_token(settings_xml: &Path) -> Result<PobOAuthTokens> {
    let tok = read_pob_tokens(settings_xml)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if tok.expiry > 0 && tok.expiry <= now + 60 {
        refresh_pob_tokens(settings_xml, &tok.refresh_token)
    } else {
        Ok(tok)
    }
}

fn url_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn resolve_character_name_with_token(
    settings_xml: &Path,
    tok: &mut PobOAuthTokens,
    expected_hash: &str,
    expected_league: &str,
) -> Result<String> {
    let auth = format!("Bearer {}", tok.access_token);
    let (mut code, mut body) = http_get(
        "https://api.pathofexile.com/character/poe2",
        &[
            ("Authorization", &auth),
            ("User-Agent", GGG_UA),
            ("Accept", "application/json"),
        ],
    )?;
    if code == 401 {
        *tok = refresh_pob_tokens(settings_xml, &tok.refresh_token)?;
        let auth2 = format!("Bearer {}", tok.access_token);
        let res = http_get(
            "https://api.pathofexile.com/character/poe2",
            &[
                ("Authorization", &auth2),
                ("User-Agent", GGG_UA),
                ("Accept", "application/json"),
            ],
        )?;
        code = res.0;
        body = res.1;
    }
    if code != 200 {
        return Err(anyhow!("GGG character list API returned HTTP {code}"));
    }
    let val: Value = serde_json::from_str(&body)?;
    let chars = val
        .get("characters")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("No characters in GGG API response"))?;

    // 1. Exact SHA-1 hash match against PoB build's lastCharacterHash
    if !expected_hash.is_empty() {
        for c in chars {
            if let Some(name) = c.get("name").and_then(|v| v.as_str())
                && sha1_hex(name.as_bytes()).eq_ignore_ascii_case(expected_hash)
            {
                return Ok(name.to_string());
            }
        }
    }
    // 2. Highest-level character in the same league
    if !expected_league.is_empty()
        && let Some(best) = chars
            .iter()
            .filter(|c| {
                c.get("league")
                    .and_then(|v| v.as_str())
                    .map(|l| l.eq_ignore_ascii_case(expected_league))
                    .unwrap_or(false)
            })
            .max_by_key(|c| c.get("level").and_then(|v| v.as_i64()).unwrap_or(0))
        && let Some(name) = best.get("name").and_then(|v| v.as_str())
    {
        return Ok(name.to_string());
    }
    // 3. Fallback: highest-level character overall
    chars
        .iter()
        .max_by_key(|c| c.get("level").and_then(|v| v.as_i64()).unwrap_or(0))
        .and_then(|c| c.get("name").and_then(|v| v.as_str()))
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("No PoE 2 characters found on account"))
}

fn fetch_character_json_with_token(
    settings_xml: &Path,
    tok: &mut PobOAuthTokens,
    char_name: &str,
) -> Result<String> {
    let url = format!(
        "https://api.pathofexile.com/character/poe2/{}",
        url_encode_segment(char_name)
    );
    let auth = format!("Bearer {}", tok.access_token);
    let (mut code, mut body) = http_get(
        &url,
        &[
            ("Authorization", &auth),
            ("User-Agent", GGG_UA),
            ("Accept", "application/json"),
        ],
    )?;
    if code == 401 {
        *tok = refresh_pob_tokens(settings_xml, &tok.refresh_token)?;
        let auth2 = format!("Bearer {}", tok.access_token);
        let res = http_get(
            &url,
            &[
                ("Authorization", &auth2),
                ("User-Agent", GGG_UA),
                ("Accept", "application/json"),
            ],
        )?;
        code = res.0;
        body = res.1;
    }
    if code == 429 {
        return Err(anyhow!("GGG API rate-limited (HTTP 429); retrying later"));
    }
    if code != 200 {
        return Err(anyhow!(
            "GGG character API returned HTTP {code} for {char_name}"
        ));
    }
    Ok(body)
}

/// Runs all GGG OAuth + HTTP character fetches without holding any `PobEngine` mutex.
/// Reads `Settings.xml` at most once and reuses any refreshed token across both API calls.
pub fn fetch_character_for_sync(req: &SyncRequest) -> Result<FetchedCharacter> {
    let _sync_guard = SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut tok = ensure_valid_token(&req.settings_xml)?;
    let char_name = match req.char_name_hint.as_deref().filter(|s| !s.trim().is_empty()) {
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
    if line.contains("You have entered ")
        || line.contains("Connecting to instance server")
        || (line.contains("[SCENE] Set Source [")
            && !line.contains("[(null)]")
            && !line.contains("[Login]"))
    {
        Some("zone change")
    } else if line.contains(" is now level ") {
        Some("level up")
    } else {
        None
    }
}

/// Watches PoE 2's Client.txt for zone changes and level-ups and invokes `on_trigger`
/// with cooldown + settle delay so GGG's character API has flushed the latest gear/passives.
pub fn spawn_client_log_watcher<F>(
    log_path: PathBuf,
    cooldown_secs: u64,
    settle_ms: u64,
    mut on_trigger: F,
) where
    F: FnMut(&str) + Send + 'static,
{
    thread::spawn(move || {
        let mut last_sync: Option<Instant> = None;
        let mut pending_reason: Option<&'static str> = None;
        let mut pos: u64 = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
        let mut open_reader: Option<(u64, BufReader<File>)> = None;
        let mut byte_buf: Vec<u8> = Vec::with_capacity(1024);

        loop {
            thread::sleep(Duration::from_millis(800));
            let Ok(meta) = fs::metadata(&log_path) else {
                open_reader = None;
                continue;
            };
            let len = meta.len();
            let ino = meta.ino();

            // Reopen on first poll, inode replacement (log rotation), or truncation
            let needs_reopen = match &open_reader {
                None => true,
                Some((open_ino, _)) => *open_ino != ino || len < pos,
            };
            if needs_reopen {
                if open_reader.as_ref().is_some_and(|(open_ino, _)| *open_ino != ino) || len < pos {
                    pos = 0;
                }
                match File::open(&log_path) {
                    Ok(mut f) => {
                        if f.seek(SeekFrom::Start(pos)).is_ok() {
                            open_reader = Some((ino, BufReader::new(f)));
                        } else {
                            open_reader = None;
                            continue;
                        }
                    }
                    Err(_) => {
                        open_reader = None;
                        continue;
                    }
                }
            }

            let mut trigger_reason: Option<&'static str> = None;
            if let Some((_, reader)) = open_reader.as_mut()
                && len > pos
            {
                loop {
                    byte_buf.clear();
                    match reader.read_until(b'\n', &mut byte_buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if !byte_buf.ends_with(b"\n") {
                                // Incomplete line mid-write; rewind so we read it cleanly next poll
                                let _ = reader.seek(SeekFrom::Start(pos));
                                break;
                            }
                            pos += n as u64;
                            let line = String::from_utf8_lossy(&byte_buf);
                            if let Some(reason) = classify_client_log_line(&line) {
                                trigger_reason = Some(reason);
                            }
                        }
                        Err(_) => {
                            open_reader = None;
                            break;
                        }
                    }
                }
            }

            if let Some(reason) = trigger_reason {
                pending_reason = Some(reason);
            }

            if let Some(reason) = pending_reason {
                let cooldown_ok =
                    last_sync.is_none_or(|t| t.elapsed() >= Duration::from_secs(cooldown_secs));
                if cooldown_ok {
                    pending_reason = None;
                    // Wait briefly for GGG backend to commit the character snapshot
                    thread::sleep(Duration::from_millis(settle_ms));
                    last_sync = Some(Instant::now());
                    on_trigger(reason);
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
        assert_eq!(
            sha1_hex(b"abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[test]
    fn url_encodes_oauth_special_chars() {
        assert_eq!(
            url_encode_segment("a+b/c=d&e f"),
            "a%2Bb%2Fc%3Dd%26e%20f"
        );
    }

    #[test]
    fn set_or_insert_attr_replaces_and_inserts_with_escaping() {
        let xml = r#"<Misc lastToken="old" foo="bar"/>"#;
        let xml = set_or_insert_attr(xml, "lastToken", "a&b\"c<d>e", "lastToken");
        assert!(xml.contains(r#"lastToken="a&amp;b&quot;c&lt;d&gt;e""#));
        assert_eq!(extract_attr(&xml, "lastToken").as_deref(), Some("a&b\"c<d>e"));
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
    fn client_log_classifier_handles_lossy_utf8() {
        let raw = b"2026/01/01 [INFO] \xff\xfe : You have entered Clearfell Encampment.\n";
        let line = String::from_utf8_lossy(raw);
        assert_eq!(classify_client_log_line(&line), Some("zone change"));
        assert_eq!(
            classify_client_log_line("2026/01/01 [SCENE] Set Source [Login]"),
            None
        );
        assert_eq!(
            classify_client_log_line("2026/01/01 [SCENE] Set Source [Act2_Town]"),
            Some("zone change")
        );
        assert_eq!(
            classify_client_log_line("2026/01/01 Hero is now level 42"),
            Some("level up")
        );
    }
}
