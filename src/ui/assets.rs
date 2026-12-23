//! Handcrafted Path of Exile 2–style vector assets (`assets/poe2/*.svg`).
//!
//! Every SVG is embedded into the binary with `include_bytes!` and materialized once per
//! process into a versioned cache dir (`~/.cache/poe2-pob-overlay/assets-v052/`), so GTK can
//! load them by path (`gtk4::Image` / `gtk4::Picture` → vector `GtkSvg` paintables, crisp on
//! HiDPI) or by `file://` URI from CSS (`background-image: url("…")`).
//!
//! Every helper fails soft: a missing/unwritable cache never panics, widgets simply render empty
//! and CSS falls back to plain gradients.
//!
//! ## Runtime official artwork cache (local only)
//!
//! The repository ships **only** the original MIT-licensed SVGs above. Official PoE 2 currency
//! artwork is never committed: at runtime a single background thread downloads the public CDN
//! images that `poe.ninja` / `poe2scout` already reference (`assets.poe.ninja`, `web.poecdn.com`)
//! into the user's own `~/.cache/poe2-pob-overlay/cdn-icons/`. Widgets use that local copy when
//! present and fall back instantly to the embedded SVG orbs otherwise (offline, first launch,
//! opt-out via `POE2_OVERLAY_NO_CDN_ICONS=1`).

use gtk4::prelude::*;
use gtk4::{Box as GtkBox, Image, Label, Orientation, Picture, gdk, gio};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Versioned cache sub-directory; bump together with the crate version when assets change so
/// stale files from older releases are never reused.
pub(crate) const CACHE_SUBDIR: &str = "assets-v052";
const APP_CACHE_DIR: &str = "poe2-pob-overlay";
/// Local-only runtime cache of public CDN artwork (never part of the repository).
pub(crate) const CDN_SUBDIR: &str = "cdn-icons";
/// The only hosts the icon cache will ever contact (public poe.ninja / poe2scout CDNs).
pub(crate) const CDN_ALLOWED_HOSTS: [&str; 2] = ["assets.poe.ninja", "web.poecdn.com"];
/// Hard cap per downloaded image (official 2D art is ~5–40 KiB).
pub(crate) const CDN_MAX_BYTES: u64 = 262_144;
/// Core trade currencies warmed once per process.
pub(crate) const CORE_CURRENCIES: [&str; 4] = ["divine", "exalted", "chaos", "mirror"];
const CDN_UA: &str = "poe2-pob-overlay/0.5.1 (+https://github.com/mak8427/poe2-pob-overlay)";
const CDN_OPT_OUT_ENV: &str = "POE2_OVERLAY_NO_CDN_ICONS";
static CDN_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static CDN_WARM_GEN: AtomicU64 = AtomicU64::new(0);

fn cdn_icons_opted_out() -> bool {
    std::env::var_os(CDN_OPT_OUT_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

macro_rules! svg {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../../assets/poe2/", $name)) as &[u8],
        )
    };
}

/// All embedded assets as `(file name, bytes)`.
pub(crate) const ASSETS: &[(&str, &[u8])] = &[
    // Tooltip header ornament endcaps (per rarity accent)
    svg!("header-rare-l.svg"),
    svg!("header-rare-r.svg"),
    svg!("header-unique-l.svg"),
    svg!("header-unique-r.svg"),
    svg!("header-magic-l.svg"),
    svg!("header-magic-r.svg"),
    svg!("header-currency-l.svg"),
    svg!("header-currency-r.svg"),
    svg!("header-waystone-l.svg"),
    svg!("header-waystone-r.svg"),
    // Engraved tapered divider
    svg!("divider-ornate.svg"),
    // HUD frame corner filigree (bronze for `poe2`, slate for `noctalia` / `obsidian`)
    svg!("corner-tl.svg"),
    svg!("corner-tr.svg"),
    svg!("corner-bl.svg"),
    svg!("corner-br.svg"),
    svg!("corner-tl-slate.svg"),
    svg!("corner-tr-slate.svg"),
    svg!("corner-bl-slate.svg"),
    svg!("corner-br-slate.svg"),
    // Currency & market emblems
    svg!("orb-divine.svg"),
    svg!("orb-exalted.svg"),
    svg!("orb-chaos.svg"),
    svg!("icon-merchant.svg"),
    svg!("icon-fixer-warn.svg"),
    // HUD utility glyphs
    svg!("icon-pin.svg"),
    svg!("icon-sync.svg"),
    svg!("icon-vs.svg"),
    svg!("icon-price.svg"),
    svg!("icon-trade-ext.svg"),
    // Window chrome (free-drag grip, corner resize grip) & EU5 tooltip lock glyph
    svg!("icon-drag-grip.svg"),
    svg!("icon-resize-grip.svg"),
    svg!("icon-lock.svg"),
];

