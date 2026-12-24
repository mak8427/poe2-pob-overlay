use crate::config::cache_dir;
use crate::types::{
    GuideItemMatch, GuidePassiveNode, GuideProgress, GuideSkillCheck, GuideSkillGroupCheck,
    ItemMeta,
};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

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
static GUIDE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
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

fn parse_curl_dump(stdout: &str) -> Result<(u16, Option<String>, String)> {
    let (raw, code_str) = stdout
        .rsplit_once('\n')
        .ok_or_else(|| anyhow!("unexpected curl output"))?;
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

fn resolve_and_validate_redirect(current_url: &str, location: &str) -> Result<String> {
    let loc = location.trim();
    if loc.is_empty()
        || loc
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(anyhow!("invalid redirect Location header"));
    }
    let Some(cur_after) = strip_ascii_prefix_ci(current_url, "https://") else {
        return Err(anyhow!("invalid redirect base URL"));
    };
    let cur_auth_end = cur_after.find(['/', '?', '#']).unwrap_or(cur_after.len());
    let cur_authority = &cur_after[..cur_auth_end];
    let origin = format!("https://{cur_authority}");

    let resolved_raw = if strip_ascii_prefix_ci(loc, "https://").is_some() {
        loc.to_string()
    } else if strip_ascii_prefix_ci(loc, "http://").is_some() {
        return Err(anyhow!("blocked non-HTTPS redirect target: {loc}"));
    } else if loc.starts_with("//") {
        format!("https:{loc}")
    } else if loc
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|prefix| prefix.contains(':'))
    {
        return Err(anyhow!("blocked unsupported redirect scheme: {loc}"));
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
        return Err(anyhow!("blocked non-HTTPS redirect target: {resolved}"));
    }
    parse_allowed_url(&resolved)
        .ok_or_else(|| anyhow!("blocked redirect to disallowed host or path: {resolved}"))?;
    Ok(resolved)
}

fn curl_single_hop(url: &str, headers: &[(&str, &str)]) -> Result<(u16, Option<String>, String)> {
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
        let mut child = cmd.spawn().context("failed to run curl")?;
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
            return Err(e).context("failed to write curl header config");
        }
        child.wait_with_output().context("failed to run curl")?
    } else {
        cmd.output().context("failed to run curl")?
    };

    if !out.status.success() {
        return Err(anyhow!(
            "curl failed for {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_curl_dump(&text)
}

fn http_get_with<F>(
    url: &str,
    headers: &[(&str, &str)],
    mut fetch_hop: F,
) -> Result<(u16, String)>
where
    F: FnMut(&str, &[(&str, &str)]) -> Result<(u16, Option<String>, String)>,
{
    if strip_ascii_prefix_ci(url, "https://").is_none() {
        return Err(anyhow!("refusing non-HTTPS guide request: {url}"));
    }
    let initial = parse_allowed_url(url)
        .ok_or_else(|| anyhow!("refusing guide request to disallowed URL: {url}"))?;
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
                return Err(anyhow!(
                    "too many redirects (>{MAX_GUIDE_REDIRECTS}) for {url}"
                ));
            }
            current_url = resolve_and_validate_redirect(&current_url, &loc)?;
            continue;
        }
        return Ok((code, body));
    }
    Err(anyhow!("too many redirects for {url}"))
}

pub fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<(u16, String)> {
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

fn atomic_write_file(path: &Path, content: &str) -> Result<()> {
    let seq = GUIDE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("guide.json"),
        std::process::id(),
        seq
    );
    let tmp_path = path.with_file_name(tmp_name);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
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

fn expand_tilde(src: &str) -> PathBuf {
    if let Some(rest) = src.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Path::new(&home).join(rest);
    }
    PathBuf::from(src)
}

