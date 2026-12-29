use std::io::{BufRead, BufReader, ErrorKind, IoSlice, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_COUNT: usize = 64;

#[derive(Debug)]
pub(super) struct HttpHeaders {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) host: Option<String>,
    pub(super) origin: Option<String>,
    pub(super) sec_fetch_site: Option<String>,
    pub(super) sec_fetch_mode: Option<String>,
    pub(super) content_type: Option<String>,
    pub(super) content_len: Option<usize>,
    pub(super) expect_continue: bool,
}

#[inline]
fn matches_host_opt_port(h: &str, expected: &str, port: u16) -> bool {
    if h.eq_ignore_ascii_case(expected) {
        return true;
    }
    if h.len() > expected.len() + 1
        && h.get(..expected.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(expected))
        && let Some(p_str) = h[expected.len()..].strip_prefix(':')
    {
        return !p_str.is_empty()
            && !p_str.starts_with('0')
            && p_str.bytes().all(|b| b.is_ascii_digit())
            && p_str.parse::<u16>() == Ok(port);
    }
    false
}

#[inline]
fn matches_prefix_port(s: &str, prefix: &str, port: u16) -> bool {
    if s.len() > prefix.len()
        && s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    {
        let p_str = &s[prefix.len()..];
        return !p_str.is_empty()
            && !p_str.starts_with('0')
            && p_str.bytes().all(|b| b.is_ascii_digit())
            && p_str.parse::<u16>() == Ok(port);
    }
    false
}

pub(super) fn is_allowed_host(host: &str, port: u16) -> bool {
    let h = host.trim();
    matches_host_opt_port(h, "127.0.0.1", port)
        || matches_host_opt_port(h, "localhost", port)
        || matches_host_opt_port(h, "[::1]", port)
}

pub(super) fn is_allowed_origin(origin: &str, port: u16) -> bool {
    let o = origin.trim();
    o.eq_ignore_ascii_case("https://www.pathofexile.com")
        || o.eq_ignore_ascii_case("https://pathofexile.com")
        || matches_prefix_port(o, "http://127.0.0.1:", port)
        || matches_prefix_port(o, "http://localhost:", port)
}

pub(super) fn is_sec_fetch_allowed(hdrs: &HttpHeaders) -> bool {
    if hdrs.origin.is_some() {
        return true;
    }
    if hdrs
        .sec_fetch_site
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"))
    {
        return hdrs
            .sec_fetch_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("navigate"));
    }
    true
}

pub(super) fn is_json_content_type(ct: Option<&str>) -> bool {
    ct.is_some_and(|v| {
        v.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/json")
    })
}

fn read_bounded_line_into<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
    deadline: Instant,
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<bool, (u16, &'static str, &'static str)> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err((408, "Request Timeout", "request timed out"));
        }
        set_timeout(reader, deadline.saturating_duration_since(now));
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err((408, "Request Timeout", "request timed out"));
            }
            Err(_) => return Err((400, "Bad Request", "malformed request headers")),
        };
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(false);
            }
            return Err((400, "Bad Request", "premature EOF in headers"));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > max_bytes {
                return Err((
                    431,
                    "Request Header Fields Too Large",
                    "header line too long",
                ));
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            return Ok(true);
        }
        let len = avail.len();
        if total + len > max_bytes {
            return Err((
                431,
                "Request Header Fields Too Large",
                "header line too long",
            ));
        }
        buf.extend_from_slice(avail);
        total += len;
        reader.consume(len);
    }
}

pub(super) fn read_http_headers(
    reader: &mut BufReader<TcpStream>,
    deadline: Instant,
) -> Result<HttpHeaders, (u16, &'static str, &'static str)> {
    read_http_headers_from(reader, deadline, |r, d| {
        if r.buffer().is_empty() {
            let _ = r.get_mut().set_read_timeout(Some(d));
        }
    })
}

