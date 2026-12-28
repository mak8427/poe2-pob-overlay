//! EU5 (Europa Universalis V) / Paradox-style nested hover tooltip engine.
//!
//! Supports recursive hover-locking tooltips up to [`MAX_DEPTH`] levels deep:
//! - Depth `0`: primary tooltip anchored beside the main HUD card (left or right depending on
//!   which half of the monitor the HUD occupies).
//! - Depths `1..MAX_DEPTH`: nested glossary tooltips triggered either by hovering gold-underlined
//!   inline terms (via Pango layout hit-testing) or by hovering/clicking bottom `.eu5-kw-chip`
//!   chips, cascading outward with automatic screen-edge flipping and monitor clamping.
//! - Hover-lock progress bar (`.eu5-lock-bar`) fills smoothly via `add_tick_callback` over
//!   [`LOCK_DURATION_MS`] (quantized to ~65 ms steps under software Cairo), or locks
//!   instantaneously on middle-click (button 2) or chip click.
//! - Dual backend: Wayland `gtk4-layer-shell` overlay windows when supported, with a clean
//!   non-autohiding `gtk4::Popover` fallback on X11 / headless displays.

use crate::config::UiConfig;
use crate::ui::assets;
use crate::ui::format::set_css_class;
use crate::ui::scaling::{MonitorMetrics, clamp_window_pos, docked_top_left, scale_px};
use crate::ui::theme::is_software_cairo_renderer;
use crate::ui::tooltip_content::{
    RichTooltip, canonical_glossary_key, glossary_short_label, glossary_tooltip,
};
#[cfg(test)]
use crate::ui::tooltip_content::{parse_rich_text_styled, push_escaped_pango};
use crate::ui::tooltip_style::{TooltipPangoColors, eu5_tooltip_pango_colors};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Entry, EventControllerMotion,
    GestureClick, Image, Label, Orientation, Popover, PositionType, ProgressBar, Widget,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// Maximum nested tooltip stack depth (`0` = primary HUD tooltip, `1..=3` = nested glossary cards).
pub(crate) const MAX_DEPTH: usize = 4;
/// Initial hover delay before opening a depth-0 tooltip on a HUD widget.
pub(crate) const SHOW_DELAY_MS: u64 = 380;
/// Switch delay when moving to a sibling widget while an unlocked depth-0 tooltip is open.
pub(crate) const UNLOCKED_SWITCH_DELAY_MS: u64 = 200;
/// Hover delay when inspecting a nested keyword inside an open tooltip.
pub(crate) const NESTED_DELAY_MS: u64 = 240;
/// Signature EU5 hover-lock fill duration (driven via `add_tick_callback`).
pub(crate) const LOCK_DURATION_MS: u64 = 450;
/// Grace bridge so moving diagonally from trigger -> tooltip 0 -> tooltip 1 never drops the stack.
pub(crate) const CLOSE_GRACE_MS: u64 = 240;
/// Extended transit grace when leaving a locked depth-0 trigger so moving leisurely across
/// a wide HUD card into the open tooltip never drops it.
pub(crate) const LOCKED_TRANSIT_GRACE_MS: u64 = 750;
/// Anti-hijack delay before replacing a locked depth-0 tooltip when brushing a different trigger.
pub(crate) const LOCKED_REPLACE_DELAY_MS: u64 = 450;

/// Quantization step under software Cairo (`GSK_RENDERER=cairo`) so lock-bar progress never
/// triggers 60 Hz CPU rasterization (~7 clean steps across 450 ms).
const LOCK_CAIRO_STEP_MS: f64 = 65.0;
const TOOLTIP_GAP_PX: i32 = 6;
const MONITOR_PAD_PX: i32 = 8;
const CASCADE_Y_OFFSET_PX: i32 = 14;
const MAX_LABEL_WIDTH_CHARS: i32 = 42;

const FOOTER_UNLOCKED: &str = "Hold or Middle-Click to lock";
const FOOTER_LOCKED: &str = "Hover underlined terms to inspect";
const FOOTER_MAX_DEPTH: &str = "Max depth";

const DEPTH_CSS_CLASSES: [&str; MAX_DEPTH] =
    ["eu5-depth-0", "eu5-depth-1", "eu5-depth-2", "eu5-depth-3"];

enum TooltipSource {
    Static(RichTooltip),
    LazyFn(fn() -> RichTooltip),
    LazyKey(fn(&'static str) -> RichTooltip, &'static str),
    Dynamic(Box<dyn Fn() -> Option<RichTooltip>>),
}

struct RootTrigger {
    mgr: Weak<RefCell<TooltipState>>,
    trigger_id: u64,
    source: TooltipSource,
}

#[cfg(test)]
enum RenderedTooltipText {
    /// Text contains no `[[key]]` or `**bold**` markers -> use `Label::set_text` directly
    /// (zero allocations, skips GMarkup XML parsing and PangoAttrList construction).
    Plain,
    Markup {
        markup: String,
        links: Vec<(Range<usize>, &'static str)>,
    },
}

/// Fast single-pass Pango markup renderer for bold-only text (`**...**` with no `[[key]]` links),
/// avoiding `plain_text` allocation, intermediate `escape_pango` Strings, and `links` Vec.
#[cfg(test)]
fn render_bold_only_markup(seg: &str, bold_fg_hex: Option<&str>) -> String {
    let mut markup = String::with_capacity(seg.len() + 48);
    let mut rest = seg;
    while let Some(open) = rest.find("**") {
        let before = &rest[..open];
        push_escaped_pango(before, &mut markup);

        let after = &rest[open + 2..];
        if let Some(close) = after.find("**") {
            let bold_txt = &after[..close];
            if let Some(fg) = bold_fg_hex {
                markup.push_str("<span foreground=\"");
                markup.push_str(fg);
                markup.push_str("\" weight=\"bold\">");
                push_escaped_pango(bold_txt, &mut markup);
                markup.push_str("</span>");
            } else {
                markup.push_str("<b>");
                push_escaped_pango(bold_txt, &mut markup);
                markup.push_str("</b>");
            }
            rest = &after[close + 2..];
        } else {
            markup.push_str("**");
            rest = after;
        }
    }
    if !rest.is_empty() {
        push_escaped_pango(rest, &mut markup);
    }
    markup
}

/// Renders tooltip body text with two fast paths before invoking `parse_rich_text_styled`:
/// - Neither `[[` nor `**` -> `Plain` (`Label::set_text`, zero allocations, skips GMarkup XML).
/// - Bold-only (`**` without `[[`) -> single-pass `render_bold_only_markup` (no `links` / `plain`).
/// - Contains `[[` -> delegates to `parse_rich_text_styled` for inline keyword hit-testing.
#[cfg(test)]
fn render_tooltip_text<F: FnMut(&str) -> bool>(
    text: &str,
    kw_fg_hex: &str,
    kw_underline_hex: &str,
    bold_fg_hex: Option<&str>,
    is_interactive: F,
) -> RenderedTooltipText {
    let has_links = text.contains("[[");
    if !has_links {
        if !text.contains("**") {
            return RenderedTooltipText::Plain;
        }
        return RenderedTooltipText::Markup {
            markup: render_bold_only_markup(text, bold_fg_hex),
            links: Vec::new(),
        };
    }
    let parsed = parse_rich_text_styled(
        text,
        kw_fg_hex,
        kw_underline_hex,
        bold_fg_hex,
        is_interactive,
    );
    RenderedTooltipText::Markup {
        markup: parsed.markup,
        links: parsed.links,
    }
}

/// Direct `pango::AttrList` output for tooltip labels (P9-5): bypasses XML escaping and GMarkup
/// parsing completely while producing exact UTF-8 byte ranges for inline keyword hit-testing.
enum RenderedPangoText {
    Plain,
    Styled {
        plain: String,
        attrs: pango::AttrList,
        links: Vec<(Range<usize>, &'static str)>,
    },
}

fn push_bold_segment_attrs(
    seg: &str,
    plain: &mut String,
    attrs: &pango::AttrList,
    bold_fg: (u16, u16, u16),
) {
    if seg.is_empty() {
        return;
    }
    if !seg.contains("**") {
        plain.push_str(seg);
        return;
    }
    let mut rest = seg;
    while let Some(open) = rest.find("**") {
        let before = &rest[..open];
        if !before.is_empty() {
            plain.push_str(before);
        }
        let after = &rest[open + 2..];
        if let Some(close) = after.find("**") {
            let bold_txt = &after[..close];
            let start = plain.len() as u32;
            plain.push_str(bold_txt);
            let end = plain.len() as u32;
            if end > start {
                let mut w = pango::AttrInt::new_weight(pango::Weight::Bold);
                w.set_start_index(start);
                w.set_end_index(end);
                attrs.insert(w);

                let mut fg = pango::AttrColor::new_foreground(bold_fg.0, bold_fg.1, bold_fg.2);
                fg.set_start_index(start);
                fg.set_end_index(end);
                attrs.insert(fg);
            }
            rest = &after[close + 2..];
        } else {
            plain.push_str("**");
            rest = after;
        }
    }
    if !rest.is_empty() {
        plain.push_str(rest);
    }
}

fn render_tooltip_pango_attrs<F: FnMut(&str) -> bool>(
    text: &str,
    colors: TooltipPangoColors,
    mut is_interactive: F,
) -> RenderedPangoText {
    let has_links = text.contains("[[");
    if !has_links && !text.contains("**") {
        return RenderedPangoText::Plain;
    }
    let mut plain = String::with_capacity(text.len());
    let attrs = pango::AttrList::new();
    let mut links: Vec<(Range<usize>, &'static str)> = Vec::new();

    if !has_links {
        push_bold_segment_attrs(text, &mut plain, &attrs, colors.bold_fg);
        return RenderedPangoText::Styled {
            plain,
            attrs,
            links,
        };
    }

    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        let prefix = &rest[..open];
        push_bold_segment_attrs(prefix, &mut plain, &attrs, colors.bold_fg);

        let after = &rest[open + 2..];
        let Some(close) = after.find("]]") else {
            push_bold_segment_attrs(&rest[open..], &mut plain, &attrs, colors.bold_fg);
            rest = "";
            break;
        };
        let token = &after[..close];
        let (raw_key, custom_lbl) = match token.split_once('|') {
            Some((k, l)) => (k.trim(), Some(l.trim())),
            None => (token.trim(), None),
        };
        if let Some(canon) = canonical_glossary_key(raw_key) {
            let display = custom_lbl
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| glossary_short_label(canon));
            let start = plain.len();
            plain.push_str(display);
            let end = plain.len();
            if is_interactive(canon) && end > start {
                links.push((start..end, canon));
                let s = start as u32;
                let e = end as u32;

                let mut fg = pango::AttrColor::new_foreground(
                    colors.kw_fg.0,
                    colors.kw_fg.1,
                    colors.kw_fg.2,
                );
                fg.set_start_index(s);
                fg.set_end_index(e);
                attrs.insert(fg);

                let mut ul = pango::AttrInt::new_underline(pango::Underline::Low);
                ul.set_start_index(s);
                ul.set_end_index(e);
                attrs.insert(ul);

                let mut ul_c = pango::AttrColor::new_underline_color(
                    colors.kw_ul.0,
                    colors.kw_ul.1,
                    colors.kw_ul.2,
                );
                ul_c.set_start_index(s);
                ul_c.set_end_index(e);
                attrs.insert(ul_c);

                let mut w = pango::AttrInt::new_weight(pango::Weight::Semibold);
                w.set_start_index(s);
                w.set_end_index(e);
                attrs.insert(w);
            }
        } else {
            let fallback = custom_lbl.filter(|s| !s.is_empty()).unwrap_or(raw_key);
            plain.push_str(fallback);
        }
        rest = &after[close + 2..];
    }
    if !rest.is_empty() {
        push_bold_segment_attrs(rest, &mut plain, &attrs, colors.bold_fg);
    }

    RenderedPangoText::Styled {
        plain,
        attrs,
        links,
    }
}

/// Parsed single phrase line inside a tooltip section: optional custom SVG icon, semantic row
/// CSS class (`.row-*`), and trimmed body text stripped of its leading Unicode symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TooltipPhrase<'a> {
    icon: Option<&'static str>,
    tone_class: &'static str,
    body: &'a str,
}

fn parse_tooltip_phrase_line(raw: &str) -> TooltipPhrase<'_> {
    let trimmed = raw.trim();
    let Some(first) = trimmed.chars().next() else {
        return TooltipPhrase {
            icon: None,
            tone_class: "row-neutral",
            body: "",
        };
    };
    let mapped: Option<(&'static str, &'static str)> = match first {
        '✓' => Some((assets::TIP_CHECK, "row-pos")),
        '⚠' => Some((assets::TIP_WARN, "row-warn")),
        '⏳' => Some((assets::TIP_CLOCK, "row-warn")),
        '✕' | '×' | '✗' => Some((assets::TIP_CROSS, "row-neg")),
        '🛡' => Some((assets::TIP_SHIELD, "row-def")),
        '⚔' => Some((assets::TIP_SWORD, "row-off")),
        '⚒' => Some((assets::TIP_CRAFT, "row-craft")),
        '✦' | '★' | '✧' => Some((assets::TIP_SPARK, "row-craft")),
        '◈' | '⚖' => Some((assets::TIP_VALUE, "row-price")),
        '•' | '·' => Some((assets::TIP_BULLET, "row-neutral")),
        _ => None,
    };
    let Some((icon, tone_class)) = mapped else {
        return TooltipPhrase {
            icon: None,
            tone_class: "row-neutral",
            body: trimmed,
        };
    };
    let mut rest = &trimmed[first.len_utf8()..];
    // Strip optional Unicode emoji variation selector (U+FE0F) after glyphs like 🛡 / ⚔ / ⚠ / ⚒.
    if let Some(after_vs) = rest.strip_prefix('\u{fe0f}') {
        rest = after_vs;
    }
    let body = rest.trim_start();
    if body.is_empty() {
        TooltipPhrase {
            icon: None,
            tone_class: "row-neutral",
            body: trimmed,
        }
    } else {
        TooltipPhrase {
            icon: Some(icon),
            tone_class,
            body,
        }
    }
}

