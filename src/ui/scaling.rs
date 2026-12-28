//! Monitor-resolution adaptive scaling, manual window zoom, CSS pixel scaling, and
//! monitor-bounded drag/dock geometry calculations.
//!
//! GTK4 already multiplies logical pixels by the display's integer/fractional compositor HiDPI
//! `scale_factor`. On top of that, logical viewport dimensions vary widely across desktop and
//! portable gaming screens (`1280×800` Steam Deck vs `1920×1080` baseline vs `2560×1440` /
//! `3440×1440` QHD vs `3840×2160` 4K at 1×). This module computes a smooth resolution factor
//! relative to `1920×1080`, combines it with the user's persisted `ui.scale`, scales CSS pixel
//! measurements proportionally (preserving crisp 1px/2px border hairlines), and clamps both
//! free-drag positions and widget sizes safely inside the active monitor.

use crate::config::UiConfig;

/// Reference baseline logical resolution (`1920×1080` → `1.00×`).
pub(crate) const REF_WIDTH: f64 = 1920.0;
pub(crate) const REF_HEIGHT: f64 = 1080.0;

/// Minimum/maximum automatic monitor scale multiplier.
pub(crate) const AUTO_SCALE_MIN: f64 = 0.78;
pub(crate) const AUTO_SCALE_MAX: f64 = 1.85;

/// Minimum/maximum combined effective UI scale (`auto_scale * user_scale`).
pub(crate) const EFFECTIVE_SCALE_MIN: f64 = 0.65;
pub(crate) const EFFECTIVE_SCALE_MAX: f64 = 2.50;

/// Logical pixel geometry of the active monitor (`width`, `height` in GTK/GDK logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MonitorMetrics {
    pub width: i32,
    pub height: i32,
}

