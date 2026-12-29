use super::{BOOKMARKLET_VER, DEFAULT_DIVINE_EXALT_RATE, TradeHttpState};
use serde_json::Value;
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

const TRADE_RANKER_JS_TEMPLATE: &str = include_str!("../../assets/trade_ranker.js");
const TRADE_SETUP_HTML_TEMPLATE: &str = include_str!("../../assets/trade_setup.html");

pub(super) struct CachedBookmarkletHref {
    pub(super) port: u16,
    pub(super) div_rate: String,
    pub(super) href_esc: Arc<String>,
}

pub(super) fn format_div_rate(div_rate: f64) -> String {
    let r = if div_rate.is_finite() && div_rate > 0.0 {
        div_rate
    } else {
        DEFAULT_DIVINE_EXALT_RATE
    };
    if (r - r.round()).abs() < 1e-6 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r:.2}")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrevTok {
    Start,
    Word,
    PrefixKeyword,
    AsiKeyword,
    CloseExpr,
    CloseBrace,
    CloseBlock,
    StringLike,
    Regex,
    NoAsiPunct,
    IncDec,
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_asi_keyword(w: &str) -> bool {
    matches!(w, "return" | "throw" | "break" | "continue" | "yield")
}

fn is_prefix_keyword(w: &str) -> bool {
    matches!(
        w,
        "case"
            | "in"
            | "instanceof"
            | "typeof"
            | "void"
            | "delete"
            | "new"
            | "of"
            | "else"
            | "do"
            | "await"
            | "const"
            | "let"
            | "var"
            | "function"
            | "async"
    )
}

fn emit_min_sep(
    out: &mut String,
    prev_kind: PrevTok,
    next_first: u8,
    next_word: &str,
    pending_space: bool,
    pending_newline: bool,
) {
    if !pending_space && !pending_newline {
        return;
    }
    let Some(&prev_last) = out.as_bytes().last() else {
        return;
    };
    if pending_newline {
        let keep_nl = match prev_kind {
            PrevTok::AsiKeyword => !matches!(next_first, b';' | b'}'),
            PrevTok::IncDec => !matches!(next_first, b';' | b',' | b')' | b']' | b'}'),
            PrevTok::Word
            | PrevTok::CloseExpr
            | PrevTok::StringLike
            | PrevTok::Regex
            | PrevTok::CloseBrace => {
                !matches!(
                    next_first,
                    b';' | b','
                        | b')'
                        | b']'
                        | b'}'
                        | b'.'
                        | b'?'
                        | b':'
                        | b'&'
                        | b'|'
                        | b'='
                        | b'<'
                        | b'>'
                        | b'+'
                        | b'-'
                        | b'*'
                        | b'/'
                        | b'%'
                ) && !matches!(
                    next_word,
                    "else" | "catch" | "finally" | "in" | "of" | "instanceof"
                )
            }
            _ => false,
        };
        if keep_nl {
            out.push('\n');
            return;
        }
    }
    let need_space = (is_word_byte(prev_last) && is_word_byte(next_first))
        || (prev_last == b'+' && next_first == b'+')
        || (prev_last == b'-' && next_first == b'-')
        || (prev_last == b'/' && (next_first == b'/' || next_first == b'*'))
        || (prev_kind == PrevTok::Regex && next_first == b'/');
    if need_space {
        out.push(' ');
    }
}

