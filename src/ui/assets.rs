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

use crate::platform::{AtomicWriteOptions, atomic_write_file_with, unique_sibling_tmp_path};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Box as GtkBox, Image, Label, Orientation, Picture, gdk, gio};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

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

#[derive(Debug, Default)]
struct CdnWarmInner {
    warm_gen: AtomicU64,
    started: AtomicBool,
}

/// Owned background CDN currency-icon warm-up coordinator and cache-invalidation generation.
#[derive(Debug, Clone, Default)]
pub(crate) struct CdnWarmState {
    inner: Arc<CdnWarmInner>,
}

impl CdnWarmState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub(crate) fn generation(&self) -> u64 {
        self.inner.warm_gen.load(Ordering::Acquire)
    }

    /// Spawns (once per [`CdnWarmState`]) a single lightweight background thread that warms the
    /// local official-artwork cache for Divine / Exalted / Chaos / Mirror if missing. Non-blocking,
    /// never panics; widgets created before it finishes simply keep the SVG fallback.
    pub(crate) fn warm_async(&self) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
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
        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new()
            .name("cdn-icon-warm".into())
            .spawn(move || {
                let urls = crate::price::economy::cached_currency_icon_urls();
                let n = warm_icons_into(&dir, &urls);
                if n > 0 {
                    inner.warm_gen.fetch_add(1, Ordering::Release);
                    eprintln!(
                        "[assets] cached {n} official currency icon(s) in {}",
                        dir.display()
                    );
                }
            });
        if let Err(e) = spawned {
            eprintln!("[assets] cannot spawn CDN icon warm-up thread: {e}");
        }
    }
}