impl Default for MonitorMetrics {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

/// Computes the automatic UI scale factor for a monitor's logical resolution `(mon_w, mon_h)`
/// relative to `1920×1080`.
///
/// Uses `min(h / 1080, w / 1920)` so:
/// - `1920×1080` → `1.00×` (exact baseline)
/// - `1280×800` / `1366×768` → `~0.78×–0.80×` (compact, leaves room above skill bar)
/// - `2560×1440` / `3440×1440` → `1.28×` (crisp readable fonts & card on QHD / ultrawide)
/// - `3840×2160` (at 1× logical) → `1.75×` (comfortable on 4K without squinting)
/// - `3840×2160` (at 2× HiDPI → `1920×1080` logical) → `1.00×` (never double-scales HiDPI!)
pub(crate) fn compute_monitor_auto_scale(mon: MonitorMetrics) -> f64 {
    if mon.width <= 0 || mon.height <= 0 {
        return 1.0;
    }
    let ratio_h = mon.height as f64 / REF_HEIGHT;
    let ratio_w = mon.width as f64 / REF_WIDTH;
    // Limiting by the smaller ratio prevents ultrawide over-zooming while protecting narrow or
    // portrait screens from horizontal overflow.
    let raw = ratio_h.min(ratio_w);
    // Gentle 0.85 dampening above 1080p keeps 1440p (~1.28x) and 4K (~1.85x) well-proportioned
    // while keeping 1080p exact (1.00x).
    let adjusted = if raw >= 1.0 {
        1.0 + (raw - 1.0) * 0.85
    } else {
        1.0 - (1.0 - raw) * 0.80
    };
    adjusted.clamp(AUTO_SCALE_MIN, AUTO_SCALE_MAX)
}

/// Combined effective UI scale factor (`auto_scale * user_scale`), clamped safely.
pub(crate) fn effective_scale(cfg: &UiConfig, mon: MonitorMetrics) -> f64 {
    let auto = if cfg.auto_scale {
        compute_monitor_auto_scale(mon)
    } else {
        1.0
    };
    let user = UiConfig::clamp_scale(cfg.scale);
    (auto * user).clamp(EFFECTIVE_SCALE_MIN, EFFECTIVE_SCALE_MAX)
}

/// Scales an integer pixel measurement by `scale`, clamped to at least `min_px`.
pub(crate) fn scale_px(base_px: i32, scale: f64, min_px: i32) -> i32 {
    if !scale.is_finite() || scale <= 0.0 {
        return base_px.max(min_px);
    }
    (((base_px as f64) * scale).round() as i32).max(min_px)
}

/// Scaled HUD card width in logical pixels, clamped to fit comfortably within `mon.width`.
pub(crate) fn scaled_card_width(cfg: &UiConfig, scale: f64, mon: MonitorMetrics) -> i32 {
    let base_w = cfg.width.clamp(400, 660);
    let desired = scale_px(base_w, scale, 320);
    let max_fit = (mon.width - 24).max(320);
    desired.clamp(320, max_fit)
}

/// Scaled deep-tab scroll viewport max height, clamped to keep the HUD clear of the bottom bar.
pub(crate) fn scaled_scroll_max_height(base_h: i32, scale: f64, mon: MonitorMetrics) -> i32 {
    let desired = scale_px(base_h, scale, 180);
    let max_fit = ((mon.height as f64) * 0.48).round() as i32;
    desired.clamp(160, max_fit.max(180))
}

/// Computes the top-left `(x, y)` of a docked HUD window on `mon` from `anchor`, `margin_x`,
/// `margin_y`, and current window `(win_w, win_h)`. Used to seed free-drag seamlessly with zero
/// first-pixel jump and to position Wayland layer-shell tooltips accurately.
pub(crate) fn docked_top_left(
    anchor: &str,
    margin_x: i32,
    margin_y: i32,
    win_w: i32,
    win_h: i32,
    mon: MonitorMetrics,
) -> (i32, i32) {
    let w = win_w.max(1);
    let h = win_h.max(1);
    let (x, y) = match anchor.trim() {
        "top-left" => (margin_x, margin_y),
        "bottom-left" => (margin_x, mon.height - margin_y - h),
        "bottom-right" => (mon.width - margin_x - w, mon.height - margin_y - h),
        _ => (mon.width - margin_x - w, margin_y),
    };
    clamp_window_pos(x, y, w, h, mon)
}

/// Resolves the HUD's current top-left `(x, y)` on `mon`, honoring saved free-drag coordinates
/// (`pos_x`, `pos_y`) when present and falling back to docked anchor coordinates otherwise.
pub(crate) fn resolved_window_top_left(
    cfg: &UiConfig,
    win_w: i32,
    win_h: i32,
    mon: MonitorMetrics,
) -> (i32, i32) {
    if let (Some(x), Some(y)) = (cfg.pos_x, cfg.pos_y) {
        clamp_window_pos(x, y, win_w, win_h, mon)
    } else {
        docked_top_left(&cfg.anchor, cfg.margin_x, cfg.margin_y, win_w, win_h, mon)
    }
}

/// Clamps a window's top-left `(x, y)` inside `mon` so the HUD (and especially its drag bar)
/// can never be dragged off-screen or stranded after switching to a smaller display.
pub(crate) fn clamp_window_pos(
    x: i32,
    y: i32,
    win_w: i32,
    win_h: i32,
    mon: MonitorMetrics,
) -> (i32, i32) {
    let w = win_w.max(1);
    let h = win_h.max(1);
    let max_x = (mon.width - w).max(0);
    // Keep at least the header + KPI strip visible even on very tall un-collapsed cards.
    let min_visible_h = h.min((mon.height - 12).max(60));
    let max_y = (mon.height - min_visible_h).max(0);
    (x.clamp(0, max_x), y.clamp(0, max_y))
}

/// Computes the active `(min_user_scale, max_user_scale)` bounds for a given monitor `auto_scale`
/// so manual zoom never drifts into a dead zone beyond `EFFECTIVE_SCALE_MIN..=EFFECTIVE_SCALE_MAX`.
pub(crate) fn user_scale_bounds_for_auto(auto_scale: f64) -> (f64, f64) {
    let auto = if auto_scale.is_finite() && auto_scale > 0.0 {
        auto_scale
    } else {
        1.0
    };
    let lo = (EFFECTIVE_SCALE_MIN / auto).max(0.65);
    let hi = (EFFECTIVE_SCALE_MAX / auto).min(2.25);
    (lo, hi.max(lo))
}

/// Active `(min_user_scale, max_user_scale)` bounds for `cfg` on monitor `mon`.
pub(crate) fn user_scale_bounds(cfg: &UiConfig, mon: MonitorMetrics) -> (f64, f64) {
    let auto = if cfg.auto_scale {
        compute_monitor_auto_scale(mon)
    } else {
        1.0
    };
    user_scale_bounds_for_auto(auto)
}

/// How the active Wayland compositor translates `wl_pointer` motion coordinates while
/// a layer-shell surface updates its margins during an active pointer button grab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerDragCoordModel {
    /// Compositor keeps the grab's surface origin fixed at button-press time (e.g. Niri
    /// `ClickGrab`, Sway `seatop_down`), so `GestureDrag` `(off_x, off_y)` is always the
    /// cumulative screen-space displacement from `start_origin`.
    CumulativeFromGrabStart,
    /// Compositor recomputes surface-local pointer coordinates against the live moved surface
    /// position after each `set_margin` commit (e.g. Hyprland), so `GestureDrag` `(off_x, off_y)`
    /// resets toward `(0, 0)` after each applied step and is added incrementally to `cur_origin`.
    IncrementalLiveSurface,
}

pub(crate) fn detect_layer_drag_coord_model_from_env(
    niri_socket: Option<&str>,
    swaysock: Option<&str>,
    hyprland_sig: Option<&str>,
    xdg_current_desktop: Option<&str>,
    xdg_session_desktop: Option<&str>,
) -> LayerDragCoordModel {
    let non_empty = |v: Option<&str>| v.is_some_and(|s| !s.trim().is_empty());
    if non_empty(niri_socket) || non_empty(swaysock) {
        return LayerDragCoordModel::CumulativeFromGrabStart;
    }
    if non_empty(hyprland_sig) {
        return LayerDragCoordModel::IncrementalLiveSurface;
    }
    for desktop in [xdg_current_desktop, xdg_session_desktop]
        .into_iter()
        .flatten()
    {
        let lower = desktop.to_ascii_lowercase();
        if lower.contains("niri") || lower.contains("sway") {
            return LayerDragCoordModel::CumulativeFromGrabStart;
        }
        if lower.contains("hyprland") {
            return LayerDragCoordModel::IncrementalLiveSurface;
        }
    }
    LayerDragCoordModel::IncrementalLiveSurface
}