/// Deterministic, syntax-safe JS compactor for bookmarklet URLs.
/// Preserves string literals, regex literals, template literal interpolations,
/// and ASI-sensitive line breaks while stripping comments, indentation,
/// redundant spaces/newlines, and multiline CSS/HTML whitespace inside templates.
pub(super) fn minify_bookmarklet_js(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut prev_kind = PrevTok::Start;
    let mut pending_space = false;
    let mut pending_newline = false;
    let mut tpl_braces: Vec<usize> = Vec::new();
    let mut brace_is_expr: Vec<bool> = Vec::new();
    let mut in_tpl_text = false;

    while i < len {
        if in_tpl_text {
            let b = bytes[i];
            if b == b'\\' && i + 1 < len {
                out.push('\\');
                i += 1;
                let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&src[i..i + ch_len]);
                i += ch_len;
                continue;
            }
            if b == b'`' {
                out.push('`');
                i += 1;
                in_tpl_text = false;
                prev_kind = PrevTok::StringLike;
                continue;
            }
            if b == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                out.push_str("${");
                i += 2;
                in_tpl_text = false;
                tpl_braces.push(0);
                prev_kind = PrevTok::Start;
                pending_space = false;
                pending_newline = false;
                continue;
            }
            if b == b'\r' || b == b'\n' {
                let prev_ch = out.as_bytes().last().copied().unwrap_or(b'`');
                while i < len && matches!(bytes[i], b'\r' | b'\n' | b' ' | b'\t') {
                    i += 1;
                }
                let next_ch = bytes.get(i).copied().unwrap_or(b'`');
                if prev_ch != b'`'
                    && next_ch != b'`'
                    && !matches!(prev_ch, b'>' | b'}' | b';' | b'{')
                    && !matches!(next_ch, b'<' | b'.' | b'#')
                {
                    out.push(' ');
                }
                continue;
            }
            let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&src[i..i + ch_len]);
            i += ch_len;
            continue;
        }

        let b = bytes[i];

        // Whitespace
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            if b == b'\n' || b == b'\r' {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            i += 1;
            continue;
        }

        // Line comments: // ...
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            pending_newline = true;
            continue;
        }

        // Block comments: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut saw_nl = false;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    saw_nl = true;
                }
                i += 1;
            }
            i = (i + 2).min(len);
            if saw_nl {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            continue;
        }

        // Quoted strings: '...' or "..."
        if b == b'\'' || b == b'"' {
            emit_min_sep(&mut out, prev_kind, b, "", pending_space, pending_newline);
            pending_space = false;
            pending_newline = false;
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                i += 1;
                if c == quote {
                    break;
                }
            }
            out.push_str(&src[start..i]);
            prev_kind = PrevTok::StringLike;
            continue;
        }

        // Template literal start: `...`
        if b == b'`' {
            emit_min_sep(
                &mut out,
                prev_kind,
                b'`',
                "",
                pending_space,
                pending_newline,
            );
            pending_space = false;
            pending_newline = false;
            out.push('`');
            i += 1;
            in_tpl_text = true;
            continue;
        }

        // Regex literal vs division operator
        if b == b'/'
            && matches!(
                prev_kind,
                PrevTok::Start
                    | PrevTok::PrefixKeyword
                    | PrevTok::AsiKeyword
                    | PrevTok::NoAsiPunct
                    | PrevTok::CloseBrace
                    | PrevTok::CloseBlock
            )
        {
            emit_min_sep(
                &mut out,
                prev_kind,
                b'/',
                "",
                pending_space,
                pending_newline,
            );
            pending_space = false;
            pending_newline = false;
            let start = i;
            i += 1;
            let mut in_class = false;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if c == b'[' {
                    in_class = true;
                } else if c == b']' {
                    in_class = false;
                } else if c == b'/' && !in_class {
                    i += 1;
                    break;
                }
                i += 1;
            }
            while i < len && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            out.push_str(&src[start..i]);
            prev_kind = PrevTok::Regex;
            continue;
        }

        // Identifiers, keywords, and numbers
        if is_word_byte(b) {
            let start = i;
            let is_num = b.is_ascii_digit();
            while i < len && is_word_byte(bytes[i]) {
                i += 1;
            }
            if is_num && i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let tok = &src[start..i];
            emit_min_sep(&mut out, prev_kind, b, tok, pending_space, pending_newline);
            pending_space = false;
            pending_newline = false;
            out.push_str(tok);
            prev_kind = if is_asi_keyword(tok) {
                PrevTok::AsiKeyword
            } else if is_prefix_keyword(tok) {
                PrevTok::PrefixKeyword
            } else {
                PrevTok::Word
            };
            continue;
        }

        // Closing brace of a template literal ${...} expression
        if b == b'}'
            && let Some(depth) = tpl_braces.last_mut()
        {
            if *depth == 0 {
                tpl_braces.pop();
                out.push('}');
                i += 1;
                in_tpl_text = true;
                pending_space = false;
                pending_newline = false;
                continue;
            }
            *depth -= 1;
        } else if b == b'{'
            && let Some(depth) = tpl_braces.last_mut()
        {
            *depth += 1;
        }

        // Multi-character operators (++, --, ===, !==, =>, &&, ||, ??, ?., etc.)
        if (b == b'+' || b == b'-') && i + 1 < len && bytes[i + 1] == b {
            emit_min_sep(&mut out, prev_kind, b, "", pending_space, pending_newline);
            pending_space = false;
            pending_newline = false;
            out.push_str(&src[i..i + 2]);
            i += 2;
            prev_kind = PrevTok::IncDec;
            continue;
        }

        emit_min_sep(&mut out, prev_kind, b, "", pending_space, pending_newline);
        pending_space = false;
        pending_newline = false;

        if b == b'{' {
            let is_expr = match prev_kind {
                PrevTok::AsiKeyword => true,
                PrevTok::NoAsiPunct => out.as_bytes().last().is_some_and(|&c| {
                    matches!(
                        c,
                        b'=' | b'('
                            | b'['
                            | b','
                            | b':'
                            | b'?'
                            | b'&'
                            | b'|'
                            | b'!'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'<'
                            | b'>'
                    )
                }),
                _ => false,
            };
            brace_is_expr.push(is_expr);
            out.push('{');
            i += 1;
            prev_kind = PrevTok::NoAsiPunct;
            continue;
        }

        if b == b'}' {
            let is_expr = brace_is_expr.pop().unwrap_or(true);
            if !is_expr && out.ends_with(';') {
                let bytes_out = out.as_bytes();
                let before_semi = bytes_out.len().checked_sub(2).map(|k| bytes_out[k]);
                if !matches!(before_semi, None | Some(b')' | b';' | b'{')) {
                    out.pop();
                }
            }
            out.push('}');
            i += 1;
            prev_kind = if is_expr {
                PrevTok::CloseBrace
            } else {
                PrevTok::CloseBlock
            };
            continue;
        }

        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&src[i..i + ch_len]);
        i += ch_len;
        prev_kind = match b {
            b')' | b']' => PrevTok::CloseExpr,
            b'}' => PrevTok::CloseBrace,
            _ => PrevTok::NoAsiPunct,
        };
    }

    out
}