/// Pure-Rust positioning calculator for Wayland layer-shell tooltip windows.
///
/// Returns `(margin_left, margin_top, placed_left)` clamped strictly inside `mon`:
/// - `depth == 0`: opens beside the main HUD card (`6px` gap) — to the LEFT when the HUD's
///   horizontal center is in the right half of `mon`, or to the RIGHT otherwise, vertically
///   aligned near `anchor_y`. Flips side if the preferred side lacks horizontal room.
/// - `depth >= 1`: cascades outward beside the parent tooltip window in `prefer_left` direction
///   (flipping to the opposite side if out of horizontal room), offset `+14px` vertically, and
///   always clamped inside `mon`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_tooltip_position(
    anchor_x: i32,
    anchor_y: i32,
    anchor_w: i32,
    anchor_h: i32,
    host_x: i32,
    host_w: i32,
    tip_w: i32,
    tip_h: i32,
    depth: usize,
    prefer_left: Option<bool>,
    mon: MonitorMetrics,
) -> (i32, i32, bool) {
    let mon_w = mon.width.max(1);
    let mon_h = mon.height.max(1);
    let tw = tip_w.max(1);
    let th = tip_h.max(1);

    let (ref_x, ref_w) = if host_w > 0 {
        (host_x, host_w)
    } else {
        (anchor_x, anchor_w.max(1))
    };

    let min_x = MONITOR_PAD_PX.min((mon_w - tw).max(0));
    let max_x = (mon_w - tw - MONITOR_PAD_PX).max(min_x).max(0);
    let min_y = MONITOR_PAD_PX.min((mon_h - th).max(0));
    let max_y = (mon_h - th - MONITOR_PAD_PX).max(min_y).max(0);

    let want_left = prefer_left.unwrap_or_else(|| ref_x + ref_w / 2 >= mon_w / 2);

    let left_x = ref_x - TOOLTIP_GAP_PX - tw;
    let right_x = ref_x + ref_w + TOOLTIP_GAP_PX;
    let left_fits = left_x >= MONITOR_PAD_PX;
    let right_fits = right_x + tw <= mon_w - MONITOR_PAD_PX;

    let space_left = ref_x.max(0);
    let space_right = (mon_w - (ref_x + ref_w)).max(0);

    let (raw_x, placed_left) = if want_left {
        if left_fits {
            (left_x, true)
        } else if right_fits {
            (right_x, false)
        } else if space_left >= space_right {
            (left_x, true)
        } else {
            (right_x, false)
        }
    } else if right_fits {
        (right_x, false)
    } else if left_fits {
        (left_x, true)
    } else if space_right >= space_left {
        (right_x, false)
    } else {
        (left_x, true)
    };

    let raw_y = if depth == 0 {
        // Align top of tooltip with hovered trigger (falling back gracefully when anchor is near bottom).
        if anchor_h > 0 && anchor_y > max_y {
            anchor_y + anchor_h - th
        } else {
            anchor_y
        }
    } else {
        anchor_y + CASCADE_Y_OFFSET_PX
    };

    (
        raw_x.clamp(min_x, max_x),
        raw_y.clamp(min_y, max_y),
        placed_left,
    )
}

/// Clamps a measured tooltip card width into a clean readable band scaled for `mon`,
/// ensuring long wrapping labels never stretch a card to monitor width (~1,875px).
pub(crate) fn clamp_tooltip_width(natural_w: i32, scale: f64, mon: MonitorMetrics) -> i32 {
    let max_w = scale_px(370, scale, 260).min((mon.width - 24).max(240));
    let min_w = scale_px(250, scale, 220).min(max_w);
    natural_w.clamp(min_w, max_w)
}

/// Resolves the live top-left `(x, y)` of the HUD window for depth-0 tooltip placement.
///
/// Always prefers the shared live `hud_origin` whenever the HUD has been free-dragged
/// (`cfg.pos_x/pos_y` set, Wayland layer-shell `Top+Left` free positioning before `SetPosition`
/// updates `TooltipState.cfg`, or `hud_origin` populated away from `(0, 0)`). For bottom-docked
/// HUDs that have NOT been dragged horizontally away from their docked X edge, recomputes the
/// vertical origin from live `(host_w, host_h)` so dynamic height changes stay aligned.
/// `Copy` snapshot of tooltip layout geometry & Pango colors so opening a tooltip never
/// clones `UiConfig`'s heap Strings.
#[derive(Debug, Clone, Copy)]
struct TooltipGeoSnap {
    width: i32,
    margin_x: i32,
    margin_y: i32,
    pos_x: Option<i32>,
    pos_y: Option<i32>,
    anchor: &'static str,
    colors: TooltipPangoColors,
}

impl TooltipGeoSnap {
    fn from_cfg(cfg: &UiConfig) -> Self {
        let anchor = match cfg.anchor.trim() {
            "top-left" => "top-left",
            "bottom-left" => "bottom-left",
            "bottom-right" => "bottom-right",
            _ => "top-right",
        };
        Self {
            width: cfg.width,
            margin_x: cfg.margin_x,
            margin_y: cfg.margin_y,
            pos_x: cfg.pos_x,
            pos_y: cfg.pos_y,
            anchor,
            colors: eu5_tooltip_pango_colors(cfg),
        }
    }

    fn resolve_live_hud_origin(
        self,
        hud_origin: (i32, i32),
        host_w: i32,
        host_h: i32,
        mon: MonitorMetrics,
        is_layer_free_positioned: bool,
    ) -> (i32, i32) {
        if is_layer_free_positioned || (self.pos_x.is_some() && self.pos_y.is_some()) {
            return hud_origin;
        }
        let docked = if let (Some(x), Some(y)) = (self.pos_x, self.pos_y) {
            clamp_window_pos(x, y, host_w, host_h, mon)
        } else {
            docked_top_left(
                self.anchor,
                self.margin_x,
                self.margin_y,
                host_w,
                host_h,
                mon,
            )
        };
        let is_bottom = self.anchor == "bottom-left" || self.anchor == "bottom-right";
        if is_bottom && (hud_origin.0 - docked.0).abs() <= 4 {
            return docked;
        }
        if hud_origin != (0, 0) || docked == (0, 0) {
            hud_origin
        } else {
            docked
        }
    }
}

#[cfg(test)]
pub(crate) fn resolve_live_hud_origin(
    cfg: &UiConfig,
    hud_origin: (i32, i32),
    host_w: i32,
    host_h: i32,
    mon: MonitorMetrics,
    is_layer_free_positioned: bool,
) -> (i32, i32) {
    TooltipGeoSnap::from_cfg(cfg).resolve_live_hud_origin(
        hud_origin,
        host_w,
        host_h,
        mon,
        is_layer_free_positioned,
    )
}

/// Computes lock-bar progress fraction `0.0..=1.0` from elapsed ms: smooth under GPU renderers
/// and quantized to `LOCK_CAIRO_STEP_MS` (~65 ms) steps under software Cairo.
pub(crate) fn compute_lock_bar_fraction(elapsed_ms: f64, software_cairo: bool) -> f64 {
    if !elapsed_ms.is_finite() || elapsed_ms <= 0.0 {
        return 0.0;
    }
    let dur = LOCK_DURATION_MS as f64;
    if elapsed_ms >= dur {
        return 1.0;
    }
    if software_cairo {
        let snapped = (elapsed_ms / LOCK_CAIRO_STEP_MS).floor() * LOCK_CAIRO_STEP_MS;
        (snapped / dur).clamp(0.0, 1.0)
    } else {
        (elapsed_ms / dur).clamp(0.0, 1.0)
    }
}

/// Pure close-grace depth resolver: returns `Some(from_depth)` to hide, or `None` if all open
/// slots should remain visible. Verifies that a hovered trigger at depth `d` matches
/// `slot_trigger_ids[d]` so a `Dynamic` trigger returning `None` never keeps a stale previous
/// trigger's tooltip pinned open.
pub(crate) fn compute_close_grace_hide_start(
    slot_visible: &[bool; MAX_DEPTH],
    slot_hovered: &[bool; MAX_DEPTH],
    slot_trigger_ids: &[Option<u64>; MAX_DEPTH],
    hovered_trigger_ids: &[Option<u64>; MAX_DEPTH],
) -> Option<usize> {
    let mut keep: Option<usize> = None;
    for d in (0..MAX_DEPTH).rev() {
        if slot_visible[d] && slot_hovered[d] {
            keep = Some(d);
            break;
        }
        if let Some(tid) = hovered_trigger_ids[d] {
            if slot_visible[d] && slot_trigger_ids[d] == Some(tid) {
                keep = Some(d);
                break;
            } else if d > 0 && slot_visible[d - 1] {
                keep = Some(d - 1);
                break;
            }
        }
    }

    match keep {
        None => Some(0),
        Some(k) if k + 1 < MAX_DEPTH => {
            let any_deeper = slot_visible[(k + 1)..MAX_DEPTH].iter().any(|&v| v);
            any_deeper.then_some(k + 1)
        }
        Some(_) => None,
    }
}

/// Hover delay before replacing depth 0 when entering a different root trigger: longer while
/// slot 0 is already locked so briefly grazing another widget en route to the tooltip won't hijack it,
/// and snappier when already browsing unlocked tooltips.
pub(crate) fn root_enter_delay_ms(slot0_visible: bool, slot0_locked: bool) -> u64 {
    if slot0_visible && slot0_locked {
        LOCKED_REPLACE_DELAY_MS
    } else if slot0_visible {
        UNLOCKED_SWITCH_DELAY_MS
    } else {
        SHOW_DELAY_MS
    }
}

/// Close grace delay when leaving a trigger: extended while a depth-0 tooltip is locked so the
/// pointer can leisurely cross a wide HUD card into the open tooltip window.
pub(crate) fn trigger_leave_grace_ms(depth: usize, slot_visible: bool, slot_locked: bool) -> u64 {
    if depth == 0 && slot_visible && slot_locked {
        LOCKED_TRANSIT_GRACE_MS
    } else {
        CLOSE_GRACE_MS
    }
}

fn should_add_hoverable_class(w: &Widget) -> bool {
    !w.is::<Button>()
        && !w.is::<Entry>()
        && !w.has_css_class("header-plate")
        && !w.has_css_class("drag-grip")
        && !w.has_css_class("resize-grip")
        && !w.has_css_class("prop-chip")
}

