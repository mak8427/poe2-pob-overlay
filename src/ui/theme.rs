use crate::config::UiConfig;
use crate::ui::scaling::scale_css_px;
use crate::ui::tooltip_style::eu5_tooltip_and_chrome_css;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// Header-plate accents `(variant, light rgb, dark rgb)` matching the endcap SVG palettes.
const PLATE_ACCENTS: [(&str, &str, &str); 5] = [
    ("rare", "216, 182, 108", "111, 83, 36"),
    ("unique", "209, 120, 56", "95, 44, 18"),
    ("magic", "124, 137, 230", "44, 53, 110"),
    ("currency", "207, 192, 155", "94, 83, 60"),
    ("waystone", "204, 85, 76", "84, 27, 23"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeKind {
    T3,
    Poe2,
    Obsidian,
    Noctalia,
}

#[inline]
fn theme_kind(theme: &str) -> ThemeKind {
    let t = theme.trim();
    if t.eq_ignore_ascii_case("t3")
        || t.eq_ignore_ascii_case("t3-code")
        || t.eq_ignore_ascii_case("mono")
        || t.eq_ignore_ascii_case("minimal")
    {
        ThemeKind::T3
    } else if t.eq_ignore_ascii_case("poe2")
        || t.eq_ignore_ascii_case("poe-gold")
        || t.eq_ignore_ascii_case("poe")
    {
        ThemeKind::Poe2
    } else if t.eq_ignore_ascii_case("obsidian") {
        ThemeKind::Obsidian
    } else {
        ThemeKind::Noctalia
    }
}

pub(crate) fn is_poe2_theme(cfg: &UiConfig) -> bool {
    theme_kind(&cfg.theme) == ThemeKind::Poe2
}

pub(crate) fn is_t3_theme(cfg: &UiConfig) -> bool {
    theme_kind(&cfg.theme) == ThemeKind::T3
}

/// Modern geometric sans-serif typography for the T3 Code dark monochrome theme.
/// Kept in sync with `assets/themes/t3.css`.
pub(crate) const T3_SANS_FONT: &str =
    "\"Inter\", \"Geist\", \"Cantarell\", \"Segoe UI\", sans-serif";

/// PoE 2 Trade typography: Fontin (if installed) with crisp small-caps serif fallbacks.
/// Kept in sync with `assets/themes/poe2_trade.css`.
pub(crate) const POE2_TITLE_FONT: &str =
    "\"Fontin SmallCaps\", \"Fontin\", \"Cinzel\", \"Noto Serif\", \"Liberation Serif\", serif";

/// Static base stylesheet referencing `@define-color ui_*` tokens so `build_css` avoids
/// 374 runtime format interpolations.
const BASE_CSS: &str = include_str!("../../assets/themes/base.css");

/// Static PoE 2 ornate header-plate layout shared across themes.
const ORNAMENT_CSS: &str = include_str!("../../assets/themes/ornament.css");

/// Clean-room PoE 2 Trade static skin (`poe2` theme only).
const POE2_TRADE_CSS: &str = include_str!("../../assets/themes/poe2_trade.css");

/// T3 Code-inspired modern dark monochrome static skin (`t3` theme only).
const T3_CSS: &str = include_str!("../../assets/themes/t3.css");

/// Trade tooltip header plate fills `(variant, top, mid, bottom, rail rgb)` for the `poe2` theme.
const TRADE_PLATES: [(&str, &str, &str, &str, &str); 5] = [
    ("rare", "#1e190b", "#2d2511", "#171308", "200, 166, 92"),
    ("unique", "#261309", "#381b0c", "#190c05", "201, 120, 60"),
    ("magic", "#0e1328", "#192246", "#0a0d1c", "138, 150, 232"),
    ("currency", "#1c1913", "#2b261c", "#14120d", "191, 174, 134"),
    ("waystone", "#280e0e", "#3b1414", "#1a0909", "196, 85, 76"),
];

/// Clean-room PoE 2 Trade skin (`poe2` theme only, appended last so it wins the cascade):
/// double-bordered rarity header plates, Trade rarity / mod colors, smoky price plates,
/// navy market buttons, burnished-gold live accents and green Instant Buyout badges.
/// Original CSS written from scratch — no GGG stylesheet is used or copied.
fn write_poe2_trade_css(css: &mut String) {
    css.push('\n');
    css.push_str(POE2_TRADE_CSS);
    for (variant, top, mid, bot, rail) in TRADE_PLATES {
        let _ = write!(
            css,
            ".header-plate.plate-{variant} {{\n    background-image: linear-gradient(to bottom, {top}, {mid} 50%, {bot});\n    border: 1px solid rgba({rail}, 0.85);\n    box-shadow: inset 0 0 0 1px rgba(6, 5, 3, 0.95), inset 0 0 0 2px rgba({rail}, 0.42), 0 1px 3px rgba(0, 0, 0, 0.7);\n}}\n"
        );
    }
}

/// T3 Code-inspired modern dark monochrome skin: deep pure-black canvas, razor-thin white
/// hairlines, crisp pure-white text, clean geometric sans-serif, zero medieval filigree, and
/// restrained semantic emerald/amber/rose accents strictly for numeric deltas and warnings.
fn write_t3_css(css: &mut String) {
    css.push('\n');
    css.push_str(T3_CSS);
}

/// PoE 2 ornament layer: rarity-tinted header plates and engraved divider tuning.
/// Note: `.hud-card` corner filigree SVGs are rendered in-process via native `GtkSvg` widgets
/// inside `OverlayUi` rather than CSS `url("file:///...svg")`, avoiding spawning an external
/// `bwrap`/`glycin-svg` sandbox process on first HUD draw.
fn write_ornament_css(cfg: &UiConfig, css: &mut String) {
    let poe2 = is_poe2_theme(cfg);
    let (line_a, band_top, band_mid, band_bot, endcap_op, divider_op) = if poe2 {
        (0.55, 0.30, 0.10, 0.20, 1.0, 1.0)
    } else {
        (0.36, 0.16, 0.04, 0.10, 0.85, 0.55)
    };

    css.push('\n');
    css.push_str(ORNAMENT_CSS);
    let _ = write!(
        css,
        ".plate-endcap {{ opacity: {endcap_op:.2}; }}\n.rule-ornate {{ margin: 1px 0 1px 0; opacity: {divider_op:.2}; }}\n"
    );
    for (variant, light, dark) in PLATE_ACCENTS {
        let _ = write!(
            css,
            ".header-plate.plate-{variant} {{\n    background-image: linear-gradient(to right, rgba({light}, 0.0), rgba({light}, {line_a:.2}) 50%, rgba({light}, 0.0)), linear-gradient(to right, rgba({light}, 0.0), rgba({light}, {line_a:.2}) 50%, rgba({light}, 0.0)), linear-gradient(to bottom, rgba({dark}, {band_top:.2}), rgba(10, 9, 8, {band_mid:.2}) 55%, rgba({dark}, {band_bot:.2}));\n}}\n"
        );
    }
}

/// Theme palette. Verdict / delta / rarity colors are shared across themes so the
/// "glance language" (green = equip, amber = look, brick = vendor, red = skip) never changes.
pub(crate) struct Palette {
    pub bg: String,
    pub hair: &'static str,
    pub hair_soft: &'static str,
    pub accent: &'static str,
    pub accent_dim: &'static str,
    pub accent_bg: &'static str,
    pub accent_hover_bg: &'static str,
    pub border_accent: &'static str,
    pub text: &'static str,
    pub soft: &'static str,
    pub muted: &'static str,
    pub title_font: &'static str,
    pub title_caps: &'static str,
    pub title_size: &'static str,
    pub radius: u8,
}

pub(crate) fn palette(cfg: &UiConfig) -> Palette {
    let op = if cfg.opacity.is_finite() {
        cfg.opacity.clamp(0.4, 1.0)
    } else {
        0.94
    };
    match theme_kind(&cfg.theme) {
        // T3 Code low-fatigue dark charcoal: soft off-white text, calm hairlines, zero harsh halation
        ThemeKind::T3 => Palette {
            bg: format!("rgba(17, 18, 20, {op:.2})"),
            hair: "rgba(226, 228, 233, 0.13)",
            hair_soft: "rgba(226, 228, 233, 0.08)",
            accent: "#d4d6dc",
            accent_dim: "#9397a3",
            accent_bg: "rgba(226, 228, 233, 0.06)",
            accent_hover_bg: "rgba(226, 228, 233, 0.12)",
            border_accent: "rgba(226, 228, 233, 0.24)",
            text: "#dcdde2",
            soft: "#c4c7d0",
            muted: "#7e828f",
            title_font: T3_SANS_FONT,
            title_caps: "normal",
            title_size: "15px",
            radius: 8,
        },
        // Native Path of Exile 2 Trade look: true obsidian, wrought bronze framing, Fontin small caps
        ThemeKind::Poe2 => Palette {
            bg: format!("rgba(6, 6, 8, {op:.2})"),
            hair: "rgba(110, 91, 52, 0.95)",
            hair_soft: "rgba(110, 91, 52, 0.45)",
            accent: "#c8a86b",
            accent_dim: "#a38d6d",
            accent_bg: "rgba(200, 168, 107, 0.08)",
            accent_hover_bg: "rgba(200, 168, 107, 0.18)",
            border_accent: "rgba(200, 168, 107, 0.58)",
            text: "#e6dfd0",
            soft: "#c8bfae",
            muted: "#7f7f7f",
            title_font: POE2_TITLE_FONT,
            title_caps: "small-caps",
            title_size: "17px",
            radius: 2,
        },
        ThemeKind::Obsidian => Palette {
            bg: format!("rgba(9, 10, 14, {op:.2})"),
            hair: "rgba(148, 163, 184, 0.30)",
            hair_soft: "rgba(148, 163, 184, 0.14)",
            accent: "#38bdf8",
            accent_dim: "#6f9fbf",
            accent_bg: "rgba(56, 189, 248, 0.08)",
            accent_hover_bg: "rgba(56, 189, 248, 0.18)",
            border_accent: "rgba(56, 189, 248, 0.55)",
            text: "#f1f5f9",
            soft: "#c6d0dc",
            muted: "#7f8b9c",
            title_font: "sans-serif",
            title_caps: "normal",
            title_size: "15px",
            radius: 6,
        },
        ThemeKind::Noctalia => Palette {
            // Noctalia
            bg: format!("rgba(14, 15, 22, {op:.2})"),
            hair: "rgba(191, 198, 224, 0.28)",
            hair_soft: "rgba(191, 198, 224, 0.12)",
            accent: "#bfc6e0",
            accent_dim: "#8d95ad",
            accent_bg: "rgba(191, 198, 224, 0.08)",
            accent_hover_bg: "rgba(191, 198, 224, 0.18)",
            border_accent: "rgba(191, 198, 224, 0.52)",
            text: "#e8ecf7",
            soft: "#c3c9db",
            muted: "#868ea6",
            title_font: "sans-serif",
            title_caps: "normal",
            title_size: "15px",
            radius: 8,
        },
    }
}

pub(crate) fn build_css(cfg: &UiConfig) -> String {
    let pal = palette(cfg);
    let Palette {
        bg,
        hair,
        hair_soft,
        accent,
        accent_dim,
        accent_bg,
        accent_hover_bg,
        border_accent,
        text,
        soft,
        muted,
        title_font,
        title_caps,
        title_size,
        radius,
    } = &pal;

    let mut css = String::with_capacity(if is_poe2_theme(cfg) {
        84 * 1024
    } else {
        64 * 1024
    });
    let _ = write!(
        css,
        r#"@define-color ui_bg {bg};
@define-color ui_hair {hair};
@define-color ui_hair_soft {hair_soft};
@define-color ui_accent {accent};
@define-color ui_accent_dim {accent_dim};
@define-color ui_accent_bg {accent_bg};
@define-color ui_accent_hover_bg {accent_hover_bg};
@define-color ui_border_accent {border_accent};
@define-color ui_text {text};
@define-color ui_soft {soft};
@define-color ui_muted {muted};
.card {{ border-radius: {radius}px; }}
.item-title {{ font-family: {title_font}; font-variant-caps: {title_caps}; font-size: {title_size}; }}
"#
    );
    css.push('\n');
    css.push_str(BASE_CSS);
    write_ornament_css(cfg, &mut css);
    if is_poe2_theme(cfg) {
        write_poe2_trade_css(&mut css);
    } else if is_t3_theme(cfg) {
        write_t3_css(&mut css);
    }
    css.push_str(&eu5_tooltip_and_chrome_css(cfg, &pal));
    css
}

/// Returns true when the GTK4 software Cairo renderer is explicitly selected,
/// in which case CSS hover `transition:` rules should be omitted to avoid 60 FPS CPU repaints.
pub(crate) fn is_software_cairo_renderer() -> bool {
    static IS_CAIRO: OnceLock<bool> = OnceLock::new();
    *IS_CAIRO.get_or_init(|| {
        std::env::var("GSK_RENDERER")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("cairo"))
    })
}

/// Strips `transition: ...;` CSS declarations without altering selector blocks or braces.
pub(crate) fn strip_css_transitions(css: &str) -> String {
    if !css.contains("transition:") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    for line in css.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("transition:") && trimmed.ends_with(';') {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Returns true when a single CSS `box-shadow` layer has a non-zero blur radius
/// (the 3rd numeric length token in `<offset-x> <offset-y> [<blur-radius> [<spread-radius>]]`).
fn box_shadow_layer_has_blur(layer: &str) -> bool {
    let mut len_idx = 0usize;
    let bytes = layer.as_bytes();
    let mut i = 0usize;
    let mut paren_depth = 0u32;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if paren_depth > 0 || b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Scan one token outside parentheses.
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'('
            && bytes[i] != b')'
        {
            i += 1;
        }
        let tok = &layer[start..i];
        let tb = tok.as_bytes();
        let is_len = !tb.is_empty()
            && (tb[0].is_ascii_digit()
                || ((tb[0] == b'-' || tb[0] == b'+') && tb.len() > 1 && tb[1].is_ascii_digit()));
        if is_len {
            len_idx += 1;
            if len_idx == 3 {
                let num_part = tok.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                return num_part.parse::<f64>().is_ok_and(|v| v.abs() > 1e-6);
            }
        }
    }
    false
}

/// Flattens blurred CSS `box-shadow` declarations (`blur > 0`) to crisp 0-blur borders/insets
/// (or `box-shadow: none;` when every shadow layer in a declaration was blurred), avoiding
/// costly software Gaussian blur passes under GTK4's Cairo renderer.
pub(crate) fn flatten_blurred_box_shadows(css: &str) -> String {
    if !css.contains("box-shadow:") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    for line in css.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed
            .strip_prefix("box-shadow:")
            .and_then(|s| s.strip_suffix(';'))
        {
            let val_t = val.trim();
            if val_t.eq_ignore_ascii_case("none") {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            // Split comma-separated shadow layers outside `rgba(...)` parentheses.
            let mut kept: Vec<&str> = Vec::new();
            let mut depth = 0u32;
            let mut seg_start = 0usize;
            for (idx, b) in val_t.bytes().enumerate() {
                match b {
                    b'(' => depth += 1,
                    b')' => depth = depth.saturating_sub(1),
                    b',' if depth == 0 => {
                        let layer = val_t[seg_start..idx].trim();
                        if !layer.is_empty() && !box_shadow_layer_has_blur(layer) {
                            kept.push(layer);
                        }
                        seg_start = idx + 1;
                    }
                    _ => {}
                }
            }
            let last_layer = val_t[seg_start..].trim();
            if !last_layer.is_empty() && !box_shadow_layer_has_blur(last_layer) {
                kept.push(last_layer);
            }
            let indent_len = line.len() - line.trim_start().len();
            out.push_str(&line[..indent_len]);
            if kept.is_empty() {
                out.push_str("box-shadow: none;\n");
            } else {
                out.push_str("box-shadow: ");
                for (k, layer) in kept.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(layer);
                }
                out.push_str(";\n");
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Cache key `(theme_lowercase, opacity_pct, is_software_cairo)` for the unscaled base CSS
/// so live zoom/resize only scales pixel lengths instead of re-formatting `theme.rs` + `tooltip_style.rs`.
pub(crate) fn base_css_cache_key(cfg: &UiConfig) -> (String, u32, bool) {
    let op = if cfg.opacity.is_finite() {
        cfg.opacity.clamp(0.4, 1.0)
    } else {
        0.94
    };
    (
        cfg.theme.trim().to_ascii_lowercase(),
        (op * 100.0).round() as u32,
        is_software_cairo_renderer(),
    )
}

/// Builds the unscaled base stylesheet for `cfg`, stripping transitions and blurred box-shadows
/// when running under GTK4's software Cairo renderer.
pub(crate) fn build_unscaled_base_css(cfg: &UiConfig) -> String {
    let mut base = build_css(cfg);
    if is_software_cairo_renderer() {
        base = strip_css_transitions(&base);
        base = flatten_blurred_box_shadows(&base);
    }
    base
}

#[cfg(test)]
pub(crate) fn build_cairo_base_css(cfg: &UiConfig) -> String {
    let base = build_css(cfg);
    flatten_blurred_box_shadows(&strip_css_transitions(&base))
}

/// Scales a cached unscaled base stylesheet by `scale` (`1.0` = identity, zero-copy).
pub(crate) fn scale_cached_base_css(base_css: &str, scale: f64) -> Cow<'_, str> {
    if !scale.is_finite() || (scale - 1.0).abs() < 0.005 {
        return Cow::Borrowed(base_css);
    }
    Cow::Owned(scale_css_px(base_css, scale))
}

/// Builds the full theme stylesheet scaled proportionally by `effective_scale` (1.0 = baseline 1080p),
/// omitting CSS hover transitions and blurred box-shadows when running under software Cairo.
#[cfg(test)]
pub(crate) fn build_css_scaled(cfg: &UiConfig, scale: f64) -> String {
    let base = build_unscaled_base_css(cfg);
    scale_cached_base_css(&base, scale).into_owned()
}

#[cfg(test)]
mod tests;
