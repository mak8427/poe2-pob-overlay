use crate::config::cache_dir;
use crate::types::{
    GuideItemMatch, GuidePassiveNode, GuideProgress, GuideSkillCheck, GuideSkillGroupCheck,
    ItemMeta,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

/// Structured error type for allowlisted HTTPS guide fetches, GGG OAuth/character sync,
/// and local guide file parsing.
#[derive(Debug)]
pub enum HttpClientError {
    BlockedUrl { reason: String },
    TooManyRedirects { max: usize },
    Spawn(std::io::Error),
    CurlFailed { status: Option<i32>, stderr: String },
    MalformedResponse(&'static str),
    HttpStatus {
        #[allow(dead_code)]
        status: u16,
        detail: String,
    },
    Io(std::io::Error),
    Json(serde_json::Error),
    Parse(String),
}

impl fmt::Display for HttpClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BlockedUrl { reason } => f.write_str(reason),
            Self::TooManyRedirects { max } => write!(f, "too many redirects (>{max})"),
            Self::Spawn(source) => write!(f, "failed to run curl: {source}"),
            Self::CurlFailed {
                status: Some(code),
                stderr,
            } => write!(f, "curl failed (exit {code}): {stderr}"),
            Self::CurlFailed {
                status: None,
                stderr,
            } => write!(f, "curl failed: {stderr}"),
            Self::MalformedResponse(detail) => f.write_str(detail),
            Self::HttpStatus { detail, .. } => f.write_str(detail),
            Self::Io(source) => fmt::Display::fmt(source, f),
            Self::Json(source) => fmt::Display::fmt(source, f),
            Self::Parse(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for HttpClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(source) | Self::Io(source) => Some(source),
            Self::Json(source) => Some(source),
            Self::BlockedUrl { .. }
            | Self::TooManyRedirects { .. }
            | Self::CurlFailed { .. }
            | Self::MalformedResponse(_)
            | Self::HttpStatus { .. }
            | Self::Parse(_) => None,
        }
    }
}

impl From<std::io::Error> for HttpClientError {
    fn from(source: std::io::Error) -> Self {
        Self::Io(source)
    }
}

impl From<serde_json::Error> for HttpClientError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let nb = needle_lower.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0];
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

#[inline]
fn with_lowercase<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() {
        if s.bytes().all(|b| !b.is_ascii_uppercase()) {
            return f(s);
        }
        if s.len() <= 128 {
            let mut buf = [0u8; 128];
            for (dst, &src) in buf.iter_mut().zip(s.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            let lower = std::str::from_utf8(&buf[..s.len()]).unwrap_or(s);
            return f(lower);
        }
    }
    let owned = s.to_lowercase();
    f(&owned)
}

#[inline]
fn lowercase_into(s: &str, buf: &mut String) {
    buf.clear();
    if s.is_ascii() {
        buf.reserve(s.len());
        for &b in s.as_bytes() {
            buf.push(b.to_ascii_lowercase() as char);
        }
    } else {
        for ch in s.chars() {
            for lc in ch.to_lowercase() {
                buf.push(lc);
            }
        }
    }
}

const GUIDE_CACHE_TTL_SECS: u64 = 24 * 3600;
const MAX_LOCAL_GUIDE_BYTES: u64 = 20 * 1024 * 1024;
const OVERLAY_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2)"
);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedGuideSkillGroup {
    pub active_id: String,
    pub support_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedGuideStage {
    pub name: String,
    pub min_level: i64,
    pub max_level: i64,
    pub passive_order: Vec<i64>,
    pub skill_groups: Vec<ParsedGuideSkillGroup>,
    /// Normalized slot name ("Helmet", "Body Armour", "Weapon 1", "Weapon 2", "Ring", "Amulet", "Belt", "Gloves", "Boots")
    /// -> prioritized list of human-readable affix goals
    pub slot_affixes: HashMap<String, Vec<String>>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedGuide {
    pub title: String,
    pub provider: String,
    pub source_url: String,
    pub stages: Vec<ParsedGuideStage>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedNodeMeta {
    pub id: i64,
    pub name: String,
    pub node_type: String,
    pub stats: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedGemMeta {
    pub name: String,
    #[allow(dead_code)]
    pub is_support: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BuildSnapshotLite {
    #[allow(dead_code)]
    pub level: i64,
    pub allocated_node_ids: HashSet<i64>,
    pub equipped_gem_names_lower: HashSet<String>,
    pub equipped_gem_ids_lower: HashSet<String>,
}

fn curl_escape_cfg(s: &str) -> String {
    s.replace(['\r', '\n', '\0'], "")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

const MAX_GUIDE_REDIRECTS: usize = 5;

/// Case-insensitively strips an ASCII prefix without unchecked UTF-8 byte slicing.
fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn parse_curl_dump(stdout: &str) -> Result<(u16, Option<String>, String), HttpClientError> {
    let (raw, code_str) = stdout
        .rsplit_once('\n')
        .ok_or(HttpClientError::MalformedResponse("unexpected curl output"))?;
    let fallback_code: u16 = code_str.trim().parse().unwrap_or(0);

    let mut rest = raw;
    let mut last_headers: Option<&str> = None;
    let mut header_status: Option<u16> = None;

    while rest.starts_with("HTTP/") {
        let sep = match (rest.find("\r\n\r\n"), rest.find("\n\n")) {
            (Some(a), Some(b)) => {
                if a <= b {
                    Some((a, 4))
                } else {
                    Some((b, 2))
                }
            }
            (Some(a), None) => Some((a, 4)),
            (None, Some(b)) => Some((b, 2)),
            (None, None) => None,
        };
        let Some((pos, sep_len)) = sep else {
            break;
        };
        let block = &rest[..pos];
        let next_rest = &rest[pos + sep_len..];
        let status_line = block.lines().next().unwrap_or("");
        let blk_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok());
        last_headers = Some(block);
        header_status = blk_code;
        rest = next_rest;

        let is_1xx = blk_code.is_some_and(|c| (100..200).contains(&c));
        let is_connect_tunnel = blk_code == Some(200)
            && status_line
                .to_ascii_lowercase()
                .contains("connection established");
        if !(is_1xx || (is_connect_tunnel && rest.starts_with("HTTP/"))) {
            break;
        }
    }

    let code = if fallback_code != 0 {
        fallback_code
    } else {
        header_status.unwrap_or(0)
    };
    let location = last_headers.and_then(|hdrs| {
        hdrs.lines().skip(1).find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("location") {
                let val = v.trim();
                (!val.is_empty()).then(|| val.to_string())
            } else {
                None
            }
        })
    });
    Ok((code, location, rest.to_string()))
}

fn resolve_and_validate_redirect(
    current_url: &str,
    location: &str,
) -> Result<String, HttpClientError> {
    let loc = location.trim();
    if loc.is_empty()
        || loc
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(HttpClientError::BlockedUrl {
            reason: "invalid redirect Location header".to_string(),
        });
    }
    let Some(cur_after) = strip_ascii_prefix_ci(current_url, "https://") else {
        return Err(HttpClientError::BlockedUrl {
            reason: "invalid redirect base URL".to_string(),
        });
    };
    let cur_auth_end = cur_after.find(['/', '?', '#']).unwrap_or(cur_after.len());
    let cur_authority = &cur_after[..cur_auth_end];
    let origin = format!("https://{cur_authority}");

    let resolved_raw = if strip_ascii_prefix_ci(loc, "https://").is_some() {
        loc.to_string()
    } else if strip_ascii_prefix_ci(loc, "http://").is_some() {
        return Err(HttpClientError::BlockedUrl {
            reason: format!("blocked non-HTTPS redirect target: {loc}"),
        });
    } else if loc.starts_with("//") {
        format!("https:{loc}")
    } else if loc
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|prefix| prefix.contains(':'))
    {
        return Err(HttpClientError::BlockedUrl {
            reason: format!("blocked unsupported redirect scheme: {loc}"),
        });
    } else if loc.starts_with('/') {
        format!("{origin}{loc}")
    } else if loc.starts_with('?') {
        let base_no_q = current_url.split(['?', '#']).next().unwrap_or(current_url);
        format!("{base_no_q}{loc}")
    } else {
        let cur_path = cur_after[cur_auth_end..]
            .split(['?', '#'])
            .next()
            .unwrap_or("");
        let dir = match cur_path.rfind('/') {
            Some(idx) => &cur_path[..=idx],
            None => "/",
        };
        format!("{origin}{dir}{loc}")
    };

    let resolved = resolved_raw
        .split('#')
        .next()
        .unwrap_or(&resolved_raw)
        .to_string();
    if strip_ascii_prefix_ci(&resolved, "https://").is_none() {
        return Err(HttpClientError::BlockedUrl {
            reason: format!("blocked non-HTTPS redirect target: {resolved}"),
        });
    }
    parse_allowed_url(&resolved).ok_or_else(|| HttpClientError::BlockedUrl {
        reason: format!("blocked redirect to disallowed host or path: {resolved}"),
    })?;
    Ok(resolved)
}

fn curl_single_hop(
    url: &str,
    headers: &[(&str, &str)],
) -> Result<(u16, Option<String>, String), HttpClientError> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-g",
        "--max-redirs",
        "0",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        "12",
        "--max-filesize",
        "20971520",
        "-D",
        "-",
        "-A",
        OVERLAY_UA,
        "-w",
        "\n%{http_code}",
    ]);

    let use_stdin_cfg = !headers.is_empty();
    if use_stdin_cfg {
        cmd.args(["-K", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    cmd.arg("--").arg(url);

    let out = if use_stdin_cfg {
        let mut child = cmd.spawn().map_err(HttpClientError::Spawn)?;
        let write_res = if let Some(mut stdin) = child.stdin.take() {
            let mut cfg = String::new();
            for (k, v) in headers {
                cfg.push_str(&format!(
                    "header = \"{}: {}\"\n",
                    curl_escape_cfg(k),
                    curl_escape_cfg(v)
                ));
            }
            stdin.write_all(cfg.as_bytes())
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
        child.wait_with_output().map_err(HttpClientError::Io)?
    } else {
        cmd.output().map_err(HttpClientError::Spawn)?
    };

    if !out.status.success() {
        return Err(HttpClientError::CurlFailed {
            status: out.status.code(),
            stderr: format!(
                "{url}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_curl_dump(&text)
}

fn http_get_with<F>(
    url: &str,
    headers: &[(&str, &str)],
    mut fetch_hop: F,
) -> Result<(u16, String), HttpClientError>
where
    F: FnMut(&str, &[(&str, &str)]) -> Result<(u16, Option<String>, String), HttpClientError>,
{
    if strip_ascii_prefix_ci(url, "https://").is_none() {
        return Err(HttpClientError::BlockedUrl {
            reason: format!("refusing non-HTTPS guide request: {url}"),
        });
    }
    let initial = parse_allowed_url(url).ok_or_else(|| HttpClientError::BlockedUrl {
        reason: format!("refusing guide request to disallowed URL: {url}"),
    })?;
    let orig_host = initial.host;
    let mut current_url = url.to_string();

    for hop in 0..=MAX_GUIDE_REDIRECTS {
        let cur_host = parse_allowed_url(&current_url)
            .map(|p| p.host)
            .unwrap_or_default();
        let hop_headers = if cur_host == orig_host {
            headers
        } else {
            &[]
        };
        let (code, location, body) = fetch_hop(&current_url, hop_headers)?;
        if matches!(code, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = location
        {
            if hop == MAX_GUIDE_REDIRECTS {
                return Err(HttpClientError::TooManyRedirects {
                    max: MAX_GUIDE_REDIRECTS,
                });
            }
            current_url = resolve_and_validate_redirect(&current_url, &loc)?;
            continue;
        }
        return Ok((code, body));
    }
    Err(HttpClientError::TooManyRedirects {
        max: MAX_GUIDE_REDIRECTS,
    })
}

pub fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<(u16, String), HttpClientError> {
    http_get_with(url, headers, curl_single_hop)
}

fn cache_key(source: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in source.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}.json")
}

fn guide_has_content(guide: &ParsedGuide) -> bool {
    guide.stages.iter().any(|s| {
        !s.passive_order.is_empty() || !s.skill_groups.is_empty() || !s.slot_affixes.is_empty()
    })
}

fn atomic_write_file(path: &Path, content: &str) -> Result<(), HttpClientError> {
    crate::platform::atomic_write_file(path, content.as_bytes())?;
    Ok(())
}

fn expand_tilde(src: &str) -> PathBuf {
    if let Some(rest) = src.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Path::new(&home).join(rest);
    }
    PathBuf::from(src)
}

fn read_local_guide_file(local_path: &Path) -> Result<Option<String>, HttpClientError> {
    let meta = match fs::metadata(local_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(HttpClientError::Io(e)),
    };
    if !meta.is_file() {
        return Err(HttpClientError::Parse(format!(
            "Guide path is not a regular file: {}",
            local_path.display()
        )));
    }
    if meta.len() > MAX_LOCAL_GUIDE_BYTES {
        return Err(HttpClientError::Parse(format!(
            "Guide file exceeds 20 MiB limit ({} bytes): {}",
            meta.len(),
            local_path.display()
        )));
    }
    let f = File::open(local_path)?;
    if !f.metadata()?.is_file() {
        return Err(HttpClientError::Parse(format!(
            "Guide path is not a regular file: {}",
            local_path.display()
        )));
    }
    let mut raw = String::new();
    f.take(MAX_LOCAL_GUIDE_BYTES + 1)
        .read_to_string(&mut raw)?;
    if raw.len() as u64 > MAX_LOCAL_GUIDE_BYTES {
        return Err(HttpClientError::Parse(format!(
            "Guide file exceeds 20 MiB limit: {}",
            local_path.display()
        )));
    }
    Ok(Some(raw))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedAllowedUrl {
    host: String,
    path: String,
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Strictly validates a guide URL against the exact host allowlist.
/// Rejects whitespace/control chars, userinfo (`@`), ports/IPv6 (`:`), IP literals,
/// non-HTTP(S) schemes, and path traversal (`..` / `%` / `\`).
fn parse_allowed_url(url: &str) -> Option<ParsedAllowedUrl> {
    if url.is_empty()
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }

    let rest = strip_ascii_prefix_ci(url, "https://")
        .or_else(|| strip_ascii_prefix_ci(url, "http://"))?;

    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || authority.contains('[')
        || authority.contains(']')
        || authority.parse::<IpAddr>().is_ok()
    {
        return None;
    }

    let host_low = authority.to_ascii_lowercase();
    let host = host_low
        .strip_prefix("www.")
        .unwrap_or(&host_low)
        .to_string();
    let allowed = matches!(
        host.as_str(),
        "maxroll.gg"
            | "planners.maxroll.gg"
            | "pobb.in"
            | "poe.ninja"
            | "poe2.ninja"
            | "poe2db.tw"
            | "pob.codes"
            | "api.pob.codes"
            | "pastebin.com"
            | "mobalytics.gg"
    );
    if !allowed {
        return None;
    }

    let tail = &rest[auth_end..];
    let path_raw = tail.split(['?', '#']).next().unwrap_or("");
    let path = path_raw.trim_end_matches('/');
    if !path.is_empty() {
        if !path.starts_with('/') {
            return None;
        }
        let is_ninja = matches!(host.as_str(), "poe.ninja" | "poe2.ninja");
        for seg in path.split('/').skip(1) {
            if seg.is_empty() || seg == "." || seg == ".." {
                return None;
            }
            if !is_safe_path_segment(seg, is_ninja) {
                return None;
            }
        }
    }

    Some(ParsedAllowedUrl {
        host,
        path: path.to_string(),
    })
}

fn is_safe_path_segment(seg: &str, allow_safe_percent_encoding: bool) -> bool {
    let bytes = seg.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            i += 1;
        } else if allow_safe_percent_encoding
            && b == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hex = &seg[i + 1..i + 3];
            let decoded = u8::from_str_radix(hex, 16).unwrap_or(0);
            // Reject encoded path traversal / separators / control chars (`.`, `/`, `\`, <= 0x1F, 0x7F)
            if decoded <= 0x1F || decoded == 0x7F || matches!(decoded, b'.' | b'/' | b'\\') {
                return false;
            }
            i += 3;
        } else {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone)]
pub enum FetchedGuide {
    Parsed(ParsedGuide),
    PobCode { source_url: String, code: String },
}

fn read_cached_guide_in(base_cache_dir: &Path, src: &str) -> Option<(ParsedGuide, bool)> {
    let cfile = base_cache_dir.join("guides").join(cache_key(src));
    if !cfile.exists() {
        return None;
    }
    let fresh = fs::metadata(&cfile)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mt| SystemTime::now().duration_since(mt).ok())
        .is_some_and(|age| age < Duration::from_secs(GUIDE_CACHE_TTL_SECS));
    let raw = fs::read_to_string(&cfile).ok()?;
    let parsed = serde_json::from_str::<ParsedGuide>(&raw).ok()?;
    if guide_has_content(&parsed) {
        Some((parsed, fresh))
    } else {
        None
    }
}

fn cache_parsed_guide_in(base_cache_dir: &Path, source: &str, parsed: &ParsedGuide) {
    let src = source.trim();
    if src.is_empty() || !guide_has_content(parsed) {
        return;
    }
    let cdir = base_cache_dir.join("guides");
    let cfile = cdir.join(cache_key(src));
    let _ = fs::create_dir_all(&cdir);
    if let Ok(s) = serde_json::to_string(parsed) {
        let _ = atomic_write_file(&cfile, &s);
    }
}

pub fn cache_parsed_guide(source: &str, parsed: &ParsedGuide) {
    cache_parsed_guide_in(&cache_dir(), source, parsed);
}

#[allow(dead_code)]
pub fn provider_for_pob_source(source_url: &str) -> &'static str {
    if let Some(u) = parse_allowed_url(source_url.trim()) {
        match u.host.as_str() {
            "pobb.in" => "pobb.in",
            "maxroll.gg" => "Maxroll PoB",
            "poe.ninja" | "poe2.ninja" => "poe.ninja",
            "poe2db.tw" => "poe2db.tw",
            "pob.codes" => "pob.codes",
            "pastebin.com" => "Pastebin",
            _ => "PoB Code",
        }
    } else {
        "PoB Code"
    }
}

fn is_raw_pob_share_code(src: &str) -> bool {
    let trimmed = src.trim();
    if trimmed.contains("://")
        || trimmed.starts_with("~/")
        || trimmed.starts_with('/')
        || trimmed.starts_with('<')
        || trimmed.starts_with('{')
    {
        return false;
    }
    let mut b64_len = 0usize;
    for b in trimmed.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'/' | b'=') {
            b64_len += 1;
        } else if matches!(b, b'\r' | b'\n') {
            continue;
        } else {
            return false;
        }
    }
    b64_len > 60
}

fn parse_pob_site_response(
    src: &str,
    provider: &str,
    code: u16,
    body: &str,
) -> Result<FetchedGuide, HttpClientError> {
    let trimmed = body.trim();
    if code != 200 || trimmed.is_empty() {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("Failed to fetch {provider} build (HTTP {code})"),
        });
    }
    if trimmed.starts_with("<?xml") || trimmed.starts_with("<PathOfBuilding") {
        parse_pob_xml_guide(trimmed, src, provider).map(FetchedGuide::Parsed)
    } else if is_raw_pob_share_code(trimmed) {
        Ok(FetchedGuide::PobCode {
            source_url: src.to_string(),
            code: trimmed.to_string(),
        })
    } else {
        Err(HttpClientError::Parse(format!(
            "{provider} returned non-PoB content (possible HTML/Cloudflare interstitial)"
        )))
    }
}

fn try_load_cached_or_local_guide_in(base_cache_dir: &Path, source: &str) -> Option<FetchedGuide> {
    let src = source.trim();
    if src.is_empty() {
        return None;
    }

    // 1. Local file (.xml / .build) or directory of .build stages
    let local_path = expand_tilde(src);
    if !src.contains("://") && local_path.is_dir() {
        return parse_poe2_build_dir(&local_path, src)
            .ok()
            .map(FetchedGuide::Parsed);
    }
    if !src.contains("://")
        && let Ok(Some(raw)) = read_local_guide_file(&local_path)
    {
        let ext = local_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let parsed = if ext == "build" || raw.trim_start().starts_with('{') {
            parse_poe2_build_file(&raw, src).ok()?
        } else {
            parse_pob_xml_guide(&raw, src, "PoB XML").ok()?
        };
        return Some(FetchedGuide::Parsed(parsed));
    }

    // 2. Fresh disk cache (< 24h TTL)
    if let Some((parsed, true)) = read_cached_guide_in(base_cache_dir, src) {
        return Some(FetchedGuide::Parsed(parsed));
    }

    // 3. Raw PoB share code (needs only <5 ms local LuaJIT decode, zero network I/O)
    if is_raw_pob_share_code(src) {
        return Some(FetchedGuide::PobCode {
            source_url: "pob-code".to_string(),
            code: src.to_string(),
        });
    }

    None
}

/// Checks ONLY local files, fresh disk cache, or raw PoB share codes — NEVER calls `curl`.
/// Returns `None` whenever a remote HTTP download (or stale-cache refresh) is required.
pub fn try_load_cached_or_local_guide(source: &str) -> Option<FetchedGuide> {
    try_load_cached_or_local_guide_in(&cache_dir(), source)
}

fn fetch_guide_unlocked_with<H>(
    base_cache_dir: &Path,
    source: &str,
    force_refresh: bool,
    mut http_fetch: H,
) -> Result<FetchedGuide, HttpClientError>
where
    H: FnMut(&str) -> Result<(u16, String), HttpClientError>,
{
    let src = source.trim();
    if src.is_empty() {
        return Err(HttpClientError::Parse("empty guide source".to_string()));
    }

    // Check local files/directories first (no HTTP caching needed; expands leading ~/, rejects special files & >20 MiB)
    let local_path = expand_tilde(src);
    if !src.contains("://") && local_path.is_dir() {
        return Ok(FetchedGuide::Parsed(parse_poe2_build_dir(&local_path, src)?));
    }
    if !src.contains("://")
        && let Some(raw) = read_local_guide_file(&local_path)?
    {
        let ext = local_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let parsed = if ext == "build" || raw.trim_start().starts_with('{') {
            parse_poe2_build_file(&raw, src)?
        } else {
            parse_pob_xml_guide(&raw, src, "PoB XML")?
        };
        return Ok(FetchedGuide::Parsed(parsed));
    }

    // Check disk cache for remote URLs / cached codes (24h TTL, fallback to stale on offline error)
    let mut stale_fallback: Option<ParsedGuide> = None;
    if !force_refresh
        && let Some((parsed, fresh)) = read_cached_guide_in(base_cache_dir, src)
    {
        if fresh {
            return Ok(FetchedGuide::Parsed(parsed));
        }
        stale_fallback = Some(parsed);
    }

    let fetch_res: Result<FetchedGuide, HttpClientError> =
        if let Some(parsed_url) = parse_allowed_url(src) {
            if parsed_url.host == "maxroll.gg"
                && (parsed_url.path.starts_with("/poe2/planner/")
                    || parsed_url.path.starts_with("/poe2/build-guides/"))
            {
                fetch_maxroll_guide(&parsed_url, src).map(FetchedGuide::Parsed)
            } else if let Some((provider, raw_url)) = resolve_pob_site_raw_url_parsed(&parsed_url) {
                http_fetch(&raw_url)
                    .and_then(|(code, body)| parse_pob_site_response(src, &provider, code, &body))
            } else if let Some(char_ref) = parse_poe_ninja_character_url(&parsed_url) {
                fetch_poe_ninja_character_with(&char_ref, src, &mut http_fetch)
            } else if parsed_url.host == "mobalytics.gg" {
                let safe_url = format!("https://mobalytics.gg{}", parsed_url.path);
                http_fetch(&safe_url).and_then(|(code, body)| {
                    if code == 200 {
                        try_parse_mobalytics_html(&body, src)
                            .map(FetchedGuide::Parsed)
                            .ok_or_else(|| {
                                HttpClientError::Parse(MOBALYTICS_BLOCKED_ERR.to_string())
                            })
                    } else {
                        Err(HttpClientError::HttpStatus {
                            status: code,
                            detail: MOBALYTICS_BLOCKED_ERR.to_string(),
                        })
                    }
                })
            } else {
                Err(HttpClientError::BlockedUrl {
                    reason: format!("Unsupported guide source URL: {src}"),
                })
            }
        } else if is_raw_pob_share_code(src) {
            Ok(FetchedGuide::PobCode {
                source_url: "pob-code".to_string(),
                code: src.to_string(),
            })
        } else if src.starts_with("~/") || src.starts_with('/') {
            Err(HttpClientError::Parse(format!(
                "Guide file not found: {}",
                local_path.display()
            )))
        } else {
            Err(HttpClientError::BlockedUrl {
                reason: format!("Unsupported guide source URL: {src}"),
            })
        };

    let fetched = match fetch_res {
        Ok(f) => f,
        Err(e) => {
            if let Some(stale) = stale_fallback {
                eprintln!("Warning: guide refresh failed ({e}); using cached guide");
                return Ok(FetchedGuide::Parsed(stale));
            }
            return Err(e);
        }
    };

    if let FetchedGuide::Parsed(ref parsed) = fetched {
        cache_parsed_guide_in(base_cache_dir, src, parsed);
    }
    Ok(fetched)
}

