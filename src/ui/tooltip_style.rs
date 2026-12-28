//! EU5 / CK3–style nested hover tooltips and HUD window chrome (drag grip,
//! corner resize grip, hoverable property chips).
//!
//! Self-contained CSS layer: [`eu5_tooltip_and_chrome_css`] returns one stylesheet fragment
//! for the active theme (`poe2` wrought bronze & burnished gold, `noctalia` translucent slate,
//! `obsidian` crisp cyan slate). Every value is a 1.0× baseline `px` (1080p reference); the
//! theme CSS scaler rescales them when the effective UI scale differs from 1.0.
//!
//! Only GTK4-supported CSS properties are used (no `gap`, `cursor`, `backdrop-filter`,
//! `display`, `position` or `--custom` properties); a unit test enforces an allowlist.

use crate::config::UiConfig;
use crate::ui::theme::{POE2_TITLE_FONT, Palette, T3_SANS_FONT, is_software_cairo_renderer};
use std::fmt::Write as _;

/// Theme family for this layer (mirrors `theme.rs` matching rules).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    T3,
    Poe2,
    Noctalia,
    Obsidian,
}

fn family(cfg: &UiConfig) -> Family {
    let t = cfg.theme.trim();
    if t.eq_ignore_ascii_case("t3")
        || t.eq_ignore_ascii_case("t3-code")
        || t.eq_ignore_ascii_case("mono")
        || t.eq_ignore_ascii_case("minimal")
    {
        Family::T3
    } else if t.eq_ignore_ascii_case("poe2")
        || t.eq_ignore_ascii_case("poe-gold")
        || t.eq_ignore_ascii_case("poe")
    {
        Family::Poe2
    } else if t.eq_ignore_ascii_case("obsidian") {
        Family::Obsidian
    } else {
        Family::Noctalia
    }
}

/// Category pill tints `(class suffix, text hex, rim rgb)`. Shared across themes so the
/// tooltip "glance language" (blue = modifier, red = waystone, green = pricing …) never changes.
const CATEGORIES: [(&str, &str, &str); 9] = [
    ("modifier", "#a9a9ff", "136, 136, 255"),
    ("stat", "#e2d6bb", "200, 191, 174"),
    ("defense", "#9fc0dc", "111, 152, 196"),
    ("offense", "#f0a35c", "224, 138, 60"),
    ("pricing", "#7fd68f", "63, 180, 86"),
    ("build", "#5fd0c8", "27, 162, 155"),
    ("mechanic", "#c9a6f0", "160, 112, 220"),
    ("control", "#b8c0cc", "140, 150, 166"),
    ("waystone", "#e88a80", "204, 85, 76"),
];

/// Inline Pango markup colors `(foreground_hex, underline_hex)` for highlighted EU5 keywords
/// inside tooltip body text (`<span foreground="…" underline="low" underline_color="…">`).
pub(crate) fn eu5_keyword_markup_colors(cfg: &UiConfig) -> (&'static str, &'static str) {
    match family(cfg) {
        Family::T3 => ("#88b4e6", "#4a6b94"),
        Family::Poe2 => ("#e6cc80", "#8c682b"),
        Family::Obsidian => ("#7dd3fc", "#2b7da3"),
        Family::Noctalia => ("#dfe4f5", "#8d95ad"),
    }
}

/// Inline Pango markup foreground color for `**bold**` key numbers and mechanics inside tooltips.
/// Contrasts softly against both calm body prose and underlined interactive `[[keyword]]` links.
#[cfg(test)]
pub(crate) fn eu5_bold_markup_color(cfg: &UiConfig) -> &'static str {
    match family(cfg) {
        Family::T3 => "#e3cfa0",
        Family::Poe2 => "#f5dfa4",
        Family::Obsidian => "#e0f4fe",
        Family::Noctalia => "#f0f3fb",
    }
}

/// Pre-converted 16-bit RGB Pango attribute colors (`0..=65535`) for direct `pango::AttrList`
/// construction in tooltips, avoiding hex parsing and GMarkup XML parsing on every hover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooltipPangoColors {
    pub kw_fg: (u16, u16, u16),
    pub kw_ul: (u16, u16, u16),
    pub bold_fg: (u16, u16, u16),
}

const fn rgb8_to_pango(r: u8, g: u8, b: u8) -> (u16, u16, u16) {
    ((r as u16) * 257, (g as u16) * 257, (b as u16) * 257)
}

pub(crate) fn eu5_tooltip_pango_colors(cfg: &UiConfig) -> TooltipPangoColors {
    match family(cfg) {
        Family::T3 => TooltipPangoColors {
            kw_fg: rgb8_to_pango(0x88, 0xb4, 0xe6),
            kw_ul: rgb8_to_pango(0x4a, 0x6b, 0x94),
            bold_fg: rgb8_to_pango(0xe3, 0xcf, 0xa0),
        },
        Family::Poe2 => TooltipPangoColors {
            kw_fg: rgb8_to_pango(0xe6, 0xcc, 0x80),
            kw_ul: rgb8_to_pango(0x8c, 0x68, 0x2b),
            bold_fg: rgb8_to_pango(0xf5, 0xdf, 0xa4),
        },
        Family::Obsidian => TooltipPangoColors {
            kw_fg: rgb8_to_pango(0x7d, 0xd3, 0xfc),
            kw_ul: rgb8_to_pango(0x2b, 0x7d, 0xa3),
            bold_fg: rgb8_to_pango(0xe0, 0xf4, 0xfe),
        },
        Family::Noctalia => TooltipPangoColors {
            kw_fg: rgb8_to_pango(0xdf, 0xe4, 0xf5),
            kw_ul: rgb8_to_pango(0x8d, 0x95, 0xad),
            bold_fg: rgb8_to_pango(0xf0, 0xf3, 0xfb),
        },
    }
}

