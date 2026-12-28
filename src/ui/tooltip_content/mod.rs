//! EU5 / Paradox-style PoE 2 tooltip content engine.
//!
//! Written in plain, direct English grounded in verified Path of Exile 2 Wiki mechanics
//! (`poe2wiki.net`). Every tooltip answers one simple question: *"If a player hovers this,
//! what do they actually need to know to play or trade better?"*
//!
//! Inline syntax:
//! - `[[key]]` or `[[key|Label]]` -> highlighted hoverable nested keyword (drill-down up to depth 4)
//! - `**text**` -> Pango `<b>text</b>` bold emphasis (no raw markdown ever shown on screen)
//! - Optional `wiki_url` -> verified `https://www.poe2wiki.net/wiki/...` link button in locked tooltips.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Structured section inside an EU5-style tooltip card (e.g. `In Practice`, `How It Scales`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TooltipSection {
    pub heading: String,
    pub body: String,
}

/// Complete EU5-style rich tooltip payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RichTooltip {
    pub title: String,
    /// Category pill color:
    /// `"modifier"`, `"stat"`, `"defense"`, `"offense"`, `"pricing"`, `"build"`,
    /// `"mechanic"`, `"control"`, `"waystone"`.
    pub category: &'static str,
    /// Optional compact right-side header tag (e.g. `"Prefix · T2"`, `"75% / 75%"`, `"Keystone"`).
    pub badge: Option<String>,
    /// 1–2 direct plain-English sentences explaining what this does in game (supports `[[key]]` & `**bold**`).
    pub summary: String,
    /// Practical breakdown sections (supports `[[key]]` & `**bold**`).
    pub sections: Vec<TooltipSection>,
    /// Optional rule-of-thumb / actionable takeaway (supports `[[key]]` & `**bold**`).
    pub note: Option<String>,
    /// Optional verified `https://www.poe2wiki.net/wiki/...` reference page shown as a link button.
    pub wiki_url: Option<&'static str>,
    /// Optional verified official `https://www.pathofexile.com/forum/view-forum/...` board link.
    pub forum_url: Option<&'static str>,
    /// Extra glossary keys to expose in the bottom "Nested Concepts" chip bar (merged & deduped
    /// with every `[[key]]` found in `summary`, `sections`, and `note`).
    pub keywords: Vec<&'static str>,
}

impl RichTooltip {
    pub(crate) fn new(
        title: impl Into<String>,
        category: &'static str,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            category,
            badge: None,
            summary: summary.into(),
            sections: Vec::new(),
            note: None,
            wiki_url: None,
            forum_url: None,
            keywords: Vec::new(),
        }
    }

    pub(crate) fn badge(mut self, b: impl Into<String>) -> Self {
        let s = b.into();
        if !s.trim().is_empty() {
            self.badge = Some(s);
        }
        self
    }

    pub(crate) fn section(mut self, heading: impl Into<String>, body: impl Into<String>) -> Self {
        let h = heading.into();
        let b = body.into();
        if !b.trim().is_empty() {
            self.sections.push(TooltipSection {
                heading: h,
                body: b,
            });
        }
        self
    }

    pub(crate) fn note(mut self, n: impl Into<String>) -> Self {
        let s = n.into();
        if !s.trim().is_empty() {
            self.note = Some(s);
        }
        self
    }

    pub(crate) fn wiki(mut self, url: &'static str) -> Self {
        self.wiki_url = Some(url);
        self
    }

    #[allow(dead_code)]
    pub(crate) fn forum(mut self, url: &'static str) -> Self {
        self.forum_url = Some(url);
        self
    }

    /// Resolves the best verified PoE 2 Wiki URL for this tooltip: uses explicit `wiki_url`,
    /// or inherits the first linked glossary concept's verified Wiki URL on non-control cards.
    pub(crate) fn resolved_wiki_url(&self) -> Option<&'static str> {
        if let Some(u) = self.wiki_url.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(u);
        }
        if self.category == "control" {
            return None;
        }
        let wiki_for_raw = |raw: &str| -> Option<&'static str> {
            let idx = lookup_glossary_index(raw)?;
            glossary_entry_at(idx).wiki
        };
        if let Some(u) = extract_inline_keys(&self.summary).find_map(wiki_for_raw) {
            return Some(u);
        }
        for sec in &self.sections {
            if let Some(u) = extract_inline_keys(&sec.body).find_map(wiki_for_raw) {
                return Some(u);
            }
        }
        if let Some(n) = &self.note
            && let Some(u) = extract_inline_keys(n).find_map(wiki_for_raw)
        {
            return Some(u);
        }
        if let Some(u) = self.keywords.iter().copied().find_map(wiki_for_raw) {
            return Some(u);
        }
        default_wiki_url_for_category(self.category)
    }

    /// Resolves the best official Path of Exile 2 Forum board URL for this tooltip.
    pub(crate) fn resolved_forum_url(&self) -> Option<&'static str> {
        if let Some(u) = self.forum_url.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(u);
        }
        default_forum_url_for_category(self.category)
    }

    pub(crate) fn keywords(mut self, keys: &[&'static str]) -> Self {
        self.keywords.extend_from_slice(keys);
        self
    }

    /// Collects all unique valid glossary keys referenced anywhere in this tooltip (inline
    /// `[[key]]` links first, then explicit `self.keywords`), preserving display order.
    #[cfg(test)]
    pub(crate) fn all_keyword_keys(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        let mut push_key = |raw: &str| {
            if let Some(canon) = canonical_glossary_key(raw)
                && !out.contains(&canon)
            {
                out.push(canon);
            }
        };
        for span in extract_inline_keys(&self.summary) {
            push_key(span);
        }
        for sec in &self.sections {
            for span in extract_inline_keys(&sec.body) {
                push_key(span);
            }
        }
        if let Some(n) = &self.note {
            for span in extract_inline_keys(n) {
                push_key(span);
            }
        }
        for &k in &self.keywords {
            push_key(k);
        }
        out
    }
}

/// Parsed inline text with plain text, Pango markup, and exact UTF-8 byte spans for every valid
/// `[[key|Label]]` link so `pango::Layout::xy_to_index` can hit-test hovered inline keywords.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct ParsedRichText {
    /// Populated in `#[cfg(test)]` for exact plain-text assertions; left empty (`String::new()`,
    /// zero heap allocation) in production builds where only `markup` and `links` byte ranges are used.
    pub plain_text: String,
    pub markup: String,
    pub links: Vec<(std::ops::Range<usize>, &'static str)>,
}

/// Appends Pango-escaped text directly into `out` in contiguous slices (zero intermediate Strings).
#[cfg(test)]
#[inline]
pub(crate) fn push_escaped_pango(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut copy_start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&apos;",
            _ => continue,
        };
        if copy_start < i {
            out.push_str(&s[copy_start..i]);
        }
        out.push_str(esc);
        copy_start = i + 1;
    }
    if copy_start < s.len() {
        out.push_str(&s[copy_start..]);
    }
}

/// Zero-allocation iterator yielding every raw inline `[[key]]` / `[[key|Label]]` key borrowed
/// directly from `text`.
fn extract_inline_keys(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        while let Some(open) = text.find("[[") {
            let after = &text[open + 2..];
            let close = after.find("]]")?;
            let token = &after[..close];
            text = &after[close + 2..];
            let key = match token.split_once('|') {
                Some((k, _)) => k.trim(),
                None => token.trim(),
            };
            if !key.is_empty() {
                return Some(key);
            }
        }
        None
    })
}

/// Plain-text byte offset tracker: tracks only `usize` in production (zero heap allocation),
/// and also builds `plain_text: String` under `#[cfg(test)]` for exact plain-text assertions.
#[cfg(test)]
struct PlainTracker {
    len: usize,
    buf: String,
}

#[cfg(test)]
impl PlainTracker {
    #[inline]
    fn new(cap: usize) -> Self {
        Self {
            len: 0,
            buf: String::with_capacity(cap),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn push_str(&mut self, s: &str) {
        self.len += s.len();
        self.buf.push_str(s);
    }

    #[inline]
    fn into_string(self) -> String {
        self.buf
    }
}

/// Appends plain text with `**bold**` markers converted into Pango bold markup (`<b>...</b>` or
/// `<span foreground="…" weight="bold">...</span>`) while advancing `plain` free of raw asterisks
/// so Pango layout byte indices match `links` exactly.
#[cfg(test)]
fn push_text_with_bold(
    seg: &str,
    plain: &mut PlainTracker,
    markup: &mut String,
    bold_fg_hex: Option<&str>,
) {
    if seg.is_empty() {
        return;
    }
    if !seg.contains("**") {
        plain.push_str(seg);
        push_escaped_pango(seg, markup);
        return;
    }
    let mut rest = seg;
    while let Some(open) = rest.find("**") {
        let before = &rest[..open];
        if !before.is_empty() {
            plain.push_str(before);
            push_escaped_pango(before, markup);
        }

        let after = &rest[open + 2..];
        if let Some(close) = after.find("**") {
            let bold_txt = &after[..close];
            plain.push_str(bold_txt);
            if let Some(fg) = bold_fg_hex {
                markup.push_str("<span foreground=\"");
                markup.push_str(fg);
                markup.push_str("\" weight=\"bold\">");
                push_escaped_pango(bold_txt, markup);
                markup.push_str("</span>");
            } else {
                markup.push_str("<b>");
                push_escaped_pango(bold_txt, markup);
                markup.push_str("</b>");
            }
            rest = &after[close + 2..];
        } else {
            // Unclosed `**`: emit literally.
            plain.push_str("**");
            markup.push_str("**");
            rest = after;
        }
    }
    if !rest.is_empty() {
        plain.push_str(rest);
        push_escaped_pango(rest, markup);
    }
}

/// Parses `[[key]]` / `[[key|Display]]` links and `**bold**` emphasis (optionally tinted with
/// `bold_fg_hex`) into Pango markup plus exact plain-text UTF-8 byte ranges for inline hover
/// hit-testing.
///
/// Links for which `is_interactive(canonical_key)` returns `false` (for example ancestor keys
/// already open in the stack, or any key at `MAX_DEPTH`) render as plain escaped text with no
/// underline span and are omitted from `links`.
#[cfg(test)]
pub(crate) fn parse_rich_text_styled<F: FnMut(&str) -> bool>(
    text: &str,
    kw_fg_hex: &str,
    kw_underline_hex: &str,
    bold_fg_hex: Option<&str>,
    mut is_interactive: F,
) -> ParsedRichText {
    let mut plain = PlainTracker::new(text.len());
    let mut markup = String::with_capacity(text.len() + 96);
    let mut links: Vec<(std::ops::Range<usize>, &'static str)> = Vec::new();

    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        let prefix = &rest[..open];
        push_text_with_bold(prefix, &mut plain, &mut markup, bold_fg_hex);

        let after = &rest[open + 2..];
        let Some(close) = after.find("]]") else {
            push_text_with_bold(&rest[open..], &mut plain, &mut markup, bold_fg_hex);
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
            if is_interactive(canon) {
                links.push((start..end, canon));
                markup.push_str("<span foreground=\"");
                markup.push_str(kw_fg_hex);
                markup.push_str("\" underline=\"low\" underline_color=\"");
                markup.push_str(kw_underline_hex);
                markup.push_str("\" weight=\"semibold\">");
                push_escaped_pango(display, &mut markup);
                markup.push_str("</span>");
            } else {
                push_escaped_pango(display, &mut markup);
            }
        } else {
            let fallback = custom_lbl.filter(|s| !s.is_empty()).unwrap_or(raw_key);
            plain.push_str(fallback);
            push_escaped_pango(fallback, &mut markup);
        }
        rest = &after[close + 2..];
    }
    if !rest.is_empty() {
        push_text_with_bold(rest, &mut plain, &mut markup, bold_fg_hex);
    }

    ParsedRichText {
        plain_text: plain.into_string(),
        markup,
        links,
    }
}

/// Parses `[[key]]` / `[[key|Display]]` links and plain `<b>` bold emphasis into Pango markup.
#[cfg(test)]
pub(crate) fn parse_rich_text_filtered<F: FnMut(&str) -> bool>(
    text: &str,
    kw_fg_hex: &str,
    kw_underline_hex: &str,
    is_interactive: F,
) -> ParsedRichText {
    parse_rich_text_styled(text, kw_fg_hex, kw_underline_hex, None, is_interactive)
}

/// Parses `[[key]]` / `[[key|Display]]` links and `**bold**` emphasis into Pango markup plus
/// exact plain-text UTF-8 byte ranges for inline hover hit-testing (all valid links interactive).
#[cfg(test)]
pub(crate) fn parse_rich_text(
    text: &str,
    kw_fg_hex: &str,
    kw_underline_hex: &str,
) -> ParsedRichText {
    parse_rich_text_filtered(text, kw_fg_hex, kw_underline_hex, |_| true)
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. POE 2 EU5 NESTED GLOSSARY (PLAIN ENGLISH + VERIFIED POE2WIKI.NET LINKS)
// ═══════════════════════════════════════════════════════════════════════════

pub(super) struct GlossaryEntry {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) category: &'static str,
    pub(super) summary: &'static str,
    pub(super) in_practice: &'static str,
    pub(super) note: Option<&'static str>,
    pub(super) wiki: Option<&'static str>,
}

mod craft;
mod glossary_core;
mod glossary_systems;
mod hud_build;
mod modifiers;
mod price_maps;

use glossary_core::GLOSSARY_CORE;
use glossary_systems::GLOSSARY_SYSTEMS;

pub(crate) use craft::*;
pub(crate) use hud_build::*;
pub(crate) use modifiers::*;
pub(crate) use price_maps::*;

pub(super) fn all_glossary_entries() -> impl Iterator<Item = &'static GlossaryEntry> {
    GLOSSARY_CORE.iter().chain(GLOSSARY_SYSTEMS.iter())
}

fn glossary_entry_at(idx: usize) -> &'static GlossaryEntry {
    if idx < GLOSSARY_CORE.len() {
        &GLOSSARY_CORE[idx]
    } else {
        &GLOSSARY_SYSTEMS[idx - GLOSSARY_CORE.len()]
    }
}