/// Performs ALL network HTTP (`curl`) and local file I/O completely unlocked for EVERY guide
/// provider (Maxroll, Mobalytics, pobb.in, poe.ninja, poe2db.tw, pob.codes, pastebin.com,
/// local `.xml`/`.build`, raw PoB share codes).
/// Returns `Parsed(g)` when parsed directly or `PobCode { source_url, code }` when a fast
/// `<5 ms` LuaJIT `decode_pob_code` step is required.
pub fn fetch_guide_unlocked(
    source: &str,
    force_refresh: bool,
) -> Result<FetchedGuide, HttpClientError> {
    fetch_guide_unlocked_with(&cache_dir(), source, force_refresh, |url| http_get(url, &[]))
}

#[allow(dead_code)]
fn load_guide_in<F>(
    base_cache_dir: &Path,
    source: &str,
    force_refresh: bool,
    mut decode_pob: F,
) -> Result<ParsedGuide, HttpClientError>
where
    F: FnMut(&str) -> Result<String, HttpClientError>,
{
    let src = source.trim();
    match fetch_guide_unlocked_with(base_cache_dir, src, force_refresh, |url| http_get(url, &[]))?
    {
        FetchedGuide::Parsed(parsed) => Ok(parsed),
        FetchedGuide::PobCode { source_url, code } => {
            let provider = provider_for_pob_source(&source_url);
            match decode_pob(&code).and_then(|xml| parse_pob_xml_guide(&xml, &source_url, provider))
            {
                Ok(parsed) => {
                    cache_parsed_guide_in(base_cache_dir, src, &parsed);
                    Ok(parsed)
                }
                Err(e) => {
                    if !force_refresh
                        && let Some((stale, _)) = read_cached_guide_in(base_cache_dir, src)
                    {
                        eprintln!("Warning: guide refresh failed ({e}); using cached guide");
                        return Ok(stale);
                    }
                    Err(e)
                }
            }
        }
    }
}

#[allow(dead_code)]
pub fn load_guide<F>(
    source: &str,
    force_refresh: bool,
    decode_pob: F,
) -> Result<ParsedGuide, HttpClientError>
where
    F: FnMut(&str) -> Result<String, HttpClientError>,
{
    load_guide_in(&cache_dir(), source, force_refresh, decode_pob)
}

