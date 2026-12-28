use super::{FetchedGuide, HttpClientError, OVERLAY_UA, parse_pob_site_response};
use poe2_core::text::strip_ascii_prefix_ci;
use poe2_core::url::curl_escape_cfg;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;

const MAX_GUIDE_REDIRECTS: usize = 5;
const MAX_GUIDE_HTTP_STDOUT_BYTES: u64 = 20 * 1024 * 1024;
const MAX_CURL_STDERR_BYTES: u64 = 64 * 1024;

pub(crate) fn run_curl_bounded(
    cmd: &mut Command,
    stdin_data: Option<&[u8]>,
    max_stdout: u64,
    max_stderr: u64,
    context: &str,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), HttpClientError> {
    cmd.stdin(if stdin_data.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(HttpClientError::Spawn)?;

    if let Some(data) = stdin_data {
        let write_res = if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(data)
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "curl stdin unavailable",
            ))
        };
        if let Err(source) = write_res {
            let _ = child.kill();
            let _ = child.wait();
            return Err(HttpClientError::Io {
                context: format!("Failed to write curl stdin for {context}"),
                source,
            });
        }
    }

    let stderr_handle = child.stderr.take().map(|err_pipe| {
        thread::Builder::new()
            .name("curl-stderr".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut buf = Vec::new();
                let res = err_pipe.take(max_stderr + 1).read_to_end(&mut buf);
                (res, buf)
            })
    });

    let mut stdout_buf = Vec::new();
    let stdout_res = match child.stdout.take() {
        Some(out_pipe) => out_pipe.take(max_stdout + 1).read_to_end(&mut stdout_buf),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "curl stdout unavailable",
        )),
    };

    if let Err(source) = stdout_res {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(Ok(h)) = stderr_handle {
            let _ = h.join();
        }
        return Err(HttpClientError::Io {
            context: format!("Failed to read curl stdout for {context}"),
            source,
        });
    }

    if stdout_buf.len() as u64 > max_stdout {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(Ok(h)) = stderr_handle {
            let _ = h.join();
        }
        return Err(HttpClientError::MalformedResponse(
            "curl response exceeded maximum allowed size",
        ));
    }

    let stderr_buf = match stderr_handle {
        Some(Ok(h)) => match h.join() {
            Ok((Ok(_), buf)) => buf,
            Ok((Err(source), _)) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HttpClientError::Io {
                    context: format!("Failed to read curl stderr for {context}"),
                    source,
                });
            }
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    };

    if stderr_buf.len() as u64 > max_stderr {
        let _ = child.kill();
        let _ = child.wait();
        return Err(HttpClientError::MalformedResponse(
            "curl stderr exceeded maximum allowed size",
        ));
    }

    let status = child.wait().map_err(|source| HttpClientError::Io {
        context: format!("Failed waiting for curl on {context}"),
        source,
    })?;
    Ok((status, stdout_buf, stderr_buf))
}

fn validate_curl_headers(headers: &[(&str, &str)]) -> Result<(), HttpClientError> {
    for &(k, v) in headers {
        if k.is_empty()
            || k.starts_with('@')
            || k.chars()
                .any(|c| c == ':' || c.is_whitespace() || c.is_control())
        {
            return Err(HttpClientError::Parse(format!(
                "invalid HTTP header name: {k:?}"
            )));
        }
        if v.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
            return Err(HttpClientError::Parse(format!(
                "invalid HTTP header value for {k:?}"
            )));
        }
    }
    Ok(())
}

pub(super) fn parse_curl_dump(
    stdout: &str,
) -> Result<(u16, Option<String>, String), HttpClientError> {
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

pub(super) fn resolve_and_validate_redirect(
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
    validate_curl_headers(headers)?;

    let mut cmd = Command::new("curl");
    cmd.args([
        "-q",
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

    let cfg_buf = if !headers.is_empty() {
        cmd.args(["-K", "-"]);
        let mut cfg = String::new();
        for (k, v) in headers {
            let _ = writeln!(
                cfg,
                "header = \"{}: {}\"",
                curl_escape_cfg(k),
                curl_escape_cfg(v)
            );
        }
        Some(cfg)
    } else {
        None
    };
    cmd.arg("--").arg(url);

    let (status, stdout, stderr) = run_curl_bounded(
        &mut cmd,
        cfg_buf.as_deref().map(str::as_bytes),
        MAX_GUIDE_HTTP_STDOUT_BYTES,
        MAX_CURL_STDERR_BYTES,
        url,
    )?;

    if !status.success() {
        return Err(HttpClientError::CurlFailed {
            status: status.code(),
            stderr: format!("{url}: {}", String::from_utf8_lossy(&stderr).trim()),
        });
    }
    let text = String::from_utf8_lossy(&stdout);
    parse_curl_dump(&text)
}

pub(super) fn http_get_with<F>(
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
        let hop_headers = if cur_host == orig_host { headers } else { &[] };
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedAllowedUrl {
    pub(super) host: String,
    pub(super) path: String,
}

pub(super) fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Strictly validates a guide URL against the exact host allowlist.
/// Rejects whitespace/control chars, userinfo (`@`), ports/IPv6 (`:`), IP literals,
/// non-HTTP(S) schemes, and path traversal (`..` / `%` / `\`).
pub(super) fn parse_allowed_url(url: &str) -> Option<ParsedAllowedUrl> {
    if url.is_empty()
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }

    let rest =
        strip_ascii_prefix_ci(url, "https://").or_else(|| strip_ascii_prefix_ci(url, "http://"))?;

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

pub(super) fn resolve_pob_site_raw_url_parsed(u: &ParsedAllowedUrl) -> Option<(String, String)> {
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
            Some((
                "pob.codes".into(),
                format!("https://api.pob.codes/{id}/raw"),
            ))
        }
        "pastebin.com" => {
            let rest = u.path.strip_prefix('/')?;
            let rest = rest.strip_prefix("raw/").unwrap_or(rest);
            let id = rest.split('/').next()?;
            if !is_safe_id(id) {
                return None;
            }
            Some(("Pastebin".into(), format!("https://pastebin.com/raw/{id}")))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PoeNinjaCharacterRef {
    pub(super) league: String,
    pub(super) account: String,
    pub(super) character: String,
}

pub(super) fn parse_poe_ninja_character_url(u: &ParsedAllowedUrl) -> Option<PoeNinjaCharacterRef> {
    if !matches!(u.host.as_str(), "poe.ninja" | "poe2.ninja") {
        return None;
    }
    let segs: Vec<&str> = u.path.split('/').filter(|s| !s.is_empty()).collect();
    let tail = match segs.as_slice() {
        [
            "poe2",
            "builds",
            league,
            "character",
            account,
            character,
            ..,
        ] => (*league, *account, *character),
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

pub(super) fn fetch_poe_ninja_character_with<H>(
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
            Ok((code, body)) => match parse_pob_site_response(orig_url, "poe.ninja", code, &body) {
                Ok(fetched) => return Ok(fetched),
                Err(e) => last_err = format!("HTTP {code} ({e})"),
            },
            Err(e) => last_err = e.to_string(),
        }
    }

    Err(HttpClientError::Parse(format!(
        "Could not fetch PoB export for poe.ninja character '{}' in '{}' ({last_err}). Open the character on poe.ninja, click 'Copy PoB code', and paste the code or /pob/ link here.",
        char_ref.character, char_ref.league
    )))
}