fn cdn_icons_opted_out() -> bool {
    static OPTED_OUT: OnceLock<bool> = OnceLock::new();
    *OPTED_OUT.get_or_init(|| {
        std::env::var_os(CDN_OPT_OUT_ENV).is_some_and(|v| !v.is_empty() && v != "0")
    })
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
    svg!("icon-maps.svg"),
    // Custom HUD tab & tooltip reference icons
    svg!("icon-craft-tab.svg"),
    svg!("icon-wiki.svg"),
    svg!("icon-forum.svg"),
    // Semantic tooltip phrase-block vector icons
    svg!("tip-shield.svg"),
    svg!("tip-sword.svg"),
    svg!("tip-check.svg"),
    svg!("tip-warn.svg"),
    svg!("tip-cross.svg"),
    svg!("tip-craft.svg"),
    svg!("tip-spark.svg"),
    svg!("tip-value.svg"),
    svg!("tip-clock.svg"),
    svg!("tip-tip.svg"),
    svg!("tip-bullet.svg"),
    // Price certainty indicator triangles (green / yellow / orange / red)
    svg!("icon-cert-green.svg"),
    svg!("icon-cert-yellow.svg"),
    svg!("icon-cert-orange.svg"),
    svg!("icon-cert-red.svg"),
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
pub(crate) const ICON_MAPS: &str = "icon-maps.svg";
pub(crate) const ICON_CRAFT_TAB: &str = "icon-craft-tab.svg";
pub(crate) const ICON_WIKI: &str = "icon-wiki.svg";
pub(crate) const ICON_FORUM: &str = "icon-forum.svg";
pub(crate) const TIP_SHIELD: &str = "tip-shield.svg";
pub(crate) const TIP_SWORD: &str = "tip-sword.svg";
pub(crate) const TIP_CHECK: &str = "tip-check.svg";
pub(crate) const TIP_WARN: &str = "tip-warn.svg";
pub(crate) const TIP_CROSS: &str = "tip-cross.svg";
pub(crate) const TIP_CRAFT: &str = "tip-craft.svg";
pub(crate) const TIP_SPARK: &str = "tip-spark.svg";
pub(crate) const TIP_VALUE: &str = "tip-value.svg";
pub(crate) const TIP_CLOCK: &str = "tip-clock.svg";
pub(crate) const TIP_TIP: &str = "tip-tip.svg";
pub(crate) const TIP_BULLET: &str = "tip-bullet.svg";
pub(crate) const ICON_CERT_GREEN: &str = "icon-cert-green.svg";
pub(crate) const ICON_CERT_YELLOW: &str = "icon-cert-yellow.svg";
pub(crate) const ICON_CERT_ORANGE: &str = "icon-cert-orange.svg";
pub(crate) const ICON_CERT_RED: &str = "icon-cert-red.svg";
pub(crate) const ORB_DIVINE: &str = "orb-divine.svg";
pub(crate) const ORB_EXALTED: &str = "orb-exalted.svg";
pub(crate) const ORB_CHAOS: &str = "orb-chaos.svg";
pub(crate) const DIVIDER_ORNATE: &str = "divider-ornate.svg";

/// O(1) index into [`ASSETS`] so lookup and paintable caching never scan or allocate.
fn asset_index(name: &str) -> Option<usize> {
    match name {
        "header-rare-l.svg" => Some(0),
        "header-rare-r.svg" => Some(1),
        "header-unique-l.svg" => Some(2),
        "header-unique-r.svg" => Some(3),
        "header-magic-l.svg" => Some(4),
        "header-magic-r.svg" => Some(5),
        "header-currency-l.svg" => Some(6),
        "header-currency-r.svg" => Some(7),
        "header-waystone-l.svg" => Some(8),
        "header-waystone-r.svg" => Some(9),
        "divider-ornate.svg" => Some(10),
        "corner-tl.svg" => Some(11),
        "corner-tr.svg" => Some(12),
        "corner-bl.svg" => Some(13),
        "corner-br.svg" => Some(14),
        "corner-tl-slate.svg" => Some(15),
        "corner-tr-slate.svg" => Some(16),
        "corner-bl-slate.svg" => Some(17),
        "corner-br-slate.svg" => Some(18),
        "orb-divine.svg" => Some(19),
        "orb-exalted.svg" => Some(20),
        "orb-chaos.svg" => Some(21),
        "icon-merchant.svg" => Some(22),
        "icon-fixer-warn.svg" => Some(23),
        "icon-pin.svg" => Some(24),
        "icon-sync.svg" => Some(25),
        "icon-vs.svg" => Some(26),
        "icon-price.svg" => Some(27),
        "icon-trade-ext.svg" => Some(28),
        "icon-drag-grip.svg" => Some(29),
        "icon-resize-grip.svg" => Some(30),
        "icon-lock.svg" => Some(31),
        "icon-maps.svg" => Some(32),
        "icon-craft-tab.svg" => Some(33),
        "icon-wiki.svg" => Some(34),
        "icon-forum.svg" => Some(35),
        "tip-shield.svg" => Some(36),
        "tip-sword.svg" => Some(37),
        "tip-check.svg" => Some(38),
        "tip-warn.svg" => Some(39),
        "tip-cross.svg" => Some(40),
        "tip-craft.svg" => Some(41),
        "tip-spark.svg" => Some(42),
        "tip-value.svg" => Some(43),
        "tip-clock.svg" => Some(44),
        "tip-tip.svg" => Some(45),
        "tip-bullet.svg" => Some(46),
        "icon-cert-green.svg" => Some(47),
        "icon-cert-yellow.svg" => Some(48),
        "icon-cert-orange.svg" => Some(49),
        "icon-cert-red.svg" => Some(50),
        _ => None,
    }
}

macro_rules! emblem_png {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../../assets/poe2/emblems/", $name)) as &[u8],
        )
    };
}

/// Embedded bespoke 96×96 rounded PNG medallions for tooltip headers (decoded in-memory via
/// `gdk::Texture::from_bytes`, zero disk writes, crisp on 1×–3× HiDPI).
pub(crate) const EMBLEMS: &[(&str, &[u8])] = &[
    // 9 category medallions
    emblem_png!("emblem-defense.png"),
    emblem_png!("emblem-offense.png"),
    emblem_png!("emblem-pricing.png"),
    emblem_png!("emblem-mechanic.png"),
    emblem_png!("emblem-modifier.png"),
    emblem_png!("emblem-stat.png"),
    emblem_png!("emblem-build.png"),
    emblem_png!("emblem-waystone.png"),
    emblem_png!("emblem-control.png"),
    // 8 specialized PoE 2 / Wiki-inspired mechanic medallions
    emblem_png!("emblem-whittling.png"),
    emblem_png!("emblem-vitality.png"),
    emblem_png!("emblem-resist.png"),
    emblem_png!("emblem-fracture.png"),
    emblem_png!("emblem-spirit.png"),
    emblem_png!("emblem-corrupt.png"),
    emblem_png!("emblem-desecrate.png"),
    emblem_png!("emblem-anoint.png"),
];