const GLOSSARY_ALIASES: &[(&str, &str)] = &[
    ("ar", "armour"),
    ("armor", "armour"),
    ("ev", "evasion"),
    ("evade", "evasion"),
    ("evade_chance", "evasion"),
    ("es", "energy_shield"),
    ("effective_hp", "ehp"),
    ("total_ehp", "ehp"),
    ("worst_max_hit", "max_hit"),
    ("res", "resistances"),
    ("resist", "resistances"),
    ("resists", "resistances"),
    ("elemental_resistances", "resistances"),
    ("fire_res", "resistances"),
    ("cold_res", "resistances"),
    ("light_res", "resistances"),
    ("lightning_res", "resistances"),
    ("res_cap", "resistance_cap"),
    ("cap", "resistance_cap"),
    ("chaos_res", "chaos_resistance"),
    ("ci", "chaos_inoculation"),
    ("max_life", "life"),
    ("hp", "life"),
    ("ms", "move_speed"),
    ("movement_speed", "move_speed"),
    ("iir", "item_rarity"),
    ("rarity", "item_rarity"),
    ("ilvl", "item_level"),
    ("ilv", "item_level"),
    ("q20", "quality"),
    ("runes", "sockets_runes"),
    ("sockets", "sockets_runes"),
    ("tier", "mod_tier"),
    ("pre", "prefix"),
    ("suf", "suffix"),
    ("crit", "crit_chance"),
    ("crit_multi", "crit_damage"),
    ("crit_bonus", "crit_damage"),
    ("speed", "attack_cast_speed"),
    ("aps", "attack_cast_speed"),
    ("cast_speed", "attack_cast_speed"),
    ("attack_speed", "attack_cast_speed"),
    ("sell", "sell_callout"),
    ("sell_threshold", "sell_callout"),
    ("instant", "instant_buyout"),
    ("fixer", "price_fixer"),
    ("price_fixers", "price_fixer"),
    ("q25", "quick_sell"),
    ("q50", "fair_value"),
    ("q75", "patient_price"),
    ("q25_q75", "price_spread"),
    ("vs", "baseline_vs"),
    ("stun", "stun_threshold"),
    ("ailment", "ailment_threshold"),
    ("chill", "freeze"),
    ("local", "local_vs_global"),
    ("global", "local_vs_global"),
    ("more", "increased_vs_more"),
    ("increased", "increased_vs_more"),
    ("str", "strength"),
    ("dex", "dexterity"),
    ("int", "intelligence"),
    ("whittle", "whittling"),
    ("omen_of_whittling", "whittling"),
    ("fracture", "fracturing_orb"),
    ("fractured", "fracturing_orb"),
    ("desecrated", "desecrated_mods"),
    ("abyssal_bone", "desecrated_mods"),
    ("abyssal_bones", "desecrated_mods"),
    ("echoes", "abyssal_echoes"),
    ("omen_of_abyssal_echoes", "abyssal_echoes"),
    ("bloodforged", "bloodmarked"),
    ("bloodvial", "bloodmarked"),
    ("bloodvials", "bloodmarked"),
    ("crystallization", "crystallisation"),
    ("sinistral_crystallisation", "crystallisation"),
    ("dextral_crystallisation", "crystallisation"),
    ("sanctify", "sanctification"),
    ("omen_of_sanctification", "sanctification"),
    ("ilvl_cutoff", "ilvl_breakpoints"),
    ("ilvl_cutoffs", "ilvl_breakpoints"),
    ("drop_tier", "drop_tier_vs_mod_tier"),
    ("reforging_bench", "reforge_3to1"),
    ("3_to_1", "reforge_3to1"),
    ("3to1", "reforge_3to1"),
    ("anoint", "amulet_anoint"),
    ("instill", "amulet_anoint"),
    ("instilling", "amulet_anoint"),
    ("base_caps", "craft_base_caps"),
    ("affix_caps", "craft_base_caps"),
    ("ange", "ange_safe_floor"),
    ("safe_floor", "ange_safe_floor"),
    ("ange_floor", "ange_safe_floor"),
    ("sleeper", "meta_sleeper"),
    ("sleeper_mod", "meta_sleeper"),
    ("breakage", "build_breakage"),
    ("equip_breakage", "build_breakage"),
    ("weighted_sum", "weighted_sum_trade"),
    ("weighted_trade", "weighted_sum_trade"),
    ("es_stun", "ci_stun_freeze"),
    ("ci_stun", "ci_stun_freeze"),
    ("freeze_threshold", "ci_stun_freeze"),
    ("weight_provenance", "craft_weights_provenance"),
    ("craft_provenance", "craft_weights_provenance"),
    ("provenance", "craft_weights_provenance"),
    ("wallet", "craft_wallet"),
    ("crafting_wallet", "craft_wallet"),
    ("regex", "stash_regex"),
    ("maps_regex", "stash_regex"),
    ("vendor_regex", "stash_regex"),
    ("session_tracker", "map_session"),
    ("div_per_hour", "map_session"),
    ("maps_session", "map_session"),
    ("tablet", "precursor_tablet"),
    ("tablets", "precursor_tablet"),
    ("precursor_tablets", "precursor_tablet"),
    ("relic", "sekhema_relic"),
    ("relics", "sekhema_relic"),
    ("sekhema_relics", "sekhema_relic"),
    ("mdp_plan", "craft_mdp_plan"),
    ("craft_plan", "craft_mdp_plan"),
    ("craft_solver", "craft_mdp_plan"),
    ("budget_dp", "budget_survival_dp"),
    ("budget_survival", "budget_survival_dp"),
    ("max_budget", "budget_survival_dp"),
    ("monte_carlo", "mc_percentiles"),
    ("mc_bar", "mc_percentiles"),
    ("cost_distribution", "mc_percentiles"),
    ("virtual_bench", "virtual_craft_bench"),
    ("craft_sandbox", "virtual_craft_bench"),
    ("craft_sim", "virtual_craft_bench"),
    ("craft_vs_buy", "craft_vs_buy_trade"),
    ("buy_similar", "craft_vs_buy_trade"),
];

struct GlossaryIndex {
    /// Canonical lowercase key & normalized aliases -> index in `GLOSSARY`.
    by_key: HashMap<&'static str, usize>,
    /// Lowercase `GlossaryEntry::label` -> index in `GLOSSARY`.
    by_label_lower: HashMap<Box<str>, usize>,
}

fn glossary_index() -> &'static GlossaryIndex {
    static IDX: OnceLock<GlossaryIndex> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut by_key = HashMap::with_capacity(
            GLOSSARY_CORE.len() + GLOSSARY_SYSTEMS.len() + GLOSSARY_ALIASES.len() + 16,
        );
        let mut by_label_lower =
            HashMap::with_capacity(GLOSSARY_CORE.len() + GLOSSARY_SYSTEMS.len() + 16);
        for (i, e) in all_glossary_entries().enumerate() {
            by_key.insert(e.key, i);
            by_label_lower
                .entry(e.label.to_ascii_lowercase().into_boxed_str())
                .or_insert(i);
        }
        for &(alias, canonical) in GLOSSARY_ALIASES {
            if let Some(&i) = by_key.get(canonical) {
                by_key.entry(alias).or_insert(i);
            }
        }
        GlossaryIndex {
            by_key,
            by_label_lower,
        }
    })
}