/// Filters `candidates` to unique keywords not already open in `active_keys[..=depth]`,
/// preventing infinite recursive tooltip cycles (e.g. Armour -> PDR -> Armour).
#[cfg(test)]
pub(crate) fn filter_unvisited_keywords(
    candidates: &[&'static str],
    active_keys: &[Option<&'static str>],
    depth: usize,
) -> Vec<&'static str> {
    let ancestor_end = (depth + 1).min(active_keys.len());
    let ancestors = &active_keys[..ancestor_end];
    let mut out = Vec::with_capacity(candidates.len());
    for &kw in candidates {
        let already_ancestor = ancestors.contains(&Some(kw));
        if !already_ancestor && !out.contains(&kw) {
            out.push(kw);
        }
    }
    out
}

fn find_link_at_byte_index(
    links: &[(Range<usize>, &'static str)],
    inside: bool,
    byte_index: i32,
) -> Option<&'static str> {
    if !inside || byte_index < 0 {
        return None;
    }
    let idx = byte_index as usize;
    links
        .iter()
        .find(|(range, _)| range.contains(&idx))
        .map(|(_, kw)| *kw)
}

fn hit_test_inline_keyword(
    label: &Label,
    links: &[(Range<usize>, &'static str)],
    x: f64,
    y: f64,
) -> Option<&'static str> {
    if links.is_empty() {
        return None;
    }
    let (lx, ly) = label.layout_offsets();
    let px = ((x - lx as f64) * pango::SCALE as f64) as i32;
    let py = ((y - ly as f64) * pango::SCALE as f64) as i32;
    let (inside, index, _trailing) = label.layout().xy_to_index(px, py);
    find_link_at_byte_index(links, inside, index)
}

fn apply_tooltip_monitor(win: &ApplicationWindow, monitor_name: Option<&str>) {
    if !gtk4_layer_shell::is_supported() || !win.is_layer_window() {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let want = monitor_name.map(str::trim).filter(|s| !s.is_empty());
    let found = want.and_then(|want_conn| {
        let monitors = display.monitors();
        for i in 0..monitors.n_items() {
            if let Some(obj) = monitors.item(i)
                && let Ok(mon) = obj.downcast::<gdk::Monitor>()
                && mon
                    .connector()
                    .is_some_and(|c| c.eq_ignore_ascii_case(want_conn))
            {
                return Some(mon);
            }
        }
        None
    });
    if win.monitor().as_ref() != found.as_ref() {
        win.set_monitor(found.as_ref());
    }
}

/// Creates the persistent `lock_pill` with its icon + label once so transitioning from
/// `Locking…` to `Locked` at 450 ms toggles visibility/text/CSS in-place (zero child teardown).
fn create_lock_pill(locked: bool, scale: f64) -> (GtkBox, Image, Label) {
    let pill = GtkBox::new(Orientation::Horizontal, 3);
    pill.add_css_class("eu5-tip-lock-pill");
    pill.set_valign(Align::Start);
    pill.set_halign(Align::End);
    let icon = assets::icon_widget(assets::ICON_LOCK, scale_px(11, scale, 9));
    icon.set_valign(Align::Center);
    icon.set_visible(locked);
    let lbl = Label::new(Some(if locked { "Locked" } else { "Locking…" }));
    lbl.set_valign(Align::Center);
    pill.append(&icon);
    pill.append(&lbl);
    pill.add_css_class(if locked { "locked" } else { "locking" });
    (pill, icon, lbl)
}

fn update_lock_pill_locked(pill: &GtkBox, icon: Option<&Image>, lbl: Option<&Label>) {
    set_css_class(pill, "locking", false);
    set_css_class(pill, "locked", true);
    if let Some(ico) = icon
        && !ico.is_visible()
    {
        ico.set_visible(true);
    }
    if let Some(l) = lbl
        && l.text().as_str() != "Locked"
    {
        l.set_text("Locked");
    }
}

fn disconnect_anchor_guard(guard: Option<(glib::WeakRef<Widget>, glib::SignalHandlerId)>) {
    if let Some((parent_w, sig_id)) = guard
        && let Some(parent) = parent_w.upgrade()
    {
        parent.disconnect(sig_id);
    }
}

fn cleanup_popover(pop: Popover, guard: Option<(glib::WeakRef<Widget>, glib::SignalHandlerId)>) {
    disconnect_anchor_guard(guard);
    pop.popdown();
    pop.set_child(None::<&Widget>);
    if pop.parent().is_some() {
        pop.unparent();
    }
}

struct TooltipSlot {
    layer_win: Option<ApplicationWindow>,
    popover: Option<Popover>,
    anchor_unmap_guard: Option<(glib::WeakRef<Widget>, glib::SignalHandlerId)>,
    visible: bool,
    hovered: bool,
    locked: bool,
    generation: u64,
    trigger_id: Option<u64>,
    active_key: Option<&'static str>,
    title: String,
    origin: (i32, i32),
    size: (i32, i32),
    placed_left: bool,
    active_child_kw: Option<&'static str>,
    anchor_widget: Option<glib::WeakRef<Widget>>,
    card: Option<glib::WeakRef<GtkBox>>,
    lock_bar: Option<glib::WeakRef<ProgressBar>>,
    lock_pill: Option<glib::WeakRef<GtkBox>>,
    lock_icon: Option<glib::WeakRef<Image>>,
    lock_lbl: Option<glib::WeakRef<Label>>,
    footer_lbl: Option<glib::WeakRef<Label>>,
    chip_buttons: Vec<(&'static str, glib::WeakRef<Button>)>,
    lock_tick: Option<gtk4::TickCallbackId>,
    show_timer: Option<glib::SourceId>,
}

impl TooltipSlot {
    fn new() -> Self {
        Self {
            layer_win: None,
            popover: None,
            anchor_unmap_guard: None,
            visible: false,
            hovered: false,
            locked: false,
            generation: 0,
            trigger_id: None,
            active_key: None,
            title: String::new(),
            origin: (0, 0),
            size: (0, 0),
            placed_left: true,
            active_child_kw: None,
            anchor_widget: None,
            card: None,
            lock_bar: None,
            lock_pill: None,
            lock_icon: None,
            lock_lbl: None,
            footer_lbl: None,
            chip_buttons: Vec::new(),
            lock_tick: None,
            show_timer: None,
        }
    }
}

struct TooltipState {
    app: glib::WeakRef<Application>,
    host_win: glib::WeakRef<ApplicationWindow>,
    cfg: UiConfig,
    scale: f64,
    mon: MonitorMetrics,
    hud_origin: Rc<Cell<(i32, i32)>>,
    suppressed: bool,
    slots: [TooltipSlot; MAX_DEPTH],
    hovered_triggers: [Option<(u64, glib::WeakRef<Widget>)>; MAX_DEPTH],
    /// Currently hovered depth-0 trigger payload for the single shared middle-click controller
    /// on `host_win` (avoids attaching a separate `GestureClick` to every HUD widget).
    hovered_root_trigger: Option<Rc<RootTrigger>>,
    close_timer: Option<glib::SourceId>,
    hover_cb: Option<Rc<dyn Fn(bool)>>,
    open_url_cb: Option<Rc<dyn Fn(String)>>,
    last_reported_hovered: bool,
    next_trigger_id: u64,
}

fn prune_dead_hovered_triggers(st: &mut TooltipState) {
    for (idx, entry) in st.hovered_triggers.iter_mut().enumerate() {
        let alive = entry
            .as_ref()
            .is_some_and(|(_, w)| w.upgrade().is_some_and(|widget| widget.is_mapped()));
        if !alive {
            *entry = None;
            if idx == 0 {
                st.hovered_root_trigger = None;
            }
        }
    }
}

impl Drop for TooltipState {
    fn drop(&mut self) {
        if let Some(id) = self.close_timer.take() {
            id.remove();
        }
        for slot in self.slots.iter_mut().rev() {
            if let Some(id) = slot.lock_tick.take() {
                id.remove();
            }
            if let Some(id) = slot.show_timer.take() {
                id.remove();
            }
            if let Some(pop) = slot.popover.take() {
                cleanup_popover(pop, slot.anchor_unmap_guard.take());
            } else {
                disconnect_anchor_guard(slot.anchor_unmap_guard.take());
            }
            if let Some(win) = slot.layer_win.take() {
                win.set_child(None::<&Widget>);
                win.set_visible(false);
                win.destroy();
            }
        }
    }
}

struct BuiltCard {
    card: GtkBox,
    lock_bar: ProgressBar,
    lock_pill: GtkBox,
    lock_icon: Image,
    lock_lbl: Label,
    footer_lbl: Label,
    chip_buttons: Vec<(&'static str, glib::WeakRef<Button>)>,
}

/// Manages the EU5-style multi-depth hover-locking tooltip stack for the PoE 2 HUD.
#[derive(Clone)]
pub(crate) struct TooltipManager {
    inner: Rc<RefCell<TooltipState>>,
}

impl TooltipManager {
    pub(crate) fn new(
        app: &Application,
        host_win: &ApplicationWindow,
        cfg: &UiConfig,
        scale: f64,
        mon: MonitorMetrics,
        hud_origin: Rc<Cell<(i32, i32)>>,
    ) -> Self {
        let mgr = Self {
            inner: Rc::new(RefCell::new(TooltipState {
                app: app.downgrade(),
                host_win: host_win.downgrade(),
                cfg: cfg.clone(),
                scale,
                mon,
                hud_origin,
                suppressed: false,
                slots: std::array::from_fn(|_| TooltipSlot::new()),
                hovered_triggers: std::array::from_fn(|_| None),
                hovered_root_trigger: None,
                close_timer: None,
                hover_cb: None,
                open_url_cb: None,
                last_reported_hovered: false,
                next_trigger_id: 1,
            })),
        };

        // One shared button-2 (middle-click) instant-lock gesture on `host_win` replaces
        // allocating a separate `GestureClick` + closure on every tooltipped HUD widget.
        let click = GestureClick::new();
        click.set_button(gdk::BUTTON_MIDDLE);
        {
            let mgr_w = Rc::downgrade(&mgr.inner);
            click.connect_pressed(move |_, _, _, _| {
                let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                    return;
                };
                let target = {
                    let Ok(st) = mgr.inner.try_borrow() else {
                        return;
                    };
                    if st.suppressed {
                        return;
                    }
                    let widget = st.hovered_triggers[0]
                        .as_ref()
                        .and_then(|(_, w)| w.upgrade());
                    let trigger = st.hovered_root_trigger.clone();
                    widget.zip(trigger)
                };
                if let Some((widget, trigger)) = target {
                    mgr.on_root_trigger_middle_click(widget, trigger);
                }
            });
        }
        host_win.add_controller(click);

        mgr
    }

    fn from_weak(w: &Weak<RefCell<TooltipState>>) -> Option<Self> {
        w.upgrade().map(|inner| Self { inner })
    }

    /// Registers a callback invoked whenever pointer hover over the tooltip stack toggles
    /// (`true` when entering any open tooltip card, `false` once all cards are left/hidden).
    pub(crate) fn set_hover_callback(&self, cb: impl Fn(bool) + 'static) {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.hover_cb = Some(Rc::new(cb));
        }
    }

    /// Registers a callback invoked when the user clicks the `↗ PoE 2 Wiki`, `↗ Wiki`, or `↗ Forum` button inside a tooltip.
    pub(crate) fn set_open_url_callback(&self, cb: Rc<dyn Fn(String)>) {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.open_url_cb = Some(cb);
        }
    }

    /// Updates UI config, effective scale, and active monitor metrics (called on config reload,
    /// resize, or monitor switch). Only walks tooltip windows when pinned monitor changes.
    pub(crate) fn update_context(&self, cfg: &UiConfig, scale: f64, mon: MonitorMetrics) {
        let wins: Vec<ApplicationWindow> = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            let monitor_changed = st.cfg.monitor != cfg.monitor;
            st.cfg = cfg.clone();
            st.scale = scale;
            st.mon = mon;
            if monitor_changed {
                st.slots
                    .iter()
                    .filter_map(|s| s.layer_win.clone())
                    .collect()
            } else {
                Vec::new()
            }
        };
        for win in wins {
            apply_tooltip_monitor(&win, cfg.monitor.as_deref());
        }
    }

    /// Suppresses tooltips (and hides all open cards immediately) while dragging or resizing the HUD.
    pub(crate) fn set_suppressed(&self, suppressed: bool) {
        {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            st.suppressed = suppressed;
        }
        if suppressed {
            self.hide_all();
        }
    }

    /// Hides every tooltip depth `0..MAX_DEPTH`, cancels all pending timers, and resets hover state.
    pub(crate) fn hide_all(&self) {
        self.hide_from(0, true);
    }

    /// Returns `true` while the pointer is hovering any visible tooltip card in the stack.
    /// Also prunes any zombie `hovered_triggers` whose widgets have been unmapped or destroyed.
    pub(crate) fn is_any_hovered(&self) -> bool {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            prune_dead_hovered_triggers(&mut st);
            return st.slots.iter().any(|s| s.visible && s.hovered);
        }
        self.inner
            .try_borrow()
            .is_ok_and(|st| st.slots.iter().any(|s| s.visible && s.hovered))
    }

    /// Attaches a static [`RichTooltip`] to `widget` (adds `.eu5-hoverable` on non-control
    /// containers, binds hover delay + middle-click instant-lock without interfering with
    /// left-click button behavior).
    pub(crate) fn attach(&self, widget: &impl IsA<Widget>, tip: RichTooltip) {
        self.attach_source(widget.as_ref(), TooltipSource::Static(tip));
    }

    /// Attaches a zero-capture lazy tooltip builder (`fn() -> RichTooltip`) that constructs
    /// `RichTooltip` only if the user actually hovers or middle-clicks `widget`.
    #[allow(dead_code)]
    pub(crate) fn attach_lazy(&self, widget: &impl IsA<Widget>, f: fn() -> RichTooltip) {
        self.attach_source(widget.as_ref(), TooltipSource::LazyFn(f));
    }

    /// Attaches a zero-capture keyed lazy tooltip builder (`fn(&'static str) -> RichTooltip`)
    /// so static glossary/control/column tooltips allocate zero Strings until hovered.
    pub(crate) fn attach_lazy_key(
        &self,
        widget: &impl IsA<Widget>,
        f: fn(&'static str) -> RichTooltip,
        key: &'static str,
    ) {
        self.attach_source(widget.as_ref(), TooltipSource::LazyKey(f, key));
    }

    /// Attaches a dynamically built [`RichTooltip`] to `widget`, calling `builder()` on hover or
    /// middle-click so live HUD widgets always reflect up-to-date state.
    pub(crate) fn attach_dynamic(
        &self,
        widget: &impl IsA<Widget>,
        builder: impl Fn() -> Option<RichTooltip> + 'static,
    ) {
        self.attach_source(widget.as_ref(), TooltipSource::Dynamic(Box::new(builder)));
    }

    fn next_trigger_id(&self) -> u64 {
        let mut st = self.inner.borrow_mut();
        let id = st.next_trigger_id;
        st.next_trigger_id = st.next_trigger_id.wrapping_add(1).max(1);
        id
    }

    fn attach_source(&self, w: &Widget, source: TooltipSource) {
        if should_add_hoverable_class(w) {
            w.add_css_class("eu5-hoverable");
        }

        let trigger_id = self.next_trigger_id();
        let mgr_w = Rc::downgrade(&self.inner);
        let trigger = Rc::new(RootTrigger {
            mgr: mgr_w.clone(),
            trigger_id,
            source,
        });

        let motion = EventControllerMotion::new();
        {
            let trig = trigger;
            motion.connect_enter(move |ctrl, _, _| {
                if let Some(mgr) = TooltipManager::from_weak(&trig.mgr)
                    && let Some(widget) = ctrl.widget()
                {
                    mgr.on_root_trigger_enter(widget, Rc::clone(&trig));
                }
            });
        }
        {
            motion.connect_leave(move |_| {
                if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                    mgr.on_trigger_leave(0, trigger_id);
                }
            });
        }
        w.add_controller(motion);
    }

    fn is_slot_open(&self, depth: usize) -> bool {
        depth < MAX_DEPTH
            && self
                .inner
                .try_borrow()
                .is_ok_and(|st| !st.suppressed && st.slots[depth].visible)
    }

    fn cancel_close_timer(&self) {
        let timer = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            st.close_timer.take()
        };
        if let Some(id) = timer {
            id.remove();
        }
    }

    fn sync_hover_callback(&self) {
        let call = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            let now = st.slots.iter().any(|s| s.visible && s.hovered);
            if now != st.last_reported_hovered {
                st.last_reported_hovered = now;
                st.hover_cb.clone().map(|cb| (cb, now))
            } else {
                None
            }
        };
        if let Some((cb, hovered)) = call {
            cb(hovered);
        }
    }

    fn on_root_trigger_enter(&self, widget: Widget, trigger: Rc<RootTrigger>) {
        let trigger_id = trigger.trigger_id;
        let (old_show, old_close, old_lock_tick, already_showing, should_start_lock, delay_ms) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if st.suppressed {
                return;
            }
            st.hovered_triggers[0] = Some((trigger_id, widget.downgrade()));
            st.hovered_root_trigger = Some(Rc::clone(&trigger));
            let old_close = st.close_timer.take();
            let old_show = st.slots[0].show_timer.take();
            let already = st.slots[0].visible && st.slots[0].trigger_id == Some(trigger_id);
            let old_lock_tick =
                if !already && st.slots[0].visible && !st.slots[0].locked && !st.slots[0].hovered {
                    st.slots[0].lock_tick.take()
                } else {
                    None
                };
            let need_lock = already && !st.slots[0].locked && st.slots[0].lock_tick.is_none();
            let slot_gen = st.slots[0].generation;
            let delay_ms = root_enter_delay_ms(st.slots[0].visible, st.slots[0].locked);
            (
                old_show,
                old_close,
                old_lock_tick,
                already,
                need_lock.then_some(slot_gen),
                delay_ms,
            )
        };

        if let Some(id) = old_close {
            id.remove();
        }
        if let Some(id) = old_show {
            id.remove();
        }
        if let Some(id) = old_lock_tick {
            id.remove();
        }
        if already_showing {
            if let Some(slot_gen) = should_start_lock {
                self.start_lock_timer(0, slot_gen);
            }
            return;
        }

        let mgr_w = Rc::downgrade(&self.inner);
        let w_weak = widget.downgrade();
        let source_id = glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
            let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                return;
            };
            let should_open = {
                let Ok(mut st) = mgr.inner.try_borrow_mut() else {
                    return;
                };
                st.slots[0].show_timer = None;
                !st.suppressed
                    && st.hovered_triggers[0]
                        .as_ref()
                        .is_some_and(|(id, _)| *id == trigger_id)
            };
            if !should_open {
                return;
            }
            let Some(w) = w_weak.upgrade() else {
                return;
            };
            if w.root().is_none() || !w.is_mapped() {
                return;
            }
            // Static tooltips pass by reference with zero deep-clone; lazy/dynamic builders run
            // completely outside RefCell borrow!
            match &trigger.source {
                TooltipSource::Static(tip) => {
                    mgr.open_slot(0, trigger_id, None, tip, w, false);
                }
                TooltipSource::LazyFn(f) => {
                    let tip = f();
                    mgr.open_slot(0, trigger_id, None, &tip, w, false);
                }
                TooltipSource::LazyKey(f, key) => {
                    let tip = f(key);
                    mgr.open_slot(0, trigger_id, None, &tip, w, false);
                }
                TooltipSource::Dynamic(builder) => {
                    if let Some(tip) = builder() {
                        mgr.open_slot(0, trigger_id, None, &tip, w, false);
                    } else {
                        // Dynamic trigger has no tooltip right now: close any stale previous
                        // trigger's open tooltip cleanly.
                        mgr.schedule_close_grace(CLOSE_GRACE_MS);
                    }
                }
            }
        });

        let stale = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                source_id.remove();
                return;
            };
            if st.suppressed
                || !st.hovered_triggers[0]
                    .as_ref()
                    .is_some_and(|(id, _)| *id == trigger_id)
            {
                Some(source_id)
            } else {
                st.slots[0].show_timer.replace(source_id)
            }
        };
        if let Some(id) = stale {
            id.remove();
        }
    }

    fn on_root_trigger_middle_click(&self, widget: Widget, trigger: Rc<RootTrigger>) {
        let trigger_id = trigger.trigger_id;
        let (already_showing, old_show, old_close) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if st.suppressed {
                return;
            }
            let old_show = st.slots[0].show_timer.take();
            let old_close = st.close_timer.take();
            let already = st.slots[0].visible && st.slots[0].trigger_id == Some(trigger_id);
            (already, old_show, old_close)
        };
        if let Some(id) = old_show {
            id.remove();
        }
        if let Some(id) = old_close {
            id.remove();
        }
        if already_showing {
            self.lock_slot(0);
            return;
        }
        if widget.root().is_none() {
            return;
        }
        match &trigger.source {
            TooltipSource::Static(tip) => {
                self.open_slot(0, trigger_id, None, tip, widget, true);
            }
            TooltipSource::LazyFn(f) => {
                let tip = f();
                self.open_slot(0, trigger_id, None, &tip, widget, true);
            }
            TooltipSource::LazyKey(f, key) => {
                let tip = f(key);
                self.open_slot(0, trigger_id, None, &tip, widget, true);
            }
            TooltipSource::Dynamic(builder) => {
                if let Some(tip) = builder() {
                    self.open_slot(0, trigger_id, None, &tip, widget, true);
                } else {
                    self.schedule_close_grace(CLOSE_GRACE_MS);
                }
            }
        }
    }

    fn schedule_nested_keyword(
        &self,
        depth: usize,
        trigger_id: u64,
        kw: &'static str,
        anchor_widget: Widget,
        immediate_lock: bool,
    ) {
        if depth == 0 || depth >= MAX_DEPTH {
            return;
        }
        if immediate_lock {
            self.open_nested_keyword_now(depth, trigger_id, kw, anchor_widget, true);
            return;
        }

        let (old_show, old_close, already_showing, need_lock_gen) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if st.suppressed || !st.slots[depth - 1].visible {
                return;
            }
            // Cycle guard: never re-open an ancestor keyword.
            if st.slots[..depth].iter().any(|s| s.active_key == Some(kw)) {
                return;
            }
            st.hovered_triggers[depth] = Some((trigger_id, anchor_widget.downgrade()));
            let old_close = st.close_timer.take();
            let old_show = st.slots[depth].show_timer.take();
            let already = st.slots[depth].visible && st.slots[depth].active_key == Some(kw);
            let need_lock =
                already && !st.slots[depth].locked && st.slots[depth].lock_tick.is_none();
            let slot_gen = st.slots[depth].generation;
            (old_show, old_close, already, need_lock.then_some(slot_gen))
        };

        if let Some(id) = old_close {
            id.remove();
        }
        if let Some(id) = old_show {
            id.remove();
        }

        self.set_parent_active_chip(depth - 1, Some(kw));

        if already_showing {
            if let Some(slot_gen) = need_lock_gen {
                self.start_lock_timer(depth, slot_gen);
            }
            return;
        }

        let mgr_w = Rc::downgrade(&self.inner);
        let w_weak = anchor_widget.downgrade();
        let source_id =
            glib::timeout_add_local_once(Duration::from_millis(NESTED_DELAY_MS), move || {
                let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                    return;
                };
                let should_open = {
                    let Ok(mut st) = mgr.inner.try_borrow_mut() else {
                        return;
                    };
                    st.slots[depth].show_timer = None;
                    !st.suppressed
                        && st.slots[depth - 1].visible
                        && st.hovered_triggers[depth]
                            .as_ref()
                            .is_some_and(|(id, _)| *id == trigger_id)
                };
                if !should_open {
                    return;
                }
                let Some(w) = w_weak.upgrade() else {
                    return;
                };
                if w.root().is_none() || !w.is_mapped() {
                    return;
                }
                if let Some(tip) = glossary_tooltip(kw) {
                    mgr.open_slot(depth, trigger_id, Some(kw), &tip, w, false);
                }
            });

        let stale = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                source_id.remove();
                return;
            };
            if st.suppressed
                || !st.hovered_triggers[depth]
                    .as_ref()
                    .is_some_and(|(id, _)| *id == trigger_id)
            {
                Some(source_id)
            } else {
                st.slots[depth].show_timer.replace(source_id)
            }
        };
        if let Some(id) = stale {
            id.remove();
        }
    }

    fn open_nested_keyword_now(
        &self,
        depth: usize,
        trigger_id: u64,
        kw: &'static str,
        anchor_widget: Widget,
        start_locked: bool,
    ) {
        if depth == 0 || depth >= MAX_DEPTH || anchor_widget.root().is_none() {
            return;
        }
        let (old_show, old_close, already_showing) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if st.suppressed || !st.slots[depth - 1].visible {
                return;
            }
            if st.slots[..depth].iter().any(|s| s.active_key == Some(kw)) {
                return;
            }
            st.hovered_triggers[depth] = Some((trigger_id, anchor_widget.downgrade()));
            let old_show = st.slots[depth].show_timer.take();
            let old_close = st.close_timer.take();
            let already = st.slots[depth].visible && st.slots[depth].active_key == Some(kw);
            (old_show, old_close, already)
        };
        if let Some(id) = old_show {
            id.remove();
        }
        if let Some(id) = old_close {
            id.remove();
        }
        self.set_parent_active_chip(depth - 1, Some(kw));
        if already_showing {
            if start_locked {
                for ancestor in 0..=depth {
                    self.lock_slot(ancestor);
                }
            }
            return;
        }
        if let Some(tip) = glossary_tooltip(kw) {
            self.open_slot(
                depth,
                trigger_id,
                Some(kw),
                &tip,
                anchor_widget,
                start_locked,
            );
        }
    }

    fn on_trigger_leave(&self, depth: usize, trigger_id: u64) {
        if depth >= MAX_DEPTH {
            return;
        }
        let (old_show, old_lock_tick, should_schedule_close, grace_ms, restore_parent_chip) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if !st.hovered_triggers[depth]
                .as_ref()
                .is_some_and(|(id, _)| *id == trigger_id)
            {
                return;
            }
            st.hovered_triggers[depth] = None;
            if depth == 0 {
                st.hovered_root_trigger = None;
            }
            let old_show = st.slots[depth].show_timer.take();
            // Cancel lock progress when leaving an unlocked trigger whose card is not hovered so
            // it never flashes gold `Locked` unattended during close grace.
            let old_lock_tick =
                if st.slots[depth].visible && !st.slots[depth].locked && !st.slots[depth].hovered {
                    st.slots[depth].lock_tick.take()
                } else {
                    None
                };
            let any_visible = st.slots.iter().any(|s| s.visible);
            let grace_ms =
                trigger_leave_grace_ms(depth, st.slots[depth].visible, st.slots[depth].locked);
            // On aborted `<120ms` nested chip hover (`depth > 0`), restore parent chip highlight
            // to whichever keyword is actually open at `depth` (or `None` if closed).
            let restore_chip = if depth > 0 {
                Some(if st.slots[depth].visible {
                    st.slots[depth].active_key
                } else {
                    None
                })
            } else {
                None
            };
            (old_show, old_lock_tick, any_visible, grace_ms, restore_chip)
        };
        if let Some(id) = old_show {
            id.remove();
        }
        if let Some(id) = old_lock_tick {
            id.remove();
        }
        if let Some(target_kw) = restore_parent_chip {
            self.set_parent_active_chip(depth - 1, target_kw);
        }
        if should_schedule_close {
            self.schedule_close_grace(grace_ms);
        }
    }

    fn on_slot_enter(&self, depth: usize) {
        if depth >= MAX_DEPTH {
            return;
        }
        let (old_close, cancelled_shows, need_lock_gen, restore_parent_chip) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if !st.slots[depth].visible {
                return;
            }
            st.slots[depth].hovered = true;
            let old_close = st.close_timer.take();
            // Moving diagonally from HUD -> tooltip 0 (or tooltip 0 -> tooltip 1) may brush another
            // trigger on the way; cancel pending shows at 0..=depth so the destination isn't hijacked!
            let mut shows: [Option<glib::SourceId>; MAX_DEPTH] = std::array::from_fn(|_| None);
            for (dst, s) in shows.iter_mut().zip(st.slots[..=depth].iter_mut()) {
                *dst = s.show_timer.take();
            }
            let need_lock = !st.slots[depth].locked && st.slots[depth].lock_tick.is_none();
            let slot_gen = st.slots[depth].generation;
            let restore_chip = (depth > 0).then_some(st.slots[depth].active_key);
            (
                old_close,
                shows,
                need_lock.then_some(slot_gen),
                restore_chip,
            )
        };

        if let Some(id) = old_close {
            id.remove();
        }
        for id in cancelled_shows.into_iter().flatten() {
            id.remove();
        }
        if let Some(target_kw) = restore_parent_chip {
            self.set_parent_active_chip(depth - 1, target_kw);
        }
        if let Some(slot_gen) = need_lock_gen {
            self.start_lock_timer(depth, slot_gen);
        }

        // If deeper child tooltips exist while pointer came back to this ancestor, schedule grace check
        // so unhovered children collapse smoothly after CLOSE_GRACE_MS unless re-entered.
        let has_deeper = self.inner.try_borrow().is_ok_and(|st| {
            ((depth + 1)..MAX_DEPTH).any(|d| st.slots[d].visible && !st.slots[d].hovered)
        });
        if has_deeper {
            self.schedule_close_grace(CLOSE_GRACE_MS);
        }

        self.sync_hover_callback();
    }

    fn on_slot_leave(&self, depth: usize) {
        if depth >= MAX_DEPTH {
            return;
        }
        let (any_visible, old_lock_tick) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            st.slots[depth].hovered = false;
            let trigger_still_hovered = st.hovered_triggers[depth]
                .as_ref()
                .is_some_and(|(tid, _)| st.slots[depth].trigger_id == Some(*tid));
            let old_lock_tick = if !st.slots[depth].locked && !trigger_still_hovered {
                st.slots[depth].lock_tick.take()
            } else {
                None
            };
            (st.slots.iter().any(|s| s.visible), old_lock_tick)
        };
        if let Some(id) = old_lock_tick {
            id.remove();
        }
        self.sync_hover_callback();
        if any_visible {
            self.schedule_close_grace(CLOSE_GRACE_MS);
        }
    }

    fn schedule_close_grace(&self, grace_ms: u64) {
        let old = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            st.close_timer.take()
        };
        if let Some(id) = old {
            id.remove();
        }

        let mgr_w = Rc::downgrade(&self.inner);
        let source_id = glib::timeout_add_local_once(Duration::from_millis(grace_ms), move || {
            let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                return;
            };
            let hide_start: Option<usize> = {
                let Ok(mut st) = mgr.inner.try_borrow_mut() else {
                    return;
                };
                st.close_timer = None;
                prune_dead_hovered_triggers(&mut st);

                let slot_visible = std::array::from_fn(|d| st.slots[d].visible);
                let slot_hovered = std::array::from_fn(|d| st.slots[d].hovered);
                let slot_trigger_ids = std::array::from_fn(|d| st.slots[d].trigger_id);
                let hovered_trigger_ids =
                    std::array::from_fn(|d| st.hovered_triggers[d].as_ref().map(|(tid, _)| *tid));
                compute_close_grace_hide_start(
                    &slot_visible,
                    &slot_hovered,
                    &slot_trigger_ids,
                    &hovered_trigger_ids,
                )
            };

            if let Some(from_depth) = hide_start {
                mgr.hide_from(from_depth, false);
            }
        });

        let stale = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                source_id.remove();
                return;
            };
            st.close_timer.replace(source_id)
        };
        if let Some(id) = stale {
            id.remove();
        }
    }

    fn set_parent_active_chip(&self, parent_depth: usize, kw: Option<&'static str>) {
        if parent_depth >= MAX_DEPTH {
            return;
        }
        let buttons: Vec<(&'static str, glib::WeakRef<Button>)> = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if st.slots[parent_depth].active_child_kw == kw {
                return;
            }
            st.slots[parent_depth].active_child_kw = kw;
            if st.slots[parent_depth].chip_buttons.is_empty() {
                return;
            }
            st.slots[parent_depth].chip_buttons.clone()
        };
        for (chip_kw, btn_w) in buttons {
            if let Some(btn) = btn_w.upgrade() {
                if kw == Some(chip_kw) {
                    btn.add_css_class("eu5-kw-active");
                } else {
                    btn.remove_css_class("eu5-kw-active");
                }
            }
        }
    }

    fn start_lock_timer(&self, depth: usize, expected_gen: u64) {
        if depth >= MAX_DEPTH {
            return;
        }
        let (tick_target, initial_frac) = {
            let Ok(st) = self.inner.try_borrow() else {
                return;
            };
            let slot = &st.slots[depth];
            if !slot.visible || slot.generation != expected_gen || slot.locked {
                return;
            }
            let target = slot
                .layer_win
                .as_ref()
                .map(|w| w.clone().upcast::<Widget>())
                .or_else(|| slot.popover.as_ref().map(|p| p.clone().upcast::<Widget>()))
                .or_else(|| {
                    slot.lock_bar
                        .as_ref()
                        .and_then(|w| w.upgrade())
                        .map(|b| b.upcast::<Widget>())
                });
            let init_f = slot
                .lock_bar
                .as_ref()
                .and_then(|w| w.upgrade())
                .map(|b| b.fraction())
                .unwrap_or(0.0);
            (target, init_f)
        };
        let Some(tick_target) = tick_target else {
            return;
        };

        let started = Instant::now();
        let software_cairo = is_software_cairo_renderer();
        let last_frac = Cell::new(initial_frac);
        let mgr_w = Rc::downgrade(&self.inner);
        let tick_id = tick_target.add_tick_callback(move |_w, _clock| {
            let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                return glib::ControlFlow::Break;
            };
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            let frac = compute_lock_bar_fraction(elapsed_ms, software_cairo);

            let bar_w: Option<glib::WeakRef<ProgressBar>> = {
                let Ok(mut st) = mgr.inner.try_borrow_mut() else {
                    return glib::ControlFlow::Continue;
                };
                let slot = &mut st.slots[depth];
                if !slot.visible || slot.generation != expected_gen || slot.locked {
                    slot.lock_tick = None;
                    return glib::ControlFlow::Break;
                }
                if frac >= 1.0 {
                    slot.lock_tick = None;
                }
                slot.lock_bar.clone()
            };

            if frac >= 1.0 {
                mgr.lock_slot(depth);
                glib::ControlFlow::Break
            } else {
                if (frac - last_frac.get()).abs() > 0.004 {
                    last_frac.set(frac);
                    if let Some(bar) = bar_w.and_then(|w| w.upgrade()) {
                        bar.set_fraction(frac);
                    }
                }
                glib::ControlFlow::Continue
            }
        });

        let old = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                tick_id.remove();
                return;
            };
            let slot = &mut st.slots[depth];
            if !slot.visible || slot.generation != expected_gen || slot.locked {
                Some(tick_id)
            } else {
                slot.lock_tick.replace(tick_id)
            }
        };
        if let Some(id) = old {
            id.remove();
        }
    }

    fn lock_slot(&self, depth: usize) {
        if depth >= MAX_DEPTH {
            return;
        }
        let (old_tick, card_w, bar_w, pill_w, ico_w, lbl_w, footer_w) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            let slot = &mut st.slots[depth];
            if !slot.visible {
                return;
            }
            let was_locked = slot.locked;
            slot.locked = true;
            let old_tick = slot.lock_tick.take();
            if was_locked {
                (old_tick, None, None, None, None, None, None)
            } else {
                (
                    old_tick,
                    slot.card.clone(),
                    slot.lock_bar.clone(),
                    slot.lock_pill.clone(),
                    slot.lock_icon.clone(),
                    slot.lock_lbl.clone(),
                    slot.footer_lbl.clone(),
                )
            }
        };

        if let Some(id) = old_tick {
            id.remove();
        }
        if let Some(card) = card_w.and_then(|w| w.upgrade()) {
            card.add_css_class("eu5-locked");
        }
        if let Some(bar) = bar_w.and_then(|w| w.upgrade()) {
            bar.add_css_class("eu5-locked");
            bar.set_fraction(1.0);
        }
        if let Some(pill) = pill_w.and_then(|w| w.upgrade()) {
            let ico = ico_w.and_then(|w| w.upgrade());
            let lbl = lbl_w.and_then(|w| w.upgrade());
            update_lock_pill_locked(&pill, ico.as_ref(), lbl.as_ref());
        }
        if let Some(footer) = footer_w.and_then(|w| w.upgrade()) {
            footer.set_text(if depth + 1 >= MAX_DEPTH {
                FOOTER_MAX_DEPTH
            } else {
                FOOTER_LOCKED
            });
        }
    }

    fn hide_from(&self, from_depth: usize, clear_triggers: bool) {
        if from_depth >= MAX_DEPTH {
            return;
        }

        // Fast-path: `hide_all()` is called on every HUD redraw even when nothing is open.
        // Avoid cloning cached layer windows or invoking GTK FFI when already completely idle.
        {
            let Ok(st) = self.inner.try_borrow() else {
                return;
            };
            let has_close = from_depth == 0 && st.close_timer.is_some();
            let has_parent_chip =
                from_depth > 0 && st.slots[from_depth - 1].active_child_kw.is_some();
            let any_active = has_close
                || has_parent_chip
                || st.last_reported_hovered
                || (from_depth..MAX_DEPTH).any(|d| {
                    let s = &st.slots[d];
                    s.visible
                        || s.hovered
                        || s.lock_tick.is_some()
                        || s.show_timer.is_some()
                        || s.popover.is_some()
                        || s.anchor_unmap_guard.is_some()
                        || s.anchor_widget.is_some()
                        || ((clear_triggers || d > 0) && st.hovered_triggers[d].is_some())
                });
            if !any_active {
                return;
            }
        }

        let mut timers: Vec<glib::SourceId> = Vec::new();
        let mut lock_ticks: Vec<gtk4::TickCallbackId> = Vec::new();
        let mut wins: Vec<ApplicationWindow> = Vec::new();
        #[allow(clippy::type_complexity)]
        let mut pops: Vec<(
            Popover,
            Option<(glib::WeakRef<Widget>, glib::SignalHandlerId)>,
        )> = Vec::new();
        let mut guards: Vec<(glib::WeakRef<Widget>, glib::SignalHandlerId)> = Vec::new();
        let mut anchors_to_unhighlight: Vec<glib::WeakRef<Widget>> = Vec::new();
        let mut parent_chips_to_clear: Vec<glib::WeakRef<Button>> = Vec::new();

        {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if from_depth == 0
                && let Some(id) = st.close_timer.take()
            {
                timers.push(id);
            }
            if from_depth > 0 {
                st.slots[from_depth - 1].active_child_kw = None;
                parent_chips_to_clear.extend(
                    st.slots[from_depth - 1]
                        .chip_buttons
                        .iter()
                        .map(|(_, w)| w.clone()),
                );
            }

            // Clean up deepest-first so nested Popovers always unparent before parent cards drop!
            for d in (from_depth..MAX_DEPTH).rev() {
                if clear_triggers || d > 0 {
                    st.hovered_triggers[d] = None;
                    if d == 0 {
                        st.hovered_root_trigger = None;
                    }
                }
                let slot = &mut st.slots[d];
                let was_visible = slot.visible;
                slot.generation = slot.generation.wrapping_add(1);
                slot.visible = false;
                slot.hovered = false;
                slot.locked = false;
                slot.trigger_id = None;
                slot.active_key = None;
                slot.title.clear();
                slot.active_child_kw = None;
                slot.card = None;
                slot.lock_bar = None;
                slot.lock_pill = None;
                slot.lock_icon = None;
                slot.lock_lbl = None;
                slot.footer_lbl = None;
                slot.chip_buttons.clear();
                if d == 0
                    && let Some(aw) = slot.anchor_widget.take()
                {
                    anchors_to_unhighlight.push(aw);
                } else {
                    slot.anchor_widget = None;
                }
                if let Some(id) = slot.lock_tick.take() {
                    lock_ticks.push(id);
                }
                if let Some(id) = slot.show_timer.take() {
                    timers.push(id);
                }
                if let Some(pop) = slot.popover.take() {
                    pops.push((pop, slot.anchor_unmap_guard.take()));
                } else if let Some(guard) = slot.anchor_unmap_guard.take() {
                    guards.push(guard);
                }
                if was_visible && let Some(ref win) = slot.layer_win {
                    wins.push(win.clone());
                }
            }
        }

        for id in timers {
            id.remove();
        }
        for id in lock_ticks {
            id.remove();
        }
        for guard in guards {
            disconnect_anchor_guard(Some(guard));
        }
        for (pop, guard) in pops {
            cleanup_popover(pop, guard);
        }
        for win in wins {
            win.set_visible(false);
            win.set_child(None::<&Widget>);
        }
        for aw in anchors_to_unhighlight {
            if let Some(w) = aw.upgrade() {
                w.remove_css_class("eu5-kw-active");
            }
        }
        for btn_w in parent_chips_to_clear {
            if let Some(btn) = btn_w.upgrade() {
                btn.remove_css_class("eu5-kw-active");
            }
        }

        self.sync_hover_callback();
    }

    #[allow(clippy::too_many_arguments)]
    fn build_card(
        &self,
        depth: usize,
        tip: &RichTooltip,
        start_locked: bool,
        colors: TooltipPangoColors,
        scale: f64,
        active_keys: &[Option<&'static str>; MAX_DEPTH],
        breadcrumb: &str,
    ) -> BuiltCard {
        let ancestor_end = (depth + 1).min(active_keys.len());
        let ancestors = &active_keys[..ancestor_end];
        let allow_nested = depth + 1 < MAX_DEPTH;

        let apply_rich_label =
            |lbl: &Label, text: &str| match render_tooltip_pango_attrs(text, colors, |key| {
                allow_nested && !ancestors.contains(&Some(key))
            }) {
                RenderedPangoText::Plain => lbl.set_text(text),
                RenderedPangoText::Styled {
                    plain,
                    attrs,
                    links,
                } => {
                    lbl.set_text(&plain);
                    lbl.set_attributes(Some(&attrs));
                    if !links.is_empty() && allow_nested {
                        attach_inline_keyword_hover(lbl, links, depth, self.clone());
                    }
                }
            };

        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("eu5-tip-card");
        card.add_css_class(DEPTH_CSS_CLASSES[depth.min(MAX_DEPTH - 1)]);
        if start_locked {
            card.add_css_class("eu5-locked");
        }

        let lock_bar = ProgressBar::new();
        lock_bar.add_css_class("eu5-lock-bar");
        lock_bar.set_hexpand(true);
        if start_locked {
            lock_bar.add_css_class("eu5-locked");
            lock_bar.set_fraction(1.0);
        } else {
            lock_bar.set_fraction(0.0);
        }
        card.append(&lock_bar);

        let body = GtkBox::new(Orientation::Vertical, 4);
        body.add_css_class("eu5-tip-body");
        card.append(&body);

        if depth >= 1 && !breadcrumb.is_empty() {
            let bc_lbl = Label::new(Some(breadcrumb));
            bc_lbl.add_css_class("eu5-breadcrumb");
            bc_lbl.set_xalign(0.0);
            bc_lbl.set_wrap(true);
            bc_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            bc_lbl.set_max_width_chars(MAX_LABEL_WIDTH_CHARS);
            body.append(&bc_lbl);
        }

        // Header row: bespoke 32px PoE 2 medallion beside Title + Lock pill (and optional subtle badge underneath).
        let hdr_row = GtkBox::new(Orientation::Horizontal, 9);
        hdr_row.add_css_class("eu5-tip-hdr-row");

        let emblem_name = assets::tooltip_emblem_for(tip.category, &tip.title);
        let emblem = assets::emblem_widget(emblem_name, scale_px(32, scale, 26));
        emblem.set_valign(Align::Center);
        hdr_row.append(&emblem);

        let hdr = GtkBox::new(Orientation::Vertical, 3);
        hdr.add_css_class("eu5-tip-hdr");
        hdr.set_hexpand(true);
        hdr.set_valign(Align::Center);

        let title_row = GtkBox::new(Orientation::Horizontal, 6);
        let title_lbl = Label::new(Some(&tip.title));
        title_lbl.add_css_class("eu5-tip-title");
        title_lbl.set_wrap(true);
        title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        title_lbl.set_max_width_chars(26);
        title_lbl.set_hexpand(true);
        title_lbl.set_xalign(0.0);
        title_lbl.set_valign(Align::Center);
        title_row.append(&title_lbl);

        let (lock_pill, lock_icon, lock_lbl) = create_lock_pill(start_locked, scale);
        title_row.append(&lock_pill);
        hdr.append(&title_row);

        if let Some(badge) = tip
            .badge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let badge_lbl = Label::new(Some(badge));
            badge_lbl.add_css_class("eu5-tip-badge");
            if badge.chars().count() > 28 {
                badge_lbl.set_ellipsize(pango::EllipsizeMode::End);
                badge_lbl.set_max_width_chars(28);
            }
            badge_lbl.set_hexpand(false);
            badge_lbl.set_halign(Align::Start);
            badge_lbl.set_xalign(0.0);
            badge_lbl.set_valign(Align::Center);
            hdr.append(&badge_lbl);
        }

        hdr_row.append(&hdr);
        body.append(&hdr_row);

        // Divider
        let divider = GtkBox::new(Orientation::Horizontal, 0);
        divider.add_css_class("eu5-tip-divider");
        divider.set_hexpand(true);
        body.append(&divider);

        // Summary
        if !tip.summary.trim().is_empty() {
            let sum_lbl = Label::new(None);
            sum_lbl.add_css_class("eu5-tip-summary");
            apply_rich_label(&sum_lbl, &tip.summary);
            sum_lbl.set_wrap(true);
            sum_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            sum_lbl.set_max_width_chars(MAX_LABEL_WIDTH_CHARS);
            sum_lbl.set_xalign(0.0);
            body.append(&sum_lbl);
        }

        // Structured sections: split each line into a spacious semantic phrase block with its own
        // custom vector icon and low-fatigue left rail so dense text is effortlessly scannable.
        let phrase_icon_px = scale_px(13, scale, 11);
        for sec in &tip.sections {
            if sec.body.trim().is_empty() {
                continue;
            }
            let sec_box = GtkBox::new(Orientation::Vertical, 4);
            sec_box.add_css_class("eu5-tip-section");
            if !sec.heading.trim().is_empty() {
                let sec_hdr_txt: Cow<'_, str> =
                    if sec.heading.bytes().any(|b| b.is_ascii_lowercase()) {
                        Cow::Owned(sec.heading.to_ascii_uppercase())
                    } else {
                        Cow::Borrowed(&sec.heading)
                    };
                let sec_hdr = Label::new(Some(&sec_hdr_txt));
                sec_hdr.add_css_class("eu5-tip-sec-hdr");
                sec_hdr.set_xalign(0.0);
                sec_hdr.set_wrap(true);
                sec_hdr.set_wrap_mode(pango::WrapMode::WordChar);
                sec_hdr.set_max_width_chars(MAX_LABEL_WIDTH_CHARS);
                sec_box.append(&sec_hdr);
            }
            let rows_box = GtkBox::new(Orientation::Vertical, 5);
            rows_box.add_css_class("eu5-tip-rows");
            for line in sec.body.lines() {
                let phrase = parse_tooltip_phrase_line(line);
                if phrase.body.is_empty() {
                    continue;
                }
                let row = GtkBox::new(Orientation::Horizontal, 7);
                row.add_css_class("eu5-tip-row");
                row.add_css_class(phrase.tone_class);
                if let Some(ico_name) = phrase.icon {
                    let ico = assets::icon_widget(ico_name, phrase_icon_px);
                    ico.add_css_class("eu5-tip-row-ico");
                    ico.set_valign(Align::Start);
                    row.append(&ico);
                }
                let row_lbl = Label::new(None);
                row_lbl.add_css_class("eu5-tip-row-lbl");
                apply_rich_label(&row_lbl, phrase.body);
                row_lbl.set_wrap(true);
                row_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                row_lbl.set_max_width_chars(if phrase.icon.is_some() { 37 } else { 40 });
                row_lbl.set_hexpand(true);
                row_lbl.set_xalign(0.0);
                row.append(&row_lbl);
                rows_box.append(&row);
            }
            sec_box.append(&rows_box);
            body.append(&sec_box);
        }

        // Optional actionable takeaway callout: strip any leading semantic icon cleanly so we never
        // show a double icon (e.g. lightbulb + ✓), and tint the left rail to match warning/danger notes.
        if let Some(note) = tip.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let parsed_note = parse_tooltip_phrase_line(note);
            let (note_ico_name, note_tone_cls, note_text) = match parsed_note.icon {
                Some(ico) if ico != assets::TIP_BULLET => {
                    (ico, Some(parsed_note.tone_class), parsed_note.body)
                }
                Some(_) => (assets::TIP_TIP, None, parsed_note.body),
                None => (assets::TIP_TIP, None, note),
            };
            let note_wrap = GtkBox::new(Orientation::Horizontal, 7);
            note_wrap.add_css_class("eu5-tip-note-wrap");
            if let Some(tone_cls) = note_tone_cls {
                note_wrap.add_css_class(tone_cls);
            }
            let note_ico = assets::icon_widget(note_ico_name, scale_px(14, scale, 11));
            note_ico.add_css_class("eu5-tip-note-ico");
            note_ico.set_valign(Align::Start);
            note_wrap.append(&note_ico);

            let note_lbl = Label::new(None);
            note_lbl.add_css_class("eu5-tip-note-lbl");
            apply_rich_label(&note_lbl, note_text);
            note_lbl.set_wrap(true);
            note_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            note_lbl.set_max_width_chars(37);
            note_lbl.set_hexpand(true);
            note_lbl.set_xalign(0.0);
            note_wrap.append(&note_lbl);
            body.append(&note_wrap);
        }

        // Inline `[[keyword]]` hover links in the tooltip body provide nested inspection cleanly
        // without cluttering the bottom of every card with a Related Terms button table.
        let chip_buttons: Vec<(&'static str, glib::WeakRef<Button>)> = Vec::new();

        // Footer row: hint + optional clickable PoE 2 Wiki / Forum reference buttons
        let footer_row = GtkBox::new(Orientation::Horizontal, 6);
        footer_row.add_css_class("eu5-tip-footer-row");

        let wiki_url = tip
            .resolved_wiki_url()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let forum_url = tip
            .resolved_forum_url()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let footer_text = if !allow_nested {
            FOOTER_MAX_DEPTH
        } else if start_locked {
            FOOTER_LOCKED
        } else {
            FOOTER_UNLOCKED
        };
        let footer_lbl = Label::new(Some(footer_text));
        footer_lbl.add_css_class("eu5-tip-footer");
        footer_lbl.set_xalign(0.0);
        footer_lbl.set_hexpand(true);
        footer_lbl.set_valign(Align::Center);
        footer_lbl.set_wrap(true);
        footer_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        footer_lbl.set_max_width_chars(if wiki_url.is_some() && forum_url.is_some() {
            24
        } else {
            32
        });
        footer_row.append(&footer_lbl);

        if wiki_url.is_some() || forum_url.is_some() {
            let link_box = GtkBox::new(Orientation::Horizontal, 0);
            link_box.set_halign(Align::End);
            link_box.set_valign(Align::Center);
            let ref_icon_px = scale_px(11, scale, 9);
            let append_ref_btn = |icon_name: &str, label: &str, url: &str| {
                let btn = Button::new();
                let (btn_row, _) = assets::icon_label(icon_name, ref_icon_px, label);
                btn.set_child(Some(&btn_row));
                btn.add_css_class("eu5-wiki-btn");
                btn.set_focusable(false);
                btn.set_focus_on_click(false);
                btn.set_cursor_from_name(Some("pointer"));
                btn.set_valign(Align::Center);
                let mgr_w = Rc::downgrade(&self.inner);
                let url_owned = url.to_string();
                btn.connect_clicked(move |_| {
                    let cb = TooltipManager::from_weak(&mgr_w).and_then(|mgr| {
                        mgr.inner
                            .try_borrow()
                            .ok()
                            .and_then(|st| st.open_url_cb.clone())
                    });
                    if let Some(cb) = cb {
                        cb(url_owned.clone());
                    }
                });
                link_box.append(&btn);
            };
            if let Some(url) = wiki_url {
                let lbl = if forum_url.is_some() {
                    "Wiki"
                } else {
                    "PoE 2 Wiki"
                };
                append_ref_btn(assets::ICON_WIKI, lbl, url);
            }
            if let Some(url) = forum_url {
                append_ref_btn(assets::ICON_FORUM, "Forum", url);
            }
            footer_row.append(&link_box);
        }
        body.append(&footer_row);

        BuiltCard {
            card,
            lock_bar,
            lock_pill,
            lock_icon,
            lock_lbl,
            footer_lbl,
            chip_buttons,
        }
    }

    fn create_layer_window(
        &self,
        app: &Application,
        depth: usize,
        monitor_name: Option<&str>,
    ) -> ApplicationWindow {
        let win = ApplicationWindow::builder()
            .application(app)
            .decorated(false)
            .resizable(false)
            .build();
        win.add_css_class("eu5-tip-win");
        win.set_hide_on_close(true);
        win.init_layer_shell();
        win.set_layer(Layer::Overlay);
        win.set_namespace(Some("pob-compare-tooltip"));
        win.set_keyboard_mode(KeyboardMode::None);
        win.set_exclusive_zone(-1);
        win.set_anchor(Edge::Top, true);
        win.set_anchor(Edge::Left, true);
        apply_tooltip_monitor(&win, monitor_name);

        {
            let mgr_w = Rc::downgrade(&self.inner);
            win.connect_close_request(move |_| {
                if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                    mgr.hide_from(depth, false);
                }
                glib::Propagation::Stop
            });
        }

        let motion = EventControllerMotion::new();
        {
            let mgr_w = Rc::downgrade(&self.inner);
            motion.connect_enter(move |_, _, _| {
                if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                    mgr.on_slot_enter(depth);
                }
            });
        }
        {
            let mgr_w = Rc::downgrade(&self.inner);
            motion.connect_leave(move |_| {
                if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                    mgr.on_slot_leave(depth);
                }
            });
        }
        win.add_controller(motion);

        // Middle-click anywhere on an unlocked tooltip card locks it immediately.
        let click = GestureClick::new();
        click.set_button(gdk::BUTTON_MIDDLE);
        {
            let mgr_w = Rc::downgrade(&self.inner);
            click.connect_pressed(move |_, _, _, _| {
                if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                    mgr.lock_slot(depth);
                }
            });
        }
        win.add_controller(click);

        win
    }

    fn abort_torn_down_slot(
        &self,
        depth: usize,
        expected_gen: u64,
        existing_win: Option<ApplicationWindow>,
        win_is_new: bool,
    ) {
        let should_hide_win = {
            if let Ok(mut st) = self.inner.try_borrow_mut() {
                let slot = &mut st.slots[depth];
                if slot.generation == expected_gen {
                    slot.visible = false;
                    slot.hovered = false;
                    slot.locked = false;
                    slot.trigger_id = None;
                    slot.active_key = None;
                    slot.title.clear();
                    slot.active_child_kw = None;
                    slot.anchor_widget = None;
                    slot.card = None;
                    slot.lock_bar = None;
                    slot.lock_pill = None;
                    slot.lock_icon = None;
                    slot.lock_lbl = None;
                    slot.footer_lbl = None;
                    slot.chip_buttons.clear();
                    true
                } else {
                    false
                }
            } else {
                true
            }
        };
        if let Some(win) = existing_win {
            if win_is_new {
                win.set_visible(false);
                win.set_child(None::<&Widget>);
                win.destroy();
            } else if should_hide_win {
                win.set_visible(false);
                win.set_child(None::<&Widget>);
            }
        }
        self.sync_hover_callback();
    }

    fn open_slot(
        &self,
        depth: usize,
        trigger_id: u64,
        active_key: Option<&'static str>,
        tip: &RichTooltip,
        anchor_widget: Widget,
        start_locked: bool,
    ) {
        // R14-06: Validate anchor mapping & Wayland Application BEFORE locking ancestors,
        // collapsing deeper slots, or tearing down any currently visible slot.
        if depth >= MAX_DEPTH || anchor_widget.root().is_none() || !anchor_widget.is_mapped() {
            return;
        }
        let use_layer_shell = gtk4_layer_shell::is_supported();
        {
            let Ok(st) = self.inner.try_borrow() else {
                return;
            };
            if st.suppressed {
                return;
            }
            if depth >= 1 && !st.slots[depth - 1].visible {
                return;
            }
            if use_layer_shell && st.app.upgrade().is_none() {
                return;
            }
        }

        // Drilling into a nested tooltip locks its entire open ancestor chain (EU5 feel).
        if depth >= 1 {
            if !self.is_slot_open(depth - 1) {
                return;
            }
            for ancestor in 0..depth {
                self.lock_slot(ancestor);
            }
            if let Some(kw) = active_key {
                self.set_parent_active_chip(depth - 1, Some(kw));
            }
        }

        // Collapse any existing children deeper than `depth`.
        if depth + 1 < MAX_DEPTH {
            self.hide_from(depth + 1, true);
        }

        let effective_key = active_key.or_else(|| canonical_glossary_key(&tip.title));

        struct OpenSnapshot {
            app: Option<Application>,
            host_win: Option<ApplicationWindow>,
            geo: TooltipGeoSnap,
            new_win_monitor: Option<String>,
            scale: f64,
            mon: MonitorMetrics,
            hud_origin: (i32, i32),
            active_keys: [Option<&'static str>; MAX_DEPTH],
            breadcrumb: String,
            parent_win: Option<ApplicationWindow>,
            parent_origin: (i32, i32),
            parent_size: (i32, i32),
            parent_placed_left: bool,
            existing_win: Option<ApplicationWindow>,
            #[allow(clippy::type_complexity)]
            old_popover: Option<(
                Popover,
                Option<(glib::WeakRef<Widget>, glib::SignalHandlerId)>,
            )>,
            old_anchor_guard: Option<(glib::WeakRef<Widget>, glib::SignalHandlerId)>,
            old_anchor: Option<glib::WeakRef<Widget>>,
            old_lock_tick: Option<gtk4::TickCallbackId>,
            old_show_timer: Option<glib::SourceId>,
            old_close_timer: Option<glib::SourceId>,
            new_gen: u64,
        }

        let snap = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return;
            };
            if st.suppressed {
                return;
            }
            if depth >= 1 && !st.slots[depth - 1].visible {
                return;
            }
            let app = st.app.upgrade();
            if use_layer_shell && app.is_none() {
                return;
            }
            if !anchor_widget.is_mapped() {
                return;
            }

            let mut active_keys = [None; MAX_DEPTH];
            for (d, key) in active_keys.iter_mut().enumerate().take(depth) {
                *key = st.slots[d].active_key;
            }
            active_keys[depth] = effective_key;

            let breadcrumb = if depth >= 1 {
                let mut total_len = tip.title.len();
                let mut count = 0usize;
                for s in &st.slots[..depth] {
                    if !s.title.is_empty() {
                        total_len += s.title.len() + 5;
                        count += 1;
                    }
                }
                let mut bc = String::with_capacity(total_len);
                let _ = count;
                for s in &st.slots[..depth] {
                    if !s.title.is_empty() {
                        if !bc.is_empty() {
                            bc.push_str(" › ");
                        }
                        bc.push_str(&s.title);
                    }
                }
                if !bc.is_empty() {
                    bc.push_str(" › ");
                }
                bc.push_str(&tip.title);
                bc
            } else {
                String::new()
            };

            let (parent_win, parent_origin, parent_size, parent_placed_left) = if depth >= 1 {
                let p = &st.slots[depth - 1];
                (p.layer_win.clone(), p.origin, p.size, p.placed_left)
            } else {
                (None, (0, 0), (0, 0), true)
            };

            let old_close_timer = st.close_timer.take();
            let host_win = st.host_win.upgrade();
            let geo = TooltipGeoSnap::from_cfg(&st.cfg);
            let scale = st.scale;
            let mon = st.mon;
            let hud_origin = st.hud_origin.get();
            let cfg_monitor_if_needed = if use_layer_shell && st.slots[depth].layer_win.is_none() {
                st.cfg.monitor.clone()
            } else {
                None
            };

            let slot = &mut st.slots[depth];
            slot.generation = slot.generation.wrapping_add(1);
            let new_gen = slot.generation;
            let old_lock_tick = slot.lock_tick.take();
            let old_show_timer = slot.show_timer.take();
            let (old_popover, old_anchor_guard) = if let Some(pop) = slot.popover.take() {
                (Some((pop, slot.anchor_unmap_guard.take())), None)
            } else {
                (None, slot.anchor_unmap_guard.take())
            };
            let old_anchor = if depth == 0 {
                slot.anchor_widget.take()
            } else {
                None
            };
            let existing_win = slot.layer_win.clone();

            OpenSnapshot {
                app,
                host_win,
                geo,
                new_win_monitor: cfg_monitor_if_needed,
                scale,
                mon,
                hud_origin,
                active_keys,
                breadcrumb,
                parent_win,
                parent_origin,
                parent_size,
                parent_placed_left,
                existing_win,
                old_popover,
                old_anchor_guard,
                old_anchor,
                old_lock_tick,
                old_show_timer,
                old_close_timer,
                new_gen,
            }
        };

        // Clean up replaced timers / popovers / guards / old anchor highlight outside RefCell borrow.
        if let Some(id) = snap.old_close_timer {
            id.remove();
        }
        if let Some(id) = snap.old_lock_tick {
            id.remove();
        }
        if let Some(id) = snap.old_show_timer {
            id.remove();
        }
        disconnect_anchor_guard(snap.old_anchor_guard);
        if let Some((pop, guard)) = snap.old_popover {
            cleanup_popover(pop, guard);
        }
        if let Some(old_a) = snap.old_anchor.and_then(|w| w.upgrade()) {
            old_a.remove_css_class("eu5-kw-active");
        }

        let built = self.build_card(
            depth,
            tip,
            start_locked,
            snap.geo.colors,
            snap.scale,
            &snap.active_keys,
            &snap.breadcrumb,
        );

        let fallback_host_w = scale_px(snap.geo.width.clamp(400, 660), snap.scale, 320);
        let fallback_tip_w = clamp_tooltip_width(0, snap.scale, snap.mon);

        if use_layer_shell {
            let Some(app) = snap.app else {
                self.abort_torn_down_slot(depth, snap.new_gen, snap.existing_win, false);
                return;
            };
            if !anchor_widget.is_mapped() {
                self.abort_torn_down_slot(depth, snap.new_gen, snap.existing_win, false);
                return;
            }
            let win_is_new = snap.existing_win.is_none();
            let win = snap.existing_win.unwrap_or_else(|| {
                self.create_layer_window(&app, depth, snap.new_win_monitor.as_deref())
            });

            win.set_child(Some(&built.card));

            let (min_w, nat_w, _, _) = built.card.measure(Orientation::Horizontal, -1);
            let meas_w = clamp_tooltip_width(nat_w, snap.scale, snap.mon).max(min_w);
            built.card.set_size_request(meas_w, -1);
            if win.default_width() != meas_w {
                win.set_default_size(meas_w, -1);
            }
            let (_, nat_h, _, _) = built.card.measure(Orientation::Vertical, meas_w);
            let meas_h = nat_h.max(72);

            let (anchor_x, anchor_y, anchor_w, anchor_h, host_x, host_w, prefer_left) =
                if depth == 0 {
                    let hw = snap
                        .host_win
                        .as_ref()
                        .map(|w| w.width())
                        .filter(|&w| w > 0)
                        .unwrap_or(fallback_host_w);
                    let hh = snap
                        .host_win
                        .as_ref()
                        .map(|w| w.height())
                        .filter(|&h| h > 0)
                        .unwrap_or(320);
                    let is_layer_free = snap.host_win.as_ref().is_some_and(|w| {
                        w.is_layer_window()
                            && w.is_anchor(Edge::Top)
                            && w.is_anchor(Edge::Left)
                            && !w.is_anchor(Edge::Bottom)
                            && !w.is_anchor(Edge::Right)
                    });
                    let (hx, hy) = snap.geo.resolve_live_hud_origin(
                        snap.hud_origin,
                        hw,
                        hh,
                        snap.mon,
                        is_layer_free,
                    );
                    let (ax, ay, aw, ah) = snap
                        .host_win
                        .as_ref()
                        .and_then(|hw_win| anchor_widget.compute_bounds(hw_win))
                        .map(|r| {
                            (
                                hx + r.x().round() as i32,
                                hy + r.y().round() as i32,
                                r.width().round() as i32,
                                r.height().round() as i32,
                            )
                        })
                        .unwrap_or((hx, hy, hw, 24));
                    (ax, ay, aw, ah, hx, hw, None)
                } else {
                    let (px, py) = snap.parent_origin;
                    let pw = snap
                        .parent_win
                        .as_ref()
                        .map(|w| w.width())
                        .filter(|&w| w > 0)
                        .unwrap_or(snap.parent_size.0.max(fallback_tip_w));
                    let (ax, ay, aw, ah) = snap
                        .parent_win
                        .as_ref()
                        .and_then(|pwin| anchor_widget.compute_bounds(pwin))
                        .map(|r| {
                            (
                                px + r.x().round() as i32,
                                py + r.y().round() as i32,
                                r.width().round() as i32,
                                r.height().round() as i32,
                            )
                        })
                        .unwrap_or((px, py, pw, 24));
                    (ax, ay, aw, ah, px, pw, Some(snap.parent_placed_left))
                };

            let (x, y, placed_left) = compute_tooltip_position(
                anchor_x,
                anchor_y,
                anchor_w,
                anchor_h,
                host_x,
                host_w,
                meas_w,
                meas_h,
                depth,
                prefer_left,
                snap.mon,
            );

            if win.margin(Edge::Left) != x {
                win.set_margin(Edge::Left, x);
            }
            if win.margin(Edge::Top) != y {
                win.set_margin(Edge::Top, y);
            }

            // R14-15: Close Wayland layer-shell tooltip automatically if anchor widget unmaps.
            let unmap_sig = {
                let mgr_w = Rc::downgrade(&self.inner);
                let expected_gen = snap.new_gen;
                anchor_widget.connect_unmap(move |_| {
                    let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                        return;
                    };
                    let matches = mgr.inner.try_borrow().is_ok_and(|st| {
                        st.slots[depth].visible && st.slots[depth].generation == expected_gen
                    });
                    if matches {
                        mgr.hide_from(depth, false);
                    }
                })
            };

            let uncommitted_sig: Option<glib::SignalHandlerId> = {
                let Ok(mut st) = self.inner.try_borrow_mut() else {
                    anchor_widget.disconnect(unmap_sig);
                    self.abort_torn_down_slot(depth, snap.new_gen, Some(win), win_is_new);
                    return;
                };
                if st.suppressed || st.slots[depth].generation != snap.new_gen {
                    Some(unmap_sig)
                } else {
                    let slot = &mut st.slots[depth];
                    slot.layer_win = Some(win.clone());
                    slot.anchor_unmap_guard = Some((anchor_widget.downgrade(), unmap_sig));
                    slot.visible = true;
                    slot.hovered = false;
                    slot.locked = start_locked;
                    slot.trigger_id = Some(trigger_id);
                    slot.active_key = effective_key;
                    slot.title.clear();
                    slot.title.push_str(&tip.title);
                    slot.origin = (x, y);
                    slot.size = (meas_w, meas_h);
                    slot.placed_left = placed_left;
                    slot.anchor_widget = Some(anchor_widget.downgrade());
                    slot.card = Some(built.card.downgrade());
                    slot.lock_bar = Some(built.lock_bar.downgrade());
                    slot.lock_pill = Some(built.lock_pill.downgrade());
                    slot.lock_icon = Some(built.lock_icon.downgrade());
                    slot.lock_lbl = Some(built.lock_lbl.downgrade());
                    slot.footer_lbl = Some(built.footer_lbl.downgrade());
                    slot.chip_buttons = built.chip_buttons;
                    None
                }
            };

            if let Some(sig) = uncommitted_sig {
                anchor_widget.disconnect(sig);
                self.abort_torn_down_slot(depth, snap.new_gen, Some(win), win_is_new);
                return;
            }
            if depth == 0 {
                anchor_widget.add_css_class("eu5-kw-active");
            }
            if !win.is_visible() {
                win.present();
            }
        } else {
            // Non-autohiding Popover fallback (X11 / headless Broadway).
            if !anchor_widget.is_mapped() {
                self.abort_torn_down_slot(depth, snap.new_gen, snap.existing_win, false);
                return;
            }
            let placed_left = if depth == 0 {
                let hw = snap
                    .host_win
                    .as_ref()
                    .map(|w| w.width())
                    .filter(|&w| w > 0)
                    .unwrap_or(fallback_host_w);
                let hh = snap
                    .host_win
                    .as_ref()
                    .map(|w| w.height())
                    .filter(|&h| h > 0)
                    .unwrap_or(320);
                let (hx, _) =
                    snap.geo
                        .resolve_live_hud_origin(snap.hud_origin, hw, hh, snap.mon, false);
                hx + hw / 2 >= snap.mon.width.max(1) / 2
            } else {
                snap.parent_placed_left
            };

            let motion = EventControllerMotion::new();
            {
                let mgr_w = Rc::downgrade(&self.inner);
                motion.connect_enter(move |_, _, _| {
                    if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                        mgr.on_slot_enter(depth);
                    }
                });
            }
            {
                let mgr_w = Rc::downgrade(&self.inner);
                motion.connect_leave(move |_| {
                    if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                        mgr.on_slot_leave(depth);
                    }
                });
            }
            built.card.add_controller(motion);

            let click = GestureClick::new();
            click.set_button(gdk::BUTTON_MIDDLE);
            {
                let mgr_w = Rc::downgrade(&self.inner);
                click.connect_pressed(move |_, _, _, _| {
                    if let Some(mgr) = TooltipManager::from_weak(&mgr_w) {
                        mgr.lock_slot(depth);
                    }
                });
            }
            built.card.add_controller(click);

            let pop = Popover::new();
            pop.add_css_class("eu5-tip-popover");
            pop.set_autohide(false);
            pop.set_has_arrow(false);
            pop.set_cascade_popdown(false);
            pop.set_position(if placed_left {
                PositionType::Left
            } else {
                PositionType::Right
            });
            pop.set_child(Some(&built.card));
            pop.set_parent(&anchor_widget);
            let (min_w, nat_w, _, _) = built.card.measure(Orientation::Horizontal, -1);
            let meas_w = clamp_tooltip_width(nat_w, snap.scale, snap.mon).max(min_w);
            built.card.set_size_request(meas_w, -1);
            pop.set_size_request(meas_w, -1);

            // Ensure popover is always unparented if the trigger widget leaves the widget tree.
            let unmap_sig = {
                let mgr_w = Rc::downgrade(&self.inner);
                let expected_gen = snap.new_gen;
                anchor_widget.connect_unmap(move |_| {
                    let Some(mgr) = TooltipManager::from_weak(&mgr_w) else {
                        return;
                    };
                    let matches = mgr.inner.try_borrow().is_ok_and(|st| {
                        st.slots[depth].popover.is_some()
                            && st.slots[depth].generation == expected_gen
                    });
                    if matches {
                        mgr.hide_from(depth, false);
                    }
                })
            };

            let uncommitted_sig: Option<glib::SignalHandlerId> = {
                let Ok(mut st) = self.inner.try_borrow_mut() else {
                    cleanup_popover(pop, Some((anchor_widget.downgrade(), unmap_sig)));
                    self.abort_torn_down_slot(depth, snap.new_gen, snap.existing_win, false);
                    return;
                };
                if st.suppressed || st.slots[depth].generation != snap.new_gen {
                    Some(unmap_sig)
                } else {
                    let slot = &mut st.slots[depth];
                    slot.popover = Some(pop.clone());
                    slot.anchor_unmap_guard = Some((anchor_widget.downgrade(), unmap_sig));
                    slot.visible = true;
                    slot.hovered = false;
                    slot.locked = start_locked;
                    slot.trigger_id = Some(trigger_id);
                    slot.active_key = effective_key;
                    slot.title.clear();
                    slot.title.push_str(&tip.title);
                    slot.placed_left = placed_left;
                    slot.anchor_widget = Some(anchor_widget.downgrade());
                    slot.card = Some(built.card.downgrade());
                    slot.lock_bar = Some(built.lock_bar.downgrade());
                    slot.lock_pill = Some(built.lock_pill.downgrade());
                    slot.lock_icon = Some(built.lock_icon.downgrade());
                    slot.lock_lbl = Some(built.lock_lbl.downgrade());
                    slot.footer_lbl = Some(built.footer_lbl.downgrade());
                    slot.chip_buttons = built.chip_buttons;
                    None
                }
            };

            if let Some(sig) = uncommitted_sig {
                cleanup_popover(pop, Some((anchor_widget.downgrade(), sig)));
                self.abort_torn_down_slot(depth, snap.new_gen, snap.existing_win, false);
                return;
            }
            if depth == 0 {
                anchor_widget.add_css_class("eu5-kw-active");
            }
            pop.popup();
        }

        self.cancel_close_timer();
        if !start_locked {
            self.start_lock_timer(depth, snap.new_gen);
        }
    }
}