pub(crate) const ICON_PIN: &str = "icon-pin.svg";
pub(crate) const ICON_SYNC: &str = "icon-sync.svg";
pub(crate) const ICON_VS: &str = "icon-vs.svg";
pub(crate) const ICON_PRICE: &str = "icon-price.svg";
pub(crate) const ICON_TRADE_EXT: &str = "icon-trade-ext.svg";
pub(crate) const ICON_MERCHANT: &str = "icon-merchant.svg";
pub(crate) const ICON_FIXER_WARN: &str = "icon-fixer-warn.svg";
pub(crate) const ICON_DRAG_GRIP: &str = "icon-drag-grip.svg";
pub(crate) const ICON_RESIZE_GRIP: &str = "icon-resize-grip.svg";
pub(crate) const ICON_LOCK: &str = "icon-lock.svg";
pub(crate) const ORB_DIVINE: &str = "orb-divine.svg";
pub(crate) const ORB_EXALTED: &str = "orb-exalted.svg";
pub(crate) const ORB_CHAOS: &str = "orb-chaos.svg";
pub(crate) const DIVIDER_ORNATE: &str = "divider-ornate.svg";

fn embedded(name: &str) -> Option<&'static [u8]> {
    ASSETS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

/// `$XDG_CACHE_HOME` (absolute) or `$HOME/.cache`.
fn cache_root() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            return Some(p);
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .map(|h| h.join(".cache"))
}

/// Writes every embedded asset into `dir`, atomically (temp file + rename), but only when the
/// target is missing or its exact content bytes differ from the embedded bytes. Returns how many
/// files were (re)written.
pub(crate) fn materialize_into(dir: &Path) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let mut written = 0;
    for (name, bytes) in ASSETS {
        let target = dir.join(name);
        let up_to_date = fs::read(&target).is_ok_and(|existing| existing.as_slice() == *bytes);
        if up_to_date {
            continue;
        }
        let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
        if let Err(e) = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, &target)) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        written += 1;
    }
    Ok(written)
}

/// Lazily materialized asset directory (once per process). `None` if the cache is unusable.
fn asset_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = cache_root()?.join(APP_CACHE_DIR).join(CACHE_SUBDIR);
        match materialize_into(&dir) {
            Ok(_) => Some(dir),
            Err(e) => {
                eprintln!(
                    "[assets] cannot materialize HUD assets into {}: {e}",
                    dir.display()
                );
                None
            }
        }
    })
    .as_deref()
}

/// Absolute path of a materialized asset (only for known embedded names).
pub(crate) fn asset_path(name: &str) -> Option<PathBuf> {
    embedded(name)?;
    let p = asset_dir()?.join(name);
    p.is_file().then_some(p)
}

/// RFC 3986 `file://` URI with every byte outside the unreserved set (and `/`) percent-encoded,
/// so it is safe inside a GTK CSS `url("…")` string.
pub(crate) fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Escaped `file:///…` URI for GTK4 CSS `background-image: url("…")`.
pub(crate) fn asset_uri(name: &str) -> Option<String> {
    asset_path(name).map(|p| file_uri(&p))
}

thread_local! {
    /// Cached embedded SVG paintables (GTK main thread only) so repeated HUD renders never
    /// re-open or re-parse SVG files from disk.
    static SVG_PAINTABLES: RefCell<HashMap<String, Option<gdk::Paintable>>> =
        RefCell::new(HashMap::new());
}