pub(crate) fn detect_layer_drag_coord_model() -> LayerDragCoordModel {
    let niri = std::env::var("NIRI_SOCKET").ok();
    let sway = std::env::var("SWAYSOCK").ok();
    let hypr = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let cur_desk = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let ses_desk = std::env::var("XDG_SESSION_DESKTOP").ok();
    detect_layer_drag_coord_model_from_env(
        niri.as_deref(),
        sway.as_deref(),
        hypr.as_deref(),
        cur_desk.as_deref(),
        ses_desk.as_deref(),
    )
}

/// Computes the next clamped layer-shell `(left, top)` margin during a window drag.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_layer_drag_position(
    model: LayerDragCoordModel,
    start_origin: (i32, i32),
    cur_origin: (i32, i32),
    off_x: f64,
    off_y: f64,
    win_w: i32,
    win_h: i32,
    mon: MonitorMetrics,
) -> (i32, i32) {
    let dx = off_x.round() as i32;
    let dy = off_y.round() as i32;
    let (base_x, base_y) = match model {
        LayerDragCoordModel::CumulativeFromGrabStart => start_origin,
        LayerDragCoordModel::IncrementalLiveSurface => cur_origin,
    };
    clamp_window_pos(base_x + dx, base_y + dy, win_w, win_h, mon)
}

/// Which corner of the HUD window is being dragged to resize/scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeCorner {
    pub(crate) fn cursor_name(self) -> &'static str {
        match self {
            Self::TopLeft | Self::BottomRight => "nwse-resize",
            Self::TopRight | Self::BottomLeft => "nesw-resize",
        }
    }

    pub(crate) fn anchors_right_edge(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }

    pub(crate) fn anchors_bottom_edge(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }
}

/// Computes a continuous, cursor-locked scale multiplier from a corner drag delta `(dx, dy)`
/// relative to the window's starting `(start_w, start_h)`.
///
/// - Pure horizontal drag moves the dragged edge 1:1 with the cursor.
/// - Pure vertical drag moves the dragged edge 1:1 with the cursor.
/// - Diagonal drag tracks 1:1 without overshooting.
/// - Crossing an axis (outward on one axis, inward on the other) blends continuously.
pub(crate) fn corner_resize_ratio(
    corner: ResizeCorner,
    start_w: i32,
    start_h: i32,
    dx: f64,
    dy: f64,
) -> f64 {
    let w = (start_w.max(120)) as f64;
    let h = (start_h.max(120)) as f64;
    let sx = if corner.anchors_right_edge() {
        -1.0
    } else {
        1.0
    };
    let sy = if corner.anchors_bottom_edge() {
        -1.0
    } else {
        1.0
    };
    let rx = (w + dx * sx) / w;
    let ry = (h + dy * sy) / h;
    let drx = rx - 1.0;
    let dry = ry - 1.0;
    let ratio = if drx * dry >= 0.0 {
        if drx.abs() >= dry.abs() { rx } else { ry }
    } else {
        1.0 + drx + dry
    };
    ratio.clamp(0.25, 4.0)
}

/// Computes the exact live preview `(target_user_scale, preview_w, preview_h)` during a corner
/// resize drag, bounded by `UiConfig::clamp_scale` and the active monitor dimensions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_corner_resize_preview(
    corner: ResizeCorner,
    start_user_scale: f64,
    auto_scale: f64,
    start_size: (i32, i32),
    dx: f64,
    dy: f64,
    mon: MonitorMetrics,
) -> (f64, i32, i32) {
    // A saved zoom can already be beyond the effective cap on a different monitor.
    // Start at the visible size so reversing direction responds immediately.
    let (low, high) = user_scale_bounds_for_auto(auto_scale);
    let start_s = UiConfig::clamp_scale(start_user_scale).clamp(low, high);
    let sw = start_size.0.max(120);
    let sh = start_size.1.max(120);
    let raw_ratio = corner_resize_ratio(corner, sw, sh, dx, dy);
    let max_fit_ratio = (((mon.width - 24).max(320)) as f64 / (sw as f64))
        .min((((mon.height - 24).max(180)) as f64) / (sh as f64))
        .max(0.25);
    let min_fit_ratio = (320.0 / (sw as f64)).min(1.0);
    let bounded_ratio = raw_ratio.clamp(min_fit_ratio.min(max_fit_ratio), max_fit_ratio);
    let target_scale = (start_s * bounded_ratio).clamp(low, high);
    let actual_ratio = target_scale / start_s;
    let new_w = ((sw as f64) * actual_ratio)
        .round()
        .clamp(320.0, (mon.width - 24).max(320) as f64) as i32;
    let new_h = ((sh as f64) * actual_ratio)
        .round()
        .clamp(120.0, (mon.height - 24).max(180) as f64) as i32;
    (target_scale, new_w, new_h)
}