fn enhance_trade_ranker_js_v9(src: &str) -> String {
    let mut js = src.to_string();

    // 1. Inject compact amber (soft) and red (hard) breakage badge CSS rules
    const CSS_ANCHOR: &str = ".p2r-pulse{";
    const CSS_PATCH: &str = ".p2r-brk{display:inline-block;vertical-align:middle;padding:1px 5px;border-radius:2px;font:700 10.5px/1.3 inherit;cursor:help;max-width:240px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}\n.p2r-brk.soft{background:#451a03;color:#fde68a;border:1px solid #d97706}\n.p2r-brk.hard{background:#450a0a;color:#fecaca;border:1px solid #ef4444}\n.p2r-pulse{";
    if !js.contains(".p2r-brk{") && js.contains(CSS_ANCHOR) {
        js = js.replacen(CSS_ANCHOR, CSS_PATCH, 1);
    }

    // 2. Propagate slot-specific `breakage` across multi-slot client-side re-ranking
    const OPT_ANCHOR: &str = "blockers: opt.blockers || raw.blockers || [],";
    const OPT_PATCH: &str = "blockers: opt.blockers || raw.blockers || [],\n    breakage: (opt === raw ? raw.breakage : opt.breakage) ?? null,";
    if !js.contains("opt.breakage") && js.contains(OPT_ANCHOR) {
        js = js.replacen(OPT_ANCHOR, OPT_PATCH, 1);
    }

    // 3. Add compact breakage badge + tooltip helpers right before `stampInlineBadges`
    const STAMP_FN_ANCHOR: &str = "function stampInlineBadges(items) {";
    const STAMP_FN_PATCH: &str = r#"function breakageTooltip(b){return !b?'':[...(b.issues||[]).map(i=>(i.severity==='hard'?'✕ ':'⚠ ')+(i.detail||i.label||'')),...(b.fixes||[]).map(f=>'Fix: '+(f.label||'')+(+(f.estimated_ex||0)>0?' (~'+r1(+f.estimated_ex)+' Ex)':' (0 Ex)'))].join('\n')||b.summary||''}
function breakageBadgeHtml(b){if(!b||(!b.summary&&!(b.issues&&b.issues.length)))return'';const s=b.summary||(b.issues||[]).map(i=>i.label).filter(Boolean).join(', ');return`<span class="p2r-brk ${b.has_hard_break?'hard':'soft'}" title="${esc(breakageTooltip(b))}">⚠ ${esc(s)}</span>`}
function stampInlineBadges(items) {"#;
    if !js.contains("function breakageBadgeHtml(") && js.contains(STAMP_FN_ANCHOR) {
        js = js.replacen(STAMP_FN_ANCHOR, STAMP_FN_PATCH, 1);
    }

    // 4. Render breakage badge inline on every ranked Trade2 listing card beside KPIs
    const INLINE_ANCHOR: &str = "${it.res_summary ? '<span class=\"p2r-res\">' + esc(it.res_summary) + '</span>' : ''}<span class=\"p2r-fresh ${fresh}\">${esc(fresh)}</span>";
    const INLINE_PATCH: &str = "${it.res_summary ? '<span class=\"p2r-res\">' + esc(it.res_summary) + '</span>' : ''}${breakageBadgeHtml(it.breakage)}<span class=\"p2r-fresh ${fresh}\">${esc(fresh)}</span>";
    if js.contains(INLINE_ANCHOR) {
        js = js.replacen(INLINE_ANCHOR, INLINE_PATCH, 1);
    }

    // 5. Render breakage badge inside the floating Tier List drawer cards as well
    const DRAWER_BLK_ANCHOR: &str = "const blkHtml = it.blockers?.length ? '<div class=\"p2r-blk\">⚠ ' + it.blockers.map(esc).join(' · ') + '</div>' : '';";
    const DRAWER_BLK_PATCH: &str = "const brkBadge=breakageBadgeHtml(it.breakage),brkHtml=brkBadge?'<div class=\"p2r-hi\">'+brkBadge+'</div>':'';\n    const blkHtml = it.blockers?.length ? '<div class=\"p2r-blk\">⚠ ' + it.blockers.map(esc).join(' · ') + '</div>' : '';";
    if !js.contains("brkBadge=breakageBadgeHtml") && js.contains(DRAWER_BLK_ANCHOR) {
        js = js.replacen(DRAWER_BLK_ANCHOR, DRAWER_BLK_PATCH, 1);
    }
    const DRAWER_CARD_ANCHOR: &str = "${it.res_summary ? '<div class=\"p2r-hi p2r-res\">' + esc(it.res_summary) + '</div>' : ''}${hiHtml}${blkHtml}";
    const DRAWER_CARD_PATCH: &str = "${it.res_summary ? '<div class=\"p2r-hi p2r-res\">' + esc(it.res_summary) + '</div>' : ''}${brkHtml}${hiHtml}${blkHtml}";
    if js.contains(DRAWER_CARD_ANCHOR) {
        js = js.replacen(DRAWER_CARD_ANCHOR, DRAWER_CARD_PATCH, 1);
    }

    js
}

fn minified_bookmarklet_template() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| {
        let enhanced = enhance_trade_ranker_js_v9(TRADE_RANKER_JS_TEMPLATE);
        minify_bookmarklet_js(&enhanced)
    })
}