/// O(1) glossary lookup with zero heap allocations on canonical keys, aliases, and <=96-byte
/// normalized keys/labels via stack-buffer normalization.
fn lookup_glossary_index(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let idx = glossary_index();
    // Ultra-fast path: already-canonical snake_case key or lowercase alias (1 hash probe, 0 alloc).
    if let Some(&i) = idx.by_key.get(trimmed) {
        return Some(i);
    }
    // Stack-buffer fast path (zero heap allocation for <=96 bytes).
    // `u8::to_ascii_lowercase` and replacing ASCII `' '` / `'-'` with `'_'` preserve UTF-8 validity.
    const STACK_CAP: usize = 96;
    if trimmed.len() <= STACK_CAP {
        let mut norm_buf = [0u8; STACK_CAP];
        let mut lbl_buf = [0u8; STACK_CAP];
        for (i, &b) in trimmed.as_bytes().iter().enumerate() {
            let low = b.to_ascii_lowercase();
            lbl_buf[i] = low;
            norm_buf[i] = if low == b' ' || low == b'-' {
                b'_'
            } else {
                low
            };
        }
        if let Ok(norm_s) = std::str::from_utf8(&norm_buf[..trimmed.len()]) {
            if norm_s == "other" {
                return None;
            }
            if let Some(&i) = idx.by_key.get(norm_s) {
                return Some(i);
            }
        }
        if let Ok(lbl_s) = std::str::from_utf8(&lbl_buf[..trimmed.len()]) {
            return idx.by_label_lower.get(lbl_s).copied();
        }
    }

    let lbl_low = trimmed.to_ascii_lowercase();
    let norm = lbl_low.replace([' ', '-'], "_");
    if norm == "other" {
        return None;
    }
    if let Some(&i) = idx.by_key.get(norm.as_str()) {
        return Some(i);
    }
    idx.by_label_lower.get(lbl_low.as_str()).copied()
}

/// Resolves a glossary key (including common aliases) to its canonical static key.
pub(crate) fn canonical_glossary_key(raw: &str) -> Option<&'static str> {
    lookup_glossary_index(raw).map(|i| glossary_entry_at(i).key)
}

pub(crate) fn glossary_short_label(key: &str) -> &'static str {
    lookup_glossary_index(key).map_or("Concept", |i| glossary_entry_at(i).label)
}

/// Official live Path of Exile 2 Forum board URLs (`pathofexile.com/forum/view-forum/...`).
pub(super) const FORUM_POE2_PATCH_NOTES: &str = "https://www.pathofexile.com/forum/view-forum/2212";
pub(super) const FORUM_POE2_TRADING: &str = "https://www.pathofexile.com/forum/view-forum/2215";
pub(super) const FORUM_POE2_BUILDS: &str = "https://www.pathofexile.com/forum/view-forum/2216";
pub(super) const FORUM_POE2_DISCUSSION: &str = "https://www.pathofexile.com/forum/view-forum/2217";

pub(super) fn default_forum_url_for_category(category: &str) -> Option<&'static str> {
    match category {
        "build" => Some(FORUM_POE2_BUILDS),
        "pricing" => Some(FORUM_POE2_TRADING),
        "defense" | "offense" | "stat" | "modifier" | "mechanic" | "waystone" => {
            Some(FORUM_POE2_DISCUSSION)
        }
        _ => None,
    }
}

pub(super) fn default_wiki_url_for_category(category: &str) -> Option<&'static str> {
    match category {
        "defense" => Some("https://www.poe2wiki.net/wiki/Defence"),
        "offense" => Some("https://www.poe2wiki.net/wiki/Damage"),
        "pricing" => Some("https://www.poe2wiki.net/wiki/Trading"),
        "waystone" => Some("https://www.poe2wiki.net/wiki/Waystone"),
        "mechanic" => Some("https://www.poe2wiki.net/wiki/Crafting"),
        "build" => Some("https://www.poe2wiki.net/wiki/Passive_skill"),
        _ => None,
    }
}

/// Builds a full EU5 `RichTooltip` for any glossary keyword (used for nested drill-down).
pub(crate) fn glossary_tooltip(key: &str) -> Option<RichTooltip> {
    let e = glossary_entry_at(lookup_glossary_index(key)?);
    let mut tip = RichTooltip::new(e.label, e.category, e.summary)
        .badge("PoE 2 Concept")
        .section("In Practice", e.in_practice);
    if let Some(n) = e.note {
        tip = tip.note(n);
    }
    if let Some(w) = e.wiki {
        tip = tip.wiki(w);
    }
    let forum = match e.key {
        "bloodmarked" | "desecrated_mods" | "abyssal_echoes" | "sanctification" => {
            Some(FORUM_POE2_PATCH_NOTES)
        }
        _ => default_forum_url_for_category(e.category),
    };
    if let Some(f) = forum {
        tip = tip.forum(f);
    }
    Some(tip)
}