/// Computes the clamped top-left `(x, y)` origin that keeps the *opposite* corner of `corner`
/// pinned on screen as the window resizes from `start_size` to `new_size`.
pub(crate) fn anchored_origin_after_corner_resize(
    corner: ResizeCorner,
    start_origin: (i32, i32),
    start_size: (i32, i32),
    new_size: (i32, i32),
    mon: MonitorMetrics,
) -> (i32, i32) {
    let (sx, sy) = start_origin;
    let (sw, sh) = (start_size.0.max(1), start_size.1.max(1));
    let (nw, nh) = (new_size.0.max(1), new_size.1.max(1));
    let nx = if corner.anchors_right_edge() {
        sx + sw - nw
    } else {
        sx
    };
    let ny = if corner.anchors_bottom_edge() {
        sy + sh - nh
    } else {
        sy
    };
    clamp_window_pos(nx, ny, nw, nh, mon)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScaleProp {
    None,
    Layout,
    FontSize,
}

/// Property names whose `px` lengths should scale proportionally with `effective_scale`.
/// Border thicknesses (`border`, `border-top`, `border-left`, `border-bottom`, `box-shadow`,
/// `outline`) are intentionally excluded so 1px/2px wrought hairlines stay razor-sharp at every zoom.
#[inline]
fn classify_css_property(prop: &str) -> ScaleProp {
    let p = prop.trim();
    match p.len() {
        6 if p.eq_ignore_ascii_case("margin") => ScaleProp::Layout,
        7 if p.eq_ignore_ascii_case("padding") => ScaleProp::Layout,
        9 => {
            if p.eq_ignore_ascii_case("font-size") {
                ScaleProp::FontSize
            } else if p.eq_ignore_ascii_case("min-width") || p.eq_ignore_ascii_case("max-width") {
                ScaleProp::Layout
            } else {
                ScaleProp::None
            }
        }
        10 if p.eq_ignore_ascii_case("margin-top")
            || p.eq_ignore_ascii_case("min-height")
            || p.eq_ignore_ascii_case("max-height") =>
        {
            ScaleProp::Layout
        }
        11 if p.eq_ignore_ascii_case("padding-top") || p.eq_ignore_ascii_case("margin-left") => {
            ScaleProp::Layout
        }
        12 if p.eq_ignore_ascii_case("padding-left") || p.eq_ignore_ascii_case("margin-right") => {
            ScaleProp::Layout
        }
        13 if p.eq_ignore_ascii_case("padding-right")
            || p.eq_ignore_ascii_case("margin-bottom")
            || p.eq_ignore_ascii_case("border-radius") =>
        {
            ScaleProp::Layout
        }
        14 if p.eq_ignore_ascii_case("padding-bottom")
            || p.eq_ignore_ascii_case("letter-spacing") =>
        {
            ScaleProp::Layout
        }
        15 if p.eq_ignore_ascii_case("background-size") => ScaleProp::Layout,
        _ => ScaleProp::None,
    }
}

/// Fast ASCII integer + optional `.1` decimal `px` formatter without invoking `core::fmt::float`.
#[inline]
fn push_scaled_px(scaled: f64, out: &mut String) {
    let rounded = scaled.round();
    let mut digits = [0u8; 20];
    if (scaled - rounded).abs() < 0.05 {
        let mut n = rounded as i64;
        if n < 0 {
            out.push('-');
            n = -n;
        }
        push_u64(n as u64, &mut digits, out);
        out.push_str("px");
    } else {
        let tenths_signed = (scaled * 10.0).round() as i64;
        let abs_tenths = if tenths_signed < 0 {
            out.push('-');
            (-tenths_signed) as u64
        } else {
            tenths_signed as u64
        };
        push_u64(abs_tenths / 10, &mut digits, out);
        out.push('.');
        out.push((b'0' + (abs_tenths % 10) as u8) as char);
        out.push_str("px");
    }
}

#[inline]
fn push_u64(mut n: u64, buf: &mut [u8; 20], out: &mut String) {
    if n == 0 {
        out.push('0');
        return;
    }
    let mut idx = buf.len();
    while n > 0 {
        idx -= 1;
        buf[idx] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    if let Ok(s) = std::str::from_utf8(&buf[idx..]) {
        out.push_str(s);
    }
}

/// Scales a CSS stylesheet's typographic and layout `px` values by `scale`.
///
/// When `(scale - 1.0).abs() < 0.005`, returns `css.to_string()` unchanged (byte-for-byte
/// identical to the baseline stylesheet). Only scales whitelisted typographic/layout declarations
/// (`font-size`, `padding*`, `margin*`, `min-width/height`, `border-radius`, `letter-spacing`,
/// `background-size`), never touching `url(...)` paths, comments, selectors, or 1px/2px borders.
pub(crate) fn scale_css_px(css: &str, scale: f64) -> String {
    if !scale.is_finite() || (scale - 1.0).abs() < 0.005 {
        return css.to_string();
    }
    let scale = scale.clamp(EFFECTIVE_SCALE_MIN, EFFECTIVE_SCALE_MAX);
    // Reserve modest extra room for decimal expansion (e.g. `11px` -> `14.1px`) so `out` never reallocates.
    let mut out = String::with_capacity(css.len() + (css.len() >> 4) + 256);

    let mut in_comment = false;
    for line in css.split_inclusive('\n') {
        let mut rest = line;
        if in_comment {
            if let Some(end) = rest.find("*/") {
                out.push_str(&rest[..end + 2]);
                rest = &rest[end + 2..];
                in_comment = false;
            } else {
                out.push_str(rest);
                continue;
            }
        }
        // Handle comments that open on this line (single-line or multi-line).
        if rest.as_bytes().contains(&b'/')
            && let Some(cstart) = rest.find("/*")
        {
            let before = &rest[..cstart];
            scale_css_line_segment(before, scale, &mut out);
            let after_open = &rest[cstart..];
            if let Some(cend) = after_open.find("*/") {
                out.push_str(&after_open[..cend + 2]);
                scale_css_line_segment(&after_open[cend + 2..], scale, &mut out);
            } else {
                out.push_str(after_open);
                in_comment = true;
            }
        } else if !rest.as_bytes().contains(&b':') {
            out.push_str(rest);
        } else {
            scale_css_line_segment(rest, scale, &mut out);
        }
    }
    out
}

fn scale_css_line_segment(seg: &str, scale: f64, out: &mut String) {
    // Split multiple declarations on a single line (`{ prop: val; prop2: val2; }`) while
    // preserving braces and exact formatting.
    let mut cursor = 0usize;
    let bytes = seg.as_bytes();
    while cursor < seg.len() {
        // Find next declaration chunk ending at `;` or `}` or end-of-segment.
        let mut end = cursor;
        while end < seg.len() && bytes[end] != b';' && bytes[end] != b'}' {
            end += 1;
        }
        let has_delim = end < seg.len();
        let chunk = &seg[cursor..end];

        // If the chunk contains `{`, copy up to and including `{` untouched.
        let decl = if let Some(brace) = chunk.rfind('{') {
            out.push_str(&chunk[..=brace]);
            &chunk[brace + 1..]
        } else {
            chunk
        };

        if let Some(colon) = decl.find(':') {
            let prop = &decl[..colon];
            let val = &decl[colon + 1..];
            out.push_str(prop);
            out.push(':');
            let kind = classify_css_property(prop);
            if kind != ScaleProp::None && val.contains("px") {
                scale_px_tokens_in_value(val, scale, kind == ScaleProp::FontSize, out);
            } else {
                out.push_str(val);
            }
        } else {
            out.push_str(decl);
        }

        if has_delim {
            out.push(bytes[end] as char);
            cursor = end + 1;
        } else {
            cursor = end;
        }
    }
}

fn scale_px_tokens_in_value(val: &str, scale: f64, is_font_size: bool, out: &mut String) {
    let bytes = val.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut copy_start = 0usize;

    while i < len {
        let b = bytes[i];
        // Start of a potential numeric `px` token: optional `-` followed by digit.
        let prev_ok = i == 0
            || (!bytes[i - 1].is_ascii_alphanumeric()
                && bytes[i - 1] != b'_'
                && bytes[i - 1] != b'-');
        let is_num_start = prev_ok
            && (b.is_ascii_digit() || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit()));
        if is_num_start {
            let start = i;
            let neg = b == b'-';
            if neg {
                i += 1;
            }
            let mut int_part: f64 = 0.0;
            while i < len && bytes[i].is_ascii_digit() {
                int_part = int_part * 10.0 + (bytes[i] - b'0') as f64;
                i += 1;
            }
            let mut frac_part: f64 = 0.0;
            if i < len && bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit() {
                i += 1;
                let mut div = 0.1_f64;
                while i < len && bytes[i].is_ascii_digit() {
                    frac_part += (bytes[i] - b'0') as f64 * div;
                    div *= 0.1;
                    i += 1;
                }
            }
            if i + 2 <= len
                && bytes[i] == b'p'
                && bytes[i + 1] == b'x'
                && (i + 2 == len || !bytes[i + 2].is_ascii_alphanumeric())
            {
                let mut num = int_part + frac_part;
                if neg {
                    num = -num;
                }
                if copy_start < start {
                    out.push_str(&val[copy_start..start]);
                }
                let scaled = if num == 0.0 {
                    0.0
                } else if !is_font_size && num.abs() <= 1.0 {
                    // Keep 1px hairlines (e.g., `background-size: 100% 1px`, `min-height: 1px`) crisp.
                    num
                } else {
                    let s = num * scale;
                    if is_font_size { s.max(7.0) } else { s }
                };
                push_scaled_px(scaled, out);
                i += 2;
                copy_start = i;
                continue;
            }
            continue;
        }
        i += 1;
    }
    if copy_start < len {
        out.push_str(&val[copy_start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_auto_scale_adapts_across_resolutions_without_hidpi_double_scale() {
        // 1080p baseline (and 4K @ 2x HiDPI which reports 1920x1080 logical) -> exact 1.00x
        let s1080 = compute_monitor_auto_scale(MonitorMetrics {
            width: 1920,
            height: 1080,
        });
        assert!((s1080 - 1.0).abs() < 1e-6, "1080p got {s1080}");

        // 1440p and 3440x1440 ultrawide -> crisp ~1.28x
        let s1440 = compute_monitor_auto_scale(MonitorMetrics {
            width: 2560,
            height: 1440,
        });
        let s_uw = compute_monitor_auto_scale(MonitorMetrics {
            width: 3440,
            height: 1440,
        });
        assert!(s1440 > 1.20 && s1440 < 1.35, "1440p got {s1440}");
        assert!(
            (s1440 - s_uw).abs() < 1e-6,
            "ultrawide should match 1440p height scale"
        );

        // 4K 1x logical -> ~1.85x
        let s4k = compute_monitor_auto_scale(MonitorMetrics {
            width: 3840,
            height: 2160,
        });
        assert!((1.70..=AUTO_SCALE_MAX).contains(&s4k), "4K got {s4k}");

        // Small laptop / Steam Deck 1280x800 -> shrinks gracefully (~0.78-0.82)
        let s_deck = compute_monitor_auto_scale(MonitorMetrics {
            width: 1280,
            height: 800,
        });
        assert!(
            (AUTO_SCALE_MIN..0.85).contains(&s_deck),
            "deck got {s_deck}"
        );
    }

    #[test]
    fn effective_scale_respects_auto_toggle_and_user_multiplier() {
        let qhd = MonitorMetrics {
            width: 2560,
            height: 1440,
        };
        let mut cfg = UiConfig {
            auto_scale: true,
            scale: 1.0,
            ..UiConfig::default()
        };
        assert!(effective_scale(&cfg, qhd) > 1.20);

        cfg.auto_scale = false;
        cfg.scale = 1.15;
        assert!((effective_scale(&cfg, qhd) - 1.15).abs() < 1e-6);

        // NaN/negative scales sanitize safely
        cfg.scale = f64::NAN;
        assert!((effective_scale(&cfg, qhd) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn docked_and_clamped_window_positions_never_escape_monitor() {
        let mon = MonitorMetrics {
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            docked_top_left("top-right", 18, 42, 510, 400, mon),
            (1392, 42)
        );
        assert_eq!(docked_top_left("top-left", 18, 42, 510, 400, mon), (18, 42));
        assert_eq!(
            docked_top_left("bottom-left", 18, 42, 510, 400, mon),
            (18, 638)
        );
        assert_eq!(
            docked_top_left("bottom-right", 18, 42, 510, 400, mon),
            (1392, 638)
        );

        // Saved 4K coordinates clamp cleanly when moved onto a 1080p laptop display
        let cfg = UiConfig {
            pos_x: Some(3200),
            pos_y: Some(1900),
            ..UiConfig::default()
        };
        let (x, y) = resolved_window_top_left(&cfg, 510, 400, mon);
        assert_eq!((x, y), (1410, 680));
    }

    #[test]
    fn css_scaler_is_identity_at_1x_and_scales_fonts_and_layout_cleanly() {
        let sample = r#"
/* comment 14px should stay untouched */
.card {
    border: 1px solid #6e5b34;
    border-top: 2px solid #c8a86b;
    border-radius: 4px;
    padding: 8px 12px 7px 12px;
    font-size: 11px;
    min-height: 20px;
}
.rule { min-height: 1px; background-size: 100% 1px; }
.hud-card { background-image: url("file:///tmp/14px-corner.svg"); background-size: 14px 14px; }
"#;
        assert_eq!(scale_css_px(sample, 1.0), sample);

        let scaled = scale_css_px(sample, 1.5);
        assert!(scaled.contains("/* comment 14px should stay untouched */"));
        assert!(scaled.contains("border: 1px solid #6e5b34;"));
        assert!(scaled.contains("border-top: 2px solid #c8a86b;"));
        assert!(scaled.contains("border-radius: 6px;"));
        assert!(scaled.contains("padding: 12px 18px 10.5px 18px;"));
        assert!(scaled.contains("font-size: 16.5px;"));
        assert!(scaled.contains("min-height: 30px;"));
        // 1px hairlines stay 1px
        assert!(scaled.contains("min-height: 1px;"));
        assert!(scaled.contains("background-size: 100% 1px;"));
        // URL paths stay untouched, background-size scales
        assert!(scaled.contains("url(\"file:///tmp/14px-corner.svg\")"));
        assert!(scaled.contains("background-size: 21px 21px;"));
    }

    #[test]
    fn scale_px_enforces_min_px_clamp_and_handles_invalid_scale() {
        assert_eq!(scale_px(10, 0.70, 12), 12);
        assert_eq!(scale_px(20, 1.5, 12), 30);
        assert_eq!(scale_px(8, f64::NAN, 12), 12);
        assert_eq!(scale_px(20, -1.0, 12), 20);
        assert_eq!(scale_px(20, 0.0, 24), 24);
    }

    #[test]
    fn layer_drag_model_detection_matches_compositor_grab_semantics() {
        assert_eq!(
            detect_layer_drag_coord_model_from_env(
                Some("/run/user/1000/niri.sock"),
                None,
                None,
                Some("niri"),
                None,
            ),
            LayerDragCoordModel::CumulativeFromGrabStart
        );
        assert_eq!(
            detect_layer_drag_coord_model_from_env(
                None,
                Some("/run/user/1000/sway-ipc.sock"),
                None,
                None,
                None,
            ),
            LayerDragCoordModel::CumulativeFromGrabStart
        );
        assert_eq!(
            detect_layer_drag_coord_model_from_env(
                None,
                None,
                Some("abc123"),
                Some("Hyprland"),
                None,
            ),
            LayerDragCoordModel::IncrementalLiveSurface
        );
        assert_eq!(
            detect_layer_drag_coord_model_from_env(None, None, None, Some("niri"), None),
            LayerDragCoordModel::CumulativeFromGrabStart
        );
        assert_eq!(
            detect_layer_drag_coord_model_from_env(None, None, None, Some("KDE"), None),
            LayerDragCoordModel::IncrementalLiveSurface
        );
    }

    #[test]
    fn cumulative_layer_drag_tracks_pointer_one_to_one_without_runaway() {
        let mon = MonitorMetrics {
            width: 2560,
            height: 1440,
        };
        let start = (1900, 42);
        let mut cur = start;
        // Simulate consecutive motion events on Niri/Sway where off_x is cumulative from start.
        for (off_x, off_y, expected) in [
            (-10.0, 5.0, (1890, 47)),
            (-11.0, 6.0, (1889, 48)),
            (-12.0, 7.0, (1888, 49)),
            (-500.0, 200.0, (1400, 242)),
            (0.0, 0.0, (1900, 42)),
        ] {
            cur = compute_layer_drag_position(
                LayerDragCoordModel::CumulativeFromGrabStart,
                start,
                cur,
                off_x,
                off_y,
                510,
                400,
                mon,
            );
            assert_eq!(cur, expected);
        }
        // Incremental model adds each step relative to cur_origin (Hyprland live surface coords).
        let inc1 = compute_layer_drag_position(
            LayerDragCoordModel::IncrementalLiveSurface,
            start,
            start,
            -20.0,
            10.0,
            510,
            400,
            mon,
        );
        assert_eq!(inc1, (1880, 52));
        let inc2 = compute_layer_drag_position(
            LayerDragCoordModel::IncrementalLiveSurface,
            start,
            inc1,
            -5.0,
            2.0,
            510,
            400,
            mon,
        );
        assert_eq!(inc2, (1875, 54));
    }

    #[test]
    fn four_corner_resize_mirrors_deltas_and_pins_opposite_corner() {
        let mon = MonitorMetrics {
            width: 2560,
            height: 1440,
        };
        let zoom = |corner, dx, dy| {
            compute_corner_resize_preview(corner, 1.0, 1.0, (500, 400), dx, dy, mon).0
        };
        // Pulling BottomLeft leftward (-100) grows identically to pulling BottomRight rightward (+100).
        let br = zoom(ResizeCorner::BottomRight, 100.0, 0.0);
        let bl = zoom(ResizeCorner::BottomLeft, -100.0, 0.0);
        let tl = zoom(ResizeCorner::TopLeft, -100.0, 0.0);
        let tr = zoom(ResizeCorner::TopRight, 100.0, 0.0);
        assert!((br - 1.20).abs() < 0.02);
        assert!((bl - br).abs() < 1e-6);
        assert!((tl - br).abs() < 1e-6);
        assert!((tr - br).abs() < 1e-6);

        // Pulling TopRight upward (-100) grows; pulling downward (+100) shrinks.
        let tr_up = zoom(ResizeCorner::TopRight, 0.0, -100.0);
        let tr_dn = zoom(ResizeCorner::TopRight, 0.0, 100.0);
        assert!(tr_up > 1.10);
        assert!(tr_dn < 0.90);

        // Opposite-corner anchoring keeps the stationary edges pinned on screen.
        let start_origin = (800, 400);
        let start_size = (500, 400);
        let new_size = (600, 480);
        assert_eq!(
            anchored_origin_after_corner_resize(
                ResizeCorner::BottomRight,
                start_origin,
                start_size,
                new_size,
                mon,
            ),
            (800, 400)
        );
        assert_eq!(
            anchored_origin_after_corner_resize(
                ResizeCorner::BottomLeft,
                start_origin,
                start_size,
                new_size,
                mon,
            ),
            (700, 400)
        );
        assert_eq!(
            anchored_origin_after_corner_resize(
                ResizeCorner::TopRight,
                start_origin,
                start_size,
                new_size,
                mon,
            ),
            (800, 320)
        );
        assert_eq!(
            anchored_origin_after_corner_resize(
                ResizeCorner::TopLeft,
                start_origin,
                start_size,
                new_size,
                mon,
            ),
            (700, 320)
        );

        // Cursor-locked preview ratio tracks 1:1 horizontally, vertically, and diagonally
        // with zero overshoot and exact edge tracking on all 4 corners.
        let (s_bl, w_bl, h_bl) = compute_corner_resize_preview(
            ResizeCorner::BottomLeft,
            1.0,
            1.0,
            (500, 400),
            -100.0,
            0.0,
            mon,
        );
        assert!((s_bl - 1.20).abs() < 1e-6);
        assert_eq!((w_bl, h_bl), (600, 480));
        assert_eq!(
            anchored_origin_after_corner_resize(
                ResizeCorner::BottomLeft,
                (800, 400),
                (500, 400),
                (w_bl, h_bl),
                mon,
            ),
            (700, 400)
        );

        let (s_tl, w_tl, h_tl) = compute_corner_resize_preview(
            ResizeCorner::TopLeft,
            1.0,
            1.0,
            (500, 400),
            -100.0,
            -80.0,
            mon,
        );
        assert!((s_tl - 1.20).abs() < 1e-6);
        assert_eq!((w_tl, h_tl), (600, 480));
        assert_eq!(
            anchored_origin_after_corner_resize(
                ResizeCorner::TopLeft,
                (800, 400),
                (500, 400),
                (w_tl, h_tl),
                mon,
            ),
            (700, 320)
        );
    }

    #[test]
    fn drag_uses_allocated_width_and_applies_monitor_zoom_once() {
        for (width, height) in [(1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160)] {
            let mon = MonitorMetrics { width, height };
            let mut cfg = UiConfig {
                width: 510,
                scale: 1.24,
                auto_scale: true,
                ..Default::default()
            };
            let start = scaled_card_width(&cfg, effective_scale(&cfg, mon), mon);
            let (scale, w, _) = compute_corner_resize_preview(
                ResizeCorner::BottomRight,
                cfg.scale,
                compute_monitor_auto_scale(mon),
                (start, 760),
                -80.0,
                0.0,
                mon,
            );
            assert_eq!(w, start - 80);
            cfg.scale = (scale * 100.).round() / 100.;
            let final_width = scaled_card_width(&cfg, effective_scale(&cfg, mon), mon);
            // Persisted zoom is quantized to percentage points.
            assert!((final_width - w).abs() <= 5);
        }
    }

    #[test]
    fn corner_zoom_starts_from_visible_scale_and_handles_tall_cards() {
        let mon = MonitorMetrics {
            width: 2560,
            height: 1440,
        };
        let auto = compute_monitor_auto_scale(mon);
        let preview = |dx| {
            compute_corner_resize_preview(
                ResizeCorner::BottomRight,
                2.1,
                auto,
                (1275, 1000),
                dx,
                0.0,
                mon,
            )
        };
        let (scale, w, h) = preview(300.0);
        assert!((scale * auto - EFFECTIVE_SCALE_MAX).abs() < 1e-6);
        assert_eq!((w, h), (1275, 1000));
        assert_eq!(preview(-51.0).1, 1224);
        let (_, w, h) = compute_corner_resize_preview(
            ResizeCorner::TopLeft,
            1.0,
            1.0,
            (320, 1400),
            0.0,
            100.0,
            MonitorMetrics {
                width: 800,
                height: 600,
            },
        );
        assert_eq!((w, h), (320, 576));
    }

    #[test]
    fn resize_drag_scales_smoothly_and_clamps() {
        let zoom = |start, dx, dy, auto| {
            compute_corner_resize_preview(
                ResizeCorner::BottomRight,
                start,
                auto,
                (500, 400),
                dx,
                dy,
                MonitorMetrics::default(),
            )
            .0
        };
        let up = zoom(1.0, 100.0, 0.0, 1.0);
        assert!((up - 1.20).abs() < 0.02, "expected ~1.20 got {up}");
        let down = zoom(1.0, -100.0, 0.0, 1.0);
        assert!((down - 0.80).abs() < 0.02, "expected ~0.80 got {down}");
        let maxed = zoom(2.0, 5000.0, 5000.0, 1.0);
        assert!((maxed - 2.25).abs() < 1e-6);

        // On 4K (auto_scale = 1.85), user_scale clamps to EFFECTIVE_SCALE_MAX / 1.85 (~1.351)
        let maxed_4k = zoom(1.0, 5000.0, 0.0, 1.85);
        assert!(
            (maxed_4k - EFFECTIVE_SCALE_MAX / 1.85).abs() < 1e-6,
            "4K upper clamp got {maxed_4k}"
        );
        // On Steam Deck (auto_scale = 0.79), user_scale clamps to EFFECTIVE_SCALE_MIN / 0.79 (~0.823)
        let min_deck = zoom(1.0, -5000.0, 0.0, 0.79);
        assert!(
            (min_deck - EFFECTIVE_SCALE_MIN / 0.79).abs() < 1e-6,
            "Deck lower clamp got {min_deck}"
        );
    }
}