/// Theme tokens that are not already carried by [`Palette`].
struct Tokens {
    /// Rim / glow base color as `r, g, b` (bronze, slate or cyan).
    rim_rgb: &'static str,
    /// Bright "gold" (locked / active) color and its `r, g, b`.
    lock: &'static str,
    lock_rgb: &'static str,
    /// Active / pressed fill + text for chips and grips.
    active_bg: &'static str,
    active_fg: &'static str,
    /// Tooltip card fills.
    card_bg: &'static str,
    card_top: &'static str,
    card_bot: &'static str,
    /// Lock progress gradient + finished fill.
    bar_from: &'static str,
    bar_to: &'static str,
    bar_done: &'static str,
    /// Per-depth top rim colors (depth 0..=3).
    depth_rims: [&'static str; 4],
    /// Title look.
    title_font: &'static str,
    title_caps: &'static str,
    title_size: &'static str,
    title_color: &'static str,
    title_shadow: &'static str,
    /// Small-caps family for section headers & labels.
    caps_font: &'static str,
    caps_variant: &'static str,
    /// Card corner radius (px).
    radius: u8,
    /// Chip / pill corner radius (px).
    pill_radius: u8,
}

fn tokens(fam: Family, pal: &Palette) -> Tokens {
    match fam {
        Family::T3 => Tokens {
            rim_rgb: "226, 228, 233",
            lock: "#c9ccd4",
            lock_rgb: "201, 204, 212",
            active_bg: "rgba(226, 228, 233, 0.14)",
            active_fg: "#e4e6eb",
            card_bg: "rgba(18, 19, 22, 0.97)",
            card_top: "rgba(26, 27, 32, 0.97)",
            card_bot: "rgba(16, 17, 20, 0.98)",
            bar_from: "#6e7380",
            bar_to: "#d4d6dc",
            bar_done: "#c9ccd4",
            depth_rims: [
                "rgba(226, 228, 233, 0.18)",
                "rgba(226, 228, 233, 0.28)",
                "rgba(226, 228, 233, 0.38)",
                "rgba(226, 228, 233, 0.50)",
            ],
            title_font: T3_SANS_FONT,
            title_caps: "normal",
            title_size: "12.5px",
            title_color: "#e2e4e9",
            title_shadow: "none",
            caps_font: T3_SANS_FONT,
            caps_variant: "normal",
            radius: 8,
            pill_radius: 5,
        },
        Family::Poe2 => Tokens {
            rim_rgb: "110, 91, 52",
            lock: "#c8a86b",
            lock_rgb: "200, 168, 107",
            active_bg: "#5e4419",
            active_fg: "#f3e2b8",
            card_bg: "rgba(10, 9, 8, 0.97)",
            card_top: "rgba(34, 28, 18, 0.96)",
            card_bot: "rgba(8, 7, 6, 0.98)",
            bar_from: "#8c682b",
            bar_to: "#f5d77f",
            bar_done: "#f5d77f",
            depth_rims: ["#8c682b", "#a07a38", "#b8904a", "#c8a86b"],
            title_font: POE2_TITLE_FONT,
            title_caps: "small-caps",
            title_size: "13px",
            title_color: "#f3e2b8",
            title_shadow: "0 1px 2px rgba(0, 0, 0, 0.95)",
            caps_font: POE2_TITLE_FONT,
            caps_variant: "small-caps",
            radius: 2,
            pill_radius: 1,
        },
        Family::Obsidian => Tokens {
            rim_rgb: "148, 163, 184",
            lock: "#38bdf8",
            lock_rgb: "56, 189, 248",
            active_bg: "rgba(56, 189, 248, 0.22)",
            active_fg: "#e0f4fe",
            card_bg: "rgba(11, 13, 19, 0.95)",
            card_top: "rgba(26, 31, 44, 0.94)",
            card_bot: "rgba(9, 10, 14, 0.96)",
            bar_from: "#0e7490",
            bar_to: "#7dd3fc",
            bar_done: "#38bdf8",
            depth_rims: [
                "rgba(56, 189, 248, 0.55)",
                "rgba(56, 189, 248, 0.68)",
                "rgba(56, 189, 248, 0.80)",
                "rgba(125, 211, 252, 0.92)",
            ],
            title_font: pal.title_font,
            title_caps: "normal",
            title_size: "12.5px",
            title_color: pal.text,
            title_shadow: "0 1px 1px rgba(0, 0, 0, 0.55)",
            caps_font: pal.title_font,
            caps_variant: "all-small-caps",
            radius: pal.radius.min(6),
            pill_radius: 4,
        },
        Family::Noctalia => Tokens {
            rim_rgb: "191, 198, 224",
            lock: "#d6dcf0",
            lock_rgb: "214, 220, 240",
            active_bg: "rgba(191, 198, 224, 0.20)",
            active_fg: "#f4f6fc",
            card_bg: "rgba(16, 17, 25, 0.94)",
            card_top: "rgba(32, 34, 48, 0.93)",
            card_bot: "rgba(13, 14, 20, 0.95)",
            bar_from: "#6b7391",
            bar_to: "#e8ecf7",
            bar_done: "#d6dcf0",
            depth_rims: [
                "rgba(191, 198, 224, 0.42)",
                "rgba(191, 198, 224, 0.56)",
                "rgba(191, 198, 224, 0.70)",
                "rgba(214, 220, 240, 0.86)",
            ],
            title_font: pal.title_font,
            title_caps: "normal",
            title_size: "12.5px",
            title_color: pal.text,
            title_shadow: "0 1px 1px rgba(0, 0, 0, 0.50)",
            caps_font: pal.title_font,
            caps_variant: "all-small-caps",
            radius: pal.radius.min(8),
            pill_radius: 6,
        },
    }
}

/// Complete CSS for the window drag/resize/scale chrome, hoverable property chips,
/// and EU5-style nested hover tooltip cards across `poe2`, `noctalia`, and `obsidian`.
/// All pixel dimensions will be scaled automatically by our theme CSS scaler when scale != 1.0,
/// so write crisp 1.0x baseline `px` values (1080p reference).
pub(crate) fn eu5_tooltip_and_chrome_css(cfg: &UiConfig, pal: &Palette) -> String {
    eu5_tooltip_and_chrome_css_for_renderer(cfg, pal, is_software_cairo_renderer())
}

fn eu5_tooltip_and_chrome_css_for_renderer(
    cfg: &UiConfig,
    pal: &Palette,
    software_cairo: bool,
) -> String {
    let fam = family(cfg);
    let t = tokens(fam, pal);
    let (kw_fg, kw_ul) = eu5_keyword_markup_colors(cfg);
    let mut css = String::with_capacity(14_336);

    write_chrome_css(&mut css, pal, &t, software_cairo);
    write_card_css(&mut css, fam, pal, &t, software_cairo);
    write_content_css(&mut css, fam, pal, &t, kw_fg, kw_ul, software_cairo);
    for (cat, fg, rgb) in CATEGORIES {
        let _ = write!(
            css,
            ".eu5-tip-cat.cat-{cat} {{\n    color: {fg};\n    background-color: rgba({rgb}, 0.14);\n    border-color: rgba({rgb}, 0.50);\n}}\n"
        );
    }
    css
}

/// Drag grip, footer row, resize grip, property chips, hover affordance.
fn write_chrome_css(css: &mut String, pal: &Palette, t: &Tokens, software_cairo: bool) {
    let Tokens {
        rim_rgb,
        lock,
        lock_rgb,
        active_bg,
        active_fg,
        pill_radius,
        ..
    } = *t;
    let (text, accent, accent_bg, hair_soft) = (pal.text, pal.accent, pal.accent_bg, pal.hair_soft);
    let dragging_shadow = if software_cairo {
        format!("inset 0 0 0 1px rgba({lock_rgb}, 0.45)")
    } else {
        format!("0 0 6px rgba({lock_rgb}, 0.45), inset 0 0 0 1px rgba({lock_rgb}, 0.22)")
    };
    let resizing_shadow = if software_cairo {
        format!("inset 0 0 0 1px rgba({lock_rgb}, 0.45)")
    } else {
        format!("0 0 6px rgba({lock_rgb}, 0.45)")
    };
    let _ = write!(
        css,
        r#"
/* ── HUD window chrome: free-drag grip · corner resize grip ── */
.drag-grip {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid transparent;
    border-radius: {pill_radius}px;
    min-width: 14px;
    min-height: 18px;
    padding: 0 2px;
    margin: 0 2px 0 0;
    opacity: 0.68;
}}
.drag-grip:hover {{
    opacity: 1.0;
    border-color: {hair_soft};
    background-color: {accent_bg};
}}
.drag-grip.dragging {{
    opacity: 1.0;
    border-color: {lock};
    background-color: rgba({lock_rgb}, 0.16);
    box-shadow: {dragging_shadow};
}}
.corner-resize-handle {{
    min-width: 14px;
    min-height: 14px;
    background-color: transparent;
}}
.corner-resize-handle.corner-br {{
    min-width: 24px;
    min-height: 22px;
}}
.hud-footer-row {{
    margin-top: 3px;
    padding: 0;
}}
.hud-footer-row .footer {{
    margin-top: 0;
}}
.resize-grip {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    border-radius: {pill_radius}px;
    min-width: 14px;
    min-height: 14px;
    padding: 0;
    margin: 0 -6px -3px 0;
    opacity: 0.50;
}}
.resize-grip:hover {{
    opacity: 1.0;
    background-color: {accent_bg};
}}
.resize-grip.resizing {{
    opacity: 1.0;
    background-color: rgba({lock_rgb}, 0.18);
    box-shadow: {resizing_shadow};
}}

/* ── Hoverable property chips (Q0 · 1P/2S open · iLv 39) ── */
.prop-chip {{
    padding: 0 1px;
    border-bottom: 1px dotted rgba({rim_rgb}, 0.28);
    border-radius: 0;
}}
.prop-chip:hover {{
    color: {text};
    border-bottom-color: {accent};
    background-color: {accent_bg};
}}
.prop-chip.eu5-kw-active {{
    color: {active_fg};
    border-bottom-color: {lock};
}}

/* ── Gentle affordance for inspectable rows / KPIs (controls excluded in tooltip.rs) ── */
/* Zero CSS transitions and zero hover box-shadow so fast pointer sweeps stay 165 FPS crisp. */
.eu5-hoverable {{
}}
.eu5-hoverable:hover {{
    background-color: rgba({lock_rgb}, 0.08);
}}
.eu5-hoverable.eu5-kw-active {{
    background-color: rgba({lock_rgb}, 0.12);
    box-shadow: inset 0 0 0 1px rgba({lock_rgb}, 0.45);
}}
.drag-grip:active, .resize-grip:active {{
    background-color: {active_bg};
}}
"#
    );
}