fn resolve_pob_site_raw_url_parsed(u: &ParsedAllowedUrl) -> Option<(String, String)> {
    match u.host.as_str() {
        "pobb.in" => {
            let rest = u.path.strip_prefix('/')?;
            let rest = rest.strip_prefix("pob/").unwrap_or(rest);
            if let Some(after_u) = rest.strip_prefix("u/") {
                let mut segs = after_u.split('/');
                let user = segs.next()?;
                let id = segs.next()?;
                if user.is_empty() || user.len() > 64 || !is_safe_id(id) {
                    return None;
                }
                return Some((
                    "pobb.in".into(),
                    format!("https://pobb.in/u/{user}/{id}/raw"),
                ));
            }
            let id = rest.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some(("pobb.in".into(), format!("https://pobb.in/pob/{id}")))
        }
        "maxroll.gg" => {
            let rest = u.path.strip_prefix("/poe2/pob/")?;
            let id = rest.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some((
                "Maxroll PoB".into(),
                format!("https://maxroll.gg/poe2/api/pob/{id}"),
            ))
        }
        "poe.ninja" | "poe2.ninja" => {
            let (_, tail) = u.path.split_once("/pob/")?;
            let tail = tail.strip_prefix("raw/").unwrap_or(tail);
            let id = tail.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some((
                "poe.ninja".into(),
                format!("https://poe.ninja/poe2/pob/raw/{id}"),
            ))
        }
        "poe2db.tw" => {
            let rest = if let Some(r) = u.path.strip_prefix("/pob/") {
                r
            } else if let Some((lang_part, r)) = u.path.split_once("/pob/") {
                let lang = lang_part.strip_prefix('/')?;
                if lang.is_empty()
                    || lang.len() > 8
                    || !lang.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
                {
                    return None;
                }
                r
            } else {
                return None;
            };
            let id = rest.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some((
                "poe2db.tw".into(),
                format!("https://poe2db.tw/pob/{id}/raw"),
            ))
        }
        "pob.codes" => {
            let rest = u.path.strip_prefix("/b/")?;
            let id = rest.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some(("pob.codes".into(), format!("https://api.pob.codes/{id}/raw")))
        }
        "pastebin.com" => {
            let rest = u.path.strip_prefix('/')?;
            let rest = rest.strip_prefix("raw/").unwrap_or(rest);
            let id = rest.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some((
                "Pastebin".into(),
                format!("https://pastebin.com/raw/{id}"),
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
fn resolve_pob_site_raw_url(url: &str) -> Option<(String, String)> {
    let parsed = parse_allowed_url(url.trim())?;
    resolve_pob_site_raw_url_parsed(&parsed)
}

const MOBALYTICS_BLOCKED_ERR: &str = "Mobalytics blocked direct fetch. Export your build as PoB/pobb.in or download the .build folder and paste the link/path here.";

#[derive(Debug, Clone, PartialEq, Eq)]
struct PoeNinjaCharacterRef {
    league: String,
    account: String,
    character: String,
}

fn parse_poe_ninja_character_url(u: &ParsedAllowedUrl) -> Option<PoeNinjaCharacterRef> {
    if !matches!(u.host.as_str(), "poe.ninja" | "poe2.ninja") {
        return None;
    }
    let segs: Vec<&str> = u.path.split('/').filter(|s| !s.is_empty()).collect();
    let tail = match segs.as_slice() {
        ["poe2", "builds", league, "character", account, character, ..] => {
            (*league, *account, *character)
        }
        ["builds", league, "character", account, character, ..] if u.host == "poe2.ninja" => {
            (*league, *account, *character)
        }
        _ => return None,
    };
    if tail.0.is_empty() || tail.1.is_empty() || tail.2.is_empty() {
        return None;
    }
    Some(PoeNinjaCharacterRef {
        league: tail.0.to_string(),
        account: tail.1.to_string(),
        character: tail.2.to_string(),
    })
}

fn url_encode_query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Preserve existing valid %XX escapes from the user URL instead of double-encoding them.
        if b == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push_str(&s[i..i + 3]);
            i += 3;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
            i += 1;
        } else {
            let _ = write!(out, "%{b:02X}");
            i += 1;
        }
    }
    out
}

fn extract_poe_ninja_snapshot_name(html: &str) -> Option<String> {
    let decoded = if html.contains("&quot;") {
        Cow::Owned(html.replace("&quot;", "\""))
    } else {
        Cow::Borrowed(html)
    };
    for needle in ["\"snapshotName\":[0,\"", "\"snapshotName\":\""] {
        if let Some((_, rest)) = decoded.split_once(needle)
            && let Some((val, _)) = rest.split_once('"')
        {
            let trimmed = val.trim();
            if is_safe_id(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_poe_ninja_embedded_pob_id(html: &str) -> Option<String> {
    for needle in ["/poe2/pob/raw/", "/poe2/pob/"] {
        let mut cursor = html;
        while let Some((_, rest)) = cursor.split_once(needle) {
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if id.len() >= 4
                && is_safe_id(&id)
                && !matches!(id.as_str(), "raw" | "api" | "overview" | "upload")
            {
                return Some(id);
            }
            cursor = rest;
        }
    }
    None
}

fn fetch_poe_ninja_character_with<H>(
    char_ref: &PoeNinjaCharacterRef,
    orig_url: &str,
    http_fetch: &mut H,
) -> Result<FetchedGuide, HttpClientError>
where
    H: FnMut(&str) -> Result<(u16, String), HttpClientError>,
{
    let char_page_url = format!(
        "https://poe.ninja/poe2/builds/{}/character/{}/{}",
        char_ref.league, char_ref.account, char_ref.character
    );
    let mut snapshot_name: Option<String> = None;

    if let Ok((page_code, html)) = http_fetch(&char_page_url) {
        if page_code == 200
            && let Some(pob_id) = extract_poe_ninja_embedded_pob_id(&html)
        {
            let raw_url = format!("https://poe.ninja/poe2/pob/raw/{pob_id}");
            if let Ok((pob_code, pob_body)) = http_fetch(&raw_url)
                && let Ok(parsed) =
                    parse_pob_site_response(orig_url, "poe.ninja", pob_code, &pob_body)
            {
                return Ok(parsed);
            }
        }
        snapshot_name = extract_poe_ninja_snapshot_name(&html);
    }

    if snapshot_name.is_none() {
        let league_page_url = format!("https://poe.ninja/poe2/builds/{}", char_ref.league);
        if let Ok((code, html)) = http_fetch(&league_page_url)
            && code == 200
        {
            snapshot_name = extract_poe_ninja_snapshot_name(&html);
        }
    }

    let mut candidate_overviews = Vec::with_capacity(2);
    if let Some(sn) = snapshot_name {
        candidate_overviews.push(sn);
    }
    if !candidate_overviews
        .iter()
        .any(|o| o.eq_ignore_ascii_case(&char_ref.league))
    {
        candidate_overviews.push(char_ref.league.clone());
    }

    let enc_account = url_encode_query_value(&char_ref.account);
    let enc_char = url_encode_query_value(&char_ref.character);
    let mut last_err = String::new();
    for overview in candidate_overviews {
        let enc_overview = url_encode_query_value(&overview);
        let raw_url = format!(
            "https://poe.ninja/poe2/pob/raw/overview/code?account={enc_account}&name={enc_char}&overview={enc_overview}"
        );
        match http_fetch(&raw_url) {
            Ok((code, body)) => {
                match parse_pob_site_response(orig_url, "poe.ninja", code, &body) {
                    Ok(fetched) => return Ok(fetched),
                    Err(e) => last_err = format!("HTTP {code} ({e})"),
                }
            }
            Err(e) => last_err = e.to_string(),
        }
    }

    Err(HttpClientError::Parse(format!(
        "Could not fetch PoB export for poe.ninja character '{}' in '{}' ({last_err}). Open the character on poe.ninja, click 'Copy PoB code', and paste the code or /pob/ link here.",
        char_ref.character,
        char_ref.league
    )))
}

fn is_generic_planner_slug(id: &str) -> bool {
    matches!(
        id.to_lowercase().as_str(),
        "create"
            | "build"
            | "builds"
            | "community"
            | "community-builds"
            | "new"
            | "guides"
            | "poe2"
            | "planner"
            | "import"
            | "search"
            | "browse"
            | "my-builds"
            | "profile"
            | "profiles"
    )
}

fn extract_maxroll_planner_id_from_html(html: &str) -> Option<String> {
    for needle in ["maxroll.gg/poe2/planner/", "/poe2/planner/"] {
        let mut cursor = html;
        while let Some((_, rest)) = cursor.split_once(needle) {
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if id.len() >= 5 && is_safe_id(&id) && !is_generic_planner_slug(&id) {
                return Some(id);
            }
            cursor = rest;
        }
    }
    None
}

fn extract_maxroll_planner_id(parsed_url: &ParsedAllowedUrl) -> Result<String, HttpClientError> {
    if let Some(tail) = parsed_url.path.strip_prefix("/poe2/planner/") {
        let id = tail.split('/').next().unwrap_or("").trim();
        if is_safe_id(id) && !is_generic_planner_slug(id) {
            return Ok(id.to_string());
        }
        return Err(HttpClientError::Parse(
            "Invalid Maxroll planner ID in URL".to_string(),
        ));
    }
    if !parsed_url.path.starts_with("/poe2/build-guides/") {
        return Err(HttpClientError::BlockedUrl {
            reason: "Unsupported Maxroll guide URL path".to_string(),
        });
    }
    let safe_url = format!("https://maxroll.gg{}", parsed_url.path);
    let (code, html) = http_get(&safe_url, &[])?;
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("Failed to load Maxroll guide page (HTTP {code})"),
        });
    }
    extract_maxroll_planner_id_from_html(&html)
        .filter(|id| is_safe_id(id))
        .ok_or_else(|| {
            HttpClientError::Parse(format!(
                "Could not find embedded Maxroll planner ID on {safe_url}"
            ))
        })
}

fn parse_explicit_level_range(low: &str) -> Option<(i64, i64)> {
    let norm = low.replace(['\u{2013}', '\u{2014}'], "-");
    let bytes = norm.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start_a = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let end_a = i;

        // Ignore decimal / patch numbers like "0.2" or "0.2.1"
        if start_a >= 2 && bytes[start_a - 1] == b'.' && bytes[start_a - 2].is_ascii_digit() {
            continue;
        }
        if end_a < len && bytes[end_a] == b'.' && end_a + 1 < len && bytes[end_a + 1].is_ascii_digit()
        {
            continue;
        }

        // Check immediately attached word (e.g. "lv22", "t1", "v2")
        let mut explicit_level = false;
        let mut excluded = false;
        if start_a > 0 && bytes[start_a - 1].is_ascii_alphabetic() {
            let mut w_start = start_a;
            while w_start > 0 && bytes[w_start - 1].is_ascii_alphabetic() {
                w_start -= 1;
            }
            let attached = &norm[w_start..start_a];
            if matches!(attached, "lv" | "lvl" | "level" | "levels") {
                explicit_level = true;
            } else {
                // Rejects "t1-15", "t1-t15", "v1-2", "a1-3", etc.
                continue;
            }
        } else {
            // Inspect preceding word (skipping spaces, brackets, colons, trailing dots like "lv.")
            let mut p = start_a;
            while p > 0
                && (bytes[p - 1].is_ascii_whitespace()
                    || matches!(bytes[p - 1], b'(' | b'[' | b':' | b'.'))
            {
                p -= 1;
            }
            let w_end = p;
            while p > 0 && bytes[p - 1].is_ascii_alphabetic() {
                p -= 1;
            }
            let prev_word = &norm[p..w_end];
            if matches!(prev_word, "lv" | "lvl" | "level" | "levels") {
                explicit_level = true;
            } else if matches!(
                prev_word,
                "act"
                    | "acts"
                    | "tier"
                    | "tiers"
                    | "t"
                    | "patch"
                    | "v"
                    | "ver"
                    | "version"
                    | "poe"
                    | "stage"
                    | "phase"
                    | "step"
                    | "part"
                    | "chapter"
                    | "set"
                    | "waystone"
                    | "waystones"
                    | "map"
                    | "maps"
            ) {
                excluded = true;
            }
        }
        if excluded {
            continue;
        }

        // Separator between num1 and num2: "-" (with optional spaces) or " to " with explicit level prefix
        let mut sep = end_a;
        while sep < len && bytes[sep].is_ascii_whitespace() {
            sep += 1;
        }
        let start_b = if sep < len && bytes[sep] == b'-' {
            sep += 1;
            while sep < len && bytes[sep].is_ascii_whitespace() {
                sep += 1;
            }
            sep
        } else if explicit_level
            && norm[sep..].starts_with("to")
            && sep + 2 < len
            && bytes[sep + 2].is_ascii_whitespace()
        {
            sep += 2;
            while sep < len && bytes[sep].is_ascii_whitespace() {
                sep += 1;
            }
            sep
        } else {
            continue;
        };

        if start_b >= len || !bytes[start_b].is_ascii_digit() {
            continue;
        }
        let mut end_b = start_b;
        while end_b < len && bytes[end_b].is_ascii_digit() {
            end_b += 1;
        }
        if end_b < len
            && ((bytes[end_b] == b'.' && end_b + 1 < len && bytes[end_b + 1].is_ascii_digit())
                || bytes[end_b].is_ascii_alphabetic())
        {
            continue;
        }

        // Exclude currency / budget / passive-point ranges like "10-20 Div", "50-100 Ex", "5-15 Chaos".
        if !explicit_level {
            let mut f = end_b;
            while f < len && (bytes[f].is_ascii_whitespace() || bytes[f] == b'+') {
                f += 1;
            }
            let fw_start = f;
            while f < len && bytes[f].is_ascii_alphabetic() {
                f += 1;
            }
            let next_word = &norm[fw_start..f];
            if matches!(
                next_word,
                "d" | "div"
                    | "divs"
                    | "divine"
                    | "divines"
                    | "ex"
                    | "exalt"
                    | "exalts"
                    | "exalted"
                    | "c"
                    | "chaos"
                    | "mir"
                    | "mirror"
                    | "mirrors"
                    | "alch"
                    | "alchs"
                    | "budget"
                    | "pts"
                    | "points"
                    | "passives"
            ) {
                continue;
            }
        }

        if let (Ok(a), Ok(b)) = (norm[start_a..end_a].parse::<i64>(), norm[start_b..end_b].parse::<i64>())
            && (1..=100).contains(&a)
            && a < b
            && b <= 100
        {
            return Some((a, b));
        }
    }
    None
}

fn infer_stage_level_range(name: &str, idx: usize, total: usize) -> (i64, i64) {
    let low = name.to_lowercase();
    if let Some(range) = parse_explicit_level_range(&low) {
        return range;
    }
    // Check "cruel" BEFORE "act 1-3" / "act 1..3" so "Act 1-3 Cruel" / "Act 1 Cruel" map to Cruel levels!
    if low.contains("cruel") {
        if low.contains("act 1-3")
            || low.contains("acts 1-3")
            || low.contains("act 1 - 3")
            || low.contains("act 1 to 3")
        {
            return (43, 64);
        }
        if low.contains("act 1") || low.contains("act1") {
            return (43, 52);
        }
        if low.contains("act 2") || low.contains("act2") {
            return (53, 58);
        }
        if low.contains("act 3")
            || low.contains("act3")
            || low.contains("act 6")
            || low.contains("act6")
        {
            return (59, 64);
        }
        return (43, 64);
    }
    // Check multi-act ranges (e.g. "Act 1-3 Campaign") before single-act labels.
    if low.contains("act 1-3")
        || low.contains("acts 1-3")
        || low.contains("act 1 - 3")
        || low.contains("act 1 to 3")
    {
        return (1, 42);
    }
    if low.contains("act 4-6") || low.contains("acts 4-6") || low.contains("act 4 - 6") {
        return (43, 64);
    }
    // Distinct non-overlapping Act & Endgame progression bands (aligned with poe2_build_stage_rank_and_levels).
    if low.contains("act 1") || low.contains("act1") {
        return (1, 15);
    }
    if low.contains("act 2") || low.contains("act2") {
        return (16, 28);
    }
    if low.contains("act 3") || low.contains("act3") {
        return (29, 42);
    }
    if low.contains("act 4") || low.contains("act4") {
        return (43, 52);
    }
    if low.contains("act 5") || low.contains("act5") {
        return (53, 58);
    }
    if low.contains("act 6") || low.contains("act6") {
        return (59, 64);
    }
    if low.contains("early endgame")
        || low.contains("starter endgame")
        || low.contains("pre endgame")
        || low.contains("pre-endgame")
        || low.contains("white map")
        || low.contains("early map")
    {
        return (65, 74);
    }
    if low.contains("pinnacle")
        || low.contains("uber")
        || low.contains("high budget")
        || low.contains("min-max")
        || low.contains("minmax")
    {
        return (91, 100);
    }
    if low.contains("midgame")
        || low.contains("mid-game")
        || low.contains("mid endgame")
        || low.contains("mid-endgame")
        || low.contains("mid budget")
        || low.contains("yellow map")
        || has_word(&low, "mid")
    {
        return (83, 90);
    }
    if low.contains("endgame") || low.contains("t15") || low.contains("t16") {
        return (65, 100);
    }
    if low.contains("campaign") {
        return (22, 64);
    }
    if low.contains("swap") {
        return (75, 82);
    }
    if idx == 0 && total > 1 {
        return (1, 21);
    }
    if total > 1 && idx + 1 == total {
        return (65, 100);
    }
    (1, 100)
}

fn normalize_maxroll_slot(slot: &str) -> String {
    match slot {
        "Helm" | "Helm1" | "Helmet" => "Helmet",
        "BodyArmour" | "BodyArmour1" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" | "Weapon2" => "Weapon 1",
        "Offhand" | "Offhand1" | "Offhand2" | "Weapon 2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring3" | "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Amulet" | "Amulet1" => "Amulet",
        "Belt" | "Belt1" => "Belt",
        "Gloves" | "Gloves1" => "Gloves",
        "Boots" | "Boots1" => "Boots",
        s if s.starts_with("Jewel") => "Jewel",
        other => other,
    }
    .to_string()
}

#[inline]
fn normalize_pob_slot_str(slot: &str) -> &str {
    match slot {
        "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Weapon 1 Swap" | "Weapon 1 Set 3" => "Weapon 1",
        "Weapon 2 Swap" | "Weapon 2 Set 3" => "Weapon 2",
        s if s.starts_with("Jewel") => "Jewel",
        other => other,
    }
}

pub fn normalize_pob_slot(slot: &str) -> String {
    normalize_pob_slot_str(slot).to_string()
}

fn humanize_maxroll_stat_keys(key: &str) -> ([&'static str; 4], usize) {
    let k = key.to_lowercase();
    // Skip enemy/penetration/break/recovery noise before matching player stats.
    if k.contains("penetration")
        || k.contains("broken_armour")
        || k.contains("armour_break")
        || k.contains("block_recovery")
        || k.contains("stun_recovery")
        || k.contains("enemy_")
        || k.contains("enemies_")
    {
        return ([""; 4], 0);
    }

    // Isolate minion-scoped stats so minion life / minion resistances never pollute player targets!
    if k.contains("minion") {
        if k.contains("skill_level") || k.contains("gem_level") {
            return (["+Minion Skill Levels", "", "", ""], 1);
        }
        if k.contains("resistance") || k.contains("damage_taken") {
            return ([""; 4], 0);
        }
        if k.contains("damage")
            || k.contains("attack_speed")
            || k.contains("cast_speed")
            || k.contains("crit")
        {
            return (["Minion Damage", "", "", ""], 1);
        }
        return ([""; 4], 0);
    }

    // Check Armour-applies-to-Elemental BEFORE generic Armour / physical_damage_reduction_rating!
    if (k.contains("physical_damage_reduction_rating") || k.contains("armour"))
        && (k.contains("elemental") || k.contains("fire_cold_lightning"))
    {
        return (["Armour applies to Ele", "", "", ""], 1);
    }

    // Specific +Skill Levels before generic +Skill Levels or damage categories.
    if k.contains("melee_skill") && (k.contains("level") || k.contains("gem")) {
        return (["+Melee Skill Levels", "", "", ""], 1);
    }
    if (k.contains("spell_skill")
        || (k.contains("spell") && (k.contains("skill_level") || k.contains("gem_level"))))
        && !k.contains("triggered")
    {
        return (["+Spell Skill Levels", "", "", ""], 1);
    }
    if k.contains("projectile_skill")
        || (k.contains("projectile") && (k.contains("skill_level") || k.contains("gem_level")))
    {
        return (["+Projectile Skill Levels", "", "", ""], 1);
    }
    if k.contains("skill_level") || k.contains("gem_level") || k.contains("melee_skill") {
        return (["+Skill Levels", "", "", ""], 1);
    }

    // Multi-element / dual-resistance keys (e.g. `fire_and_cold_damage_resistance_%`,
    // `fire_and_chaos_damage_resistance_%`) emit ALL matched resistance tags.
    if k.contains("all_elemental_resistances") || k.contains("resist_all_elements") {
        return (["Elemental Resistances", "", "", ""], 1);
    }
    if k.contains("resistance") {
        let mut out = [""; 4];
        let mut len = 0usize;
        if k.contains("fire") {
            out[len] = "Fire Resistance";
            len += 1;
        }
        if k.contains("cold") {
            out[len] = "Cold Resistance";
            len += 1;
        }
        if k.contains("lightning") {
            out[len] = "Lightning Resistance";
            len += 1;
        }
        if k.contains("chaos") {
            out[len] = "Chaos Resistance";
            len += 1;
        }
        if len > 0 {
            return (out, len);
        }
    }

    // Leech & recoup before physical_damage (e.g. base_life_leech_from_physical_attack_damage_permyriad).
    let single = if k.contains("life_leech") || (k.contains("leech") && k.contains("life")) {
        Some("Life Leech")
    } else if k.contains("mana_leech") || (k.contains("leech") && k.contains("mana")) {
        Some("Mana Leech")
    } else if k.contains("recoup") {
        Some("Recoup")
    } else if k.contains("maximum_life") || k == "base_life" {
        Some("Maximum Life")
    } else if k.contains("maximum_mana") || k == "base_mana" {
        Some("Maximum Mana")
    } else if k.contains("physical_damage_reduction_rating") || k.contains("armour") {
        Some("Armour")
    } else if k.contains("block") {
        Some("Block Chance")
    } else if k.contains("deflect") {
        Some("Deflection")
    } else if k.contains("movement_velocity") || k.contains("movement_speed") {
        Some("Movement Speed")
    } else if k.contains("spirit") {
        Some("Spirit")
    } else if k.contains("charm_slot") {
        Some("Charm Slots")
    } else if k.contains("energy_shield") {
        Some("Energy Shield")
    } else if k.contains("evasion") {
        Some("Evasion")
    } else if k.contains("attack_speed") || k.contains("skill_speed") {
        Some("Attack Speed")
    } else if k.contains("cast_speed") {
        Some("Cast Speed")
    } else if k.contains("cooldown_recovery") || k.contains("cooldown_speed") {
        Some("Cooldown Recovery")
    } else if k.contains("projectile_speed") {
        Some("Projectile Speed")
    } else if k.contains("critical_strike_chance")
        || k.contains("critical_hit_chance")
        || k.contains("critical_chance")
    {
        Some("Critical Chance")
    } else if k.contains("critical_strike_multiplier") || k.contains("critical_damage") {
        Some("Critical Damage")
    } else if k.contains("accuracy") {
        Some("Accuracy")
    } else if k.contains("spell_damage") {
        Some("Spell Damage")
    } else if k.contains("damage_over_time")
        || k.contains("bleed_damage")
        || k.contains("bleeding_damage")
        || k.contains("poison_damage")
        || k.contains("ignite_damage")
        || k.contains("ailment_damage")
    {
        Some("Damage over Time")
    } else if k.contains("to_gain_as_") || k.contains("gain_as_extra") {
        Some("Gain Extra Damage")
    } else if k.contains("physical_damage") {
        Some("Physical Damage")
    } else if k.contains("fire_damage")
        || k.contains("cold_damage")
        || k.contains("lightning_damage")
        || k.contains("elemental_damage")
    {
        Some("Elemental Damage")
    } else if k.contains("all_attributes") {
        Some("All Attributes")
    } else if k.contains("strength") {
        Some("Strength")
    } else if k.contains("dexterity") {
        Some("Dexterity")
    } else if k.contains("intelligence") {
        Some("Intelligence")
    } else if k.contains("light_radius") {
        Some("Light Radius")
    } else if k.contains("life_regeneration") || k.contains("life_regen") {
        Some("Life Regen")
    } else if k.contains("mana_regeneration") || k.contains("mana_regen") {
        Some("Mana Regen")
    } else if k.contains("item_found_rarity") || k.contains("rarity") {
        Some("Item Rarity")
    } else if k.contains("area_of_effect") {
        Some("Area of Effect")
    } else if k.contains("thorns") {
        Some("Thorns")
    } else if k.contains("stun") {
        Some("Stun")
    } else {
        None
    };
    match single {
        Some(t) => ([t, "", "", ""], 1),
        None => ([""; 4], 0),
    }
}

#[cfg(test)]
fn humanize_maxroll_stat_key(key: &str) -> Option<&'static str> {
    let (arr, len) = humanize_maxroll_stat_keys(key);
    (len > 0).then(|| arr[0])
}

fn maxroll_stat_value_non_positive(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().is_some_and(|x| x <= 0.0),
        Value::Array(arr) => {
            !arr.is_empty() && arr.iter().all(|x| x.as_f64().is_some_and(|n| n <= 0.0))
        }
        Value::Object(obj) => {
            if let Some(val) = obj.get("value").and_then(|x| x.as_f64()) {
                return val <= 0.0;
            }
            let min = obj.get("min").and_then(|x| x.as_f64());
            let max = obj.get("max").and_then(|x| x.as_f64());
            match (min, max) {
                (Some(lo), Some(hi)) => lo <= 0.0 && hi <= 0.0,
                (Some(lo), None) => lo <= 0.0,
                (None, Some(hi)) => hi <= 0.0,
                (None, None) => false,
            }
        }
        _ => false,
    }
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

fn is_minion_mod_line(m: &str) -> bool {
    m.starts_with("minions ")
        || m.contains("minions have ")
        || m.contains("minions gain ")
        || m.contains("minions deal ")
        || m.contains("minions take ")
}

fn is_enemy_or_penetration_res_line(m: &str) -> bool {
    m.contains("penetrates")
        || m.contains("penetrate ")
        || m.contains("enemies have -")
        || (m.contains("enemies ") && m.contains("resistance"))
        || (m.contains("enemy ") && m.contains("resistance"))
        || (m.contains("ignore ") && m.contains("resistance"))
        || is_minion_mod_line(m)
}

const RES_FIRE: u8 = 1 << 0;
const RES_COLD: u8 = 1 << 1;
const RES_LIGHT: u8 = 1 << 2;
const RES_CHAOS: u8 = 1 << 3;
const RES_ALL_ELE: u8 = 1 << 4;

fn extract_resist_mask(m: &str) -> u8 {
    if !m.contains("resistance") || is_enemy_or_penetration_res_line(m) {
        return 0;
    }
    if m.contains("all elemental resistance") || m.contains("all maximum elemental resistance") {
        return RES_ALL_ELE;
    }
    let mut mask = 0u8;
    let mut cursor = m;
    while let Some(pos) = cursor.find("resistance") {
        let before = &cursor[..pos];
        let clause = before
            .rsplit_once(',')
            .or_else(|| before.rsplit_once(';'))
            .map_or(before, |(_, tail)| tail);
        let clause = clause
            .rsplit_once(" to ")
            .map_or(clause, |(_, tail)| tail);
        if has_word(clause, "fire") {
            mask |= RES_FIRE;
        }
        if has_word(clause, "cold") {
            mask |= RES_COLD;
        }
        if has_word(clause, "lightning") {
            mask |= RES_LIGHT;
        }
        if has_word(clause, "chaos") {
            mask |= RES_CHAOS;
        }
        if has_word(clause, "elemental") && mask == 0 {
            mask |= RES_ALL_ELE;
        }
        cursor = &cursor[pos + "resistance".len()..];
    }
    mask
}

fn resist_mask_to_stack(mask: u8) -> ([&'static str; 4], usize) {
    let mut out = [""; 4];
    let mut len = 0usize;
    if mask == RES_ALL_ELE {
        out[0] = "Elemental Resistances";
        return (out, 1);
    }
    for (bit, label) in [
        (RES_FIRE, "Fire Resistance"),
        (RES_COLD, "Cold Resistance"),
        (RES_LIGHT, "Lightning Resistance"),
        (RES_CHAOS, "Chaos Resistance"),
    ] {
        if (mask & bit) != 0 {
            out[len] = label;
            len += 1;
        }
    }
    if len == 0 && (mask & RES_ALL_ELE) != 0 {
        out[0] = "Elemental Resistances";
        len = 1;
    }
    (out, len)
}

fn line_is_armour_mod(m: &str) -> bool {
    m.contains("armour")
        && !m.contains("armour break")
        && !(m.contains("break") && m.contains("armour"))
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

fn line_is_block_chance_mod(m: &str) -> bool {
    m.contains("block")
        && !m.contains("stun and block recovery")
        && !m.contains("block recovery")
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

fn line_is_crit_chance_mod(m: &str) -> bool {
    (m.contains("critical hit chance")
        || m.contains("critical strike chance")
        || m.contains("critical spell chance"))
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

fn line_is_crit_damage_mod(m: &str) -> bool {
    (m.contains("critical damage") || m.contains("critical strike multiplier"))
        && !m.contains("damage from critical")
        && !m.contains("enemies ")
        && !m.contains("enemy ")
}

fn line_is_stun_mod(m: &str) -> bool {
    m.contains("stun")
        && !m.contains("stun and block recovery")
        && !m.contains("block recovery")
}

fn line_is_skill_level_mod(m: &str) -> bool {
    m.contains("level of all")
        || (m.contains("to level of") && (m.contains("skill") || m.contains("gem")))
}

fn classify_skill_level_tag(m: &str) -> &'static str {
    if m.contains("melee") {
        "+Melee Skill Levels"
    } else if m.contains("spell") {
        "+Spell Skill Levels"
    } else if m.contains("minion") {
        "+Minion Skill Levels"
    } else if m.contains("projectile") {
        "+Projectile Skill Levels"
    } else {
        "+Skill Levels"
    }
}

fn line_is_dot_damage_mod(m: &str) -> bool {
    m.contains("damage over time")
        || (m.contains("bleed") && m.contains("damage"))
        || (m.contains("bleeding") && m.contains("damage"))
        || (m.contains("poison") && m.contains("damage"))
        || (m.contains("ignite") && m.contains("damage"))
        || (m.contains("magnitude of")
            && (m.contains("bleed")
                || m.contains("poison")
                || m.contains("ignite")
                || m.contains("ailment")))
}

fn line_is_gain_extra_damage_mod(m: &str) -> bool {
    m.contains("gain ") && m.contains("as extra ") && m.contains("damage")
}

fn humanize_pob_mod_lower_stack(m: &str) -> ([&'static str; 6], usize) {
    let mut out = [""; 6];
    let mut len = 0usize;
    if m.is_empty() || m.starts_with('-') || m.starts_with('{') {
        return (out, 0);
    }
    if m.starts_with("rarity:")
        || m.starts_with("item class:")
        || m.starts_with("item level:")
        || m.starts_with("levelreq:")
        || m.starts_with("implicits:")
        || m.starts_with("sockets:")
        || m.starts_with("quality:")
        || m.starts_with("requires ")
        || m.starts_with("unique id:")
        || m.starts_with("crafted:")
    {
        return (out, 0);
    }

    // Minion-scoped lines (e.g. "Minions have +20% to all Elemental Resistances") must NEVER
    // pollute player resistances or defenses; map offensive minion lines to Minion Damage.
    if is_minion_mod_line(m) {
        if m.contains("damage") || m.contains("attack and cast speed") || m.contains("attack speed") {
            out[0] = "Minion Damage";
            return (out, 1);
        }
        return (out, 0);
    }

    let mut push = |tag: &'static str| {
        if len < out.len() && !out[..len].contains(&tag) {
            out[len] = tag;
            len += 1;
        }
    };

    let res_mask = extract_resist_mask(m);
    if res_mask != 0 {
        let (res_tags, res_len) = resist_mask_to_stack(res_mask);
        for &t in &res_tags[..res_len] {
            push(t);
        }
    } else if m.contains("resistance") && is_enemy_or_penetration_res_line(m) {
        return (out, 0);
    }

    if line_is_skill_level_mod(m) {
        push(classify_skill_level_tag(m));
    }
    if m.contains("maximum life") {
        push("Maximum Life");
    }
    if m.contains("maximum mana") {
        push("Maximum Mana");
    }
    let is_armour_to_ele = line_is_armour_mod(m) && m.contains("elemental");
    if is_armour_to_ele {
        push("Armour applies to Ele");
    } else if line_is_armour_mod(m) {
        push("Armour");
    }
    if line_is_block_chance_mod(m) {
        push("Block Chance");
    }
    if m.contains("deflect") {
        push("Deflection");
    }
    if m.contains("movement speed") {
        push("Movement Speed");
    }
    if m.contains("spirit") {
        push("Spirit");
    }
    if m.contains("charm slot") {
        push("Charm Slots");
    }
    if m.contains("energy shield") {
        push("Energy Shield");
    }
    if m.contains("evasion") {
        push("Evasion");
    }
    if m.contains("attack and cast speed") {
        push("Attack Speed");
        push("Cast Speed");
    } else {
        if m.contains("attack speed") || m.contains("skill speed") {
            push("Attack Speed");
        }
        if m.contains("cast speed") {
            push("Cast Speed");
        }
    }
    if m.contains("cooldown recovery") {
        push("Cooldown Recovery");
    }
    if m.contains("projectile speed") {
        push("Projectile Speed");
    }
    if line_is_crit_damage_mod(m) {
        push("Critical Damage");
    }
    if line_is_crit_chance_mod(m) {
        push("Critical Chance");
    }
    if m.contains("accuracy") {
        push("Accuracy");
    }
    if m.contains("recoup") {
        push("Recoup");
    }
    let is_leech_line = m.contains("leech");
    if is_leech_line && m.contains("life") {
        push("Life Leech");
    }
    if is_leech_line && m.contains("mana") {
        push("Mana Leech");
    }
    let is_gain_extra = line_is_gain_extra_damage_mod(m);
    if m.contains("spell damage") {
        push("Spell Damage");
    }
    if m.contains("minion") && m.contains("damage") {
        push("Minion Damage");
    }
    if line_is_dot_damage_mod(m) {
        push("Damage over Time");
    }
    if is_gain_extra {
        push("Gain Extra Damage");
    }
    if !is_leech_line && !is_gain_extra && m.contains("physical damage") {
        push("Physical Damage");
    }
    if !is_leech_line
        && !is_gain_extra
        && !is_armour_to_ele
        && (m.contains("fire damage")
            || m.contains("cold damage")
            || m.contains("lightning damage")
            || m.contains("elemental damage"))
    {
        push("Elemental Damage");
    }
    if m.contains("all attributes") {
        push("All Attributes");
    }
    if m.contains("strength") {
        push("Strength");
    }
    if m.contains("dexterity") {
        push("Dexterity");
    }
    if m.contains("intelligence") {
        push("Intelligence");
    }
    if m.contains("light radius") {
        push("Light Radius");
    }
    if (m.contains("regenerate") || m.contains("life regeneration")) && m.contains("life") {
        push("Life Regen");
    }
    if m.contains("mana regeneration") || (m.contains("regenerate") && m.contains("mana")) {
        push("Mana Regen");
    }
    if m.contains("rarity of items") {
        push("Item Rarity");
    }
    if m.contains("area of effect") {
        push("Area of Effect");
    }
    if m.contains("thorns") {
        push("Thorns");
    }
    if line_is_stun_mod(m) {
        push("Stun");
    }
    (out, len)
}

#[cfg(test)]
fn humanize_pob_mod_lines(line: &str) -> Vec<&'static str> {
    let l = line.trim();
    if l.is_empty() || l.starts_with('-') || l.starts_with('{') {
        return Vec::new();
    }
    let m = l.to_lowercase();
    let (arr, len) = humanize_pob_mod_lower_stack(&m);
    arr[..len].to_vec()
}

fn push_unique_affix(dst: &mut Vec<String>, label: &str) {
    if !dst.iter().any(|x| x == label) {
        dst.push(label.to_string());
    }
}

fn ring_affix_priority(tag: &str) -> i32 {
    if tag.starts_with("Unique: ") {
        100
    } else {
        match tag {
            "Maximum Life" => 95,
            "Elemental Resistances" | "Chaos Resistance" => 90,
            "Fire Resistance" | "Cold Resistance" | "Lightning Resistance" => 84,
            "+Skill Levels"
            | "+Melee Skill Levels"
            | "+Spell Skill Levels"
            | "+Minion Skill Levels"
            | "+Projectile Skill Levels"
            | "Spirit" => 88,
            "Attack Speed" | "Cast Speed" | "Critical Chance" | "Critical Damage" => 82,
            "Physical Damage"
            | "Elemental Damage"
            | "Spell Damage"
            | "Minion Damage"
            | "Damage over Time"
            | "Gain Extra Damage" => 80,
            "Energy Shield" => 76,
            "Life Leech" | "Mana Leech" | "Life Regen" | "Mana Regen" | "Recoup" => 72,
            "All Attributes" | "Strength" | "Dexterity" | "Intelligence" | "Accuracy" => 68,
            "Maximum Mana" | "Item Rarity" => 62,
            "Armour" | "Evasion" => 40,
            _ => 50,
        }
    }
}

/// Merges `Ring 1` / `Ring 2` / `Ring 3` affix lists into a focused <= 6-affix `Ring` priority
/// list, preferring shared affixes across both rings and stripping stray single-ring defense noise
/// (e.g. a lone `Evasion` line on one ring in a pure Armour build).
fn merge_ring_affixes(
    ring_lists: &[Vec<String>],
    other_slots: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    if ring_lists.is_empty() {
        return Vec::new();
    }
    let count_defense_across_armour = |def_tag: &str| -> usize {
        ["Helmet", "Body Armour", "Gloves", "Boots", "Weapon 2"]
            .iter()
            .filter(|&&slot| {
                other_slots
                    .get(slot)
                    .is_some_and(|v| v.iter().any(|s| s == def_tag))
            })
            .count()
    };
    let armour_slots = count_defense_across_armour("Armour");
    let evasion_slots = count_defense_across_armour("Evasion");
    let es_slots = count_defense_across_armour("Energy Shield");

    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut seq = 0usize;
    for ring in ring_lists {
        for tag in ring {
            let e = counts.entry(tag.as_str()).or_insert((0, seq));
            e.0 += 1;
            seq += 1;
        }
    }

    let multi_ring = ring_lists.len() >= 2;
    let mut scored: Vec<(&str, usize, i32, usize)> = counts
        .into_iter()
        .filter(|&(tag, (cnt, _))| {
            // Drop single-ring off-archetype defense noise when non-ring armour clearly uses a different defense.
            if cnt == 1 {
                if tag == "Evasion" && evasion_slots == 0 && (armour_slots >= 2 || es_slots >= 2) {
                    return false;
                }
                if tag == "Armour" && armour_slots == 0 && (evasion_slots >= 2 || es_slots >= 2) {
                    return false;
                }
                if tag == "Energy Shield" && es_slots == 0 && (armour_slots >= 2 || evasion_slots >= 2) {
                    return false;
                }
            }
            true
        })
        .map(|(tag, (cnt, first_idx))| {
            let shared_bonus = if multi_ring && cnt >= 2 { 1 } else { 0 };
            (tag, shared_bonus, ring_affix_priority(tag), first_idx)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    scored.truncate(6);
    scored.into_iter().map(|(tag, _, _, _)| tag.to_string()).collect()
}

fn is_innate_maxroll_skill(active_id: &str) -> bool {
    let base = active_id.rsplit('/').next().unwrap_or(active_id);
    base.starts_with("SkillGemPlayerDefault") || base == "SkillGemShieldBlock"
}

fn replay_maxroll_history(hist: &[Value]) -> Vec<i64> {
    let mut order: Vec<i64> = Vec::with_capacity(hist.len());
    let mut active: HashSet<i64> = HashSet::with_capacity(hist.len());

    let push_id = |id: i64, order: &mut Vec<i64>, active: &mut HashSet<i64>| {
        if active.insert(id) {
            order.push(id);
        }
    };
    let remove_id = |id: i64, order: &mut Vec<i64>, active: &mut HashSet<i64>| {
        if active.remove(&id) {
            order.retain(|&x| x != id);
        }
    };

    for entry in hist {
        if let Some(id) = entry.as_i64() {
            push_id(id, &mut order, &mut active);
        } else if let Some(obj) = entry.as_object() {
            if let Some(id) = obj.get("id").and_then(|v| v.as_i64()) {
                push_id(id, &mut order, &mut active);
            }
            if let Some(add_val) = obj.get("add") {
                if let Some(id) = add_val.as_i64() {
                    push_id(id, &mut order, &mut active);
                } else if let Some(arr) = add_val.as_array() {
                    for item in arr {
                        if let Some(id) = item.as_i64() {
                            push_id(id, &mut order, &mut active);
                        }
                    }
                }
            }
            if let Some(rem_val) = obj.get("remove") {
                if let Some(id) = rem_val.as_i64() {
                    remove_id(id, &mut order, &mut active);
                } else if let Some(arr) = rem_val.as_array() {
                    for item in arr {
                        if let Some(id) = item.as_i64() {
                            remove_id(id, &mut order, &mut active);
                        }
                    }
                }
            }
        }
    }
    order
}

/// Extracts allocated passive nodes from a Maxroll `passives.variants[i]` entry.
/// - When `nodes` is present (array or object/map), `nodes` is authoritative for WHICH nodes are
///   allocated; `history` is used only to preserve allocation order for nodes present in `nodes`,
///   and any remaining `nodes` not listed in `history` are appended.
/// - When `nodes` is absent/empty, `history` is replayed completely (including integer IDs,
///   weapon-set objects `{"id": N, "set": 1|2}`, `{"add": [...]}` and `{"remove": [...]}`).
fn extract_maxroll_variant_passives(var: &Value) -> (Vec<i64>, bool) {
    let replayed_hist = var
        .get("history")
        .and_then(|v| v.as_array())
        .map(|arr| replay_maxroll_history(arr))
        .unwrap_or_default();

    let mut node_list: Vec<i64> = Vec::new();
    let mut node_set: HashSet<i64> = HashSet::new();
    if let Some(nodes_val) = var.get("nodes") {
        if let Some(arr) = nodes_val.as_array() {
            node_list.reserve(arr.len());
            for n in arr {
                let id = n
                    .as_i64()
                    .or_else(|| n.as_str().and_then(|s| s.parse::<i64>().ok()))
                    .or_else(|| n.get("id").and_then(|v| v.as_i64()));
                if let Some(id) = id
                    && node_set.insert(id)
                {
                    node_list.push(id);
                }
            }
        } else if let Some(map) = nodes_val.as_object() {
            let mut keys: Vec<i64> = map
                .iter()
                .filter(|(_, v)| !v.is_null() && **v != Value::Bool(false))
                .filter_map(|(k, _)| k.parse::<i64>().ok())
                .collect();
            keys.sort_unstable();
            node_list.reserve(keys.len());
            for id in keys {
                if node_set.insert(id) {
                    node_list.push(id);
                }
            }
        }
    }

    if !node_set.is_empty() {
        let mut ordered = Vec::with_capacity(node_set.len());
        let mut seen = HashSet::with_capacity(node_set.len());
        for id in replayed_hist {
            if node_set.contains(&id) && seen.insert(id) {
                ordered.push(id);
            }
        }
        for id in node_list {
            if seen.insert(id) {
                ordered.push(id);
            }
        }
        (ordered, true)
    } else {
        (replayed_hist, false)
    }
}

fn prop_positive(props: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().any(|k| {
        props.get(*k).is_some_and(|v| {
            v.as_f64().is_some_and(|n| n > 0.0)
                || v.as_str()
                    .and_then(|s| s.trim_end_matches('%').parse::<f64>().ok())
                    .is_some_and(|n| n > 0.0)
        })
    })
}

fn parse_maxroll_planner_json(
    outer: &Value,
    orig_url: &str,
) -> Result<ParsedGuide, HttpClientError> {
    let title = outer
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Maxroll PoE 2 Guide")
        .to_string();
    let data: Cow<'_, Value> = match outer.get("data") {
        Some(Value::String(inner_str)) => Cow::Owned(serde_json::from_str(inner_str)?),
        Some(v @ Value::Object(_)) => Cow::Borrowed(v),
        _ => {
            return Err(HttpClientError::Parse(
                "Maxroll planner missing data payload".to_string(),
            ));
        }
    };
    let all_items = data.get("items").and_then(|v| v.as_object());

    let profiles = data
        .get("profiles")
        .and_then(|v| v.as_array())
        .ok_or_else(|| HttpClientError::Parse("Maxroll planner has no profiles".to_string()))?;

    let mut stages = Vec::new();
    let total = profiles.len();
    for (idx, p) in profiles.iter().enumerate() {
        let name = p
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Stage")
            .to_string();
        let (min_level, max_level) = infer_stage_level_range(&name, idx, total);

        // Extract passives from active variant (`nodes` authoritative with `history` order;
        // full `history` replay with add/remove/weapon-set nodes; recover from WIP stub active variant).
        let mut passive_order = Vec::new();
        if let Some(pv) = p.get("passives") {
            let active_idx = pv.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = pv.get("variants").and_then(|v| v.as_array())
                && let Some(active_var) = variants.get(active_idx).or_else(|| variants.first())
            {
                let (active_nodes, had_explicit_nodes) = extract_maxroll_variant_passives(active_var);
                if !had_explicit_nodes && variants.len() > 1 && active_nodes.len() < 60 {
                    // Some Maxroll Endgame profiles leave an unfinished secondary variant active
                    // (e.g. 41 nodes vs a complete 150-node variant); prefer the complete tree.
                    let best_other = variants
                        .iter()
                        .map(|v| extract_maxroll_variant_passives(v).0)
                        .max_by_key(Vec::len)
                        .unwrap_or_default();
                    if best_other.len() >= 80 && best_other.len() >= active_nodes.len() * 2 {
                        passive_order = best_other;
                    } else {
                        passive_order = active_nodes;
                    }
                } else {
                    passive_order = active_nodes;
                }
            }
        }

        // Skill groups from active step (filtering weapon-innate defaults & duplicate active gems)
        let mut skill_groups = Vec::new();
        let mut seen_active_skills: HashSet<String> = HashSet::new();
        if let Some(sk) = p.get("skills") {
            let step_idx = sk.get("step").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(steps) = sk.get("steps").and_then(|v| v.as_array())
                && let Some(st) = steps.get(step_idx).or_else(|| steps.first())
                && let Some(slist) = st.get("skills").and_then(|v| v.as_array())
            {
                for grp in slist {
                    if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                        let mut ids: Vec<String> = gems
                            .iter()
                            .filter_map(|g| g.get("id").and_then(|x| x.as_str()))
                            .map(|s| s.to_string())
                            .collect();
                        if !ids.is_empty() {
                            let active_id = ids.remove(0);
                            if is_innate_maxroll_skill(&active_id) {
                                continue;
                            }
                            if !seen_active_skills.insert(active_id.clone()) {
                                continue;
                            }
                            skill_groups.push(ParsedGuideSkillGroup {
                                active_id,
                                support_ids: ids,
                            });
                        }
                    }
                }
            }
        }

        // Slot target affixes from equipment variant -> top-level items
        let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
        let mut ring_affix_lists: Vec<Vec<String>> = Vec::new();
        if let Some(eq) = p.get("equipment") {
            let active_idx = eq.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = eq.get("variants").and_then(|v| v.as_array())
                && let Some(var) = variants.get(active_idx).or_else(|| variants.first())
                && let Some(map) = var.get("items").and_then(|v| v.as_object())
            {
                let has_primary_weapon = map.contains_key("Weapon") || map.contains_key("Weapon1");
                let has_primary_offhand =
                    map.contains_key("Offhand") || map.contains_key("Offhand1");
                for (slot_key, item_id_val) in map {
                    if slot_key.starts_with("Flask")
                        || slot_key.starts_with("Charm")
                        || slot_key.contains("Socket")
                        || (slot_key == "Weapon2" && has_primary_weapon)
                        || (slot_key == "Offhand2" && has_primary_offhand)
                    {
                        continue;
                    }
                    let item_id_cow: Option<Cow<'_, str>> = item_id_val
                        .as_str()
                        .map(Cow::Borrowed)
                        .or_else(|| item_id_val.as_i64().map(|n| Cow::Owned(n.to_string())));
                    let Some(id_str) = item_id_cow else {
                        continue;
                    };
                    let Some(item_obj) = all_items.and_then(|m| m.get(id_str.as_ref())) else {
                        continue;
                    };
                    let norm_slot = normalize_maxroll_slot(slot_key);
                    let mut item_affixes: Vec<String> = Vec::new();

                    // Case-insensitive Unique / Relic rarity hint
                    if item_obj
                        .get("rarity")
                        .and_then(|v| v.as_str())
                        .is_some_and(|r| {
                            r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic")
                        })
                        && let Some(uname) = item_obj
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    {
                        push_unique_affix(&mut item_affixes, &format!("Unique: {uname}"));
                    }

                    // Check item properties (armour / evasion / energy_shield / block / spirit / weapon DPS)
                    if let Some(props) = item_obj.get("properties").and_then(|v| v.as_object()) {
                        if prop_positive(props, &["armour", "armor"]) {
                            push_unique_affix(&mut item_affixes, "Armour");
                        }
                        if prop_positive(props, &["evasion", "evasion_rating", "evasionRating"]) {
                            push_unique_affix(&mut item_affixes, "Evasion");
                        }
                        if prop_positive(props, &["energy_shield", "energyShield", "es"]) {
                            push_unique_affix(&mut item_affixes, "Energy Shield");
                        }
                        if prop_positive(props, &["block", "block_chance", "blockChance"]) {
                            push_unique_affix(&mut item_affixes, "Block Chance");
                        }
                        if prop_positive(props, &["spirit"]) {
                            push_unique_affix(&mut item_affixes, "Spirit");
                        }
                        if norm_slot == "Weapon 1" || norm_slot == "Weapon 2" {
                            if prop_positive(props, &["physical_dps", "phys_dps", "physDps", "physical_damage"]) {
                                push_unique_affix(&mut item_affixes, "Physical Damage");
                            }
                            if prop_positive(props, &["elemental_dps", "ele_dps", "eleDps", "elemental_damage"]) {
                                push_unique_affix(&mut item_affixes, "Elemental Damage");
                            }
                        }
                    }

                    // Shield / Buckler base metadata implies Block Chance; Sceptre base implies Spirit
                    if let Some(base) = item_obj.get("base").and_then(|v| v.as_str()) {
                        if norm_slot == "Weapon 2"
                            && (base.contains("/Shields/") || base.contains("/Bucklers/"))
                        {
                            push_unique_affix(&mut item_affixes, "Block Chance");
                        }
                        if contains_ascii_ci(base, "sceptre") {
                            push_unique_affix(&mut item_affixes, "Spirit");
                        }
                    }

                    // Extract explicit + implicit + fractured + enchant stats (skipping <= 0 downsides)
                    if let Some(stats_obj) = item_obj.get("stats").and_then(|v| v.as_object()) {
                        for bucket in ["explicit", "implicit", "fractured", "enchant"] {
                            if let Some(bmap) = stats_obj.get(bucket).and_then(|v| v.as_object()) {
                                for (stat_key, stat_val) in bmap {
                                    if maxroll_stat_value_non_positive(stat_val) {
                                        continue;
                                    }
                                    let (tags, len) = humanize_maxroll_stat_keys(stat_key);
                                    for &human in &tags[..len] {
                                        push_unique_affix(&mut item_affixes, human);
                                    }
                                }
                            }
                        }
                    }

                    if norm_slot == "Ring" {
                        if !item_affixes.is_empty() {
                            ring_affix_lists.push(item_affixes);
                        }
                    } else {
                        let entry = slot_affixes.entry(norm_slot).or_default();
                        for tag in item_affixes {
                            push_unique_affix(entry, &tag);
                        }
                    }
                }
            }
        }

        if !ring_affix_lists.is_empty() {
            let merged_rings = merge_ring_affixes(&ring_affix_lists, &slot_affixes);
            if !merged_rings.is_empty() {
                slot_affixes.insert("Ring".to_string(), merged_rings);
            }
        }

        stages.push(ParsedGuideStage {
            name,
            min_level,
            max_level,
            passive_order,
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        });
    }

    Ok(ParsedGuide {
        title,
        provider: "Maxroll".to_string(),
        source_url: orig_url.to_string(),
        stages,
    })
}

fn fetch_maxroll_guide(
    parsed_url: &ParsedAllowedUrl,
    orig_url: &str,
) -> Result<ParsedGuide, HttpClientError> {
    let planner_id = extract_maxroll_planner_id(parsed_url)?;
    let api_url = format!("https://planners.maxroll.gg/profiles/poe2/{planner_id}");
    let (code, body) = http_get(&api_url, &[])?;
    if code != 200 {
        return Err(HttpClientError::HttpStatus {
            status: code,
            detail: format!("Failed to fetch Maxroll planner {planner_id} (HTTP {code})"),
        });
    }
    let outer: Value = serde_json::from_str(&body)?;
    parse_maxroll_planner_json(&outer, orig_url)
}

#[derive(Deserialize)]
struct TreeJsonNodeDto {
    #[serde(default)]
    skill: Option<i64>,
    #[serde(default, rename = "stringId")]
    string_id: Option<String>,
}

#[derive(Deserialize)]
struct TreeJsonDto {
    #[serde(default)]
    nodes: HashMap<String, TreeJsonNodeDto>,
}

fn load_pob_tree_string_ids_from_dir(tree_root: &Path) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(tree_root) else {
        return map;
    };

    let mut best: Option<((u32, u32, u32), String, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let tree_json = path.join("tree.json");
        if !tree_json.is_file() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        let mut parts = dir_name.split(['_', '.']);
        let maj = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let min = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let ver = (maj, min, patch);
        if best
            .as_ref()
            .is_none_or(|(bv, bn, _)| (ver, dir_name.as_str()) > (*bv, bn.as_str()))
        {
            best = Some((ver, dir_name, tree_json));
        }
    }

    let Some((_, _, tree_json)) = best else {
        return map;
    };
    let Ok(raw) = fs::read_to_string(&tree_json) else {
        return map;
    };
    let Ok(parsed) = serde_json::from_str::<TreeJsonDto>(&raw) else {
        return map;
    };
    map.reserve(parsed.nodes.len());
    for (k, node) in parsed.nodes {
        if let Some(sid) = node.string_id {
            let skill_id = node.skill.or_else(|| k.parse::<i64>().ok());
            if let Some(id) = skill_id {
                map.insert(sid.to_ascii_lowercase(), id);
            }
        }
    }
    map
}

fn pob_tree_string_ids() -> HashMap<String, i64> {
    let cfg = crate::config::AppConfig::try_load()
        .map(|(c, _)| c)
        .unwrap_or_default();
    let tree_root = cfg.resolve_pob_dir().join("TreeData");
    load_pob_tree_string_ids_from_dir(&tree_root)
}

fn normalize_poe2_build_slot(slot: &str) -> Option<&'static str> {
    let norm = match slot {
        "Helm" | "Helm1" | "Helmet" => "Helmet",
        "BodyArmour" | "BodyArmour1" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" | "Weapon2" => "Weapon 1",
        "Weapon 2" | "Offhand" | "Offhand1" | "Offhand2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring3" | "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Amulet" | "Amulet1" => "Amulet",
        "Belt" | "Belt1" => "Belt",
        "Gloves" | "Gloves1" => "Gloves",
        "Boots" | "Boots1" => "Boots",
        s if s.starts_with("Jewel") => "Jewel",
        _ => return None,
    };
    Some(norm)
}

fn strip_numbered_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < bytes.len() && matches!(bytes[i], b'.' | b')' | b':') {
        return trimmed[i + 1..].trim();
    }
    // Strip markdown bullet `- ` ONLY when followed by whitespace so negative mods like
    // `-15% to Fire Resistance` keep their leading minus sign and are caught as downsides!
    if let Some(rest) = trimmed.strip_prefix('-') {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim();
        }
        return trimmed;
    }
    trimmed.trim_start_matches(['*', '•']).trim()
}

