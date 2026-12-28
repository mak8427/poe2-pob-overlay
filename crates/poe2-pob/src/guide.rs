mod affix_humanize;
mod http;
mod maxroll;
mod pob_xml;
mod poe2_build;
mod progress;
#[cfg(test)]
mod tests;

pub use affix_humanize::normalize_pob_slot;
pub use http::http_get;
pub(crate) use http::run_curl_bounded;
pub use pob_xml::parse_pob_xml_guide;
pub use progress::{compute_guide_progress, evaluate_item_against_guide, pick_stage_index};

use http::{
    fetch_poe_ninja_character_with, parse_allowed_url, parse_poe_ninja_character_url,
    resolve_pob_site_raw_url_parsed,
};
use maxroll::fetch_maxroll_guide;
use pob_xml::try_parse_mobalytics_html;
use poe2_build::{parse_poe2_build_dir, parse_poe2_build_file};
use poe2_core::config::cache_dir;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Structured error type for allowlisted HTTPS guide fetches, GGG OAuth/character sync,
/// and local guide file parsing.
#[derive(Debug)]
pub enum HttpClientError {
    BlockedUrl {
        reason: String,
    },
    TooManyRedirects {
        max: usize,
    },
    Spawn(std::io::Error),
    CurlFailed {
        status: Option<i32>,
        stderr: String,
    },
    MalformedResponse(&'static str),
    HttpStatus {
        status: u16,
        detail: String,
    },
    Io {
        context: String,
        source: std::io::Error,
    },
    Json {
        context: &'static str,
        source: serde_json::Error,
    },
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
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Json { context, source } => write!(f, "{context}: {source}"),
            Self::Parse(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for HttpClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(source) | Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::BlockedUrl { .. }
            | Self::TooManyRedirects { .. }
            | Self::CurlFailed { .. }
            | Self::MalformedResponse(_)
            | Self::HttpStatus { .. }
            | Self::Parse(_) => None,
        }
    }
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

const GUIDE_CACHE_TTL_SECS: u64 = 24 * 3600;
const MAX_LOCAL_GUIDE_BYTES: u64 = 20 * 1024 * 1024;
const OVERLAY_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2)"
);
const MOBALYTICS_BLOCKED_ERR: &str = "Mobalytics blocked direct fetch. Export your build as PoB/pobb.in or download the .build folder and paste the link/path here.";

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
    pub is_support: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BuildSnapshotLite {
    pub level: i64,
    pub allocated_node_ids: HashSet<i64>,
    pub equipped_gem_names_lower: HashSet<String>,
    pub equipped_gem_ids_lower: HashSet<String>,
}

#[derive(Debug, Clone)]
pub enum FetchedGuide {
    Parsed(ParsedGuide),
    PobCode { source_url: String, code: String },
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
    poe2_core::platform::atomic_write_file(path, content.as_bytes()).map_err(|source| {
        HttpClientError::Io {
            context: format!("Cannot write guide cache at {path:?}"),
            source,
        }
    })?;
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
        Err(source) => {
            return Err(HttpClientError::Io {
                context: format!("Cannot stat local guide at {local_path:?}"),
                source,
            });
        }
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
    let f = File::open(local_path).map_err(|source| HttpClientError::Io {
        context: format!("Cannot open local guide at {local_path:?}"),
        source,
    })?;
    let f_meta = f.metadata().map_err(|source| HttpClientError::Io {
        context: format!("Cannot stat open local guide at {local_path:?}"),
        source,
    })?;
    if !f_meta.is_file() {
        return Err(HttpClientError::Parse(format!(
            "Guide path is not a regular file: {}",
            local_path.display()
        )));
    }
    let mut raw = String::new();
    f.take(MAX_LOCAL_GUIDE_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|source| HttpClientError::Io {
            context: format!("Cannot read local guide at {local_path:?}"),
            source,
        })?;
    if raw.len() as u64 > MAX_LOCAL_GUIDE_BYTES {
        return Err(HttpClientError::Parse(format!(
            "Guide file exceeds 20 MiB limit: {}",
            local_path.display()
        )));
    }
    Ok(Some(raw))
}

pub(crate) fn read_cached_guide_in(
    base_cache_dir: &Path,
    src: &str,
) -> Option<(ParsedGuide, bool)> {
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

pub(crate) fn cache_parsed_guide_in(base_cache_dir: &Path, source: &str, parsed: &ParsedGuide) {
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
        return Ok(FetchedGuide::Parsed(parse_poe2_build_dir(
            &local_path,
            src,
        )?));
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
    if !force_refresh && let Some((parsed, fresh)) = read_cached_guide_in(base_cache_dir, src) {
        if fresh {
            return Ok(FetchedGuide::Parsed(parsed));
        }
        stale_fallback = Some(parsed);
    }

    let fetch_res: Result<FetchedGuide, HttpClientError> = if let Some(parsed_url) =
        parse_allowed_url(src)
    {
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
                        .ok_or_else(|| HttpClientError::Parse(MOBALYTICS_BLOCKED_ERR.to_string()))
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
    fetch_guide_unlocked_with(&cache_dir(), source, force_refresh, |url| {
        http_get(url, &[])
    })
}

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
    match fetch_guide_unlocked_with(base_cache_dir, src, force_refresh, |url| http_get(url, &[]))? {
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