/// Tooltip window/popover shell, card, depth cascade, locked state, lock progress bar.
fn write_card_css(css: &mut String, fam: Family, pal: &Palette, t: &Tokens, software_cairo: bool) {
    let Tokens {
        rim_rgb,
        lock,
        lock_rgb,
        card_bg,
        card_top,
        card_bot,
        bar_from,
        bar_to,
        bar_done,
        depth_rims,
        radius,
        ..
    } = *t;
    let hair = pal.hair;
    // poe2: double wrought-bronze rim (black core + inner bronze ring); slate themes: one
    // soft inner highlight so the translucent card still reads as a raised sheet.
    let (rim, rim_alpha, gpu_outer_shadow) = match fam {
        Family::Poe2 => (
            "inset 0 0 0 1px rgba(0, 0, 0, 0.92), inset 0 0 0 2px rgba(110, 91, 52, 0.38)",
            [0.38, 0.46, 0.54, 0.62],
            "0 6px 18px rgba(0, 0, 0, 0.70), 0 1px 3px rgba(0, 0, 0, 0.85)",
        ),
        _ => (
            "inset 0 1px 0 rgba(255, 255, 255, 0.06)",
            [0.10, 0.16, 0.22, 0.28],
            "0 8px 22px rgba(0, 0, 0, 0.55), 0 1px 3px rgba(0, 0, 0, 0.60)",
        ),
    };
    let outer_shadow = if software_cairo {
        "0 2px 0 rgba(0, 0, 0, 0.65)"
    } else {
        gpu_outer_shadow
    };
    let bar_progress_shadow = if software_cairo {
        "none".to_string()
    } else {
        format!("0 0 4px rgba({lock_rgb}, 0.45)")
    };
    let bar_done_shadow = if software_cairo {
        "none".to_string()
    } else {
        format!("0 0 6px rgba({lock_rgb}, 0.75)")
    };
    let _ = write!(
        css,
        r#"
/* ── EU5 nested hover tooltips ── */
window.eu5-tip-win {{
    background-color: transparent;
}}
popover.eu5-tip-popover {{
    background: none;
    box-shadow: none;
    padding: 0;
}}
popover.eu5-tip-popover > contents {{
    background: transparent;
    border: none;
    box-shadow: none;
    padding: 0;
}}
popover.eu5-tip-popover > arrow {{
    background: none;
    border: none;
    box-shadow: none;
}}
.eu5-tip-card {{
    background-color: {card_bg};
    background-image: linear-gradient(to bottom, {card_top}, {card_bot} 38%, {card_bg});
    border: 1px solid {hair};
    border-top: 1px solid {d0};
    border-radius: {radius}px;
    box-shadow: {rim}, {outer_shadow};
    padding: 0;
    margin: 4px 4px 10px 4px;
    min-width: 240px;
}}
.eu5-tip-body {{
    padding: 8px 11px 8px 11px;
}}
progressbar.eu5-lock-bar {{
    padding: 0;
    margin: 0;
    min-height: 3px;
}}
progressbar.eu5-lock-bar trough {{
    min-height: 3px;
    min-width: 0;
    padding: 0;
    margin: 0;
    background-color: rgba(0, 0, 0, 0.55);
    background-image: linear-gradient(to bottom, rgba({rim_rgb}, 0.10), rgba({rim_rgb}, 0.0));
    border: none;
    border-radius: {radius}px {radius}px 0 0;
    box-shadow: none;
}}
progressbar.eu5-lock-bar trough > progress {{
    min-height: 3px;
    min-width: 0;
    padding: 0;
    margin: 0;
    background-color: {bar_from};
    background-image: linear-gradient(to right, {bar_from}, {bar_to});
    border: none;
    border-radius: {radius}px 0 0 0;
    box-shadow: {bar_progress_shadow};
}}
progressbar.eu5-lock-bar.eu5-locked trough > progress {{
    background-color: {bar_done};
    background-image: none;
    border-radius: {radius}px {radius}px 0 0;
    box-shadow: {bar_done_shadow};
}}
"#,
        d0 = depth_rims[0],
    );
    // Depth cascade: each nested level gets a brighter top rim and a slightly richer glow.
    for (depth, (rim_top, a)) in depth_rims.iter().zip(rim_alpha).enumerate() {
        if software_cairo {
            let _ = write!(
                css,
                ".eu5-tip-card.eu5-depth-{depth} {{\n    border-top-color: {rim_top};\n    box-shadow: {rim_base}, inset 0 1px 0 rgba({lock_rgb}, {a:.2}), {outer_shadow};\n}}\n",
                rim_base = rim,
            );
        } else {
            let glow = 0.06 * depth as f64;
            let _ = write!(
                css,
                ".eu5-tip-card.eu5-depth-{depth} {{\n    border-top-color: {rim_top};\n    box-shadow: {rim_base}, inset 0 1px 0 rgba({lock_rgb}, {a:.2}), 0 0 {spread}px rgba({lock_rgb}, {glow:.2}), {outer_shadow};\n}}\n",
                rim_base = rim,
                spread = 2 + depth * 2,
            );
        }
    }
    // Locked state comes after the depth rules so it wins the (equal-specificity) cascade.
    let locked_shadow = if software_cairo {
        format!(
            "inset 0 0 0 1px rgba(0, 0, 0, 0.90), inset 0 0 0 2px rgba({lock_rgb}, 0.50), {outer_shadow}"
        )
    } else {
        format!(
            "inset 0 0 0 1px rgba(0, 0, 0, 0.90), inset 0 0 0 2px rgba({lock_rgb}, 0.42), inset 0 0 10px rgba({lock_rgb}, 0.10), 0 0 8px rgba({lock_rgb}, 0.28), {outer_shadow}"
        )
    };
    let _ = write!(
        css,
        r#".eu5-tip-card.eu5-locked {{
    border-color: {lock};
    border-top-color: {lock};
    box-shadow: {locked_shadow};
}}
"#
    );
}