pub(crate) const EMBLEM_DEFENSE: &str = "emblem-defense.png";
pub(crate) const EMBLEM_OFFENSE: &str = "emblem-offense.png";
pub(crate) const EMBLEM_PRICING: &str = "emblem-pricing.png";
pub(crate) const EMBLEM_MECHANIC: &str = "emblem-mechanic.png";
pub(crate) const EMBLEM_MODIFIER: &str = "emblem-modifier.png";
pub(crate) const EMBLEM_STAT: &str = "emblem-stat.png";
pub(crate) const EMBLEM_BUILD: &str = "emblem-build.png";
pub(crate) const EMBLEM_WAYSTONE: &str = "emblem-waystone.png";
pub(crate) const EMBLEM_CONTROL: &str = "emblem-control.png";
pub(crate) const EMBLEM_WHITTLING: &str = "emblem-whittling.png";
pub(crate) const EMBLEM_VITALITY: &str = "emblem-vitality.png";
pub(crate) const EMBLEM_RESIST: &str = "emblem-resist.png";
pub(crate) const EMBLEM_FRACTURE: &str = "emblem-fracture.png";
pub(crate) const EMBLEM_SPIRIT: &str = "emblem-spirit.png";
pub(crate) const EMBLEM_CORRUPT: &str = "emblem-corrupt.png";
pub(crate) const EMBLEM_DESECRATE: &str = "emblem-desecrate.png";
pub(crate) const EMBLEM_ANOINT: &str = "emblem-anoint.png";

fn emblem_index(name: &str) -> Option<usize> {
    match name {
        "emblem-defense.png" => Some(0),
        "emblem-offense.png" => Some(1),
        "emblem-pricing.png" => Some(2),
        "emblem-mechanic.png" => Some(3),
        "emblem-modifier.png" => Some(4),
        "emblem-stat.png" => Some(5),
        "emblem-build.png" => Some(6),
        "emblem-waystone.png" => Some(7),
        "emblem-control.png" => Some(8),
        "emblem-whittling.png" => Some(9),
        "emblem-vitality.png" => Some(10),
        "emblem-resist.png" => Some(11),
        "emblem-fracture.png" => Some(12),
        "emblem-spirit.png" => Some(13),
        "emblem-corrupt.png" => Some(14),
        "emblem-desecrate.png" => Some(15),
        "emblem-anoint.png" => Some(16),
        _ => None,
    }
}

/// Selects the most iconic PoE 2 medallion emblem for a tooltip header: specialized mechanic
/// artwork when the title matches an iconic PoE 2 system (Whittling, Fracture, Spirit, Vaal
/// Corruption, Abyssal Desecration, Liquid Emotion Anoint, Elemental Ward, Life/ES Vitality),
/// otherwise the matching category emblem.
pub(crate) fn tooltip_emblem_for(category: &str, title: &str) -> &'static str {
    let mut stack = [0u8; 128];
    let owned: String;
    let low: &str = if title.len() <= stack.len() {
        for (dst, &src) in stack[..title.len()].iter_mut().zip(title.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        // Lowercasing ASCII uppercase bytes in valid UTF-8 always preserves UTF-8 validity.
        std::str::from_utf8(&stack[..title.len()]).unwrap_or("")
    } else {
        owned = title.to_ascii_lowercase();
        &owned
    };
    if low.contains("whittl")
        || low.contains("erasure")
        || low.contains("sinistral")
        || low.contains("dextral")
    {
        return EMBLEM_WHITTLING;
    }
    if low.contains("fractur") {
        return EMBLEM_FRACTURE;
    }
    if low.contains("spirit") {
        return EMBLEM_SPIRIT;
    }
    if low.contains("corrupt")
        || low.contains("vaal")
        || low.contains("sanctif")
        || low.contains("bloodmark")
    {
        return EMBLEM_CORRUPT;
    }
    if low.contains("desecrat")
        || low.contains("abyss")
        || low.contains("well of souls")
        || low.contains("preserved ")
        || low.contains("jawbone")
        || low.contains("collarbone")
        || low.contains("vertebra")
        || low.contains("cranium")
    {
        return EMBLEM_DESECRATE;
    }
    if low.contains("anoint")
        || low.contains("instill")
        || low.contains("emotion")
        || low.contains("distilled")
        || low.contains("liquid ")
    {
        return EMBLEM_ANOINT;
    }
    if low.contains("resist")
        || low.contains("overcap")
        || low.contains("penetration")
        || low.contains("exposure")
        || low.contains("ailment")
        || low.contains("freeze")
        || low.contains("ignite")
        || low.contains("shock")
        || low.contains("electrocute")
        || low.contains("chill")
        || low.contains("chaos")
    {
        return EMBLEM_RESIST;
    }
    if low.contains("life")
        || low.contains("energy shield")
        || low.contains("ehp")
        || low.contains("effective hp")
        || low.contains("regen")
        || low.contains("leech")
        || low.contains("recoup")
        || low.contains("mana")
        || low.contains("vitality")
        || low.contains("max hit")
    {
        return EMBLEM_VITALITY;
    }

    let cat = category.trim();
    if cat.eq_ignore_ascii_case("defense") {
        EMBLEM_DEFENSE
    } else if cat.eq_ignore_ascii_case("offense") {
        EMBLEM_OFFENSE
    } else if cat.eq_ignore_ascii_case("pricing") {
        EMBLEM_PRICING
    } else if cat.eq_ignore_ascii_case("mechanic") {
        EMBLEM_MECHANIC
    } else if cat.eq_ignore_ascii_case("modifier") {
        EMBLEM_MODIFIER
    } else if cat.eq_ignore_ascii_case("build") {
        EMBLEM_BUILD
    } else if cat.eq_ignore_ascii_case("waystone") {
        EMBLEM_WAYSTONE
    } else if cat.eq_ignore_ascii_case("control") {
        EMBLEM_CONTROL
    } else {
        EMBLEM_STAT
    }
}