fn humanize_shorthand_affix(clean_lower: &str, out: &mut Vec<&'static str>) {
    let push_once = |out: &mut Vec<&'static str>, tag: &'static str| {
        if !out.contains(&tag) {
            out.push(tag);
        }
    };
    if has_word(clean_lower, "hp")
        || clean_lower.contains("flat life")
        || (has_word(clean_lower, "life")
            && !clean_lower.contains("leech")
            && !clean_lower.contains("regen")
            && !clean_lower.contains("on hit")
            && !clean_lower.contains("on kill"))
    {
        push_once(out, "Maximum Life");
    }
    if has_word(clean_lower, "ms")
        || clean_lower.contains("move speed")
        || clean_lower.contains("movespeed")
    {
        push_once(out, "Movement Speed");
    }
    let is_short_as_token = clean_lower
        .split([',', '/', '|', ';', '+', '&'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .any(|part| part.split_whitespace().count() <= 2 && has_word(part, "as"));
    if is_short_as_token
        || has_word(clean_lower, "ias")
        || clean_lower.contains("atk spd")
        || clean_lower.contains("atk speed")
    {
        push_once(out, "Attack Speed");
    }
    if has_word(clean_lower, "cs") || clean_lower.contains("cast spd") {
        push_once(out, "Cast Speed");
    }
    if clean_lower.contains("fire res") {
        push_once(out, "Fire Resistance");
    }
    if clean_lower.contains("cold res") {
        push_once(out, "Cold Resistance");
    }
    if clean_lower.contains("light res") || clean_lower.contains("lightning res") {
        push_once(out, "Lightning Resistance");
    }
    if clean_lower.contains("chaos res") {
        push_once(out, "Chaos Resistance");
    }
    if clean_lower.contains("ele res")
        || clean_lower.contains("all res")
        || has_word(clean_lower, "res")
        || has_word(clean_lower, "resists")
        || has_word(clean_lower, "resistances")
    {
        let has_specific = clean_lower.contains("fire res")
            || clean_lower.contains("cold res")
            || clean_lower.contains("light res")
            || clean_lower.contains("lightning res")
            || clean_lower.contains("chaos res");
        if !has_specific || clean_lower.contains("ele res") || clean_lower.contains("all res") {
            push_once(out, "Elemental Resistances");
        }
    }
    if has_word(clean_lower, "es") {
        push_once(out, "Energy Shield");
    }
    if has_word(clean_lower, "ev") || has_word(clean_lower, "eva") {
        push_once(out, "Evasion");
    }
    if has_word(clean_lower, "ar") || has_word(clean_lower, "armor") {
        push_once(out, "Armour");
    }
    if clean_lower.contains("crit chance") || has_word(clean_lower, "cc") {
        push_once(out, "Critical Chance");
    }
    if clean_lower.contains("crit multi")
        || clean_lower.contains("crit dmg")
        || clean_lower.contains("crit damage")
    {
        push_once(out, "Critical Damage");
    }
    if has_word(clean_lower, "pdps") || clean_lower.contains("phys dmg") {
        push_once(out, "Physical Damage");
    }
    if has_word(clean_lower, "edps") || clean_lower.contains("ele dmg") {
        push_once(out, "Elemental Damage");
    }
    if has_word(clean_lower, "dot") {
        push_once(out, "Damage over Time");
    }
    if has_word(clean_lower, "cdr") {
        push_once(out, "Cooldown Recovery");
    }
    if has_word(clean_lower, "str") {
        push_once(out, "Strength");
    }
    if has_word(clean_lower, "dex") {
        push_once(out, "Dexterity");
    }
    if has_word(clean_lower, "int") {
        push_once(out, "Intelligence");
    }
    if has_word(clean_lower, "attr") || has_word(clean_lower, "attrs") {
        push_once(out, "All Attributes");
    }
    if has_word(clean_lower, "mf") || has_word(clean_lower, "iir") || has_word(clean_lower, "rarity") {
        push_once(out, "Item Rarity");
    }
    if clean_lower.contains("+skills")
        || clean_lower.contains("+skill")
        || clean_lower.contains("+gem")
    {
        push_once(out, classify_skill_level_tag(clean_lower));
    }
}

fn push_build_line_affixes(line: &str, low_buf: &mut String, entry: &mut Vec<String>) {
    let clean = strip_numbered_prefix(line);
    if clean.is_empty() || clean.starts_with('-') || clean.starts_with('{') {
        return;
    }
    lowercase_into(clean, low_buf);
    if crate::affix::is_downside_mod(low_buf) {
        return;
    }
    let (tags, len) = humanize_pob_mod_lower_stack(low_buf);
    for &human in &tags[..len] {
        push_unique_affix(entry, human);
    }
    if len == 0 {
        let mut shorthands = Vec::new();
        humanize_shorthand_affix(low_buf, &mut shorthands);
        for human in shorthands {
            push_unique_affix(entry, human);
        }
    }
}

fn extract_poe2_build_item_obj_affixes(
    obj: &Value,
    norm_slot: &str,
    low_buf: &mut String,
    entry: &mut Vec<String>,
) {
    if obj
        .get("rarity")
        .and_then(|v| v.as_str())
        .is_some_and(|r| r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic"))
        && let Some(uname) = obj
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        push_unique_affix(entry, &format!("Unique: {uname}"));
    }

    if obj
        .get("base_type")
        .or_else(|| obj.get("base"))
        .and_then(|v| v.as_str())
        .is_some_and(|b| contains_ascii_ci(b, "sceptre"))
    {
        push_unique_affix(entry, "Spirit");
    }

    if let Some(props) = obj.get("properties").and_then(|v| v.as_object()) {
        if prop_positive(props, &["armour", "armor"]) {
            push_unique_affix(entry, "Armour");
        }
        if prop_positive(props, &["evasion", "evasion_rating", "evasionRating"]) {
            push_unique_affix(entry, "Evasion");
        }
        if prop_positive(props, &["energy_shield", "energyShield", "es"]) {
            push_unique_affix(entry, "Energy Shield");
        }
        if prop_positive(props, &["block", "block_chance", "blockChance"]) {
            push_unique_affix(entry, "Block Chance");
        }
        if prop_positive(props, &["spirit"]) {
            push_unique_affix(entry, "Spirit");
        }
        if norm_slot == "Weapon 1" || norm_slot == "Weapon 2" {
            if prop_positive(props, &["physical_dps", "phys_dps", "physDps"]) {
                push_unique_affix(entry, "Physical Damage");
            }
            if prop_positive(props, &["elemental_dps", "ele_dps", "eleDps"]) {
                push_unique_affix(entry, "Elemental Damage");
            }
        }
    }

    for key in [
        "explicit_mods",
        "implicit_mods",
        "fractured_mods",
        "enchant_mods",
        "crafted_mods",
        "mods",
        "affixes",
        "stats",
    ] {
        if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_build_line_affixes(s, low_buf, entry);
                } else if let Some(mobj) = item.as_object() {
                    if let Some(txt) = mobj
                        .get("text")
                        .or_else(|| mobj.get("mod"))
                        .or_else(|| mobj.get("description"))
                        .or_else(|| mobj.get("label"))
                        .and_then(|v| v.as_str())
                    {
                        push_build_line_affixes(txt, low_buf, entry);
                    } else if let Some(stat_id) = mobj
                        .get("stat")
                        .or_else(|| mobj.get("id"))
                        .and_then(|v| v.as_str())
                    {
                        if mobj
                            .get("value")
                            .is_some_and(maxroll_stat_value_non_positive)
                        {
                            continue;
                        }
                        let (tags, len) = humanize_maxroll_stat_keys(stat_id);
                        for &human in &tags[..len] {
                            push_unique_affix(entry, human);
                        }
                    }
                }
            }
        } else if let Some(map) = obj.get(key).and_then(|v| v.as_object()) {
            for (stat_key, stat_val) in map {
                if maxroll_stat_value_non_positive(stat_val) {
                    continue;
                }
                let (tags, len) = humanize_maxroll_stat_keys(stat_key);
                for &human in &tags[..len] {
                    push_unique_affix(entry, human);
                }
            }
        }
    }
}

fn extract_poe2_build_slot_affixes(val: &Value) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let mut ring_lists: Vec<Vec<String>> = Vec::new();
    let Some(slots) = val.get("inventory_slots").and_then(|v| v.as_array()) else {
        return slot_affixes;
    };
    let has_primary_weapon = slots.iter().any(|s| {
        s.get("inventory_id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| matches!(id, "Weapon" | "Weapon1" | "Weapon 1"))
    });
    let has_primary_offhand = slots.iter().any(|s| {
        s.get("inventory_id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| matches!(id, "Offhand" | "Offhand1" | "Weapon 2"))
    });
    let mut low_buf = String::with_capacity(128);
    for slot in slots {
        let Some(inv_id) = slot.get("inventory_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if (inv_id == "Weapon2" && has_primary_weapon)
            || (inv_id == "Offhand2" && has_primary_offhand)
        {
            continue;
        }
        let Some(norm_slot) = normalize_poe2_build_slot(inv_id) else {
            continue;
        };
        let mut item_affixes: Vec<String> = Vec::new();
        if let Some(item_obj) = slot.get("item") {
            extract_poe2_build_item_obj_affixes(item_obj, norm_slot, &mut low_buf, &mut item_affixes);
        }
        extract_poe2_build_item_obj_affixes(slot, norm_slot, &mut low_buf, &mut item_affixes);
        if let Some(text) = slot.get("additional_text").and_then(|v| v.as_str()) {
            for raw_line in text.lines() {
                push_build_line_affixes(raw_line, &mut low_buf, &mut item_affixes);
            }
        }

        if norm_slot == "Ring" {
            if !item_affixes.is_empty() {
                ring_lists.push(item_affixes);
            }
        } else if !item_affixes.is_empty() {
            let entry = slot_affixes.entry(norm_slot.to_string()).or_default();
            for tag in item_affixes {
                push_unique_affix(entry, &tag);
            }
        }
    }
    if !ring_lists.is_empty() {
        let merged = merge_ring_affixes(&ring_lists, &slot_affixes);
        if !merged.is_empty() {
            slot_affixes.insert("Ring".to_string(), merged);
        }
    }
    slot_affixes
}

fn poe2_build_stage_rank_and_levels(name: &str) -> (u8, i64, i64) {
    let low = name.to_lowercase();
    if low.contains("cruel") {
        if low.contains("act 1-3") || low.contains("acts 1-3") {
            (4, 43, 64)
        } else if low.contains("act 1") || low.contains("act1") {
            (4, 43, 52)
        } else if low.contains("act 2") || low.contains("act2") {
            (5, 53, 58)
        } else if low.contains("act 3")
            || low.contains("act3")
            || low.contains("act 6")
            || low.contains("act6")
        {
            (6, 59, 64)
        } else {
            (6, 43, 64)
        }
    } else if low.contains("act 1") || low.contains("act1") {
        (1, 1, 15)
    } else if low.contains("act 2") || low.contains("act2") {
        (2, 16, 28)
    } else if low.contains("act 3") || low.contains("act3") {
        (3, 29, 42)
    } else if low.contains("act 4") || low.contains("act4") {
        (4, 43, 52)
    } else if low.contains("act 5") || low.contains("act5") {
        (5, 53, 58)
    } else if low.contains("act 6") || low.contains("act6") {
        (6, 59, 64)
    } else if low.contains("early endgame") || low.contains("pre ") || low.contains("starter") {
        (7, 65, 74)
    } else if low.contains("swap") {
        (8, 75, 82)
    } else if low.contains("mid") {
        (9, 83, 90)
    } else if low.contains("high") || low.contains("pinnacle") || low.contains("uber") {
        (10, 91, 100)
    } else if low.contains("endgame") {
        (9, 65, 100)
    } else {
        (50, 1, 100)
    }
}

fn parse_poe2_build_stage_with_map(
    raw: &str,
    string_ids: &HashMap<String, i64>,
    compact_stage_name: bool,
) -> Result<(String, u8, ParsedGuideStage), HttpClientError> {
    let val: Value = serde_json::from_str(raw)?;
    let full_name = val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("PoE 2 Build File")
        .trim()
        .to_string();

    let stage_name = if compact_stage_name {
        full_name
            .split_once(" - ")
            .map(|(left, _)| left.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| full_name.clone())
    } else {
        full_name.clone()
    };

    let mut passive_order = Vec::new();
    let mut seen_passives = HashSet::new();
    if let Some(arr) = val.get("passives").and_then(|v| v.as_array()) {
        for p in arr {
            let resolved = p
                .as_i64()
                .or_else(|| p.get("hash").and_then(|v| v.as_i64()))
                .or_else(|| {
                    p.get("id")
                        .and_then(|v| v.as_str())
                        .and_then(|sid| string_ids.get(&sid.to_ascii_lowercase()).copied())
                });
            if let Some(id) = resolved
                && seen_passives.insert(id)
            {
                passive_order.push(id);
            }
        }
    }

    let mut skill_groups = Vec::new();
    if let Some(arr) = val.get("skills").and_then(|v| v.as_array()) {
        for grp in arr {
            let active = grp
                .get("id")
                .or_else(|| grp.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let supports: Vec<String> = grp
                .get("support_skills")
                .or_else(|| grp.get("supports"))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str()
                                .or_else(|| x.get("id").and_then(|y| y.as_str()))
                                .or_else(|| x.get("name").and_then(|y| y.as_str()))
                        })
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            if !active.is_empty() {
                skill_groups.push(ParsedGuideSkillGroup {
                    active_id: active,
                    support_ids: supports,
                });
            }
        }
    }

    let slot_affixes = extract_poe2_build_slot_affixes(&val);
    let (rank, min_level, max_level) = poe2_build_stage_rank_and_levels(&full_name);

    Ok((
        full_name,
        rank,
        ParsedGuideStage {
            name: stage_name,
            min_level,
            max_level,
            passive_order,
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        },
    ))
}

fn parse_poe2_build_file(raw: &str, src: &str) -> Result<ParsedGuide, HttpClientError> {
    let string_ids = pob_tree_string_ids();
    let (title, _, stage) = parse_poe2_build_stage_with_map(raw, &string_ids, false)?;
    Ok(ParsedGuide {
        title,
        provider: "PoE2 .build".to_string(),
        source_url: src.to_string(),
        stages: vec![stage],
    })
}

fn parse_poe2_build_dir_with_map(
    dir: &Path,
    src: &str,
    string_ids: &HashMap<String, i64>,
) -> Result<ParsedGuide, HttpClientError> {
    let mut parsed_stages: Vec<(u8, usize, String, ParsedGuideStage)> = Vec::new();
    let mut guide_title: Option<String> = None;

    for entry in fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_build = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("build"));
        if !is_build {
            continue;
        }
        let Some(raw) = read_local_guide_file(&path)? else {
            continue;
        };
        let (full_name, rank, stage) = parse_poe2_build_stage_with_map(&raw, string_ids, true)?;
        if guide_title.is_none()
            && let Some((_, right)) = full_name.split_once(" - ")
        {
            let cleaned = right.trim();
            if cleaned.len() >= 6 {
                guide_title = Some(cleaned.to_string());
            }
        }
        parsed_stages.push((rank, stage.passive_order.len(), full_name, stage));
    }

    if parsed_stages.is_empty() {
        return Err(HttpClientError::Parse(format!(
            "No .build files found in {}",
            dir.display()
        )));
    }

    parsed_stages.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let stages: Vec<ParsedGuideStage> = parsed_stages.into_iter().map(|(_, _, _, s)| s).collect();
    let title = guide_title.unwrap_or_else(|| {
        dir.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("PoE 2 Build Guide")
            .to_string()
    });

    Ok(ParsedGuide {
        title,
        provider: "PoE2 .build".to_string(),
        source_url: src.to_string(),
        stages,
    })
}

fn parse_poe2_build_dir(dir: &Path, src: &str) -> Result<ParsedGuide, HttpClientError> {
    let string_ids = pob_tree_string_ids();
    parse_poe2_build_dir_with_map(dir, src, &string_ids)
}

fn xml_unescape_cow<'a>(s: &'a str) -> Cow<'a, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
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
        } else if let Some(tail) = after.strip_prefix("&#39;") {
            out.push('\'');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&#x27;") {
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
    Cow::Owned(out)
}

/// Parses an XML attribute from an opening tag header with strict attribute-name boundaries
/// (so `id=` never matches `guid=`, and quoted values are skipped cleanly) and XML-unescapes it,
/// borrowing zero-copy when no XML `&` entities are present.
fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<Cow<'a, str>> {
    let bytes = tag.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let prev_i = i;
        while i < len
            && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/' || bytes[i] == b'<')
        {
            i += 1;
        }
        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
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
                        return Some(xml_unescape_cow(val));
                    }
                }
            }
        } else if i < len && bytes[i] == b'>' {
            i += 1;
        }
        if i == prev_i {
            i += 1;
        }
    }
    None
}

#[inline]
fn fast_is_property_line(trimmed: &str) -> bool {
    let Some(&b0) = trimmed.as_bytes().first() else {
        return true;
    };
    if (b0 == b'+' || b0.is_ascii_digit()) && !trimmed.ends_with(':') {
        return false;
    }
    if b0 == b'-' && !trimmed.starts_with("---") && !trimmed.contains(':') {
        return false;
    }
    // Zero-alloc fast checks for the most common PoB XML item property lines
    const PROP_PREFIXES: &[&str] = &[
        "Armour:",
        "Evasion",
        "Energy Shield:",
        "EnergyShield:",
        "Chance to Block:",
        "Block Chance:",
        "Block:",
        "Item Level:",
        "Quality:",
        "Sockets:",
        "Spirit:",
        "Physical Damage:",
        "Elemental Damage:",
        "Attacks per Second:",
        "Critical Hit Chance:",
        "Requirements:",
        "Requires ",
        "Rune:",
        "Charm Slots:",
        "ArmourData:",
        "Radius:",
        "Limited to:",
        "Note:",
    ];
    if PROP_PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
        return true;
    }
    crate::affix::is_property_line(trimmed)
}