fn svg_paintable(name: &str) -> Option<gdk::Paintable> {
    if let Some(cached) = SVG_PAINTABLES.with(|c| c.borrow().get(name).cloned()) {
        return cached;
    }
    let paintable = asset_path(name).and_then(|p| {
        Image::from_file(&p).paintable().or_else(|| {
            gdk::Texture::from_file(&gio::File::for_path(&p))
                .ok()
                .map(|t| t.upcast())
        })
    });
    SVG_PAINTABLES.with(|c| c.borrow_mut().insert(name.to_string(), paintable.clone()));
    paintable
}

/// Crisp vector icon (`GtkSvg` paintable) at `size_px` logical pixels. Never panics: a missing
/// asset yields an empty image of the same size so layouts stay stable.
pub(crate) fn icon_widget(name: &str, size_px: i32) -> Image {
    let img = match svg_paintable(name) {
        Some(p) => Image::from_paintable(Some(&p)),
        None => Image::new(),
    };
    img.set_pixel_size(size_px);
    img.add_css_class("asset-icon");
    img.set_can_target(false);
    img
}

/// Swaps the SVG shown by an existing [`icon_widget`] (keeps its pixel size).
pub(crate) fn set_icon(img: &Image, name: &str) {
    match svg_paintable(name) {
        Some(p) => img.set_paintable(Some(&p)),
        None => img.clear(),
    }
}

/// Fixed-size vector picture (e.g. the ornate divider), aspect-preserving (contain).
pub(crate) fn picture_widget(name: &str, width: i32, height: i32) -> Picture {
    let pic = match svg_paintable(name) {
        Some(p) => Picture::for_paintable(&p),
        None => Picture::new(),
    };
    // Default `keep-aspect-ratio` + `can-shrink` == ContentFit::Contain (no v4_8 feature needed).
    pic.set_can_shrink(true);
    pic.set_size_request(width, height);
    pic.set_can_target(false);
    pic.add_css_class("asset-picture");
    pic
}

/// `[icon] text` content box for buttons / badges. Returns the box and its label so callers can
/// update the text later without `Button::set_label` (which would drop the icon).
pub(crate) fn icon_label(name: &str, size_px: i32, text: &str) -> (GtkBox, Label) {
    let row = GtkBox::new(Orientation::Horizontal, 4);
    row.add_css_class("icon-label");
    let img = icon_widget(name, size_px);
    img.set_valign(gtk4::Align::Center);
    let lbl = Label::new(Some(text));
    lbl.set_valign(gtk4::Align::Center);
    row.append(&img);
    row.append(&lbl);
    (row, lbl)
}

/// Button whose content is `[icon] text`.
pub(crate) fn icon_button(name: &str, size_px: i32, text: &str) -> gtk4::Button {
    let btn = gtk4::Button::new();
    let (row, _) = icon_label(name, size_px, text);
    btn.set_child(Some(&row));
    btn
}

/// Divine orb when the value reaches 1 Divine, Exalted orb otherwise (matches
/// `format_price_ex` unit switching).
pub(crate) fn currency_orb_for(ex: f64, divine_ex_rate: f64) -> &'static str {
    if divine_ex_rate.is_finite() && divine_ex_rate > 0.0 && ex.is_finite() && ex >= divine_ex_rate
    {
        ORB_DIVINE
    } else {
        ORB_EXALTED
    }
}

/// Header plate accent for an item rarity (`waystone` is passed explicitly by the caller).
pub(crate) fn plate_variant(rarity: &str) -> &'static str {
    match rarity.trim().to_ascii_lowercase().as_str() {
        "unique" => "unique",
        "rare" => "rare",
        "magic" => "magic",
        "waystone" => "waystone",
        _ => "currency",
    }
}

/// `(left, right)` header endcap asset names for a plate variant.
pub(crate) fn header_endcaps(variant: &str) -> (&'static str, &'static str) {
    match variant {
        "unique" => ("header-unique-l.svg", "header-unique-r.svg"),
        "rare" => ("header-rare-l.svg", "header-rare-r.svg"),
        "magic" => ("header-magic-l.svg", "header-magic-r.svg"),
        "waystone" => ("header-waystone-l.svg", "header-waystone-r.svg"),
        _ => ("header-currency-l.svg", "header-currency-r.svg"),
    }
}