fn read_local_guide_file(local_path: &Path) -> Result<Option<String>> {
    let meta = match fs::metadata(local_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("Cannot inspect guide file: {}", local_path.display()));
        }
    };
    if !meta.is_file() {
        return Err(anyhow!(
            "Guide path is not a regular file: {}",
            local_path.display()
        ));
    }
    if meta.len() > MAX_LOCAL_GUIDE_BYTES {
        return Err(anyhow!(
            "Guide file exceeds 20 MiB limit ({} bytes): {}",
            meta.len(),
            local_path.display()
        ));
    }
    let f = File::open(local_path)
        .with_context(|| format!("Cannot open guide file: {}", local_path.display()))?;
    if !f.metadata()?.is_file() {
        return Err(anyhow!(
            "Guide path is not a regular file: {}",
            local_path.display()
        ));
    }
    let mut raw = String::new();
    f.take(MAX_LOCAL_GUIDE_BYTES + 1)
        .read_to_string(&mut raw)
        .with_context(|| format!("Cannot read guide file: {}", local_path.display()))?;
    if raw.len() as u64 > MAX_LOCAL_GUIDE_BYTES {
        return Err(anyhow!(
            "Guide file exceeds 20 MiB limit: {}",
            local_path.display()
        ));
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
        for seg in path.split('/').skip(1) {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || !seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
            {
                return None;
            }
        }
    }

    Some(ParsedAllowedUrl {
        host,
        path: path.to_string(),
    })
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
) -> Result<FetchedGuide> {
    let trimmed = body.trim();
    if code != 200 || trimmed.is_empty() {
        return Err(anyhow!("Failed to fetch {provider} build (HTTP {code})"));
    }
    if trimmed.starts_with("<?xml") || trimmed.starts_with("<PathOfBuilding") {
        parse_pob_xml_guide(trimmed, src, provider).map(FetchedGuide::Parsed)
    } else if is_raw_pob_share_code(trimmed) {
        Ok(FetchedGuide::PobCode {
            source_url: src.to_string(),
            code: trimmed.to_string(),
        })
    } else {
        Err(anyhow!(
            "{provider} returned non-PoB content (possible HTML/Cloudflare interstitial)"
        ))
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
) -> Result<FetchedGuide>
where
    H: FnMut(&str) -> Result<(u16, String)>,
{
    let src = source.trim();
    if src.is_empty() {
        return Err(anyhow!("empty guide source"));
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

    let fetch_res: Result<FetchedGuide> = if let Some(parsed_url) = parse_allowed_url(src) {
        if parsed_url.host == "maxroll.gg"
            && (parsed_url.path.starts_with("/poe2/planner/")
                || parsed_url.path.starts_with("/poe2/build-guides/"))
        {
            fetch_maxroll_guide(&parsed_url, src).map(FetchedGuide::Parsed)
        } else if let Some((provider, raw_url)) = resolve_pob_site_raw_url_parsed(&parsed_url) {
            http_fetch(&raw_url)
                .and_then(|(code, body)| parse_pob_site_response(src, &provider, code, &body))
        } else if parsed_url.host == "mobalytics.gg" {
            let safe_url = format!("https://mobalytics.gg{}", parsed_url.path);
            http_fetch(&safe_url).and_then(|(code, body)| {
                if code == 200 {
                    try_parse_mobalytics_html(&body, src)
                        .map(FetchedGuide::Parsed)
                        .ok_or_else(|| {
                            anyhow!(
                                "Mobalytics page could not be parsed directly. Click 'Download Build File' (.build) or Export PoB on Mobalytics and set guide_source to that file/code."
                            )
                        })
                } else {
                    Err(anyhow!(
                        "Mobalytics returned HTTP {code} (protected page). On Mobalytics, click 'Download Build File' (.build) or export a PoB code and point guide_source to it."
                    ))
                }
            })
        } else {
            Err(anyhow!("Unsupported guide source URL: {src}"))
        }
    } else if is_raw_pob_share_code(src) {
        Ok(FetchedGuide::PobCode {
            source_url: "pob-code".to_string(),
            code: src.to_string(),
        })
    } else if src.starts_with("~/") || src.starts_with('/') {
        Err(anyhow!("Guide file not found: {}", local_path.display()))
    } else {
        Err(anyhow!("Unsupported guide source URL: {src}"))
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
pub fn fetch_guide_unlocked(source: &str, force_refresh: bool) -> Result<FetchedGuide> {
    fetch_guide_unlocked_with(&cache_dir(), source, force_refresh, |url| http_get(url, &[]))
}

#[allow(dead_code)]
fn load_guide_in<F>(
    base_cache_dir: &Path,
    source: &str,
    force_refresh: bool,
    mut decode_pob: F,
) -> Result<ParsedGuide>
where
    F: FnMut(&str) -> Result<String>,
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
pub fn load_guide<F>(source: &str, force_refresh: bool, decode_pob: F) -> Result<ParsedGuide>
where
    F: FnMut(&str) -> Result<String>,
{
    load_guide_in(&cache_dir(), source, force_refresh, decode_pob)
}

fn resolve_pob_site_raw_url_parsed(u: &ParsedAllowedUrl) -> Option<(String, String)> {
    match u.host.as_str() {
        "pobb.in" => {
            let rest = u.path.strip_prefix('/')?;
            let rest = rest.strip_prefix("pob/").unwrap_or(rest);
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
            let rest = u.path.strip_prefix("/pob/")?;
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

fn is_generic_planner_slug(id: &str) -> bool {
    matches!(
        id.to_lowercase().as_str(),
        "create" | "build" | "builds" | "new" | "guides" | "poe2" | "planner" | "import"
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

fn extract_maxroll_planner_id(parsed_url: &ParsedAllowedUrl) -> Result<String> {
    if let Some(tail) = parsed_url.path.strip_prefix("/poe2/planner/") {
        let id = tail.split('/').next().unwrap_or("").trim();
        if is_safe_id(id) && !is_generic_planner_slug(id) {
            return Ok(id.to_string());
        }
        return Err(anyhow!("Invalid Maxroll planner ID in URL"));
    }
    if !parsed_url.path.starts_with("/poe2/build-guides/") {
        return Err(anyhow!("Unsupported Maxroll guide URL path"));
    }
    let safe_url = format!("https://maxroll.gg{}", parsed_url.path);
    let (code, html) = http_get(&safe_url, &[])?;
    if code != 200 {
        return Err(anyhow!("Failed to load Maxroll guide page (HTTP {code})"));
    }
    extract_maxroll_planner_id_from_html(&html)
        .filter(|id| is_safe_id(id))
        .ok_or_else(|| anyhow!("Could not find embedded Maxroll planner ID on {safe_url}"))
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
    if low.contains("endgame") || low.contains("t15") || low.contains("pinnacle") {
        return (65, 100);
    }
    if low.contains("campaign")
        || low.contains("swap")
        || low.contains("act")
        || low.contains("cruel")
    {
        return (22, 64);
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
        "Helm" | "Helmet" => "Helmet",
        "BodyArmour" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" => "Weapon 1",
        "Offhand" | "Weapon2" | "Weapon 2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring3" | "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Amulet" => "Amulet",
        "Belt" => "Belt",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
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
        other => other,
    }
}

pub fn normalize_pob_slot(slot: &str) -> String {
    normalize_pob_slot_str(slot).to_string()
}

fn humanize_maxroll_stat_key(key: &str) -> Option<&'static str> {
    let k = key.to_lowercase();
    if k.contains("maximum_life") || k == "base_life" {
        Some("Maximum Life")
    } else if k.contains("physical_damage_reduction_rating")
        || (k.contains("armour") && !k.contains("elemental"))
    {
        Some("Armour")
    } else if k.contains("armour") && k.contains("elemental") {
        Some("Armour applies to Ele")
    } else if k.contains("block") {
        Some("Block Chance")
    } else if k.contains("movement_velocity") || k.contains("movement_speed") {
        Some("Movement Speed")
    } else if k.contains("fire_damage_resistance") {
        Some("Fire Resistance")
    } else if k.contains("cold_damage_resistance") {
        Some("Cold Resistance")
    } else if k.contains("lightning_damage_resistance") {
        Some("Lightning Resistance")
    } else if k.contains("chaos_damage_resistance") {
        Some("Chaos Resistance")
    } else if k.contains("all_elemental_resistances") || k.contains("resist_all_elements") {
        Some("Elemental Resistances")
    } else if k.contains("spirit") {
        Some("Spirit")
    } else if k.contains("energy_shield") {
        Some("Energy Shield")
    } else if k.contains("evasion") {
        Some("Evasion")
    } else if k.contains("attack_speed") {
        Some("Attack Speed")
    } else if k.contains("cast_speed") {
        Some("Cast Speed")
    } else if k.contains("critical_strike_chance") {
        Some("Critical Chance")
    } else if k.contains("critical_strike_multiplier") || k.contains("critical_damage") {
        Some("Critical Damage")
    } else if k.contains("accuracy") {
        Some("Accuracy")
    } else if k.contains("physical_damage") {
        Some("Physical Damage")
    } else if k.contains("fire_damage")
        || k.contains("cold_damage")
        || k.contains("lightning_damage")
        || k.contains("elemental_damage")
    {
        Some("Elemental Damage")
    } else if k.contains("skill_level") || k.contains("gem_level") || k.contains("melee_skill") {
        Some("+Skill Levels")
    } else if k.contains("strength") {
        Some("Strength")
    } else if k.contains("dexterity") {
        Some("Dexterity")
    } else if k.contains("intelligence") {
        Some("Intelligence")
    } else if k.contains("all_attributes") {
        Some("All Attributes")
    } else if k.contains("light_radius") {
        Some("Light Radius")
    } else if k.contains("life_regeneration") || k.contains("life_regen") {
        Some("Life Regen")
    } else if k.contains("life_leech") {
        Some("Life Leech")
    } else if k.contains("mana_regeneration") {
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
    }
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

fn is_enemy_or_penetration_res_line(m: &str) -> bool {
    m.contains("penetrates")
        || m.contains("penetrate ")
        || m.contains("enemies have -")
        || (m.contains("enemies ") && m.contains("resistance"))
        || (m.contains("enemy ") && m.contains("resistance"))
        || (m.contains("ignore ") && m.contains("resistance"))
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

fn humanize_pob_mod_lower_stack(m: &str) -> ([&'static str; 4], usize) {
    if m.is_empty() || m.starts_with('-') || m.starts_with('{') {
        return ([""; 4], 0);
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
        return ([""; 4], 0);
    }

    let res_mask = extract_resist_mask(m);
    if res_mask != 0 {
        return resist_mask_to_stack(res_mask);
    }
    if m.contains("resistance") && is_enemy_or_penetration_res_line(m) {
        return ([""; 4], 0);
    }

    let tag = if m.contains("maximum life") {
        Some("Maximum Life")
    } else if line_is_armour_mod(m) && m.contains("elemental") {
        Some("Armour applies to Ele")
    } else if line_is_armour_mod(m) {
        Some("Armour")
    } else if line_is_block_chance_mod(m) {
        Some("Block Chance")
    } else if m.contains("movement speed") {
        Some("Movement Speed")
    } else if m.contains("spirit") {
        Some("Spirit")
    } else if m.contains("energy shield") {
        Some("Energy Shield")
    } else if m.contains("evasion") {
        Some("Evasion")
    } else if m.contains("attack speed") {
        Some("Attack Speed")
    } else if m.contains("cast speed") {
        Some("Cast Speed")
    } else if line_is_crit_damage_mod(m) {
        Some("Critical Damage")
    } else if line_is_crit_chance_mod(m) {
        Some("Critical Chance")
    } else if m.contains("accuracy") {
        Some("Accuracy")
    } else if m.contains("level of all") {
        Some("+Skill Levels")
    } else if m.contains("physical damage") {
        Some("Physical Damage")
    } else if m.contains("fire damage")
        || m.contains("cold damage")
        || m.contains("lightning damage")
        || m.contains("elemental damage")
    {
        Some("Elemental Damage")
    } else if m.contains("all attributes") {
        Some("All Attributes")
    } else if m.contains("strength") {
        Some("Strength")
    } else if m.contains("dexterity") {
        Some("Dexterity")
    } else if m.contains("intelligence") {
        Some("Intelligence")
    } else if m.contains("light radius") {
        Some("Light Radius")
    } else if m.contains("regenerate") && m.contains("life") {
        Some("Life Regen")
    } else if m.contains("leech") && m.contains("life") {
        Some("Life Leech")
    } else if m.contains("mana regeneration") {
        Some("Mana Regen")
    } else if m.contains("rarity of items") {
        Some("Item Rarity")
    } else if m.contains("area of effect") {
        Some("Area of Effect")
    } else if m.contains("thorns") {
        Some("Thorns")
    } else if line_is_stun_mod(m) {
        Some("Stun")
    } else {
        None
    };
    match tag {
        Some(t) => ([t, "", "", ""], 1),
        None => ([""; 4], 0),
    }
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

fn fetch_maxroll_guide(parsed_url: &ParsedAllowedUrl, orig_url: &str) -> Result<ParsedGuide> {
    let planner_id = extract_maxroll_planner_id(parsed_url)?;
    let api_url = format!("https://planners.maxroll.gg/profiles/poe2/{planner_id}");
    let (code, body) = http_get(&api_url, &[])?;
    if code != 200 {
        return Err(anyhow!(
            "Failed to fetch Maxroll planner {planner_id} (HTTP {code})"
        ));
    }
    let outer: Value = serde_json::from_str(&body)?;
    let title = outer
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Maxroll PoE 2 Guide")
        .to_string();
    let inner_str = outer
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Maxroll planner missing data payload"))?;
    let data: Value = serde_json::from_str(inner_str)?;
    let all_items = data.get("items").and_then(|v| v.as_object());

    let profiles = data
        .get("profiles")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("Maxroll planner has no profiles"))?;

    let mut stages = Vec::new();
    let total = profiles.len();
    for (idx, p) in profiles.iter().enumerate() {
        let name = p
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Stage")
            .to_string();
        let (min_level, max_level) = infer_stage_level_range(&name, idx, total);

        // Passive history (ordered node IDs, O(1) dedupe via HashSet)
        let mut passive_order = Vec::new();
        let mut seen_passives = HashSet::new();
        if let Some(pv) = p.get("passives") {
            let active_idx = pv.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = pv.get("variants").and_then(|v| v.as_array())
                && let Some(var) = variants.get(active_idx).or_else(|| variants.first())
                    && let Some(hist) = var.get("history").and_then(|v| v.as_array()) {
                        passive_order.reserve(hist.len());
                        for n in hist {
                            if let Some(id) = n.as_i64()
                                && seen_passives.insert(id) {
                                    passive_order.push(id);
                                }
                        }
                    }
        }

        // Skill groups from active step (or first step)
        let mut skill_groups = Vec::new();
        if let Some(sk) = p.get("skills") {
            let step_idx = sk.get("step").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(steps) = sk.get("steps").and_then(|v| v.as_array())
                && let Some(st) = steps.get(step_idx).or_else(|| steps.first())
                    && let Some(slist) = st.get("skills").and_then(|v| v.as_array()) {
                        for grp in slist {
                            if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                                let mut ids: Vec<String> = gems
                                    .iter()
                                    .filter_map(|g| g.get("id").and_then(|x| x.as_str()))
                                    .map(|s| s.to_string())
                                    .collect();
                                if !ids.is_empty() {
                                    let active_id = ids.remove(0);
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
        if let Some(eq) = p.get("equipment") {
            let active_idx = eq.get("active").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(variants) = eq.get("variants").and_then(|v| v.as_array())
                && let Some(var) = variants.get(active_idx).or_else(|| variants.first())
                    && let Some(map) = var.get("items").and_then(|v| v.as_object()) {
                        for (slot_key, item_id_val) in map {
                            if slot_key.starts_with("Flask") || slot_key.starts_with("Charm") {
                                continue;
                            }
                            let item_id_cow: Option<Cow<'_, str>> = item_id_val
                                .as_str()
                                .map(Cow::Borrowed)
                                .or_else(|| item_id_val.as_i64().map(|n| Cow::Owned(n.to_string())));
                            let Some(id_str) = item_id_cow else {
                                continue;
                            };
                            let Some(item_obj) = all_items.and_then(|m| m.get(id_str.as_ref()))
                            else {
                                continue;
                            };
                            let norm_slot = normalize_maxroll_slot(slot_key);
                            let entry = slot_affixes.entry(norm_slot.clone()).or_default();

                            // If unique, record unique base/name hint
                            if item_obj.get("rarity").and_then(|v| v.as_str()) == Some("unique")
                                && let Some(uname) = item_obj.get("name").and_then(|v| v.as_str()) {
                                    let tag = format!("Unique: {uname}");
                                    if !entry.contains(&tag) {
                                        entry.push(tag);
                                    }
                                }
                            // Check item properties (armour / block / evasion / es)
                            if let Some(props) =
                                item_obj.get("properties").and_then(|v| v.as_object())
                            {
                                if props.get("armour").and_then(|v| v.as_f64()).unwrap_or(0.0) > 0.0
                                    && !entry.iter().any(|x| x == "Armour")
                                {
                                    entry.push("Armour".to_string());
                                }
                                if props.get("block").and_then(|v| v.as_f64()).unwrap_or(0.0) > 0.0
                                    && !entry.iter().any(|x| x == "Block Chance")
                                {
                                    entry.push("Block Chance".to_string());
                                }
                            }
                            // Extract explicit + implicit + enchant stats
                            if let Some(stats_obj) =
                                item_obj.get("stats").and_then(|v| v.as_object())
                            {
                                for bucket in ["explicit", "implicit", "fractured", "enchant"] {
                                    if let Some(bmap) =
                                        stats_obj.get(bucket).and_then(|v| v.as_object())
                                    {
                                        for stat_key in bmap.keys() {
                                            if let Some(human) = humanize_maxroll_stat_key(stat_key)
                                                && !entry.iter().any(|x| x == human) {
                                                    entry.push(human.to_string());
                                                }
                                        }
                                    }
                                }
                            }
                        }
                    }
        }

        // Ensure sensible defaults if a stage had empty equipment stats
        if slot_affixes
            .get("Weapon 2")
            .is_none_or(|v| v.is_empty())
            && name.to_lowercase().contains("shield")
        {
            slot_affixes.insert(
                "Weapon 2".to_string(),
                vec![
                    "Armour".into(),
                    "Block Chance".into(),
                    "Maximum Life".into(),
                    "Elemental Resistances".into(),
                ],
            );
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

    let mut best: Option<((u32, u32), PathBuf)> = None;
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
        let ver = (maj, min);
        if best.as_ref().is_none_or(|(bv, _)| ver >= *bv) {
            best = Some((ver, tree_json));
        }
    }

    let Some((_, tree_json)) = best else {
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

fn pob_tree_string_ids() -> &'static HashMap<String, i64> {
    static CACHE: OnceLock<HashMap<String, i64>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let cfg = crate::config::AppConfig::try_load()
            .map(|(c, _)| c)
            .unwrap_or_default();
        let tree_root = cfg.resolve_pob_dir().join("TreeData");
        load_pob_tree_string_ids_from_dir(&tree_root)
    })
}

fn normalize_poe2_build_slot(slot: &str) -> Option<&'static str> {
    let norm = match slot {
        "Helm" | "Helm1" | "Helmet" => "Helmet",
        "BodyArmour" | "BodyArmour1" | "Body Armour" => "Body Armour",
        "Weapon" | "Weapon1" | "Weapon 1" => "Weapon 1",
        "Weapon2" | "Weapon 2" | "Offhand" | "Offhand1" | "Offhand2" => "Weapon 2",
        "Ring" | "Ring1" | "Ring2" | "Ring3" | "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Amulet" | "Amulet1" => "Amulet",
        "Belt" | "Belt1" => "Belt",
        "Gloves" | "Gloves1" => "Gloves",
        "Boots" | "Boots1" => "Boots",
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
    trimmed.trim_start_matches(['-', '*', '•']).trim()
}

fn extract_poe2_build_slot_affixes(val: &Value) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let Some(slots) = val.get("inventory_slots").and_then(|v| v.as_array()) else {
        return slot_affixes;
    };
    let mut low_buf = String::with_capacity(128);
    for slot in slots {
        let Some(inv_id) = slot.get("inventory_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(norm_slot) = normalize_poe2_build_slot(inv_id) else {
            continue;
        };
        let Some(text) = slot.get("additional_text").and_then(|v| v.as_str()) else {
            continue;
        };
        let entry = slot_affixes.entry(norm_slot.to_string()).or_default();
        for raw_line in text.lines() {
            let clean = strip_numbered_prefix(raw_line);
            if clean.is_empty() || clean.starts_with('-') || clean.starts_with('{') {
                continue;
            }
            low_buf.clear();
            for ch in clean.chars() {
                for lc in ch.to_lowercase() {
                    low_buf.push(lc);
                }
            }
            let (tags, len) = humanize_pob_mod_lower_stack(&low_buf);
            for &human in &tags[..len] {
                if !entry.iter().any(|x| x == human) {
                    entry.push(human.to_string());
                }
            }
        }
    }
    slot_affixes
}

fn poe2_build_stage_rank_and_levels(name: &str) -> (u8, i64, i64) {
    let low = name.to_lowercase();
    if low.contains("act 1") || low.contains("act1") {
        (1, 1, 15)
    } else if low.contains("act 2") || low.contains("act2") {
        (2, 16, 28)
    } else if low.contains("act 3") || low.contains("act3") {
        (3, 29, 42)
    } else if low.contains("act 4") || low.contains("act4") {
        (4, 43, 52)
    } else if low.contains("act 5") || low.contains("act 6") || low.contains("cruel") {
        (5, 53, 64)
    } else if low.contains("early endgame") || low.contains("pre ") || low.contains("starter") {
        (6, 65, 74)
    } else if low.contains("swap") {
        (7, 75, 82)
    } else if low.contains("mid") {
        (8, 83, 90)
    } else if low.contains("high") || low.contains("pinnacle") || low.contains("uber") {
        (9, 91, 100)
    } else if low.contains("endgame") {
        (8, 65, 100)
    } else {
        (50, 1, 100)
    }
}

fn parse_poe2_build_stage_with_map(
    raw: &str,
    string_ids: &HashMap<String, i64>,
    compact_stage_name: bool,
) -> Result<(String, u8, ParsedGuideStage)> {
    let val: Value = serde_json::from_str(raw).context("invalid .build JSON")?;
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

fn parse_poe2_build_file(raw: &str, src: &str) -> Result<ParsedGuide> {
    let string_ids = pob_tree_string_ids();
    let (title, _, stage) = parse_poe2_build_stage_with_map(raw, string_ids, false)?;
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
) -> Result<ParsedGuide> {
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
        return Err(anyhow!("No .build files found in {}", dir.display()));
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

fn parse_poe2_build_dir(dir: &Path, src: &str) -> Result<ParsedGuide> {
    parse_poe2_build_dir_with_map(dir, src, pob_tree_string_ids())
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
        "has alt variant:",
        "alt variant:",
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

fn extract_pob_xml_slot_affixes(xml: &str) -> HashMap<String, Vec<String>> {
    let mut slot_affixes: HashMap<String, Vec<String>> = HashMap::new();
    let Some((_, items_part)) = xml.split_once("<Items") else {
        return slot_affixes;
    };
    let items_sec = items_part
        .split_once("</Items>")
        .map(|(a, _)| a)
        .unwrap_or(items_part);
    let items_hdr = items_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
    let active_set_id = extract_xml_attr(items_hdr, "activeItemSet")
        .unwrap_or(Cow::Borrowed("1"));

    // 1. Collect all <Item id="N">raw text</Item> (skipping self-closing <Item .../>)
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
        return slot_affixes;
    }

    // 2. Pick active <ItemSet> (skipping self-closing <ItemSet .../>; fallback to first, or direct <Slot>s)
    let mut slot_scope: &str = items_sec;
    let mut active_set_hdr: Option<&str> = None;
    let mut first_set: Option<(&str, &str)> = None;
    let mut found_active = false;
    for chunk in items_sec.split("<ItemSet ").skip(1) {
        let Some((hdr, rest)) = chunk.split_once('>') else {
            continue;
        };
        if hdr.trim_end().ends_with('/') {
            continue;
        }
        let body = rest.split_once("</ItemSet>").map(|(a, _)| a).unwrap_or(rest);
        if first_set.is_none() {
            first_set = Some((hdr, body));
        }
        if extract_xml_attr(hdr, "id").as_deref() == Some(active_set_id.as_ref()) {
            slot_scope = body;
            active_set_hdr = Some(hdr);
            found_active = true;
            break;
        }
    }
    if !found_active
        && let Some((fh, fs)) = first_set
    {
        slot_scope = fs;
        active_set_hdr = Some(fh);
    }

    let active_weapon_set = parse_active_weapon_set(active_set_hdr, items_hdr);
    let mut low_buf = String::with_capacity(96);

    // 3. Extract target affixes per equipped slot (respecting active Weapon Set 1 / Swap / Set 3)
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
        let entry = match slot_affixes.get_mut(norm_slot) {
            Some(e) => e,
            None => slot_affixes.entry(norm_slot.to_string()).or_default(),
        };

        let unescaped = xml_unescape_cow(raw_item);
        let mut iter = unescaped
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .peekable();
        let mut is_unique = false;
        let mut name_line: Option<&str> = None;

        // Fast-path: 99.9% of PoB XML items start directly with `Rarity:` on the first non-empty line.
        let saw_rarity = iter.peek().is_some_and(|l| l.starts_with("Rarity:"))
            || unescaped.contains("Rarity:");
        if saw_rarity {
            while let Some(line) = iter.next() {
                if let Some(r) = line.strip_prefix("Rarity:") {
                    let r_t = r.trim();
                    let is_u = r_t.eq_ignore_ascii_case("unique");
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
                            iter.next();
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
            let tag = format!("Unique: {uname}");
            if !entry.contains(&tag) {
                entry.push(tag);
            }
        }

        for line in iter {
            // Strip leading PoB XML tag prefixes like "{tags:life}{range:0.5}"
            let mut clean = line;
            while clean.starts_with('{') {
                if let Some((_, rest)) = clean.split_once('}') {
                    clean = rest.trim();
                } else {
                    break;
                }
            }
            if clean.is_empty()
                || clean.starts_with('<')
                || is_pob_xml_meta_line(clean)
                || fast_is_property_line(clean)
            {
                continue;
            }
            lowercase_into(clean, &mut low_buf);
            if crate::affix::is_downside_mod(&low_buf) {
                continue;
            }
            let (tags, tag_len) = humanize_pob_mod_lower_stack(&low_buf);
            for &human in &tags[..tag_len] {
                if !entry.iter().any(|x| x == human) {
                    entry.push(human.to_string());
                }
            }
        }
    }

    slot_affixes
}

pub fn parse_pob_xml_guide(xml: &str, src: &str, provider: &str) -> Result<ParsedGuide> {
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

    // Extract skills from <Skills> section, respecting activeSkillSet when <SkillSet> blocks exist
    let mut skill_groups = Vec::new();
    if let Some((_, skills_part)) = xml.split_once("<Skills") {
        let skills_sec = skills_part
            .split_once("</Skills>")
            .map(|(a, _)| a)
            .unwrap_or(skills_part);
        let skills_hdr = skills_sec.split_once('>').map(|(a, _)| a).unwrap_or("");
        let active_set_id = extract_xml_attr(skills_hdr, "activeSkillSet")
            .unwrap_or(Cow::Borrowed("1"));

        let mut skill_scope: &str = skills_sec;
        let mut first_set: Option<&str> = None;
        let mut found_active = false;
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
            if first_set.is_none() {
                first_set = Some(body);
            }
            if extract_xml_attr(hdr, "id").as_deref() == Some(active_set_id.as_ref()) {
                skill_scope = body;
                found_active = true;
                break;
            }
        }
        if !found_active
            && let Some(fs) = first_set
        {
            skill_scope = fs;
        }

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
    }

    // Extract slot target affixes from <Items> / <Slot>
    let mut slot_affixes = extract_pob_xml_slot_affixes(xml);
    skill_groups.shrink_to_fit();
    slot_affixes.shrink_to_fit();
    for v in slot_affixes.values_mut() {
        v.shrink_to_fit();
    }

    // Extract each <Spec ... nodes="..."> as a stage (slice into `<Tree` when present to avoid
    // scanning the entire XML twice, and move `skill_groups` + `slot_affixes` into the last stage).
    let tree_scope = xml
        .split_once("<Tree")
        .map(|(_, rest)| rest.split_once("</Tree>").map(|(a, _)| a).unwrap_or(rest))
        .unwrap_or(xml);
    let spec_chunks: Vec<&str> = tree_scope.split("<Spec ").skip(1).collect();
    let total_specs = spec_chunks.len();
    let mut stages = Vec::with_capacity(total_specs.max(1));
    if total_specs == 0 {
        stages.push(ParsedGuideStage {
            name: "Main".into(),
            min_level: 1,
            max_level: 100,
            passive_order: Vec::new(),
            skill_groups,
            slot_affixes,
            notes: Vec::new(),
        });
    } else {
        let mut skill_groups_opt = Some(skill_groups);
        let mut slot_affixes_opt = Some(slot_affixes);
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
            let is_last = idx + 1 == total_specs;
            let (sg, sa) = if is_last {
                (
                    skill_groups_opt.take().unwrap_or_default(),
                    slot_affixes_opt.take().unwrap_or_default(),
                )
            } else {
                (
                    skill_groups_opt.as_ref().cloned().unwrap_or_default(),
                    slot_affixes_opt.as_ref().cloned().unwrap_or_default(),
                )
            };
            stages.push(ParsedGuideStage {
                name: sname,
                min_level: min_l,
                max_level: max_l,
                passive_order,
                skill_groups: sg,
                slot_affixes: sa,
                notes: Vec::new(),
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
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let trimmed = base
        .trim_start_matches("SkillGem")
        .trim_start_matches("SupportGem");
    if trimmed.is_empty() {
        return base.to_string();
    }
    let mut out = String::with_capacity(trimmed.len() + 4);
    for (i, ch) in trimmed.chars().enumerate() {
        if i > 0 && ch.is_uppercase() {
            out.push(' ');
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
        && idx < guide.stages.len() {
            return idx;
        }
    if char_level > 0 {
        for (i, st) in guide.stages.iter().enumerate() {
            if char_level >= st.min_level && char_level <= st.max_level {
                return i;
            }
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
    let any_contains = |needle: &str| pos_lines.iter().any(|l| l.contains(needle));
    let any_line = |pred: fn(&str) -> bool| pos_lines.iter().any(|l| pred(l));

    match target {
        "Maximum Life" => any_contains("maximum life"),
        "Armour" => meta.props.armour > 0.0 || any_line(line_is_armour_mod),
        "Armour applies to Ele" => {
            pos_lines
                .iter()
                .any(|l| line_is_armour_mod(l) && l.contains("elemental"))
        }
        "Block Chance" => meta.props.block_chance > 0.0 || any_line(line_is_block_chance_mod),
        "Movement Speed" => any_contains("movement speed"),
        "Fire Resistance" => (resist_union & (RES_FIRE | RES_ALL_ELE)) != 0,
        "Cold Resistance" => (resist_union & (RES_COLD | RES_ALL_ELE)) != 0,
        "Lightning Resistance" => (resist_union & (RES_LIGHT | RES_ALL_ELE)) != 0,
        "Chaos Resistance" => (resist_union & RES_CHAOS) != 0,
        "Elemental Resistances" => {
            (resist_union & (RES_ALL_ELE | RES_FIRE | RES_COLD | RES_LIGHT)) != 0
        }
        "Spirit" => any_contains("spirit"),
        "Energy Shield" => meta.props.energy_shield > 0.0 || any_contains("energy shield"),
        "Evasion" => meta.props.evasion > 0.0 || any_contains("evasion"),
        "Attack Speed" => any_contains("attack speed"),
        "Cast Speed" => any_contains("cast speed"),
        "Critical Chance" => any_line(line_is_crit_chance_mod),
        "Critical Damage" => any_line(line_is_crit_damage_mod),
        "Accuracy" => any_contains("accuracy"),
        "Physical Damage" => meta.props.phys_dps > 0.0 || any_contains("physical damage"),
        "Elemental Damage" => {
            meta.props.ele_dps > 0.0
                || pos_lines.iter().any(|l| {
                    l.contains("fire damage")
                        || l.contains("cold damage")
                        || l.contains("lightning damage")
                        || l.contains("elemental damage")
                })
        }
        "+Skill Levels" => any_contains("level of all"),
        "Strength" => pos_lines
            .iter()
            .any(|l| l.contains("strength") || l.contains("all attributes")),
        "Dexterity" => pos_lines
            .iter()
            .any(|l| l.contains("dexterity") || l.contains("all attributes")),
        "Intelligence" => pos_lines
            .iter()
            .any(|l| l.contains("intelligence") || l.contains("all attributes")),
        "All Attributes" => any_contains("all attributes"),
        "Light Radius" => any_contains("light radius"),
        "Life Regen" => pos_lines
            .iter()
            .any(|l| l.contains("regenerate") && l.contains("life")),
        "Life Leech" => pos_lines
            .iter()
            .any(|l| l.contains("leech") && l.contains("life")),
        "Mana Regen" => any_contains("mana regeneration"),
        "Item Rarity" => any_contains("rarity of items"),
        "Area of Effect" => any_contains("area of effect"),
        "Thorns" => any_contains("thorns"),
        "Stun" => any_line(line_is_stun_mod),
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
        assert_eq!(infer_stage_level_range("0.3.1 Pinnacle Boss", 1, 2), (65, 100));
        assert_eq!(infer_stage_level_range("PoE 2 Act 3", 0, 2), (22, 64));
        assert_eq!(infer_stage_level_range("Act 1-3 Campaign", 0, 2), (22, 64));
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
        assert!(boots.contains(&"Maximum Life".to_string()));
        assert!(boots.contains(&"Cold Resistance".to_string()));
        assert!(!boots.contains(&"Spirit".to_string()), "item name 'Spirit Crest' must not become an affix");
        assert!(!boots.contains(&"Armour".to_string()), "property line 'Armour: 120' must not become an affix");
        assert!(!boots.contains(&"Fire Resistance".to_string()), "downside '-15% Fire Res' must be skipped");
        assert!(!boots.contains(&"Movement Speed".to_string()), "downside '10% reduced MS' must be skipped");
    }

    #[test]
    fn try_load_cached_or_local_guide_never_fetches_remote_and_handles_local_and_pob_code() {
        let tmp_cache = std::env::temp_dir().join(format!(
            "poe2_wave3_guide_cache_{}_{}",
            std::process::id(),
            GUIDE_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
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
            GUIDE_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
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
}