/// Attaches inline Pango keyword hover hit-testing (and click-to-lock) to a markup `Label`.
///
/// Uses `label.layout_offsets()` and `label.layout().xy_to_index(...)` so moving across gold
/// `[[key]]` terms opens nested tooltips at `depth + 1` after [`NESTED_DELAY_MS`] without
/// re-triggering while moving within the same word.
fn attach_inline_keyword_hover(
    label: &Label,
    links: Vec<(Range<usize>, &'static str)>,
    depth: usize,
    manager: TooltipManager,
) {
    if links.is_empty() || depth + 1 >= MAX_DEPTH {
        return;
    }

    let child_depth = depth + 1;
    let links = Rc::new(links);
    let last_kw: Rc<Cell<Option<&'static str>>> = Rc::new(Cell::new(None));
    let last_tid: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));
    let mgr_w = Rc::downgrade(&manager.inner);

    let motion = EventControllerMotion::new();
    {
        let links_c = links.clone();
        let last_kw_c = last_kw.clone();
        let last_tid_c = last_tid.clone();
        let mgr_w_c = mgr_w.clone();
        let last_probe = Cell::new((
            Instant::now() - Duration::from_secs(1),
            -1000.0f64,
            -1000.0f64,
        ));
        motion.connect_motion(move |ctrl, x, y| {
            // Coalesce 1000 Hz gaming-mouse motion floods to <= 83 Hz AND skip sub-1.5px jitter
            // independently so fast cursor sweeps never trigger 1000 Hz Pango `xy_to_index`.
            let now = Instant::now();
            let (prev_t, prev_x, prev_y) = last_probe.get();
            if now.duration_since(prev_t) < Duration::from_millis(12)
                || ((x - prev_x).abs() < 1.5 && (y - prev_y).abs() < 1.5)
            {
                return;
            }
            last_probe.set((now, x, y));

            let Some(lbl) = ctrl.widget().and_downcast::<Label>() else {
                return;
            };
            let Some(mgr) = TooltipManager::from_weak(&mgr_w_c) else {
                return;
            };
            if !mgr.is_slot_open(depth) {
                return;
            }

            let hit = hit_test_inline_keyword(&lbl, &links_c, x, y);
            if hit == last_kw_c.get() {
                return;
            }

            if let Some(old_tid) = last_tid_c.take() {
                mgr.on_trigger_leave(child_depth, old_tid);
            }
            last_kw_c.set(hit);

            if let Some(kw) = hit {
                lbl.set_cursor_from_name(Some("pointer"));
                let tid = mgr.next_trigger_id();
                last_tid_c.set(Some(tid));
                mgr.schedule_nested_keyword(child_depth, tid, kw, lbl.upcast(), false);
            } else {
                lbl.set_cursor_from_name(None);
            }
        });
    }
    {
        let last_kw_c = last_kw.clone();
        let last_tid_c = last_tid.clone();
        let mgr_w_c = mgr_w.clone();
        motion.connect_leave(move |ctrl| {
            if let Some(lbl) = ctrl.widget().and_downcast::<Label>() {
                lbl.set_cursor_from_name(None);
            }
            last_kw_c.set(None);
            if let Some(old_tid) = last_tid_c.take()
                && let Some(mgr) = TooltipManager::from_weak(&mgr_w_c)
            {
                mgr.on_trigger_leave(child_depth, old_tid);
            }
        });
    }
    label.add_controller(motion);

    // Clicking an inline gold keyword opens & immediately locks its nested tooltip.
    let click = GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    {
        let links_c = links;
        let last_kw_c = last_kw;
        let last_tid_c = last_tid;
        let mgr_w_c = mgr_w;
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(lbl) = gesture.widget().and_downcast::<Label>() else {
                return;
            };
            let Some(mgr) = TooltipManager::from_weak(&mgr_w_c) else {
                return;
            };
            if !mgr.is_slot_open(depth) {
                return;
            }
            if let Some(kw) = hit_test_inline_keyword(&lbl, &links_c, x, y) {
                let tid = if last_kw_c.get() == Some(kw) {
                    last_tid_c.get().unwrap_or_else(|| mgr.next_trigger_id())
                } else {
                    let fresh = mgr.next_trigger_id();
                    last_kw_c.set(Some(kw));
                    last_tid_c.set(Some(fresh));
                    fresh
                };
                mgr.open_nested_keyword_now(child_depth, tid, kw, lbl.upcast(), true);
            }
        });
    }
    label.add_controller(click);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tooltip_content::{parse_rich_text, parse_rich_text_filtered};

    #[test]
    fn depth0_opens_left_when_hud_in_right_half_and_right_when_hud_in_left_half() {
        let mon = MonitorMetrics {
            width: 1920,
            height: 1080,
        };
        // HUD docked top-right: x = 1392, w = 510 -> center = 1647 >= 960 -> opens LEFT with 6px gap
        let (x, y, placed_left) =
            compute_tooltip_position(1420, 220, 460, 24, 1392, 510, 330, 200, 0, None, mon);
        assert!(placed_left);
        assert_eq!(x, 1392 - TOOLTIP_GAP_PX - 330);
        assert_eq!(y, 220);

        // HUD docked top-left: x = 18, w = 510 -> center = 273 < 960 -> opens RIGHT with 6px gap
        let (x2, y2, placed_left2) =
            compute_tooltip_position(40, 220, 460, 24, 18, 510, 330, 200, 0, None, mon);
        assert!(!placed_left2);
        assert_eq!(x2, 18 + 510 + TOOLTIP_GAP_PX);
        assert_eq!(y2, 220);
    }

    #[test]
    fn nested_cascade_offsets_vertically_and_flips_at_screen_edge() {
        let deck = MonitorMetrics {
            width: 1280,
            height: 800,
        };
        // Depth 1 cascading left from depth 0 at x = 600, w = 260 -> fits cleanly on left
        let (x1, y1, left1) =
            compute_tooltip_position(610, 150, 120, 20, 600, 260, 260, 180, 1, Some(true), deck);
        assert!(left1);
        assert_eq!(x1, 600 - TOOLTIP_GAP_PX - 260);
        assert_eq!(y1, 150 + CASCADE_Y_OFFSET_PX);

        // Depth 2 near left edge (parent at x = 80, w = 260): left_x = -186 won't fit -> flips RIGHT!
        let (x2, y2, left2) =
            compute_tooltip_position(90, 180, 120, 20, 80, 260, 260, 180, 2, Some(true), deck);
        assert!(!left2, "should flip right when out of left room");
        assert_eq!(x2, 80 + 260 + TOOLTIP_GAP_PX);
        assert_eq!(y2, 180 + CASCADE_Y_OFFSET_PX);
        assert!(x2 >= MONITOR_PAD_PX && x2 + 260 <= deck.width - MONITOR_PAD_PX);

        // Depth 2 near right edge (parent at x = 960, w = 260) cascading right -> flips LEFT!
        let (x3, y3, left3) =
            compute_tooltip_position(970, 200, 120, 20, 960, 260, 260, 180, 2, Some(false), deck);
        assert!(left3, "should flip left when out of right room");
        assert_eq!(x3, 960 - TOOLTIP_GAP_PX - 260);
        assert_eq!(y3, 200 + CASCADE_Y_OFFSET_PX);
    }

    #[test]
    fn monitor_clamping_works_on_steam_deck_and_4k_displays() {
        // Small 1280x800 screen: bottom trigger clamps inside monitor vertically
        let deck = MonitorMetrics {
            width: 1280,
            height: 800,
        };
        let (x, y, _) =
            compute_tooltip_position(900, 760, 200, 24, 880, 380, 280, 320, 0, None, deck);
        assert!(x >= MONITOR_PAD_PX && x + 280 <= deck.width - MONITOR_PAD_PX);
        assert!(y >= MONITOR_PAD_PX && y + 320 <= deck.height - MONITOR_PAD_PX);

        // 4K 3840x2160 screen: deep cascade stays comfortably inside bounds
        let uhd = MonitorMetrics {
            width: 3840,
            height: 2160,
        };
        let (x4k, y4k, left4k) =
            compute_tooltip_position(3100, 1950, 500, 30, 3080, 720, 560, 420, 0, None, uhd);
        assert!(left4k);
        assert_eq!(x4k, 3080 - TOOLTIP_GAP_PX - 560);
        assert!(y4k >= MONITOR_PAD_PX && y4k + 420 <= uhd.height - MONITOR_PAD_PX);

        // Extreme degenerate tiny monitor never panics
        let tiny = MonitorMetrics {
            width: 200,
            height: 150,
        };
        let (xt, yt, _) =
            compute_tooltip_position(50, 50, 40, 20, 20, 160, 330, 250, 1, Some(true), tiny);
        assert_eq!((xt, yt), (0, 0));
    }

    #[test]
    fn cycle_prevention_filters_ancestor_keywords_and_dedupes() {
        let active: [Option<&'static str>; MAX_DEPTH] = [Some("armour"), Some("pdr"), None, None];
        let candidates = [
            "armour",
            "pdr",
            "phys_max_hit",
            "block",
            "phys_max_hit",
            "armour_vs_ele",
        ];

        // At depth 0 (only "armour" active), "pdr" is allowed, "armour" is filtered.
        assert_eq!(
            filter_unvisited_keywords(&candidates, &active, 0),
            vec!["pdr", "phys_max_hit", "block", "armour_vs_ele"]
        );

        // At depth 1 ("armour" and "pdr" active), both are filtered out.
        assert_eq!(
            filter_unvisited_keywords(&candidates, &active, 1),
            vec!["phys_max_hit", "block", "armour_vs_ele"]
        );
    }

    #[test]
    fn inline_link_hit_testing_matches_exact_utf8_byte_ranges() {
        let parsed = parse_rich_text(
            "Pair [[armour]] with [[block]] for slams.",
            "#e6cc80",
            "#8c682b",
        );
        assert_eq!(parsed.links.len(), 2);
        let armour_start = parsed.links[0].0.start as i32;
        let armour_end = parsed.links[0].0.end as i32;
        let block_start = parsed.links[1].0.start as i32;

        assert_eq!(
            find_link_at_byte_index(&parsed.links, true, armour_start),
            Some("armour")
        );
        assert_eq!(
            find_link_at_byte_index(&parsed.links, true, armour_end - 1),
            Some("armour")
        );
        assert_eq!(
            find_link_at_byte_index(&parsed.links, true, armour_end),
            None
        );
        assert_eq!(
            find_link_at_byte_index(&parsed.links, true, block_start),
            Some("block")
        );
        assert_eq!(
            find_link_at_byte_index(&parsed.links, false, armour_start),
            None
        );
        assert_eq!(find_link_at_byte_index(&parsed.links, true, -1), None);
    }

    #[test]
    fn parse_rich_text_filtered_strips_ancestor_and_max_depth_links_cleanly() {
        let input = "Pair [[armour]] with [[block|Block Chance]] and [[life]].";
        // Ancestor "armour" stripped -> renders plain text with NO gold span and NO link entry.
        let filtered = parse_rich_text_filtered(input, "#e6cc80", "#8c682b", |k| k != "armour");
        assert_eq!(
            filtered.plain_text,
            "Pair Armour with Block Chance and Maximum Life."
        );
        assert_eq!(filtered.links.len(), 2);
        assert_eq!(filtered.links[0].1, "block");
        assert_eq!(filtered.links[1].1, "life");
        assert_eq!(
            &filtered.plain_text[filtered.links[0].0.clone()],
            "Block Chance"
        );
        assert_eq!(
            &filtered.plain_text[filtered.links[1].0.clone()],
            "Maximum Life"
        );
        assert!(!filtered.markup.contains(">Armour</span>"));
        assert!(filtered.markup.contains("Pair Armour with <span"));

        // Max depth (no interactive links allowed) -> zero spans, zero links, clean plain text.
        let at_max = parse_rich_text_filtered(input, "#e6cc80", "#8c682b", |_| false);
        assert_eq!(at_max.plain_text, filtered.plain_text);
        assert!(at_max.links.is_empty());
        assert!(!at_max.markup.contains("<span"));
        assert!(!at_max.markup.contains("underline"));
    }

    #[test]
    fn width_clamping_prevents_unconstrained_label_blowup_across_monitors() {
        let fhd = MonitorMetrics {
            width: 1920,
            height: 1080,
        };
        // Unconstrained 1,875px label natural width must clamp to 370px at 1.0x!
        assert_eq!(clamp_tooltip_width(1875, 1.0, fhd), 370);
        // Short tooltip clamps up to 250px min at 1.0x.
        assert_eq!(clamp_tooltip_width(120, 1.0, fhd), 250);
        // Mid-size tooltip keeps its natural width inside [250, 370].
        assert_eq!(clamp_tooltip_width(310, 1.0, fhd), 310);

        // Steam Deck 1280x800 @ 0.80x
        let deck = MonitorMetrics {
            width: 1280,
            height: 800,
        };
        assert_eq!(clamp_tooltip_width(1875, 0.80, deck), 296);
        assert_eq!(clamp_tooltip_width(100, 0.80, deck), 220);

        // 4K 3840x2160 @ 1.85x
        let uhd = MonitorMetrics {
            width: 3840,
            height: 2160,
        };
        assert_eq!(
            clamp_tooltip_width(3000, 1.85, uhd),
            scale_px(370, 1.85, 260)
        );

        // Degenerate narrow display never panics.
        let tiny = MonitorMetrics {
            width: 200,
            height: 150,
        };
        assert_eq!(clamp_tooltip_width(1875, 1.5, tiny), 240);
    }

    #[test]
    fn locked_transit_grace_and_anti_hijack_delays_behave_like_eu5() {
        assert_eq!(LOCKED_TRANSIT_GRACE_MS, 750);
        assert_eq!(LOCKED_REPLACE_DELAY_MS, 450);

        // Unlocked depth-0 uses SHOW_DELAY_MS initially, crisp UNLOCKED_SWITCH_DELAY_MS when already open.
        assert_eq!(root_enter_delay_ms(false, false), SHOW_DELAY_MS);
        assert_eq!(root_enter_delay_ms(true, false), UNLOCKED_SWITCH_DELAY_MS);
        assert_eq!(trigger_leave_grace_ms(0, true, false), CLOSE_GRACE_MS);

        // Locked depth-0 gets extended transit grace and anti-hijack replace delay!
        assert_eq!(root_enter_delay_ms(true, true), LOCKED_REPLACE_DELAY_MS);
        assert_eq!(
            trigger_leave_grace_ms(0, true, true),
            LOCKED_TRANSIT_GRACE_MS
        );

        // Deeper slots keep crisp CLOSE_GRACE_MS.
        assert_eq!(trigger_leave_grace_ms(1, true, true), CLOSE_GRACE_MS);
    }

    #[test]
    fn wiki_url_wiring_exposes_verified_poe2wiki_links() {
        let armour = glossary_tooltip("armour").expect("armour tooltip");
        assert_eq!(
            armour.wiki_url,
            Some("https://www.poe2wiki.net/wiki/Armour")
        );

        let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let opened_c = Rc::clone(&opened);
        let cb: Rc<dyn Fn(String)> = Rc::new(move |url| {
            opened_c.borrow_mut().push(url);
        });
        if let Some(url) = armour.wiki_url {
            cb(url.to_string());
        }
        assert_eq!(
            opened.borrow().as_slice(),
            &["https://www.poe2wiki.net/wiki/Armour".to_string()]
        );
    }

    #[test]
    fn fast_tooltip_renderer_matches_reference_exactly() {
        let samples = [
            "Plain text with <angle> & \"quotes\" 'apos' and no markup.",
            "Bold-only **emphasis & <tag>** plus unclosed **tail.",
            "Pair [[armour]] with [[block|Block Chance]] and **bold & <tag>** for slams.",
            "Unclosed **bold and unclosed [[armour tail",
            "Unknown [[not_a_real_key]] and [[not_a_real_key|Custom Label]]",
            "Multiple **bold** spans & [[life]] + [[energy_shield]] + [[armour]].",
        ];
        for text in samples {
            for allow_armour in [true, false] {
                for bold_fg in [None, Some("#e3cfa0")] {
                    let reference =
                        parse_rich_text_styled(text, "#88b4e6", "#4a6b94", bold_fg, |k| {
                            allow_armour || k != "armour"
                        });
                    match render_tooltip_text(text, "#88b4e6", "#4a6b94", bold_fg, |k| {
                        allow_armour || k != "armour"
                    }) {
                        RenderedTooltipText::Plain => {
                            assert!(
                                reference.links.is_empty(),
                                "plain fast-path missed links for {text}"
                            );
                            assert!(!text.contains("[[") && !text.contains("**"));
                        }
                        RenderedTooltipText::Markup { markup, links } => {
                            assert_eq!(markup, reference.markup, "markup mismatch for {text}");
                            assert_eq!(links, reference.links, "links mismatch for {text}");
                        }
                    }
                }
            }
        }

        // Verify parity across real glossary entries.
        for key in [
            "armour",
            "pdr",
            "armour_vs_ele",
            "evasion",
            "energy_shield",
            "block",
            "ehp",
            "max_hit",
            "resistances",
            "combo_dps",
            "spirit",
        ] {
            let tip = glossary_tooltip(key).expect("glossary entry");
            for field in std::iter::once(tip.summary.as_str())
                .chain(tip.sections.iter().map(|s| s.body.as_str()))
                .chain(tip.note.as_deref())
            {
                let ref_parsed =
                    parse_rich_text_styled(field, "#88b4e6", "#4a6b94", Some("#e3cfa0"), |k| {
                        k != "armour"
                    });
                if let RenderedTooltipText::Markup { markup, links } =
                    render_tooltip_text(field, "#88b4e6", "#4a6b94", Some("#e3cfa0"), |k| {
                        k != "armour"
                    })
                {
                    assert_eq!(markup, ref_parsed.markup, "{key} field mismatch");
                    assert_eq!(links, ref_parsed.links, "{key} links mismatch");
                } else {
                    assert!(ref_parsed.links.is_empty(), "{key} missed links");
                }
            }
        }
    }

    #[test]
    fn direct_pango_attrlist_renderer_matches_reference_plain_and_links() {
        let colors = eu5_tooltip_pango_colors(&UiConfig::default());
        let samples = [
            "Plain text with <angle> & \"quotes\" 'apos' and no markup.",
            "Bold-only **emphasis & <tag>** plus unclosed **tail.",
            "Pair [[armour]] with [[block|Block Chance]] and **bold & <tag>** for slams.",
            "Unclosed **bold and unclosed [[armour tail",
            "Unknown [[not_a_real_key]] and [[not_a_real_key|Custom Label]]",
            "Multiple **bold** spans & [[life]] + [[energy_shield]] + [[armour]].",
        ];
        for text in samples {
            for allow_armour in [true, false] {
                let reference =
                    parse_rich_text_styled(text, "#88b4e6", "#4a6b94", Some("#e3cfa0"), |k| {
                        allow_armour || k != "armour"
                    });
                match render_tooltip_pango_attrs(text, colors, |k| allow_armour || k != "armour") {
                    RenderedPangoText::Plain => {
                        assert!(reference.links.is_empty(), "missed links for {text}");
                        assert_eq!(text, reference.plain_text);
                    }
                    RenderedPangoText::Styled { plain, links, .. } => {
                        assert_eq!(plain, reference.plain_text, "plain mismatch for {text}");
                        assert_eq!(links, reference.links, "links mismatch for {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn tooltip_phrase_line_parser_extracts_icons_tones_and_variation_selectors() {
        let cases = [
            (
                "🛡\u{fe0f} Uses entropy.",
                Some(assets::TIP_SHIELD),
                "row-def",
                "Uses entropy.",
            ),
            (
                "🛡 Offsets bleed.",
                Some(assets::TIP_SHIELD),
                "row-def",
                "Offsets bleed.",
            ),
            (
                "⚔\u{fe0f} Hits harder.",
                Some(assets::TIP_SWORD),
                "row-off",
                "Hits harder.",
            ),
            (
                "✓ Dodges spells.",
                Some(assets::TIP_CHECK),
                "row-pos",
                "Dodges spells.",
            ),
            (
                "⚠\u{fe0f} Zero max hit.",
                Some(assets::TIP_WARN),
                "row-warn",
                "Zero max hit.",
            ),
            (
                "⏳ Trade rate limited.",
                Some(assets::TIP_CLOCK),
                "row-warn",
                "Trade rate limited.",
            ),
            (
                "✕ Cannot whittle.",
                Some(assets::TIP_CROSS),
                "row-neg",
                "Cannot whittle.",
            ),
            (
                "⚒\u{fe0f} Rerolls lowest mod.",
                Some(assets::TIP_CRAFT),
                "row-craft",
                "Rerolls lowest mod.",
            ),
            (
                "✦ Scales from flat.",
                Some(assets::TIP_SPARK),
                "row-craft",
                "Scales from flat.",
            ),
            (
                "★ High value mod.",
                Some(assets::TIP_SPARK),
                "row-craft",
                "High value mod.",
            ),
            (
                "◈ Now: ~3.8 Ex.",
                Some(assets::TIP_VALUE),
                "row-price",
                "Now: ~3.8 Ex.",
            ),
            (
                "• Plain bullet.",
                Some(assets::TIP_BULLET),
                "row-neutral",
                "Plain bullet.",
            ),
            (
                "Plain text paragraph.",
                None,
                "row-neutral",
                "Plain text paragraph.",
            ),
        ];
        for (raw, want_ico, want_cls, want_body) in cases {
            let parsed = parse_tooltip_phrase_line(raw);
            assert_eq!(parsed.icon, want_ico, "icon mismatch for {raw}");
            assert_eq!(parsed.tone_class, want_cls, "tone mismatch for {raw}");
            assert_eq!(parsed.body, want_body, "body mismatch for {raw}");
        }
    }

    #[test]
    fn live_hud_origin_follows_free_drag_even_before_cfg_pos_refreshes() {
        let mon = MonitorMetrics {
            width: 1920,
            height: 1080,
        };
        let cfg_top_right = UiConfig {
            anchor: "top-right".to_string(),
            margin_x: 18,
            margin_y: 18,
            pos_x: None,
            pos_y: None,
            ..UiConfig::default()
        };
        // Free-dragged from top-right to (240, 180) while cfg.pos_x/pos_y are still None:
        assert_eq!(
            resolve_live_hud_origin(&cfg_top_right, (240, 180), 510, 320, mon, true),
            (240, 180)
        );
        // Even without Wayland free-position flag, populated hud_origin beats stale docked fallback:
        assert_eq!(
            resolve_live_hud_origin(&cfg_top_right, (240, 180), 510, 320, mon, false),
            (240, 180)
        );
        // Free-dragged right to (0, 0) on Wayland:
        assert_eq!(
            resolve_live_hud_origin(&cfg_top_right, (0, 0), 510, 320, mon, true),
            (0, 0)
        );
        // Bottom-right docked HUD whose height grew from 320 -> 580 tracks live Y:
        let cfg_bot_right = UiConfig {
            anchor: "bottom-right".to_string(),
            margin_x: 18,
            margin_y: 18,
            pos_x: None,
            pos_y: None,
            ..UiConfig::default()
        };
        assert_eq!(
            resolve_live_hud_origin(&cfg_bot_right, (1392, 742), 510, 580, mon, false),
            (1392, 1080 - 18 - 580)
        );
        // Bottom-right dragged vertically up on Wayland (now free-positioned):
        assert_eq!(
            resolve_live_hud_origin(&cfg_bot_right, (1392, 200), 510, 580, mon, true),
            (1392, 200)
        );
    }

    #[test]
    fn close_grace_verifies_trigger_id_match_so_none_dynamic_closes_stale_tooltip() {
        // Slot 0 is showing trigger 10, but pointer moved onto trigger 20 (Dynamic -> None).
        let vis = [true, false, false, false];
        let hov = [false, false, false, false];
        let slot_tids = [Some(10), None, None, None];
        let hov_tids = [Some(20), None, None, None];
        assert_eq!(
            compute_close_grace_hide_start(&vis, &hov, &slot_tids, &hov_tids),
            Some(0),
            "mismatched root trigger_id must close stale depth-0 tooltip"
        );

        // Matching trigger_id keeps depth-0 open.
        let hov_same = [Some(10), None, None, None];
        assert_eq!(
            compute_close_grace_hide_start(&vis, &hov, &slot_tids, &hov_same),
            None
        );

        // Depth 1 showing chip 101 while pointer moved onto chip 102 inside depth 0:
        // keep depth 0 open and collapse stale depth 1!
        let vis2 = [true, true, false, false];
        let slot_tids2 = [Some(10), Some(101), None, None];
        let hov_tids2 = [None, Some(102), None, None];
        assert_eq!(
            compute_close_grace_hide_start(&vis2, &hov, &slot_tids2, &hov_tids2),
            Some(1)
        );
    }

    #[test]
    fn lock_bar_fraction_quantizes_under_software_cairo_and_completes_at_duration() {
        assert_eq!(compute_lock_bar_fraction(0.0, true), 0.0);
        assert_eq!(compute_lock_bar_fraction(40.0, true), 0.0);
        let step1 = compute_lock_bar_fraction(70.0, true);
        let step1_b = compute_lock_bar_fraction(120.0, true);
        assert!(
            (step1 - step1_b).abs() < 1e-9,
            "same 65ms bucket must match"
        );
        assert!(step1 > 0.1 && step1 < 0.2);
        assert_eq!(
            compute_lock_bar_fraction(LOCK_DURATION_MS as f64, true),
            1.0
        );

        // GPU mode stays smooth and continuous.
        let gpu_a = compute_lock_bar_fraction(70.0, false);
        let gpu_b = compute_lock_bar_fraction(120.0, false);
        assert!(gpu_b > gpu_a + 0.05);
        assert_eq!(
            compute_lock_bar_fraction(LOCK_DURATION_MS as f64, false),
            1.0
        );
    }
}