// ── Runtime official-artwork cache (`~/.cache/poe2-pob-overlay/cdn-icons/`, never in git) ──

/// Strict allow-list validation for CDN artwork URLs. Returns the image extension (`"webp"` /
/// `"png"`) only for `https://<allowed host>/<plain path>.(webp|png)`: no userinfo, port,
/// query, fragment, backslashes, dot-segments or exotic characters (blocks SSRF and arbitrary
/// downloads even if a remote JSON payload is hostile).
pub(crate) fn validate_cdn_url(url: &str) -> Option<&'static str> {
    if url.len() > 512 {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    if !CDN_ALLOWED_HOSTS.contains(&host) || path.is_empty() {
        return None;
    }
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b'%' | b'+' | b'=' | b',');
    if !path.bytes().all(safe) {
        return None;
    }
    if path
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".webp") {
        Some("webp")
    } else if lower.ends_with(".png") {
        Some("png")
    } else {
        None
    }
}

/// `true` only for a real PNG or WebP payload within the size cap (magic-byte sniffing, so a
/// CDN error page or truncated download is never handed to the image decoder).
pub(crate) fn is_valid_icon_bytes(head: &[u8], len: u64) -> bool {
    if len == 0 || len > CDN_MAX_BYTES {
        return false;
    }
    let png = head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let webp = head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP";
    png || webp
}

fn file_is_valid_icon(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let mut head = [0u8; 12];
    let n = fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    is_valid_icon_bytes(&head[..n], meta.len())
}

/// Sanitized stable cache key (`[a-z0-9_-]`, max 48 chars); `None` if nothing usable remains.
fn sanitize_icon_key(key: &str) -> Option<String> {
    let k: String = key
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(48)
        .collect();
    (!k.is_empty()).then_some(k)
}

/// `~/.cache/poe2-pob-overlay/cdn-icons` (not created here).
pub(crate) fn cdn_dir() -> Option<PathBuf> {
    Some(cache_root()?.join(APP_CACHE_DIR).join(CDN_SUBDIR))
}

/// Locally cached artwork for `key` inside `dir` (`<key>.webp` preferred, then `<key>.png`).
pub(crate) fn cached_icon_in(dir: &Path, key: &str) -> Option<PathBuf> {
    let k = sanitize_icon_key(key)?;
    ["webp", "png"]
        .iter()
        .map(|ext| dir.join(format!("{k}.{ext}")))
        .find(|p| file_is_valid_icon(p))
}