pub(super) fn read_http_headers_from<R: BufRead>(
    reader: &mut R,
    deadline: Instant,
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<HttpHeaders, (u16, &'static str, &'static str)> {
    let mut line_buf: Vec<u8> = Vec::with_capacity(256);
    if !read_bounded_line_into(
        reader,
        &mut line_buf,
        MAX_HEADER_LINE_BYTES,
        deadline,
        &mut set_timeout,
    )? {
        return Err((0, "", ""));
    }
    let (method, path) = {
        let request_line = String::from_utf8_lossy(&line_buf);
        let mut parts = request_line.split_whitespace();
        let Some(method) = parts.next().map(str::to_string) else {
            return Err((400, "Bad Request", "missing method"));
        };
        let Some(path) = parts.next().map(str::to_string) else {
            return Err((400, "Bad Request", "missing path"));
        };
        let Some(version) = parts.next() else {
            return Err((400, "Bad Request", "missing HTTP version"));
        };
        if !version.starts_with("HTTP/1.") || parts.next().is_some() {
            return Err((400, "Bad Request", "malformed request line"));
        }
        (method, path)
    };

    let mut content_len: Option<usize> = None;
    let mut host: Option<String> = None;
    let mut origin: Option<String> = None;
    let mut sec_fetch_site: Option<String> = None;
    let mut sec_fetch_mode: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut has_transfer_encoding = false;
    let mut expect_continue = false;

    for _ in 0..MAX_HEADER_COUNT {
        if !read_bounded_line_into(
            reader,
            &mut line_buf,
            MAX_HEADER_LINE_BYTES,
            deadline,
            &mut set_timeout,
        )? {
            return Err((400, "Bad Request", "truncated headers"));
        }
        if line_buf == b"\r\n" || line_buf == b"\n" {
            if has_transfer_encoding {
                return Err((501, "Not Implemented", "transfer-encoding not supported"));
            }
            return Ok(HttpHeaders {
                method,
                path,
                host,
                origin,
                sec_fetch_site,
                sec_fetch_mode,
                content_type,
                content_len,
                expect_continue,
            });
        }
        let line = String::from_utf8_lossy(&line_buf);
        let Some((k, v)) = line.split_once(':') else {
            return Err((400, "Bad Request", "malformed header line"));
        };
        if k.is_empty() || k.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err((400, "Bad Request", "malformed header name"));
        }
        let key = k;
        let val = v.trim();
        if key.eq_ignore_ascii_case("content-length") {
            if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return Err((400, "Bad Request", "invalid Content-Length"));
            }
            let parsed = val
                .parse::<usize>()
                .map_err(|_| (400, "Bad Request", "invalid Content-Length"))?;
            if let Some(prev) = content_len
                && prev != parsed
            {
                return Err((400, "Bad Request", "conflicting Content-Length"));
            }
            content_len = Some(parsed);
        } else if key.eq_ignore_ascii_case("host") {
            if host.is_some() {
                return Err((400, "Bad Request", "duplicate Host header"));
            }
            host = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("origin") {
            if origin.is_some() {
                return Err((400, "Bad Request", "duplicate Origin header"));
            }
            origin = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("content-type") {
            if content_type.is_some() {
                return Err((400, "Bad Request", "duplicate Content-Type header"));
            }
            content_type = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("sec-fetch-site") {
            if sec_fetch_site.is_some() {
                return Err((400, "Bad Request", "duplicate Sec-Fetch-Site header"));
            }
            sec_fetch_site = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("sec-fetch-mode") {
            if sec_fetch_mode.is_some() {
                return Err((400, "Bad Request", "duplicate Sec-Fetch-Mode header"));
            }
            sec_fetch_mode = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            has_transfer_encoding = true;
        } else if key.eq_ignore_ascii_case("expect") && val.eq_ignore_ascii_case("100-continue") {
            expect_continue = true;
        }
    }
    Err((431, "Request Header Fields Too Large", "too many headers"))
}

pub(super) fn read_http_body(
    reader: &mut BufReader<TcpStream>,
    hdrs: &HttpHeaders,
    max_body_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, (u16, &'static str, &'static str)> {
    read_http_body_from(
        reader,
        hdrs,
        max_body_bytes,
        deadline,
        |r| {
            let _ = r.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            let _ = r.get_mut().flush();
        },
        |r, d| {
            if r.buffer().is_empty() {
                let _ = r.get_mut().set_read_timeout(Some(d));
            }
        },
    )
}

pub(super) fn read_http_body_from<R: BufRead>(
    reader: &mut R,
    hdrs: &HttpHeaders,
    max_body_bytes: usize,
    deadline: Instant,
    mut on_continue: impl FnMut(&mut R),
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<Vec<u8>, (u16, &'static str, &'static str)> {
    let len = hdrs.content_len.unwrap_or(0);
    if len > max_body_bytes {
        return Err((413, "Payload Too Large", "request body exceeds size limit"));
    }
    if hdrs.expect_continue && len > 0 {
        on_continue(reader);
    }
    let mut body = Vec::with_capacity(len.min(512 * 1024));
    let mut remaining = len;
    while remaining > 0 {
        let now = Instant::now();
        if now >= deadline {
            return Err((408, "Request Timeout", "request body timed out"));
        }
        set_timeout(reader, deadline.saturating_duration_since(now));
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err((408, "Request Timeout", "request body timed out"));
            }
            Err(_) => return Err((400, "Bad Request", "incomplete request body")),
        };
        if avail.is_empty() {
            return Err((400, "Bad Request", "incomplete request body"));
        }
        let take = avail.len().min(remaining);
        body.extend_from_slice(&avail[..take]);
        reader.consume(take);
        remaining -= take;
    }
    Ok(body)
}

pub(super) fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    allowed_origin: Option<&str>,
    body: &[u8],
) {
    write_http_response_to(stream, status, reason, content_type, allowed_origin, body);
}

fn write_all_vectored_pair<W: Write>(w: &mut W, mut head: &[u8], mut tail: &[u8]) {
    while !head.is_empty() || !tail.is_empty() {
        let res = if !head.is_empty() && !tail.is_empty() {
            let bufs = [IoSlice::new(head), IoSlice::new(tail)];
            w.write_vectored(&bufs)
        } else if !head.is_empty() {
            let bufs = [IoSlice::new(head)];
            w.write_vectored(&bufs)
        } else {
            let bufs = [IoSlice::new(tail)];
            w.write_vectored(&bufs)
        };
        match res {
            Ok(0) => break,
            Ok(n) => {
                if n >= head.len() {
                    let rem = n - head.len();
                    head = &[];
                    tail = &tail[rem.min(tail.len())..];
                } else {
                    head = &head[n..];
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

pub(super) fn write_http_response_to<W: Write>(
    stream: &mut W,
    status: u16,
    reason: &str,
    content_type: &str,
    allowed_origin: Option<&str>,
    body: &[u8],
) {
    use std::io::Write as _;
    let include_body = status != 204 && !body.is_empty();
    let mut hdr = Vec::with_capacity(384);
    let _ = write!(hdr, "HTTP/1.1 {status} {reason}\r\n");
    if status != 204 {
        let _ = write!(
            hdr,
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    if let Some(o) = allowed_origin {
        let _ = write!(
            hdr,
            "Access-Control-Allow-Origin: {o}\r\n\
             Vary: Origin\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type\r\n\
             Access-Control-Allow-Private-Network: true\r\n"
        );
        if status == 204 {
            hdr.extend_from_slice(b"Access-Control-Max-Age: 600\r\n");
        }
    }
    hdr.extend_from_slice(
        b"X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Content-Security-Policy: frame-ancestors 'none'\r\n",
    );
    if !(status == 204 && allowed_origin.is_some()) {
        hdr.extend_from_slice(b"Cache-Control: no-store\r\n");
    }
    hdr.extend_from_slice(b"Connection: close\r\n\r\n");
    // Send headers + body via zero-copy `write_vectored` (`writev(2)`) in a single syscall.
    write_all_vectored_pair(stream, &hdr, if include_body { body } else { &[] });
    let _ = stream.flush();
}