fn replace_placeholders(template: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(pos) = rest.find("__") {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let mut matched = false;
        for &(key, val) in pairs {
            if let Some(after) = rest.strip_prefix(key) {
                out.push_str(val);
                rest = after;
                matched = true;
                break;
            }
        }
        if !matched {
            out.push_str("__");
            rest = &rest[2..];
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn build_bookmarklet_js(port: u16, div_rate: f64) -> String {
    let port_str = port.to_string();
    let ver_str = BOOKMARKLET_VER.to_string();
    let div_str = format_div_rate(div_rate);
    replace_placeholders(
        minified_bookmarklet_template(),
        &[
            ("__PORT__", &port_str),
            ("__BOOKMARKLET_VER__", &ver_str),
            ("__DIV_RATE__", &div_str),
        ],
    )
}

pub(super) fn percent_encode_bookmarklet(js: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = Vec::with_capacity(11 + js.len() + js.len() / 2);
    out.extend_from_slice(b"javascript:");
    for &b in js.as_bytes() {
        // RFC 3986 sub-delim `'` is valid unencoded in javascript: URLs (and HTML-escaped via
        // `html_escape` when embedded in setup HTML), keeping the v9 bookmarklet well under 55 KiB.
        if !(0x20..0x7F).contains(&b)
            || matches!(b, b' ' | b'"' | b'<' | b'>' | b'#' | b'%' | b'&' | b'\\')
        {
            out.push(b'%');
            out.push(HEX[(b >> 4) as usize]);
            out.push(HEX[(b & 0x0F) as usize]);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

pub(super) fn html_escape(s: &str) -> Cow<'_, str> {
    if !s
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'&' | b'<' | b'>' | b'"' | b'\''))
    {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    let mut last = 0usize;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(esc);
        last = i + 1;
    }
    out.push_str(&s[last..]);
    Cow::Owned(out)
}

pub(super) fn render_setup_html(
    http_state: &TradeHttpState,
    port: u16,
    div_rate: f64,
    summary: &Value,
) -> String {
    let href_esc = http_state.cached_bookmarklet_href_escaped(port, div_rate);
    let build_name = summary
        .get("build_name")
        .and_then(|v| v.as_str())
        .unwrap_or("No build loaded");
    let class_name = summary
        .get("ascend_class_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && *s != "None")
        .or_else(|| summary.get("class_name").and_then(|v| v.as_str()))
        .unwrap_or("Exile");
    let level = summary.get("level").and_then(|v| v.as_i64()).unwrap_or(0);
    let sync_status = summary
        .get("sync_status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let port_str = port.to_string();
    let build_esc = html_escape(build_name);
    let level_str = level.to_string();
    let class_esc = html_escape(class_name);
    let sync_esc = html_escape(sync_status);
    let ver_str = BOOKMARKLET_VER.to_string();
    let div_str = format_div_rate(div_rate);

    replace_placeholders(
        TRADE_SETUP_HTML_TEMPLATE,
        &[
            ("__PORT__", &port_str),
            ("__BUILD__", &build_esc),
            ("__LEVEL__", &level_str),
            ("__CLASS__", &class_esc),
            ("__HREF__", href_esc.as_str()),
            ("__SYNC__", &sync_esc),
            ("__BOOKMARKLET_VER__", &ver_str),
            ("__DIV_RATE__", &div_str),
        ],
    )
}