/// Downloads one allow-listed CDN image into `dir/<key>.<ext>` (atomic temp file + rename).
/// Blocking: call from a background thread only. Never follows redirects, HTTPS only, 6 s
/// timeout, 256 KiB cap, magic-byte verified. Rejected URLs never spawn a process.
pub(crate) fn download_icon_into(dir: &Path, key: &str, url: &str) -> io::Result<PathBuf> {
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    let ext = validate_cdn_url(url).ok_or_else(|| invalid("CDN URL not allow-listed"))?;
    let k = sanitize_icon_key(key).ok_or_else(|| invalid("empty icon key"))?;
    fs::create_dir_all(dir)?;
    let target = dir.join(format!("{k}.{ext}"));
    let tmp = dir.join(format!(
        ".{k}.{ext}.tmp-{}-{}",
        std::process::id(),
        CDN_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let max_bytes = CDN_MAX_BYTES.to_string();
    let status = Command::new("curl")
        .args([
            "-sS",
            "--fail",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "0",
            "--max-time",
            "6",
            "--max-filesize",
            &max_bytes,
            "-A",
            CDN_UA,
            "-o",
        ])
        .arg(&tmp)
        .args(["--", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let ok = matches!(status, Ok(s) if s.success()) && file_is_valid_icon(&tmp);
    if !ok {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("CDN icon download failed or invalid: {url}"),
        ));
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(target)
}

/// Fetches every missing core currency icon from `urls` (`id -> url`) into `dir`. Returns how
/// many were downloaded. Blocking (background thread only).
pub(crate) fn warm_icons_into(dir: &Path, urls: &HashMap<String, String>) -> usize {
    CORE_CURRENCIES
        .iter()
        .filter(|key| cached_icon_in(dir, key).is_none())
        .filter_map(|key| urls.get(*key).map(|u| (key, u)))
        .filter(|(key, url)| download_icon_into(dir, key, url).is_ok())
        .count()
}

/// Spawns (once per process) a single lightweight background thread that warms the local
/// official-artwork cache for Divine / Exalted / Chaos / Mirror if missing. Non-blocking,
/// never panics; widgets created before it finishes simply keep the SVG fallback.
pub(crate) fn warm_cdn_icons() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if cdn_icons_opted_out() {
        return;
    }
    let Some(dir) = cdn_dir() else {
        return;
    };
    if CORE_CURRENCIES
        .iter()
        .all(|k| cached_icon_in(&dir, k).is_some())
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cdn-icon-warm".into())
        .spawn(move || {
            let urls = crate::price::economy::cached_currency_icon_urls();
            let n = warm_icons_into(&dir, &urls);
            if n > 0 {
                CDN_WARM_GEN.fetch_add(1, Ordering::Release);
                eprintln!("[assets] cached {n} official currency icon(s) in {}", dir.display());
            }
        });
    if let Err(e) = spawned {
        eprintln!("[assets] cannot spawn CDN icon warm-up thread: {e}");
    }
}

/// Currency key matching [`currency_orb_for`] (`"divine"` at ≥ 1 Div, else `"exalted"`).
pub(crate) fn currency_key_for(ex: f64, divine_ex_rate: f64) -> &'static str {
    if currency_orb_for(ex, divine_ex_rate) == ORB_DIVINE {
        "divine"
    } else {
        "exalted"
    }
}

/// Embedded MIT-safe SVG used whenever the official artwork for `key` is not cached.
pub(crate) fn svg_fallback_for(key: &str) -> &'static str {
    match key {
        "divine" | "mirror" => ORB_DIVINE,
        "chaos" => ORB_CHAOS,
        _ => ORB_EXALTED,
    }
}

thread_local! {
    /// Decoded official textures keyed by `(sanitized_key, warm_generation)` (GTK main thread only).
    /// Stores `Option<gdk::Texture>` so both hits and misses/decode-failures are cached with zero
    /// main-thread filesystem I/O on repeated renders, while bumping `CDN_WARM_GEN` invalidates
    /// entries automatically once background warm-up downloads finish.
    static TEXTURES: RefCell<HashMap<(String, u64), Option<gdk::Texture>>> =
        RefCell::new(HashMap::new());
}

fn cdn_texture(key: &str) -> Option<gdk::Texture> {
    if cdn_icons_opted_out() {
        return None;
    }
    let sanitized = sanitize_icon_key(key)?;
    let warm_gen = CDN_WARM_GEN.load(Ordering::Acquire);
    let cache_key = (sanitized.clone(), warm_gen);
    if let Some(cached) = TEXTURES.with(|c| c.borrow().get(&cache_key).cloned()) {
        return cached;
    }
    // Try .webp first, falling back to .png if .webp is missing or cannot be decoded
    // (e.g. systems without a WebP gdk-pixbuf loader).
    let tex = cdn_dir().and_then(|dir| {
        ["webp", "png"].iter().find_map(|ext| {
            let path = dir.join(format!("{sanitized}.{ext}"));
            if !file_is_valid_icon(&path) {
                return None;
            }
            gdk::Texture::from_file(&gio::File::for_path(&path)).ok()
        })
    });
    TEXTURES.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() > 64 {
            map.retain(|(_, g), _| *g == warm_gen);
        }
        map.insert(cache_key, tex.clone());
    });
    tex
}

/// Official cached artwork for `key` (`.webp`/`.png` → `gdk::Texture` → paintable) at
/// `size_px`, or the embedded `svg` instantly when offline / not cached yet.
pub(crate) fn cdn_or_svg_icon(key: &str, svg: &str, size_px: i32) -> Image {
    let Some(tex) = cdn_texture(key) else {
        return icon_widget(svg, size_px);
    };
    let img = Image::from_paintable(Some(&tex));
    img.set_pixel_size(size_px);
    img.add_css_class("asset-icon");
    img.add_css_class("cdn-icon");
    img.set_can_target(false);
    img
}