#[inline]
fn is_pob_xml_meta_line(line: &str) -> bool {
    if !line.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "prefix:",
        "suffix:",
        "variant:",
        "selected variant:",
        "selected alt variant",
        "has alt variant:",
        "alt variant",
        "league:",
        "source:",
        "armourbasepercentile:",
        "evasionbasepercentile:",
        "energyshieldbasepercentile:",
        "wardbasepercentile:",
        "catalystquality:",
        "crafted:",
        "unique id:",
        "levelreq:",
        "implicits:",
    ];
    if PREFIXES.iter().any(|p| strip_ascii_prefix_ci(line, p).is_some()) {
        return true;
    }
    line.eq_ignore_ascii_case("fractured item")
        || line.eq_ignore_ascii_case("synthesised item")
        || line.eq_ignore_ascii_case("shaper item")
        || line.eq_ignore_ascii_case("elder item")
}

fn looks_like_item_mod_line(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('+')
        || t.starts_with('-')
        || t.starts_with('{')
        || t.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
        || t.contains('%')
}

fn parse_active_weapon_set(item_set_hdr: Option<&str>, items_hdr: &str) -> u8 {
    let from_hdr = |hdr: &str| -> Option<u8> {
        if let Some(ws) = extract_xml_attr(hdr, "weaponSet") {
            match ws.trim() {
                "2" => return Some(2),
                "3" => return Some(3),
                "1" => return Some(1),
                _ => {}
            }
        }
        if let Some(use_second) = extract_xml_attr(hdr, "useSecondWeaponSet") {
            let trimmed = use_second.trim();
            if trimmed.eq_ignore_ascii_case("true") {
                return Some(2);
            }
            if trimmed.eq_ignore_ascii_case("false") {
                return Some(1);
            }
        }
        None
    };
    item_set_hdr
        .and_then(from_hdr)
        .or_else(|| from_hdr(items_hdr))
        .unwrap_or(1)
}

fn pob_xml_property_tag(line: &str) -> Option<&'static str> {
    let (key, val) = line.split_once(':')?;
    let v = val.trim_start();
    let num_len = v
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    let num = v[..num_len].parse::<f64>().unwrap_or(0.0);
    if num <= 0.0 {
        return None;
    }
    let k = key.trim();
    if k.eq_ignore_ascii_case("armour") {
        Some("Armour")
    } else if k.eq_ignore_ascii_case("evasion") || k.eq_ignore_ascii_case("evasion rating") {
        Some("Evasion")
    } else if k.eq_ignore_ascii_case("energy shield") || k.eq_ignore_ascii_case("energyshield") {
        Some("Energy Shield")
    } else if k.eq_ignore_ascii_case("chance to block")
        || k.eq_ignore_ascii_case("block chance")
        || k.eq_ignore_ascii_case("block")
    {
        Some("Block Chance")
    } else if k.eq_ignore_ascii_case("spirit") {
        Some("Spirit")
    } else {
        None
    }
}

struct PobItemSetParsed {
    title: String,
    slot_affixes: HashMap<String, Vec<String>>,
}

struct PobSkillSetParsed {
    title: String,
    skill_groups: Vec<ParsedGuideSkillGroup>,
}

fn parse_pob_xml_selected_variants(unescaped: &str) -> (Vec<u32>, bool) {
    let mut selected: Vec<u32> = Vec::new();
    let mut has_variant_decl = false;
    for raw_line in unescaped.lines() {
        let line = raw_line.trim();
        if strip_ascii_prefix_ci(line, "variant:").is_some() {
            has_variant_decl = true;
            continue;
        }
        let val_opt = strip_ascii_prefix_ci(line, "selected variant:")
            .or_else(|| strip_ascii_prefix_ci(line, "alt variant:"))
            .or_else(|| {
                if strip_ascii_prefix_ci(line, "selected alt variant").is_some()
                    || strip_ascii_prefix_ci(line, "alt variant ").is_some()
                {
                    line.split_once(':').map(|(_, v)| v)
                } else {
                    None
                }
            });
        if let Some(v) = val_opt
            && let Ok(n) = v.trim().parse::<u32>()
            && n > 0
            && !selected.contains(&n)
        {
            selected.push(n);
        }
    }
    (selected, has_variant_decl)
}

fn pob_xml_line_matches_variants(line: &str, selected: &[u32], has_variant_decl: bool) -> bool {
    let mut rest = line;
    while rest.starts_with('{') {
        let Some((tag, after)) = rest[1..].split_once('}') else {
            break;
        };
        if let Some(var_list) = strip_ascii_prefix_ci(tag.trim(), "variant:") {
            let mut matched = false;
            for part in var_list.split(',') {
                if let Ok(v) = part.trim().parse::<u32>() {
                    if selected.is_empty() {
                        if !has_variant_decl || v == 1 {
                            matched = true;
                            break;
                        }
                    } else if selected.contains(&v) {
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                return false;
            }
        }
        rest = after.trim_start();
    }
    true
}

fn extract_pob_xml_slot_scope_affixes(
    slot_scope: &str,
    items_by_id: &HashMap<Cow<'_, str>, &str>,
    active_weapon_set: u8,
) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let mut ring_lists: Vec<Vec<String>> = Vec::new();
    let mut low_buf = String::with_capacity(96);

    for chunk in slot_scope.split("<Slot ").skip(1) {
        let stag = chunk.split_once('>').map(|(a, _)| a).unwrap_or(chunk);
        let Some(slot_name_cow) = extract_xml_attr(stag, "name") else {
            continue;
        };
        let slot_name = slot_name_cow.as_ref();
        let is_weapon_slot = matches!(
            slot_name,
            "Weapon 1"
                | "Weapon 2"
                | "Weapon 1 Swap"
                | "Weapon 2 Swap"
                | "Weapon 1 Set 3"
                | "Weapon 2 Set 3"
        );
        if is_weapon_slot {
            let active_weapon_match = match active_weapon_set {
                2 => matches!(slot_name, "Weapon 1 Swap" | "Weapon 2 Swap"),
                3 => matches!(slot_name, "Weapon 1 Set 3" | "Weapon 2 Set 3"),
                _ => matches!(slot_name, "Weapon 1" | "Weapon 2"),
            };
            if !active_weapon_match {
                continue;
            }
        } else if slot_name.contains("Flask")
            || slot_name.contains("Charm")
            || slot_name.contains("Swap")
            || slot_name.contains("Set 3")
            || slot_name.contains("Socket")
            || slot_name.starts_with("Jewel")
        {
            continue;
        }
        let Some(item_id) = extract_xml_attr(stag, "itemId") else {
            continue;
        };
        if item_id == "0" || item_id.is_empty() {
            continue;
        }
        let Some(&raw_item) = items_by_id.get(item_id.as_ref()) else {
            continue;
        };

        let norm_slot = normalize_pob_slot_str(slot_name);
        let mut item_affixes: Vec<String> = Vec::new();

        let unescaped = xml_unescape_cow(raw_item);
        let (selected_variants, has_variant_decl) = parse_pob_xml_selected_variants(&unescaped);
        let mut iter = unescaped
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .peekable();
        let mut is_unique = false;
        let mut name_line: Option<&str> = None;
        let mut base_line: Option<&str> = None;

        // Fast-path: 99.9% of PoB XML items start directly with `Rarity:` on the first non-empty line.
        let saw_rarity = iter.peek().is_some_and(|l| l.starts_with("Rarity:"))
            || unescaped.lines().any(|l| l.trim_start().starts_with("Rarity:"));
        if saw_rarity {
            while let Some(line) = iter.next() {
                if let Some(r) = line.strip_prefix("Rarity:") {
                    let r_t = r.trim();
                    let is_u =
                        r_t.eq_ignore_ascii_case("unique") || r_t.eq_ignore_ascii_case("relic");
                    let expected_titles = if is_u || r_t.eq_ignore_ascii_case("rare") {
                        2usize
                    } else {
                        1usize
                    };
                    if is_u && let Some(&next) = iter.peek() {
                        is_unique = true;
                        name_line = Some(next);
                    }
                    for _ in 0..expected_titles {
                        if let Some(&cand) = iter.peek()
                            && !cand.contains(':')
                            && !looks_like_item_mod_line(cand)
                        {
                            base_line = iter.next();
                        } else {
                            break;
                        }
                    }
                    break;
                }
            }
        }
        if is_unique
            && let Some(uname) = name_line
        {
            push_unique_affix(&mut item_affixes, &format!("Unique: {uname}"));
        }
        if let Some(base) = base_line
            && contains_ascii_ci(base, "sceptre")
        {
            push_unique_affix(&mut item_affixes, "Spirit");
        }

        for line in iter {
            if !pob_xml_line_matches_variants(line, &selected_variants, has_variant_decl) {
                continue;
            }
            // Strip leading PoB XML tag prefixes like "{tags:life}{range:0.5}"
            let mut clean = line;
            while clean.starts_with('{') {
                if let Some((_, rest)) = clean.split_once('}') {
                    clean = rest.trim();
                } else {
                    break;
                }
            }
            if clean.is_empty() || clean.starts_with('<') || is_pob_xml_meta_line(clean) {
                continue;
            }
            if let Some(prop_tag) = pob_xml_property_tag(clean) {
                push_unique_affix(&mut item_affixes, prop_tag);
                continue;
            }
            if fast_is_property_line(clean) {
                continue;
            }
            lowercase_into(clean, &mut low_buf);
            if crate::affix::is_downside_mod(&low_buf) {
                continue;
            }
            let (tags, tag_len) = humanize_pob_mod_lower_stack(&low_buf);
            for &human in &tags[..tag_len] {
                push_unique_affix(&mut item_affixes, human);
            }
        }

        if norm_slot == "Ring" {
            if !item_affixes.is_empty() {
                ring_lists.push(item_affixes);
            }
        } else if !item_affixes.is_empty() {
            let entry = slot_affixes.entry(norm_slot.to_string()).or_default();
            for tag in item_affixes {
                push_unique_affix(entry, &tag);
            }
        }
    }

    if !ring_lists.is_empty() {
        let merged = merge_ring_affixes(&ring_lists, &slot_affixes);
        if !merged.is_empty() {
            slot_affixes.insert("Ring".to_string(), merged);
        }
    }
    slot_affixes.shrink_to_fit();
    for v in slot_affixes.values_mut() {
        v.shrink_to_fit();
    }
    slot_affixes
}

fn extract_pob_xml_item_sets(xml: &str) -> (Vec<PobItemSetParsed>, usize) {
    let Some((_, items_part)) = xml.split_once("<Items") else {
        return (Vec::new(), 0);
    };
    let items_sec = items_part
        .split_once("</Items>")
        .map(|(a, _)| a)
        .unwrap_or(items_part);
    let items_hdr = items_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
    let active_set_id = extract_xml_attr(items_hdr, "activeItemSet").unwrap_or(Cow::Borrowed("1"));

    let mut items_by_id: HashMap<Cow<'_, str>, &str> = HashMap::with_capacity(24);
    for chunk in items_sec.split("<Item ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let Some(id) = extract_xml_attr(hdr, "id") else {
            continue;
        };
        let body = rest.split_once("</Item>").map(|(a, _)| a).unwrap_or(rest);
        items_by_id.insert(id, body);
    }
    if items_by_id.is_empty() {
        return (Vec::new(), 0);
    }

    let mut sets = Vec::new();
    let mut active_idx: Option<usize> = None;
    for chunk in items_sec.split("<ItemSet ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let body = rest.split_once("</ItemSet>").map(|(a, _)| a).unwrap_or(rest);
        let id = extract_xml_attr(hdr, "id")
            .map(Cow::into_owned)
            .unwrap_or_else(|| (sets.len() + 1).to_string());
        let title = extract_xml_attr(hdr, "title")
            .map(Cow::into_owned)
            .unwrap_or_default();
        let active_ws = parse_active_weapon_set(Some(hdr), items_hdr);
        let slot_affixes = extract_pob_xml_slot_scope_affixes(body, &items_by_id, active_ws);
        if id == active_set_id.as_ref() {
            active_idx = Some(sets.len());
        }
        sets.push(PobItemSetParsed {
            title,
            slot_affixes,
        });
    }

    if sets.is_empty() {
        let active_ws = parse_active_weapon_set(None, items_hdr);
        let slot_affixes = extract_pob_xml_slot_scope_affixes(items_sec, &items_by_id, active_ws);
        sets.push(PobItemSetParsed {
            title: String::new(),
            slot_affixes,
        });
    }
    (sets, active_idx.unwrap_or(0))
}

#[cfg(test)]
fn extract_pob_xml_slot_affixes(xml: &str) -> HashMap<String, Vec<String>> {
    let (mut sets, active_idx) = extract_pob_xml_item_sets(xml);
    if active_idx < sets.len() {
        sets.swap_remove(active_idx).slot_affixes
    } else {
        HashMap::new()
    }
}

fn parse_pob_skill_scope(skill_scope: &str) -> Vec<ParsedGuideSkillGroup> {
    let mut skill_groups = Vec::new();
    for chunk in skill_scope.split("<Skill ").skip(1) {
        let Some((skill_tag, rest)) = chunk.split_once('>') else {
            continue;
        };
        if skill_tag.trim_end().ends_with('/') {
            continue;
        }
        // Check enabled="false" ONLY on the opening <Skill ...> tag, not inner <Gem/> elements!
        if extract_xml_attr(skill_tag, "enabled").as_deref() == Some("false") {
            continue;
        }
        let skill_body = rest.split_once("</Skill>").map(|(a, _)| a).unwrap_or(rest);
        let mut active = String::new();
        let mut supports = Vec::new();
        for gem_chunk in skill_body.split("<Gem ").skip(1) {
            let gtag = gem_chunk
                .split_once('>')
                .map(|(a, _)| a)
                .unwrap_or(gem_chunk);
            if extract_xml_attr(gtag, "enabled").as_deref() == Some("false") {
                continue;
            }
            let Some(gname) = extract_xml_attr(gtag, "nameSpec")
                .or_else(|| extract_xml_attr(gtag, "gemId"))
            else {
                continue;
            };
            if gname.is_empty() {
                continue;
            }
            let is_sup = gtag.contains("SupportGem") || gname.ends_with("Support");
            if active.is_empty() && !is_sup {
                active = gname.into_owned();
            } else {
                supports.push(gname.into_owned());
            }
        }
        if !active.is_empty() {
            skill_groups.push(ParsedGuideSkillGroup {
                active_id: active,
                support_ids: supports,
            });
        }
    }
    skill_groups.shrink_to_fit();
    skill_groups
}

fn extract_pob_xml_skill_sets(xml: &str) -> (Vec<PobSkillSetParsed>, usize) {
    let Some((_, skills_part)) = xml.split_once("<Skills") else {
        return (Vec::new(), 0);
    };
    let skills_sec = skills_part
        .split_once("</Skills>")
        .map(|(a, _)| a)
        .unwrap_or(skills_part);
    let skills_hdr = skills_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
    let active_set_id =
        extract_xml_attr(skills_hdr, "activeSkillSet").unwrap_or(Cow::Borrowed("1"));

    let mut sets = Vec::new();
    let mut active_idx: Option<usize> = None;
    for chunk in skills_sec.split("<SkillSet ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let body = rest
            .split_once("</SkillSet>")
            .map(|(a, _)| a)
            .unwrap_or(rest);
        let id = extract_xml_attr(hdr, "id")
            .map(Cow::into_owned)
            .unwrap_or_else(|| (sets.len() + 1).to_string());
        let title = extract_xml_attr(hdr, "title")
            .map(Cow::into_owned)
            .unwrap_or_default();
        let skill_groups = parse_pob_skill_scope(body);
        if id == active_set_id.as_ref() {
            active_idx = Some(sets.len());
        }
        sets.push(PobSkillSetParsed {
            title,
            skill_groups,
        });
    }

    if sets.is_empty() {
        sets.push(PobSkillSetParsed {
            title: String::new(),
            skill_groups: parse_pob_skill_scope(skills_sec),
        });
    }
    (sets, active_idx.unwrap_or(0))
}

fn normalize_stage_match_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Pairs a `<Spec>` stage to its corresponding `<ItemSet>` or `<SkillSet>`:
/// 1. Exact normalized title match
/// 2. Unique substring title match (either direction, min 3 chars)
/// 3. Positional index match when set count aligns with spec count
/// 4. Fallback to the active set index
fn pick_matching_set_index(
    spec_title: &str,
    spec_idx: usize,
    total_specs: usize,
    set_titles: &[&str],
    active_set_idx: usize,
) -> Option<usize> {
    if set_titles.is_empty() {
        return None;
    }
    if set_titles.len() == 1 {
        return Some(0);
    }
    let spec_key = normalize_stage_match_key(spec_title);
    if !spec_key.is_empty() {
        // 1. Exact normalized title match
        if let Some(i) = set_titles
            .iter()
            .position(|t| !t.is_empty() && normalize_stage_match_key(t) == spec_key)
        {
            return Some(i);
        }
        // 2. Unique substring match
        if spec_key.len() >= 3 {
            let sub_matches: Vec<usize> = set_titles
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    let tk = normalize_stage_match_key(t);
                    (tk.len() >= 3 && (tk.contains(&spec_key) || spec_key.contains(&tk)))
                        .then_some(i)
                })
                .collect();
            if sub_matches.len() == 1 {
                return Some(sub_matches[0]);
            }
        }
    }
    // 3. Matching index when counts align
    if set_titles.len() == total_specs && spec_idx < set_titles.len() {
        return Some(spec_idx);
    }
    // 4. Fallback to active set
    Some(active_set_idx.min(set_titles.len() - 1))
}

fn strip_pob_color_codes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'^' && i + 1 < len {
            let next = bytes[i + 1];
            if (next == b'x' || next == b'X')
                && i + 7 < len
                && bytes[i + 2..i + 8].iter().all(u8::is_ascii_hexdigit)
            {
                i += 8;
                continue;
            }
            if next.is_ascii_digit() {
                i += 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_pob_xml_notes(xml: &str) -> Vec<String> {
    let Some((_, after_open)) = xml.split_once("<Notes") else {
        return Vec::new();
    };
    let Some((hdr, rest)) = after_open.split_once('>') else {
        return Vec::new();
    };
    if hdr.trim_end().ends_with('/') {
        return Vec::new();
    }
    let body = rest.split_once("</Notes>").map(|(a, _)| a).unwrap_or(rest);
    let unescaped = xml_unescape_cow(body);
    let mut notes = Vec::new();
    for raw_line in unescaped.lines() {
        let stripped = strip_pob_color_codes(raw_line);
        let trimmed = stripped.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|c| matches!(c, '-' | '=' | '_' | '*' | '~' | ' '))
        {
            continue;
        }
        let concise: String = if trimmed.chars().count() > 180 {
            let mut s: String = trimmed.chars().take(179).collect();
            s.push('…');
            s
        } else {
            trimmed.to_string()
        };
        notes.push(concise);
        if notes.len() >= 20 {
            break;
        }
    }
    notes
}

pub fn parse_pob_xml_guide(
    xml: &str,
    src: &str,
    provider: &str,
) -> Result<ParsedGuide, HttpClientError> {
    let build_hdr = xml
        .split_once("<Build ")
        .and_then(|(_, r)| r.split_once('>'))
        .map(|(h, _)| h)
        .unwrap_or(xml);
    let title = extract_xml_attr(build_hdr, "className")
        .map(|c| {
            let asc = extract_xml_attr(build_hdr, "ascendClassName");
            match asc.as_deref() {
                Some(a) if !a.is_empty() && a != "None" => format!("{c} ({a})"),
                _ => c.into_owned(),
            }
        })
        .unwrap_or_else(|| format!("{provider} Guide"));

    let (skill_sets, active_skill_idx) = extract_pob_xml_skill_sets(xml);
    let (item_sets, active_item_idx) = extract_pob_xml_item_sets(xml);
    let xml_notes = extract_pob_xml_notes(xml);

    let skill_titles: Vec<&str> = skill_sets.iter().map(|s| s.title.as_str()).collect();
    let item_titles: Vec<&str> = item_sets.iter().map(|s| s.title.as_str()).collect();

    let tree_scope = xml
        .split_once("<Tree")
        .map(|(_, rest)| rest.split_once("</Tree>").map(|(a, _)| a).unwrap_or(rest))
        .unwrap_or(xml);
    let spec_chunks: Vec<&str> = tree_scope.split("<Spec ").skip(1).collect();
    let total_specs = spec_chunks.len();
    let mut stages = Vec::with_capacity(total_specs.max(1));
    if total_specs == 0 {
        let sg = skill_sets
            .get(active_skill_idx)
            .map(|s| s.skill_groups.clone())
            .unwrap_or_default();
        let sa = item_sets
            .get(active_item_idx)
            .map(|s| s.slot_affixes.clone())
            .unwrap_or_default();
        stages.push(ParsedGuideStage {
            name: "Main".into(),
            min_level: 1,
            max_level: 100,
            passive_order: Vec::new(),
            skill_groups: sg,
            slot_affixes: sa,
            notes: xml_notes,
        });
    } else {
        for (idx, chunk) in spec_chunks.into_iter().enumerate() {
            let stag = chunk.split_once('>').map(|(a, _)| a).unwrap_or(chunk);
            let sname = extract_xml_attr(stag, "title")
                .filter(|s| !s.is_empty())
                .map(Cow::into_owned)
                .unwrap_or_else(|| "Main Tree".to_string());
            let passive_order: Vec<i64> = extract_xml_attr(stag, "nodes")
                .map(|nodes_str| {
                    nodes_str
                        .split(',')
                        .filter_map(|s| s.trim().parse::<i64>().ok())
                        .collect()
                })
                .unwrap_or_default();
            let (min_l, max_l) = infer_stage_level_range(&sname, idx, total_specs);

            let sg = pick_matching_set_index(
                &sname,
                idx,
                total_specs,
                &skill_titles,
                active_skill_idx,
            )
            .and_then(|i| skill_sets.get(i))
            .map(|s| s.skill_groups.clone())
            .unwrap_or_default();
            let sa = pick_matching_set_index(
                &sname,
                idx,
                total_specs,
                &item_titles,
                active_item_idx,
            )
            .and_then(|i| item_sets.get(i))
            .map(|s| s.slot_affixes.clone())
            .unwrap_or_default();

            stages.push(ParsedGuideStage {
                name: sname,
                min_level: min_l,
                max_level: max_l,
                passive_order,
                skill_groups: sg,
                slot_affixes: sa,
                notes: xml_notes.clone(),
            });
        }
    }

    Ok(ParsedGuide {
        title,
        provider: provider.to_string(),
        source_url: src.to_string(),
        stages,
    })
}

fn try_parse_mobalytics_html(html: &str, src: &str) -> Option<ParsedGuide> {
    let (_, rest) = html.split_once("id=\"__NEXT_DATA__\"")?;
    let (_, after_gt) = rest.split_once('>')?;
    let (json_str, _) = after_gt.split_once("</script>")?;
    let val: Value = serde_json::from_str(json_str).ok()?;
    let title = val
        .pointer("/props/pageProps/title")
        .or_else(|| val.pointer("/props/pageProps/build/name"))
        .and_then(|v| v.as_str())
        .unwrap_or("Mobalytics Build")
        .to_string();

    let mut passive_order = Vec::new();
    if let Some(arr) = val
        .pointer("/props/pageProps/build/passives")
        .and_then(|v| v.as_array())
    {
        for p in arr {
            if let Some(id) = p
                .as_i64()
                .or_else(|| p.get("hash").and_then(|v| v.as_i64()))
            {
                passive_order.push(id);
            }
        }
    }

    let mut skill_groups = Vec::new();
    if let Some(arr) = val
        .pointer("/props/pageProps/build/skills")
        .and_then(|v| v.as_array())
    {
        for grp in arr {
            let active = grp
                .get("id")
                .or_else(|| grp.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let supports: Vec<String> = grp
                .get("supports")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str()
                                .or_else(|| x.get("id").and_then(|y| y.as_str()))
                                .or_else(|| x.get("name").and_then(|y| y.as_str()))
                        })
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            if !active.is_empty() {
                skill_groups.push(ParsedGuideSkillGroup {
                    active_id: active,
                    support_ids: supports,
                });
            }
        }
    }

    let guide = ParsedGuide {
        title: title.clone(),
        provider: "Mobalytics".to_string(),
        source_url: src.to_string(),
        stages: vec![ParsedGuideStage {
            name: title,
            min_level: 1,
            max_level: 100,
            passive_order,
            skill_groups,
            slot_affixes: HashMap::new(),
            notes: vec!["Loaded from Mobalytics page metadata.".into()],
        }],
    };
    if guide_has_content(&guide) {
        Some(guide)
    } else {
        None
    }
}