pub(super) fn fmt_ex_plain(ex: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 {
        return "0 Ex".to_string();
    }
    if ex >= 10.0 {
        format!("{ex:.0} Ex")
    } else if (ex - ex.round()).abs() < 0.05 {
        format!("{:.0} Ex", ex.round())
    } else {
        format!("{ex:.1} Ex")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pob::archetypes::*;
    use crate::types::*;

    #[test]
    fn every_glossary_entry_has_unique_key_valid_links_clean_prose_and_valid_wiki_urls() {
        const BANNED_SLOP: [&str; 12] = [
            "delve",
            "crucial",
            "leverage",
            "utilize",
            "comprehensive",
            "seamless",
            "elevate",
            "empower",
            "harness",
            "poe2m",
            "out-of-distribution",
            "no-arbitrage",
        ];
        let mut seen = std::collections::HashSet::new();
        for entry in all_glossary_entries() {
            assert!(
                seen.insert(entry.key),
                "duplicate glossary key: {}",
                entry.key
            );
            assert!(!entry.summary.trim().is_empty(), "{} summary", entry.key);
            assert!(
                !entry.in_practice.trim().is_empty(),
                "{} in_practice",
                entry.key
            );
            if let Some(url) = entry.wiki {
                assert!(
                    crate::cli::is_safe_wiki_url(url),
                    "invalid wiki URL on {}: {url}",
                    entry.key
                );
            }
            let tip = glossary_tooltip(entry.key).expect("glossary_tooltip must resolve");
            if entry.category != "control" {
                let w = tip.resolved_wiki_url().unwrap_or_else(|| {
                    panic!("non-control glossary '{}' missing wiki URL", entry.key)
                });
                assert!(
                    crate::cli::is_safe_wiki_url(w),
                    "invalid resolved wiki URL on {}: {w}",
                    entry.key
                );
                let f = tip.resolved_forum_url().unwrap_or_else(|| {
                    panic!("non-control glossary '{}' missing forum URL", entry.key)
                });
                assert!(
                    crate::cli::is_safe_forum_url(f),
                    "invalid resolved forum URL on {}: {f}",
                    entry.key
                );
            }
            for txt in [entry.summary, entry.in_practice]
                .into_iter()
                .chain(entry.note)
            {
                assert!(
                    !txt.contains('`'),
                    "raw backtick leaked into user-facing text on '{}': {txt}",
                    entry.key
                );
                assert!(
                    !txt.contains('—'),
                    "em-dash leaked into glossary '{}': {txt}",
                    entry.key
                );
                assert!(
                    !txt.contains("->"),
                    "ASCII arrow leaked into glossary '{}': {txt}",
                    entry.key
                );
                let low = txt.to_ascii_lowercase();
                for slop in BANNED_SLOP {
                    assert!(
                        !low.contains(slop),
                        "banned slop token '{slop}' in glossary '{}': {txt}",
                        entry.key
                    );
                }
                let parsed = parse_rich_text(txt, "#e6cc80", "#8c682b");
                assert!(
                    !parsed.plain_text.contains("**"),
                    "unclosed bold marker on '{}': {}",
                    entry.key,
                    parsed.plain_text
                );
                for raw_key in extract_inline_keys(txt) {
                    let canon = canonical_glossary_key(raw_key).unwrap_or_else(|| {
                        panic!(
                            "broken inline link [[{raw_key}]] inside glossary entry '{}'",
                            entry.key
                        )
                    });
                    assert_ne!(
                        canon, entry.key,
                        "self-referential link [[{raw_key}]] inside glossary entry '{}'",
                        entry.key
                    );
                }
            }
        }
        assert!(
            (GLOSSARY_CORE.len() + GLOSSARY_SYSTEMS.len()) >= 65,
            "expected rich glossary, got {}",
            (GLOSSARY_CORE.len() + GLOSSARY_SYSTEMS.len())
        );
    }

    #[test]
    fn rich_text_parser_handles_links_bold_and_exact_byte_spans() {
        let parsed = parse_rich_text(
            "Boosts **real** [[armour]] & [[resistance_cap|75% Cap]] (<script>)",
            "#e6cc80",
            "#c8a86b",
        );
        assert_eq!(parsed.plain_text, "Boosts real Armour & 75% Cap (<script>)");
        assert_eq!(parsed.links.len(), 2);
        assert_eq!(&parsed.plain_text[parsed.links[0].0.clone()], "Armour");
        assert_eq!(parsed.links[0].1, "armour");
        assert_eq!(&parsed.plain_text[parsed.links[1].0.clone()], "75% Cap");
        assert_eq!(parsed.links[1].1, "resistance_cap");
        assert!(parsed.markup.contains("<b>real</b>"));
        assert!(parsed.markup.contains("&amp;"));
        assert!(parsed.markup.contains("&lt;script&gt;"));
        assert!(parsed.markup.contains("foreground=\"#e6cc80\""));
    }

    #[test]
    fn modifier_explainer_distinguishes_local_vs_global_and_attaches_wiki_links() {
        let shield_ar = explain_modifier_line(
            "73% increased Armour",
            Some("PRE"),
            Some(2),
            Some(88),
            Some("Pinned"),
            Some("Weapon 2 (Shield)"),
        );
        assert_eq!(shield_ar.title, "Armour Rating");
        assert_eq!(shield_ar.badge.as_deref(), Some("Prefix · T2 · 88% roll"));
        assert_eq!(
            shield_ar.wiki_url,
            Some("https://www.poe2wiki.net/wiki/Armour")
        );
        assert!(
            shield_ar.sections.iter().any(|s| s.body.contains("LOCAL")),
            "armour on shield must explain LOCAL scaling"
        );
        assert!(shield_ar.all_keyword_keys().contains(&"local_vs_global"));

        let ring_life = explain_modifier_line(
            "+77 to maximum Life",
            Some("PRE"),
            Some(3),
            None,
            Some("Guide"),
            Some("Ring 1"),
        );
        assert_eq!(ring_life.title, "Maximum Life");
        assert_eq!(
            ring_life.wiki_url,
            Some("https://www.poe2wiki.net/wiki/Life")
        );

        let stun =
            explain_modifier_line("+9 to Stun Threshold", Some("SUF"), None, None, None, None);
        assert_eq!(stun.title, "Stun Threshold");
        assert_eq!(stun.wiki_url, Some("https://www.poe2wiki.net/wiki/Stun"));

        let skills = explain_modifier_line(
            "+3 to Level of all Melee Skills",
            Some("SUF"),
            Some(1),
            Some(100),
            None,
            Some("Weapon 1"),
        );
        assert_eq!(skills.title, "+Level of Skills");
        assert!(skills.all_keyword_keys().contains(&"mana_cost"));

        let ele_ar = explain_modifier_line(
            "28% of Armour also applies to Elemental Damage",
            Some("SUF"),
            None,
            None,
            None,
            Some("Body Armour"),
        );
        assert_eq!(ele_ar.title, "Armour Applies to Elemental Damage");

        // Regression checks for modifier pattern shadowing (MEDIUM #18)
        let es_rech = explain_modifier_line(
            "30% increased Energy Shield Recharge Rate",
            Some("SUF"),
            None,
            None,
            None,
            Some("Body Armour"),
        );
        assert_eq!(es_rech.title, "Energy Shield Recharge");

        let ar_break = explain_modifier_line(
            "25% increased Armour Break",
            Some("SUF"),
            None,
            None,
            None,
            Some("Weapon 1"),
        );
        assert_eq!(ar_break.title, "Armour Break");

        let min_spd = explain_modifier_line(
            "Minions have 15% increased Attack Speed",
            Some("SUF"),
            None,
            None,
            None,
            Some("Weapon 1"),
        );
        assert_eq!(min_spd.title, "Minion / Ally Modifier");

        let min_res = explain_modifier_line(
            "Minions have +14% to all Elemental Resistances",
            Some("SUF"),
            None,
            None,
            None,
            Some("Helmet"),
        );
        assert_eq!(min_res.title, "Minion / Ally Modifier");

        let min_lvl = explain_modifier_line(
            "+3 to Level of all Minion Skills",
            Some("SUF"),
            None,
            None,
            None,
            Some("Helmet"),
        );
        assert_eq!(min_lvl.title, "+Level of Skills");
    }

    #[test]
    fn ehp_inf_and_empty_nan_guards_render_cleanly() {
        let mut ev = SlotEvaluation::default();
        ev.deltas.old_ehp = 20_000.0;
        ev.deltas.old_ehp_inf = false;
        ev.deltas.new_ehp = 0.0;
        ev.deltas.new_ehp_inf = true;
        let ehp_tip = explain_hero_kpi("EFF. HP", &ev);
        assert_eq!(ehp_tip.badge.as_deref(), Some("20.0k → ∞"));

        let demand = ItemDemandReport {
            features: crate::pob::archetypes::ItemDemandFeatures {
                meta_demand_share: 0.25,
                primary_role: String::new(),
                matching_build_count: 2,
                ..Default::default()
            },
            ..Default::default()
        };
        let md_tip = explain_meta_demand(&demand, false);
        assert!(!md_tip.summary.contains("(role:"));

        let comp = ComparableListing {
            price_ex: 10.0,
            similarity_pct: 85,
            age_label: String::new(),
            age_hours: f64::NAN,
            base_type: String::new(),
            summary: "+80 Life".to_string(),
            ..Default::default()
        };
        let c_tip = explain_comp_listing(&comp, 300.0);
        assert_eq!(c_tip.badge.as_deref(), Some("Sim 85%"));
        assert_eq!(c_tip.sections[0].body, "+80 Life");

        let nan_filter = PriceFilterSpec {
            label: "+# to maximum Life".to_string(),
            enabled: true,
            min_value: Some(f64::NAN),
            item_value: f64::NAN,
            ..Default::default()
        };
        let f_tip = explain_price_filter_row(&nan_filter, Some("Ring 1"));
        assert!(!f_tip.sections.iter().any(|s| s.body.contains("NaN")));
        assert!(
            !f_tip.note.as_deref().is_some_and(|n| n.contains("NaN")),
            "non-finite item_value must not leak NaN into note: {:?}",
            f_tip.note
        );
    }

    #[test]
    fn all_prop_chips_slots_sections_and_controls_produce_clean_tooltips() {
        for chip in [
            "412 DPS",
            "153 AR",
            "240 EV",
            "180 ES",
            "26% Blk",
            "Lv 20",
            "1P/2S open",
            "1 empty socket",
            "Q0",
            "Q20",
            "iLv 82",
            "Corrupted",
            "Equipped",
            "Stack: 10×",
            "Area Lv 79",
            "Rarity +80%",
            "Pack +25%",
            "Drop +120%",
        ] {
            let t = explain_prop_chip(chip);
            assert_clean_tooltip(chip, &t);
        }
        for slot in [
            "HELMET",
            "BODY ARMOUR",
            "BOOTS",
            "GLOVES",
            "BELT",
            "RING 1",
            "AMULET",
            "WEAPON 1",
            "WEAPON 2",
            "T15 WAYSTONE",
        ] {
            let t = explain_slot_badge(slot);
            assert_clean_tooltip(slot, &t);
        }
        for sec in [
            "KEY CHANGES",
            "AFFIXES  ·  BY IMPORTANCE",
            "SKILLS & COMBO DPS",
            "DEFENSES, RESISTS & KEY STATS",
            "PRICE DISTRIBUTION",
            "SEARCH CRITERIA",
            "TOP COMPARABLE LISTINGS",
            "DETECTED ARCHETYPE & COMBOS",
            "SKILL COMBO MATRIX",
            "WEAPON SET 1 ↔ SET 2",
        ] {
            let t = explain_section_header(sec);
            assert_clean_tooltip(sec, &t);
        }
        for col in ["Metric", "Now", "New", "Change"] {
            let t = explain_table_column(col);
            assert_clean_tooltip(col, &t);
        }
        for ctl in [
            "drag",
            "scale",
            "vs",
            "dock",
            "pin",
            "sync",
            "compact",
            "close",
            "hist_prev",
            "hist_next",
            "equip",
            "tab_summary",
            "tab_breakdown",
            "tab_full_pob",
            "tab_guide",
            "tab_price",
            "tab_craft",
            "opt_same_base",
            "opt_instant",
            "opt_corrupted",
            "opt_roll",
            "act_reprice",
            "act_open_trade",
            "act_sell_strict",
            "guide_toggle_source",
            "guide_source_entry",
            "guide_paste_load",
            "guide_load",
            "guide_refresh",
            "guide_clear",
            "guide_stage_auto",
            "guide_preset",
            "guide_notes_toggle",
        ] {
            let t = explain_control(ctl, Some("1920×1080 · Auto 1.00×"));
            assert_clean_tooltip(ctl, &t);
        }
        assert_eq!(
            explain_section_header("GUIDE NOTES (4)").title,
            "Build Guide Notes"
        );
        assert_eq!(
            craft::extract_profit_move_driver(
                "Now 3.83 Ex · After 3.55 Ex (-0.28 Ex val, -1.00 Ex cost, -1.28 Ex net, 0% win · top hit +1 to Level of all Projectile Skills (~3.83 Ex))"
            ),
            Some("✦ Top hit: +1 to Level of all Projectile Skills (~3.83 Ex)".to_string())
        );
        assert_eq!(
            craft::extract_profit_move_driver(
                "Now 3.83 Ex · After 3.55 Ex (-0.28 Ex val, -1.00 Ex cost, -1.28 Ex net, 0% win)"
            ),
            None
        );
        assert_eq!(
            craft::extract_profit_move_driver(
                "Guarantees +20% Fire Res · Now 5 Ex · After 12 Ex (+6 Ex net)"
            ),
            Some("Guarantees +20% Fire Res".to_string())
        );
    }

    #[test]
    fn every_glossary_label_resolves_for_cycle_filtering_and_no_shadowing() {
        for e in all_glossary_entries() {
            assert_eq!(
                canonical_glossary_key(e.label),
                Some(e.key),
                "glossary label '{}' must resolve back to '{}'",
                e.label,
                e.key
            );
        }

        // Modifier shadowing regressions
        assert_eq!(
            explain_modifier_line(
                "Damage Penetrates 15% Fire Resistance",
                None,
                None,
                None,
                None,
                Some("Weapon 1")
            )
            .title,
            "Resistance Penetration"
        );
        assert_eq!(
            explain_modifier_line(
                "Inflict Fire Exposure on Hit, lowering Fire Resistance by 20%",
                None,
                None,
                None,
                None,
                Some("Gloves")
            )
            .title,
            "Elemental Exposure"
        );
        assert_eq!(
            explain_modifier_line(
                "Regenerate 1.5% of Maximum Life per second",
                None,
                None,
                None,
                None,
                Some("Belt")
            )
            .title,
            "Life Regeneration"
        );
        assert_eq!(
            explain_modifier_line(
                "Recover 2% of Maximum Life on Kill",
                None,
                None,
                None,
                None,
                Some("Ring 1")
            )
            .title,
            "Life / Mana on Hit or Kill"
        );
        assert_eq!(
            explain_modifier_line(
                "Gain 15 Life per Enemy Killed",
                None,
                None,
                None,
                None,
                Some("Ring 1")
            )
            .title,
            "Life / Mana on Hit or Kill"
        );
        assert_eq!(
            explain_modifier_line(
                "Break 30% increased Armour",
                None,
                None,
                None,
                None,
                Some("Weapon 1")
            )
            .title,
            "Armour Break"
        );

        // Synthetic Trade2 anchor labels must not fall back to generic "Item Modifier"
        for synthetic in [
            "Armour",
            "Evasion Rating",
            "Energy Shield",
            "Physical DPS",
            "Elemental DPS",
            "Attacks per Second",
            "Item Level",
            "Spirit",
        ] {
            let t = explain_modifier_line(synthetic, None, None, None, None, Some("Body Armour"));
            assert_ne!(
                t.title, "Item Modifier",
                "synthetic filter '{synthetic}' fell back"
            );
        }

        // Presence Radius & TARGET AFFIXES shadowing regressions
        assert_eq!(
            explain_stat_metric("Presence Radius", Some("4.0m"), Some("5.2m")).title,
            "Presence Radius"
        );
        assert_eq!(
            explain_section_header("TARGET AFFIXES FOR HELMET (75% MATCH)").title,
            "Linked Build Guide Targets"
        );

        // Zero-comp market index source KPI must not emit " 0%" or "0 unique sellers"
        let index_quote = PriceEstimate {
            ok: true,
            source: PriceSource::Poe2Scout,
            comp_count: 0,
            confidence: PriceConfidence::None,
            confidence_pct: 0,
            ..Default::default()
        };
        let src_tip = explain_price_kpi("SOURCE", &index_quote);
        assert!(!src_tip.title.contains(" 0%"), "{}", src_tip.title);
        assert!(
            !src_tip
                .sections
                .iter()
                .any(|s| s.body.contains("0 unique sellers")),
            "{:?}",
            src_tip.sections
        );

        // Progressive offline-model pill & KPI tooltips
        assert!(glossary_tooltip("offline_estimate").is_some());
        let stage0_res = ComparisonResult {
            ok: true,
            price: Some(PriceEstimate {
                ok: true,
                loading: true,
                source: PriceSource::OfflineModel,
                divine_ex_rate: 100.0,
                quick_sell_ex: 80.0,
                fair_ex: 140.0,
                patient_ex: 240.0,
                confidence: PriceConfidence::Low,
                confidence_pct: 32,
                ..Default::default()
            }),
            ..Default::default()
        };
        let stage0_tip = explain_price_pill(&stage0_res, false);
        assert!(
            stage0_tip.title.contains("Checking Live"),
            "{}",
            stage0_tip.title
        );
        let offline_kpi_tip = explain_price_kpi("CONFIDENCE", stage0_res.price.as_ref().unwrap());
        assert!(
            offline_kpi_tip.title.contains("Offline Model Estimate"),
            "{}",
            offline_kpi_tip.title
        );
    }

    const BANNED_AI_SLOP: &[&str] = &[
        "streamline",
        "leverage",
        "unlock potential",
        "holistic",
        "optimize your journey",
        "comprehensive",
        "empower",
        "seamlessly",
        "delve into",
        "actionable insights",
        "synergize",
        "game-changer",
        "elevate",
        "next level",
        "crucial",
        "utilize",
        "harness",
        "poe2m",
        "out-of-distribution",
        "no-arbitrage",
    ];

    fn assert_clean_tooltip(label: &str, tip: &RichTooltip) {
        assert!(!tip.title.trim().is_empty(), "{label}: empty title");
        assert!(!tip.summary.trim().is_empty(), "{label}: empty summary");

        let mut texts: Vec<&str> = vec![tip.title.as_str(), tip.summary.as_str()];
        for sec in &tip.sections {
            assert!(
                !sec.heading.trim().is_empty(),
                "{label}: empty section heading"
            );
            assert!(!sec.body.trim().is_empty(), "{label}: empty section body");
            texts.push(sec.heading.as_str());
            texts.push(sec.body.as_str());
        }
        if let Some(n) = tip.note.as_deref() {
            texts.push(n);
        }
        if let Some(url) = tip.resolved_wiki_url() {
            assert!(
                crate::cli::is_safe_wiki_url(url),
                "{label}: invalid wiki URL {url}"
            );
        }
        if let Some(url) = tip.resolved_forum_url() {
            assert!(
                crate::cli::is_safe_forum_url(url),
                "{label}: invalid forum URL {url}"
            );
        }
        for &kw in &tip.keywords {
            assert!(
                canonical_glossary_key(kw).is_some(),
                "{label}: unknown explicit keyword '{kw}'"
            );
        }
        for txt in texts {
            assert!(!txt.contains('`'), "{label}: raw backtick in {txt:?}");
            assert!(!txt.contains('—'), "{label}: em-dash leaked in {txt:?}");
            assert!(
                !txt.contains("->"),
                "{label}: ASCII arrow leaked in {txt:?}"
            );
            assert!(!txt.contains("NaN"), "{label}: NaN leaked in {txt:?}");
            assert!(!txt.contains("inf"), "{label}: inf leaked in {txt:?}");
            let low = txt.to_ascii_lowercase();
            for &slop in BANNED_AI_SLOP {
                assert!(
                    !low.contains(slop),
                    "{label}: AI-slop phrase '{slop}' found in {txt:?}"
                );
            }
            let parsed = parse_rich_text(txt, "#e6cc80", "#8c682b");
            assert!(
                !parsed.plain_text.contains("**"),
                "{label}: unclosed bold marker in {txt:?}"
            );
            for raw_key in extract_inline_keys(txt) {
                assert!(
                    canonical_glossary_key(raw_key).is_some(),
                    "{label}: broken inline link [[{raw_key}]] in {txt:?}"
                );
            }
        }
    }

    #[test]
    fn craft_glossary_entries_resolve_with_valid_nested_links_and_zero_slop() {
        let craft_keys = [
            "whittling",
            "fracturing_orb",
            "desecrated_mods",
            "abyssal_echoes",
            "bloodmarked",
            "crystallisation",
            "sanctification",
            "ilvl_breakpoints",
            "drop_tier_vs_mod_tier",
            "reforge_3to1",
            "amulet_anoint",
            "craft_base_caps",
        ];
        for key in craft_keys {
            let tip = glossary_tooltip(key)
                .unwrap_or_else(|| panic!("missing craft glossary key '{key}'"));
            assert_clean_tooltip(key, &tip);
            assert!(
                tip.wiki_url.is_some(),
                "craft glossary key '{key}' should include a PoE 2 Wiki URL"
            );
            assert!(
                !tip.all_keyword_keys().is_empty(),
                "craft glossary key '{key}' should include nested [[keyword]] cross-links"
            );
        }

        // Verify crafting aliases resolve to their canonical keys
        for (alias, expected) in [
            ("whittle", "whittling"),
            ("fracture", "fracturing_orb"),
            ("desecrated", "desecrated_mods"),
            ("echoes", "abyssal_echoes"),
            ("bloodforged", "bloodmarked"),
            ("crystallization", "crystallisation"),
            ("sanctify", "sanctification"),
            ("ilvl_cutoffs", "ilvl_breakpoints"),
            ("drop_tier", "drop_tier_vs_mod_tier"),
            ("3to1", "reforge_3to1"),
            ("anoint", "amulet_anoint"),
            ("base_caps", "craft_base_caps"),
        ] {
            assert_eq!(
                canonical_glossary_key(alias),
                Some(expected),
                "alias '{alias}' must map to '{expected}'"
            );
        }
    }

    #[test]
    fn craft_tooltip_builders_produce_clean_zero_slop_rich_tooltips() {
        let mut cases: Vec<(&str, RichTooltip)> = vec![
            ("craft_tab_btn", explain_craft_tab_button()),
            ("tab_craft_control", explain_control("tab_craft", None)),
            ("expand_collapsed", explain_craft_expand_button(false)),
            ("expand_wide", explain_craft_expand_button(true)),
            (
                "whittle_clean",
                explain_whittling_target(
                    "Whittling Target: +14% Light Radius (iLv 18)",
                    "Lowest required mod level among 5 non-fractured mods.",
                    false,
                    false,
                ),
            ),
            (
                "whittle_ambig",
                explain_whittling_target(
                    "Whittling Target (Ambiguous)",
                    "Hybrid Phys% + Accuracy detected.",
                    true,
                    false,
                ),
            ),
            (
                "whittle_desec",
                explain_whittling_target(
                    "Whittling Highlight Desynced",
                    "Contains unrevealed Desecrated mod.",
                    false,
                    true,
                ),
            ),
            ("whittle_both", explain_whittling_target("", "", true, true)),
            (
                "fracture_blocked",
                explain_fracture_odds(false, 3, false, "Only 3 explicit mods. Needs 4+."),
            ),
            (
                "fracture_4mod",
                explain_fracture_odds(true, 4, false, "4 non-fractured mods eligible."),
            ),
            (
                "fracture_6mod",
                explain_fracture_odds(true, 6, false, "Full 6-mod Rare."),
            ),
            (
                "fracture_trick",
                explain_fracture_odds(
                    true,
                    3,
                    true,
                    "3 normal mods + 1 unrevealed Desecrated mod.",
                ),
            ),
            (
                "mod_risk_fractured",
                explain_mod_risk_row(
                    "+140 to maximum Life",
                    -12.4,
                    -18.0,
                    -900.0,
                    &[],
                    false,
                    true,
                ),
            ),
            (
                "mod_risk_whittle_danger",
                explain_mod_risk_row(
                    "+42% to Fire Resistance",
                    0.0,
                    -22.0,
                    -1400.0,
                    &["Fire".to_string()],
                    true,
                    false,
                ),
            ),
            (
                "mod_risk_whittle_safe",
                explain_mod_risk_row("+12% Light Radius", 0.0, 0.0, 0.0, &[], true, false),
            ),
            (
                "mod_risk_nan_guard",
                explain_mod_risk_row(
                    "+20 Strength",
                    f64::NAN,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    &[],
                    false,
                    false,
                ),
            ),
            (
                "safety_bloodmark",
                explain_safety_warning(
                    "Bloodmark Skill + Runeforging Hazard",
                    "Do NOT Runeforge this item: Runeforging silently deletes Bloodmark-granted skills!",
                ),
            ),
            (
                "safety_desecrated",
                explain_safety_warning(
                    "Unrevealed Desecrated Mod",
                    "In-game Whittling highlight is desynced until unveiled.",
                ),
            ),
            (
                "safety_hybrid",
                explain_safety_warning(
                    "Merged Hybrid Line",
                    "Press Alt+Ctrl+C so Whittling checks exact mod level.",
                ),
            ),
            (
                "safety_sanctified",
                explain_safety_warning("Sanctified Item", "Item is permanently locked."),
            ),
            (
                "safety_caps",
                explain_safety_warning("Dusk Ring 4P/2S Cap", "Non-standard affix cap."),
            ),
            (
                "safety_generic",
                explain_safety_warning("Craft Caution", "Verify inventory Omens first."),
            ),
            (
                "prelock_quality_todo",
                explain_pre_lock_item("Quality 20%", false, "Currently Q8: add 12 Whetstones."),
            ),
            (
                "prelock_sockets_done",
                explain_pre_lock_item("Max Sockets", true, "2 / 2 Artificer Sockets."),
            ),
            (
                "prelock_anoint_todo",
                explain_pre_lock_item("Amulet Anoint", false, "No Notable instilled yet."),
            ),
            (
                "prelock_runes_done",
                explain_pre_lock_item("Runes / Soul Cores", true, "2 / 2 sockets filled."),
            ),
            (
                "pool_standard",
                explain_pool_entry(
                    "+(31-35)% increased Movement Speed",
                    "MovementVelocity",
                    82,
                    1,
                    7,
                    "standard",
                    &["speed".to_string()],
                    false,
                ),
            ),
            (
                "pool_blocked_desec",
                explain_pool_entry(
                    "+(25-32)% to Chaos Resistance",
                    "ChaosResistance",
                    75,
                    2,
                    5,
                    "desecrated",
                    &["chaos".to_string(), "resistance".to_string()],
                    true,
                ),
            ),
            (
                "pool_bloodmarked",
                explain_pool_entry(
                    "Grants Level 18 Blood Offering",
                    "BloodmarkSkill",
                    78,
                    1,
                    1,
                    "bloodmarked",
                    &["blood".to_string()],
                    false,
                ),
            ),
            (
                "essence_greater",
                explain_essence_guarantee(
                    "Greater Essence of Haste",
                    "Greater",
                    "+(20-24)% increased Attack Speed",
                    true,
                    "Upgrades Magic weapon directly to Rare.",
                ),
            ),
            (
                "essence_perfect_mismatch",
                explain_essence_guarantee(
                    "Perfect Essence of Battle",
                    "Perfect",
                    "+3 to Level of all Melee Skills",
                    false,
                    "Requires Rare item.",
                ),
            ),
            (
                "base_hint_good",
                explain_base_craft_hint(&crate::types::BaseCraftHint {
                    badge: "CRAFT BASE!".to_string(),
                    headline: "iLv 82 Siphoning Wand · unlocks +5 Spell Skills".to_string(),
                    ilvl: 82,
                    worth_crafting: true,
                    unlocked_highlights: vec!["+5 Spell Skills (iLv 81+)".to_string()],
                    missed_breakpoints: vec![],
                    drop_tier_note: Some(
                        "Drop Tier (Tier 5) only affects initial ID roll.".to_string(),
                    ),
                    ..Default::default()
                }),
            ),
            (
                "base_hint_missed",
                explain_base_craft_hint(&crate::types::BaseCraftHint {
                    badge: String::new(),
                    headline: "iLv 80 Boots · 2 iLv short of 35% Move Speed".to_string(),
                    ilvl: 80,
                    worth_crafting: false,
                    unlocked_highlights: vec![],
                    missed_breakpoints: vec!["35% Move Speed requires iLv 82".to_string()],
                    drop_tier_note: None,
                    ..Default::default()
                }),
            ),
            ("copied_anoint_named", explain_copied_anoint("Pure Power")),
            ("copied_anoint_empty", explain_copied_anoint("")),
            (
                "reforge_ev_profit",
                explain_reforge_ev(&crate::types::ReforgeEvInfo {
                    input_name: "Liquid Paranoia".to_string(),
                    output_name: "Liquid Envy".to_string(),
                    input_ex: 12.0,
                    output_ex: 45.0,
                    profit_ex: 9.0,
                    roi_pct: 25.0,
                    profitable: true,
                }),
            ),
            (
                "reforge_ev_marginal",
                explain_reforge_ev(&crate::types::ReforgeEvInfo {
                    input_name: "Liquid Despair".to_string(),
                    output_name: "Liquid Disgust".to_string(),
                    input_ex: 10.0,
                    output_ex: 30.8,
                    profit_ex: 0.8,
                    roi_pct: 2.7,
                    profitable: false,
                }),
            ),
            (
                "reforge_ev_loss_nan",
                explain_reforge_ev(&crate::types::ReforgeEvInfo {
                    input_name: "Lesser Essence".to_string(),
                    output_name: "Greater Essence".to_string(),
                    input_ex: f64::NAN,
                    output_ex: 4.0,
                    profit_ex: -2.0,
                    roi_pct: -33.0,
                    profitable: false,
                }),
            ),
        ];

        for (label, tip) in cases.drain(..) {
            assert_clean_tooltip(label, &tip);
        }

        // Verify 3-way Reforge EV wording (Profit / Marginal / Loss)
        let reforge_prof = explain_reforge_ev(&crate::types::ReforgeEvInfo {
            input_name: "Liquid Paranoia".to_string(),
            output_name: "Liquid Envy".to_string(),
            input_ex: 12.0,
            output_ex: 45.0,
            profit_ex: 9.0,
            roi_pct: 25.0,
            profitable: true,
        });
        assert!(reforge_prof.title.contains("Profit"));

        let reforge_marg = explain_reforge_ev(&crate::types::ReforgeEvInfo {
            input_name: "Liquid Despair".to_string(),
            output_name: "Liquid Disgust".to_string(),
            input_ex: 10.0,
            output_ex: 30.8,
            profit_ex: 0.8,
            roi_pct: 2.7,
            profitable: false,
        });
        assert!(reforge_marg.title.contains("Marginal"));
        assert!(!reforge_marg.summary.contains("loses"));
        assert!(reforge_marg.summary.contains("5% ROI"));

        let reforge_loss = explain_reforge_ev(&crate::types::ReforgeEvInfo {
            input_name: "Lesser Essence".to_string(),
            output_name: "Greater Essence".to_string(),
            input_ex: 2.0,
            output_ex: 4.0,
            profit_ex: -2.0,
            roi_pct: -33.0,
            profitable: false,
        });
        assert!(reforge_loss.title.contains("Loss"));
        assert!(reforge_loss.summary.contains("loses"));

        // Verify Craft tab & expand tooltips reflect 4-section workbench, provenance badges, and Wayland collapse copy
        let craft_tab = explain_craft_tab_button();
        assert!(
            !craft_tab.sections[0]
                .body
                .contains("no guessed spawn weights")
        );
        assert!(
            craft_tab.sections[0]
                .body
                .contains("craft_weights_provenance")
        );
        let exp_col = explain_craft_expand_button(false);
        let exp_wide = explain_craft_expand_button(true);
        assert!(exp_col.summary.contains("4-section workbench"));
        assert!(!exp_col.summary.contains("3-section"));
        assert!(!exp_col.note.as_deref().unwrap_or("").contains("Press Esc"));
        assert!(!exp_wide.note.as_deref().unwrap_or("").contains("Press Esc"));

        // Verify Wallet tooltip matches exact UI button names and Dump Queue mentions Safe Ange floor
        let w_owned = explain_wallet_mode("owned", "market", Some(300.0), 5);
        assert!(w_owned.title.contains("SSF Owned Only"));
        assert!(w_owned.sections[0].body.contains("Opportunity Cost"));
        let w_liq = explain_wallet_mode("liquid", "sunk", None, 0);
        assert!(w_liq.title.contains("Trade Liquid"));
        assert!(w_liq.sections[0].body.contains("Owned = Free"));
        let dq = explain_dump_queue_button(3);
        assert!(dq.sections[0].body.contains("Safe Ange floor"));
        assert!(!dq.sections[0].body.contains("Patient List"));
    }

    #[test]
    fn wave2_glossary_entries_and_aliases_resolve_with_zero_broken_links_or_slop() {
        let wave2_keys = [
            "ange_safe_floor",
            "meta_sleeper",
            "build_breakage",
            "weighted_sum_trade",
            "ci_stun_freeze",
            "craft_weights_provenance",
            "craft_wallet",
        ];
        for key in wave2_keys {
            let tip = glossary_tooltip(key)
                .unwrap_or_else(|| panic!("missing wave 2 glossary key '{key}'"));
            assert_clean_tooltip(key, &tip);
            assert!(
                !tip.all_keyword_keys().is_empty(),
                "wave 2 glossary key '{key}' should include nested [[keyword]] cross-links"
            );
        }

        // Verify wiki-backed Wave 2 entries carry verified poe2wiki.net URLs
        for wiki_key in [
            "build_breakage",
            "ci_stun_freeze",
            "craft_weights_provenance",
        ] {
            let tip = glossary_tooltip(wiki_key).unwrap();
            assert!(
                tip.wiki_url.is_some(),
                "expected poe2wiki URL on '{wiki_key}'"
            );
        }

        // Verify Wave 2 aliases resolve cleanly
        for (alias, expected) in [
            ("ange", "ange_safe_floor"),
            ("safe_floor", "ange_safe_floor"),
            ("sleeper", "meta_sleeper"),
            ("breakage", "build_breakage"),
            ("weighted_sum", "weighted_sum_trade"),
            ("ci_stun", "ci_stun_freeze"),
            ("provenance", "craft_weights_provenance"),
            ("wallet", "craft_wallet"),
        ] {
            assert_eq!(
                canonical_glossary_key(alias),
                Some(expected),
                "alias '{alias}' must map to '{expected}'"
            );
        }
    }

    #[test]
    fn wave2_tooltip_builders_produce_clean_zero_slop_rich_tooltips() {
        use crate::types::{
            AngeSafetyInfo, AnointOption, AutoFixOption, BreakageIssue, BuildBreakageReport,
            DoctorFinding, SlotTradeLink, UpgradeRoiItem,
        };

        let mut cases: Vec<(&str, RichTooltip)> = vec![
            (
                "breakage_hard_and_soft",
                explain_build_breakage(&BuildBreakageReport {
                    has_hard_break: true,
                    summary: "Drops Strength by 18 below Giant's Blood requirement and uncaps Cold Resist.".to_string(),
                    issues: vec![
                        BreakageIssue {
                            kind: BreakageKind::Attr,
                            severity: BreakageSeverity::Hard,
                            label: "Strength -18".to_string(),
                            detail: "Disables Level 19 Hammer of the Gods (requires 172 STR).".to_string(),
                        },
                        BreakageIssue {
                            kind: BreakageKind::Resist,
                            severity: BreakageSeverity::Soft,
                            label: "Cold Resist 66%".to_string(),
                            detail: "9% below 75% cap.".to_string(),
                        },
                    ],
                    fixes: vec![
                        AutoFixOption {
                            label: "Socket Desert + Glacial Rune".to_string(),
                            estimated_ex: 6.0,
                            solves_all: false,
                            detail: "Caps Cold Resist immediately.".to_string(),
                        },
                        AutoFixOption {
                            label: "Swap 2 DEX travel nodes to STR".to_string(),
                            estimated_ex: 0.0,
                            solves_all: true,
                            detail: "+10 STR each via Hooded One gold respec.".to_string(),
                        },
                    ],
                }),
            ),
            (
                "breakage_clean",
                explain_build_breakage(&BuildBreakageReport::default()),
            ),
            (
                "ange_sleeper_with_fixer",
                explain_ange_safety(
                    &AngeSafetyInfo {
                        safe_floor_ex: 150.0,
                        patient_list_ex: 195.0,
                        is_meta_sleeper: true,
                        sleeper_reasons: vec![
                            "+5 Lightning Spell Skills".to_string(),
                            "520 Energy Shield Body Armour".to_string(),
                        ],
                        fixer_callout: Some(
                            "5 fake/lowball listings stripped · real Instant floor: 1.4 Div"
                                .to_string(),
                        ),
                    },
                    100.0,
                ),
            ),
            (
                "ange_normal_nan_guard",
                explain_ange_safety(
                    &AngeSafetyInfo {
                        safe_floor_ex: f64::NAN,
                        patient_list_ex: f64::INFINITY,
                        is_meta_sleeper: false,
                        sleeper_reasons: vec![],
                        fixer_callout: None,
                    },
                    f64::NAN,
                ),
            ),
            (
                "craft_move_det_owned",
                explain_next_craft_move(
                    "Omen of Whittling + Chaos Orb",
                    "100% removes +12% Light Radius (iLv 18)",
                    "det",
                    180.0,
                    true,
                    "Clears lowest-iLv junk suffix safely.",
                    "Keep Desecrated mods revealed before clicking.",
                ),
            ),
            (
                "craft_move_cal_buy",
                explain_next_craft_move(
                    "Greater Exalt Slam (Open Prefix)",
                    "~18% chance to hit T1–T2 Life",
                    "cal",
                    12.0,
                    false,
                    "+95 to +135 maximum Life.",
                    "Could block prefix slot with low flat Mana.",
                ),
            ),
            (
                "craft_move_est_nan",
                explain_next_craft_move("", "", "est", f64::NAN, false, "", ""),
            ),
            (
                "wallet_owned_market",
                explain_wallet_mode("owned", "market", Some(320.0), 11),
            ),
            (
                "wallet_liquid_sunk_nan",
                explain_wallet_mode("liquid", "sunk", Some(f64::NAN), 0),
            ),
            (
                "doctor_critical_stun",
                explain_doctor_finding(&DoctorFinding {
                    severity: DoctorSeverity::Critical,
                    category: DoctorCategory::StunFreeze,
                    title: "CI 1-Life Stun & Freeze Vulnerability".to_string(),
                    detail: "Chaos Inoculation sets Life to 1 with no ES-to-Stun conversion allocated.".to_string(),
                    cheapest_fix: Some("Anoint Icebreaker or slot Thawing + Stun Charms".to_string()),
                    fix_cost_ex: Some(24.0),
                }),
            ),
            (
                "doctor_warn_resists",
                explain_doctor_finding(&DoctorFinding {
                    severity: DoctorSeverity::Warn,
                    category: DoctorCategory::Resists,
                    title: "Low Chaos Resistance (8%)".to_string(),
                    detail: "Chaos hits are your lowest Max Hit in T15 Waystones.".to_string(),
                    cheapest_fix: Some("Socket Soul Core of Tacati".to_string()),
                    fix_cost_ex: Some(15.0),
                }),
            ),
            (
                "doctor_good_defense",
                explain_doctor_finding(&DoctorFinding {
                    severity: DoctorSeverity::Good,
                    category: DoctorCategory::Defense,
                    title: "Physical Max Hit Healthy".to_string(),
                    detail: "Survives T15 boss slams with comfortable margin.".to_string(),
                    cheapest_fix: None,
                    fix_cost_ex: None,
                }),
            ),
            (
                "roi_slot_with_trade",
                explain_upgrade_roi(&UpgradeRoiItem {
                    rank: 1,
                    category: RoiCategory::Slot,
                    title: "Upgrade Boots (20% → 35% MS + Chaos Res)".to_string(),
                    impact_label: "+15% Move Speed · +22% Chaos Max Hit".to_string(),
                    est_cost_ex: 45.0,
                    roi_score: 8.4,
                    detail: "Current boots have only 20% MS and 0% Chaos Resistance.".to_string(),
                    trade_url: Some("https://www.pathofexile.com/trade2/search/poe2/Standard".to_string()),
                }),
            ),
            (
                "roi_rune_free_nan",
                explain_upgrade_roi(&UpgradeRoiItem {
                    rank: 0,
                    category: RoiCategory::Rune,
                    title: String::new(),
                    impact_label: "+12% Fire Resist".to_string(),
                    est_cost_ex: f64::NAN,
                    roi_score: f64::INFINITY,
                    detail: String::new(),
                    trade_url: None,
                }),
            ),
            (
                "anoint_fresh",
                explain_anoint_option(&AnointOption {
                    notable: "Icebreaker".to_string(),
                    recipe: vec![
                        "Liquid Despair".to_string(),
                        "Liquid Envy".to_string(),
                        "Liquid Isolation".to_string(),
                    ],
                    cost_ex: 68.0,
                    stats_summary: "Gain Freeze Threshold equal to 100% of Maximum Energy Shield.".to_string(),
                    already_allocated: false,
                    note: "Top defensive anoint for CI builds.".to_string(),
                }),
            ),
            (
                "anoint_already_allocated",
                explain_anoint_option(&AnointOption {
                    notable: "Pure Power".to_string(),
                    recipe: vec!["Liquid Paranoia".to_string(); 3],
                    cost_ex: 18.0,
                    stats_summary: "2% increased Lightning Damage per 10 Intelligence.".to_string(),
                    already_allocated: true,
                    note: String::new(),
                }),
            ),
            (
                "weighted_trade_boots",
                explain_weighted_trade_link(&SlotTradeLink {
                    slot: "Boots".to_string(),
                    label: "Shop Boots (Weighted)".to_string(),
                    trade_url: "https://www.pathofexile.com/trade2/search/poe2/Standard".to_string(),
                    top_weights_summary: "Move Speed ×4.0, Life ×1.8, Chaos Res ×1.6, Ele Res ×1.2".to_string(),
                    budget_ex: 80.0,
                }),
            ),
            (
                "weighted_trade_empty_nan",
                explain_weighted_trade_link(&SlotTradeLink {
                    slot: String::new(),
                    label: String::new(),
                    trade_url: String::new(),
                    top_weights_summary: String::new(),
                    budget_ex: f64::NAN,
                }),
            ),
            ("dump_queue_empty", explain_dump_queue_button(0)),
            ("dump_queue_one", explain_dump_queue_button(1)),
            ("dump_queue_many", explain_dump_queue_button(7)),
        ];

        for (label, tip) in cases.drain(..) {
            assert_clean_tooltip(label, &tip);
        }
    }

    #[test]
    fn wave3_maps_glossary_and_tooltips_are_clean_and_zero_slop() {
        use crate::maps::{
            MapSessionSnapshot, RegexMode, TabletMechanic, TabletRelicKind, TabletRelicModScore,
            TabletRelicReport, TabletTier, TabletVerdict, rules_for_mode,
        };

        for key in [
            "stash_regex",
            "map_session",
            "precursor_tablet",
            "sekhema_relic",
        ] {
            let tip = glossary_tooltip(key)
                .unwrap_or_else(|| panic!("missing wave 3 glossary key '{key}'"));
            assert_clean_tooltip(key, &tip);
        }
        for (alias, expected) in [
            ("regex", "stash_regex"),
            ("maps_regex", "stash_regex"),
            ("div_per_hour", "map_session"),
            ("tablet", "precursor_tablet"),
            ("relic", "sekhema_relic"),
        ] {
            assert_eq!(canonical_glossary_key(alias), Some(expected));
        }

        let snap = MapSessionSnapshot {
            league: "Standard".into(),
            active_zone: "Steaming Springs".into(),
            in_map: true,
            active_map_secs: 134,
            maps_completed: 6,
            maps_per_hour: 14.5,
            avg_map_secs: 185.0,
            hideout_pct: 18.0,
            deaths: 1,
            gross_ex: 420.0,
            gross_div: 4.2,
            ex_per_hour: 630.0,
            div_per_hour: 6.3,
            divine_exalt_rate: 100.0,
            drops_logged: 4,
            total_map_secs: 1110,
            total_hideout_secs: 240,
            ..Default::default()
        };
        let tablet_rep = TabletRelicReport {
            kind: TabletRelicKind::PrecursorTablet,
            name: "Bountiful Breach Precursor Tablet of the Hoard".into(),
            base: "Breach Precursor Tablet".into(),
            rarity: ItemRarity::Magic,
            mechanic: TabletMechanic::Breach,
            relic_shape: None,
            maps_in_range: Some(8),
            item_level: Some(82),
            unidentified: false,
            corrupted: false,
            tier: TabletTier::S,
            verdict: TabletVerdict::KeepJuice,
            juice_score: 94,
            synergies: vec!["Combo: Quantity + Rarity across 8 maps".into()],
            plain_summary:
                "Breach Tablet (S-tier · 94/100) · Combo: Quantity + Rarity across 8 maps.".into(),
            mods: vec![TabletRelicModScore {
                text: "7% increased Quantity of Items found in your Maps".into(),
                tag: "Item Quantity".into(),
                tier: TabletTier::S,
                rolled_value: Some(7.0),
                points: 46,
                note: "Top Tower multiplier that directly scales raw currency and splinter drops."
                    .into(),
            }],
            economy_price_ex: Some(85.0),
        };

        let mut cases = vec![
            ("maps_ctl", explain_control("maps", None)),
            (
                "maps_hdr_live",
                explain_maps_header_btn(true, "Steaming Springs", 6.3, 6, 100.0),
            ),
            (
                "maps_hdr_idle",
                explain_maps_header_btn(false, "", 0.0, 0, f64::NAN),
            ),
            ("maps_budget_ok", explain_maps_regex_budget(142, 250, 0)),
            ("maps_budget_drop", explain_maps_regex_budget(248, 250, 2)),
            ("maps_kpi_mhr", explain_maps_session_kpi("MAPS/HR", &snap)),
            ("maps_kpi_avg", explain_maps_session_kpi("AVG TIME", &snap)),
            ("maps_kpi_dhr", explain_maps_session_kpi("DIV/HR", &snap)),
            ("maps_kpi_rip", explain_maps_session_kpi("DEATHS", &snap)),
            (
                "tablet_report",
                explain_tablet_relic_report(&tablet_rep, 100.0),
            ),
            ("tablet_mod", explain_tablet_relic_mod(&tablet_rep.mods[0])),
        ];
        for &mode in RegexMode::ALL {
            cases.push(("mode", explain_maps_regex_mode(mode)));
            if let Some(first_rule) = rules_for_mode(mode).first() {
                cases.push(("chip_on", explain_maps_regex_chip(first_rule, true, false)));
                cases.push((
                    "chip_off",
                    explain_maps_regex_chip(first_rule, false, false),
                ));
                cases.push(("chip_drop", explain_maps_regex_chip(first_rule, true, true)));
            }
        }
        for (lbl, tip) in cases {
            assert_clean_tooltip(lbl, &tip);
        }
    }

    #[test]
    fn craft_m3_glossary_and_tooltips_are_clean() {
        for key in [
            "craft_mdp_plan",
            "budget_survival_dp",
            "mc_percentiles",
            "virtual_craft_bench",
            "craft_vs_buy_trade",
        ] {
            let tip = glossary_tooltip(key)
                .unwrap_or_else(|| panic!("missing craft m3 glossary key '{key}'"));
            assert_clean_tooltip(key, &tip);
        }
        for (alias, expected) in [
            ("mdp_plan", "craft_mdp_plan"),
            ("budget_dp", "budget_survival_dp"),
            ("monte_carlo", "mc_percentiles"),
            ("virtual_bench", "virtual_craft_bench"),
            ("craft_vs_buy", "craft_vs_buy_trade"),
        ] {
            assert_eq!(canonical_glossary_key(alias), Some(expected));
        }

        let mc = crate::craft::McVerificationReport {
            trials: 10_000,
            p10_ex: 12.0,
            p25_ex: 22.0,
            p50_ex: 38.0,
            p75_ex: 64.0,
            p90_ex: 105.0,
            mean_ex: 46.5,
            success_rate: 1.0,
            prob_within_budget: 0.78,
            abstract_ev_ex: 45.0,
            abstract_vs_concrete_gap_pct: 3.2,
            gap_warning: None,
            avg_currency_used: vec![("Exalted Orb".into(), 6.2)],
            elapsed_ms: 4.1,
        };
        let step = crate::craft::CraftRecipeStep {
            step_num: 1,
            action: crate::craft::CraftPlanAction::GreaterExalt,
            action_label: "Greater Exalt".into(),
            cost_ex: 5.5,
            hit_prob: 0.32,
            hit_prob_range: Some((0.27, 0.37)),
            provenance: crate::craft::WeightProvenance::CalibratedEst,
            on_hit_summary: "Proceed to Step 2".into(),
            on_miss_summary: "Whittle lowest iLv mod".into(),
            wallet_owned_note: "Owned (4 ready in stash)".into(),
            plain_tip: "Slam Greater Exalt (mod floor iLv 35) for a 32% target hit.".into(),
        };
        let verdict = crate::craft::CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex: 46.5,
            reason: "No live price cached: click Buy Similar to compare Trade instant buyouts."
                .into(),
        };

        let cases = [
            (
                "tgt_on",
                explain_craft_target_chip("T2+ Life", "PRE", 2, 54, true),
            ),
            (
                "tgt_off",
                explain_craft_target_chip("Fire Res", "SUF", 1, 82, false),
            ),
            (
                "mode_ev",
                explain_craft_solve_mode(crate::craft::SolveMode::MinExpectedCost),
            ),
            (
                "mode_bud",
                explain_craft_solve_mode(crate::craft::SolveMode::MaxBudgetSurvival),
            ),
            (
                "mode_ssf",
                explain_craft_solve_mode(crate::craft::SolveMode::SsfOwnedOnly),
            ),
            ("mc_bar", explain_craft_mc_bar(&mc, 80.0, 100.0)),
            ("step", explain_craft_recipe_step(&step, 100.0)),
            ("verdict", explain_craft_vs_buy(&verdict, 100.0)),
            (
                "orb",
                explain_virtual_bench_orb(
                    "Exalted Orb",
                    1.0,
                    "Adds 1 random affix to a Rare.",
                    100.0,
                ),
            ),
            (
                "omen",
                explain_virtual_bench_omen(
                    "Whittling",
                    true,
                    "Removes lowest required mod iLvl on Chaos.",
                ),
            ),
            (
                "tracker",
                explain_compact_plan_tracker(
                    "Step 1/3: Greater Exalt (6 Ex · 32%)",
                    Some("Hit! +112 Life"),
                ),
            ),
            ("goal_build", explain_craft_move_goal(false)),
            ("goal_profit", explain_craft_move_goal(true)),
            (
                "worth_build",
                explain_craft_worth_banner(
                    "Worth Crafting",
                    "iLv 82 base with T1 Life.",
                    "Worth Crafting",
                    false,
                ),
            ),
            (
                "worth_profit",
                explain_craft_worth_banner(
                    "Market-Profit Crafting Verdict",
                    "Positive EV on Greater Exalt.",
                    "+EV Craft",
                    true,
                ),
            ),
            (
                "profit_move",
                explain_profit_craft_move(
                    "Greater Exalt",
                    45.0,
                    35.0,
                    60.0,
                    62.0,
                    5.0,
                    12.0,
                    0.58,
                    110.0,
                    "+EV Craft",
                    true,
                    "High chance to hit Life or Resistance tiers.",
                    "✓ Safe: fills open slot without removing existing mods.",
                    true,
                    "Trade2 Verified (12 comps, 85 total listings)",
                    None,
                ),
            ),
            (
                "mod_risk_unsim",
                explain_mod_risk_row_with_status(
                    "+80 to maximum Life",
                    0.0,
                    0.0,
                    0.0,
                    &[],
                    false,
                    false,
                    false,
                ),
            ),
            (
                "mod_risk_unsim_whittle",
                explain_mod_risk_row_with_status(
                    "+12% Light Radius",
                    0.0,
                    0.0,
                    0.0,
                    &[],
                    true,
                    false,
                    false,
                ),
            ),
        ];
        for (lbl, tip) in cases {
            assert_clean_tooltip(lbl, &tip);
            assert!(
                !tip.summary.contains("Press Esc")
                    && !tip.note.as_deref().unwrap_or("").contains("Press Esc"),
                "{lbl}: must not contain false Press Esc claim"
            );
        }

        // R14-05: Unsimulated Mod Risk Ladder rows must never claim SAFE TO LOSE / 0.0%
        let unsim = explain_mod_risk_row_with_status(
            "+80 to maximum Life",
            0.0,
            0.0,
            0.0,
            &[],
            false,
            false,
            false,
        );
        assert_eq!(unsim.badge.as_deref(), Some("NOT EVALUATED"));
        assert!(!unsim.summary.contains("SAFE TO LOSE"));
        let unsim_wh = explain_mod_risk_row_with_status(
            "+12% Light Radius",
            0.0,
            0.0,
            0.0,
            &[],
            true,
            false,
            false,
        );
        assert_eq!(
            unsim_wh.badge.as_deref(),
            Some("UNSIMULATED · WHITTLE TARGET")
        );

        // R14-16 & R14-17: Verified PoE 2 0.3+/1.0 tooltip accuracy
        let desec = glossary_tooltip("desecrated_mods").expect("desecrated_mods");
        assert!(desec.sections[0].body.contains("Chaos Orbs"));
        assert!(
            desec.sections[0]
                .body
                .contains("guarantees removing ONLY the Desecrated mod")
        );

        let blk = glossary_tooltip("block").expect("block");
        assert!(blk.note.as_deref().unwrap_or("").contains("50%"));
        assert!(!blk.note.as_deref().unwrap_or("").contains("75%"));

        let dex = glossary_tooltip("dexterity").expect("dexterity");
        assert!(dex.summary.contains("+6 Accuracy Rating"));
        let acc = glossary_tooltip("accuracy").expect("accuracy");
        assert!(acc.sections[0].body.contains("+6 Accuracy Rating"));
        let attr_mod =
            explain_modifier_line("+35 to Dexterity", Some("SUF"), Some(1), None, None, None);
        assert!(attr_mod.summary.contains("DEX = +6"));

        // P05-09: O(1) glossary index resolves every canonical key, label, and alias cleanly
        for e in all_glossary_entries() {
            assert_eq!(canonical_glossary_key(e.key), Some(e.key));
            assert_eq!(
                canonical_glossary_key(&e.key.to_ascii_uppercase()),
                Some(e.key)
            );
            assert_eq!(canonical_glossary_key(e.label), Some(e.key));
            assert_eq!(glossary_short_label(e.key), e.label);
        }
        for &(alias, canonical) in GLOSSARY_ALIASES {
            assert_eq!(
                canonical_glossary_key(alias),
                Some(canonical),
                "alias '{alias}' failed"
            );
            assert_eq!(
                canonical_glossary_key(&alias.replace('_', "-").to_ascii_uppercase()),
                Some(canonical),
                "normalized alias '{alias}' failed"
            );
        }
        assert_eq!(canonical_glossary_key("other"), None);
        assert_eq!(canonical_glossary_key("OTHER"), None);
        assert_eq!(canonical_glossary_key("   "), None);
        assert_eq!(canonical_glossary_key("definitely_unknown_key"), None);
    }

    #[test]
    fn price_pill_certainty_tooltips_are_clean_and_informative() {
        let mk = |p: PriceEstimate| ComparisonResult {
            ok: true,
            price: Some(p),
            ..Default::default()
        };

        // Green: deep tight market with instant buyouts and close twins
        let green = explain_price_pill(
            &mk(PriceEstimate {
                ok: true,
                source: PriceSource::Trade2Comps,
                divine_ex_rate: 345.0,
                quick_sell_ex: 1.3,
                fair_ex: 1.4,
                patient_ex: 1.6,
                confidence: PriceConfidence::High,
                confidence_pct: 89,
                comp_count: 19,
                instant_count: 16,
                in_person_count: 3,
                total_matches: 4122,
                filtered_outliers: 1,
                comps: vec![ComparableListing {
                    similarity_pct: 91,
                    age_hours: 2.0,
                    is_instant: true,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_green", &green);
        assert!(green.title.contains("1.4 Ex") && !green.title.contains("~1.4 Ex"));
        assert!(
            green
                .sections
                .iter()
                .any(|s| s.heading == "IQR Price Range")
        );
        assert!(
            green
                .sections
                .iter()
                .any(|s| s.body.contains("Deep market"))
        );
        assert!(
            green
                .sections
                .iter()
                .any(|s| s.body.contains("Close twins"))
        );

        // Yellow: thin + stale market
        let yellow = explain_price_pill(
            &mk(PriceEstimate {
                ok: true,
                source: PriceSource::Trade2Comps,
                divine_ex_rate: 345.0,
                quick_sell_ex: 8.0,
                fair_ex: 12.0,
                patient_ex: 18.0,
                confidence: PriceConfidence::Medium,
                confidence_pct: 62,
                comp_count: 4,
                instant_count: 1,
                in_person_count: 3,
                total_matches: 4,
                comps: vec![ComparableListing {
                    similarity_pct: 55,
                    age_hours: 96.0,
                    is_instant: false,
                    is_afk: true,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_yellow", &yellow);
        assert!(yellow.title.contains("~12 Ex"));
        assert!(
            yellow
                .sections
                .iter()
                .any(|s| s.body.contains("Thin market"))
        );
        assert!(
            yellow
                .sections
                .iter()
                .any(|s| s.body.contains("Loose comparables"))
        );
        assert!(
            yellow
                .sections
                .iter()
                .any(|s| s.body.contains("Slow-moving market"))
        );

        // Red: barren market (1 offer)
        let red = explain_price_pill(
            &mk(PriceEstimate {
                ok: true,
                source: PriceSource::Trade2Comps,
                divine_ex_rate: 345.0,
                quick_sell_ex: 40.0,
                fair_ex: 65.0,
                patient_ex: 110.0,
                confidence: PriceConfidence::Low,
                confidence_pct: 25,
                comp_count: 1,
                instant_count: 0,
                in_person_count: 1,
                total_matches: 1,
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_red", &red);
        assert!(red.badge.as_deref().unwrap_or("").contains("Barren Market"));
        assert!(
            red.sections
                .iter()
                .any(|s| s.body.contains("Barren market"))
        );

        // Orange: stalled asking floor at real mid-tier value (actionable Fast-Clear steal price)
        let stalled_sell = SellabilityInfo {
            front_median_age_hours: 168.0,
            front_count: 14,
            dominating_front_count: 5,
            dominating_share: 0.36,
            choice_weight: 0.65,
            expected_sell_hours: 380.0,
            sell_prob_24h: 0.06,
            clear_price_ex: 9.2,
            below_trade_friction: false,
        };
        let orange = explain_price_pill(
            &mk(PriceEstimate {
                ok: true,
                source: PriceSource::Trade2Comps,
                divine_ex_rate: 345.0,
                quick_sell_ex: 18.0,
                fair_ex: 20.0,
                patient_ex: 24.0,
                confidence: PriceConfidence::High,
                confidence_pct: 84,
                comp_count: 14,
                instant_count: 11,
                in_person_count: 3,
                total_matches: 180,
                sellability: Some(stalled_sell.clone()),
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_orange_stalled", &orange);
        assert!(orange.badge.as_deref().unwrap_or("").contains("Stalled"));
        assert!(
            orange
                .sections
                .iter()
                .any(|s| s.body.contains("Fast-Clear"))
        );
        let strip_orange = explain_sellability_strip(&stalled_sell, 20.0, 180, 345.0);
        assert_clean_tooltip("sellability_strip_stalled", &strip_orange);

        // Red: dominated 1 Ex dump floor below trade friction (Almost Unsellable -> Vendor)
        let dead_sell = SellabilityInfo {
            front_median_age_hours: 240.0,
            front_count: 20,
            dominating_front_count: 16,
            dominating_share: 0.80,
            choice_weight: 0.20,
            expected_sell_hours: 3200.0,
            sell_prob_24h: 0.007,
            clear_price_ex: 0.28,
            below_trade_friction: true,
        };
        let dead_floor = explain_price_pill(
            &mk(PriceEstimate {
                ok: true,
                source: PriceSource::Trade2Comps,
                divine_ex_rate: 345.0,
                quick_sell_ex: 0.95,
                fair_ex: 1.0,
                patient_ex: 1.1,
                confidence: PriceConfidence::High,
                confidence_pct: 94,
                comp_count: 20,
                instant_count: 15,
                in_person_count: 5,
                total_matches: 10_000,
                sellability: Some(dead_sell.clone()),
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_dead_floor", &dead_floor);
        assert!(
            dead_floor
                .badge
                .as_deref()
                .unwrap_or("")
                .contains("Almost Unsellable")
        );
        assert!(dead_floor.note.as_deref().unwrap_or("").contains("vendor"));
        let strip_dead = explain_sellability_strip(&dead_sell, 1.0, 10_000, 345.0);
        assert_clean_tooltip("sellability_strip_dead", &strip_dead);

        // Rate-limited fallback tooltip
        let rate_ltd = explain_price_pill(
            &mk(PriceEstimate {
                ok: true,
                source: PriceSource::OfflineModel,
                divine_ex_rate: 345.0,
                fair_ex: 55.0,
                error: Some("GGG Trade rate-limited (retry in 12s)".into()),
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_rate_limited", &rate_ltd);
        assert!(rate_ltd.title.contains("Rate-Limited"));

        // Red: no live match at all
        let miss = explain_price_pill(
            &mk(PriceEstimate {
                ok: false,
                error: Some("No matching listings".into()),
                ..Default::default()
            }),
            false,
        );
        assert_clean_tooltip("price_pill_miss", &miss);
    }
}