/// Swaps an existing image to the official artwork for `key` (or the `svg` fallback).
pub(crate) fn set_cdn_or_svg(img: &Image, key: &str, svg: &str) {
    match cdn_texture(key) {
        Some(tex) => {
            img.set_paintable(Some(&tex));
            img.add_css_class("cdn-icon");
        }
        None => {
            set_icon(img, svg);
            img.remove_css_class("cdn-icon");
        }
    }
}

/// Divine / Exalted orb for a price (official cached art, SVG fallback).
pub(crate) fn currency_orb_widget(ex: f64, divine_ex_rate: f64, size_px: i32) -> Image {
    let key = currency_key_for(ex, divine_ex_rate);
    cdn_or_svg_icon(key, svg_fallback_for(key), size_px)
}

/// Updates an existing orb image for a new price (keeps its pixel size).
pub(crate) fn set_currency_orb(img: &Image, ex: f64, divine_ex_rate: f64) {
    let key = currency_key_for(ex, divine_ex_rate);
    set_cdn_or_svg(img, key, svg_fallback_for(key));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "poe2-assets-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn every_embedded_asset_is_non_empty_valid_svg() {
        assert_eq!(ASSETS.len(), 32);
        for (name, bytes) in ASSETS {
            assert!(name.ends_with(".svg"), "{name}");
            assert!(bytes.len() > 200, "{name} suspiciously small");
            let s = std::str::from_utf8(bytes).unwrap_or_else(|_| panic!("{name} not UTF-8"));
            assert!(
                s.trim_start().starts_with("<?xml"),
                "{name} missing XML prolog"
            );
            let open = s
                .find("<svg")
                .unwrap_or_else(|| panic!("{name} has no <svg"));
            let head = &s[open..open + s[open..].find('>').expect("unterminated <svg")];
            assert!(
                head.contains("xmlns=\"http://www.w3.org/2000/svg\""),
                "{name} xmlns"
            );
            assert!(head.contains("viewBox=\""), "{name} viewBox");
            assert!(s.trim_end().ends_with("</svg>"), "{name} not closed");
            // Cheap well-formedness: balanced element nesting.
            let mut depth: i32 = 0;
            let mut rest = &s[open..];
            while let Some(lt) = rest.find('<') {
                let gt = rest[lt..].find('>').expect("unterminated tag") + lt;
                let tag = &rest[lt + 1..gt];
                if tag.starts_with('!') || tag.starts_with('?') {
                } else if tag.starts_with('/') {
                    depth -= 1;
                } else if !tag.ends_with('/') {
                    depth += 1;
                }
                assert!(depth >= 0, "{name} unbalanced");
                rest = &rest[gt + 1..];
            }
            assert_eq!(depth, 0, "{name} unbalanced nesting");
        }
    }

    #[test]
    fn asset_names_are_unique_and_constants_resolve() {
        let mut names: Vec<&str> = ASSETS.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ASSETS.len());
        for n in [
            ICON_PIN,
            ICON_SYNC,
            ICON_VS,
            ICON_PRICE,
            ICON_TRADE_EXT,
            ICON_MERCHANT,
            ICON_FIXER_WARN,
            ICON_DRAG_GRIP,
            ICON_RESIZE_GRIP,
            ICON_LOCK,
            ORB_DIVINE,
            ORB_EXALTED,
            ORB_CHAOS,
            DIVIDER_ORNATE,
        ] {
            assert!(embedded(n).is_some(), "{n}");
        }
        for v in ["unique", "rare", "magic", "currency", "waystone"] {
            let (l, r) = header_endcaps(v);
            assert!(embedded(l).is_some() && embedded(r).is_some(), "{v}");
        }
        assert!(embedded("nope.svg").is_none());
    }

    #[test]
    fn materialize_writes_once_then_only_on_length_change() {
        let dir = temp_dir("mat");
        assert_eq!(materialize_into(&dir).expect("first"), ASSETS.len());
        for (name, bytes) in ASSETS {
            assert_eq!(
                &fs::read(dir.join(name)).expect("read")[..],
                *bytes,
                "{name}"
            );
        }
        assert_eq!(materialize_into(&dir).expect("second"), 0, "idempotent");

        // Truncated / tampered file → rewritten; removed file → restored.
        fs::write(dir.join(ORB_DIVINE), b"<svg/>").expect("tamper");
        fs::remove_file(dir.join(ICON_PIN)).expect("remove");
        assert_eq!(materialize_into(&dir).expect("third"), 2);
        assert_eq!(
            fs::read(dir.join(ORB_DIVINE)).expect("read"),
            embedded(ORB_DIVINE).expect("embedded")
        );
        assert!(dir.join(ICON_PIN).is_file());

        // Same-length byte tampering must also be detected and restored.
        let mut same_len = embedded(ORB_EXALTED).expect("embedded").to_vec();
        same_len[0] ^= 0xFF;
        fs::write(dir.join(ORB_EXALTED), &same_len).expect("same-len tamper");
        assert_eq!(materialize_into(&dir).expect("fourth"), 1);
        assert_eq!(
            fs::read(dir.join(ORB_EXALTED)).expect("read"),
            embedded(ORB_EXALTED).expect("embedded")
        );

        // No stray temp files left behind.
        let leftovers = fs::read_dir(&dir)
            .expect("ls")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_uri_percent_encodes_unsafe_bytes() {
        assert_eq!(
            file_uri(Path::new(
                "/home/u/.cache/poe2-pob-overlay/assets-v052/orb-divine.svg"
            )),
            "file:///home/u/.cache/poe2-pob-overlay/assets-v052/orb-divine.svg"
        );
        assert_eq!(
            file_uri(Path::new("/tmp/a b/\"q\"(1)é.svg")),
            "file:///tmp/a%20b/%22q%22%281%29%C3%A9.svg"
        );
    }

    #[test]
    fn variants_and_orbs_map_sensibly() {
        assert_eq!(plate_variant("Unique"), "unique");
        assert_eq!(plate_variant(" RARE "), "rare");
        assert_eq!(plate_variant("Magic"), "magic");
        assert_eq!(plate_variant("Normal"), "currency");
        assert_eq!(plate_variant("Gem"), "currency");
        assert_eq!(plate_variant(""), "currency");
        assert_eq!(currency_orb_for(400.0, 380.0), ORB_DIVINE);
        assert_eq!(currency_orb_for(379.0, 380.0), ORB_EXALTED);
        assert_eq!(currency_orb_for(50.0, 0.0), ORB_EXALTED);
        assert_eq!(currency_orb_for(f64::NAN, 380.0), ORB_EXALTED);
    }

    #[test]
    fn cache_subdir_is_bumped_for_v052_assets() {
        assert_eq!(CACHE_SUBDIR, "assets-v052");
        assert_eq!(CDN_SUBDIR, "cdn-icons");
        assert_ne!(CACHE_SUBDIR, CDN_SUBDIR);
    }

    #[test]
    fn cdn_url_allowlist_is_strict() {
        // Accepted: public poe.ninja / poecdn artwork only.
        assert_eq!(
            validate_cdn_url(
                "https://assets.poe.ninja/poe2/items/stackablecurrency/currencymodvalues.webp"
            ),
            Some("webp")
        );
        assert_eq!(
            validate_cdn_url(
                "https://web.poecdn.com/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMifV0=/2986e220b3/Ingenuity.png"
            ),
            Some("png")
        );
        for url in crate::price::economy::KNOWN_CURRENCY_ICONS.iter().map(|(_, u)| *u) {
            assert_eq!(validate_cdn_url(url), Some("webp"), "{url}");
        }
        // Rejected: scheme, host spoofing, userinfo, ports, traversal, queries, other types.
        for bad in [
            "http://assets.poe.ninja/poe2/items/a.webp",
            "https://assets.poe.ninja.evil.com/a.webp",
            "https://evil.com/assets.poe.ninja/a.webp",
            "https://user@assets.poe.ninja/a.webp",
            "https://assets.poe.ninja:8443/a.webp",
            "https://ASSETS.POE.NINJA/a.webp",
            "https://assets.poe.ninja/../etc/passwd.png",
            "https://assets.poe.ninja/a/./b.png",
            "https://assets.poe.ninja//a.png",
            "https://assets.poe.ninja/a.webp?x=1",
            "https://assets.poe.ninja/a.webp#frag",
            "https://assets.poe.ninja/a b.webp",
            "https://assets.poe.ninja/a\\b.webp",
            "https://assets.poe.ninja/a.svg",
            "https://assets.poe.ninja/a.webp.exe",
            "https://assets.poe.ninja/",
            "https://assets.poe.ninja",
            "https://www.pathofexile.com/api/trade2/search/x.png",
            "file:///etc/passwd.png",
            "",
        ] {
            assert_eq!(validate_cdn_url(bad), None, "{bad}");
        }
        let long = format!("https://assets.poe.ninja/{}.webp", "a".repeat(600));
        assert_eq!(validate_cdn_url(&long), None);
    }

    #[test]
    fn icon_magic_bytes_and_size_cap() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        let webp = *b"RIFF\x10\x00\x00\x00WEBP";
        assert!(is_valid_icon_bytes(&png, 4096));
        assert!(is_valid_icon_bytes(&webp, 4096));
        assert!(!is_valid_icon_bytes(&png, 0));
        assert!(!is_valid_icon_bytes(&png, CDN_MAX_BYTES + 1));
        assert!(!is_valid_icon_bytes(b"<html>error</html>", 18));
        assert!(!is_valid_icon_bytes(b"RIFF", 4));
    }

    #[test]
    fn cdn_cache_lookup_and_svg_fallback() {
        let dir = temp_dir("cdn");
        fs::create_dir_all(&dir).expect("mkdir");
        // Nothing cached yet → fallback path.
        assert!(cached_icon_in(&dir, "divine").is_none());
        // Garbage (e.g. an HTML error page) is never treated as an icon.
        fs::write(dir.join("divine.webp"), b"<html>nope</html>").expect("write");
        assert!(cached_icon_in(&dir, "divine").is_none());
        // Valid WebP header → used; PNG used when no WebP exists.
        let mut webp = b"RIFF\x20\x00\x00\x00WEBPVP8 ".to_vec();
        webp.resize(64, 0);
        fs::write(dir.join("divine.webp"), &webp).expect("write");
        assert_eq!(cached_icon_in(&dir, "Divine"), Some(dir.join("divine.webp")));
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.resize(64, 0);
        fs::write(dir.join("exalted.png"), &png).expect("write");
        assert_eq!(cached_icon_in(&dir, "exalted"), Some(dir.join("exalted.png")));
        // Keys are sanitized: no path traversal through the key.
        assert!(cached_icon_in(&dir, "../divine").is_some_and(|p| p.starts_with(&dir)));
        assert!(cached_icon_in(&dir, "///").is_none());

        // Disallowed URLs are rejected before any process is spawned / file is written.
        let err = download_icon_into(&dir, "chaos", "https://evil.example/chaos.webp")
            .expect_err("must reject");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(cached_icon_in(&dir, "chaos").is_none());
        // Already cached icons are skipped by the warm-up; unknown URLs are rejected.
        let urls: HashMap<String, String> = [
            ("divine".to_string(), "https://evil.example/d.webp".to_string()),
            ("chaos".to_string(), "http://assets.poe.ninja/c.webp".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(warm_icons_into(&dir, &urls), 0);
        let leftovers = fs::read_dir(&dir)
            .expect("ls")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn currency_keys_and_svg_fallbacks_map_sensibly() {
        assert_eq!(currency_key_for(400.0, 380.0), "divine");
        assert_eq!(currency_key_for(12.0, 380.0), "exalted");
        assert_eq!(currency_key_for(12.0, f64::NAN), "exalted");
        assert_eq!(svg_fallback_for("divine"), ORB_DIVINE);
        assert_eq!(svg_fallback_for("exalted"), ORB_EXALTED);
        assert_eq!(svg_fallback_for("chaos"), ORB_CHAOS);
        assert_eq!(svg_fallback_for("mirror"), ORB_DIVINE);
        assert_eq!(svg_fallback_for("???"), ORB_EXALTED);
        for k in CORE_CURRENCIES {
            assert!(embedded(svg_fallback_for(k)).is_some(), "{k}");
            assert!(crate::price::economy::known_currency_icon_url(k).is_some(), "{k}");
        }
    }
}