pub fn humanize_gem_id(raw: &str) -> String {
    let base = raw.rsplit('/').next().unwrap_or(raw).trim();
    let trimmed = base
        .strip_prefix("SkillGem")
        .or_else(|| base.strip_prefix("SupportGem"))
        .unwrap_or(base)
        .trim();
    if trimmed.is_empty() {
        return base.to_string();
    }
    // Preserve already human-spaced PoB gem names (e.g. "Shield Wall", "Brutality II") without
    // inserting double spaces or splitting Roman numerals like "II" / "III".
    if trimmed.contains(' ') {
        return trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut out = String::with_capacity(trimmed.len() + 6);
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '_' {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if i > 0 && ch.is_uppercase() {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            let need_space = prev.is_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_uppercase() && next_is_lower);
            if need_space && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        out.push(ch);
    }
    for (word, roman) in [
        (" Two", " II"),
        (" Three", " III"),
        (" Four", " IV"),
        (" Five", " V"),
    ] {
        if let Some(prefix) = out.strip_suffix(word) {
            return format!("{prefix}{roman}");
        }
    }
    out
}

pub fn pick_stage_index(
    guide: &ParsedGuide,
    char_level: i64,
    override_stage: Option<usize>,
) -> usize {
    if let Some(idx) = override_stage
        && idx < guide.stages.len()
    {
        return idx;
    }
    if char_level > 0 {
        // Prefer the narrowest / most-specific matching level range (e.g. "Pinnacle (91-100)"
        // beats catch-all "Endgame (65-100)" or "Overview (1-100)").
        if let Some((best_i, _)) = guide
            .stages
            .iter()
            .enumerate()
            .filter(|(_, st)| char_level >= st.min_level && char_level <= st.max_level)
            .min_by_key(|(i, st)| (st.max_level.saturating_sub(st.min_level), *i))
        {
            return best_i;
        }
        // Fallback to closest stage range if char_level lands in a gap between non-contiguous stages.
        if let Some((best_i, _)) = guide.stages.iter().enumerate().min_by_key(|(_, st)| {
            if char_level < st.min_level {
                st.min_level - char_level
            } else {
                char_level - st.max_level
            }
        }) {
            return best_i;
        }
    }
    0
}

pub fn compute_guide_progress(
    guide: &ParsedGuide,
    snap: &BuildSnapshotLite,
    stage_idx: usize,
    node_meta: &HashMap<i64, ResolvedNodeMeta>,
    gem_meta: &HashMap<String, ResolvedGemMeta>,
) -> GuideProgress {
    let stage = guide
        .stages
        .get(stage_idx)
        .or_else(|| guide.stages.first());
    let Some(st) = stage else {
        return GuideProgress::default();
    };

    let mut allocated_in_stage = 0usize;
    let mut next_nodes = Vec::new();
    for &nid in &st.passive_order {
        if snap.allocated_node_ids.contains(&nid) {
            allocated_in_stage += 1;
        } else if next_nodes.len() < 8 {
            if let Some(m) = node_meta.get(&nid) {
                next_nodes.push(GuidePassiveNode {
                    id: m.id,
                    name: m.name.clone(),
                    node_type: m.node_type.clone(),
                    stats: m.stats.clone(),
                });
            } else {
                next_nodes.push(GuidePassiveNode {
                    id: nid,
                    name: format!("Node #{nid}"),
                    node_type: "Small".into(),
                    stats: Vec::new(),
                });
            }
        }
    }

    let mut skill_groups = Vec::new();
    for grp in &st.skill_groups {
        let active_name = gem_meta
            .get(&grp.active_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| humanize_gem_id(&grp.active_id));
        let active_eq = is_gem_equipped(snap, &grp.active_id, &active_name);
        let supports = grp
            .support_ids
            .iter()
            .map(|sid| {
                let sname = gem_meta
                    .get(sid)
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| humanize_gem_id(sid));
                let eq = is_gem_equipped(snap, sid, &sname);
                GuideSkillCheck {
                    name: sname,
                    is_support: true,
                    equipped: eq,
                }
            })
            .collect();
        skill_groups.push(GuideSkillGroupCheck {
            active_name,
            active_equipped: active_eq,
            supports,
        });
    }

    GuideProgress {
        guide_title: guide.title.clone(),
        provider: guide.provider.clone(),
        source_url: guide.source_url.clone(),
        stage_names: guide.stages.iter().map(|s| s.name.clone()).collect(),
        active_stage_index: stage_idx,
        active_stage_name: st.name.clone(),
        allocated_in_stage,
        total_in_stage: st.passive_order.len(),
        next_nodes,
        skill_groups,
        slot_target_affixes: st.slot_affixes.clone(),
        notes: st.notes.clone(),
    }
}

fn is_gem_equipped(snap: &BuildSnapshotLite, raw_id: &str, name: &str) -> bool {
    let id_t = raw_id.trim();
    if !id_t.is_empty()
        && with_lowercase(id_t, |idl| snap.equipped_gem_ids_lower.contains(idl))
    {
        return true;
    }
    let name_t = name.trim();
    if name_t.is_empty() {
        return false;
    }
    with_lowercase(name_t, |nl| {
        let nl_nosup = nl.trim_end_matches(" support").trim();
        if nl_nosup.is_empty() {
            return false;
        }
        if snap.equipped_gem_names_lower.contains(nl)
            || snap.equipped_gem_names_lower.contains(nl_nosup)
        {
            return true;
        }
        snap.equipped_gem_names_lower.iter().any(|g| {
            let g_nosup = g.trim_end_matches(" support").trim();
            g == nl
                || g_nosup == nl_nosup
                || (nl_nosup.len() >= 3
                    && g.starts_with(nl_nosup)
                    && g.as_bytes().get(nl_nosup.len()) == Some(&b' '))
        })
    })
}

fn push_joined_prefix(out: &mut String, items: &[String], max_count: usize) {
    for (idx, item) in items.iter().take(max_count).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(item);
    }
}

pub fn evaluate_item_against_guide(
    guide: &ParsedGuide,
    stage_idx: usize,
    slot: &str,
    item_meta: &ItemMeta,
) -> Option<GuideItemMatch> {
    let st = guide.stages.get(stage_idx)?;
    let norm_slot = normalize_pob_slot_str(slot);
    let targets = st.slot_affixes.get(norm_slot)?;
    if targets.is_empty() {
        return None;
    }

    // Lowercase, split, and filter downside mods ONCE per item instead of once per target!
    let mut pos_lines: Vec<String> = Vec::with_capacity(item_meta.props.mods.len());
    let mut resist_union: u8 = 0;
    for raw_mod in &item_meta.props.mods {
        for sub in raw_mod.lines() {
            let trimmed = sub.trim();
            if trimmed.is_empty() {
                continue;
            }
            let low = trimmed.to_lowercase();
            if !crate::affix::is_downside_mod(&low) {
                resist_union |= extract_resist_mask(&low);
                pos_lines.push(low);
            }
        }
    }

    let mut matched = Vec::with_capacity(targets.len());
    let mut missing = Vec::with_capacity(targets.len());
    for target in targets {
        let hit = if let Some(uname) = target.strip_prefix("Unique: ") {
            if uname.is_ascii() && item_meta.item_name.is_ascii() {
                with_lowercase(uname, |u_low| contains_ascii_ci(&item_meta.item_name, u_low))
            } else {
                item_meta
                    .item_name
                    .to_lowercase()
                    .contains(&uname.to_lowercase())
            }
        } else {
            item_has_affix_preparsed(&pos_lines, resist_union, item_meta, target)
        };
        if hit {
            matched.push(target.clone());
        } else {
            missing.push(target.clone());
        }
    }

    let pct = ((matched.len() as f64 / targets.len() as f64) * 100.0).round() as i64;
    let mut summary = String::with_capacity(96);
    if matched.is_empty() {
        let _ = write!(summary, "0/{} {} goals (", targets.len(), st.name);
        push_joined_prefix(&mut summary, targets, 3);
        summary.push(')');
    } else if missing.is_empty() {
        let _ = write!(
            summary,
            "Perfect match ({}/{}) for {}!",
            matched.len(),
            targets.len(),
            st.name
        );
    } else {
        let _ = write!(summary, "Matches {}/{} (", matched.len(), targets.len());
        push_joined_prefix(&mut summary, &matched, 3);
        summary.push_str(") · wants ");
        push_joined_prefix(&mut summary, &missing, 2);
    }

    Some(GuideItemMatch {
        guide_name: guide.title.clone(),
        stage_name: st.name.clone(),
        slot_priorities: targets.clone(),
        matched_affixes: matched,
        missing_affixes: missing,
        match_pct: pct,
        summary,
    })
}

fn item_has_affix_preparsed(
    pos_lines: &[String],
    resist_union: u8,
    meta: &ItemMeta,
    target: &str,
) -> bool {
    let is_minion_line =
        |l: &str| l.contains("minions ") || l.contains("minion ") || l.contains("your minions");
    let any_player_contains = |needle: &str| {
        pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && l.contains(needle))
    };
    let any_player_line = |pred: fn(&str) -> bool| {
        pos_lines.iter().any(|l| !is_minion_line(l) && pred(l))
    };
    let is_all_skills = |l: &str| l.contains("all skills") || l.contains("all skill gems");

    match target {
        "Maximum Life" => any_player_contains("maximum life"),
        "Maximum Mana" => any_player_contains("maximum mana"),
        "Armour" => meta.props.armour > 0.0 || any_player_line(line_is_armour_mod),
        "Armour applies to Ele" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && line_is_armour_mod(l) && l.contains("elemental")),
        "Block Chance" => meta.props.block_chance > 0.0 || any_player_line(line_is_block_chance_mod),
        "Deflection" => any_player_contains("deflect"),
        "Movement Speed" => any_player_contains("movement speed"),
        "Fire Resistance" => (resist_union & (RES_FIRE | RES_ALL_ELE)) != 0,
        "Cold Resistance" => (resist_union & (RES_COLD | RES_ALL_ELE)) != 0,
        "Lightning Resistance" => (resist_union & (RES_LIGHT | RES_ALL_ELE)) != 0,
        "Chaos Resistance" => (resist_union & RES_CHAOS) != 0,
        "Elemental Resistances" => {
            (resist_union & (RES_ALL_ELE | RES_FIRE | RES_COLD | RES_LIGHT)) != 0
        }
        "Spirit" => {
            contains_ascii_ci(&meta.item_type, "sceptre")
                || contains_ascii_ci(&meta.base_name, "sceptre")
                || any_player_contains("spirit")
        }
        "Charm Slots" => any_player_contains("charm slot"),
        "Energy Shield" => meta.props.energy_shield > 0.0 || any_player_contains("energy shield"),
        "Evasion" => meta.props.evasion > 0.0 || any_player_contains("evasion"),
        "Attack Speed" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && (l.contains("attack speed") || l.contains("skill speed"))),
        "Cast Speed" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && (l.contains("cast speed") || l.contains("skill speed"))),
        "Cooldown Recovery" => any_player_contains("cooldown recovery"),
        "Projectile Speed" => any_player_contains("projectile speed"),
        "Critical Chance" => any_player_line(line_is_crit_chance_mod),
        "Critical Damage" => any_player_line(line_is_crit_damage_mod),
        "Accuracy" => any_player_contains("accuracy"),
        "Physical Damage" => meta.props.phys_dps > 0.0 || any_player_contains("physical damage"),
        "Elemental Damage" => {
            meta.props.ele_dps > 0.0
                || pos_lines.iter().any(|l| {
                    !is_minion_line(l)
                        && (l.contains("fire damage")
                            || l.contains("cold damage")
                            || l.contains("lightning damage")
                            || l.contains("elemental damage"))
                })
        }
        "Spell Damage" => any_player_contains("spell damage"),
        "Minion Damage" => pos_lines
            .iter()
            .any(|l| l.contains("minion") && (l.contains("damage") || l.contains("attack and cast speed"))),
        "Damage over Time" => any_player_line(line_is_dot_damage_mod),
        "Gain Extra Damage" => any_player_line(line_is_gain_extra_damage_mod),
        "+Melee Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("melee") || is_all_skills(l))),
        "+Spell Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("spell") || is_all_skills(l))),
        "+Minion Skill Levels" => pos_lines
            .iter()
            .any(|l| line_is_skill_level_mod(l) && (l.contains("minion") || is_all_skills(l))),
        "+Projectile Skill Levels" => pos_lines.iter().any(|l| {
            line_is_skill_level_mod(l) && (l.contains("projectile") || is_all_skills(l))
        }),
        "+Skill Levels" => pos_lines.iter().any(|l| line_is_skill_level_mod(l)),
        "Strength" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && (l.contains("strength") || l.contains("all attributes"))),
        "Dexterity" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && (l.contains("dexterity") || l.contains("all attributes"))),
        "Intelligence" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && (l.contains("intelligence") || l.contains("all attributes"))),
        "All Attributes" => any_player_contains("all attributes"),
        "Light Radius" => any_player_contains("light radius"),
        "Life Regen" => pos_lines.iter().any(|l| {
            !is_minion_line(l)
                && (l.contains("regenerate") || l.contains("life regeneration"))
                && l.contains("life")
        }),
        "Life Leech" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && l.contains("leech") && l.contains("life")),
        "Mana Regen" => pos_lines.iter().any(|l| {
            !is_minion_line(l)
                && (l.contains("mana regeneration")
                    || (l.contains("regenerate") && l.contains("mana")))
        }),
        "Mana Leech" => pos_lines
            .iter()
            .any(|l| !is_minion_line(l) && l.contains("leech") && l.contains("mana")),
        "Recoup" => any_player_contains("recoup"),
        "Item Rarity" => any_player_contains("rarity of items"),
        "Area of Effect" => any_player_contains("area of effect"),
        "Thorns" => any_player_contains("thorns"),
        "Stun" => any_player_line(line_is_stun_mod),
        other => with_lowercase(other, |needle| {
            if needle.contains('\n') {
                pos_lines.join("\n").contains(needle)
            } else {
                pos_lines.iter().any(|l| l.contains(needle))
            }
        }),
    }
}