fn embedded(name: &str) -> Option<&'static [u8]> {
    asset_index(name).map(|idx| ASSETS[idx].1)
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
    // All 33 embedded SVGs are < 4.1 KiB, so a single 8 KiB stack buffer verifies exact byte
    // equality (detecting shorter, longer, and same-length tampering) with zero fstat syscalls
    // and zero heap buffer allocations.
    let mut stack_buf = [0u8; 8192];
    let mut target = PathBuf::with_capacity(dir.as_os_str().len() + 32);
    target.push(dir);
    for (name, bytes) in ASSETS {
        target.push(name);
        let up_to_date = fs::File::open(&target).is_ok_and(|mut f| {
            if bytes.len() < stack_buf.len() {
                let mut total = 0usize;
                loop {
                    match f.read(&mut stack_buf[total..]) {
                        Ok(0) => return total == bytes.len() && &stack_buf[..total] == *bytes,
                        Ok(n) => {
                            total += n;
                            if total > bytes.len() {
                                return false;
                            }
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => return false,
                    }
                }
            } else {
                let mut buf = Vec::with_capacity(bytes.len());
                f.read_to_end(&mut buf).is_ok() && buf.as_slice() == *bytes
            }
        });
        if !up_to_date {
            if let Err(e) = atomic_write_file_with(&target, bytes, AtomicWriteOptions::CACHE) {
                target.pop();
                return Err(e);
            }
            written += 1;
        }
        target.pop();
    }
    Ok(written)
}

/// Deterministic manifest stamp covering [`CACHE_SUBDIR`], asset count, and exact embedded
/// content bytes (FNV-1a 64-bit) so warm startups validate the entire SVG cache with a single
/// small file read instead of opening and reading all 51 SVGs.
fn asset_manifest_stamp() -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, bytes) in ASSETS {
        for &b in name.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
        for &b in *bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xfe;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("v1:{CACHE_SUBDIR}:{}:{h:016x}\n", ASSETS.len())
}