/// Breadcrumb, header, title, badges, divider, body sections, phrase blocks, note, footer.
fn write_content_css(
    css: &mut String,
    fam: Family,
    pal: &Palette,
    t: &Tokens,
    kw_fg: &str,
    kw_ul: &str,
    software_cairo: bool,
) {
    let Tokens {
        rim_rgb,
        lock,
        lock_rgb,
        active_bg,
        active_fg,
        title_font,
        title_caps,
        title_size,
        title_color,
        title_shadow,
        caps_font,
        caps_variant,
        radius,
        pill_radius,
        ..
    } = *t;
    let (text, soft, muted, accent, accent_dim, hair_soft) = (
        pal.text,
        pal.soft,
        pal.muted,
        pal.accent,
        pal.accent_dim,
        pal.hair_soft,
    );
    let (note_border, note_bg_from, note_bg_to) = match fam {
        Family::T3 => (
            "#88b4e6",
            "rgba(136, 180, 230, 0.085)",
            "rgba(136, 180, 230, 0.025)",
        ),
        _ => (lock, "rgba(0, 0, 0, 0.0)", "rgba(0, 0, 0, 0.0)"),
    };
    let note_bg_css = match fam {
        Family::T3 => format!(
            "background-color: rgba(136, 180, 230, 0.06);\n    background-image: linear-gradient(to right, {note_bg_from}, {note_bg_to});"
        ),
        _ => format!(
            "background-color: rgba({lock_rgb}, 0.07);\n    background-image: linear-gradient(to right, rgba({lock_rgb}, 0.10), rgba({lock_rgb}, 0.02));"
        ),
    };
    let lock_pill_shadow = if software_cairo {
        "none".to_string()
    } else {
        format!("0 0 4px rgba({lock_rgb}, 0.40)")
    };
    let kw_active_shadow = if software_cairo {
        format!("inset 0 0 0 1px rgba({lock_rgb}, 0.45)")
    } else {
        format!("inset 0 0 0 1px rgba({lock_rgb}, 0.30), 0 0 6px rgba({lock_rgb}, 0.50)")
    };
    let _ = write!(
        css,
        r#".eu5-breadcrumb {{
    font-size: 9px;
    font-weight: 600;
    color: {accent_dim};
    opacity: 0.9;
    margin-bottom: 3px;
}}
.eu5-tip-hdr-row {{
    margin-bottom: 2px;
}}
.eu5-tip-emblem {{
    margin: 1px 0 0 0;
}}
.eu5-tip-hdr {{
    margin-bottom: 1px;
    min-height: 18px;
}}
.eu5-tip-cat {{
    font-family: {caps_font};
    font-variant-caps: {caps_variant};
    font-size: 8.5px;
    font-weight: 700;
    letter-spacing: 0.8px;
    color: {soft};
    background-color: rgba({rim_rgb}, 0.12);
    border: 1px solid rgba({rim_rgb}, 0.40);
    border-radius: {pill_radius}px;
    padding: 0 5px;
    margin-right: 6px;
}}
.eu5-tip-title {{
    font-family: {title_font};
    font-variant-caps: {title_caps};
    font-size: {title_size};
    font-weight: 700;
    color: {title_color};
    text-shadow: {title_shadow};
}}
.eu5-tip-badge {{
    font-size: 9px;
    font-weight: 700;
    font-feature-settings: "tnum";
    letter-spacing: 0.25px;
    color: {accent_dim};
    background-color: rgba({rim_rgb}, 0.05);
    border: 1px solid {hair_soft};
    border-radius: {pill_radius}px;
    padding: 0 5px;
    margin-left: 0;
}}
.eu5-tip-lock-pill {{
    font-size: 8.5px;
    font-weight: 700;
    letter-spacing: 0.4px;
    color: {muted};
    border: 1px solid transparent;
    border-radius: {pill_radius}px;
    padding: 0 3px;
    margin-left: 4px;
    opacity: 0.75;
}}
.eu5-tip-lock-pill.locking {{
    color: {accent_dim};
    border-color: {hair_soft};
    opacity: 0.9;
}}
.eu5-tip-lock-pill.locked {{
    color: {active_fg};
    background-color: {active_bg};
    border-color: {lock};
    box-shadow: {lock_pill_shadow};
    opacity: 1.0;
}}
.eu5-tip-divider {{
    min-height: 1px;
    margin: 5px 0 6px 0;
    border: none;
    background-color: transparent;
    background-image: linear-gradient(to right, rgba({rim_rgb}, 0.0), rgba({rim_rgb}, 0.75) 22%, rgba({lock_rgb}, 0.85) 50%, rgba({rim_rgb}, 0.75) 78%, rgba({rim_rgb}, 0.0));
}}
.eu5-tip-summary {{
    font-size: 11.5px;
    color: {text};
    margin: 2px 0 4px 0;
}}
.eu5-tip-section {{
    margin-top: 9px;
}}
.eu5-tip-sec-hdr {{
    font-family: {caps_font};
    font-variant-caps: {caps_variant};
    font-size: 9px;
    font-weight: 700;
    color: {accent_dim};
    margin-bottom: 3px;
}}
.eu5-tip-sec-body {{
    font-size: 10.5px;
    color: {soft};
    border-left: 2px solid rgba({lock_rgb}, 0.32);
    padding: 0 0 0 7px;
}}
.eu5-tip-rows {{
    margin: 0;
    padding: 0;
}}
.eu5-tip-row {{
    background-color: rgba({rim_rgb}, 0.032);
    border-left: 2px solid rgba({lock_rgb}, 0.30);
    border-radius: 0 {pill_radius}px {pill_radius}px 0;
    padding: 5px 8px 5px 8px;
}}
.eu5-tip-row.row-pos {{
    border-left-color: #7ac78b;
    background-color: rgba(122, 199, 139, 0.06);
}}
.eu5-tip-row.row-warn {{
    border-left-color: #dca758;
    background-color: rgba(220, 167, 88, 0.07);
}}
.eu5-tip-row.row-neg {{
    border-left-color: #d97575;
    background-color: rgba(217, 117, 117, 0.075);
}}
.eu5-tip-row.row-def {{
    border-left-color: #88ace0;
    background-color: rgba(136, 172, 224, 0.06);
}}
.eu5-tip-row.row-off {{
    border-left-color: #df9560;
    background-color: rgba(223, 149, 96, 0.06);
}}
.eu5-tip-row.row-craft {{
    border-left-color: #dcc27a;
    background-color: rgba(220, 194, 122, 0.06);
}}
.eu5-tip-row.row-price {{
    border-left-color: #7cb4dc;
    background-color: rgba(124, 180, 220, 0.06);
}}
.eu5-tip-row.row-neutral {{
    border-left-color: rgba({rim_rgb}, 0.24);
    background-color: rgba({rim_rgb}, 0.03);
}}
.eu5-tip-row-ico {{
    margin-top: 2px;
}}
.eu5-tip-row-lbl {{
    font-size: 10.5px;
    color: {soft};
}}
.eu5-tip-note-wrap {{
    {note_bg_css}
    border-left: 2px solid {note_border};
    border-radius: 0 {radius}px {radius}px 0;
    padding: 6px 9px 6px 8px;
    margin-top: 9px;
}}
.eu5-tip-note-wrap.row-pos {{
    border-left-color: #7ac78b;
    background-image: none;
    background-color: rgba(122, 199, 139, 0.075);
}}
.eu5-tip-note-wrap.row-warn {{
    border-left-color: #dca758;
    background-image: none;
    background-color: rgba(220, 167, 88, 0.085);
}}
.eu5-tip-note-wrap.row-neg {{
    border-left-color: #d97575;
    background-image: none;
    background-color: rgba(217, 117, 117, 0.09);
}}
.eu5-tip-note-wrap.row-craft {{
    border-left-color: #dcc27a;
    background-image: none;
    background-color: rgba(220, 194, 122, 0.075);
}}
.eu5-tip-note-wrap.row-price {{
    border-left-color: #7cb4dc;
    background-image: none;
    background-color: rgba(124, 180, 220, 0.075);
}}
.eu5-tip-note-wrap.row-def {{
    border-left-color: #88ace0;
    background-image: none;
    background-color: rgba(136, 172, 224, 0.075);
}}
.eu5-tip-note-wrap.row-off {{
    border-left-color: #df9560;
    background-image: none;
    background-color: rgba(223, 149, 96, 0.075);
}}
.eu5-tip-note-ico {{
    margin-top: 1px;
}}
.eu5-tip-note-lbl {{
    font-size: 10.5px;
    color: {text};
}}
.eu5-tip-note {{
    font-size: 10.5px;
    color: {text};
    {note_bg_css}
    border-left: 2px solid {note_border};
    border-radius: 0 {radius}px {radius}px 0;
    padding: 5px 8px 5px 8px;
    margin-top: 8px;
}}
.eu5-kw-wrap {{
    margin-top: 8px;
    padding-top: 6px;
    border-top: 1px solid {hair_soft};
}}
.eu5-kw-lbl {{
    font-family: {caps_font};
    font-variant-caps: {caps_variant};
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 1.1px;
    color: {muted};
    margin-bottom: 3px;
}}
.eu5-kw-flow flowboxchild {{
    padding: 0;
    margin: 0;
    background: none;
}}
.eu5-kw-flow flowboxchild:hover, .eu5-kw-flow flowboxchild:selected {{
    background: none;
}}
.eu5-kw-chip {{
    background: none;
    background-color: rgba({lock_rgb}, 0.06);
    background-image: none;
    box-shadow: none;
    border: 1px solid rgba({lock_rgb}, 0.38);
    border-radius: {pill_radius}px;
    color: {kw_fg};
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.2px;
    min-height: 16px;
    min-width: 0;
    padding: 0 6px;
    margin: 2px 4px 2px 0;
}}
.eu5-kw-chip:hover {{
    color: {active_fg};
    background-color: rgba({lock_rgb}, 0.14);
    border-color: {accent};
}}
.eu5-kw-chip.eu5-kw-active {{
    color: {active_fg};
    background-color: {active_bg};
    border-color: {lock};
    box-shadow: {kw_active_shadow};
}}
.eu5-kw-inline {{
    color: {kw_fg};
    border-bottom: 1px solid {kw_ul};
}}
.eu5-tip-footer-row {{
    margin-top: 8px;
    padding-top: 5px;
    border-top: 1px solid rgba({rim_rgb}, 0.14);
}}
.eu5-tip-footer {{
    font-size: 9px;
    font-style: italic;
    color: {muted};
    opacity: 0.85;
}}
.eu5-wiki-btn {{
    background: none;
    background-color: rgba({lock_rgb}, 0.08);
    background-image: none;
    box-shadow: none;
    border: 1px solid rgba({lock_rgb}, 0.42);
    border-radius: {pill_radius}px;
    color: {kw_fg};
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.25px;
    min-height: 18px;
    min-width: 0;
    padding: 1px 7px;
    margin-left: 6px;
}}
.eu5-wiki-btn:hover {{
    color: {active_fg};
    background-color: rgba({lock_rgb}, 0.18);
    border-color: {lock};
}}
.eu5-wiki-btn:active {{
    background-color: {active_bg};
    border-color: {accent};
}}
"#
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::palette;

    const THEMES: [&str; 4] = ["t3", "poe2", "noctalia", "obsidian"];

    /// Every property GTK4's CSS engine accepts that this module is allowed to use.
    const GTK4_ALLOWED: &[&str] = &[
        "color",
        "opacity",
        "background",
        "background-color",
        "background-image",
        "background-size",
        "background-position",
        "background-repeat",
        "border",
        "border-top",
        "border-bottom",
        "border-left",
        "border-right",
        "border-color",
        "border-top-color",
        "border-bottom-color",
        "border-left-color",
        "border-right-color",
        "border-radius",
        "box-shadow",
        "outline",
        "padding",
        "padding-top",
        "padding-bottom",
        "padding-left",
        "padding-right",
        "margin",
        "margin-top",
        "margin-bottom",
        "margin-left",
        "margin-right",
        "min-width",
        "min-height",
        "font-family",
        "font-size",
        "font-weight",
        "font-style",
        "font-variant-caps",
        "font-feature-settings",
        "letter-spacing",
        "text-shadow",
        "transition",
    ];

    fn cfg(theme: &str) -> UiConfig {
        UiConfig {
            theme: theme.to_string(),
            ..UiConfig::default()
        }
    }

    fn css_for(theme: &str) -> String {
        let c = cfg(theme);
        eu5_tooltip_and_chrome_css(&c, &palette(&c))
    }

    fn strip_comments(css: &str) -> String {
        let mut out = String::with_capacity(css.len());
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            out.push_str(&rest[..start]);
            let end = rest[start..].find("*/").expect("unterminated comment") + start + 2;
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    }

    /// `(selector, declarations)` pairs; panics on nested / unbalanced braces.
    fn rules(css: &str) -> Vec<(String, String)> {
        let css = strip_comments(css);
        let mut out = Vec::new();
        let mut rest = css.as_str();
        while let Some(open) = rest.find('{') {
            let close = rest[open..].find('}').expect("unclosed block") + open;
            let body = &rest[open + 1..close];
            assert!(!body.contains('{'), "nested block in {:?}", &rest[..open]);
            out.push((rest[..open].trim().to_string(), body.to_string()));
            rest = &rest[close + 1..];
        }
        assert!(rest.trim().is_empty(), "trailing garbage: {rest:?}");
        out
    }

    #[test]
    fn braces_balance_and_only_gtk4_properties_are_used() {
        for theme in THEMES {
            let css = css_for(theme);
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for needle in [
                "gap:",
                "cursor",
                "backdrop-filter",
                "var(",
                "--",
                "display:",
                "position:",
                "z-index",
                "line-height",
                "NaN",
                "inf",
            ] {
                assert!(!css.contains(needle), "{theme}: unsupported {needle:?}");
            }
            for (sel, body) in rules(&css) {
                assert!(!sel.is_empty(), "{theme}: empty selector");
                for decl in body.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    let (prop, value) = decl
                        .split_once(':')
                        .unwrap_or_else(|| panic!("{theme} {sel}: bad decl {decl:?}"));
                    let prop = prop.trim();
                    assert!(
                        GTK4_ALLOWED.contains(&prop),
                        "{theme} {sel}: unsupported property {prop:?}"
                    );
                    assert!(!value.trim().is_empty(), "{theme} {sel}: empty {prop}");
                }
            }
        }
    }

    #[test]
    fn every_chrome_card_depth_and_category_selector_is_present() {
        for theme in THEMES {
            let css = css_for(theme);
            for sel in [
                ".drag-grip {",
                ".drag-grip:hover {",
                ".drag-grip.dragging {",
                ".hud-footer-row {",
                ".resize-grip {",
                ".resize-grip:hover {",
                ".resize-grip.resizing {",
                ".prop-chip {",
                ".prop-chip:hover {",
                ".eu5-hoverable {",
                ".eu5-hoverable:hover {",
                ".eu5-hoverable.eu5-kw-active {",
                "window.eu5-tip-win {",
                "popover.eu5-tip-popover > contents {",
                ".eu5-tip-card {",
                ".eu5-tip-body {",
                ".eu5-tip-card.eu5-locked {",
                "progressbar.eu5-lock-bar trough {",
                "progressbar.eu5-lock-bar trough > progress {",
                "progressbar.eu5-lock-bar.eu5-locked trough > progress {",
                ".eu5-breadcrumb {",
                ".eu5-tip-hdr-row {",
                ".eu5-tip-emblem {",
                ".eu5-tip-hdr {",
                ".eu5-tip-cat {",
                ".eu5-tip-title {",
                ".eu5-tip-badge {",
                ".eu5-tip-lock-pill {",
                ".eu5-tip-lock-pill.locked {",
                ".eu5-tip-lock-pill.locking {",
                ".eu5-tip-divider {",
                ".eu5-tip-summary {",
                ".eu5-tip-section {",
                ".eu5-tip-sec-hdr {",
                ".eu5-tip-sec-body {",
                ".eu5-tip-rows {",
                ".eu5-tip-row {",
                ".eu5-tip-row.row-pos {",
                ".eu5-tip-row.row-warn {",
                ".eu5-tip-row.row-neg {",
                ".eu5-tip-row.row-def {",
                ".eu5-tip-row.row-off {",
                ".eu5-tip-row.row-craft {",
                ".eu5-tip-row.row-price {",
                ".eu5-tip-row.row-neutral {",
                ".eu5-tip-row-ico {",
                ".eu5-tip-row-lbl {",
                ".eu5-tip-note-wrap {",
                ".eu5-tip-note-ico {",
                ".eu5-tip-note-lbl {",
                ".eu5-tip-note {",
                ".eu5-kw-wrap {",
                ".eu5-kw-lbl {",
                ".eu5-kw-flow flowboxchild {",
                ".eu5-kw-chip {",
                ".eu5-kw-chip:hover {",
                ".eu5-kw-chip.eu5-kw-active {",
                ".eu5-tip-footer-row {",
                ".eu5-tip-footer {",
                ".eu5-wiki-btn {",
                ".eu5-wiki-btn:hover {",
            ] {
                assert!(css.contains(sel), "{theme} missing {sel}");
            }
            assert!(
                !css.contains(":not("),
                "{theme}: redundant chained :not(...) selectors should be simplified"
            );
            assert!(
                css.contains("margin: 4px 4px 10px 4px;"),
                "{theme} tightened tooltip card margin"
            );
            for d in 0..4 {
                let sel = format!(".eu5-tip-card.eu5-depth-{d} {{");
                assert!(css.contains(&sel), "{theme} missing {sel}");
            }
            for (cat, _, _) in CATEGORIES {
                let sel = format!(".eu5-tip-cat.cat-{cat} {{");
                assert!(css.contains(&sel), "{theme} missing {sel}");
            }
            // Locked must follow every depth rule to win the equal-specificity cascade.
            let locked = css.find(".eu5-tip-card.eu5-locked {").expect("locked");
            let deepest = css.find(".eu5-tip-card.eu5-depth-3 {").expect("depth-3");
            assert!(locked > deepest, "{theme}: locked rule must come last");
            // Spec'd baseline metrics (pre-scaler).
            assert!(
                css.contains("padding: 8px 11px 8px 11px;"),
                "{theme} body pad"
            );
            assert!(
                !css.contains(".scale-badge"),
                "{theme} obsolete zoom button"
            );
            assert!(css.contains("font-size: 11.5px;"), "{theme} summary");
            assert!(css.contains("min-height: 3px;"), "{theme} lock bar");
        }
    }

    #[test]
    fn poe2_styling_is_distinct_from_slate_themes() {
        let poe2 = css_for("poe2");
        for needle in [
            "Fontin",
            "#c8a86b",
            "linear-gradient(to right, #8c682b, #f5d77f)",
            "background-color: #f5d77f;",
            "font-size: 13px;",
            "rgba(110, 91, 52, 0.38)",
        ] {
            assert!(poe2.contains(needle), "poe2 missing {needle}");
        }
        let noct = css_for("noctalia");
        let obs = css_for("obsidian");
        for (theme, css) in [("noctalia", &noct), ("obsidian", &obs)] {
            for needle in ["Fontin", "#8c682b", "#f5d77f", "#c8a86b"] {
                assert!(!css.contains(needle), "{theme} leaked {needle}");
            }
            assert!(css.contains("font-size: 12.5px;"), "{theme} title size");
        }
        assert!(obs.contains("#38bdf8"));
        assert_ne!(poe2, noct);
        assert_ne!(poe2, obs);
        assert_ne!(noct, obs);
        // Aliases and case/whitespace follow theme.rs.
        assert_eq!(css_for(" PoE-Gold "), poe2);
        assert_eq!(css_for("OBSIDIAN"), obs);
        assert_eq!(css_for("something-else"), noct);
    }

    #[test]
    fn keyword_markup_colors_are_valid_hex_and_themed() {
        let is_hex = |s: &str| {
            s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
        };
        let mut seen = Vec::new();
        for theme in THEMES {
            let (fg, ul) = eu5_keyword_markup_colors(&cfg(theme));
            assert!(is_hex(fg), "{theme} fg {fg}");
            assert!(is_hex(ul), "{theme} ul {ul}");
            assert_ne!(fg, ul, "{theme}: underline should differ from text");
            assert!(
                css_for(theme).contains(fg),
                "{theme}: chips use keyword color"
            );
            seen.push(fg);
        }
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(
            seen.len(),
            THEMES.len(),
            "keyword colors must differ per theme"
        );
        assert_eq!(
            eu5_keyword_markup_colors(&cfg("poe2")),
            ("#e6cc80", "#8c682b")
        );
        for theme in THEMES {
            let bold_fg = eu5_bold_markup_color(&cfg(theme));
            assert!(is_hex(bold_fg), "{theme} bold_fg {bold_fg}");
            let (kw_fg, _) = eu5_keyword_markup_colors(&cfg(theme));
            assert_ne!(
                bold_fg, kw_fg,
                "{theme}: bold highlight should contrast with interactive keyword color"
            );
        }
    }

    #[test]
    fn software_cairo_flattens_all_blurred_box_shadows_while_keeping_valid_css() {
        fn has_blurred_shadow(val: &str) -> bool {
            let trimmed = val.trim();
            if trimmed == "none" {
                return false;
            }
            // Split comma-separated shadow layers outside rgba(...) parens.
            let mut depth = 0usize;
            let mut start = 0usize;
            let mut layers = Vec::new();
            for (i, ch) in trimmed.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        layers.push(trimmed[start..i].trim());
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            layers.push(trimmed[start..].trim());
            for layer in layers {
                let lengths: Vec<&str> = layer
                    .split_whitespace()
                    .filter(|tok| {
                        *tok == "0"
                            || (tok.ends_with("px")
                                && tok[..tok.len() - 2]
                                    .trim_start_matches('-')
                                    .chars()
                                    .all(|c| c.is_ascii_digit() || c == '.'))
                    })
                    .collect();
                // CSS box-shadow length order: offset-x, offset-y, [blur-radius], [spread-radius]
                if let Some(blur_tok) = lengths.get(2) {
                    let num: f64 = blur_tok.trim_end_matches("px").parse().unwrap_or(0.0);
                    if num > 0.0 {
                        return true;
                    }
                }
            }
            false
        }

        for theme in THEMES {
            let c = cfg(theme);
            let pal = palette(&c);
            let cairo_css = eu5_tooltip_and_chrome_css_for_renderer(&c, &pal, true);
            let gpu_css = eu5_tooltip_and_chrome_css_for_renderer(&c, &pal, false);
            assert_eq!(
                cairo_css.matches('{').count(),
                cairo_css.matches('}').count(),
                "{theme} cairo: unbalanced braces"
            );
            let mut gpu_blurred = 0usize;
            for (sel, body) in rules(&cairo_css) {
                for decl in body.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    let (prop, val) = decl.split_once(':').expect("decl");
                    let prop = prop.trim();
                    assert!(
                        GTK4_ALLOWED.contains(&prop),
                        "{theme} cairo {sel}: unsupported property {prop:?}"
                    );
                    if prop == "box-shadow" {
                        assert!(
                            !has_blurred_shadow(val),
                            "{theme} cairo {sel} still has blurred box-shadow: {val}"
                        );
                    }
                }
            }
            for (_sel, body) in rules(&gpu_css) {
                for decl in body.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    if let Some((prop, val)) = decl.split_once(':')
                        && prop.trim() == "box-shadow"
                        && has_blurred_shadow(val)
                    {
                        gpu_blurred += 1;
                    }
                }
            }
            assert!(
                gpu_blurred >= 8,
                "{theme}: GPU mode should retain blurred shadows, got {gpu_blurred}"
            );
        }
    }

    #[test]
    fn wrapped_tooltip_labels_omit_letter_spacing() {
        // R10-1: Pango wrapped labels with letter-spacing trigger GTK4 GtkBox measure() warnings.
        for theme in THEMES {
            let css = css_for(theme);
            for (sel, body) in rules(&css) {
                if matches!(
                    sel.as_str(),
                    ".eu5-breadcrumb" | ".eu5-tip-title" | ".eu5-tip-sec-hdr"
                ) {
                    assert!(
                        !body.contains("letter-spacing"),
                        "{theme}: wrapped label selector {sel} must not set letter-spacing: {body}"
                    );
                }
            }
        }
    }
}