#[cfg(test)]
fn item_has_affix(mods: &str, meta: &ItemMeta, target: &str) -> bool {
    let mut pos_lines = Vec::new();
    let mut resist_union = 0u8;
    for l in mods.lines() {
        let trimmed = l.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_lowercase();
        if !crate::affix::is_downside_mod(&low) {
            resist_union |= extract_resist_mask(&low);
            pos_lines.push(low);
        }
    }
    item_has_affix_preparsed(&pos_lines, resist_union, meta, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_urls_handles_raw_www_http_and_queries() {
        assert_eq!(
            resolve_pob_site_raw_url("http://www.pobb.in/abc123/?foo=1#bar"),
            Some(("pobb.in".into(), "https://pobb.in/pob/abc123".into()))
        );
        assert_eq!(
            resolve_pob_site_raw_url("https://poe.ninja/poe2/pob/raw/xyz99?t=1"),
            Some((
                "poe.ninja".into(),
                "https://poe.ninja/poe2/pob/raw/xyz99".into()
            ))
        );
        assert_eq!(
            resolve_pob_site_raw_url("https://poe2db.tw/pob/deadbeef/raw#top"),
            Some((
                "poe2db.tw".into(),
                "https://poe2db.tw/pob/deadbeef/raw".into()
            ))
        );
    }

    #[test]
    fn maxroll_html_skips_generic_create_link() {
        let html = r#"<a href="/poe2/planner/create">Create</a><iframe src="https://maxroll.gg/poe2/planner/abc12345"></iframe>"#;
        assert_eq!(
            extract_maxroll_planner_id_from_html(html),
            Some("abc12345".into())
        );
    }

    #[test]
    fn pob_xml_keeps_skill_with_disabled_gem_and_parses_items_and_specs() {
        let xml = r#"
<PathOfBuilding2>
  <Build className="Warrior" ascendClassName="Titan"/>
  <Tree>
    <Spec title="Starter" nodes="1,2"/>
    <Spec title="Endgame" nodes="1,2,3,4"/>
  </Tree>
  <Skills>
    <Skill enabled="true">
      <Gem nameSpec="Shield Wall" enabled="true"/>
      <Gem nameSpec="Disabled Optional Support" enabled="false"/>
      <Gem nameSpec="Brutality" gemId="SupportGemBrutality" enabled="true"/>
    </Skill>
    <Skill enabled="false">
      <Gem nameSpec="Disabled Skill" enabled="true"/>
    </Skill>
  </Skills>
  <Items activeItemSet="1">
    <Item id="1">
Rarity: RARE
Wind Stride
Iron Greaves
25% increased Movement Speed
+50 to maximum Life
+30% to Fire Resistance
    </Item>
    <ItemSet id="1">
      <Slot name="Boots" itemId="1"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
        let g = parse_pob_xml_guide(xml, "test.xml", "PoB XML").unwrap();
        assert_eq!(g.stages.len(), 2);
        assert_eq!(g.stages[0].min_level, 1);
        assert_eq!(g.stages[0].max_level, 21);
        assert_eq!(g.stages[1].min_level, 65);
        assert_eq!(g.stages[1].max_level, 100);
        assert_eq!(g.stages[0].skill_groups.len(), 1);
        assert_eq!(g.stages[0].skill_groups[0].active_id, "Shield Wall");
        assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Brutality"]);
        let boots = g.stages[0].slot_affixes.get("Boots").unwrap();
        assert!(boots.contains(&"Movement Speed".to_string()));
        assert!(boots.contains(&"Maximum Life".to_string()));
        assert!(boots.contains(&"Fire Resistance".to_string()));
    }

    #[test]
    fn gem_matching_avoids_partial_word_and_empty_false_positives() {
        let mut snap = BuildSnapshotLite::default();
        snap.equipped_gem_names_lower
            .insert("raging spirits".into());
        snap.equipped_gem_names_lower.insert("archmage".into());
        snap.equipped_gem_names_lower.insert("brutality".into());

        assert!(!is_gem_equipped(&snap, "", ""));
        assert!(!is_gem_equipped(&snap, "", "Rage Support"));
        assert!(!is_gem_equipped(&snap, "", "Arc"));
        assert!(is_gem_equipped(&snap, "", "Brutality Support"));
    }

    #[test]
    fn pob_xml_respects_active_skill_set() {
        let xml = r#"
<PathOfBuilding2>
  <Build className="Warrior" ascendClassName="Titan"/>
  <Skills activeSkillSet="2">
    <SkillSet id="1">
      <Skill enabled="true">
        <Gem nameSpec="Rolling Slam" enabled="true"/>
      </Skill>
    </SkillSet>
    <SkillSet id="2">
      <Skill enabled="true">
        <Gem nameSpec="Shield Wall" enabled="true"/>
        <Gem nameSpec="Brutality" gemId="SupportGemBrutality" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
</PathOfBuilding2>"#;
        let g = parse_pob_xml_guide(xml, "sets.xml", "PoB XML").unwrap();
        assert_eq!(g.stages[0].skill_groups.len(), 1);
        assert_eq!(g.stages[0].skill_groups[0].active_id, "Shield Wall");
        assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Brutality"]);
    }

    #[test]
    fn item_has_affix_ignores_negative_and_reduced_mods() {
        let meta = ItemMeta::default();
        assert!(!item_has_affix(
            "-15% to Fire Resistance",
            &meta,
            "Fire Resistance"
        ));
        assert!(!item_has_affix(
            "-15% to Fire Resistance",
            &meta,
            "Elemental Resistances"
        ));
        assert!(!item_has_affix(
            "5% reduced Movement Speed",
            &meta,
            "Movement Speed"
        ));
        assert!(!item_has_affix("10% less Armour", &meta, "Armour"));

        let mixed = "-15% to Fire Resistance\n+30% to Cold Resistance";
        assert!(!item_has_affix(mixed, &meta, "Fire Resistance"));
        assert!(item_has_affix(mixed, &meta, "Cold Resistance"));
        assert!(item_has_affix(mixed, &meta, "Elemental Resistances"));
    }

    #[test]
    fn mobalytics_html_without_build_data_returns_none() {
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"title":"Empty Build"}}}</script></html>"#;
        assert!(try_parse_mobalytics_html(html, "https://mobalytics.gg/poe-2/builds/x").is_none());
    }

    #[test]
    fn url_allowlist_blocks_ssrf_userinfo_ips_and_traversal() {
        assert!(parse_allowed_url("https://evil.com/?maxroll.gg/poe2/planner/abc12345").is_none());
        assert!(parse_allowed_url("https://maxroll.gg@evil.com/poe2/planner/abc12345").is_none());
        assert!(parse_allowed_url("https://maxroll.gg.evil.com/poe2/planner/abc12345").is_none());
        assert!(parse_allowed_url("https://127.0.0.1/poe2/planner/abc12345").is_none());
        assert!(parse_allowed_url("https://[::1]/poe2/planner/abc12345").is_none());
        assert!(parse_allowed_url("file:///etc/passwd").is_none());
        assert!(parse_allowed_url("https://maxroll.gg/poe2/planner/../../etc").is_none());
        assert!(parse_allowed_url("https://pobb.in/%2e%2e/secret").is_none());
        assert!(parse_allowed_url("https://pobb.in/abc 123").is_none());
        assert!(resolve_pob_site_raw_url("https://pobb.in/bad.id").is_none());

        assert!(parse_allowed_url("https://www.maxroll.gg/poe2/planner/abc12345").is_some());
        assert!(parse_allowed_url("https://mobalytics.gg/poe-2/builds/test-build").is_some());
    }

    #[test]
    fn local_guide_loader_rejects_special_files() {
        let err = read_local_guide_file(Path::new("/dev/null")).unwrap_err();
        assert!(err.to_string().contains("not a regular file"));
    }

    #[test]
    fn stage_level_range_ignores_patches_acts_and_map_tiers() {
        assert_eq!(infer_stage_level_range("0.2 Endgame", 1, 2), (65, 100));
        assert_eq!(infer_stage_level_range("0.3.1 Pinnacle Boss", 1, 2), (91, 100));
        assert_eq!(infer_stage_level_range("Act 1", 0, 6), (1, 15));
        assert_eq!(infer_stage_level_range("Act 2", 1, 6), (16, 28));
        assert_eq!(infer_stage_level_range("PoE 2 Act 3", 2, 6), (29, 42));
        assert_eq!(infer_stage_level_range("Act 4", 3, 6), (43, 52));
        assert_eq!(infer_stage_level_range("Act 5", 4, 6), (53, 58));
        assert_eq!(infer_stage_level_range("Act 6 Cruel", 5, 6), (59, 64));
        assert_eq!(infer_stage_level_range("Act 1-3 Campaign", 0, 2), (1, 42));
        assert_eq!(infer_stage_level_range("Early Endgame", 0, 3), (65, 74));
        assert_eq!(infer_stage_level_range("Mid Endgame", 1, 3), (83, 90));
        assert_eq!(infer_stage_level_range("Endgame T1-T15", 1, 2), (65, 100));
        assert_eq!(infer_stage_level_range("Lv 22-35", 0, 3), (22, 35));
        assert_eq!(infer_stage_level_range("Lv. 1 - 20", 0, 3), (1, 20));
        assert_eq!(infer_stage_level_range("Level 1-20", 0, 3), (1, 20));
        assert_eq!(infer_stage_level_range("Level 22 to 65", 1, 3), (22, 65));
        assert_eq!(infer_stage_level_range("0.2 Midgame 20-40", 1, 3), (20, 40));
    }

    #[test]
    fn pob_xml_handles_self_closing_tags_attr_boundaries_entities_and_downsides() {
        let xml = r#"
<PathOfBuilding2>
  <Build className="Witch" ascendClassName="Blood Mage"/>
  <Tree>
    <Spec title="Act 1-3 &amp; Bosses" nodes="10,20"/>
  </Tree>
  <Skills activeSkillSet="2">
    <SkillSet guid="2" id="1"/>
    <SkillSet guid="99" id="2">
      <Skill enabled="true"/>
      <Skill enabled="true">
        <Gem nameSpec="Atziri&apos;s Nova" enabled="true"/>
        <Gem nameSpec="Arcane &amp; Surge" gemId="SupportGemArcaneSurge" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="2">
    <Item guid="99" id="1">
Rarity: RARE
Spirit Crest
Iron Greaves
Armour: 120
Item Level: 75
-15% to Fire Resistance
10% reduced Movement Speed
+65 to maximum Life
+30% to Cold Resistance
    </Item>
    <ItemSet guid="2" id="1"/>
    <ItemSet guid="10" id="2">
      <Slot name="Boots" itemId="1"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
        let g = parse_pob_xml_guide(xml, "hardened.xml", "PoB XML").unwrap();
        assert_eq!(g.stages[0].name, "Act 1-3 & Bosses");
        assert_eq!(g.stages[0].skill_groups.len(), 1);
        assert_eq!(g.stages[0].skill_groups[0].active_id, "Atziri's Nova");
        assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Arcane & Surge"]);

        let boots = g.stages[0].slot_affixes.get("Boots").unwrap();
        assert!(boots.contains(&"Armour".to_string()), "positive base defense property 'Armour: 120' should become an Armour target");
        assert!(boots.contains(&"Maximum Life".to_string()));
        assert!(boots.contains(&"Cold Resistance".to_string()));
        assert!(!boots.contains(&"Spirit".to_string()), "item name 'Spirit Crest' must not become an affix");
        assert!(!boots.contains(&"Fire Resistance".to_string()), "downside '-15% Fire Res' must be skipped");
        assert!(!boots.contains(&"Movement Speed".to_string()), "downside '10% reduced MS' must be skipped");
    }

    #[test]
    fn try_load_cached_or_local_guide_never_fetches_remote_and_handles_local_and_pob_code() {
        let tmp_cache = std::env::temp_dir().join(format!(
            "poe2_wave3_guide_cache_{}_{}",
            std::process::id(),
            crate::platform::next_unique_id()
        ));
        let _ = fs::create_dir_all(&tmp_cache);

        // Uncached remote URLs must immediately return None without hitting the network.
        assert!(
            try_load_cached_or_local_guide_in(&tmp_cache, "https://pobb.in/uncached_wave2_test_id")
                .is_none()
        );
        assert!(
            try_load_cached_or_local_guide_in(
                &tmp_cache,
                "https://maxroll.gg/poe2/planner/uncachedwave2test"
            )
            .is_none()
        );
        assert!(try_load_cached_or_local_guide_in(&tmp_cache, "   ").is_none());

        // Raw PoB share codes (>60 chars) return FetchedGuide::PobCode without any network I/O.
        let fake_code = format!(
            "eNrtW21v2zYQ_wave2_test_{}_fake_poe2_pob_share_code_longer_than_sixty_chars",
            std::process::id()
        );

        match try_load_cached_or_local_guide_in(&tmp_cache, &fake_code) {
            Some(FetchedGuide::PobCode { source_url, code }) => {
                assert_eq!(source_url, "pob-code");
                assert_eq!(code, fake_code);
            }
            other => panic!("expected FetchedGuide::PobCode, got {other:?}"),
        }

        // Local XML file loads directly as FetchedGuide::Parsed via both helpers.
        let tmp = tmp_cache.join("local_guide.xml");
        let xml = r#"<PathOfBuilding2><Build className="Monk" ascendClassName="Invoker"/><Tree><Spec title="Endgame" nodes="1,2,3"/></Tree></PathOfBuilding2>"#;
        fs::write(&tmp, xml).unwrap();
        let path_str = tmp.to_string_lossy().to_string();

        match try_load_cached_or_local_guide_in(&tmp_cache, &path_str) {
            Some(FetchedGuide::Parsed(g)) => {
                assert_eq!(g.title, "Monk (Invoker)");
                assert_eq!(g.stages[0].passive_order, vec![1, 2, 3]);
            }
            other => panic!("expected FetchedGuide::Parsed from local file, got {other:?}"),
        }
        match fetch_guide_unlocked_with(&tmp_cache, &path_str, true, |_| {
            panic!("local file must not invoke http_fetch")
        })
        .unwrap()
        {
            FetchedGuide::Parsed(g) => assert_eq!(g.title, "Monk (Invoker)"),
            other => panic!("expected FetchedGuide::Parsed from fetch_guide_unlocked, got {other:?}"),
        }

        // Thin load_guide wrapper decodes raw PoB codes via callback and caches the result
        // in the isolated temp cache dir (safe in read-only HOME Nix sandboxes).
        let decoded = load_guide_in(&tmp_cache, &fake_code, true, |c| {
            assert_eq!(c, fake_code);
            Ok(xml.to_string())
        })
        .unwrap();
        assert_eq!(decoded.title, "Monk (Invoker)");
        assert_eq!(decoded.source_url, "pob-code");
        assert_eq!(decoded.provider, "PoB Code");

        // Fresh disk cache hit returns FetchedGuide::Parsed immediately without curl or decode.
        match try_load_cached_or_local_guide_in(&tmp_cache, &fake_code) {
            Some(FetchedGuide::Parsed(g)) => assert_eq!(g.title, "Monk (Invoker)"),
            other => panic!("expected fresh cached FetchedGuide::Parsed, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&tmp_cache);
    }

    #[test]
    fn pob_site_interstitial_html_rejected_and_falls_back_to_stale_cache() {
        let cf_html = "<!DOCTYPE html><html><head><title>Just a moment...</title></head><body>Checking your browser before accessing pobb.in...</body></html>";
        assert!(!is_raw_pob_share_code(cf_html));
        assert!(!is_raw_pob_share_code(
            r#"{"error":"rate limit exceeded, please retry later in a few minutes"}"#
        ));
        let valid_code =
            "eNrtW21v2zYQ_valid_base64_url_safe_code_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-_==";
        assert!(is_raw_pob_share_code(valid_code));

        let url = "https://pobb.in/abc123XYZ";
        // Direct interstitial response fails validation instead of returning PobCode.
        assert!(parse_pob_site_response(url, "pobb.in", 200, cf_html).is_err());
        match parse_pob_site_response(url, "pobb.in", 200, valid_code).unwrap() {
            FetchedGuide::PobCode { source_url, code } => {
                assert_eq!(source_url, url);
                assert_eq!(code, valid_code);
            }
            other => panic!("expected PobCode, got {other:?}"),
        }

        // With a stale disk cache entry, an HTTP 200 Cloudflare interstitial falls back cleanly
        // to the stale cached guide!
        let tmp_cache = std::env::temp_dir().join(format!(
            "poe2_wave3_stale_cf_{}_{}",
            std::process::id(),
            crate::platform::next_unique_id()
        ));
        let _ = fs::create_dir_all(&tmp_cache);
        let stale_guide = ParsedGuide {
            title: "Cached Stale Titan".to_string(),
            provider: "pobb.in".to_string(),
            source_url: url.to_string(),
            stages: vec![ParsedGuideStage {
                name: "Endgame".to_string(),
                min_level: 65,
                max_level: 100,
                passive_order: vec![101, 202],
                skill_groups: Vec::new(),
                slot_affixes: HashMap::new(),
                notes: Vec::new(),
            }],
        };
        cache_parsed_guide_in(&tmp_cache, url, &stale_guide);
        // Backdate cache file by 48 hours so it is stale (> 24h TTL).
        let cfile = tmp_cache.join("guides").join(cache_key(url));
        let old_time = SystemTime::now() - Duration::from_secs(48 * 3600);
        File::options()
            .write(true)
            .open(&cfile)
            .unwrap()
            .set_modified(old_time)
            .unwrap();

        let fetched = fetch_guide_unlocked_with(&tmp_cache, url, false, |_raw_url| {
            Ok((200, cf_html.to_string()))
        })
        .unwrap();
        match fetched {
            FetchedGuide::Parsed(g) => assert_eq!(g.title, "Cached Stale Titan"),
            other => panic!("expected stale fallback ParsedGuide, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&tmp_cache);
    }

    #[test]
    fn normalize_maxroll_slot_maps_ring3_to_ring() {
        assert_eq!(normalize_maxroll_slot("Ring1"), "Ring");
        assert_eq!(normalize_maxroll_slot("Ring2"), "Ring");
        assert_eq!(normalize_maxroll_slot("Ring3"), "Ring");
        assert_eq!(normalize_maxroll_slot("Ring 1"), "Ring");
        assert_eq!(normalize_maxroll_slot("Ring 2"), "Ring");
        assert_eq!(normalize_maxroll_slot("Ring 3"), "Ring");
    }

    #[test]
    fn http_redirect_validation_blocks_ssrf_ips_downgrades_and_disallowed_hosts() {
        let base = "https://pobb.in/pob/abc123";
        for evil in [
            "https://127.0.0.1/admin",
            "http://127.0.0.1/admin",
            "https://10.0.0.1/internal",
            "https://192.168.1.1/router",
            "https://169.254.169.254/latest/meta-data/",
            "https://[::1]/secret",
            "https://evil.example.com/pob",
            "https://pobb.in.evil.com/pob/abc",
            "https://pobb.in@127.0.0.1/pob/abc",
            "https://pobb.in:8443/pob/abc",
            "http://pobb.in/pob/abc123",
            "file:///etc/passwd",
            "//127.0.0.1/secret",
            "//evil.example.com/pob",
            "/../../etc/passwd",
        ] {
            assert!(
                resolve_and_validate_redirect(base, evil).is_err(),
                "redirect target must be blocked: {evil}"
            );
        }

        // Valid relative & allowlisted HTTPS redirects succeed.
        assert_eq!(
            resolve_and_validate_redirect(base, "/pob/xyz999").unwrap(),
            "https://pobb.in/pob/xyz999"
        );
        assert_eq!(
            resolve_and_validate_redirect(
                "https://maxroll.gg/poe2/build-guides/old-slug",
                "new-slug?v=2#top"
            )
            .unwrap(),
            "https://maxroll.gg/poe2/build-guides/new-slug?v=2"
        );
        assert_eq!(
            resolve_and_validate_redirect(base, "//www.maxroll.gg/poe2/planner/abc12345").unwrap(),
            "https://www.maxroll.gg/poe2/planner/abc12345"
        );

        // End-to-end http_get_with MUST refuse before requesting a blocked redirect hop.
        let mut requested = Vec::new();
        let err = http_get_with(base, &[], |u, _| {
            requested.push(u.to_string());
            Ok((302, Some("https://127.0.0.1/steal".to_string()), String::new()))
        })
        .unwrap_err();
        assert!(err.to_string().contains("blocked redirect"));
        assert_eq!(requested, vec![base.to_string()]);

        // Valid multi-hop relative + allowlisted redirect chain succeeds.
        let mut hops = Vec::new();
        let (code, body) = http_get_with(
            "https://maxroll.gg/poe2/build-guides/start",
            &[("X-Test", "1")],
            |u, hdrs| {
                hops.push((u.to_string(), hdrs.len()));
                if hops.len() == 1 {
                    Ok((301, Some("/poe2/planner/abc12345".to_string()), String::new()))
                } else if hops.len() == 2 {
                    Ok((
                        302,
                        Some("https://planners.maxroll.gg/profiles/poe2/abc12345".to_string()),
                        String::new(),
                    ))
                } else {
                    Ok((200, None, "ok-payload".to_string()))
                }
            },
        )
        .unwrap();
        assert_eq!(code, 200);
        assert_eq!(body, "ok-payload");
        assert_eq!(
            hops,
            vec![
                ("https://maxroll.gg/poe2/build-guides/start".to_string(), 1),
                ("https://maxroll.gg/poe2/planner/abc12345".to_string(), 1),
                (
                    "https://planners.maxroll.gg/profiles/poe2/abc12345".to_string(),
                    0
                ),
            ]
        );

        // Exceeding 5 redirects fails cleanly.
        let loop_err = http_get_with(base, &[], |_, _| {
            Ok((302, Some("/pob/abc123".to_string()), String::new()))
        })
        .unwrap_err();
        assert!(loop_err.to_string().contains("too many redirects"));

        // parse_curl_dump handles 100 Continue, proxy CONNECT tunnel, HTTP/2, and HTTP/-prefixed body.
        let dump_100 = "HTTP/1.1 100 Continue\r\n\r\nHTTP/2 302 \r\nLocation: /pob/next\r\n\r\n\n302";
        assert_eq!(
            parse_curl_dump(dump_100).unwrap(),
            (302, Some("/pob/next".to_string()), String::new())
        );
        let dump_proxy = "HTTP/1.1 200 Connection established\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nHTTP/not-a-header-body\n200";
        assert_eq!(
            parse_curl_dump(dump_proxy).unwrap(),
            (200, None, "HTTP/not-a-header-body".to_string())
        );
    }

    #[test]
    fn dual_resist_and_false_positive_hardening() {
        // Dual-resist humanization returns BOTH elements.
        assert_eq!(
            humanize_pob_mod_lines("+20% to Fire and Cold Resistances"),
            vec!["Fire Resistance", "Cold Resistance"]
        );
        assert_eq!(
            humanize_pob_mod_lines("+18% to Fire and Chaos Resistances"),
            vec!["Fire Resistance", "Chaos Resistance"]
        );
        assert_eq!(
            humanize_pob_mod_lines("+15% to Cold and Lightning Resistances"),
            vec!["Cold Resistance", "Lightning Resistance"]
        );

        // False-positive rejection in humanize_pob_mod_lines.
        for fp in [
            "25% increased Armour Break",
            "Hits Break 30% more Armour",
            "20% increased Stun and Block Recovery",
            "Damage Penetrates 15% Fire Resistance",
            "Enemies have -15% to Fire Resistance",
            "Nearby Enemies have -10% to Cold and Lightning Resistances",
            "20% reduced Extra Damage from Critical Hits",
        ] {
            assert!(
                humanize_pob_mod_lines(fp).is_empty(),
                "false positive mod must not produce guide affix tags: {fp}"
            );
        }
        assert_eq!(
            humanize_pob_mod_lines("+25% to Critical Damage Bonus"),
            vec!["Critical Damage"]
        );
        assert_eq!(
            humanize_pob_mod_lines("30% increased Critical Hit Chance"),
            vec!["Critical Chance"]
        );
        assert_eq!(
            humanize_pob_mod_lines("25% increased Critical Spell Chance"),
            vec!["Critical Chance"]
        );

        // item_has_affix: dual-resist matches both elements + Elemental Resistances.
        let meta = ItemMeta::default();
        let fc = "+20% to Fire and Cold Resistances";
        assert!(item_has_affix(fc, &meta, "Fire Resistance"));
        assert!(item_has_affix(fc, &meta, "Cold Resistance"));
        assert!(!item_has_affix(fc, &meta, "Lightning Resistance"));
        assert!(item_has_affix(fc, &meta, "Elemental Resistances"));

        let fch = "+18% to Fire and Chaos Resistances";
        assert!(item_has_affix(fch, &meta, "Fire Resistance"));
        assert!(item_has_affix(fch, &meta, "Chaos Resistance"));
        assert!(item_has_affix(fch, &meta, "Elemental Resistances"));

        // item_has_affix: reject enemy/penetration/break/recovery and Crit Damage -> Crit Chance.
        assert!(!item_has_affix("25% increased Armour Break", &meta, "Armour"));
        assert!(!item_has_affix(
            "20% increased Stun and Block Recovery",
            &meta,
            "Block Chance"
        ));
        assert!(!item_has_affix(
            "20% increased Stun and Block Recovery",
            &meta,
            "Stun"
        ));
        assert!(!item_has_affix(
            "Damage Penetrates 15% Fire Resistance",
            &meta,
            "Fire Resistance"
        ));
        assert!(!item_has_affix(
            "Damage Penetrates 15% Fire Resistance",
            &meta,
            "Elemental Resistances"
        ));
        assert!(!item_has_affix(
            "Enemies have -15% to Fire Resistance",
            &meta,
            "Fire Resistance"
        ));
        assert!(!item_has_affix(
            "Nearby Enemies have -12% to Cold and Lightning Resistances",
            &meta,
            "Cold Resistance"
        ));
        assert!(!item_has_affix(
            "+25% to Critical Damage Bonus",
            &meta,
            "Critical Chance"
        ));
        assert!(item_has_affix(
            "+25% to Critical Damage Bonus",
            &meta,
            "Critical Damage"
        ));
        assert!(item_has_affix(
            "+3.5% to Critical Hit Chance",
            &meta,
            "Critical Chance"
        ));
        assert!(item_has_affix(
            "25% increased Critical Strike Chance",
            &meta,
            "Critical Chance"
        ));
        assert!(item_has_affix(
            "25% increased Critical Spell Chance",
            &meta,
            "Critical Chance"
        ));
    }

    #[test]
    fn pob_xml_slot_affixes_respects_active_weapon_set() {
        let mk_xml = |items_attr: &str, set_attr: &str| {
            format!(
                r#"
<PathOfBuilding2>
  <Build className="Mercenary" ascendClassName="Witchhunter"/>
  <Items activeItemSet="1"{items_attr}>
    <Item id="1">
Rarity: RARE
Set One Mace
Warpick
80% increased Physical Damage
15% increased Attack Speed
    </Item>
    <Item id="2">
Rarity: RARE
Set Two Staff
Quarterstaff
20% increased Cast Speed
+20% to Fire and Cold Resistances
    </Item>
    <Item id="3">
Rarity: RARE
Set Three Crossbow
Crossbow
30% increased Critical Hit Chance
    </Item>
    <ItemSet id="1"{set_attr}>
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
      <Slot name="Weapon 1 Set 3" itemId="3"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#
            )
        };

        // Default (Set 1): picks Weapon 1, skips Swap & Set 3.
        let aff1 = extract_pob_xml_slot_affixes(&mk_xml("", ""));
        let w1 = aff1.get("Weapon 1").unwrap();
        assert!(w1.contains(&"Physical Damage".to_string()));
        assert!(w1.contains(&"Attack Speed".to_string()));
        assert!(!w1.contains(&"Cast Speed".to_string()));
        assert!(!w1.contains(&"Critical Chance".to_string()));

        // <ItemSet useSecondWeaponSet="true">: picks Weapon 1 Swap (normalized to Weapon 1), skips Set 1.
        let aff2 = extract_pob_xml_slot_affixes(&mk_xml("", r#" useSecondWeaponSet="true""#));
        let w2 = aff2.get("Weapon 1").unwrap();
        assert!(w2.contains(&"Cast Speed".to_string()));
        assert!(w2.contains(&"Fire Resistance".to_string()));
        assert!(w2.contains(&"Cold Resistance".to_string()));
        assert!(!w2.contains(&"Physical Damage".to_string()));
        assert!(!w2.contains(&"Attack Speed".to_string()));

        // Explicit <ItemSet useSecondWeaponSet="false"> overrides <Items useSecondWeaponSet="true">.
        let aff_override = extract_pob_xml_slot_affixes(
            &mk_xml(r#" useSecondWeaponSet="true""#, r#" useSecondWeaponSet="false""#),
        );
        let w_ov = aff_override.get("Weapon 1").unwrap();
        assert!(w_ov.contains(&"Physical Damage".to_string()));
        assert!(!w_ov.contains(&"Cast Speed".to_string()));

        // <ItemSet weaponSet="3">: picks Weapon 1 Set 3, skips Set 1 & Swap.
        let aff3 = extract_pob_xml_slot_affixes(&mk_xml("", r#" weaponSet="3""#));
        let w3 = aff3.get("Weapon 1").unwrap();
        assert!(w3.contains(&"Critical Chance".to_string()));
        assert!(!w3.contains(&"Physical Damage".to_string()));
        assert!(!w3.contains(&"Cast Speed".to_string()));
    }

    #[test]
    fn url_validation_and_redirect_handle_multibyte_utf8_without_panicking() {
        // Multi-byte UTF-8 inputs where byte offset 7 or 8 lands mid-character (previously panicked!).
        let utf8_urls = [
            "äöüäöü://evil.example/foo",
            "ht€tps://maxroll.gg/poe2/planner/abc",
            "ht€tp://maxroll.gg/poe2/planner/abc",
            "ErhöhteRüstung",
            "日本語テストURL",
            "éééé://pobb.in/abc",
        ];

        for bad in utf8_urls {
            assert!(
                parse_allowed_url(bad).is_none(),
                "parse_allowed_url must reject multi-byte URL cleanly: {bad}"
            );
            assert!(
                http_get_with(bad, &[], |_, _| panic!("must not fetch disallowed URL")).is_err(),
                "http_get_with must reject multi-byte URL cleanly: {bad}"
            );
            assert!(
                resolve_and_validate_redirect(bad, "/poe2/planner/abc").is_err(),
                "resolve_and_validate_redirect must reject multi-byte base URL cleanly: {bad}"
            );
            assert!(
                resolve_and_validate_redirect("https://pobb.in/abc", bad).is_err(),
                "resolve_and_validate_redirect must reject multi-byte Location cleanly: {bad}"
            );
        }

        // Case-insensitive valid HTTPS/HTTP URLs still resolve cleanly.
        let parsed = parse_allowed_url("HTTPS://maxroll.gg/poe2/planner/abc123").expect("valid");
        assert_eq!(parsed.host, "maxroll.gg");
        assert_eq!(parsed.path, "/poe2/planner/abc123");
        assert_eq!(
            resolve_and_validate_redirect(
                "HTTPS://pobb.in/abc123",
                "HTTPS://pobb.in/abc123/raw"
            )
            .expect("valid redirect"),
            "HTTPS://pobb.in/abc123/raw"
        );
    }

    #[test]
    fn poe2_build_dir_string_ids_affixes_and_roman_gem_tiers() {
        // Roman numeral gem tiers
        assert_eq!(humanize_gem_id("SupportGemMagnifiedAreaTwo"), "Magnified Area II");
        assert_eq!(humanize_gem_id("SupportGemBrutalityThree"), "Brutality III");
        assert_eq!(humanize_gem_id("SupportGemRapidAttacksFour"), "Rapid Attacks IV");
        assert_eq!(humanize_gem_id("SupportGemHeavySwingFive"), "Heavy Swing V");

        // Slot normalization including Ritualist Ring 3
        assert_eq!(normalize_poe2_build_slot("Ring3"), Some("Ring"));
        assert_eq!(normalize_poe2_build_slot("Offhand1"), Some("Weapon 2"));
        assert_eq!(normalize_poe2_build_slot("Helm"), Some("Helmet"));

        // TreeData stringId loading picks newest version dir via typed DTO
        let tmp_root = std::env::temp_dir().join(format!(
            "poe2_guide_build_dir_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_root);
        let tree_old = tmp_root.join("TreeData/0_5");
        let tree_new = tmp_root.join("TreeData/1_0");
        fs::create_dir_all(&tree_old).unwrap();
        fs::create_dir_all(&tree_new).unwrap();
        fs::write(
            tree_old.join("tree.json"),
            r#"{"nodes":{"100":{"skill":100,"stringId":"ResoluteTechnique"}}}"#,
        )
        .unwrap();
        fs::write(
            tree_new.join("tree.json"),
            r#"{"nodes":{"901":{"skill":901,"stringId":"ResoluteTechnique"},"902":{"stringId":"IronReflexes"}}}"#,
        )
        .unwrap();
        let string_ids = load_pob_tree_string_ids_from_dir(&tmp_root.join("TreeData"));
        assert_eq!(string_ids.get("resolutetechnique"), Some(&901));
        assert_eq!(string_ids.get("ironreflexes"), Some(&902));

        // Multi-stage .build directory sorting, passive stringId dedup, support_skills, & affixes
        let bdir = tmp_root.join("stages");
        fs::create_dir_all(&bdir).unwrap();
        fs::write(
            bdir.join("endgame.build"),
            r#"{
                "name": "High Budget - Shield Wall Warbringer",
                "passives": [{"id": "ResoluteTechnique"}, {"id": "ResoluteTechnique"}, {"id": "IronReflexes"}],
                "skills": [{"id": "SkillGemShieldWall", "support_skills": ["SupportGemMagnifiedAreaTwo"]}],
                "inventory_slots": [
                    {"inventory_id": "Boots1", "additional_text": "1. +30% Movement Speed\n2. +100 to maximum Life"},
                    {"inventory_id": "Ring3", "additional_text": "- +40% to Fire Resistance"}
                ]
            }"#,
        )
        .unwrap();
        fs::write(
            bdir.join("act1.build"),
            r#"{
                "name": "Act 1 - Shield Wall Warbringer",
                "passives": [{"hash": 42}],
                "skills": [{"id": "SkillGemShieldWall", "supports": ["SupportGemBrutalityThree"]}]
            }"#,
        )
        .unwrap();

        let parsed =
            parse_poe2_build_dir_with_map(&bdir, &bdir.to_string_lossy(), &string_ids).unwrap();
        assert_eq!(parsed.title, "Shield Wall Warbringer");
        assert_eq!(parsed.stages.len(), 2);
        assert_eq!(parsed.stages[0].name, "Act 1");
        assert_eq!(parsed.stages[0].min_level, 1);
        assert_eq!(parsed.stages[0].max_level, 15);
        assert_eq!(parsed.stages[1].name, "High Budget");
        assert_eq!(parsed.stages[1].min_level, 91);
        assert_eq!(parsed.stages[1].passive_order, vec![901, 902]);
        assert_eq!(
            parsed.stages[1].skill_groups[0].support_ids,
            vec!["SupportGemMagnifiedAreaTwo".to_string()]
        );
        assert!(
            parsed.stages[1]
                .slot_affixes
                .get("Boots")
                .is_some_and(|v| v.iter().any(|s| s == "Movement Speed") && v.iter().any(|s| s == "Maximum Life"))
        );
        assert!(
            parsed.stages[1]
                .slot_affixes
                .get("Ring")
                .is_some_and(|v| !v.is_empty())
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn maxroll_nodes_plus_history_ordering_stat_precedence_skills_and_ring_cap() {
        // 1. Stat key precedence: Armour-applies-to-Ele MUST beat generic Armour / physical_damage_reduction_rating,
        //    broken_armour must be ignored, leech must not tag Physical Damage, and PoE 2 stats map cleanly.
        assert_eq!(
            humanize_maxroll_stat_key("physical_damage_reduction_rating_applies_to_elemental_damage"),
            Some("Armour applies to Ele")
        );
        assert_eq!(
            humanize_maxroll_stat_key("armour_%_applies_to_fire_cold_lightning_damage"),
            Some("Armour applies to Ele")
        );
        assert_eq!(
            humanize_maxroll_stat_key("local_physical_damage_reduction_rating_+%"),
            Some("Armour")
        );
        assert_eq!(
            humanize_maxroll_stat_key("damage_+%_against_enemies_with_fully_broken_armour"),
            None
        );
        assert_eq!(humanize_maxroll_stat_key("melee_skill_gem_level_+"), Some("+Melee Skill Levels"));
        assert_eq!(humanize_maxroll_stat_key("spell_skill_gem_level_+"), Some("+Spell Skill Levels"));
        assert_eq!(humanize_maxroll_stat_key("minion_skill_gem_level_+"), Some("+Minion Skill Levels"));
        assert_eq!(
            humanize_maxroll_stat_key("projectile_skill_gem_level_+"),
            Some("+Projectile Skill Levels")
        );
        assert_eq!(humanize_maxroll_stat_key("base_spell_damage_+%"), Some("Spell Damage"));
        assert_eq!(humanize_maxroll_stat_key("minion_damage_+%"), Some("Minion Damage"));
        assert_eq!(humanize_maxroll_stat_key("bleed_damage_+%"), Some("Damage over Time"));
        assert_eq!(humanize_maxroll_stat_key("base_maximum_mana"), Some("Maximum Mana"));
        assert_eq!(
            humanize_maxroll_stat_key("base_mana_leech_from_physical_attack_damage_permyriad"),
            Some("Mana Leech")
        );
        assert_eq!(humanize_maxroll_stat_key("damage_taken_recouped_as_life_%"), Some("Recoup"));
        assert_eq!(humanize_maxroll_stat_key("base_deflection_rating"), Some("Deflection"));
        assert_eq!(humanize_maxroll_stat_key("base_spirit_from_equipment"), Some("Spirit"));
        assert_eq!(humanize_maxroll_stat_key("local_charm_slots"), Some("Charm Slots"));
        assert_eq!(humanize_maxroll_stat_key("cooldown_recovery_rate_+%"), Some("Cooldown Recovery"));
        assert_eq!(humanize_maxroll_stat_key("projectile_speed_+%"), Some("Projectile Speed"));

        // 2. Maxroll planner with `nodes` array (full allocated tree) + shorter `history` + stray removed node in history
        let outer = serde_json::json!({
            "name": "Test Warbringer",
            "data": serde_json::json!({
                "items": {
                    "1": { "rarity": "RARE", "properties": { "armour": 420 }, "stats": { "explicit": { "base_maximum_life": 1 } } },
                    "2": { "rarity": "RARE", "properties": { "armour": 220 }, "stats": { "explicit": { "base_maximum_life": 1 } } },
                    "3": { "rarity": "UNIQUE", "name": "Astramentis", "properties": { "spirit": 35 }, "stats": { "explicit": { "all_attributes": 1 } } },
                    "4": {
                        "rarity": "rare",
                        "stats": {
                            "explicit": {
                                "base_maximum_life": 1,
                                "base_fire_damage_resistance_%": 1,
                                "base_cold_damage_resistance_%": 1,
                                "base_evasion_rating": 1,
                                "base_maximum_mana": 1,
                                "base_item_found_rarity_+%": 1
                            }
                        }
                    },
                    "5": {
                        "rarity": "rare",
                        "stats": {
                            "explicit": {
                                "base_maximum_life": 1,
                                "base_fire_damage_resistance_%": 1,
                                "base_chaos_damage_resistance_%": 1,
                                "base_resist_all_elements_%": 1,
                                "base_life_leech_from_physical_attack_damage_permyriad": 1,
                                "attack_speed_+%": 1
                            }
                        }
                    },
                    "6": {
                        "rarity": "rare",
                        "properties": { "evasion": 180, "energy_shield": 90 },
                        "stats": { "explicit": {} }
                    }
                },
                "profiles": [
                    {
                        "name": "Endgame",
                        "passives": {
                            "active": 0,
                            "variants": [{
                                "nodes": [10, 20, 30, 40, 50],
                                "history": [30, 10, 999, {"id": 50, "set": 1}]
                            }]
                        },
                        "skills": {
                            "step": 0,
                            "steps": [{
                                "skills": [
                                    { "gems": [{ "id": "Metadata/Items/Gem/SkillGemPlayerDefault1HMace" }] },
                                    { "gems": [{ "id": "Metadata/Items/Gem/SkillGemShieldBlock" }] },
                                    { "gems": [{ "id": "Metadata/Items/Gem/SkillGemShieldWall" }, { "id": "Metadata/Items/Gems/SupportGemHeft" }] },
                                    { "gems": [{ "id": "Metadata/Items/Gem/SkillGemShieldWall" }] }
                                ]
                            }]
                        },
                        "equipment": {
                            "active": 0,
                            "variants": [{
                                "items": {
                                    "BodyArmour": "1",
                                    "Helm": "2",
                                    "Amulet": "3",
                                    "Ring": "4",
                                    "Ring2": "5",
                                    "Gloves": "6"
                                }
                            }]
                        }
                    }
                ]
            }).to_string()
        });

        let guide = parse_maxroll_planner_json(&outer, "https://maxroll.gg/poe2/planner/test").unwrap();
        let st = &guide.stages[0];
        // Ordered by history for nodes actually in `nodes` (30, 10, 50; skips 999), then appends remaining `nodes` (20, 40)!
        assert_eq!(st.passive_order, vec![30, 10, 50, 20, 40]);
        // Drops SkillGemPlayerDefault*, SkillGemShieldBlock, and duplicate SkillGemShieldWall!
        assert_eq!(st.skill_groups.len(), 1);
        assert_eq!(st.skill_groups[0].active_id, "Metadata/Items/Gem/SkillGemShieldWall");
        // Case-insensitive UNIQUE + Spirit property extracted on Amulet!
        let amu = st.slot_affixes.get("Amulet").unwrap();
        assert!(amu.contains(&"Unique: Astramentis".to_string()));
        assert!(amu.contains(&"Spirit".to_string()));
        // Evasion & Energy Shield properties extracted on Gloves!
        let gloves = st.slot_affixes.get("Gloves").unwrap();
        assert!(gloves.contains(&"Evasion".to_string()));
        assert!(gloves.contains(&"Energy Shield".to_string()));
        // Rings capped cleanly to <= 6, prioritizing shared affixes (Maximum Life, Fire Resistance)
        let ring = st.slot_affixes.get("Ring").unwrap();
        assert!(ring.len() <= 6, "ring affixes should be capped <= 6, got {ring:?}");
        assert!(ring.contains(&"Maximum Life".to_string()));
        assert!(ring.contains(&"Fire Resistance".to_string()));

        // Pure Armour build (0 non-ring Evasion slots) drops stray single-ring Evasion noise!
        let mut armour_only = HashMap::new();
        armour_only.insert("Body Armour".to_string(), vec!["Armour".to_string()]);
        armour_only.insert("Helmet".to_string(), vec!["Armour".to_string()]);
        let merged = merge_ring_affixes(
            &[
                vec!["Maximum Life".into(), "Evasion".into(), "Fire Resistance".into()],
                vec!["Maximum Life".into(), "Chaos Resistance".into()],
            ],
            &armour_only,
        );
        assert!(
            !merged.contains(&"Evasion".to_string()),
            "stray single-ring Evasion must not pollute pure Armour build: {merged:?}"
        );

        // `extract_maxroll_variant_passives` also handles `nodes` as a JSON object map + `history` remove entries.
        let map_var = serde_json::json!({
            "nodes": { "100": true, "200": 1, "300": false, "400": {} },
            "history": [400, {"add": [100, 300]}, {"remove": [300]}]
        });
        assert_eq!(extract_maxroll_variant_passives(&map_var), (vec![400, 100, 200], true));

        // Maxroll HTML extraction skips `community-builds` nav link and finds the real planner ID.
        let html_nav = r#"<a href="/poe2/planner/community-builds">Community</a><a href="https://maxroll.gg/poe2/planner/m0ghn10i">Plan</a>"#;
        assert_eq!(
            extract_maxroll_planner_id_from_html(html_nav),
            Some("m0ghn10i".to_string())
        );
    }

    #[test]
    fn pob_xml_pairs_multi_stage_item_and_skill_sets_parses_notes_and_poe2_mods() {
        let xml = r#"
<PathOfBuilding2>
  <Build className="Witch" ascendClassName="Infernalist"/>
  <Notes>
    ^xFFAA00=== Campaign Tips ===
    ^7Cap Fire Resistance before Act 2 boss!
    ---
    Swap to Minion Sceptre at Lv 30.
  </Notes>
  <Tree>
    <Spec title="Act 1" nodes="1,2"/>
    <Spec title="Act 2" nodes="1,2,3,4"/>
    <Spec title="Endgame" nodes="1,2,3,4,5,6"/>
  </Tree>
  <Skills activeSkillSet="3">
    <SkillSet id="1" title="Act 1">
      <Skill enabled="true"><Gem nameSpec="Unearth" enabled="true"/></Skill>
    </SkillSet>
    <SkillSet id="2" title="Act 2">
      <Skill enabled="true"><Gem nameSpec="Skeletal Arsonist" enabled="true"/></Skill>
    </SkillSet>
    <SkillSet id="3" title="Endgame">
      <Skill enabled="true"><Gem nameSpec="Skeletal Frost Mage" enabled="true"/></Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="3">
    <Item id="1">
Rarity: RARE
Starter Wand
Bone Wand
+1 to Level of Minion Skills
40% increased Spell Damage
    </Item>
    <Item id="2">
Rarity: RARE
Mid Sceptre
Rattling Sceptre
Spirit: 165
+2 to Level of Minion Skills
Minions have +25% to all Elemental Resistances
Minions deal 35% increased Damage
Gain 15% of Damage as Extra Lightning Damage
    </Item>
    <Item id="3">
Rarity: RARE
Endgame Shield
Tower Shield
Armour: 410
Chance to Block: 26%
+80 to maximum Mana
12% of Damage Taken Recouped as Life
18% increased Cooldown Recovery Rate
20% increased Projectile Speed
+200 to Deflection Rating
    </Item>
    <ItemSet id="1" title="Act 1">
      <Slot name="Weapon 1" itemId="1"/>
    </ItemSet>
    <ItemSet id="2" title="Act 2">
      <Slot name="Weapon 1" itemId="2"/>
    </ItemSet>
    <ItemSet id="3" title="Endgame">
      <Slot name="Weapon 2" itemId="3"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;

        let g = parse_pob_xml_guide(xml, "minion.xml", "PoB XML").unwrap();
        assert_eq!(g.stages.len(), 3);
        // Distinct non-overlapping Act 1 / Act 2 / Endgame level ranges -> auto-select works!
        assert_eq!(pick_stage_index(&g, 10, None), 0);
        assert_eq!(pick_stage_index(&g, 20, None), 1);
        assert_eq!(pick_stage_index(&g, 80, None), 2);

        // Multi-stage SkillSet pairing
        assert_eq!(g.stages[0].skill_groups[0].active_id, "Unearth");
        assert_eq!(g.stages[1].skill_groups[0].active_id, "Skeletal Arsonist");
        assert_eq!(g.stages[2].skill_groups[0].active_id, "Skeletal Frost Mage");

        // Multi-stage ItemSet pairing + Minion resist exclusion + PoE 2 stats + base properties
        let act1_w1 = g.stages[0].slot_affixes.get("Weapon 1").unwrap();
        assert!(act1_w1.contains(&"+Minion Skill Levels".to_string()));
        assert!(act1_w1.contains(&"Spell Damage".to_string()));

        let act2_w1 = g.stages[1].slot_affixes.get("Weapon 1").unwrap();
        assert!(act2_w1.contains(&"Spirit".to_string()));
        assert!(act2_w1.contains(&"+Minion Skill Levels".to_string()));
        assert!(act2_w1.contains(&"Minion Damage".to_string()));
        assert!(act2_w1.contains(&"Gain Extra Damage".to_string()));
        assert!(
            !act2_w1.contains(&"Elemental Resistances".to_string()),
            "Minions have +25% Elemental Res must NOT pollute player resistances: {act2_w1:?}"
        );

        let end_w2 = g.stages[2].slot_affixes.get("Weapon 2").unwrap();
        assert!(end_w2.contains(&"Armour".to_string()));
        assert!(end_w2.contains(&"Block Chance".to_string()));
        assert!(end_w2.contains(&"Maximum Mana".to_string()));
        assert!(end_w2.contains(&"Recoup".to_string()));
        assert!(end_w2.contains(&"Cooldown Recovery".to_string()));
        assert!(end_w2.contains(&"Projectile Speed".to_string()));
        assert!(end_w2.contains(&"Deflection".to_string()));

        // <Notes> parsed with PoB color codes stripped and divider lines skipped
        assert_eq!(g.stages[0].notes.len(), 3);
        assert_eq!(g.stages[0].notes[0], "=== Campaign Tips ===");
        assert_eq!(g.stages[0].notes[1], "Cap Fire Resistance before Act 2 boss!");
        assert_eq!(g.stages[0].notes[2], "Swap to Minion Sceptre at Lv 30.");
    }

    #[test]
    fn poe_ninja_character_url_and_mobalytics_error_and_build_shorthand() {
        // 1. poe.ninja regular character URL resolution & fetch via mock HTTP
        let url = "https://poe.ninja/poe2/builds/conquerorsofwraeclast/character/Player-1234/MyTitan";
        let parsed_u = parse_allowed_url(url).expect("poe.ninja char URL allowed");
        let char_ref = parse_poe_ninja_character_url(&parsed_u).expect("parsed char ref");
        assert_eq!(char_ref.league, "conquerorsofwraeclast");
        assert_eq!(char_ref.account, "Player-1234");
        assert_eq!(char_ref.character, "MyTitan");

        let tmp_cache = std::env::temp_dir().join(format!(
            "poe2_ninja_char_test_{}_{}",
            std::process::id(),
            crate::platform::next_unique_id()
        ));
        let _ = fs::create_dir_all(&tmp_cache);
        let valid_code =
            "eNrtW21v2zYQ_valid_base64_url_safe_code_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-_==";
        let fetched = fetch_guide_unlocked_with(&tmp_cache, url, true, |req_url| {
            if req_url.contains("/builds/conquerorsofwraeclast/character/") {
                Ok((
                    200,
                    r#"<html>"snapshotName":[0,"conquerors-of-wraeclast"]</html>"#.to_string(),
                ))
            } else if req_url.contains("/poe2/pob/raw/overview/code?")
                && req_url.contains("overview=conquerors-of-wraeclast")
            {
                Ok((200, valid_code.to_string()))
            } else {
                Ok((404, String::new()))
            }
        })
        .unwrap();
        match fetched {
            FetchedGuide::PobCode { code, .. } => assert_eq!(code, valid_code),
            other => panic!("expected PobCode from poe.ninja character URL, got {other:?}"),
        }

        // Actionable error when remote API fails
        let ninja_err = fetch_guide_unlocked_with(&tmp_cache, url, true, |_| Ok((404, String::new())))
            .unwrap_err()
            .to_string();
        assert!(ninja_err.contains("Copy PoB code"), "err={ninja_err}");

        // 2. Mobalytics Cloudflare 403 returns crisp gamer-friendly error
        let moba_err = fetch_guide_unlocked_with(
            &tmp_cache,
            "https://mobalytics.gg/poe-2/builds/titan-slam",
            true,
            |_| Ok((403, "Forbidden".to_string())),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(moba_err, MOBALYTICS_BLOCKED_ERR);

        // 3. .build slot extraction reads structured item mods/properties + shorthand synonyms
        let build_json = serde_json::json!({
            "inventory_slots": [
                {
                    "inventory_id": "Boots1",
                    "additional_text": "1. HP\n2. MS\n3. Res",
                    "item": {
                        "properties": { "evasion": 240, "energy_shield": 110 },
                        "explicit_mods": ["12% increased Cooldown Recovery Rate"]
                    }
                },
                {
                    "inventory_id": "Gloves1",
                    "additional_text": "- Atk Spd\n- Chaos Res"
                }
            ]
        });
        let aff = extract_poe2_build_slot_affixes(&build_json);
        let boots = aff.get("Boots").unwrap();
        assert!(boots.contains(&"Maximum Life".to_string()));
        assert!(boots.contains(&"Movement Speed".to_string()));
        assert!(boots.contains(&"Elemental Resistances".to_string()));
        assert!(boots.contains(&"Evasion".to_string()));
        assert!(boots.contains(&"Energy Shield".to_string()));
        assert!(boots.contains(&"Cooldown Recovery".to_string()));
        let gloves = aff.get("Gloves").unwrap();
        assert!(gloves.contains(&"Attack Speed".to_string()));
        assert!(gloves.contains(&"Chaos Resistance".to_string()));

        let _ = fs::remove_dir_all(&tmp_cache);
    }

    #[test]
    fn pob_xml_slot_extraction_ignores_midline_rarity_substring_when_no_rarity_header() {
        let mut items_by_id = HashMap::new();
        items_by_id.insert(
            Cow::Borrowed("1"),
            "Item Rarity: +40%\n+85 to maximum Life\n+35% to Fire Resistance\n",
        );
        let map = extract_pob_xml_slot_scope_affixes(
            r#"<Slot name="Ring 1" itemId="1"/>"#,
            &items_by_id,
            1,
        );
        let ring = map
            .get("Ring")
            .expect("Ring affixes must not be drained by mid-line Rarity:");
        assert!(ring.contains(&"Maximum Life".to_string()), "got: {ring:?}");
        assert!(
            ring.contains(&"Fire Resistance".to_string()),
            "got: {ring:?}"
        );
    }

    #[test]
    fn guide_p1_fixes_gem_names_stage_specificity_cruel_variants_slots_urls_hybrids_and_sceptre() {
        // 1. humanize_gem_id preserves spaced names & Roman numerals cleanly
        assert_eq!(humanize_gem_id("Shield Wall"), "Shield Wall");
        assert_eq!(humanize_gem_id("Brutality II"), "Brutality II");
        assert_eq!(humanize_gem_id("SupportGemBrutalityII"), "Brutality II");
        assert_eq!(humanize_gem_id("SkillGemShieldWall"), "Shield Wall");

        // 2. pick_stage_index selects narrowest/most-specific range over broad catch-alls
        let g = ParsedGuide {
            title: "Test".into(),
            provider: "PoB XML".into(),
            source_url: "test".into(),
            stages: vec![
                ParsedGuideStage {
                    name: "Overview".into(),
                    min_level: 1,
                    max_level: 100,
                    passive_order: Vec::new(),
                    skill_groups: Vec::new(),
                    slot_affixes: HashMap::new(),
                    notes: Vec::new(),
                },
                ParsedGuideStage {
                    name: "Endgame".into(),
                    min_level: 65,
                    max_level: 100,
                    passive_order: Vec::new(),
                    skill_groups: Vec::new(),
                    slot_affixes: HashMap::new(),
                    notes: Vec::new(),
                },
                ParsedGuideStage {
                    name: "Pinnacle".into(),
                    min_level: 91,
                    max_level: 100,
                    passive_order: Vec::new(),
                    skill_groups: Vec::new(),
                    slot_affixes: HashMap::new(),
                    notes: Vec::new(),
                },
            ],
        };
        assert_eq!(pick_stage_index(&g, 95, None), 2);
        assert_eq!(pick_stage_index(&g, 80, None), 1);

        // 3. "Cruel" checked before "Act 1-3" + currency ranges excluded from level ranges
        assert_eq!(infer_stage_level_range("Act 1-3 Cruel", 0, 2), (43, 64));
        assert_eq!(infer_stage_level_range("Act 1 Cruel", 0, 3), (43, 52));
        assert_eq!(infer_stage_level_range("Act 2 Cruel", 1, 3), (53, 58));
        assert_eq!(infer_stage_level_range("Act 3 Cruel", 2, 3), (59, 64));
        assert_eq!(infer_stage_level_range("Mid Budget (10-20 Div)", 1, 2), (83, 90));
        assert_eq!(infer_stage_level_range("10-20 Div Endgame", 1, 2), (65, 100));
        assert_eq!(infer_stage_level_range("50-100 Exalt Endgame", 1, 2), (65, 100));

        // 4. pobb.in/u/ and poe2db.tw/<lang>/pob/ URL resolution
        assert_eq!(
            resolve_pob_site_raw_url("https://pobb.in/u/Fubgun/abc123XYZ"),
            Some(("pobb.in".into(), "https://pobb.in/u/Fubgun/abc123XYZ/raw".into()))
        );
        assert_eq!(
            resolve_pob_site_raw_url("https://poe2db.tw/us/pob/deadbeef"),
            Some(("poe2db.tw".into(), "https://poe2db.tw/pob/deadbeef/raw".into()))
        );
        assert_eq!(
            resolve_pob_site_raw_url("https://poe2db.tw/tw/pob/deadbeef"),
            Some(("poe2db.tw".into(), "https://poe2db.tw/pob/deadbeef/raw".into()))
        );

        // 5. Slot normalization for Weapon2 / Offhand2 / Jewel*
        assert_eq!(normalize_maxroll_slot("Weapon2"), "Weapon 1");
        assert_eq!(normalize_maxroll_slot("Offhand2"), "Weapon 2");
        assert_eq!(normalize_maxroll_slot("Jewel1"), "Jewel");
        assert_eq!(normalize_pob_slot("Jewel 26725"), "Jewel");
        assert_eq!(normalize_pob_slot("Jewel Socket (Preview)"), "Jewel");
        assert_eq!(normalize_poe2_build_slot("Weapon2"), Some("Weapon 1"));
        assert_eq!(normalize_poe2_build_slot("Offhand2"), Some("Weapon 2"));
        assert_eq!(normalize_poe2_build_slot("Jewel1"), Some("Jewel"));

        // 6. strip_numbered_prefix preserves negative mod minus sign
        assert_eq!(strip_numbered_prefix("-15% to Fire Resistance"), "-15% to Fire Resistance");
        assert_eq!(strip_numbered_prefix("- +40% to Fire Resistance"), "+40% to Fire Resistance");

        // 7. Hybrid mod lines collect ALL tags without false positives
        let hyb1 = humanize_pob_mod_lines("60% increased Armour and Energy Shield");
        assert!(hyb1.contains(&"Armour") && hyb1.contains(&"Energy Shield"), "got {hyb1:?}");
        let hyb2 = humanize_pob_mod_lines("+25 to Strength and Dexterity");
        assert!(hyb2.contains(&"Strength") && hyb2.contains(&"Dexterity"), "got {hyb2:?}");
        let hyb3 = humanize_pob_mod_lines("12% increased Attack and Cast Speed");
        assert!(hyb3.contains(&"Attack Speed") && hyb3.contains(&"Cast Speed"), "got {hyb3:?}");
        let hyb4 = humanize_pob_mod_lines("50% of Armour applies to Elemental Damage");
        assert_eq!(hyb4, vec!["Armour applies to Ele"]);

        // 8. Maxroll dual-res, minion exclusion, and <=0 filtering
        let (dual, dlen) = humanize_maxroll_stat_keys("fire_and_cold_damage_resistance_%");
        assert_eq!(&dual[..dlen], &["Fire Resistance", "Cold Resistance"]);
        assert_eq!(humanize_maxroll_stat_key("minion_maximum_life_+%"), None);
        assert_eq!(humanize_maxroll_stat_key("minion_fire_damage_resistance_%"), None);
        assert!(maxroll_stat_value_non_positive(&serde_json::json!(-15)));
        assert!(maxroll_stat_value_non_positive(&serde_json::json!(0)));
        assert!(!maxroll_stat_value_non_positive(&serde_json::json!(25)));

        // 9. PoB XML {variant:...} filtering + Rarity: RELIC + Sceptre base Spirit
        let var_xml = r#"
<PathOfBuilding2>
  <Build className="Witch" ascendClassName="Infernalist"/>
  <Items activeItemSet="1">
    <Item id="1">
Rarity: RELIC
Ventor's Gamble
Gold Ring
Variant: Old
Variant: Current
Selected Variant: 2
{variant:1}+50 to maximum Life
{variant:2}+40% to Fire Resistance
    </Item>
    <Item id="2">
Rarity: RARE
Omen Sceptre
Rattling Sceptre
+2 to Level of Minion Skills
    </Item>
    <ItemSet id="1">
      <Slot name="Ring 1" itemId="1"/>
      <Slot name="Weapon 1" itemId="2"/>
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
        let aff = extract_pob_xml_slot_affixes(var_xml);
        let ring = aff.get("Ring").unwrap();
        assert!(ring.contains(&"Unique: Ventor's Gamble".to_string()));
        assert!(ring.contains(&"Fire Resistance".to_string()));
        assert!(!ring.contains(&"Maximum Life".to_string()), "unselected variant:1 must be filtered out: {ring:?}");
        let w1 = aff.get("Weapon 1").unwrap();
        assert!(w1.contains(&"Spirit".to_string()), "Sceptre base must grant Spirit target: {w1:?}");

        // Sceptre base item matches "Spirit" target even with no explicit Spirit mod
        let sceptre_meta = ItemMeta {
            item_name: "Fate Call".into(),
            base_name: "Rattling Sceptre".into(),
            item_type: "Sceptres".into(),
            ..Default::default()
        };
        assert!(item_has_affix("+2 to Level of Minion Skills", &sceptre_meta, "Spirit"));

        // 10. 3-part TreeData version sort
        let tmp_root = std::env::temp_dir().join(format!(
            "poe2_guide_tree3_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_root);
        fs::create_dir_all(tmp_root.join("0_4_0")).unwrap();
        fs::create_dir_all(tmp_root.join("0_4_2")).unwrap();
        fs::create_dir_all(tmp_root.join("0_4_1")).unwrap();
        fs::write(tmp_root.join("0_4_0/tree.json"), r#"{"nodes":{"1":{"skill":1,"stringId":"TestNode"}}}"#).unwrap();
        fs::write(tmp_root.join("0_4_2/tree.json"), r#"{"nodes":{"3":{"skill":3,"stringId":"TestNode"}}}"#).unwrap();
        fs::write(tmp_root.join("0_4_1/tree.json"), r#"{"nodes":{"2":{"skill":2,"stringId":"TestNode"}}}"#).unwrap();
        let ids = load_pob_tree_string_ids_from_dir(&tmp_root);
        let _ = fs::remove_dir_all(&tmp_root);
        assert_eq!(ids.get("testnode"), Some(&3));
    }
}