/// Lazily materialized asset directory (once per process). `None` if the cache is unusable.
fn asset_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = cache_root()?.join(APP_CACHE_DIR).join(CACHE_SUBDIR);
        let manifest_path = dir.join(".manifest");
        let stamp = asset_manifest_stamp();
        if fs::read_to_string(&manifest_path)
            .ok()
            .is_some_and(|s| s == stamp)
            && dir.join(ASSETS[0].0).is_file()
            && dir.join(ASSETS[ASSETS.len() - 1].0).is_file()
        {
            return Some(dir);
        }
        match materialize_into(&dir) {
            Ok(_) => {
                let _ = atomic_write_file_with(
                    &manifest_path,
                    stamp.as_bytes(),
                    AtomicWriteOptions::CACHE,
                );
                Some(dir)
            }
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

/// Fast check whether the embedded SVG asset cache is materialized and usable.
pub(crate) fn is_materialized() -> bool {
    asset_dir().is_some()
}

/// Absolute path of a materialized asset (only for known embedded names). Lazily repairs a
/// single missing file if it was deleted after the `.manifest` stamp was written.
pub(crate) fn asset_path(name: &str) -> Option<PathBuf> {
    let bytes = embedded(name)?;
    let p = asset_dir()?.join(name);
    if p.is_file() {
        return Some(p);
    }
    atomic_write_file_with(&p, bytes, AtomicWriteOptions::CACHE)
        .ok()
        .and_then(|()| p.is_file().then_some(p))
}

/// RFC 3986 `file://` URI with every byte outside the unreserved set (and `/`) percent-encoded,
/// so it is safe inside a GTK CSS `url("…")` string.
#[cfg(test)]
pub(crate) fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity(7 + bytes.len());
    out.push_str("file://");
    let mut copy_start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let safe = matches!(
            b,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/'
        );
        if !safe {
            if copy_start < i
                && let Ok(s) = std::str::from_utf8(&bytes[copy_start..i])
            {
                out.push_str(s);
            }
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
            copy_start = i + 1;
        }
    }
    if copy_start < bytes.len()
        && let Ok(s) = std::str::from_utf8(&bytes[copy_start..])
    {
        out.push_str(s);
    }
    out
}

thread_local! {
    /// Fixed-size cache of embedded SVG paintables (GTK main thread only), indexed directly by
    /// [`asset_index`] so repeated HUD renders reuse vector `GtkSvg` paintables in O(1) with
    /// zero hashing, zero allocations, and a hard bound of `ASSETS.len()` entries.
    static SVG_PAINTABLES: RefCell<[Option<Option<gdk::Paintable>>; ASSETS.len()]> =
        const { RefCell::new([const { None }; ASSETS.len()]) };
    /// Fixed-size cache of in-memory decoded PNG medallion paintables (`gdk::Texture`), zero disk
    /// writes and O(1) lookup by [`emblem_index`].
    static EMBLEM_PAINTABLES: RefCell<[Option<Option<gdk::Paintable>>; EMBLEMS.len()]> =
        const { RefCell::new([const { None }; EMBLEMS.len()]) };
}

fn emblem_paintable(name: &str) -> Option<gdk::Paintable> {
    let idx = emblem_index(name)?;
    if let Some(cached) = EMBLEM_PAINTABLES.with(|c| c.borrow()[idx].clone()) {
        return cached;
    }
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(EMBLEMS[idx].1));
    let paintable = gtk4::gdk_pixbuf::Pixbuf::from_stream(&stream, gio::Cancellable::NONE)
        .ok()
        .map(|pb| gdk::Texture::for_pixbuf(&pb).upcast());
    EMBLEM_PAINTABLES.with(|c| c.borrow_mut()[idx] = Some(paintable.clone()));
    paintable
}

/// Crisp 96×96 bespoke painted medallion rendered at `size_px` logical pixels (HiDPI crisp).
pub(crate) fn emblem_widget(name: &str, size_px: i32) -> Image {
    let img = match emblem_paintable(name) {
        Some(p) => Image::from_paintable(Some(&p)),
        None => Image::new(),
    };
    img.set_pixel_size(size_px);
    img.add_css_class("eu5-tip-emblem");
    img.set_can_target(false);
    img
}

