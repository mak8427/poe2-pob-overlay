//! Handcrafted Path of Exile 2–style vector assets (`assets/poe2/*.svg`).
//!
//! Every SVG is embedded into the binary with `include_bytes!` and materialized once per
//! process into a versioned cache dir (`~/.cache/poe2-pob-overlay/assets-v050/`), so GTK can
//! load them by path (`gtk4::Image` / `gtk4::Picture` → vector `GtkSvg` paintables, crisp on
//! HiDPI) or by `file://` URI from CSS (`background-image: url("…")`).
//!
//! Every helper fails soft: a missing/unwritable cache never panics, widgets simply render empty
//! and CSS falls back to plain gradients.

use gtk4::prelude::*;
use gtk4::{Box as GtkBox, Image, Label, Orientation, Picture};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Versioned cache sub-directory; bump together with the crate version when assets change so
/// stale files from older releases are never reused.
pub(crate) const CACHE_SUBDIR: &str = "assets-v050";
const APP_CACHE_DIR: &str = "poe2-pob-overlay";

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
];

pub(crate) const ICON_PIN: &str = "icon-pin.svg";
pub(crate) const ICON_SYNC: &str = "icon-sync.svg";
pub(crate) const ICON_VS: &str = "icon-vs.svg";
pub(crate) const ICON_PRICE: &str = "icon-price.svg";
pub(crate) const ICON_TRADE_EXT: &str = "icon-trade-ext.svg";
pub(crate) const ICON_MERCHANT: &str = "icon-merchant.svg";
pub(crate) const ICON_FIXER_WARN: &str = "icon-fixer-warn.svg";
pub(crate) const ORB_DIVINE: &str = "orb-divine.svg";
pub(crate) const ORB_EXALTED: &str = "orb-exalted.svg";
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
/// target is missing or its length differs from the embedded bytes. Returns how many files
/// were (re)written.
pub(crate) fn materialize_into(dir: &Path) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let mut written = 0;
    for (name, bytes) in ASSETS {
        let target = dir.join(name);
        let up_to_date =
            fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64);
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

/// Crisp vector icon (`GtkSvg` paintable) at `size_px` logical pixels. Never panics: a missing
/// asset yields an empty image of the same size so layouts stay stable.
pub(crate) fn icon_widget(name: &str, size_px: i32) -> Image {
    let img = asset_path(name).map_or_else(Image::new, Image::from_file);
    img.set_pixel_size(size_px);
    img.add_css_class("asset-icon");
    img.set_can_target(false);
    img
}

/// Swaps the SVG shown by an existing [`icon_widget`] (keeps its pixel size).
pub(crate) fn set_icon(img: &Image, name: &str) {
    match asset_path(name) {
        Some(p) => img.set_from_file(Some(&p)),
        None => img.clear(),
    }
}

/// Fixed-size vector picture (e.g. the ornate divider), aspect-preserving (contain).
pub(crate) fn picture_widget(name: &str, width: i32, height: i32) -> Picture {
    let pic = Picture::new();
    if let Some(p) = asset_path(name) {
        pic.set_filename(Some(&p));
    }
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
        assert_eq!(ASSETS.len(), 29);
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
            ORB_DIVINE,
            ORB_EXALTED,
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
            fs::read(dir.join(ORB_DIVINE)).expect("read").len(),
            embedded(ORB_DIVINE).map_or(0, <[u8]>::len)
        );
        assert!(dir.join(ICON_PIN).is_file());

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
                "/home/u/.cache/poe2-pob-overlay/assets-v050/orb-divine.svg"
            )),
            "file:///home/u/.cache/poe2-pob-overlay/assets-v050/orb-divine.svg"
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
}