fn svg_paintable(name: &str) -> Option<gdk::Paintable> {
    let idx = asset_index(name)?;
    if let Some(cached) = SVG_PAINTABLES.with(|c| c.borrow()[idx].clone()) {
        return cached;
    }
    let paintable = asset_path(name).and_then(|p| {
        Image::from_file(&p).paintable().or_else(|| {
            gdk::Texture::from_file(&gio::File::for_path(&p))
                .ok()
                .map(|t| t.upcast())
        })
    });
    SVG_PAINTABLES.with(|c| c.borrow_mut()[idx] = Some(paintable.clone()));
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
    let trimmed = rarity.trim();
    if trimmed.eq_ignore_ascii_case("unique") || trimmed.eq_ignore_ascii_case("relic") {
        "unique"
    } else if trimmed.eq_ignore_ascii_case("rare") {
        "rare"
    } else if trimmed.eq_ignore_ascii_case("magic") {
        "magic"
    } else if trimmed.eq_ignore_ascii_case("waystone") {
        "waystone"
    } else {
        "currency"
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
    let safe = |b: u8| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'~' | b'/' | b'%' | b'+' | b'=' | b','
            )
    };
    if !path.bytes().all(safe) {
        return None;
    }
    // Validate every `%XX` escape: require two ASCII hex digits and reject encoded `.`, `/`,
    // `\`, and ASCII control bytes (< 0x20 or 0x7F) to block percent-encoded path traversal.
    let pbytes = path.as_bytes();
    let mut i = 0;
    while i < pbytes.len() {
        if pbytes[i] == b'%' {
            let (Some(&h1), Some(&h2)) = (pbytes.get(i + 1), pbytes.get(i + 2)) else {
                return None;
            };
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            let decoded = (hex(h1)? << 4) | hex(h2)?;
            if decoded < 0x20 || decoded == 0x7F || matches!(decoded, b'.' | b'/' | b'\\') {
                return None;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    if path
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    if path.len() >= 5 && path.as_bytes()[path.len() - 5..].eq_ignore_ascii_case(b".webp") {
        Some("webp")
    } else if path.len() >= 4 && path.as_bytes()[path.len() - 4..].eq_ignore_ascii_case(b".png") {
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
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = f.metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > CDN_MAX_BYTES {
        return false;
    }
    let mut head = [0u8; 12];
    let n = f.read(&mut head).unwrap_or(0);
    is_valid_icon_bytes(&head[..n], meta.len())
}

/// Sanitized stable cache key (`[a-z0-9_-]`, max 48 chars); borrows without allocating when
/// already clean lowercase ASCII (the hot path for `"divine"`, `"exalted"`, `"chaos"`, `"mirror"`).
fn sanitize_icon_key_cow(key: &str) -> Option<Cow<'_, str>> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= 48
        && trimmed
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
    {
        return Some(Cow::Borrowed(trimmed));
    }
    let mut out = String::with_capacity(trimmed.len().min(48));
    for ch in trimmed.chars() {
        if out.len() >= 48 {
            break;
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || matches!(lower, '-' | '_') {
            out.push(lower);
        }
    }
    (!out.is_empty()).then_some(Cow::Owned(out))
}

/// `~/.cache/poe2-pob-overlay/cdn-icons` (not created here).
pub(crate) fn cdn_dir() -> Option<PathBuf> {
    Some(cache_root()?.join(APP_CACHE_DIR).join(CDN_SUBDIR))
}

/// Locally cached artwork for `key` inside `dir` (`<key>.webp` preferred, then `<key>.png`).
pub(crate) fn cached_icon_in(dir: &Path, key: &str) -> Option<PathBuf> {
    let k = sanitize_icon_key_cow(key)?;
    // `sanitize_icon_key_cow` restricts `k` to `[a-z0-9_-]` (never contains `.`), so
    // `set_extension` safely appends/replaces `.webp` and `.png` in a single PathBuf.
    let mut candidate = PathBuf::with_capacity(dir.as_os_str().len() + 1 + k.len() + 5);
    candidate.push(dir);
    candidate.push(k.as_ref());
    for ext in ["webp", "png"] {
        candidate.set_extension(ext);
        if file_is_valid_icon(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Downloads one allow-listed CDN image into `dir/<key>.<ext>` (atomic temp file + rename).
/// Blocking: call from a background thread only. Never follows redirects, HTTPS only, 6 s
/// timeout, 256 KiB cap, magic-byte verified. Rejected URLs never spawn a process.
pub(crate) fn download_icon_into(dir: &Path, key: &str, url: &str) -> io::Result<PathBuf> {
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    let ext = validate_cdn_url(url).ok_or_else(|| invalid("CDN URL not allow-listed"))?;
    let k = sanitize_icon_key_cow(key).ok_or_else(|| invalid("empty icon key"))?;
    fs::create_dir_all(dir)?;
    let target = dir.join(format!("{k}.{ext}"));
    let tmp = unique_sibling_tmp_path(&target, "cdn_icon");
    let max_bytes = CDN_MAX_BYTES.to_string();
    let status = Command::new("curl")
        .args([
            "-q",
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

struct CdnTextureCache {
    warm_gen: u64,
    map: HashMap<String, Option<gdk::Texture>>,
}

thread_local! {
    /// Decoded official textures keyed by sanitized key (GTK main thread only) with generation
    /// invalidation. Lookup borrows `&str` with zero heap allocations on cache hit, and clears
    /// stale entries immediately when [`CdnWarmState::generation`] advances after warm-up finishes.
    static TEXTURES: RefCell<CdnTextureCache> = RefCell::new(CdnTextureCache {
        warm_gen: 0,
        map: HashMap::new(),
    });
}

fn cdn_texture(key: &str, warm_gen: u64) -> Option<gdk::Texture> {
    if cdn_icons_opted_out() {
        return None;
    }
    let sanitized = sanitize_icon_key_cow(key)?;
    let cached = TEXTURES.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.warm_gen != warm_gen {
            cache.map.clear();
            cache.warm_gen = warm_gen;
            return None;
        }
        cache.map.get(sanitized.as_ref()).cloned()
    });
    if let Some(hit) = cached {
        return hit;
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
        let mut cache = c.borrow_mut();
        if cache.warm_gen != warm_gen {
            cache.map.clear();
            cache.warm_gen = warm_gen;
        } else if cache.map.len() >= 64 {
            cache.map.clear();
        }
        cache.map.insert(sanitized.into_owned(), tex.clone());
    });
    tex
}

/// Official cached artwork for `key` (`.webp`/`.png` → `gdk::Texture` → paintable) at
/// `size_px`, or the embedded `svg` instantly when offline / not cached yet.
pub(crate) fn cdn_or_svg_icon(
    key: &str,
    svg: &str,
    size_px: i32,
    cdn_warm: &CdnWarmState,
) -> Image {
    let Some(tex) = cdn_texture(key, cdn_warm.generation()) else {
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
pub(crate) fn set_cdn_or_svg(img: &Image, key: &str, svg: &str, cdn_warm: &CdnWarmState) {
    match cdn_texture(key, cdn_warm.generation()) {
        Some(tex) => {
            img.set_paintable(Some(&tex));
            if !img.has_css_class("cdn-icon") {
                img.add_css_class("cdn-icon");
            }
        }
        None => {
            set_icon(img, svg);
            if img.has_css_class("cdn-icon") {
                img.remove_css_class("cdn-icon");
            }
        }
    }
}

/// Divine / Exalted orb for a price (official cached art, SVG fallback).
pub(crate) fn currency_orb_widget(
    ex: f64,
    divine_ex_rate: f64,
    size_px: i32,
    cdn_warm: &CdnWarmState,
) -> Image {
    let key = currency_key_for(ex, divine_ex_rate);
    cdn_or_svg_icon(key, svg_fallback_for(key), size_px, cdn_warm)
}

/// Updates an existing orb image for a new price (keeps its pixel size).
pub(crate) fn set_currency_orb(img: &Image, ex: f64, divine_ex_rate: f64, cdn_warm: &CdnWarmState) {
    let key = currency_key_for(ex, divine_ex_rate);
    set_cdn_or_svg(img, key, svg_fallback_for(key), cdn_warm);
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
        assert_eq!(ASSETS.len(), 51);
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
        for (i, (name, _)) in ASSETS.iter().enumerate() {
            assert_eq!(
                asset_index(name),
                Some(i),
                "asset_index mismatch for {name}"
            );
        }
        assert_eq!(asset_index("nope.svg"), None);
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
            ICON_MAPS,
            ICON_CRAFT_TAB,
            ICON_WIKI,
            ICON_FORUM,
            TIP_SHIELD,
            TIP_SWORD,
            TIP_CHECK,
            TIP_WARN,
            TIP_CROSS,
            TIP_CRAFT,
            TIP_SPARK,
            TIP_VALUE,
            TIP_CLOCK,
            TIP_TIP,
            TIP_BULLET,
            ICON_CERT_GREEN,
            ICON_CERT_YELLOW,
            ICON_CERT_ORANGE,
            ICON_CERT_RED,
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
                fs::read(dir.join(name)).expect("read").as_slice(),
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
        assert_eq!(plate_variant("Relic"), "unique");
        assert_eq!(plate_variant(" RELIC "), "unique");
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
        for url in crate::price::economy::KNOWN_CURRENCY_ICONS
            .iter()
            .map(|(_, u)| *u)
        {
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
            "https://assets.poe.ninja/%2e%2e/etc/passwd.png",
            "https://assets.poe.ninja/%2E/a.png",
            "https://assets.poe.ninja/a%2fb.png",
            "https://assets.poe.ninja/a%2Fb.png",
            "https://assets.poe.ninja/a%5cb.png",
            "https://assets.poe.ninja/a%00b.png",
            "https://assets.poe.ninja/a%0Ab.png",
            "https://assets.poe.ninja/a%7fb.png",
            "https://assets.poe.ninja/a%2.png",
            "https://assets.poe.ninja/a%ZZ.png",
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
        assert_eq!(
            cached_icon_in(&dir, "Divine"),
            Some(dir.join("divine.webp"))
        );
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.resize(64, 0);
        fs::write(dir.join("exalted.png"), &png).expect("write");
        assert_eq!(
            cached_icon_in(&dir, "exalted"),
            Some(dir.join("exalted.png"))
        );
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
            (
                "divine".to_string(),
                "https://evil.example/d.webp".to_string(),
            ),
            (
                "chaos".to_string(),
                "http://assets.poe.ninja/c.webp".to_string(),
            ),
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
            assert!(
                crate::price::economy::known_currency_icon_url(k).is_some(),
                "{k}"
            );
        }
    }

    #[test]
    fn embedded_emblems_are_valid_pngs_and_route_diversely() {
        assert_eq!(EMBLEMS.len(), 17);
        let mut names: Vec<&str> = EMBLEMS.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), EMBLEMS.len());
        for (i, (name, bytes)) in EMBLEMS.iter().enumerate() {
            assert!(name.ends_with(".png"), "{name}");
            assert_eq!(
                emblem_index(name),
                Some(i),
                "emblem_index mismatch for {name}"
            );
            assert!(
                bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
                "{name} invalid PNG header"
            );
            assert!(
                bytes.len() > 1000 && bytes.len() < 24_576,
                "{name} unexpected size {}",
                bytes.len()
            );
        }
        assert_eq!(emblem_index("nope.png"), None);

        // Specialized PoE 2 mechanic routing
        assert_eq!(
            tooltip_emblem_for("defense", "Life Regeneration"),
            EMBLEM_VITALITY
        );
        assert_eq!(tooltip_emblem_for("defense", "Evasion"), EMBLEM_DEFENSE);
        assert_eq!(
            tooltip_emblem_for("defense", "Fire Resistance"),
            EMBLEM_RESIST
        );
        assert_eq!(
            tooltip_emblem_for("mechanic", "Omen of Whittling"),
            EMBLEM_WHITTLING
        );
        assert_eq!(
            tooltip_emblem_for("mechanic", "Fracturing Orb"),
            EMBLEM_FRACTURE
        );
        assert_eq!(tooltip_emblem_for("stat", "Spirit"), EMBLEM_SPIRIT);
        assert_eq!(
            tooltip_emblem_for("mechanic", "Vaal Orb Corruption"),
            EMBLEM_CORRUPT
        );
        assert_eq!(
            tooltip_emblem_for("pricing", "Preserved Rib"),
            EMBLEM_DESECRATE
        );
        assert_eq!(
            tooltip_emblem_for("mechanic", "Amulet Anointing"),
            EMBLEM_ANOINT
        );
        // Category fallbacks
        assert_eq!(tooltip_emblem_for("offense", "Combo DPS"), EMBLEM_OFFENSE);
        assert_eq!(tooltip_emblem_for("pricing", "Exalted Orb"), EMBLEM_PRICING);
        assert_eq!(tooltip_emblem_for("build", "Build Archetype"), EMBLEM_BUILD);
        assert_eq!(
            tooltip_emblem_for("waystone", "Waystone Tier"),
            EMBLEM_WAYSTONE
        );
        assert_eq!(tooltip_emblem_for("modifier", "Prefix"), EMBLEM_MODIFIER);
        assert_eq!(tooltip_emblem_for("control", "Pin Overlay"), EMBLEM_CONTROL);
        assert_eq!(tooltip_emblem_for("mechanic", "Quality"), EMBLEM_MECHANIC);
        assert_eq!(tooltip_emblem_for("stat", "Item Level"), EMBLEM_STAT);
    }
}
