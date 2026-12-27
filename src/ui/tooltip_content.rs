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

use crate::pob::archetypes::{
    BuildArchetypeReport, ComboState, ComboStatus, ItemDemandReport, OptimizationTip,
    WeaponSetAudit, human_affix_label,
};
use crate::types::{
    ComparableListing, ComparisonResult, GuideItemMatch, GuidePassiveNode, GuideSkillGroupCheck,
    PriceBucket, PriceEstimate, PriceFilterSpec, RankedAffix, SkillDelta, SlotEvaluation,
    WaystoneModRisk, WaystoneReport,
};
use crate::ui::format::{fmt_inf, fmt_num, fmt_pct, format_age_hours, format_price_ex, res_cap};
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

    pub(crate) fn keywords(mut self, keys: &[&'static str]) -> Self {
        self.keywords.extend_from_slice(keys);
        self
    }

    /// Collects all unique valid glossary keys referenced anywhere in this tooltip (inline
    /// `[[key]]` links first, then explicit `self.keywords`), preserving display order.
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
#[derive(Debug, Clone)]
pub(crate) struct ParsedRichText {
    /// Populated in `#[cfg(test)]` for exact plain-text assertions; left empty (`String::new()`,
    /// zero heap allocation) in production builds where only `markup` and `links` byte ranges are used.
    #[cfg_attr(not(test), allow(dead_code))]
    pub plain_text: String,
    pub markup: String,
    pub links: Vec<(std::ops::Range<usize>, &'static str)>,
}

/// Appends Pango-escaped text directly into `out` in contiguous slices (zero intermediate Strings).
#[inline]
fn push_escaped_pango(s: &str, out: &mut String) {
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
struct PlainTracker {
    len: usize,
    #[cfg(test)]
    buf: String,
}

impl PlainTracker {
    #[inline]
    fn new(_cap: usize) -> Self {
        Self {
            len: 0,
            #[cfg(test)]
            buf: String::with_capacity(_cap),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn push_str(&mut self, s: &str) {
        self.len += s.len();
        #[cfg(test)]
        self.buf.push_str(s);
    }

    #[inline]
    fn into_string(self) -> String {
        #[cfg(test)]
        {
            self.buf
        }
        #[cfg(not(test))]
        {
            String::new()
        }
    }
}

/// Appends plain text with `**bold**` markers converted into Pango `<b>...</b>` while advancing
/// `plain` free of raw asterisks so Pango layout byte indices match `links` exactly.
fn push_text_with_bold(seg: &str, plain: &mut PlainTracker, markup: &mut String) {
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
            markup.push_str("<b>");
            push_escaped_pango(bold_txt, markup);
            markup.push_str("</b>");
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

/// Parses `[[key]]` / `[[key|Display]]` links and `**bold**` emphasis into Pango markup plus
/// exact plain-text UTF-8 byte ranges for inline hover hit-testing.
///
/// Links for which `is_interactive(canonical_key)` returns `false` (for example ancestor keys
/// already open in the stack, or any key at `MAX_DEPTH`) render as plain escaped text with no
/// gold underline span and are omitted from `links`.
pub(crate) fn parse_rich_text_filtered<F: FnMut(&str) -> bool>(
    text: &str,
    kw_fg_hex: &str,
    kw_underline_hex: &str,
    mut is_interactive: F,
) -> ParsedRichText {
    let mut plain = PlainTracker::new(text.len());
    let mut markup = String::with_capacity(text.len() + 96);
    let mut links: Vec<(std::ops::Range<usize>, &'static str)> = Vec::new();

    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        let prefix = &rest[..open];
        push_text_with_bold(prefix, &mut plain, &mut markup);

        let after = &rest[open + 2..];
        let Some(close) = after.find("]]") else {
            push_text_with_bold(&rest[open..], &mut plain, &mut markup);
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
        push_text_with_bold(rest, &mut plain, &mut markup);
    }

    ParsedRichText {
        plain_text: plain.into_string(),
        markup,
        links,
    }
}

/// Parses `[[key]]` / `[[key|Display]]` links and `**bold**` emphasis into Pango markup plus
/// exact plain-text UTF-8 byte ranges for inline hover hit-testing (all valid links interactive).
#[cfg_attr(not(test), allow(dead_code))]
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

struct GlossaryEntry {
    key: &'static str,
    label: &'static str,
    category: &'static str,
    summary: &'static str,
    in_practice: &'static str,
    note: Option<&'static str>,
    wiki: Option<&'static str>,
}

const GLOSSARY: &[GlossaryEntry] = &[
    // ── Defenses & Survival ──
    GlossaryEntry {
        key: "armour",
        label: "Armour",
        category: "defense",
        summary: "Reduces incoming Physical hit damage. Unlike resistances, its effectiveness depends on how big the hit is.",
        in_practice: "Armour works great against swarms of small and medium hits (arrows, trash mobs), and much worse against giant boss slams unless you stack very high totals. It does nothing against Damage over Time (Bleed, Ignite) or elemental hits unless you have [[armour_vs_ele|Armour applies to Elemental]].",
        note: Some("Pair Armour with [[life]] or [[block]] so big boss slams don't punch straight through."),
        wiki: Some("https://www.poe2wiki.net/wiki/Armour"),
    },
    GlossaryEntry {
        key: "pdr",
        label: "Physical Damage Reduction",
        category: "defense",
        summary: "How much of a standard Physical hit your [[armour]] and flat physical reduction will absorb.",
        in_practice: "Because Armour gets weaker against bigger hits, the % shown here is an estimate against a typical boss hit, not a flat cap. Flat 'Additional Physical Damage Reduction' (from passives or shields) works at full strength even on huge slams.",
        note: Some("Check [[phys_max_hit]] next to PDR to see the actual biggest physical hit you can survive."),
        wiki: Some("https://www.poe2wiki.net/wiki/Armour"),
    },
    GlossaryEntry {
        key: "armour_vs_ele",
        label: "Armour vs Elemental",
        category: "defense",
        summary: "Makes a portion of your [[armour]] also reduce Fire, Cold, and Lightning hits.",
        in_practice: "Applies AFTER your [[resistances]] shrink the hit. If 75% Fire Resistance turns a 4,000 damage hit into 1,000, your Armour only has to mitigate that smaller 1,000 hit, so it blocks a much higher percentage.",
        note: Some("Top-tier endgame survival mod for Armour builds."),
        wiki: Some("https://www.poe2wiki.net/wiki/Armour"),
    },
    GlossaryEntry {
        key: "evasion",
        label: "Evasion",
        category: "defense",
        summary: "Gives a chance (up to 95%) to dodge enemy strikes and projectiles completely, taking zero damage and zero ailments.",
        in_practice: "Uses an entropy counter instead of pure streaky RNG, so you rarely get hit several times in a row by small hits, but you also cannot dodge forever. In PoE 2, Evasion works against attacks and spells except red-flash unblockable boss slams.",
        note: Some("Evasion raises [[ehp]] a lot, but does NOT raise [[max_hit]]. You still need enough [[life]] or [[energy_shield]] to survive the hit that gets through."),
        wiki: Some("https://www.poe2wiki.net/wiki/Evasion"),
    },
    GlossaryEntry {
        key: "energy_shield",
        label: "Energy Shield",
        category: "defense",
        summary: "An extra health pool that sits on top of your [[life]] and absorbs hit damage first.",
        in_practice: "In PoE 2, Chaos damage does NOT bypass Energy Shield like in PoE 1 — instead it deals **double damage** to Energy Shield (unless you take [[chaos_inoculation]]). Once you avoid losing ES or Life for a short window, [[es_recharge]] refills it rapidly.",
        note: Some("Because ES adds straight to your health pool, it directly raises [[max_hit]] against one-shots."),
        wiki: Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
    },
    GlossaryEntry {
        key: "es_recharge",
        label: "ES Recharge",
        category: "defense",
        summary: "Fast automatic refill of your [[energy_shield]] after you avoid taking damage for a short delay.",
        in_practice: "'Faster start of Energy Shield Recharge' shortens that wait time, which feels huge when dodging between packs or boss attacks.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
    },
    GlossaryEntry {
        key: "block",
        label: "Block Chance",
        category: "defense",
        summary: "Chance for your shield to completely negate an incoming hit so you take zero damage.",
        in_practice: "In PoE 2, passive Block works against both attacks and spells (except unblockable red-flash slams). Blocking a big hit still fills your [[heavy_stun]] bar, so keep your [[stun_threshold]] healthy.",
        note: Some("Default Block Chance is capped at 50% in PoE 2 (can be raised with '+% to Maximum Block Chance') — each point gets more valuable near the cap."),
        wiki: Some("https://www.poe2wiki.net/wiki/Block"),
    },
    GlossaryEntry {
        key: "deflect",
        label: "Deflection",
        category: "defense",
        summary: "Gives a chance to take less damage from a hit by a percentage.",
        in_practice: "Like [[evasion]], your chance to deflect compares your Deflection Rating against the attacker's Accuracy Rating. Most sources scale from Evasion or specialized passives and help smooth out spike hits.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Deflection"),
    },
    GlossaryEntry {
        key: "ehp",
        label: "Effective HP (EHP)",
        category: "defense",
        summary: "How much average raw damage you can soak across repeated hits before dying.",
        in_practice: "Combines your [[life]] and [[energy_shield]] pool with [[resistances]], [[armour]], [[evasion]], and [[block]]. Think of EHP as how tanky you feel against packs in maps.",
        note: Some("EHP can look huge from high Block or Evasion even when [[max_hit]] is low. Always check both."),
        wiki: None,
    },
    GlossaryEntry {
        key: "max_hit",
        label: "Worst Max Hit",
        category: "defense",
        summary: "The single biggest hit you can survive if Evasion and Block fail to trigger.",
        in_practice: "Shows the lowest of your [[phys_max_hit]], [[ele_max_hit]], and [[chaos_max_hit]]. This is your true one-shot limit against boss slams and corpse explosions.",
        note: Some("If Worst Max Hit drops a lot, you will start getting randomly one-shot even if [[ehp]] went up."),
        wiki: None,
    },
    GlossaryEntry {
        key: "phys_max_hit",
        label: "Physical Max Hit",
        category: "defense",
        summary: "Biggest single Physical hit you can live through without blocking or evading.",
        in_practice: "Raised by [[life]], [[energy_shield]], [[armour]], flat [[pdr|Physical Damage Reduction]], and 'Physical taken as Elemental'.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Armour"),
    },
    GlossaryEntry {
        key: "ele_max_hit",
        label: "Elemental Max Hit",
        category: "defense",
        summary: "Biggest single Fire, Cold, or Lightning hit you can survive (measured by your lowest elemental resist).",
        in_practice: "Raised first by hitting your 75% [[resistance_cap]], then by raising maximum resistance, [[life]]/[[energy_shield]], and [[armour_vs_ele]].",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "chaos_max_hit",
        label: "Chaos Max Hit",
        category: "defense",
        summary: "Biggest single Chaos hit you can survive — often the main hidden weak spot in early maps.",
        in_practice: "Raised by [[chaos_resistance]], [[life]], or total immunity from [[chaos_inoculation]] (shows ∞).",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "resistances",
        label: "Elemental Resistances",
        category: "defense",
        summary: "Reduces incoming Fire, Cold, and Lightning damage (both hits and Damage over Time) by that exact percentage.",
        in_practice: "Because damage taken is (100% minus Resist), every point closer to [[resistance_cap]] does more work. Going from 65% to 75% cuts elemental damage taken by **29%**.",
        note: Some("Capping Fire, Cold, and Lightning at 75% is the #1 defensive priority in Path of Exile 2."),
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "resistance_cap",
        label: "Resistance Cap (75%)",
        category: "defense",
        summary: "Your default cap is 75% Fire, Cold, Lightning, and Chaos resistance (can be raised up to 90% with '+% to Maximum Resistance').",
        in_practice: "Dropping from 75% to 65% is NOT '10% more damage' — you go from taking 25% of a hit to taking 35%, which is **40% more elemental damage taken**. The HUD warns UNCAP whenever a swap breaks cap.",
        note: Some("Keep ~15–20% [[overcap]] in endgame maps to stay capped under curses and [[exposure]]."),
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "overcap",
        label: "Resistance Overcap",
        category: "defense",
        summary: "Extra resistance above your 75% [[resistance_cap]], shown as 75% (+18).",
        in_practice: "Does nothing while uncursed, but absorbs enemy Elemental Weakness curses and [[exposure]] debuffs so your real resistance never dips below 75% mid-fight.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "chaos_resistance",
        label: "Chaos Resistance",
        category: "defense",
        summary: "Reduces Chaos hit and Poison damage. Much rarer on gear than elemental resists.",
        in_practice: "Purple ground pools, volatile plants, and poison rares hit hard in maps. Going from 0% to 50% Chaos Resist literally **doubles** your [[chaos_max_hit]].",
        note: Some("Aim for 30%+ in early maps and 60–75% for T15+ Waystones and pinnacle bosses."),
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "chaos_inoculation",
        label: "Chaos Inoculation (CI)",
        category: "defense",
        summary: "Keystone that sets your Maximum Life to 1 and makes you completely immune to Chaos damage AND Bleeding.",
        in_practice: "Turns [[energy_shield]] into your only health pool and makes [[chaos_max_hit]] infinite, so you never need Chaos Resistance on gear.",
        note: Some("Only take CI once your Energy Shield pool is big enough to tank boss hits by itself."),
        wiki: Some("https://www.poe2wiki.net/wiki/Chaos_Inoculation"),
    },
    GlossaryEntry {
        key: "life",
        label: "Maximum Life",
        category: "defense",
        summary: "Your main health bar. Protects against every damage type (Physical, Elemental, Chaos, DoTs) and sets your base [[stun_threshold]].",
        in_practice: "Flat '+to maximum Life' on gear gets multiplied by any '% increased maximum Life'. Every 1 point of [[strength]] also gives +2 Maximum Life.",
        note: Some("Good Life rolls on Armour, Rings, Amulet, Belt, and Boots are useful on almost every non-CI build."),
        wiki: Some("https://www.poe2wiki.net/wiki/Life"),
    },
    GlossaryEntry {
        key: "stun_threshold",
        label: "Stun Threshold",
        category: "defense",
        summary: "Controls how big a hit it takes to Light-Stun (interrupt) or [[heavy_stun]] you.",
        in_practice: "Your base Stun Threshold equals your [[life]]. A hit equal to your threshold has a 100% chance to stun, scaling down linearly (hits with ≤15% stun chance never stun). [[energy_shield]] builds have low Life, so they get stunned constantly unless they add flat Stun Threshold or 'ES added to Stun Threshold'.",
        note: Some("Especially important for melee, channeling, and [[block|Shield]] characters."),
        wiki: Some("https://www.poe2wiki.net/wiki/Stun"),
    },
    GlossaryEntry {
        key: "ailment_threshold",
        label: "Ailment Threshold",
        category: "defense",
        summary: "Controls how easily enemies build up [[freeze]], [[shock]], [[ignite]], and [[electrocute]] on you.",
        in_practice: "Higher Ailment Threshold makes cold and lightning hits fill less of your Freeze and Shock meters, preventing freeze-locks and +20% Shock damage taken.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Ailment"),
    },
    GlossaryEntry {
        key: "life_regen",
        label: "Life Regeneration",
        category: "defense",
        summary: "Passive [[life]] restored every second, even while running or dodging.",
        in_practice: "Offsets burning ground, bleed, poison, and chip damage when you aren't actively hitting enemies to [[leech]].",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Life"),
    },
    GlossaryEntry {
        key: "leech",
        label: "Life / Mana Leech",
        category: "defense",
        summary: "Restores Life, Mana, or Energy Shield over time based on a percentage of hit damage you deal to enemies.",
        in_practice: "Check the damage type restriction closely: 'Physical Attack Damage Leeched as Mana' gives **zero** leech if your skill converts 100% of its damage to Lightning or is a Spell. Leech stops as soon as the pool fills.",
        note: Some("Check the Breakdown tab to confirm PoB actually shows active Leech for your skill."),
        wiki: Some("https://www.poe2wiki.net/wiki/Leech"),
    },
    GlossaryEntry {
        key: "recoup",
        label: "Damage Recouped",
        category: "defense",
        summary: "Restores a percentage of hit damage you take (or prevent) back as Life, Mana, or ES over the next 8 seconds.",
        in_practice: "Stacks separately for each hit you take and keeps ticking even if you hit full life, making it strong against rapid packs and sustained boss damage. Does not trigger on Damage over Time.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Recoup"),
    },
    GlossaryEntry {
        key: "life_on_hit",
        label: "Life Gained on Hit / Kill",
        category: "defense",
        summary: "Instantly restores flat [[life]] the moment your hit connects or kills a monster — no waiting for regen or leech.",
        in_practice: "Great on fast-hitting, multi-projectile, or big-AoE skills because every enemy hit triggers instant healing. 'On Hit' works on bosses too; 'On Kill' only helps while clearing packs.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Life"),
    },

    // ── Offense & Combat Mechanics ──
    GlossaryEntry {
        key: "combo_dps",
        label: "Combo DPS",
        category: "offense",
        summary: "Combined Path of Building 2 DPS of your active skill rotation (main skill plus enabled combo/secondary skills).",
        in_practice: "Accounts for enemy resistances, [[increased_vs_more]], [[attack_cast_speed]], [[hit_chance]], [[crit_chance]], [[crit_damage]], and [[dot]]. If it says OFF, equipping this item disables your main skill (wrong weapon type or broken attribute/Spirit requirement).",
        note: Some("Open the Breakdown tab to see each skill's individual DPS change."),
        wiki: None,
    },
    GlossaryEntry {
        key: "dps",
        label: "Primary Skill DPS",
        category: "offense",
        summary: "Simulated damage per second of your main Path of Building 2 skill against an endgame boss.",
        in_practice: "Much more reliable than the in-game tooltip because PoB factors in enemy resistances, [[penetration]], [[exposure]], [[hit_chance]], and conditional supports.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "average_hit",
        label: "Average Hit Damage",
        category: "offense",
        summary: "Average damage of one hit (including crits), ignoring attack or cast speed.",
        in_practice: "Matters most for slow slams, [[ignite]], [[bleed]], [[freeze]], and [[heavy_stun]], because ailment strength and stun buildup scale from single-hit size rather than attack speed.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "dot",
        label: "DoT / Ailment DPS",
        category: "offense",
        summary: "Damage per second from [[ignite]], [[bleed]], [[poison]], or ground DoT skills.",
        in_practice: "Keeps dealing damage while you dodge boss mechanics, so real uptime is often higher than pure hit builds. In PoE 2, ailment DoTs scale from the pre-mitigation hit size that inflicted them.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Ailment"),
    },
    GlossaryEntry {
        key: "attack_cast_speed",
        label: "Attack / Cast Speed",
        category: "offense",
        summary: "How many times per second you use your skill. Scales both DPS and how snappy your animations feel.",
        in_practice: "Shorter animations leave you locked in place for less time during boss fights. On a weapon, [[local_vs_global|local Attack Speed]] multiplies the weapon's base speed before all global speed mods, making it much stronger than global speed.",
        note: Some("Watch your [[mana_loop]] — faster casting also spends mana faster."),
        wiki: None,
    },
    GlossaryEntry {
        key: "hit_chance",
        label: "Hit Chance",
        category: "offense",
        summary: "Chance that your Attack connects instead of missing enemy Evasion.",
        in_practice: "Spells always have 100% Hit Chance. Attacks compare your [[accuracy]] against enemy Evasion, and ranged attacks lose Accuracy past 2m distance in PoE 2. Critical hits also check Accuracy a second time to confirm.",
        note: Some("If Hit Chance is below 95% on an attack build, adding [[accuracy]] is usually a huge DPS gain."),
        wiki: Some("https://www.poe2wiki.net/wiki/Accuracy"),
    },
    GlossaryEntry {
        key: "accuracy",
        label: "Accuracy Rating",
        category: "offense",
        summary: "Raises Attack [[hit_chance]] and helps confirm Critical Hits (which check Accuracy twice).",
        in_practice: "Every point of [[dexterity]] gives +6 Accuracy Rating. Flat Accuracy on Gloves, Rings, Helmet, or Weapon fixes sub-95% Hit Chance fast.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Accuracy"),
    },
    GlossaryEntry {
        key: "crit_chance",
        label: "Critical Hit Chance",
        category: "offense",
        summary: "Chance for a hit to score a Critical Hit, multiplying its damage by your [[crit_damage]].",
        in_practice: "Your base crit comes from your weapon or spell gem (typically 5–15%). '% increased Critical Hit Chance' multiplies that base — so **local** crit on a weapon or flat '+% to Critical Hit Chance' is far stronger than global % crit.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Critical_hit"),
    },
    GlossaryEntry {
        key: "crit_damage",
        label: "Critical Damage Bonus",
        category: "offense",
        summary: "Extra damage added whenever you land a Critical Hit (base +100% bonus = 2× hit damage in PoE 2).",
        in_practice: "Shines once your [[crit_chance]] is high (35%+). Almost useless on non-crit or Resolute Technique builds.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Critical_hit"),
    },
    GlossaryEntry {
        key: "aoe",
        label: "Area of Effect (AoE)",
        category: "offense",
        summary: "Makes area skills hit a larger zone so you clear more monsters per cast and overlap ground explosions.",
        in_practice: "Great for [[mapping_axis|Mapping]] pace. Because area grows with radius squared, you need noticeable % increases to visibly widen the blast circle.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Area_of_effect"),
    },
    GlossaryEntry {
        key: "penetration",
        label: "Resistance Penetration",
        category: "offense",
        summary: "Makes your hits ignore a flat % of enemy Elemental Resistance, down to a floor of **0%** in PoE 2.",
        in_practice: "Unlike PoE 1, Penetration cannot push enemy resistance below 0% — it only counters positive resistances (like 50–75% on bosses). Use [[exposure]] or Curses to push resistances negative.",
        note: Some("Big boost against high-resist bosses; zero benefit on 0%-resist mobs."),
        wiki: Some("https://www.poe2wiki.net/wiki/Resistance"),
    },
    GlossaryEntry {
        key: "exposure",
        label: "Elemental Exposure",
        category: "offense",
        summary: "Debuff that lowers an enemy's Elemental Resistances — and unlike [[penetration]], it CAN push them below 0%.",
        in_practice: "Because it lowers the enemy's actual resistance stat, Exposure boosts both hit damage and elemental [[dot|Ailment DoTs]].",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Exposure"),
    },
    GlossaryEntry {
        key: "armour_break",
        label: "Armour Break",
        category: "offense",
        summary: "Debuff that strips enemy [[armour]]. At 0 Armour the target has Fully Broken Armour, taking 20% increased Physical damage and enabling payoff skills.",
        in_practice: "Key PoE 2 melee and crossbow combo: setup hits break Armour, then payoff skills consume Fully Broken Armour for burst damage or explosions.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Armour_Break"),
    },
    GlossaryEntry {
        key: "extra_damage",
        label: "Gain % of Damage as Extra",
        category: "offense",
        summary: "Adds bonus Elemental or Chaos damage equal to a % of your base hit — basically a pure multiplicative damage boost.",
        in_practice: "Unlike '% increased damage', adding a brand-new chunk of extra damage multiplies your total hit directly and lets physical skills inflict [[shock]], [[freeze]], or [[ignite]].",
        note: Some("One of the strongest offensive rolls on PoE 2 weapons, rings, quivers, and focuses."),
        wiki: Some("https://www.poe2wiki.net/wiki/Damage_conversion"),
    },
    GlossaryEntry {
        key: "increased_vs_more",
        label: "Increased vs More",
        category: "mechanic",
        summary: "Core Path of Exile math rule: 'Increased' adds together; 'More' multiplies everything.",
        in_practice: "If you already have +300% increased damage (4.0× total), another +40% increased takes you to 4.4× (only +10% real DPS). A 40% MORE multiplier takes you to 4.0 × 1.4 = 5.6× (a true +40% gain).",
        note: Some("That's why [[extra_damage]], [[skill_level|+Skill Levels]], [[crit_damage]], and [[local_vs_global|local weapon %]] beat plain '% increased damage' late game."),
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "local_vs_global",
        label: "Local vs Global Modifiers",
        category: "mechanic",
        summary: "LOCAL mods change THIS item's own base stats BEFORE your passive tree multiplies them. GLOBAL mods add into your character's overall pool.",
        in_practice: "On a weapon or armour piece, '% increased Physical Damage', 'Adds X to Y Damage', '% increased Attack Speed', '% increased Armour/Evasion/ES', and '% increased Critical Hit Chance' are local. They scale the white base numbers at the top of the item first, which makes them far stronger than global % rolls.",
        note: Some("On Rings, Amulets, Belts, and Jewels, almost every stat is global."),
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "skill_level",
        label: "+Level of Skills",
        category: "offense",
        summary: "Pushes matching Skill Gems above normal level caps — typically **+10–15% more DPS per level**.",
        in_practice: "Often the single highest-impact damage roll on Weapons, Amulets, Helmets, Focuses, and Gloves for spells, minions, and melee skills.",
        note: Some("Higher gem levels also raise [[mana_cost]] quickly, so check your mana recovery in Breakdown."),
        wiki: None,
    },
    GlossaryEntry {
        key: "ignite",
        label: "Ignite",
        category: "offense",
        summary: "Fire Damage over Time ailment triggered by Fire hits based on hit damage vs enemy [[ailment_threshold]].",
        in_practice: "Burns the target based on the Fire damage of the triggering hit. Only the strongest active Ignite deals damage at once.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Ignite"),
    },
    GlossaryEntry {
        key: "bleed",
        label: "Bleed",
        category: "offense",
        summary: "Physical Damage over Time ailment that ignores enemy Armour and deals extra damage if the enemy moves (or is Aggravated).",
        in_practice: "Physical hits do NOT bleed automatically — you need a source of Bleed chance. Damage scales from your single-hit Physical [[average_hit]], not attack speed.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Bleeding"),
    },
    GlossaryEntry {
        key: "poison",
        label: "Poison",
        category: "offense",
        summary: "Chaos Damage over Time ailment inflicted by Physical and Chaos hits. Unlike Ignite or Bleed, Poison can stack up to your stack limit.",
        in_practice: "Benefits from both big hit damage and fast [[attack_cast_speed]] once you raise your max Poison stacks.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Poison"),
    },
    GlossaryEntry {
        key: "shock",
        label: "Shock",
        category: "offense",
        summary: "Lightning ailment that makes affected enemies take **+20% increased damage** from all sources (more with Shock Magnitude).",
        in_practice: "Acts as a free universal boss damage debuff — even non-lightning builds often sneak in a Shock source for boss fights.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Shock"),
    },
    GlossaryEntry {
        key: "freeze",
        label: "Freeze & Chill",
        category: "offense",
        summary: "Cold buildup slows enemies (Chill) and completely immobilizes them (Freeze) once the Freeze bar fills.",
        in_practice: "Stops bosses and dangerous rares from attacking while also setting up Freeze-consumption payoff skills.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Freeze"),
    },
    GlossaryEntry {
        key: "electrocute",
        label: "Electrocute",
        category: "offense",
        summary: "Lightning buildup that sets enemy action speed to 0 and locks them in place like [[freeze]].",
        in_practice: "Gives lightning builds safe damage windows and interrupts dangerous enemy attacks.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Electrocute"),
    },
    GlossaryEntry {
        key: "heavy_stun",
        label: "Heavy Stun",
        category: "mechanic",
        summary: "PoE 2's stagger meter: filling a boss or monster's Heavy Stun bar knocks them down for several seconds.",
        in_practice: "Physical and Melee hits build bonus Heavy Stun. Enemies can also Heavy-Stun YOU if you block too many massive hits or have low [[stun_threshold]].",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Stun"),
    },
    GlossaryEntry {
        key: "thorns",
        label: "Thorns Damage",
        category: "offense",
        summary: "Deals damage back to enemies that hit you with a melee attack.",
        in_practice: "Not scaled by Attack or Spell damage modifiers — only worth prioritizing on dedicated Thorns builds (like Warbringer/Smith Thorns).",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Thorns"),
    },
    GlossaryEntry {
        key: "minion_damage",
        label: "Minion Stats",
        category: "offense",
        summary: "Minions ignore your own Attack and Spell damage — ONLY mods that explicitly say 'Minions' or 'Allies' apply to them.",
        in_practice: "Minion builds look for +Level of Minion Skills, [[spirit]] (to summon more minions), Minion Damage, and Minion Attack/Cast Speed on Sceptres, Helmets, and Amulets.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Minion"),
    },
    GlossaryEntry {
        key: "mana_cost",
        label: "Skill Mana Cost",
        category: "mechanic",
        summary: "Mana spent while executing your main skill (in PoE 2, mana is spent progressively during the skill animation).",
        in_practice: "Climbs steeply with [[skill_level|+Level of Skills]] and extra Support Gems. If Cost × Speed exceeds your Mana Regen + Leech, you will go dry mid-boss.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Mana"),
    },
    GlossaryEntry {
        key: "mana_loop",
        label: "Mana Sustainability Loop",
        category: "mechanic",
        summary: "Whether your Mana Regen + Mana Leech can continuously pay for your skill's [[mana_cost]] × [[attack_cast_speed]].",
        in_practice: "When the HUD shows a Mana loop deficit warning, you'll run out of mana on bosses unless you add Mana Regen, matching Mana Leech, Cost Efficiency, or Inspiration.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Mana"),
    },

    // ── Resources & Attributes ──
    GlossaryEntry {
        key: "spirit",
        label: "Spirit",
        category: "mechanic",
        summary: "Resource reserved to keep persistent buffs (Auras, Heralds, Cast-on-X Meta gems) and permanent Minions active.",
        in_practice: "Characters start with 0 Spirit and earn up to 100 permanently from campaign quests — every extra point comes from gear (Sceptres, Body Armours, Amulets, select Uniques). Dropping below your reserved total turns off active buffs or minions.",
        note: Some("High Spirit rolls on Body Armour, Amulet, or Sceptre are always in demand on Trade."),
        wiki: Some("https://www.poe2wiki.net/wiki/Spirit"),
    },
    GlossaryEntry {
        key: "mana",
        label: "Maximum Mana",
        category: "stat",
        summary: "Resource used to cast skills — and in PoE 2, higher Max Mana directly increases your base Mana Regeneration rate.",
        in_practice: "Every point of [[intelligence]] gives +2 Max Mana. Core for casters, high-level skills, and Archmage / Mind over Matter builds.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Mana"),
    },
    GlossaryEntry {
        key: "strength",
        label: "Strength (STR)",
        category: "stat",
        summary: "Red attribute: grants **+2 Maximum Life** per point and meets requirements for Armour, melee weapons, and red gems.",
        in_practice: "Dropping Strength below your build's requirement disables your gear or gems — check the (Req) number before swapping off a +Strength item.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Strength"),
    },
    GlossaryEntry {
        key: "dexterity",
        label: "Dexterity (DEX)",
        category: "stat",
        summary: "Green attribute: grants **+6 Accuracy Rating** per point and meets requirements for Evasion gear, bows/spears, and green gems.",
        in_practice: "Keeps Attack [[hit_chance]] high and satisfies high-level Dexterity gem requirements.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Dexterity"),
    },
    GlossaryEntry {
        key: "intelligence",
        label: "Intelligence (INT)",
        category: "stat",
        summary: "Blue attribute: grants **+2 Maximum Mana** per point and meets requirements for Energy Shield gear, wands/staves, and blue gems.",
        in_practice: "Needed for high-level spell/meta gems and fuels mana-stacking builds.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Intelligence"),
    },
    GlossaryEntry {
        key: "attributes",
        label: "Attributes (STR / DEX / INT)",
        category: "stat",
        summary: "Every item and skill gem requires minimum [[strength]], [[dexterity]], or [[intelligence]] to stay active.",
        in_practice: "'+to all Attributes' solves tight gem requirements on hybrid builds and scales attribute-stacking builds.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Attribute"),
    },
    GlossaryEntry {
        key: "move_speed",
        label: "Movement Speed",
        category: "stat",
        summary: "Determines both your walk/run speed AND the speed of your dodge roll.",
        in_practice: "Boots are the main source (up to +35% on rare boots). Faster movement means faster map clears and easier dodging on telegraphed boss slams.",
        note: Some("Endgame boots without +25–35% Movement Speed rarely sell well."),
        wiki: Some("https://www.poe2wiki.net/wiki/Movement_speed"),
    },
    GlossaryEntry {
        key: "presence",
        label: "Presence Radius",
        category: "mechanic",
        summary: "The circle around your character (default 4m) where 'in your Presence' auras, minion buffs, and enemy debuffs apply.",
        in_practice: "Wider Presence lets Sceptre auras reach your minions and lets close-range enemy debuffs apply from safer distance.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Distance"),
    },
    GlossaryEntry {
        key: "light_radius",
        label: "Light Radius",
        category: "stat",
        summary: "How far light spreads around you in dark areas.",
        in_practice: "Mostly visual comfort unless you run a specific unique or passive that scales off Light Radius.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Light_Radius"),
    },
    GlossaryEntry {
        key: "item_rarity",
        label: "Item Rarity (IIR)",
        category: "stat",
        summary: "Upgrades the rarity of dropped gear and improves currency tier conversion in PoE 2 (more Exalts and Divines vs low orbs).",
        in_practice: "Great once your [[resistances]] are capped and you clear comfortably. Never trade away survival or clear speed for Rarity if maps still feel rippy.",
        note: Some("Common endgame sweet spot is roughly 80–150% IIR without slowing down clears."),
        wiki: Some("https://www.poe2wiki.net/wiki/Rarity"),
    },
    GlossaryEntry {
        key: "charm_slots",
        label: "Charm Slots",
        category: "mechanic",
        summary: "Number of reactive Charms (Freeze, Stun, Bleed, Rarity) your Belt can hold at once.",
        in_practice: "Most belts only have 1 Charm Slot — belts with 2 or 3 Charm Slots are rare and sell for much more.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Charm"),
    },

    // ── Item & Crafting Mechanics ──
    GlossaryEntry {
        key: "prefix",
        label: "Prefix (PRE)",
        category: "mechanic",
        summary: "Half of a Rare item's modifiers (max 3 Prefixes). Usually holds flat/local Damage, Life, Armour/ES/EV, Move Speed, and Spirit.",
        in_practice: "An [[open_affix|open Prefix]] lets you use an Exalted Orb or Essence hoping to hit Life, Damage, or Move Speed.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "suffix",
        label: "Suffix (SUF)",
        category: "mechanic",
        summary: "The other half of a Rare item's modifiers (max 3 Suffixes). Usually holds Resistances, Attributes, Attack/Cast Speed, Crit, Accuracy, and +Skill Levels.",
        in_practice: "An [[open_affix|open Suffix]] lets you slam or craft Resistances, Attributes, or Speed.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "open_affix",
        label: "Open Affix Slots (P/S open)",
        category: "mechanic",
        summary: "Empty [[prefix]] or [[suffix]] slots on a non-corrupted Rare item (for example, 1P/2S open = 1 empty Prefix and 2 empty Suffixes).",
        in_practice: "A 3–4 mod item with open slots can still be upgraded with Exalted Orbs or Omens. A 6-mod (0P/0S) item is full and can only be altered with Chaos, Annulment, or Vaal orbs.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "mod_tier",
        label: "Modifier Tier (T1–T9)",
        category: "mechanic",
        summary: "Shows where a rolled stat sits in PoE 2's tier table — **T1 is the highest possible tier**.",
        in_practice: "Higher [[item_level]] unlocks better tiers. Three matching T1–T2 rolls are worth far more than six weak T6–T8 rolls.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "roll_pct",
        label: "Roll Percentile (%)",
        category: "mechanic",
        summary: "Where the number landed inside its tier's min–max range (100% = top roll for that tier, 0% = bottom roll).",
        in_practice: "On Uniques and top Rares, a 90–100% roll on the main stat can be worth several times more than a low roll.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "item_level",
        label: "Item Level (iLv)",
        category: "mechanic",
        summary: "Level of the area/monster that dropped the item — sets the best [[mod_tier]] brackets it can roll when crafted.",
        in_practice: "Does not grant stats on its own, and is separate from Required Level. Endgame crafting bases usually want **iLv 81–84+** so top T1 mods can roll.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Item"),
    },
    GlossaryEntry {
        key: "quality",
        label: "Item Quality (Q0–Q20)",
        category: "mechanic",
        summary: "Up to +20% multiplicative boost to a weapon's Physical Damage or an armour piece's Armour/Evasion/ES (via Whetstones or Armourer's Scraps).",
        in_practice: "In PoE 2, Quality is a **MORE** multiplier on the item's local base stat. Always check the Potential (Q20) banner before vendoring a Q0 drop.",
        note: Some("You cannot add Quality after an item is [[corrupted]]."),
        wiki: Some("https://www.poe2wiki.net/wiki/Quality"),
    },
    GlossaryEntry {
        key: "sockets_runes",
        label: "Sockets & Runes",
        category: "mechanic",
        summary: "Artificer's Orbs add sockets (1 on 1H/helm/gloves/boots, 2 on 2H/body) where you slot Runes or Soul Cores for free extra stats.",
        in_practice: "Iron Runes add +20% local Physical Damage (weapons) or +20% local Armour/EV/ES (armour). Resistance Runes patch missing Fire/Cold/Lightning/Chaos resist easily, and you can overwrite Runes later.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Rune"),
    },
    GlossaryEntry {
        key: "corrupted",
        label: "Corrupted Item",
        category: "mechanic",
        summary: "Hit with a Vaal Orb — its modifiers, Quality, and Sockets are permanently locked and cannot be crafted further.",
        in_practice: "Can gain a strong extra Vaal implicit or an extra Rune Socket, or brick. Turn on the Corrupted filter in the Price tab when pricing a good corrupted implicit.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Corrupted"),
    },
    GlossaryEntry {
        key: "sanctified",
        label: "Sanctified / Mirrored",
        category: "mechanic",
        summary: "Locked item states that block further currency crafting (Mirrored items are copies made with a Mirror of Kalandra).",
        in_practice: "Judge strictly on the stats already on the item.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "rare_item",
        label: "Rare Item",
        category: "mechanic",
        summary: "Yellow item with 3 to 6 random modifiers (up to 3 [[prefix|Prefixes]] and 3 [[suffix|Suffixes]]).",
        in_practice: "Most endgame gear slots use Rares combining high local base stats or Life/Spirit with resistances, speed, or +Skill Levels.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Rarity"),
    },
    GlossaryEntry {
        key: "unique_item",
        label: "Unique Item",
        category: "mechanic",
        summary: "Copper item with fixed special mechanics that normal gear cannot roll.",
        in_practice: "Uniques aren't automatically better than Rares — their value comes from enabling a build mechanic ([[combo_enabler]]) or rolling high [[roll_pct]] on the key stat.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Rarity"),
    },
    GlossaryEntry {
        key: "magic_item",
        label: "Magic Item",
        category: "mechanic",
        summary: "Blue item with at most 1 [[prefix]] and 1 [[suffix]].",
        in_practice: "Useful early in the campaign, or as a high-[[item_level]] crafting base with a strong T1 roll ready for a Regal Orb.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Rarity"),
    },
    GlossaryEntry {
        key: "waystone",
        label: "Waystone (Endgame Map)",
        category: "waystone",
        summary: "Consumable Atlas map item (T1–T16) whose mods make monsters deadlier in exchange for more Item Rarity, Pack Size, and Waystone drops.",
        in_practice: "The overlay checks every mod against your build and labels it **BRICK** (hard-counters your build), **WARN** (high rip risk), or **SAFE**.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Waystone"),
    },
    GlossaryEntry {
        key: "item_potential",
        label: "Q20 + Rune Potential",
        category: "mechanic",
        summary: "Simulates what this item's DPS and EHP will be after adding 20% [[quality]] and filling empty sockets with [[sockets_runes|Iron Runes]].",
        in_practice: "Helps you spot raw Q0 drops that actually beat your already-upgraded equipped gear once crafted.",
        note: None,
        wiki: Some("https://www.poe2wiki.net/wiki/Quality"),
    },

    // ── Pricing & Market Mechanics ──
    GlossaryEntry {
        key: "offline_estimate",
        label: "Instant Offline Estimate",
        category: "pricing",
        summary: "Fast local price guess calculated in under 1 ms from your item's affixes, defenses, and item level — no Trade2 request needed.",
        in_practice: "Shows immediately on Ctrl+C so you never stare at a blank spinner, then automatically updates once live PoE 2 Trade2 comparables finish loading. Also serves as a backup if Trade2 is rate-limited or finds zero matching listings.",
        note: Some("Offline estimates are wider than live [[fair_value|live comparables]] — always check live comps or Open on Trade before selling big drops."),
        wiki: None,
    },
    GlossaryEntry {
        key: "fair_value",
        label: "Fair Value (Q50 Median)",
        category: "pricing",
        summary: "Anti-fixer weighted median price — what similar items realistically trade for right now.",
        in_practice: "Weights [[instant_buyout]] listings higher than whisper listings, discounts stale/AFK sellers, scores [[comp_similarity]], and strips suspected [[price_fixer]] outliers from the bottom.",
        note: Some("List near Fair Value for normal sales, [[quick_sell]] to cash out fast, or [[patient_price]] if your rolls are high."),
        wiki: None,
    },
    GlossaryEntry {
        key: "quick_sell",
        label: "Quick-Sell Price (Q25)",
        category: "pricing",
        summary: "25th-percentile comparable price — list here when you want currency in minutes instead of waiting.",
        in_practice: "Sits above fake [[price_fixer]] bait at the bottom while still undercutting most active listings.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "patient_price",
        label: "Patient Price (Q75)",
        category: "pricing",
        summary: "75th-percentile comparable price — good starting price if your item has high [[roll_pct]] or [[open_affix|open affixes]] and you don't mind waiting.",
        in_practice: "Start here if you have stash room and lower the price over time if it doesn't sell.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "price_spread",
        label: "Q25–Q75 Price Range",
        category: "pricing",
        summary: "Middle 50% band of realistic comparable listings (Quick-Sell to Patient).",
        in_practice: "A tight range (like 12–15 Ex) means sellers agree closely. A wide range (like 1–4 Div) means roll quality or secondary mods swing the price — check the Top Comps.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "confidence",
        label: "Valuation Confidence",
        category: "pricing",
        summary: "How trustworthy this price estimate is (HIGH / MED / LOW), based on unique seller count, [[instant_buyout]] share, similarity, and spread.",
        in_practice: "HIGH means many separate sellers agree closely. LOW means few comps, relaxed filters, or wide price scatter — glance at the comps or click Open on Trade before selling.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "price_fixer",
        label: "Price-Fixer Protection",
        category: "pricing",
        summary: "Catches and filters out fake cheap listings posted by people who never answer whispers, hoping you list yours too cheap.",
        in_practice: "Flags clusters of ultra-cheap In-Person listings from repeated or stale accounts sitting far below [[instant_buyout]] prices.",
        note: Some("Never price an item solely off the 1–3 cheapest In-Person listings on Trade."),
        wiki: None,
    },
    GlossaryEntry {
        key: "instant_buyout",
        label: "Instant Buyout (⚡)",
        category: "pricing",
        summary: "PoE 2 asynchronous merchant listing that buyers can buy immediately with a gold fee — no waiting for whispers.",
        in_practice: "Because anyone can instantly snap up an underpriced Instant listing, fake [[price_fixer]] bait basically cannot survive there. That makes Instant prices the most reliable signal.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "in_person_trade",
        label: "In-Person Listing",
        category: "pricing",
        summary: "Standard whisper-to-trade listing where the seller has to invite you and trade manually.",
        in_practice: "More prone to AFK sellers and [[price_fixer]] bait at the floor, so the estimator weights these lower than [[instant_buyout]] comps.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "sell_callout",
        label: "SELL! Callout",
        category: "pricing",
        summary: "Pings you when an item is a downgrade for your build, yet valuable enough to sell instead of vendoring or disenchanting.",
        in_practice: "Automatically scaled to your character's equipped gear wealth and [[sell_strictness]] — so a 10 Ex drop alerts you while leveling, while an endgame character only gets pinged for real drops.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "sell_strictness",
        label: "SELL! Strictness",
        category: "pricing",
        summary: "Controls how high an item's [[fair_value]] must be (relative to your gear wealth) before showing the green SELL! banner.",
        in_practice: "Click the Sell: button on the Price tab to cycle Relaxed → Balanced → Strict → Uber anytime.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "meta_demand",
        label: "Cross-Build Meta Demand",
        category: "pricing",
        summary: "Shows what share of the live PoE 2 ladder plays builds that want THIS item's modifier mix.",
        in_practice: "Explains why an item that looks useless to your character can still sell for Divines to another popular build.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "combo_enabler",
        label: "Combo-Enabler Item",
        category: "pricing",
        summary: "A Unique or multi-synergy Rare that unlocks a popular endgame skill combo.",
        in_practice: "Usually liquid and fast to sell — check the key stat roll before listing.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "roll_floor",
        label: "Roll Floor (65% / 75% / 85%)",
        category: "pricing",
        summary: "How close comparable Trade listings must be to your item's rolls (75% searches for comps with at least 75% of your numbers).",
        in_practice: "Drop to 65% if too few comps match; raise to 85% when your rolls are near the top of their tier.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "same_base",
        label: "Same Base Filter",
        category: "pricing",
        summary: "Restricts Trade search to the exact same base item (e.g. only Barricade Tower Shield instead of all shields).",
        in_practice: "Turn on when the base itself matters (top endgame armour/weapon base or strong implicit like Amethyst Ring). Leave off on general rares to find more comps.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "comp_similarity",
        label: "Comparable Similarity (%)",
        category: "pricing",
        summary: "How closely a listed item matches your item's base stats, item level, sockets, and mods.",
        in_practice: "Comps at 80%+ similarity carry much more weight in [[fair_value]] than loose matches.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "histogram",
        label: "Price Distribution Histogram",
        category: "pricing",
        summary: "Shows where comparable listings cluster by price — the green-gold bar marks where [[fair_value]] sits.",
        in_practice: "One tight peak means clear market consensus. A tiny bar far below the main cluster is usually [[price_fixer]] bait.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "divine_exalt_rate",
        label: "Divine / Exalt Rate",
        category: "pricing",
        summary: "Live exchange rate between Divine Orbs and Exalted Orbs in your league.",
        in_practice: "Used to compare Exalt and Divine listings on one scale and automatically display Divines at ≥ 1 Div.",
        note: None,
        wiki: None,
    },

    // ── Build, Tiering & HUD Mechanics ──
    GlossaryEntry {
        key: "verdict_tiers",
        label: "Upgrade / Downgrade Tiers",
        category: "build",
        summary: "Grades an item from MASSIVE UPGRADE (U4) down to SEVERE DOWNGRADE (D3) or BLOCKED using PoB 2 mechanics across [[mapping_axis]], [[bossing_axis]], and [[tankiness_axis]].",
        in_practice: "🔒 FUTURE UPGRADE means it beats your current gear once you meet its level/stat requirement — stash it for later. SIDEGRADE means real tradeoffs worth checking.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "mapping_axis",
        label: "Mapping Axis",
        category: "build",
        summary: "Clear speed and map smoothness: combo clear DPS, [[move_speed]], [[aoe]], and sustain.",
        in_practice: "▲▲ means faster clears; ▼▼ means the swap slows your map pace (like losing Boot Movement Speed).",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "bossing_axis",
        label: "Bossing Axis",
        category: "build",
        summary: "Single-target boss fights: boss DPS, [[mana_loop]] sustain, and surviving big slams ([[max_hit]]).",
        in_practice: "An item can speed up mapping while hurting bossing if it breaks your mana loop or lowers Worst Max Hit.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "tankiness_axis",
        label: "Tankiness Axis",
        category: "build",
        summary: "Overall survival: [[ehp]], [[max_hit]], [[resistance_cap]] safety, [[stun_threshold]], and recovery.",
        in_practice: "Penalizes swaps that uncap an elemental resist or shrink your [[weakest_vector]].",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "weakest_vector",
        label: "Weakest Defense Vector",
        category: "build",
        summary: "Whichever damage type (Physical, Fire, Cold, Lightning, or Chaos) currently has your lowest [[max_hit]] — the most likely thing to one-shot you.",
        in_practice: "Patching your weakest vector does far more for real survival than stacking an already high defense.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "baseline_vs",
        label: "Baseline A vs B Compare (VS)",
        category: "control",
        summary: "Locks the current item as Baseline A so the NEXT item you Ctrl+C shows a direct B − A diff instead of comparing to equipped gear.",
        in_practice: "Handy when comparing two drops, two stash items, or two Trade listings side by side without equipping either.",
        note: Some("Click VS ★ again to clear Baseline A and go back to comparing against equipped gear."),
        wiki: None,
    },
    GlossaryEntry {
        key: "weapon_set_swap",
        label: "Weapon Set 1 ↔ Set 2",
        category: "build",
        summary: "PoE 2 lets you assign skills and separate passive points to Weapon Set 1 and Set 2, swapping automatically when you cast.",
        in_practice: "Many builds put clear on Set 1 and a boss curse, exposure, shock, or single-target weapon on Set 2.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "skill_combo",
        label: "PoE 2 Skill Combo",
        category: "build",
        summary: "Two-part skill interaction where a Setup skill primes a target (Shock, Freeze, Armour Break, Lightning Rod, Bell) and a Payoff skill detonates it.",
        in_practice: "✓ Active means both halves are equipped; ⚠ Partial shows the missing skill holding your combo back.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "build_guide",
        label: "Linked Build Guide",
        category: "build",
        summary: "Compares your gear, passive tree, and gems against a linked Maxroll, pobb.in, Mobalytics, or PoB XML guide stage.",
        in_practice: "Switch stages (Campaign → Maps → Endgame) to track the right target affixes and next passive nodes.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "keystone",
        label: "Keystone Passive",
        category: "build",
        summary: "Build-defining passive node with a major upside paired with a real downside (like [[chaos_inoculation]], Unwavering Stance, or Giant's Blood).",
        in_practice: "Usually changes how you gear your character — read both the upside and downside before taking it.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "notable",
        label: "Notable Passive",
        category: "build",
        summary: "Strong medium passive node at the end of a wheel — the main power spikes you path toward.",
        in_practice: "Can also be Instilled directly onto an Amulet using Distilled Emotions without spending tree points.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "pinned_stat",
        label: "Pinned Build Stat",
        category: "build",
        summary: "A stat listed in your profile's pinned_stats so it gets highlighted prominently in affixes and tables.",
        in_practice: "Lets you spot build-critical rolls (like Armour, Block, Spirit, or ES) at a glance.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "hud_move",
        label: "Move & Save HUD Position",
        category: "control",
        summary: "Drag the center grip in the top bar or item title plate anywhere on screen — your position saves automatically.",
        in_practice: "Double-click the grip (or click Dock Flip ◧/◨) to snap back to a corner dock anytime.",
        note: Some("Clamps automatically inside screen bounds if you change monitors."),
        wiki: None,
    },
    GlossaryEntry {
        key: "hud_scale",
        label: "Adaptive & Manual HUD Scaling",
        category: "control",
        summary: "Window size, icons, and fonts adapt to your monitor resolution automatically, and you can zoom manually with any corner or Ctrl + Scroll.",
        in_practice: "Drag any corner to resize smoothly (65%–225%).",
        note: Some("Your zoom saves automatically and re-adapts across 1080p, 1440p, and 4K displays."),
        wiki: None,
    },
    GlossaryEntry {
        key: "hud_pin",
        label: "Pin HUD Open",
        category: "control",
        summary: "Disables auto-hide and keeps your current tab open when you Ctrl+C more items.",
        in_practice: "Still hides automatically if you switch to another app or virtual desktop, and comes right back when you return to PoE 2.",
        note: None,
        wiki: None,
    },
    GlossaryEntry {
        key: "hud_sync",
        label: "Live PoE 2 Character Sync",
        category: "control",
        summary: "Pulls your latest equipped gear, skill gems, level, and passive tree into Path of Building 2.",
        in_practice: "Also runs automatically after zone changes when auto_sync is on.",
        note: None,
        wiki: None,
    },

    // ── PoE 2 1.0 Endgame Crafting Mechanics ──
    GlossaryEntry {
        key: "whittling",
        label: "Omen of Whittling",
        category: "mechanic",
        summary: "An active inventory Omen that makes your next Chaos Orb replace the lowest-level stat on a Rare item instead of a random one.",
        in_practice: "Normally, a Chaos Orb deletes a random stat and adds a new one — which can ruin your best rolls. With Omen of Whittling active in your inventory, the Chaos Orb is guaranteed to delete whichever unlocked stat has the **smallest required level** (shown as i5, i12, i44 in the Mod Risk Ladder), keeping your high-level rolls safe.\n\n**Watch out:** it checks that hidden **i## level**, NOT the [[mod_tier|T1–T13 tier number]]. For example, a T1 Light Radius roll (i33) gets deleted before a T4 Life roll (i44). [[fracturing_orb|Fractured]] stats are never touched, ties pick 50/50, and Sinistral / Dextral Erasure restrict it to [[prefix|Prefixes]] or [[suffix|Suffixes]] only.",
        note: Some("Only works on Rare items (Chaos Orbs cannot be used on Magic/blue items). Press Alt+Ctrl+C in game on hybrid mods so this panel reads each mod's exact i## level."),
        wiki: Some("https://www.poe2wiki.net/wiki/Omen_of_Whittling"),
    },
    GlossaryEntry {
        key: "fracturing_orb",
        label: "Fracturing Orb",
        category: "mechanic",
        summary: "Permanently locks one random explicit modifier on a [[rare_item|Rare item]] that has at least 4 explicit modifiers and no existing Fractured modifier.",
        in_practice: "Once locked, Chaos Orbs, Annulments, Essences, and [[whittling|Omen of Whittling]] cannot remove or reroll that stat. An unrevealed [[desecrated_mods|Desecrated mod]] counts toward the 4-mod minimum yet **cannot be fractured**, raising your odds of locking the target stat from 1-in-4 (**25%**) to 1-in-3 (**33.3%**).",
        note: Some("Stop at 4 explicit mods (or 3 real mods + 1 unrevealed Desecrated mod) before fracturing — a 5th or 6th mod cuts your odds to 20% or 16.7%."),
        wiki: Some("https://www.poe2wiki.net/wiki/Fracturing_Orb"),
    },
    GlossaryEntry {
        key: "desecrated_mods",
        label: "Desecrated / Abyssal Bone Mods",
        category: "mechanic",
        summary: "Abyssal Bones add a hidden Desecrated modifier that you unveil at the Well of Souls into one of 3 distinct modifier choices (max 1 per item).",
        in_practice: "Bone tiers set the mod-level window: **Gnawed** caps at iLv 64 or below, **Preserved** has no mod-level floor, and **Ancient** sets a minimum modifier level of 40. Unveiling draws 3 distinct modifier groups from normal + Abyssal pools unless Omen of the Abyssal Lord forces Abyssal-only mods. Once revealed, a Desecrated mod can still be removed by Chaos Orbs, [[whittling|Omen of Whittling]], Orbs of Annulment, or Perfect/Corrupted Essences — while Omen of Light + Orb of Annulment guarantees removing ONLY the Desecrated mod.",
        note: Some("Leave a Desecrated mod unrevealed to boost [[fracturing_orb]] odds to 33.3%, but reveal it BEFORE using [[whittling]] so the in-game highlight stays accurate."),
        wiki: Some("https://www.poe2wiki.net/wiki/Desecrated_modifier"),
    },
    GlossaryEntry {
        key: "abyssal_echoes",
        label: "Omen of Abyssal Echoes",
        category: "mechanic",
        summary: "Grants a one-time **commit-or-discard** reroll of the 3 Well of Souls unveil options when revealing a [[desecrated_mods|Desecrated mod]].",
        in_practice: "Clicking reroll permanently discards batch 1 — you cannot go back to pick an earlier choice, and batch 2 rolls fresh so mods you already saw in batch 1 can repeat.",
        note: Some("Only burn the reroll when all 3 starting choices are misses you would strip anyway; take a solid hit on batch 1."),
        wiki: Some("https://www.poe2wiki.net/wiki/Omen_of_Abyssal_Echoes"),
    },
    GlossaryEntry {
        key: "bloodmarked",
        label: "Bloodmarked / Bloodforged Suffixes",
        category: "mechanic",
        summary: "PoE 2 1.0 adds 68 Bloodmarked [[suffix|Suffixes]] applied via Bloodvials at Varric's Reforging Bench, with a hard limit of 1 per item.",
        in_practice: "Bloodmarked suffixes occupy a standard suffix slot and can roll exclusive utility stats or grant active skills unavailable in normal modifier pools.",
        note: Some("WARNING: Runeforging an item that grants a skill from a Bloodmark **silently deletes the granted skill**. Never Runeforge an item if you rely on its Bloodmark skill."),
        wiki: Some("https://www.poe2wiki.net/wiki/Reforging_Bench"),
    },
    GlossaryEntry {
        key: "crystallisation",
        label: "Omen of Crystallisation",
        category: "mechanic",
        summary: "Forces a Perfect or Corrupted Essence used on a [[rare_item|Rare item]] to remove ONLY a [[prefix]] (Sinistral) or ONLY a [[suffix]] (Dextral) before adding the guaranteed Essence mod.",
        in_practice: "Without Crystallisation, Perfect and Corrupted Essences delete a random non-fractured mod from anywhere on the item. **Sinistral Crystallisation** protects your Suffixes by restricting removal to Prefixes; **Dextral Crystallisation** protects your Prefixes by restricting removal to Suffixes.",
        note: Some("Verify whether the Essence adds a Prefix or Suffix before clicking so you protect the finished half of the item."),
        wiki: Some("https://www.poe2wiki.net/wiki/Essence"),
    },
    GlossaryEntry {
        key: "sanctification",
        label: "Omen of Sanctification & Vaal",
        category: "mechanic",
        summary: "Final locking step — Omen of Sanctification + Divine Orb (randomizes mods to 80–120% of normal ranges) or a Vaal Orb ([[corrupted]]) permanently blocks all further crafting.",
        in_practice: "Once [[sanctified]] or [[corrupted]], you can never add Whetstones/Scraps ([[quality]]), Artificer Sockets, an [[amulet_anoint|Amulet Anoint]], or more crafting orbs. Always finish **20% Quality**, **Max Artificer Sockets**, **Amulet Anoint**, and **Runes / Soul Cores** first.",
        note: Some("Sanctified rolls can exceed normal tier caps (up to 1.2× max) or drop below tier floors (down to 0.8× min) — only click once every reversible step is finished."),
        wiki: Some("https://www.poe2wiki.net/wiki/Omen_of_Sanctification"),
    },
    GlossaryEntry {
        key: "ilvl_breakpoints",
        label: "Item Level (iLv) Cutoffs",
        category: "mechanic",
        summary: "Exact [[item_level]] gates that determine which top-tier [[mod_tier|T1 modifiers]] can ever roll on a base item.",
        in_practice: "No currency orb can roll a modifier whose required level is higher than the base's item level. Key endgame cutoffs include **iLv 81** (+5 to Spell/Elemental/Chaos Skill Levels on Wands and Staves) and **iLv 82** (T1 local Physical %, Armour/Evasion/ES %, top Resistances, and 35% Movement Speed on Boots).",
        note: Some("Check missed iLv cutoffs before spending Divines on an iLv 79–80 base that can never hit T1."),
        wiki: Some("https://www.poe2wiki.net/wiki/Item_level"),
    },
    GlossaryEntry {
        key: "drop_tier_vs_mod_tier",
        label: "Drop Tier vs Modifier Tier",
        category: "mechanic",
        summary: "Unidentified **Drop Tier (Tier 1–5)** and identified **Modifier Tier (T1–T13)** run in opposite directions and affect different stages of the item.",
        in_practice: "On an unidentified drop, **Tier 5 is best** — it filters weak low-level mods out of the initial identification roll only. Once identified, [[mod_tier|Modifier Tier T1 is best]], and every orb you use afterward ignores Drop Tier and checks [[item_level]] and [[ilvl_breakpoints]] instead.",
        note: Some("Do not overpay for an already-identified Tier 5 brick expecting better Chaos or Exalt rolls — Drop Tier only counts on the initial ID."),
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "reforge_3to1",
        label: "Reforging Bench 3-to-1",
        category: "pricing",
        summary: "Combining 3 identical Liquid Emotions, Essences, Runes, or Waystones at the Reforging Bench yields 1 item of the next tier up.",
        in_practice: "When 1 next-tier item sells on Alva for more than 3× the input item's [[fair_value]], reforging in multiples of 3 before listing is zero-RNG profit.",
        note: Some("Check liquidity on the higher tier before converting huge stacks so wide bid-ask spreads do not erase small margins."),
        wiki: Some("https://www.poe2wiki.net/wiki/Reforging_Bench"),
    },
    GlossaryEntry {
        key: "amulet_anoint",
        label: "Amulet Instill / Anoint",
        category: "mechanic",
        summary: "Combines 3 Liquid Emotions to allocate a passive tree [[notable|Notable]] directly on your Amulet without spending tree points.",
        in_practice: "Because an anoint is a major DPS or survival multiplier, comparing an un-anointed ground Amulet straight against your equipped anointed Amulet would make good drops look artificially worse. This overlay copies your equipped Amulet's anoint onto raw Amulet drops during PoB 2 comparison so stats compare fairly.",
        note: Some("Instill your target [[notable]] BEFORE using a Vaal Orb or [[sanctification|Omen of Sanctification]] — locked Amulets cannot be anointed."),
        wiki: Some("https://www.poe2wiki.net/wiki/Liquid_Emotion"),
    },
    GlossaryEntry {
        key: "craft_base_caps",
        label: "Base Prefix / Suffix Caps",
        category: "mechanic",
        summary: "Standard [[rare_item|Rares]] hold 3 [[prefix|Prefixes]] + 3 [[suffix|Suffixes]], but Rare Jewels (2P/2S), [[magic_item|Magic]] items (1P/1S), and special bases shift those caps.",
        in_practice: "Special endgame bases override the normal 3P/3S split via their implicit: **Dusk Ring (4P/2S)**, **Gloam Ring (2P/4S)**, **Penumbra Ring (5P/1S)**, **Tenebrous Ring (1P/5S)**, and **Absent Amulet (2P/2S)**.",
        note: Some("Always verify open slots against the base's real cap before slamming Exalts or planning a [[fracturing_orb|Fracture]]."),
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },

    // ── Wave 2: Ange Safety, Build Doctor, Weighted Trade & Crafting Wallet ──
    GlossaryEntry {
        key: "ange_safe_floor",
        label: "Ange / Safe Buyout Floor",
        category: "pricing",
        summary: "Anti-snipe price floor for Ange / Merchant Tab [[instant_buyout|Instant Buyouts]] — unlike PoE 1 whispers, Merchant Tab listings sell immediately with zero warning if you list too low.",
        in_practice: "Underpricing a rare by 50% in a Merchant Tab gets bought by a live-search buyer in 2 seconds before you can pull it. Start at **Patient List** and step down gradually toward the **Safe Floor** (at least 85% of [[fair_value]], or 100% of Fair Value on LOW-confidence or [[meta_sleeper]] drops) while ignoring fake [[price_fixer]] bottom listings.",
        note: Some("Start at Patient List and lower by 10–15% every few hours if unsold instead of dumping below Safe Floor."),
        wiki: None,
    },
    GlossaryEntry {
        key: "meta_sleeper",
        label: "Off-Build Meta Sleeper",
        category: "pricing",
        summary: "An item that looks like a Downgrade for your character yet hits a chase stat breakpoint another popular PoE 2 archetype pays multiple Divines for.",
        in_practice: "Flags high-demand cross-class rolls you might vendor on an unrelated class: **+4/+5** [[skill_level|+Level of Skills]] weapons, **30–35%** [[move_speed]] Boots, **50+** [[spirit]] on Body Armour/Amulets/Sceptres, high local [[energy_shield]] or [[armour]], 450+ DPS or dual-crit weapons, and strong triple [[resistances]] + [[life]] or [[chaos_resistance]]. Automatically lifts your [[ange_safe_floor]].",
        note: Some("Never vendor or toss a flagged Meta Sleeper into a cheap dump tab without checking live Trade comps first."),
        wiki: None,
    },
    GlossaryEntry {
        key: "build_breakage",
        label: "Pre-Equip Build Breakage",
        category: "build",
        summary: "Checks whether equipping or buying an item breaks your character's [[attributes]], [[spirit]] budget, 75% [[resistance_cap]], or active skill gems.",
        in_practice: "Swapping off a piece with +[[strength]], +[[dexterity]], +[[intelligence]], or [[spirit]] can drop you below gem or gear requirements — silently disabling skills and auras — or uncap elemental resists. Most gaps are patched cheaply by swapping a [[sockets_runes|Rune / Soul Core]] or moving 1–2 passive travel nodes.",
        note: Some("Check Breakage before buying an upgrade on Trade so you factor the Rune or respec fix into the real cost."),
        wiki: Some("https://www.poe2wiki.net/wiki/Attribute"),
    },
    GlossaryEntry {
        key: "weighted_sum_trade",
        label: "Weighted Sum Trade2 Search",
        category: "pricing",
        summary: "Scores PoE 2 Trade2 listings by **stat × weight** derived from your character's real Path of Building 2 DPS and [[ehp]] sensitivities instead of rigid AND filters.",
        in_practice: "Rigid AND searches requiring 5 exact mods often return zero items or hide cheaper upgrades with bigger rolls on the stats that actually move your build. Weighted Sum ranks every combination of your best stats (such as [[life]], [[energy_shield]], [[resistances]], [[spirit]], or [[skill_level]]) inside your Exalt/Divine cap.",
        note: Some("Ctrl+C top listings from the Trade page to verify exact PoB 2 stat gains and [[build_breakage]] before buying."),
        wiki: None,
    },
    GlossaryEntry {
        key: "ci_stun_freeze",
        label: "CI / ES Stun & Freeze Threshold",
        category: "defense",
        summary: "By default PoE 2 scales [[stun_threshold]] and [[ailment_threshold]] from Maximum [[life]], leaving 1-Life [[chaos_inoculation|CI]] and heavy [[energy_shield]] builds vulnerable to chain micro-stuns and freezes.",
        in_practice: "Even with 8,000+ ES, a 1-Life character gets stunned or [[freeze|frozen]] by small hits unless you convert ES to Threshold via passives, instill an [[amulet_anoint|Amulet Anoint]] like Icebreaker, add flat Stun/Ailment Threshold on gear/jewels, or slot Stun and Thawing Charms in your [[charm_slots]].",
        note: Some("If maps feel clunky and your casts keep getting cancelled on a CI/ES build, fix Stun and Freeze Threshold before stacking more raw ES."),
        wiki: Some("https://www.poe2wiki.net/wiki/Stun"),
    },
    GlossaryEntry {
        key: "craft_weights_provenance",
        label: "Craft Odds Weight Provenance",
        category: "mechanic",
        summary: "Labels how exact a crafting step's hit chance is, because GGG hides PoE 2 modifier spawn weights server-side so every external tool estimates them.",
        in_practice: "**Deterministic (100%)** uses exact in-game mechanics ([[whittling]], [[fracturing_orb]] counts, guaranteed Essences). **Calibrated Est.** uses empirical relative weights (roughly ±15% accuracy). **Unweighted Range** shows an honest min–max interval when no calibrated weight sample exists for that pool.",
        note: Some("Treat Deterministic steps as exact math; use Calibrated Est. and Unweighted Range as rough cost bands before burning Divines."),
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "craft_wallet",
        label: "2-Tier Crafting Wallet",
        category: "mechanic",
        summary: "Plans crafting moves using either your **Trade Liquid** [[divine_exalt_rate|Ex/Div]] budget or **SSF Owned Only** stacks captured automatically whenever you press Ctrl+C on orbs, Omens, Essences, or Bones in stash.",
        in_practice: "**Trade Liquid** prices every orb against your Ex/Div budget cap using [[fair_value|live league rates]]. **SSF Owned Only** restricts recommendations to currency stacks captured from normal in-game Ctrl+C copies (zero API logins) and tags moves you already have materials for.",
        note: Some("Toggle Opportunity Cost vs Owned = Free on the Wallet sub-tab to decide whether owned orbs count at their Alva resale price."),
        wiki: None,
    },

    // ── Wave 3: Endgame Mapping Suite (Regex, Session Tracker, Tablets & Relics) ──
    GlossaryEntry {
        key: "stash_regex",
        label: "PoE 2 Stash & Vendor Regex",
        category: "waystone",
        summary: "Compiles a native Path of Exile 2 search string (hard capped at **250 bytes**) that highlights safe Waystones, high-value Tablets, Sekhema Relics, or Town Vendor gear.",
        in_practice: "Quoted exclusions like **\"!mum pl|penetrate\"** dim every item containing a brick modifier, while quoted OR groups like **\"pack size|quantity\"** highlight your target juice rolls. The compiler packs high-priority bricks first so you never overrun PoE 2's 250-character search box.",
        note: Some("Click Copy Regex, then press Ctrl+F and Ctrl+V inside your Stash Tab or Town Vendor window in PoE 2."),
        wiki: Some("https://www.poe2wiki.net/wiki/Waystone"),
    },
    GlossaryEntry {
        key: "map_session",
        label: "Map Session & Div/hr Tracker",
        category: "waystone",
        summary: "Reads Path of Exile 2's local Client.txt log incrementally to measure map clear pace, hideout downtime, deaths, and passive Ctrl+C loot value per hour.",
        in_practice: "Returning to your Hideout for up to **90 seconds** to dump loot pauses the active map timer and resumes the same run when you step back through the portal. Valued items copied with Ctrl+C (1 Exalt or higher) are added to session loot once with automatic duplicate filtering.",
        note: Some("Pure local file reading — zero game memory access and zero external API logins."),
        wiki: None,
    },
    GlossaryEntry {
        key: "precursor_tablet",
        label: "Precursor Tablet",
        category: "waystone",
        summary: "Endgame Atlas item slotted into Lost Towers to add Breach, Delirium, Ritual, Expedition, Irradiated, or Map Boss modifiers to surrounding maps.",
        in_practice: "**Item Quantity**, **Mechanic Juice**, **Item Rarity**, **Pack Size**, and **Rare Monsters** scale every map inside Tower range (6–10 maps). Pairing two S/A-tier rolls on a high-reach Tablet beats rolling a single map alone.",
        note: Some("Toss low C-tier filler Tablets into the [[reforge_3to1|Reforging Bench (3:1)]] for fresh rolls — never reforge Unique Tablets."),
        wiki: Some("https://www.poe2wiki.net/wiki/Precursor_Tablet"),
    },
    GlossaryEntry {
        key: "sekhema_relic",
        label: "Trial of the Sekhemas Relic",
        category: "waystone",
        summary: "Placed on the Relic Altar before starting a Trial of the Sekhemas to boost Honour defense, Merchant options, Boss damage, and Relic drops.",
        in_practice: "Capping **Honour Resistance at 75%** is mandatory for smooth Floor 4 runs. After cap, prioritize **Merchant Choices**, **Bosses Take Increased Damage**, **Quantity of Relics**, and **Movement Speed**. Compact 1×2 Urns and 2×1 Seals fit more strong mods onto your Altar.",
        note: Some("Combine unwanted Magic Relics 3:1 at the [[reforge_3to1|Reforging Bench]] to fish for dual S-tier rolls."),
        wiki: Some("https://www.poe2wiki.net/wiki/Relic"),
    },

    // ── Craft M3: Multi-Step MDP Planner, Budget DP, 10k MC & Virtual Bench ──
    GlossaryEntry {
        key: "craft_mdp_plan",
        label: "Multi-Step Craft Plan (MDP)",
        category: "mechanic",
        summary: "Finds the cheapest legal PoE 2 1.0 crafting sequence to hit your chosen target modifiers, including when to restart on a fresh base instead of sinking more orbs.",
        in_practice: "Evaluates Transmutes, Augments, Regals, Alchemy, Greater/Perfect Exalts, [[whittling|Whittling]], Annulments, Essences, Abyssal Bones, and [[fracturing_orb|Fracturing Orbs]] across every reachable state. Because PoE 2 has no Orb of Scouring, the planner checks whether starting over on a fresh base beats trying to salvage a bricked rare.",
        note: Some("Pin a solved plan to track your next step directly in Compact Craft as you Ctrl+C updated items mid-craft."),
        wiki: Some("https://www.poe2wiki.net/wiki/Modifier"),
    },
    GlossaryEntry {
        key: "budget_survival_dp",
        label: "Max Budget Survival Mode",
        category: "mechanic",
        summary: "Optimizes your crafting steps to maximize the chance of finishing inside your Exalt/Divine cap instead of chasing the lowest average cost.",
        in_practice: "A line with lower average cost can still bust a small stash on a single bad Fracture or Chaos streak. **Max Budget Survival** shifts toward safer Essences, tiered Exalts, and earlier bailouts whenever remaining funds drop low, showing your exact finish odds inside the cap.",
        note: Some("Switch to Max Budget % when crafting on a fixed stash budget you cannot afford to bust."),
        wiki: None,
    },
    GlossaryEntry {
        key: "mc_percentiles",
        label: "10,000-Trial Cost Distribution",
        category: "mechanic",
        summary: "Verifies a solved plan by simulating 10,000 full crafts on the exact concrete PoE 2 modifier pool, reporting lucky (**p10**), typical (**p50**), average (**mean**), and unlucky (**p90**) costs.",
        in_practice: "Crafting costs are right-skewed: half of crafts finish below **p50**, while an unlucky 1-in-10 run reaches **p90** or higher. If you only hold the median cost in stash, you still have roughly a 50% chance of running dry before finishing.",
        note: Some("Look at **p75–p90** and **P(<=Budget)** before starting an expensive endgame craft."),
        wiki: None,
    },
    GlossaryEntry {
        key: "virtual_craft_bench",
        label: "Virtual Crafting Bench",
        category: "mechanic",
        summary: "Risk-free in-HUD PoE 2 1.0 crafting sandbox where you can click real orbs, toggle Omens, edit rolls, and run live Path of Building 2 DPS/EHP diffs without spending a single orb in game.",
        in_practice: "Uses the same concrete modifier pools, required mod levels, [[whittling]] rules, and [[fracturing_orb]] odds as the real game, with 50-step Undo and Reset. Click **PoB Diff** at any point to measure your simulated item's exact Combo DPS, EHP, and Max Hit change without touching your real HUD item.",
        note: Some("Great for checking whether landing one extra T1 roll actually moves your build before buying expensive Omens."),
        wiki: None,
    },
    GlossaryEntry {
        key: "craft_vs_buy_trade",
        label: "Craft vs. Buy Trade2 Check",
        category: "pricing",
        summary: "Compares your simulated crafting cost against buying a finished item with the same target modifiers on Path of Exile 2 Trade2 instant buyout.",
        in_practice: "Builds a live Trade2 search straight from each target modifier's official stat hash, item category, and minimum iLvl. Crafting wins when finished listings are scarce or overpriced; buying wins when common 2–3 mod rares already sit cheaper on Trade2 than expected orb spend.",
        note: Some("Always click Buy Similar before committing Divines to a common base — finished rares often trade below raw craft cost."),
        wiki: None,
    },
    GlossaryEntry {
        key: "craft_goal_build",
        label: "Craft Goal: For My Build",
        category: "mechanic",
        summary: "Ranks legal crafting orbs by how much they upgrade THIS item for your own Path of Building 2 character per Exalt spent.",
        in_practice: "Every rollable stat is scored from your live PoB 2 sensitivities (Combo DPS, EHP, and Max Hit) plus your attached guide's wanted stats. Destructive moves (like Perfect Essences or Whittling Chaos) subtract the value of the stat they might delete. This mode does NOT check whether the finished item sells for a profit — switch to [[craft_goal_profit|For Profit]] when crafting to flip.",
        note: Some("Watch the Worth-It banner under the header: on low-iLv or big downgrade bases, buying a cheap Rare usually beats spending orbs."),
        wiki: None,
    },
    GlossaryEntry {
        key: "craft_goal_profit",
        label: "Craft Goal: For Profit",
        category: "pricing",
        summary: "Ranks legal crafting orbs by expected resale profit: Expected Post-Craft Price minus Current Price minus Currency Cost.",
        in_practice: "Uses the offline market pricing model and live Alva currency prices to simulate what the item is worth across the WHOLE trade market — including stats your own build does not use (like Spell Damage or Energy Shield on a Warrior). An orb is only marked +EV when expected profit beats both currency cost and pricing uncertainty; if every legal move loses Exalts, the banner tells you not to craft to sell.",
        note: Some("Offline market estimates carry price uncertainty — treat Thin Margin moves cautiously and check live Trade2 listings before spending Divines."),
        wiki: None,
    },
];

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
        let mut by_key = HashMap::with_capacity(GLOSSARY.len() + GLOSSARY_ALIASES.len() + 16);
        let mut by_label_lower = HashMap::with_capacity(GLOSSARY.len() + 16);
        for (i, e) in GLOSSARY.iter().enumerate() {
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
            norm_buf[i] = if low == b' ' || low == b'-' { b'_' } else { low };
        }
        // SAFETY: `trimmed` is valid UTF-8 and we only transformed ASCII bytes (< 0x80) to ASCII.
        let norm_s = unsafe { std::str::from_utf8_unchecked(&norm_buf[..trimmed.len()]) };
        if norm_s == "other" {
            return None;
        }
        if let Some(&i) = idx.by_key.get(norm_s) {
            return Some(i);
        }
        // SAFETY: `trimmed` is valid UTF-8 and `to_ascii_lowercase` only modifies ASCII A-Z.
        let lbl_s = unsafe { std::str::from_utf8_unchecked(&lbl_buf[..trimmed.len()]) };
        return idx.by_label_lower.get(lbl_s).copied();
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
    lookup_glossary_index(raw).map(|i| GLOSSARY[i].key)
}

pub(crate) fn glossary_short_label(key: &str) -> &'static str {
    lookup_glossary_index(key).map_or("Concept", |i| GLOSSARY[i].label)
}

/// Builds a full EU5 `RichTooltip` for any glossary keyword (used for nested drill-down).
pub(crate) fn glossary_tooltip(key: &str) -> Option<RichTooltip> {
    let e = &GLOSSARY[lookup_glossary_index(key)?];
    let mut tip = RichTooltip::new(e.label, e.category, e.summary)
        .badge("PoE 2 Concept")
        .section("In Practice", e.in_practice);
    if let Some(n) = e.note {
        tip = tip.note(n);
    }
    if let Some(w) = e.wiki {
        tip = tip.wiki(w);
    }
    Some(tip)
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. PRACTICAL MODIFIER EXPLAINER (60+ POE 2 AFFIX PATTERNS + WIKI LINKS)
// ═══════════════════════════════════════════════════════════════════════════

fn slot_has_local_defenses(slot_or_class: &str) -> bool {
    let l = slot_or_class.to_ascii_lowercase();
    l.contains("helmet")
        || l.contains("body")
        || l.contains("armour")
        || l.contains("glove")
        || l.contains("boot")
        || l.contains("shield")
        || l.contains("buckler")
        || l.contains("focus")
        || l.contains("weapon 2")
}

fn slot_is_weapon(slot_or_class: &str) -> bool {
    let l = slot_or_class.to_ascii_lowercase();
    l.contains("weapon 1")
        || l.contains("bow")
        || l.contains("crossbow")
        || l.contains("mace")
        || l.contains("axe")
        || l.contains("sword")
        || l.contains("spear")
        || l.contains("quarterstaff")
        || l.contains("staff")
        || l.contains("wand")
        || l.contains("sceptre")
        || l.contains("dagger")
        || l.contains("claw")
        || l.contains("flail")
}

/// Generates a plain-English EU5 tooltip explaining what an item modifier (`RankedAffix`
/// or Trade search filter line) actually does in Path of Exile 2 combat and crafting.
pub(crate) fn explain_modifier_line(
    raw_text: &str,
    affix_type: Option<&str>,
    mod_tier: Option<u8>,
    roll_pct: Option<u8>,
    tag: Option<&str>,
    slot_hint: Option<&str>,
) -> RichTooltip {
    let clean = raw_text.trim();
    let lower = clean.to_ascii_lowercase();
    let slot = slot_hint.unwrap_or("");
    let is_armour_slot = slot_has_local_defenses(slot);
    let is_weapon_slot = slot_is_weapon(slot);

    let mut badge_parts: Vec<String> = Vec::new();
    if let Some(kind) = affix_type {
        let k = match kind {
            "PRE" => "Prefix",
            "SUF" => "Suffix",
            "IMP" => "Implicit",
            "ENC" => "Enchant",
            "RUNE" => "Rune",
            "CORR" => "Corrupted",
            other if !other.is_empty() => other,
            _ => "",
        };
        if !k.is_empty() {
            badge_parts.push(k.to_string());
        }
    }
    if let Some(t) = mod_tier {
        badge_parts.push(format!("T{t}"));
    }
    if let Some(r) = roll_pct {
        badge_parts.push(format!("{r}% roll"));
    }
    let badge = (!badge_parts.is_empty()).then(|| badge_parts.join(" · "));

    let (title, summary, practice, note, wiki, kws): (
        &str,
        String,
        String,
        Option<String>,
        Option<&'static str>,
        Vec<&'static str>,
    ) = if lower.contains("armour also applies to elemental")
        || (lower.contains("armour") && lower.contains("elemental damage"))
    {
        (
            "Armour Applies to Elemental Damage",
            "Lets part of your [[armour]] reduce Fire, Cold, and Lightning hits AFTER your [[resistances]] apply.".into(),
            "Because 75% resistance cuts the hit down first, your Armour mitigates the remaining damage much more strongly than against raw physical slams — a big boost to [[ele_max_hit]].".into(),
            Some("One of the strongest endgame defensive rolls for Armour builds.".into()),
            Some("https://www.poe2wiki.net/wiki/Armour"),
            vec!["armour_vs_ele", "armour", "resistances", "ele_max_hit"],
        )
    } else if lower.contains("to level of all") || (lower.contains("to level of") && lower.contains("skill")) {
        (
            "+Level of Skills",
            "Raises matching Gem Levels — usually **+10–15% more DPS per level** because base gem damage scales steeply.".into(),
            "One of the strongest damage rolls on Weapons, Amulets, Helmets, Focuses, and Gloves. Also increases [[mana_cost]], so check your mana recovery.".into(),
            Some("High +Skill Level items (+3/+4/+5) are among the most valuable rolls on Trade.".into()),
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["skill_level", "increased_vs_more", "mana_cost", "mana_loop"],
        )
    } else if lower.contains("minion") || lower.contains("allies in your presence") {
        (
            "Minion / Ally Modifier",
            "Directly scales your minions (remember: normal player Attack/Spell damage mods do NOT apply to minions).".into(),
            "Together with [[spirit]] and +Level of Minion Skills, these are the main DPS drivers for summoners ([[minion_damage]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Minion"),
            vec!["minion_damage", "spirit", "skill_level"],
        )
    } else if lower.contains("energy shield recharge") {
        (
            "Energy Shield Recharge",
            "Shortens the delay before your [[energy_shield]] begins refilling (or speeds up how fast it fills).".into(),
            "Cutting the wait time makes dodging between packs or boss swings feel noticeably safer.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
            vec!["es_recharge", "energy_shield"],
        )
    } else if lower.contains("armour break")
        || lower.contains("break armour")
        || (lower.contains("break") && lower.contains("armour"))
    {
        (
            "Armour Break",
            "Strips enemy Armour faster ([[armour_break]]). Fully Broken targets take +20% Physical damage and enable payoff combos.".into(),
            "Core melee and crossbow bossing synergy.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Armour_Break"),
            vec!["armour_break", "skill_combo"],
        )
    } else if lower.contains("regeneration") || lower.contains("regenerate") {
        let is_mana = lower.contains("mana");
        (
            if is_mana { "Mana Regeneration" } else { "Life Regeneration" },
            if is_mana {
                "Restores [[mana]] steadily every second to sustain skills in longer boss fights ([[mana_loop]]).".into()
            } else {
                "Passively restores [[life]] every second ([[life_regen]]), countering DoTs and chip damage even while dodging.".into()
            },
            if is_mana {
                "'% increased Mana Regeneration Rate' scales off your base regen, which grows with your Maximum Mana.".into()
            } else {
                "Keeps working between packs and during boss phases when [[leech]] is inactive.".into()
            },
            None,
            Some(if is_mana {
                "https://www.poe2wiki.net/wiki/Mana"
            } else {
                "https://www.poe2wiki.net/wiki/Life"
            }),
            if is_mana {
                vec!["mana_loop", "mana", "mana_cost"]
            } else {
                vec!["life_regen", "life"]
            },
        )
    } else if lower.contains("penetrates") || lower.contains("penetration") {
        (
            "Resistance Penetration",
            "Ignores enemy Elemental Resistance down to 0% ([[penetration]]).".into(),
            "Big gain against high-resist bosses; stops at 0% in PoE 2 (use [[exposure]] or Curses to go negative).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["penetration", "exposure", "bossing_axis"],
        )
    } else if lower.contains("exposure") {
        (
            "Elemental Exposure",
            "Applies or boosts [[exposure]], lowering enemy elemental resistances (and CAN push them below 0%).".into(),
            "Scales both hit DPS and elemental [[dot|Ailment DoTs]] on bosses.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Exposure"),
            vec!["exposure", "penetration"],
        )
    } else if (lower.contains("life") || lower.contains("mana") || lower.contains("energy shield"))
        && (lower.contains("on hit")
            || lower.contains("on kill")
            || lower.contains("per enemy hit")
            || lower.contains("per enemy killed"))
    {
        (
            "Life / Mana on Hit or Kill",
            "Instantly restores flat Life or Mana when you hit or kill monsters ([[life_on_hit]]).".into(),
            "'On Kill' makes clearing maps smooth; 'On Hit' also heals you during single-target boss fights.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Life"),
            vec!["life_on_hit", "mapping_axis", "bossing_axis"],
        )
    } else if lower.contains("maximum life") {
        (
            "Maximum Life",
            "Adds to your [[life|Maximum Life]] pool, protecting against every damage type (Physical, Elemental, Chaos, and DoTs).".into(),
            "Also raises your base [[stun_threshold]] automatically in PoE 2, making you harder to interrupt or stun-lock.".into(),
            Some("Rarely wasted on any non-[[chaos_inoculation|CI]] character.".into()),
            Some("https://www.poe2wiki.net/wiki/Life"),
            vec!["life", "max_hit", "stun_threshold"],
        )
    } else if lower.contains("maximum energy shield") || lower.contains("increased energy shield") {
        let local_txt = if is_armour_slot {
            "On armour and focuses this is a [[local_vs_global|LOCAL]] mod — it boosts THIS item's base ES directly before your passive tree multiplies it."
        } else {
            "Adds to your character's [[energy_shield]] pool (then scaled by your passive tree % ES)."
        };
        (
            "Energy Shield",
            "Increases your rechargeable [[energy_shield]] barrier, directly raising your [[max_hit]] against one-shots.".into(),
            format!("{local_txt} In PoE 2, Chaos damage deals **double damage** to Energy Shield unless you take [[chaos_inoculation]]."),
            Some("Pair with [[es_recharge]] or Grim Feast / Ghost Dance so it refills quickly in combat.".into()),
            Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
            vec!["energy_shield", "local_vs_global", "max_hit", "es_recharge"],
        )
    } else if lower.contains("to armour") || lower.contains("increased armour") {
        let local_txt = if is_armour_slot {
            "On this slot, flat and % Armour are [[local_vs_global|LOCAL]] — they boost THIS item's base Armour first before your passive tree scales it."
        } else {
            "Global Armour added to your character total — helps cut incoming Physical hit damage."
        };
        (
            "Armour Rating",
            "Raises your [[armour]], reducing incoming Physical hit damage from mobs and projectiles.".into(),
            format!("{local_txt} Strong against swarms and medium hits; pair with [[life]] or [[block]] for giant boss slams."),
            Some("Adding [[quality|Quality (Q20)]] multiplies local Armour even further.".into()),
            Some("https://www.poe2wiki.net/wiki/Armour"),
            vec!["armour", "local_vs_global", "pdr", "quality"],
        )
    } else if lower.contains("to evasion") || lower.contains("increased evasion") {
        let local_txt = if is_armour_slot {
            "On this slot, Evasion is [[local_vs_global|LOCAL]] — it boosts THIS item's base Evasion before your passive tree multiplies it."
        } else {
            "Global Evasion added to your character — raises your chance to dodge strikes and projectiles."
        };
        (
            "Evasion Rating",
            "Raises your [[evasion]] chance so enemy hits deal zero damage and inflict no ailments.".into(),
            format!("{local_txt} Because Evasion does not raise [[max_hit]], keep enough [[life]] or [[energy_shield]] to survive the hit that gets through."),
            None,
            Some("https://www.poe2wiki.net/wiki/Evasion"),
            vec!["evasion", "local_vs_global", "ehp", "max_hit"],
        )
    } else if lower.contains("block chance") || lower.contains("chance to block") {
        (
            "Block Chance",
            "Raises your [[block|Block Chance]] so your shield completely negates incoming attacks and spells.".into(),
            "Default Block Chance is capped at 50% in PoE 2 (going from 25% → 50% cuts unblocked hits by a third, and '+% to Maximum Block Chance' raises the cap further). Keep [[stun_threshold]] up so big blocked hits don't [[heavy_stun]] you.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Block"),
            vec!["block", "heavy_stun", "stun_threshold", "ehp"],
        )
    } else if lower.contains("deflect") {
        (
            "Deflection",
            "Improves your [[deflect|Deflection]] chance to take reduced damage from incoming hits.".into(),
            "Compares your Deflection Rating against enemy Accuracy Rating, smoothing out incoming spike damage.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Deflection"),
            vec!["deflect", "evasion", "ehp"],
        )
    } else if lower.contains("maximum") && lower.contains("resistance") {
        (
            "Maximum Resistance",
            "Raises your [[resistance_cap]] above 75% — one of the strongest endgame defensive rolls available.".into(),
            "Going from 75% to 78% max resist cuts elemental damage taken from 25% down to 22% (a true **12% less** damage taken from every hit and DoT of that element).".into(),
            Some("Only helps once your uncapped resistance actually reaches the higher cap.".into()),
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistance_cap", "resistances", "ele_max_hit"],
        )
    } else if lower.contains("chaos resistance") {
        (
            "Chaos Resistance",
            "Reduces Chaos hit and Poison damage, patching the most common endgame [[weakest_vector]].".into(),
            "Harder to roll than elemental resists — going from 0% to 50% Chaos Resist doubles your [[chaos_max_hit]].".into(),
            Some("Only irrelevant if you run [[chaos_inoculation]].".into()),
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["chaos_resistance", "chaos_max_hit", "chaos_inoculation"],
        )
    } else if lower.contains("all elemental resistances") {
        (
            "All Elemental Resistances",
            "Adds Fire, Cold, and Lightning resistance at once — effectively 3× its number in total resist.".into(),
            "A +15% All Res roll saves +45% total resistance in a single [[suffix]] slot, making [[resistance_cap]] and [[overcap]] much easier to hit.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistances", "resistance_cap", "overcap", "suffix"],
        )
    } else if lower.contains("fire resistance")
        || lower.contains("cold resistance")
        || lower.contains("lightning resistance")
    {
        let elem = if lower.contains("fire") {
            "Fire"
        } else if lower.contains("cold") {
            "Cold"
        } else {
            "Lightning"
        };
        (
            "Elemental Resistance",
            format!("Reduces incoming {elem} hits and DoTs toward your 75% [[resistance_cap]]."),
            "Every point closer to 75% matters more (65% → 75% cuts damage taken by **29%**). Extra points past 75% act as [[overcap]] against curses and [[exposure]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistances", "resistance_cap", "overcap", "ele_max_hit"],
        )
    } else if lower.contains("gain") && lower.contains("as extra") {
        (
            "Gain Damage as Extra",
            "Adds bonus damage equal to a % of your base hit — behaves like a pure multiplicative [[extra_damage|MORE damage boost]].".into(),
            "Creates a new chunk of Elemental/Chaos damage on top of your hit, and also lets physical skills trigger [[shock]], [[freeze]], or [[ignite]].".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Damage_conversion"),
            vec!["extra_damage", "increased_vs_more", "shock", "freeze"],
        )
    } else if lower.contains("increased physical damage") {
        let practice = if is_weapon_slot {
            "[[local_vs_global|LOCAL]] weapon mod — multiplies THIS weapon's base Physical DPS before your passive tree, supports, and [[extra_damage]] scale it. The #1 roll on physical weapons."
        } else {
            "Global % increased Physical Damage — adds together with other '% increased' damage on your tree (see [[increased_vs_more]])."
        };
        (
            "Physical Damage (%)",
            "Increases Physical damage dealt by your hits and Physical ailments like [[bleed]].".into(),
            practice.into(),
            if is_weapon_slot {
                Some("Stack with flat 'Adds Phys Damage' and [[quality|Q20 + Iron Runes]] for high weapon pDPS.".into())
            } else {
                None
            },
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["local_vs_global", "increased_vs_more", "quality", "bleed"],
        )
    } else if lower.starts_with("adds ") && lower.contains("damage") {
        let practice = if is_weapon_slot {
            "[[local_vs_global|LOCAL]] base damage added straight onto this weapon BEFORE local % Phys and your passive tree multiply it."
        } else {
            "Global flat damage added to every matching Attack (or Spell) hit before your % increased and MORE multipliers apply — scales best with fast [[attack_cast_speed]]."
        };
        (
            "Added Flat Damage",
            "Adds flat base damage to your hits before multipliers are applied.".into(),
            practice.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["local_vs_global", "increased_vs_more", "attack_cast_speed"],
        )
    } else if lower.contains("spell damage") {
        (
            "Spell Damage",
            "Increases hit damage of Spell skills (stacks additively with other '% increased' damage on your tree).".into(),
            "Does not apply to Attacks, and does not affect [[minion_damage|Minions]] unless a passive specifically says so.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["increased_vs_more", "dps", "minion_damage"],
        )
    } else if lower.contains("elemental damage with attacks") {
        (
            "Elemental Damage with Attacks",
            "Increases Fire, Cold, and Lightning damage dealt by Attack skills.".into(),
            "Does not scale pure Physical damage or Spells — best when your weapon has high elemental damage or your skill converts Physical to Elemental.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["increased_vs_more", "extra_damage", "dps"],
        )
    } else if lower.contains("attack speed") || lower.contains("cast speed") || lower.contains("skill speed") {
        let is_atk = lower.contains("attack speed");
        let local_note = if is_atk && is_weapon_slot {
            "On a weapon, Attack Speed is [[local_vs_global|LOCAL]] — it multiplies this weapon's base Attacks/sec BEFORE global Attack Speed, acting like a true MORE DPS multiplier."
        } else {
            "Raises [[attack_cast_speed]], speeding up animations so you spend less time locked in place."
        };
        (
            "Attack / Cast / Skill Speed",
            "Lets you use skills faster — raising DPS, responsiveness, and [[life_on_hit]]/[[leech]] frequency.".into(),
            format!("{local_note} Faster casting also spends [[mana_cost|Mana]] faster, so keep an eye on your [[mana_loop]]."),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["attack_cast_speed", "local_vs_global", "mana_loop"],
        )
    } else if lower.contains("critical hit chance") || lower.contains("critical strike chance") {
        let local_note = if is_weapon_slot && !lower.contains("spell") {
            "On a weapon, Critical Hit Chance is [[local_vs_global|LOCAL]] — it raises the weapon's BASE crit before your entire passive tree multiplies it."
        } else {
            "Multiplies your skill or weapon's base [[crit_chance]] — best on builds already investing in [[crit_damage]]."
        };
        (
            "Critical Hit Chance",
            "Makes your hits land Critical Strikes more often for multiplied damage.".into(),
            local_note.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Critical_hit"),
            vec!["crit_chance", "crit_damage", "local_vs_global"],
        )
    } else if lower.contains("critical damage bonus") || lower.contains("critical strike multiplier") {
        (
            "Critical Damage Bonus",
            "Makes every Critical Hit deal more damage (adds onto your base +100% [[crit_damage]] bonus).".into(),
            "One of the best late-game damage scalers once [[crit_chance]] hits ~35%+; little value on non-crit builds.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Critical_hit"),
            vec!["crit_damage", "crit_chance", "increased_vs_more"],
        )
    } else if lower.contains("movement speed") {
        (
            "Movement Speed",
            "Speeds up your walking, running, AND dodge roll speed.".into(),
            "Boots are the main source (+25% to +35% is the endgame target). Almost everyone filters boots by [[move_speed]] first.".into(),
            Some("Rare boots without Movement Speed rarely sell well.".into()),
            Some("https://www.poe2wiki.net/wiki/Movement_speed"),
            vec!["move_speed", "mapping_axis"],
        )
    } else if lower.contains("spirit") {
        (
            "Spirit",
            "Expands your [[spirit]] pool so you can run more persistent Auras, Heralds, Meta gems, or Minions.".into(),
            "Only rolls on a few slots (Body Armour, Amulet, Sceptre, select Uniques), so high Spirit rolls are always valuable.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Spirit"),
            vec!["spirit", "minion_damage"],
        )
    } else if lower.contains("stun threshold") {
        (
            "Stun Threshold",
            "Raises your [[stun_threshold]] so enemy hits and blocked blows are less likely to interrupt or stun-lock you.".into(),
            "Your base Stun Threshold equals your Max Life, so flat Stun Threshold is especially valuable for [[energy_shield]] and [[block|Shield]] builds.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Stun"),
            vec!["stun_threshold", "heavy_stun", "block"],
        )
    } else if lower.contains("ailment threshold") {
        (
            "Ailment Threshold",
            "Makes it harder for enemies to [[freeze]], [[shock]], or [[ignite]] you.".into(),
            "Helps prevent freeze-locks and +20% Shock damage amplification in tough maps.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Ailment"),
            vec!["ailment_threshold", "freeze", "shock"],
        )
    } else if lower.contains("accuracy") {
        (
            "Accuracy Rating",
            "Raises Attack [[hit_chance]] and helps confirm Critical Hits (which roll Accuracy twice).".into(),
            "Ranged attacks lose Accuracy over distance in PoE 2 — flat Accuracy fixes sub-95% Hit Chance quickly.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Accuracy"),
            vec!["accuracy", "hit_chance", "crit_chance"],
        )
    } else if lower.contains("leech") {
        (
            "Life / Mana Leech",
            "Restores Life or Mana over time as a % of damage dealt by matching hits ([[leech]]).".into(),
            "Check the exact damage type: 'Physical Attack Damage Leeched' only works on the Physical part of Attack hits — it gives zero leech to Spells or 100%-elemental skills.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Leech"),
            vec!["leech", "mana_loop"],
        )
    } else if lower.contains("recouped") || lower.contains("recoup") {
        (
            "Damage Recouped",
            "Restores a % of hit damage you take back as Life or Mana over 8 seconds ([[recoup]]).".into(),
            "Stacks per hit and keeps ticking even at full life — great against rapid packs and sustained hits (does not trigger on DoTs).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Recoup"),
            vec!["recoup", "life"],
        )
    } else if lower.contains("rarity of items found") {
        (
            "Item Rarity (IIR)",
            "Upgrades gear drop rarity AND improves higher-tier currency drops in PoE 2 ([[item_rarity]]).".into(),
            "Nice bonus once your [[resistances]] are capped and clear speed feels good — popular on endgame farming rings, amulets, and helmets.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Rarity"),
            vec!["item_rarity", "mapping_axis"],
        )
    } else if lower.contains("charm slot") {
        (
            "Charm Slots",
            "Lets you equip more reactive Charms at once (Freeze, Stun, Bleed, or Rarity charms).".into(),
            "Belts with 2 or 3 [[charm_slots]] are rare and much more valuable than 1-slot belts.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Charm"),
            vec!["charm_slots"],
        )
    } else if lower.contains("all attributes")
        || lower.contains("to strength")
        || lower.contains("to dexterity")
        || lower.contains("to intelligence")
    {
        (
            "Attribute Bonus",
            "Helps meet gear/gem requirements AND gives free base stats: STR = +2 [[life]], DEX = +6 [[accuracy]], INT = +2 [[mana]].".into(),
            "Frees up attribute travel nodes on your passive tree and scales attribute-stacking builds ([[attributes]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attribute"),
            vec!["attributes", "strength", "dexterity", "intelligence"],
        )
    } else if lower.contains("maximum mana") {
        (
            "Maximum Mana",
            "Expands your [[mana]] pool and automatically raises your base Mana Regeneration rate.".into(),
            "Useful for casters, high-[[skill_level]] skills, and Archmage / Mind over Matter setups.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Mana"),
            vec!["mana", "mana_loop", "intelligence"],
        )
    } else if lower.contains("mana cost") || lower.contains("cost efficiency") {
        (
            "Mana Cost Reduction",
            "Lowers the [[mana_cost]] spent per cast or attack, taking pressure off your [[mana_loop]].".into(),
            "Especially helpful on fast skills or high +Skill Level setups that burn through mana.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Mana"),
            vec!["mana_cost", "mana_loop"],
        )
    } else if lower.contains("area of effect") {
        (
            "Area of Effect",
            "Enlarges your skill's hit zone ([[aoe]]), clearing more monsters per cast and helping explosions overlap.".into(),
            "Great for [[mapping_axis|Mapping]] speed and slam/nova/fissure skills.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Area_of_effect"),
            vec!["aoe", "mapping_axis"],
        )
    } else if lower.contains("presence") {
        (
            "Presence Area",
            "Expands your [[presence|Presence Radius]] (default 4m), extending aura/minion buffs and enemy-in-Presence debuffs.".into(),
            "Handy for Minion/Sceptre builds and close-range debuff setups.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Distance"),
            vec!["presence", "minion_damage"],
        )
    } else if lower.contains("stun buildup") || lower.contains("stun duration") {
        (
            "Heavy Stun Buildup",
            "Fills enemy [[heavy_stun]] stagger bars faster so bosses drop to the ground for free damage windows.".into(),
            "Pairs well with big [[average_hit]] slams and Boneshatter / Hammer of the Gods payoffs.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Stun"),
            vec!["heavy_stun", "average_hit"],
        )
    } else if lower.contains("thorns") {
        (
            "Thorns Retaliation",
            "Deals damage back to enemies that hit you with a melee attack ([[thorns]]).".into(),
            "Not scaled by attack or spell damage — only valuable on dedicated Thorns builds.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Thorns"),
            vec!["thorns", "block"],
        )
    } else if lower.contains("light radius") {
        (
            "Light Radius",
            "Widens light spread in dark areas ([[light_radius]]); mostly visual comfort unless your build specifically scales off it.".into(),
            "Usually a low-impact affix slot on rare gear.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Light_Radius"),
            vec!["light_radius"],
        )
    } else if lower.contains("reduced attribute requirements") {
        (
            "Reduced Attribute Requirements",
            "Lowers the STR/DEX/INT needed to equip THIS item.".into(),
            "Handy when you're slightly short on an attribute for a high-level base, though it occupies a [[suffix]] slot.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attribute"),
            vec!["attributes", "suffix"],
        )
    } else if lower.contains("unwavering stance") {
        (
            "Unwavering Stance (Keystone)",
            "Makes you completely immune to Stun, at the cost of never being able to Evade attacks.".into(),
            "Great for Armour and Block builds that aren't relying on [[evasion]] anyway ([[keystone]]).".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Stun"),
            vec!["keystone", "stun_threshold", "evasion"],
        )
    } else if lower.contains("grants skill:") {
        (
            "Item-Granted Skill",
            "Gives you a built-in skill while equipped without needing a separate skill gem.".into(),
            "Open your Skills panel in-game — its level scales with [[item_level]] and you can link Support Gems to it.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Item"),
            vec!["item_level", "skill_combo"],
        )
    } else if lower.contains("ignite") || lower.contains("burning") {
        (
            "Ignite / Burning Modifier",
            "Helps apply [[ignite]] more reliably or boosts its Fire Damage over Time.".into(),
            "Best on high-[[average_hit]] Fire skills; little value if your skill doesn't deal Fire damage.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Ignite"),
            vec!["ignite", "dot", "average_hit"],
        )
    } else if lower.contains("bleed") {
        (
            "Bleed Modifier",
            "Boosts [[bleed]] chance or Physical DoT damage (ignores enemy Armour).".into(),
            "Scales from single-hit Physical [[average_hit]] and deals bonus damage when targets move or Bleed is Aggravated.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Bleeding"),
            vec!["bleed", "dot", "average_hit"],
        )
    } else if lower.contains("poison") {
        (
            "Poison Modifier",
            "Boosts [[poison]] chance or Chaos DoT damage — unlike Ignite and Bleed, Poison stacks.".into(),
            "Inflicted by Physical and Chaos hits; scales well with fast hits plus extra stack limits.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Poison"),
            vec!["poison", "dot"],
        )
    } else if lower.contains("shock") {
        (
            "Shock Modifier",
            "Applies [[shock]] more easily or increases its damage amplification (base +20% increased damage taken by enemies).".into(),
            "Strong universal boss DPS multiplier.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Shock"),
            vec!["shock", "bossing_axis"],
        )
    } else if lower.contains("freeze") || lower.contains("chill") {
        (
            "Freeze / Chill Modifier",
            "Fills Cold [[freeze|Freeze & Chill]] buildup faster, slowing and locking down dangerous monsters and bosses.".into(),
            "Works as both defense and safe burst setup.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Freeze"),
            vec!["freeze", "ailment_threshold"],
        )
    } else if lower.contains("electrocute") {
        (
            "Electrocute Modifier",
            "Builds [[electrocute]] faster on Lightning hits to immobilize enemies in place.".into(),
            "Gives Lightning builds safe stun windows on rares and bosses.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Electrocute"),
            vec!["electrocute", "shock"],
        )
    } else if lower.contains("projectile") || lower.contains("pierce") || lower.contains("chain") || lower.contains("fork") {
        (
            "Projectile Behavior",
            "Improves how projectiles hit multiple targets — big boost to [[mapping_axis|Mapping]] clear speed.".into(),
            "Extra projectiles, Chain, Fork, and Pierce multiply pack coverage; check if your skill can also shotgun/overlap on bosses.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["mapping_axis", "dps"],
        )
    } else if lower.contains("cooldown") {
        (
            "Cooldown Recovery",
            "Shortens the wait on cooldown skills (big nukes, warcries, guard and travel skills).".into(),
            "Raises uptime on burst payoffs and defensive cooldowns in boss fights.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["skill_combo", "bossing_axis"],
        )
    } else if lower == "armour" {
        (
            "Armour Rating (Base Filter)",
            "Matches comparable armour pieces with at least this total [[armour]] rating.".into(),
            "Total Armour on the item already includes its local flat/+% Armour rolls, Quality, and Iron Runes.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Armour"),
            vec!["armour", "quality", "local_vs_global"],
        )
    } else if lower == "evasion" || lower == "evasion rating" {
        (
            "Evasion Rating (Base Filter)",
            "Matches comparable armour pieces with at least this total [[evasion]] rating.".into(),
            "Total Evasion on the item already includes its local Evasion rolls and Quality.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Evasion"),
            vec!["evasion", "quality", "local_vs_global"],
        )
    } else if lower == "energy shield" {
        (
            "Energy Shield (Base Filter)",
            "Matches comparable armour or focus items with at least this total [[energy_shield]].".into(),
            "Total Energy Shield on the item already includes local flat/+% ES rolls and Quality.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Energy_Shield"),
            vec!["energy_shield", "quality", "local_vs_global"],
        )
    } else if lower == "physical dps" || lower == "elemental dps" || lower == "dps" {
        (
            "Weapon DPS (Base Filter)",
            "Matches comparable weapons with at least this total hit damage per second ([[dps]]).".into(),
            "Weapon DPS combines local flat damage, % damage, and attack speed — the main price driver on attack weapons.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Weapon"),
            vec!["dps", "attack_cast_speed", "quality"],
        )
    } else if lower == "attacks per second" {
        (
            "Attacks per Second (Base Filter)",
            "Matches comparable weapons with at least this base attack speed ([[attack_cast_speed]]).".into(),
            "Faster base attack speed multiplies both weapon DPS and skill feel.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attack"),
            vec!["attack_cast_speed", "dps"],
        )
    } else if lower == "item level" {
        (
            "Item Level (Base Filter)",
            "Matches items with at least this [[item_level]], which gates the highest modifier tiers an item can roll.".into(),
            "Higher Item Level bases (iLv 79–82+) command a major premium for endgame crafting.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Item_level"),
            vec!["item_level", "mod_tier"],
        )
    } else if lower == "spirit" {
        (
            "Spirit (Base Filter)",
            "Matches items providing at least this much [[spirit]] for persistent buffs, auras, and minions.".into(),
            "Spirit is scarce on gear (body armour, amulets, sceptres) and strongly drives trade price.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Spirit"),
            vec!["spirit", "minion_damage"],
        )
    } else if lower.contains("total elemental resistance") {
        (
            "Total Elemental Resistance (Pseudo Filter)",
            "Combines all Fire, Cold, and Lightning resistances on the item into one Trade2 search sum ([[resistances]]).".into(),
            "Lets you find equivalent resistance pieces without forcing the exact same element combination.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Resistance"),
            vec!["resistances", "resistance_cap", "overcap"],
        )
    } else if lower.contains("total attributes") {
        (
            "Total Attributes (Pseudo Filter)",
            "Combines Strength, Dexterity, and Intelligence rolls on the item into one Trade2 search sum ([[attributes]]).".into(),
            "Helps price stat-heavy rings and amulets without locking the search to one specific attribute.".into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Attribute"),
            vec!["attributes", "strength", "dexterity", "intelligence"],
        )
    } else {
        let local_hint = if is_weapon_slot || is_armour_slot {
            "Check whether this changes the item's top base stats ([[local_vs_global|Local]]) or scales your whole character (Global) — PoB 2 has already simulated its exact impact in the KPI numbers above."
        } else {
            "Applies globally while equipped — PoB 2 has already simulated its exact DPS and survival impact in the KPI strip above."
        };
        (
            "Item Modifier",
            format!("Item effect: \"{clean}\"."),
            local_hint.into(),
            None,
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            vec!["local_vs_global", "increased_vs_more"],
        )
    };

    let mut tip = RichTooltip::new(title, "modifier", summary)
        .section("Exact Mod Line", clean)
        .section("In Practice", practice)
        .keywords(&kws);

    if let Some(w) = wiki {
        tip = tip.wiki(w);
    }
    if let Some(b) = badge {
        tip = tip.badge(b);
    }
    if let Some(t) = tag.map(str::trim).filter(|s| !s.is_empty()) {
        let tag_meaning = match t {
            "Pinned" => "Matches one of your profile's [[pinned_stat|Pinned Stats]].",
            "Guide" => "Matches a target affix from your [[build_guide|Linked Build Guide]].",
            "Unique" => "Signature [[unique_item|Unique]] effect that Rare items cannot roll.",
            "Core" => "Core high-impact stat for this equipment slot.",
            "Fixes Res" => "Helps patch an uncapped elemental resistance toward 75% [[resistance_cap]].",
            _ => "Flagged as a notable affix for this item.",
        };
        tip = tip.section("Why It's Highlighted", format!("{t} — {tag_meaning}"));
    }
    if mod_tier.is_some() || roll_pct.is_some() {
        let mut qparts = Vec::new();
        if let Some(t) = mod_tier {
            qparts.push(format!("[[mod_tier|Tier T{t}]] (T1 is best)"));
        }
        if let Some(r) = roll_pct {
            qparts.push(format!("[[roll_pct|{r}% roll]] inside this tier's range"));
        }
        tip = tip.section("Roll Quality", qparts.join(" · "));
    }
    if let Some(n) = note {
        tip = tip.note(n);
    }
    tip
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. DYNAMIC CONTEXT-AWARE TOOLTIP BUILDERS (FULL HUD COVERAGE)
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_affix(af: &RankedAffix, slot_hint: Option<&str>) -> RichTooltip {
    explain_modifier_line(
        &af.text,
        Some(af.affix_type.as_str()),
        af.mod_tier,
        af.roll_pct,
        if af.tag.is_empty() {
            None
        } else {
            Some(af.tag.as_str())
        },
        slot_hint,
    )
}

/// Practical guide to what stats usually matter most on a given PoE 2 slot/category badge.
pub(crate) fn explain_slot_badge(slot_label: &str) -> RichTooltip {
    let up = slot_label.trim();
    let low = up.to_ascii_lowercase();
    let (summary, look_for, kws): (&str, &str, &[&'static str]) = if low.contains("waystone") {
        (
            "Endgame Atlas map item slotted into the Map Device ([[waystone]]).",
            "Watch for BRICK mods against your build, then prioritize Pack Size, Item Rarity, and Waystone Drop %.",
            &["waystone", "item_rarity"],
        )
    } else if low.contains("helmet") {
        (
            "Helmet slot — primary defense base plus key utility/minion rolls.",
            "Look for high local [[armour]]/[[evasion]]/[[energy_shield]], [[life]], [[resistances]], [[item_rarity]], or +Level of Minion Skills.",
            &["life", "resistances", "local_vs_global"],
        )
    } else if low.contains("body") {
        (
            "Body Armour slot — your largest single source of base defense and [[spirit]].",
            "Look for big local [[armour]]/[[evasion]]/[[energy_shield]], high [[life]], [[spirit]], [[armour_vs_ele]], and [[resistances]].",
            &["spirit", "armour", "energy_shield", "life"],
        )
    } else if low.contains("boot") {
        (
            "Boots slot — the main home of [[move_speed]] in PoE 2.",
            "Prioritize +25–35% [[move_speed]] first, then [[life]]/[[energy_shield]], [[resistances]], and local defenses.",
            &["move_speed", "life", "resistances"],
        )
    } else if low.contains("glove") {
        (
            "Gloves slot — hybrid offense and defense slot.",
            "Look for flat Added Damage to Attacks, [[attack_cast_speed|Attack Speed]], [[accuracy]], +Melee Skill Levels, [[life]], and [[resistances]].",
            &["attack_cast_speed", "accuracy", "skill_level", "life"],
        )
    } else if low.contains("belt") {
        (
            "Belt slot — pure survival, flasks, and [[charm_slots]].",
            "Look for 2–3 [[charm_slots]], high [[life]], [[resistances]]/[[chaos_resistance]], [[strength]], and flask/stun mods.",
            &["charm_slots", "life", "chaos_resistance"],
        )
    } else if low.contains("ring") {
        (
            "Ring slot (you wear two) — flexible filler for damage, resists, and attributes.",
            "Look for flat Added Damage, [[life]]/[[mana]], big [[resistances]], [[attributes]], [[item_rarity]], or [[leech]].",
            &["resistances", "life", "attributes", "item_rarity"],
        )
    } else if low.contains("amulet") {
        (
            "Amulet slot — one of the highest-impact slots for scaling a build.",
            "Look for [[skill_level|+Level of Skills]], [[spirit]], [[life]]/[[energy_shield]], [[crit_chance]]/[[crit_damage]], [[attributes]], plus an Instilled [[notable]].",
            &["skill_level", "spirit", "notable"],
        )
    } else if low.contains("weapon 2") || low.contains("shield") || low.contains("focus") || low.contains("quiver") {
        (
            "Off-hand slot (Shield, Buckler, Focus, Quiver, or dual-wield weapon).",
            "Shields want [[block]], local [[armour]]/[[energy_shield]], [[life]], and [[resistances]]. Focuses want +Spell Levels, Spell/Cast Speed, and ES. Quivers want flat Damage, Bow Damage, Speed, Crit, and +Projectile Levels.",
            &["block", "skill_level", "local_vs_global"],
        )
    } else if low.contains("weapon") {
        (
            "Main weapon slot — usually the #1 driver of your build's [[combo_dps]].",
            "Attack weapons want high local % Phys + flat Damage + local Attack Speed + Crit (and [[quality|Q20 + Iron Runes]]). Caster weapons want [[skill_level|+Skill Levels]], [[extra_damage]], Spell Damage, and Cast Speed.",
            &["local_vs_global", "skill_level", "extra_damage", "quality"],
        )
    } else {
        (
            "Item slot or market category detected from your clipboard copy.",
            "Hover any KPI, stat row, or affix below to see what it does in PoE 2.",
            &["verdict_tiers", "fair_value"],
        )
    };
    RichTooltip::new(format!("Slot: {up}"), "build", summary)
        .section("What Usually Matters Here", look_for)
        .keywords(kws)
}

pub(crate) fn explain_subtitle(sub_text: &str, is_vs_diff: bool, is_price_only: bool) -> RichTooltip {
    if is_vs_diff {
        RichTooltip::new(
            "Comparing Item B vs Pinned Baseline A",
            "control",
            "All numbers below show **B minus A** (positive means this item beats your pinned Baseline A, negative means Baseline A is stronger).",
        )
        .section("Active Comparison", sub_text)
        .note("Click VS ★ in the top bar anytime to switch back to comparing against your equipped gear.")
        .keywords(&["baseline_vs"])
    } else if is_price_only {
        RichTooltip::new(
            "Market Quote Source",
            "pricing",
            "Shows which data source produced this valuation, 7-day price trend, and the live [[divine_exalt_rate]].",
        )
        .section("Details", sub_text)
        .keywords(&["fair_value", "divine_exalt_rate"])
    } else {
        RichTooltip::new(
            "Comparison Baseline (Equipped Item)",
            "build",
            "Shows the exact item currently equipped in your Path of Building 2 build that this swap would replace.",
        )
        .section("Replacing", sub_text)
        .note("If your in-game gear changed recently, click Sync in the top bar to refresh PoB 2.")
        .keywords(&["hud_sync", "baseline_vs"])
    }
}

pub(crate) fn explain_footer(res: &ComparisonResult) -> RichTooltip {
    if res.price_only {
        return RichTooltip::new(
            "Market Overlay Status",
            "control",
            "Shows the active trade league and live [[divine_exalt_rate]] used for price conversions.",
        )
        .note("Drag the top grip to move, drag any corner (or Ctrl + Scroll) to zoom.")
        .keywords(&["divine_exalt_rate", "hud_move", "hud_scale"]);
    }
    let class_lbl = match res.character.ascend_class_name.as_deref() {
        Some(a) if !a.is_empty() && a != "None" => a,
        _ => &res.character.class_name,
    };
    let mut tip = RichTooltip::new(
        "Active PoB 2 Build & Timing",
        "build",
        format!(
            "Simulating against **{}** (Lv {} {}) using the **{}** scoring preset ({:.0} ms eval).",
            res.build_name, res.character.level, class_lbl, res.preset_name, res.elapsed_ms
        ),
    )
    .section(
        "Scoring Presets",
        "Balanced = all-rounder · Tank = favors EHP/Max Hit/Resists · DPS = favors raw damage · Speed = favors Move Speed & clear. Click the Preset pill inside the Guide tab to switch anytime.",
    )
    .keywords(&["hud_sync", "verdict_tiers"]);
    if !res.sync_info.last_sync_status.is_empty() {
        tip = tip.note(format!("Sync status: {}", res.sync_info.last_sync_status));
    }
    tip
}

pub(crate) fn explain_section_header(title: &str) -> RichTooltip {
    let up = title.to_ascii_uppercase();
    if up.contains("KEY CHANGES") {
        RichTooltip::new(
            "Key Stat Changes",
            "stat",
            "The top stat deltas outside the 4 hero KPIs, ordered by impact (broken caps, Move Speed, Life, Resists, Hit Chance, Speed, Crit).",
        )
        .note("Hover any stat pair to learn what it does in PoE 2.")
        .keywords(&["resistance_cap", "move_speed", "life"])
    } else if up.contains("LINKED BUILD GUIDE") || up.contains("TARGET AFFIXES") {
        RichTooltip::new(
            "Linked Build Guide Targets",
            "build",
            "Compares this item and your character against the target affixes, passives, and gems of your linked guide stage.",
        )
        .keywords(&["build_guide", "pinned_stat"])
    } else if up.contains("AFFIX") {
        RichTooltip::new(
            "Item Affixes Ranked By Importance",
            "modifier",
            "Every modifier on this item sorted from most important to least important for your build. Color = importance (amber > gold > blue > grey); PRE/SUF = [[prefix]] or [[suffix]].",
        )
        .note("Hover ANY modifier line to see what it practically does in combat and crafting.")
        .keywords(&["prefix", "suffix", "mod_tier", "roll_pct"])
    } else if up.contains("SKILLS & COMBO") {
        RichTooltip::new(
            "Per-Skill & Rotation DPS",
            "offense",
            "Shows how equipping this item changes each active skill in your PoB 2 rotation individually (★ = main skill).",
        )
        .keywords(&["combo_dps", "dps", "dot"])
    } else if up.contains("DEFENSES") {
        RichTooltip::new(
            "Defenses, Resistances & Key Stats",
            "defense",
            "Every defensive, resistance, recovery, and attribute stat that changed with this swap.",
        )
        .keywords(&["ehp", "max_hit", "resistances", "overcap"])
    } else if up.contains("PRICE DISTRIBUTION") {
        glossary_tooltip("histogram").unwrap()
    } else if up.contains("SEARCH CRITERIA") {
        RichTooltip::new(
            "Trade Search Modifiers",
            "pricing",
            "Controls which modifiers and minimum rolls are queried on PoE 2 Trade. Shows top 2 active filters by default — click Edit all to expand every mod.",
        )
        .note("Uncheck 1–2 niche mods or drop Roll % to 65% if a search finds too few comps.")
        .keywords(&["roll_floor", "same_base"])
    } else if up.contains("COMPARABLE") {
        RichTooltip::new(
            "Top Comparable Listings",
            "pricing",
            "Real live PoE 2 Trade listings closest to your item. Dimmed red rows were automatically excluded as outliers or suspected [[price_fixer]] bait.",
        )
        .keywords(&["comp_similarity", "instant_buyout", "price_fixer"])
    } else if up.contains("ARCHETYPE") {
        RichTooltip::new(
            "Detected PoE 2 Build Archetype",
            "build",
            "Matches your equipped skills, ascendancy, keystones, and uniques against 35 live endgame archetypes to surface missing combos and optimization tips.",
        )
        .keywords(&["skill_combo", "weapon_set_swap"])
    } else if up.contains("COMBO MATRIX") {
        glossary_tooltip("skill_combo").unwrap()
    } else if up.contains("WEAPON SET") {
        glossary_tooltip("weapon_set_swap").unwrap()
    } else if up.contains("WAYSTONE") {
        glossary_tooltip("waystone").unwrap()
    } else if up.contains("PASSIVE NODES") {
        RichTooltip::new(
            "Next Passive Tree Nodes",
            "build",
            "Next unallocated passive nodes from your [[build_guide|Linked Build Guide]] for the active progression stage.",
        )
        .keywords(&["keystone", "notable", "build_guide"])
    } else if up.contains("CHECKLIST") {
        RichTooltip::new(
            "Skill & Support Gem Checklist",
            "build",
            "Checks which active skills (✓) and Support Gems from your linked guide are already socketed on your character.",
        )
        .keywords(&["build_guide", "skill_combo"])
    } else if up.contains("GUIDE NOTES") {
        RichTooltip::new(
            "Build Guide Notes",
            "build",
            "Author tips, leveling breakpoints, and gearing notes parsed from your [[build_guide|Linked Build Guide]].",
        )
        .keywords(&["build_guide"])
    } else if up.contains("NOTES") {
        RichTooltip::new(
            "PoB 2 Evaluation Notes",
            "build",
            "Plain-English takeaways summarizing the biggest gains, losses, and caveats found when simulating this swap.",
        )
        .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"])
    } else if up.contains("OFFENSE") {
        RichTooltip::new(
            "Offense & Skill Mechanics",
            "offense",
            "Full Path of Building 2 offensive stats for your active skill — DPS, Average Hit, DoTs, Speed, Hit Chance, Crit, AoE, and Mana Cost.",
        )
        .keywords(&["dps", "average_hit", "attack_cast_speed", "hit_chance", "crit_chance"])
    } else if up.contains("POOLS") {
        RichTooltip::new(
            "Health & Resource Pools",
            "defense",
            "Your Life, Energy Shield, Mana, and Spirit totals before and after equipping this item.",
        )
        .keywords(&["life", "energy_shield", "mana", "spirit"])
    } else if up.contains("MITIGATION") {
        RichTooltip::new(
            "Mitigation, Max Hits & Thresholds",
            "defense",
            "Your EHP, all 5 single-hit survival caps (Phys, Fire, Cold, Lightning, Chaos), Armour, Evasion, Block, and Stun/Ailment thresholds.",
        )
        .keywords(&["ehp", "max_hit", "armour", "evasion", "block", "stun_threshold"])
    } else if up.contains("RESISTANCES") {
        RichTooltip::new(
            "Resistances & Recovery",
            "defense",
            "Your capped resistances with (+overcap) buffer alongside Life and Mana regeneration, leech, on-hit, and recoup.",
        )
        .keywords(&["resistances", "overcap", "life_regen", "leech", "recoup"])
    } else if up.contains("ATTRIBUTES") {
        RichTooltip::new(
            "Attributes & Utility",
            "stat",
            "Strength, Dexterity, and Intelligence compared against your build's requirements, plus Move Speed, Light Radius, Item Rarity, and Presence.",
        )
        .keywords(&["attributes", "move_speed", "item_rarity", "presence"])
    } else if up.contains("AOE CLEAR") {
        RichTooltip::new(
            "AoE Clear Optimization",
            "offense",
            "Practical ways to speed up pack clearing and map smoothness for your detected PoE 2 archetype.",
        )
        .keywords(&["mapping_axis", "aoe", "move_speed"])
    } else if up.contains("SINGLE-TARGET") {
        RichTooltip::new(
            "Single-Target Bossing Tips",
            "offense",
            "Practical ways to raise pinnacle and map boss DPS for your detected archetype.",
        )
        .keywords(&["bossing_axis", "skill_combo", "exposure"])
    } else if up.contains("DEFENSE & SUSTAIN") {
        RichTooltip::new(
            "Defense & Sustain Tips",
            "defense",
            "Survivability and recovery checks tailored to your detected archetype's defense layers.",
        )
        .keywords(&["tankiness_axis", "max_hit", "mana_loop"])
    } else if up.contains("QUERYING MOD FILTERS") {
        RichTooltip::new(
            "Active Trade Search Filters",
            "pricing",
            "The modifiers currently being sent to PoE 2 Trade to find comparable listings.",
        )
        .keywords(&["roll_floor", "same_base"])
    } else {
        RichTooltip::new(
            title,
            "stat",
            "Hover any row inside this section for a practical PoE 2 explanation.",
        )
    }
}

/// Plain-English explanation of the compact verdict action hint (`equip now`, `stash for later`,
/// `worth a look`, `vendor`, `skip`, `reroll`, `B beats A`, etc.).
pub(crate) fn explain_verdict_hint(hint: &str) -> RichTooltip {
    let clean = hint.trim();
    let lower = clean.to_ascii_lowercase();
    let (title, summary, kws): (&str, String, &[&'static str]) = match lower.as_str() {
        "equip now" => (
            "Recommended Action: Equip",
            "PoB 2 projects a clear overall upgrade for your active character. Click Equip to update your local PoB build once you swap it in-game.".into(),
            &["verdict_tiers", "combo_dps", "ehp"],
        ),
        "stash for later" => (
            "Recommended Action: Stash For Later",
            "This item beats your current gear once you meet its level or attribute requirement. Stash it instead of vendoring or selling it cheap.".into(),
            &["verdict_tiers", "attributes"],
        ),
        "worth a look" => (
            "Recommended Action: Sidegrade / Check Tradeoffs",
            "Close overall score with real give-and-take (for example, more DPS for less defense or vice versa). Glance at Key Changes and Map/Boss/Tank before swapping.".into(),
            &["verdict_tiers", "mapping_axis", "bossing_axis", "tankiness_axis"],
        ),
        "vendor" => (
            "Recommended Action: Vendor / Salvage (Check Price First)",
            "Clear downgrade for your build. If the Price pill or green SELL! banner lights up, list it on Trade instead of vendoring or disenchanting.".into(),
            &["sell_callout", "fair_value", "meta_demand"],
        ),
        "skip" => (
            "Recommended Action: Skip / Unusable",
            "Your character cannot use this item right now (wrong weapon type, broken Spirit/Attributes, or strict downgrade). Check the red blockers below.".into(),
            &["verdict_tiers", "attributes", "spirit"],
        ),
        "safe map" => (
            "Waystone Call: Safe To Run",
            "No brick or high-risk mods detected against your build's defenses and recovery.".into(),
            &["waystone"],
        ),
        "check mods" => (
            "Waystone Call: Caution",
            "Runnable, but one or more warning mods raise spike damage or slow your build down — hover the WARN rows below before opening the portal.".into(),
            &["waystone", "max_hit"],
        ),
        "reroll" => (
            "Waystone Call: Reroll Or Sell",
            "Contains a BRICK mod that hard-counters your build. Save it for another character, sell it, or use a different Waystone.".into(),
            &["waystone", "max_hit", "resistances"],
        ),
        "valuable" => (
            "Market Call: Valuable Item",
            "Live market valuation is high enough to be worth listing or trading carefully — inspect Quick-Sell, Fair Value, and Patient prices below.".into(),
            &["fair_value", "quick_sell", "patient_price"],
        ),
        "market price" | "market" | "pricing…" | "check trade" => (
            "Market Valuation Mode",
            "Direct market quote for a stackable, currency, or non-equippable item using live PoE 2 league rates and Trade2 comparables.".into(),
            &["fair_value", "confidence", "price_fixer"],
        ),
        "b beats a" | "close vs a" | "keep a" => (
            "Direct Item B vs Baseline A Comparison",
            format!("Comparing this item directly against your pinned Baseline A ({clean}). Click VS ★ in the top bar to return to comparing against equipped gear."),
            &["baseline_vs", "verdict_tiers"],
        ),
        _ => (
            "Verdict Tradeoff Note",
            format!("Key caveat highlighted by PoB 2 for this swap: **{clean}**."),
            &["verdict_tiers", "weakest_vector", "resistance_cap"],
        ),
    };
    RichTooltip::new(title, "build", summary).keywords(kws)
}

pub(crate) fn explain_table_column(col: &str) -> RichTooltip {
    match col {
        "Now" => RichTooltip::new(
            "Now (Current Build)",
            "stat",
            "Your character's current stat in Path of Building 2 with your existing equipped gear.",
        ),
        "New" => RichTooltip::new(
            "New (After Swap)",
            "stat",
            "What this stat becomes after equipping the hovered item (or Item B in VS mode).",
        ),
        "Change" => RichTooltip::new(
            "Net Change (New − Now)",
            "stat",
            "Exact gain (green), loss (red), or warning (amber, e.g. broken resist cap or attribute requirement).",
        ),
        _ => RichTooltip::new(
            "Stat Name",
            "stat",
            "Hover any stat row below to see how it works in Path of Exile 2.",
        ),
    }
}

pub(crate) fn explain_verdict(res: &ComparisonResult, eval: Option<&SlotEvaluation>) -> RichTooltip {
    if let Some(ws) = &res.waystone {
        let bricks = ws.mods.iter().filter(|m| m.severity == "brick").count();
        let warns = ws.mods.iter().filter(|m| m.severity == "warn").count();
        return RichTooltip::new(
            format!("Waystone Verdict — {}", ws.verdict),
            "waystone",
            format!(
                "Scanned {} explicit mods on this T{} [[waystone]] against your active character.",
                ws.mods.len(),
                ws.tier
            ),
        )
        .badge(format!("{bricks} Brick · {warns} Warn"))
        .section(
            "What To Do",
            if bricks > 0 {
                "At least one BRICK mod hard-counters your build — reroll, sell, or save it for an alt."
            } else if warns > 0 {
                "Runnable with care — hover each WARN row below to see the exact hazard."
            } else {
                "Clean map for your build — safe to juice and run."
            },
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "max_hit", "resistances"]);
    }
    if res.price_only {
        return RichTooltip::new(
            "Market Valuation Card",
            "pricing",
            "Not equippable gear for PoB 2 (Currency, Rune, Essence, Gem, or market-only check), so the HUD jumps straight to its live [[fair_value]].",
        )
        .badge("Price-Only")
        .section(
            "In Practice",
            "Uses <1 ms cached league rates for stackables/uniques or live anti-fixer Trade2 comparables.",
        )
        .keywords(&["fair_value", "price_fixer", "instant_buyout"]);
    }
    let Some(ev) = eval else {
        return RichTooltip::new(
            "Comparison Verdict",
            "build",
            "Overall upgrade/downgrade call simulated directly in Path of Building 2.",
        )
        .keywords(&["verdict_tiers"]);
    };
    if let Some(tr) = &ev.tier_report {
        let mut tip = RichTooltip::new(
            format!("{} ({})", tr.label, tr.tier_code),
            "build",
            format!(
                "Simulated in PoB 2 for your {} build across [[mapping_axis|Mapping]] ({}), [[bossing_axis|Bossing]] ({}), and [[tankiness_axis|Tankiness]] ({}).",
                tr.archetype, tr.mapping.symbol, tr.bossing.symbol, tr.tankiness.symbol
            ),
        )
        .badge(format!("Score {:+.1}", ev.score))
        .section(
            "What To Do",
            if tr.label.starts_with('🔒') {
                "Locked Future Upgrade — beats your gear once you meet its level or stat requirement. Stash it instead of vendoring."
            } else {
                match tr.tier_code.as_str() {
                    "U4" | "U3" | "U2" => "Clear upgrade for your build — equip it (check Potential Q20/Runes too).",
                    "U1" | "SIDE" => "Close call / tradeoff — check Key Changes and Map/Boss/Tank chips to decide what you want.",
                    "D1" | "D2" | "D3" => "Worse than your current gear — glance at the Price pill / SELL! banner before vendoring in case other builds want it.",
                    _ => "Cannot be equipped right now or breaks a hard requirement (Level, Attributes, Weapon Type, or Spirit).",
                }
            },
        )
        .keywords(&["verdict_tiers", "mapping_axis", "bossing_axis", "tankiness_axis", "weakest_vector"]);
        if let Some(note) = tr.tradeoff_note.as_deref().filter(|s| !s.is_empty()) {
            tip = tip.note(format!("Main tradeoff: {note}"));
        }
        tip
    } else {
        RichTooltip::new(
            format!("Verdict — {}", ev.badge),
            "build",
            "Combined PoB 2 decision weighing DPS, [[ehp]], [[max_hit]], [[resistances]], and your profile's preset.",
        )
        .badge(format!("Score {:+.1}", ev.score))
        .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"])
    }
}

pub(crate) fn explain_item_plate(rarity: &str, is_waystone: bool) -> RichTooltip {
    if is_waystone {
        return glossary_tooltip("waystone").unwrap();
    }
    match rarity.trim().to_ascii_lowercase().as_str() {
        "unique" => glossary_tooltip("unique_item").unwrap(),
        "rare" => glossary_tooltip("rare_item").unwrap(),
        "magic" => glossary_tooltip("magic_item").unwrap(),
        "currency" => RichTooltip::new(
            "Currency / Stackable",
            "pricing",
            "Stackable crafting orb, Rune, Soul Core, or Essence — priced instantly from live league rates.",
        )
        .badge("Currency")
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["fair_value", "divine_exalt_rate"]),
        "gem" => RichTooltip::new(
            "Skill / Support Gem",
            "build",
            "Active skill, persistent buff, or Support gem — check [[skill_level]] and [[spirit]]/[[mana_cost]].",
        )
        .badge("Gem")
        .keywords(&["skill_level", "spirit", "mana_cost"]),
        _ => RichTooltip::new(
            "Normal / Base Item",
            "mechanic",
            "White base with no modifiers yet — high [[item_level]] bases (iLv 81+) are good crafting starters.",
        )
        .badge("Normal")
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["item_level", "quality", "sockets_runes"]),
    }
}

/// Explains an individual property chip from the item props strip (`153 AR`, `26% Blk`, `Lv 20`,
/// `1P/2S open`, `Q0`, `iLv 39`, `Corrupted`, `1 empty socket`, etc.).
pub(crate) fn explain_prop_chip(chip_text: &str) -> RichTooltip {
    let t = chip_text.trim();
    if t.ends_with(" DPS") {
        RichTooltip::new(
            format!("Weapon Base DPS ({t})"),
            "offense",
            "This weapon's own damage per second (Physical + Elemental + Chaos multiplied by its Attacks per Second).",
        )
        .section(
            "In Practice",
            "Base weapon DPS drives Attack skills — scaled directly by [[local_vs_global|local % Phys/Flat/Speed]], [[quality|Q20 Whetstones]], and [[sockets_runes|Iron Runes]].",
        )
        .keywords(&["local_vs_global", "quality", "sockets_runes"])
    } else if t.ends_with(" AR") {
        RichTooltip::new(
            format!("Base Armour ({t})"),
            "defense",
            "Local [[armour]] on this piece of gear BEFORE your passive tree multiplies it.",
        )
        .section(
            "In Practice",
            "Can be boosted multiplicatively with [[quality|Armourer's Scraps (up to Q20)]] and Iron Runes.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Armour")
        .keywords(&["armour", "local_vs_global", "quality"])
    } else if t.ends_with(" EV") {
        RichTooltip::new(
            format!("Base Evasion ({t})"),
            "defense",
            "Local [[evasion]] on this item BEFORE passive tree % Evasion scaling.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Evasion")
        .keywords(&["evasion", "local_vs_global", "quality"])
    } else if t.ends_with(" ES") {
        RichTooltip::new(
            format!("Base Energy Shield ({t})"),
            "defense",
            "Local [[energy_shield]] on this item BEFORE passive tree % ES scaling.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Energy_Shield")
        .keywords(&["energy_shield", "local_vs_global", "quality"])
    } else if t.ends_with("% Blk") {
        RichTooltip::new(
            format!("Shield Block Chance ({t})"),
            "defense",
            "This shield's base [[block|Block Chance]] — scaled further by passive tree 'Increased Block Chance' nodes.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Block")
        .keywords(&["block", "heavy_stun", "stun_threshold"])
    } else if t.starts_with("Lv ") {
        RichTooltip::new(
            format!("Required Level ({t})"),
            "mechanic",
            "Minimum character level needed to equip this item.",
        )
        .section(
            "In Practice",
            "Separate from [[item_level|Item Level (iLv)]]. If you're below this level but the item is an upgrade, the HUD marks it 🔒 FUTURE UPGRADE so you stash it.",
        )
        .keywords(&["item_level", "verdict_tiers"])
    } else if t.ends_with(" open") {
        RichTooltip::new(
            format!("Open Affix Slots ({t})"),
            "mechanic",
            format!("{t} shows how many empty [[prefix|Prefix (P)]] and [[suffix|Suffix (S)]] slots are left on this Rare."),
        )
        .section(
            "Crafting Upside",
            "Each open slot can still receive another stat with Exalted Orbs or Omens, unlike a full 6-mod (0P/0S) item.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Modifier")
        .keywords(&["open_affix", "prefix", "suffix"])
    } else if t.contains("empty socket") {
        RichTooltip::new(
            format!("Empty Rune Socket ({t})"),
            "mechanic",
            "Unused [[sockets_runes|Rune / Soul Core]] socket — free stats waiting to be filled.",
        )
        .section(
            "In Practice",
            "Slot Iron Runes (+20% local Damage or Armour/EV/ES) or Resistance Runes (+12% ele / +7% chaos) — you can replace Runes later.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rune")
        .keywords(&["sockets_runes", "item_potential"])
    } else if t.starts_with('Q') && t[1..].chars().all(|c| c.is_ascii_digit()) {
        let q: u32 = t[1..].parse().unwrap_or(0);
        RichTooltip::new(
            format!("Item Quality ({t}%)"),
            "mechanic",
            if q == 0 {
                "Currently 0% [[quality]] — you can add up to +20% multiplicative base stats with Whetstones or Armourer's Scraps."
            } else if q < 20 {
                "Partially upgraded [[quality]] — can still be raised to Q20 before corrupting."
            } else {
                "Maxed [[quality]] (+20% multiplicative boost to this item's local base stats)."
            },
        )
        .wiki("https://www.poe2wiki.net/wiki/Quality")
        .keywords(&["quality", "item_potential", "corrupted"])
    } else if t.starts_with("iLv ") {
        RichTooltip::new(
            format!("Item Level ({t})"),
            "mechanic",
            "Sets the highest [[mod_tier]] brackets this item can roll when crafted ([[item_level]]).",
        )
        .section(
            "Benchmarks",
            "iLv 75+ unlocks solid mapping tiers; **iLv 81–84+** unlocks top T1 rolls on most bases.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Item")
        .keywords(&["item_level", "mod_tier"])
    } else if t.eq_ignore_ascii_case("Corrupted") {
        glossary_tooltip("corrupted").unwrap()
    } else if t.starts_with("Stack:") {
        RichTooltip::new(
            format!("Stack Size ({t})"),
            "pricing",
            "Total items in this stack — the Price tab shows both unit value and full stack total.",
        )
        .keywords(&["fair_value"])
    } else if t.starts_with("Area Lv ") {
        RichTooltip::new(
            format!("Map Area Level ({t})"),
            "waystone",
            "Monster level inside this [[waystone]] — controls XP, boss difficulty, and dropped [[item_level]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "item_level"])
    } else if t.starts_with("Rarity +") {
        RichTooltip::new(
            format!("Map Item Rarity ({t})"),
            "waystone",
            "Extra [[item_rarity]] applied to all monsters inside this [[waystone]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["item_rarity", "waystone"])
    } else if t.starts_with("Pack +") {
        RichTooltip::new(
            format!("Monster Pack Size ({t})"),
            "waystone",
            "Spawns larger monster packs inside this [[waystone]] — more XP, loot, and flask/charm refills.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "mapping_axis"])
    } else if t.starts_with("Drop +") {
        RichTooltip::new(
            format!("Waystone Drop Chance ({t})"),
            "waystone",
            "Increases how many new [[waystone|Waystones]] drop in this map so you don't run out of high-tier maps.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone"])
    } else {
        RichTooltip::new(t, "mechanic", format!("Item property: {t}."))
    }
}

pub(crate) fn explain_hero_kpi(kpi_label: &str, eval: &SlotEvaluation) -> RichTooltip {
    let d = &eval.deltas;
    match kpi_label {
        "COMBO DPS" | "DPS" => {
            let mut tip = RichTooltip::new(
                if kpi_label == "COMBO DPS" {
                    "Combo Rotation DPS"
                } else {
                    "Primary Skill DPS"
                },
                "offense",
                if kpi_label == "COMBO DPS" {
                    "Total simulated [[combo_dps]] across your active PoB 2 skill rotation."
                } else {
                    "Simulated [[dps]] of your active main skill in Path of Building 2."
                },
            )
            .badge(format!(
                "{} → {}",
                fmt_num(if kpi_label == "COMBO DPS" {
                    d.rotation_old_dps
                } else {
                    d.old_dps
                }),
                fmt_num(if kpi_label == "COMBO DPS" {
                    d.rotation_new_dps
                } else {
                    d.new_dps
                })
            ))
            .section(
                "In Practice",
                "Includes enemy resistances, [[hit_chance]], [[attack_cast_speed]], [[crit_chance]], [[crit_damage]], and [[dot]]. Open Breakdown to see every individual skill.",
            )
            .keywords(&["combo_dps", "dps", "hit_chance", "attack_cast_speed"]);
            if d.old_dps > 0.0 && d.new_dps == 0.0 {
                tip = tip.note("Showing OFF because this swap disables your main skill (wrong weapon type or broken attribute/Spirit requirement).");
            }
            tip
        }
        "EFF. HP" => RichTooltip::new(
            "Effective HP (Sustained Tankiness)",
            "defense",
            "Average raw damage you can soak across repeated hits before dying ([[ehp]]).",
        )
        .badge(format!(
            "{} → {}",
            fmt_inf(d.old_ehp, d.old_ehp_inf),
            fmt_inf(d.new_ehp, d.new_ehp_inf)
        ))
        .section(
            "What It Combines",
            "Your [[life]] + [[energy_shield]] pool scaled by [[resistances]], [[armour]], [[evasion]], and [[block]].",
        )
        .note("Check [[max_hit|MAX HIT]] right beside it — high EHP from Block/Evasion won't save you from a single slam if Max Hit is too low.")
        .keywords(&["ehp", "max_hit", "armour", "evasion", "block"]),
        "MAX HIT" => {
            let weak = eval
                .tier_report
                .as_ref()
                .map(|t| t.weakest_vector.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("lowest damage type");
            RichTooltip::new(
                "Worst Single-Hit Survival (Max Hit)",
                "defense",
                "Biggest SINGLE hit you can survive if Evasion and Block fail — your true anti-one-shot ceiling ([[max_hit]]).",
            )
            .badge(format!(
                "{} → {}",
                fmt_num(d.old_worst_max_hit),
                fmt_num(d.new_worst_max_hit)
            ))
            .section(
                "Current Weakest Link",
                format!(
                    "Currently limited by: **{weak}**.\nPhys {} · Ele {} · Chaos {}",
                    fmt_num(d.new_phys_max),
                    fmt_num(d.new_ele_max),
                    if d.new_chaos_max_hit_inf {
                        "∞".to_string()
                    } else {
                        fmt_num(d.new_chaos_max)
                    }
                ),
            )
            .note("Raising your weakest Max Hit prevents random boss one-shots better than inflating EHP.")
            .keywords(&["max_hit", "phys_max_hit", "ele_max_hit", "chaos_max_hit", "weakest_vector"])
        }
        "RESISTS" | "RESISTS ⚠" => {
            let fcap = res_cap(d.fire_res_max_new);
            let ccap = res_cap(d.cold_res_max_new);
            let lcap = res_cap(d.light_res_max_new);
            let mut tip = RichTooltip::new(
                "Elemental & Chaos Resistances",
                "defense",
                "Net change to your Fire, Cold, Lightning, and Chaos [[resistances]] after equipping this item.",
            )
            .badge(format!(
                "F{:.0}/{fcap:.0} C{:.0}/{ccap:.0} L{:.0}/{lcap:.0} Ch{:.0}",
                d.new_fire_res, d.new_cold_res, d.new_light_res, d.new_chaos_res
            ))
            .section(
                "Why Cap Matters",
                "At 75% [[resistance_cap]] you take 25% of elemental damage. Dropping to 65% means taking 35% — that is **40% more elemental damage taken**, not 10%.",
            )
            .wiki("https://www.poe2wiki.net/wiki/Resistance")
            .keywords(&["resistances", "resistance_cap", "overcap", "chaos_resistance"]);
            if kpi_label.contains('⚠') {
                tip = tip.note("UNCAP WARNING: This swap drops an elemental resist below cap — patch it with a Resistance Rune or another slot before running maps.");
            }
            tip
        }
        "SPIRIT" | "SPIRIT ⚠" => {
            let mut tip = RichTooltip::new(
                "Spirit Pool & Unreserved Spirit",
                "mechanic",
                "Your [[spirit]] pool used to keep persistent Auras, Heralds, Meta buffs, and Minions active.",
            )
            .badge(format!(
                "{:.0} total ({:.0} free)",
                d.new_spirit, d.new_spirit_unreserved
            ))
            .section(
                "In Practice",
                "If free Spirit drops below 0, PoE 2 turns off active persistent buffs or minions.",
            )
            .wiki("https://www.poe2wiki.net/wiki/Spirit")
            .keywords(&["spirit", "minion_damage"]);
            if kpi_label.contains('⚠') {
                tip = tip.note("SPIRIT DEFICIT: Equipping this will disable active Spirit skills unless you free up Spirit elsewhere.");
            }
            tip
        }
        _ => RichTooltip::new(kpi_label, "stat", "Simulated Path of Building 2 stat delta."),
    }
}

pub(crate) fn explain_waystone_kpi(kpi_label: &str, ws: &WaystoneReport) -> RichTooltip {
    match kpi_label {
        "TIER" => RichTooltip::new(
            format!("Waystone Tier T{} (Area Lv {})", ws.tier, ws.area_level),
            "waystone",
            "Controls monster level, XP, boss difficulty, and the [[item_level]] of gear dropped inside this [[waystone]].",
        )
        .section(
            "In Practice",
            "T15 (Area Lv 79) + Irradiated/Corrupted maps push loot to iLv 81–82+, unlocking top [[mod_tier|T1 crafting rolls]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "item_level", "mod_tier"]),
        "ITEM RARITY" => RichTooltip::new(
            format!("Map Item Rarity (+{}%)", ws.item_rarity_pct),
            "waystone",
            "Increases [[item_rarity|Rarity of Items Found]] across the entire map, upgrading gear and currency drops.",
        )
        .badge(format!("Waystone Drop +{}%", ws.waystone_drop_pct))
        .section(
            "In Practice",
            "Higher Waystone Drop % keeps your high-tier map pool self-sustaining.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["item_rarity", "waystone"]),
        "PACK SIZE" => RichTooltip::new(
            format!("Monster Pack Size (+{}%)", ws.pack_size_pct),
            "waystone",
            "Spawns more monsters per pack — boosting XP, total loot drops, Breach/Delirium density, and flask/charm refills.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "mapping_axis"]),
        _ => RichTooltip::new(
            "Waystone Risk Summary (Bricks / Warns)",
            "waystone",
            "Counts explicit map mods that hard-counter your build (BRICK) or meaningfully raise death risk (WARN).",
        )
        .section(
            "In Practice",
            "Hover each mod row below to see the exact mechanic and how it hits your build.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "max_hit", "resistances"]),
    }
}

pub(crate) fn explain_price_kpi(kpi_label: &str, p: &PriceEstimate) -> RichTooltip {
    let rate = p.divine_ex_rate;
    let lbl = kpi_label.to_ascii_uppercase();
    if lbl.starts_with("QUICK-SELL") {
        RichTooltip::new(
            "Quick-Sell Price (25th Percentile)",
            "pricing",
            "List near this price when you want fast currency instead of waiting in your stash ([[quick_sell]]).",
        )
        .badge(format_price_ex(p.quick_sell_ex, rate))
        .section(
            "Why Not Cheapest?",
            "The lowest 1–3 listings on Trade are often fake [[price_fixer]] bait or quick snipes. Q25 sits safely above floor noise.",
        )
        .keywords(&["quick_sell", "fair_value", "price_fixer"])
    } else if lbl.starts_with("FAIR VALUE") || lbl.starts_with("UNIT VALUE") {
        RichTooltip::new(
            "Fair Market Value (Weighted Median)",
            "pricing",
            "Realistic selling price after anti-fixer filtering and [[comp_similarity]] weighting ([[fair_value]]).",
        )
        .badge(format_price_ex(p.fair_ex, rate))
        .section(
            "How It's Calculated",
            "Prioritizes [[instant_buyout]] listings over [[in_person_trade]], discounts stale/AFK sellers, and drops suspicious bottom outliers.",
        )
        .keywords(&["fair_value", "instant_buyout", "price_fixer", "confidence"])
    } else if lbl.starts_with("PATIENT") {
        RichTooltip::new(
            "Patient Price (75th Percentile)",
            "pricing",
            "Higher realistic asking price if your item has top [[roll_pct]] or [[open_affix|open affixes]] and you don't mind waiting ([[patient_price]]).",
        )
        .badge(format_price_ex(p.patient_ex, rate))
        .keywords(&["patient_price", "roll_pct", "open_affix"])
    } else if lbl.starts_with("STACK") {
        let n = p.stack_size.unwrap_or(1);
        RichTooltip::new(
            format!("Full Stack Total ({n}×)"),
            "pricing",
            format!("Total value of all {n} items in this stack (Unit Value × {n})."),
        )
        .keywords(&["fair_value", "divine_exalt_rate"])
    } else if lbl.starts_with("7D TREND") {
        RichTooltip::new(
            "7-Day Market Price Trend",
            "pricing",
            "Percentage price movement over the past 7 days in the active league.",
        )
        .section(
            "In Practice",
            "Positive (+) means rising demand; negative (-) means prices are drifting down and selling sooner is usually better.",
        )
        .keywords(&["fair_value", "divine_exalt_rate"])
    } else if lbl.starts_with("CONFIDENCE") || lbl.starts_with("SOURCE") {
        if p.source == crate::price::SOURCE_OFFLINE_MODEL {
            RichTooltip::new(
                format!("Offline Model Estimate ({}%)", p.confidence_pct),
                "pricing",
                "Local [[offline_estimate]] computed from your item's stats, base defenses, and item level without live Trade2 listings.",
            )
            .badge("OFFLINE EST.")
            .section(
                "How It Updates",
                "Whenever live Trade2 comparables load, this automatically upgrades to a live anti-fixer [[fair_value]]. Click Check Live / Retry or Open on Trade to confirm big items.",
            )
            .keywords(&["offline_estimate", "fair_value", "confidence"])
        } else if p.comp_count == 0 {
            let src = if p.source.trim().is_empty() {
                "League Market Index"
            } else {
                p.source.trim()
            };
            RichTooltip::new(
                format!("Market Price Source ({src})"),
                "pricing",
                "Direct league-wide market quote from live economy feeds (poe2scout / poe.ninja) rather than individual rare-item comps.",
            )
            .badge(src)
            .section(
                "In Practice",
                "Standardized items (currency, fragments, uniques, and gems) trade at uniform league rates, so index quotes stay accurate without per-mod filtering.",
            )
            .keywords(&["fair_value", "divine_exalt_rate"])
        } else {
            let conf_lbl = p.confidence.trim();
            let title = if conf_lbl.is_empty() {
                format!("Valuation Confidence ({}%)", p.confidence_pct)
            } else {
                format!("Valuation Confidence ({conf_lbl} {}%)", p.confidence_pct)
            };
            RichTooltip::new(
                title,
                "pricing",
                "Measures how closely live sellers agree on this price ([[confidence]]).",
            )
            .badge(p.source.clone())
            .section(
                "Sample Breakdown",
                format!(
                    "Based on {} unique sellers ({}⚡ Instant, {} In-Person). Low confidence means thin supply or relaxed filters — double-check the comps below.",
                    p.comp_count, p.instant_count, p.in_person_count
                ),
            )
            .keywords(&["confidence", "instant_buyout", "in_person_trade"])
        }
    } else {
        RichTooltip::new(
            kpi_label,
            "pricing",
            "Live PoE 2 Market status — tweak filters and click Retry, or click Open on Trade.",
        )
        .keywords(&["fair_value", "roll_floor"])
    }
}

pub(crate) fn explain_price_error(err: &str) -> RichTooltip {
    let low = err.to_ascii_lowercase();
    let fix = if low.contains("rate") || low.contains("429") || low.contains("limit") {
        "GGG Trade2 throttled requests briefly — wait a few seconds and click Retry."
    } else {
        "No live listing matched every active filter at once. Click Edit all, uncheck 1–2 niche modifiers (or lower Roll to 65%), and click Retry — or click Open on Trade to check manually."
    };
    RichTooltip::new("Why Pricing Missed", "pricing", err)
        .section("How To Fix", fix)
        .keywords(&["roll_floor", "same_base"])
}

/// Explains any stat label appearing in `KEY CHANGES`, `Breakdown`, or `Full PoB`.
pub(crate) fn explain_stat_metric(name: &str, now_s: Option<&str>, new_s: Option<&str>) -> RichTooltip {
    let clean = name.trim().trim_start_matches(['★', '↳', ' ']).trim();
    // Stack-buffered ASCII lowercase (covers 100% of PoB stat names with zero heap allocation).
    let mut stack_buf = [0u8; 64];
    let owned_lower;
    let lower: &str = if clean.is_ascii() && clean.len() <= stack_buf.len() {
        for (dst, &src) in stack_buf.iter_mut().zip(clean.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        // SAFETY: `clean` is ASCII and `to_ascii_lowercase` preserves ASCII validity.
        unsafe { std::str::from_utf8_unchecked(&stack_buf[..clean.len()]) }
    } else {
        owned_lower = clean.to_ascii_lowercase();
        owned_lower.as_str()
    };

    let key: Option<&'static str> = if lower.starts_with("primary dps") {
        Some("dps")
    } else if lower.contains("combo total") {
        Some("combo_dps")
    } else if lower.contains("average hit") {
        Some("average_hit")
    } else if lower.contains("dot") || lower.contains("ailment dps") {
        Some("dot")
    } else if lower.contains("attack / cast") || lower.contains("atk/cast") {
        Some("attack_cast_speed")
    } else if lower.contains("hit chance") {
        Some("hit_chance")
    } else if lower.contains("crit chance") {
        Some("crit_chance")
    } else if lower.contains("crit damage") || lower.contains("crit multi") {
        Some("crit_damage")
    } else if lower.contains("area of effect") {
        Some("aoe")
    } else if lower.contains("mana cost") {
        Some("mana_cost")
    } else if lower == "life" || lower == "max life" {
        Some("life")
    } else if lower == "energy shield" {
        Some("energy_shield")
    } else if lower == "mana" {
        Some("mana")
    } else if lower.starts_with("spirit") {
        Some("spirit")
    } else if lower.contains("total ehp") {
        Some("ehp")
    } else if lower.contains("phys max hit") {
        Some("phys_max_hit")
    } else if lower.contains("chaos max hit") {
        Some("chaos_max_hit")
    } else if lower.contains("max hit") {
        Some("ele_max_hit")
    } else if lower.contains("armour vs ele") {
        Some("armour_vs_ele")
    } else if lower.starts_with("armour") {
        Some("armour")
    } else if lower.starts_with("evasion") {
        Some("evasion")
    } else if lower.starts_with("block") {
        Some("block")
    } else if lower.starts_with("deflect") {
        Some("deflect")
    } else if lower.contains("stun") {
        Some("stun_threshold")
    } else if lower.contains("presence") {
        Some("presence")
    } else if lower.contains("chaos res") {
        Some("chaos_resistance")
    } else if lower.contains("resist") || lower.ends_with(" res") {
        Some("resistances")
    } else if lower.contains("life regen") {
        Some("life_regen")
    } else if lower.contains("life leech") || lower.contains("mana leech") {
        Some("leech")
    } else if lower.contains("on hit") || lower.contains("recoup") {
        Some("life_on_hit")
    } else if lower.contains("mana regen") {
        Some("mana_loop")
    } else if lower.starts_with("strength") {
        Some("strength")
    } else if lower.starts_with("dexterity") {
        Some("dexterity")
    } else if lower.starts_with("intelligence") {
        Some("intelligence")
    } else if lower.contains("move speed") {
        Some("move_speed")
    } else if lower.contains("light radius") {
        Some("light_radius")
    } else if lower.contains("item rarity") {
        Some("item_rarity")
    } else {
        None
    };

    let mut tip = key.and_then(glossary_tooltip).unwrap_or_else(|| {
        RichTooltip::new(
            clean,
            "stat",
            format!("Path of Building 2 simulated value for **{clean}** before and after equipping this item."),
        )
        .keywords(&["dps", "ehp"])
    });

    if let (Some(now), Some(new)) = (now_s, new_s) {
        tip.badge = Some(format!("{now} → {new}"));
    } else if let Some(val) = new_s {
        tip.badge = Some(val.to_string());
    }
    tip
}

pub(crate) fn explain_skill_row(sk: &SkillDelta) -> RichTooltip {
    let mut tip = RichTooltip::new(
        if sk.is_main {
            format!("{} (Main Skill)", sk.name)
        } else {
            sk.name.clone()
        },
        "offense",
        format!(
            "PoB 2 simulation for **{}**: {} → {} ({}).",
            sk.name,
            fmt_num(sk.base_dps),
            fmt_num(sk.new_dps),
            fmt_pct(sk.dps_pct)
        ),
    )
    .badge(if sk.is_main && sk.in_rotation {
        "Main · In Combo"
    } else if sk.in_rotation {
        "In Combo DPS"
    } else {
        "Excluded (Utility / Off)"
    })
    .section(
        "Combat Snapshot",
        format!(
            "Avg Hit: {} → {}  ·  Speed: {:.2} → {:.2}/s  ·  Hit: {:.0}% → {:.0}%  ·  Crit: {:.1}% → {:.1}%",
            fmt_num(sk.base_avg_hit),
            fmt_num(sk.new_avg_hit),
            sk.base_speed,
            sk.new_speed,
            sk.base_hit_chance,
            sk.new_hit_chance,
            sk.base_crit_chance,
            sk.new_crit_chance
        ),
    )
    .section(
        "Combo Rotation Toggle",
        if sk.in_rotation {
            "Currently counted in Σ Combo Total (auto-detected from PoB 2 SkillType tags or pinned by you). Click the skill name to exclude it from Combo DPS."
        } else {
            "Currently excluded from Σ Combo Total (e.g., travel, warcry, curse, or manually unchecked). Click the skill name to include it in Combo DPS."
        },
    )
    .keywords(&["combo_dps", "average_hit", "attack_cast_speed", "hit_chance", "crit_chance"]);

    if sk.base_dps > 0.0 && sk.new_dps == 0.0 {
        tip = tip.note("DISABLED: Equipping this item prevents this skill from working (wrong weapon type or broken requirements).");
    } else if sk.new_mana_cost > sk.base_mana_cost + 0.5 {
        tip = tip.note(format!(
            "Mana cost rises from {:.0} to {:.0} per cast — check your [[mana_loop]].",
            sk.base_mana_cost, sk.new_mana_cost
        ));
    }
    tip
}

pub(crate) fn explain_axis_chip(
    axis_name: &str,
    grade: &str,
    score: f64,
    summary: &str,
) -> RichTooltip {
    let (key, title) = match axis_name {
        "Map" => ("mapping_axis", "Mapping Axis (Clear Speed & Flow)"),
        "Boss" => ("bossing_axis", "Bossing Axis (Single-Target & Slams)"),
        _ => ("tankiness_axis", "Tankiness Axis (Survival & Caps)"),
    };
    let base_desc = glossary_tooltip(key)
        .map(|g| g.summary)
        .unwrap_or_default();
    RichTooltip::new(title, "build", base_desc)
        .badge(format!("{grade} ({score:+.1})"))
        .section("For This Item", summary)
        .keywords(&[key, "verdict_tiers", "weakest_vector"])
}

pub(crate) fn explain_meta_demand(demand: &ItemDemandReport, cross_build_callout: bool) -> RichTooltip {
    let pct = if demand.features.meta_demand_share.is_finite() {
        (demand.features.meta_demand_share * 100.0).max(0.0)
    } else {
        0.0
    };
    let is_enabler = demand.features.combo_enabler_score >= 0.72;
    let mut buyer_lines = Vec::new();
    for m in demand.matches.iter().take(4) {
        let affixes: Vec<&str> = m
            .matched_affixes
            .iter()
            .take(4)
            .map(|a| {
                a.strip_prefix("Unique: ")
                    .unwrap_or_else(|| human_affix_label(a))
            })
            .collect();
        if affixes.is_empty() {
            buyer_lines.push(format!(
                "• {} ({}, {:.1}% ladder) — {:.0}% fit",
                m.archetype_name,
                m.ascendancy,
                m.meta_share_pct,
                m.fit_score * 100.0,
            ));
        } else {
            buyer_lines.push(format!(
                "• {} ({}, {:.1}% ladder) — {:.0}% fit [{}]",
                m.archetype_name,
                m.ascendancy,
                m.meta_share_pct,
                m.fit_score * 100.0,
                affixes.join(", ")
            ));
        }
    }
    let role = demand.features.primary_role.trim();
    let summary = if role.is_empty() {
        format!(
            "Matches **{pct:.1}% of the PoE 2 ladder** — shows which other builds actually buy this stat mix ([[meta_demand]])."
        )
    } else {
        format!(
            "Matches **{pct:.1}% of the PoE 2 ladder** (role: {role}) — shows which other builds actually buy this stat mix ([[meta_demand]])."
        )
    };
    let mut tip = RichTooltip::new(
        if is_enabler {
            "Combo-Enabler & Meta Demand"
        } else {
            "Cross-Build Meta Demand"
        },
        "pricing",
        summary,
    )
    .badge(format!("{} Builds", demand.features.matching_build_count.max(demand.matches.len())))
    .section("Top Buyer Builds", buyer_lines.join("\n"))
    .keywords(&["meta_demand", "combo_enabler", "sell_callout", "fair_value"]);

    if cross_build_callout {
        tip = tip.note("Not an upgrade for your build, but popular meta builds want these stats — price-check before vendoring.");
    }
    tip
}

pub(crate) fn explain_waystone_mod(m: &WaystoneModRisk) -> RichTooltip {
    let (badge, practical) = match m.severity.as_str() {
        "brick" => (
            "BRICK — Avoid / Reroll",
            "Hard-counters your build's core defense, recovery, or damage. Running this Waystone risks losing the map.",
        ),
        "warn" => (
            "WARN — Watch Out",
            "Dangerous multiplier that can spike incoming damage or slow you down — play carefully or reroll if pushing XP.",
        ),
        _ => (
            "SAFE — Low Impact",
            "Minimal risk to your current build's defenses and sustain.",
        ),
    };
    let mut tip = RichTooltip::new("Waystone Modifier Risk", "waystone", practical)
        .badge(badge)
        .section("Exact Mod", &m.text)
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "max_hit", "resistances"]);
    if !m.reason.trim().is_empty() {
        tip = tip.section("Why Flagged For Your Build", &m.reason);
    }
    tip
}

pub(crate) fn explain_archetype_banner(rep: &BuildArchetypeReport) -> RichTooltip {
    let Some(p) = &rep.primary else {
        return RichTooltip::new(
            "Build Archetype Detection",
            "build",
            "Matches your PoB 2 skills, ascendancy, keystones, and uniques against 35 live PoE 2 meta builds.",
        );
    };
    let mut details = Vec::new();
    if !p.matched_skills.is_empty() {
        details.push(format!("Skills: {}", p.matched_skills.join(", ")));
    }
    if !p.matched_uniques.is_empty() {
        details.push(format!("Key Uniques: {}", p.matched_uniques.join(", ")));
    }
    if !p.matched_keystones.is_empty() {
        details.push(format!("Keystones: {}", p.matched_keystones.join(", ")));
    }
    if rep.candidates.len() > 1 {
        let alts: Vec<String> = rep
            .candidates
            .iter()
            .skip(1)
            .map(|c| format!("{} ({:.0}%)", c.name, c.confidence))
            .collect();
        details.push(format!("Runner-ups: {}", alts.join(" · ")));
    }
    RichTooltip::new(
        format!("Detected Build — {}", p.name),
        "build",
        format!(
            "Matched your {} setup ({:.0}% confidence, {:.1}% ladder share) to check active combos, [[weapon_set_swap]], and build-specific tips.",
            p.ascendancy, p.confidence, p.meta_share_pct
        ),
    )
    .badge(format!("{:.0}% Match", p.confidence))
    .section("Matched Signals", details.join("\n"))
    .keywords(&["skill_combo", "weapon_set_swap", "meta_demand"])
}

pub(crate) fn explain_combo_card(combo: &ComboStatus) -> RichTooltip {
    let (state_lbl, practical) = match combo.state {
        ComboState::Active => (
            "✓ Active Combo",
            "Both Setup and Payoff pieces are equipped, so this synergy is live right now.",
        ),
        ComboState::Partial => (
            "⚠ Partial Combo",
            "You have half of this [[skill_combo]] equipped, but its partner skill is missing — adding it unlocks a big damage spike.",
        ),
        ComboState::Missing => (
            "✕ Not Equipped",
            "Common synergy for this archetype that isn't socketed in your build yet.",
        ),
    };
    let mut tip = RichTooltip::new(&combo.name, "build", practical)
        .badge(state_lbl)
        .keywords(&["skill_combo", "weapon_set_swap"]);
    if !combo.mechanics.trim().is_empty() {
        tip = tip.section("How It Works", &combo.mechanics);
    }
    if combo.state != ComboState::Active {
        let mut missing: Vec<&str> = Vec::new();
        if combo.matched_setup.is_empty() {
            missing.extend(combo.missing_setup.iter().map(String::as_str));
        }
        if combo.matched_payoff.is_empty() {
            missing.extend(combo.missing_payoff.iter().map(String::as_str));
        }
        if !missing.is_empty() {
            tip = tip.note(format!("Socket {} to turn this combo on.", missing.join(" + ")));
        }
    }
    tip
}

pub(crate) fn explain_weapon_set_audit(wsa: &WeaponSetAudit) -> RichTooltip {
    let mut tip = RichTooltip::new(
        "Weapon Set 1 ↔ Set 2 Audit",
        "build",
        "Checks whether you're using PoE 2's automatic [[weapon_set_swap]] and dual passive tree points for separate clear vs boss setups.",
    )
    .badge(if wsa.swap_configured {
        "✓ Swap Active"
    } else {
        "⚠ Unused Set 2"
    })
    .section("Swap Mechanic", &wsa.swap_mechanic)
    .keywords(&["weapon_set_swap", "skill_combo", "bossing_axis"]);
    if let Some(t) = wsa.tip.as_deref().filter(|s| !s.is_empty()) {
        tip = tip.note(t);
    }
    tip
}

pub(crate) fn explain_opt_tip(opt: &OptimizationTip) -> RichTooltip {
    RichTooltip::new(
        &opt.title,
        "build",
        if opt.detail.trim().is_empty() {
            "Practical tip matched to your detected PoE 2 build."
        } else {
            opt.detail.as_str()
        },
    )
    .badge(match opt.severity.as_str() {
        "high" => "High Impact",
        "medium" => "Recommended",
        _ => "Tip",
    })
    .keywords(&["skill_combo", "mapping_axis", "bossing_axis"])
}

pub(crate) fn explain_guide_node(node: &GuidePassiveNode) -> RichTooltip {
    let kw = match node.node_type.as_str() {
        "Keystone" => "keystone",
        "Notable" | "Ascendancy" => "notable",
        _ => "build_guide",
    };
    let mut tip = RichTooltip::new(
        &node.name,
        "build",
        format!(
            "Next recommended **{}** node along your [[build_guide|Linked Build Guide]]'s passive path.",
            node.node_type
        ),
    )
    .badge(&node.node_type)
    .keywords(&[kw, "build_guide"]);
    if !node.stats.is_empty() {
        tip = tip.section("Node Stats", node.stats.join("\n"));
    }
    tip
}

pub(crate) fn explain_guide_skill_group(grp: &GuideSkillGroupCheck) -> RichTooltip {
    let missing: Vec<&str> = grp
        .supports
        .iter()
        .filter(|s| !s.equipped)
        .map(|s| s.name.as_str())
        .collect();
    let status = if grp.active_equipped && missing.is_empty() {
        "✓ Fully Matched"
    } else if grp.active_equipped {
        "⚠ Missing Supports"
    } else {
        "○ Skill Not Equipped"
    };
    let mut tip = RichTooltip::new(
        &grp.active_name,
        "build",
        "Compares your socketed skill & Support Gems against your [[build_guide|Linked Build Guide]].",
    )
    .badge(status)
    .keywords(&["build_guide", "skill_combo"]);
    if !missing.is_empty() {
        tip = tip.note(format!("Missing Support Gems: {}", missing.join(", ")));
    }
    tip
}

pub(crate) fn explain_guide_match(gm: &GuideItemMatch, slot: &str) -> RichTooltip {
    let mut tip = RichTooltip::new(
        format!("Guide Fit for {slot} ({}%)", gm.match_pct),
        "build",
        &gm.summary,
    )
    .badge(format!("{}% Match", gm.match_pct))
    .keywords(&["build_guide", "pinned_stat"]);
    if !gm.matched_affixes.is_empty() {
        tip = tip.section("Matched Target Affixes", gm.matched_affixes.join(" · "));
    }
    if !gm.missing_affixes.is_empty() {
        tip = tip.section("Still Looking For", gm.missing_affixes.join(" · "));
    }
    tip
}

pub(crate) fn explain_price_filter_row(spec: &PriceFilterSpec, slot_hint: Option<&str>) -> RichTooltip {
    let mut tip = explain_modifier_line(&spec.label, None, None, None, None, slot_hint);
    let state_desc = match (spec.enabled, spec.min_value) {
        (true, Some(mv)) if mv.is_finite() && mv >= 0.0 => format!(
            "ACTIVE in Trade search (requiring **≥ {mv:.1}**). Uncheck ✓ to widen results, or edit the number & press Enter to re-price."
        ),
        (true, _) => "ACTIVE in Trade search (any roll). Uncheck ✓ to broaden results.".to_string(),
        (false, _) => "Ignored in Trade search. Click ○ (or type a minimum number) to include this mod.".to_string(),
    };
    tip = tip.section("Trade Search Filter", state_desc);
    if spec.item_value.is_finite() && spec.item_value > 0.0 {
        tip = tip.note(format!(
            "Your item rolled {:.1} — use the [[roll_floor|Roll 65%/75%/85%]] buttons below to scale all minimums together.",
            spec.item_value
        ));
    }
    tip.keywords.push("roll_floor");
    tip
}

pub(crate) fn explain_histogram_bucket(
    bucket: &PriceBucket,
    is_fair_bucket: bool,
) -> RichTooltip {
    let mut tip = RichTooltip::new(
        format!("Price Bucket: {}", bucket.label),
        "pricing",
        format!(
            "{} comparable listing(s) sit in this price band ({} via [[instant_buyout|Instant Buyout ⚡]]).",
            bucket.count, bucket.instant_count
        ),
    )
    .badge(if is_fair_bucket {
        "★ Fair Value Bucket"
    } else {
        "Market Bucket"
    })
    .keywords(&["histogram", "fair_value", "instant_buyout", "price_fixer"]);
    if is_fair_bucket {
        tip = tip.note("This green-gold bar contains the item's anti-fixer [[fair_value]].");
    }
    tip
}

pub(crate) fn explain_comp_listing(comp: &ComparableListing, rate: f64) -> RichTooltip {
    let price_txt = if comp.price_display.trim().is_empty() {
        format_price_ex(comp.price_ex, rate)
    } else {
        comp.price_display.clone()
    };
    let trade_type = if comp.is_instant {
        "[[instant_buyout|Instant Buyout ⚡]] — most reliable price signal because buyers can purchase immediately without whispers."
    } else if comp.is_afk {
        "AFK [[in_person_trade|In-Person]] seller — heavily down-weighted because the seller may not reply."
    } else {
        "Online [[in_person_trade|In-Person]] listing — requires whispering the seller."
    };
    let age_txt = if comp.age_label.trim().is_empty() {
        format_age_hours(comp.age_hours)
    } else {
        comp.age_label.trim().to_string()
    };
    let badge_txt = if age_txt.is_empty() {
        format!("Sim {}%", comp.similarity_pct)
    } else {
        format!("Sim {}% · {age_txt}", comp.similarity_pct)
    };
    let mut tip = RichTooltip::new(
        format!("Comparable Listing — {price_txt}"),
        "pricing",
        trade_type,
    )
    .badge(badge_txt)
    .keywords(&["comp_similarity", "instant_buyout", "price_fixer", "fair_value"]);

    let matched_line = match (comp.base_type.trim(), comp.summary.trim()) {
        ("", "") => None,
        (base, "") => Some(base.to_string()),
        ("", sum) => Some(sum.to_string()),
        (base, sum) => Some(format!("{base} · {sum}")),
    };
    if let Some(line) = matched_line {
        tip = tip.section("Matched Stats", line);
    }
    if let Some(reason) = comp.rejected_reason.as_deref().filter(|s| !s.trim().is_empty()) {
        tip = tip.note(format!("Excluded from Fair Value: {reason}"));
    }
    tip
}

pub(crate) fn explain_price_pill(res: &ComparisonResult, is_sell: bool) -> RichTooltip {
    let Some(p) = &res.price else {
        return RichTooltip::new(
            "Market Price Check",
            "pricing",
            "Click to pin the HUD and query live PoE 2 Trade comparables.",
        );
    };
    if p.loading {
        if p.ok && p.source == crate::price::SOURCE_OFFLINE_MODEL {
            let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
            return RichTooltip::new(
                format!("Offline Estimate: ~{fair} (Checking Live…)"),
                "pricing",
                "Instant local [[offline_estimate]] shown right away while live PoE 2 Trade2 listings load in the background.",
            )
            .badge("OFFLINE EST. · UPDATING")
            .note("Auto-updates in place once live comparables arrive. Click to pin and inspect the Price tab.")
            .keywords(&["offline_estimate", "fair_value", "price_fixer"]);
        }
        if p.ok {
            let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
            return RichTooltip::new(
                format!("Updating Live Price (was ~{fair})…"),
                "pricing",
                "Querying fresh PoE 2 Trade2 comparables with your updated search filters.",
            )
            .note("The displayed price will refresh automatically once Trade2 responds.")
            .keywords(&["fair_value", "roll_floor", "price_fixer"]);
        }
        return RichTooltip::new(
            "Fetching Market Price…",
            "pricing",
            "Searching live PoE 2 Trade comparables and running anti-fixer valuation.",
        )
        .note("Click to pin the HUD and watch live filters on the Price tab.")
        .keywords(&["fair_value", "price_fixer"]);
    }
    if !p.ok {
        return RichTooltip::new(
            "No Direct Market Match",
            "pricing",
            p.error
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("No comparable listings matched the current strict filters."),
        )
        .note("Click to open Price, uncheck 1–2 niche mods or lower Roll %, and click Retry (or Open on Trade).")
        .keywords(&["roll_floor", "same_base"]);
    }
    let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
    if p.source == crate::price::SOURCE_OFFLINE_MODEL {
        let mut tip = RichTooltip::new(
            if is_sell {
                format!("SELL! Offline Est. ~{fair}")
            } else {
                format!("Offline Model Estimate: ~{fair}")
            },
            "pricing",
            if is_sell {
                "Not an upgrade for your build, and even its conservative Quick-Sell [[offline_estimate]] clears your [[sell_callout|SELL! threshold]] — verify on Trade before vendoring."
            } else {
                "Fast local [[offline_estimate]] with [[price_spread|Q25–Q75 band]]. Click to pin and run a live Trade2 check or adjust filters."
            },
        )
        .badge(format!("OFFLINE EST. · {}%", p.confidence_pct))
        .keywords(&["offline_estimate", "fair_value", "price_spread", "confidence"]);
        if is_sell && let Some(h) = res.sell_hint.as_deref().filter(|s| !s.is_empty()) {
            tip = tip.section("Wealth Calibration", h);
        }
        if let Some(err) = p.error.as_deref().filter(|s| !s.trim().is_empty()) {
            tip = tip.note(err);
        }
        return tip;
    }
    let mut tip = RichTooltip::new(
        if is_sell {
            format!("SELL! Worth ~{fair}")
        } else {
            format!("Estimated Fair Value: ~{fair}")
        },
        "pricing",
        if is_sell {
            "Not an upgrade for your build, yet its [[fair_value]] beats your [[sell_callout|SELL! threshold]] — sell it instead of vendoring."
        } else {
            "Anti-fixer [[fair_value]] with [[price_spread|Q25–Q75 range]]. Click to pin and inspect the histogram, filters, and live comps."
        },
    )
    .badge(format!("{} {}%", p.confidence, p.confidence_pct))
    .keywords(&["fair_value", "price_spread", "confidence", "price_fixer"]);
    if is_sell && let Some(h) = res.sell_hint.as_deref().filter(|s| !s.is_empty()) {
        tip = tip.section("Wealth Calibration", h);
    }
    if let Some(w) = p.fixer_warning.as_deref().filter(|s| !s.trim().is_empty()) {
        tip = tip.note(format!("Warning: {w}"));
    }
    tip
}

pub(crate) fn explain_control(control_id: &str, detail: Option<&str>) -> RichTooltip {
    match control_id {
        "drag" => glossary_tooltip("hud_move").unwrap(),
        "scale" => {
            let mut tip = glossary_tooltip("hud_scale").unwrap();
            if let Some(d) = detail {
                tip = tip.section("Current Display Scaling", d);
            }
            tip
        }
        "vs" => glossary_tooltip("baseline_vs").unwrap(),
        "dock" => RichTooltip::new(
            "Flip HUD Dock Left ↔ Right",
            "control",
            "Snaps the overlay to the opposite side of your screen so it stays clear of Inventory (right) or Stash (left).",
        )
        .note("Clears any dragged position and saves the corner dock automatically.")
        .keywords(&["hud_move"]),
        "pin" => glossary_tooltip("hud_pin").unwrap(),
        "sync" => glossary_tooltip("hud_sync").unwrap(),
        "compact" => RichTooltip::new(
            "Compact / Detailed Mode",
            "control",
            "Shrinks the HUD down to just the Verdict, 4 Hero KPIs, and Takeaway while speed-mapping.",
        )
        .note("Click again anytime to expand full Affixes, Key Changes, and Meta Demand."),
        "close" => RichTooltip::new(
            "Hide Overlay",
            "control",
            "Hides the HUD immediately while keeping the background daemon running — Ctrl+C any item in PoE 2 to bring it right back.",
        ),
        "hist_prev" | "hist_next" => RichTooltip::new(
            "Comparison History",
            "control",
            "Step backward or forward through the last 8 items you Ctrl+C compared using their cached PoB & Trade results.",
        ),
        "equip" => RichTooltip::new(
            "Equip In Path of Building 2",
            "control",
            "Writes this item into your active PoB 2 build XML so future Ctrl+C comparisons measure against your new gear immediately.",
        )
        .note("Only updates your local PoB build file (never touches the PoE 2 game client)."),
        "tab_summary" => RichTooltip::new(
            "Summary Tab",
            "control",
            "Fast loot call: Verdict, Map/Boss/Tank impact, Q20 Potential, SELL! alert, Key Changes, Ranked Affixes & Meta Demand.",
        )
        .keywords(&["verdict_tiers", "item_potential", "meta_demand"]),
        "tab_breakdown" => RichTooltip::new(
            "Breakdown Tab",
            "control",
            "Every stat that changed: per-skill rotation DPS, defenses, resistances with overcap, all item affixes, and PoB notes.",
        )
        .keywords(&["combo_dps", "overcap"]),
        "tab_full_pob" => RichTooltip::new(
            "Full PoB Stat Sheet",
            "control",
            "Full Path of Building 2 table including unchanged stats — all 5 Max Hits, thresholds, recovery, attributes, and utility.",
        )
        .keywords(&["max_hit", "stun_threshold", "ailment_threshold"]),
        "tab_guide" => RichTooltip::new(
            "Build Archetypes, Combos & Guide",
            "build",
            "Auto-detected PoE 2 build archetype, active/missing [[skill_combo|Skill Combos]], [[weapon_set_swap]] audit, tips, and linked [[build_guide]] progress.",
        )
        .keywords(&["skill_combo", "weapon_set_swap", "build_guide"]),
        "tab_price" => RichTooltip::new(
            "Market Price & Trade Comps",
            "pricing",
            "Anti-fixer [[fair_value]], Quick-Sell/Patient spread, [[histogram]], editable modifier filters, and live comparable listings.",
        )
        .keywords(&["fair_value", "price_fixer", "roll_floor"]),
        "opt_same_base" => glossary_tooltip("same_base").unwrap(),
        "opt_instant" => RichTooltip::new(
            "Instant Buyout Only Filter",
            "pricing",
            "Searches only [[instant_buyout|Instant Buyout ⚡]] listings, excluding whisper/In-Person sellers completely.",
        )
        .note("Great when In-Person listings are full of [[price_fixer]] bait; turn off on rare niche items if few comps return.")
        .keywords(&["instant_buyout", "price_fixer"]),
        "opt_corrupted" => RichTooltip::new(
            "Match Corrupted State",
            "pricing",
            "Matches your item's exact [[corrupted]] status in Trade comparables (corrupted vs clean).",
        )
        .note("Enable when pricing corrupted items with valuable Vaal implicits or extra sockets.")
        .keywords(&["corrupted"]),
        "opt_roll" => glossary_tooltip("roll_floor").unwrap(),
        "act_reprice" => RichTooltip::new(
            "Re-query Live Trade Comps",
            "pricing",
            "Runs a fresh PoE 2 Trade search using your checked modifiers, edited ≥ min values, and option toggles.",
        )
        .note("Pressing Enter inside any ≥ min box also triggers Re-price right away."),
        "act_open_trade" => RichTooltip::new(
            "Open Search on Official Trade2",
            "pricing",
            "Opens this exact search on pathofexile.com/trade2 in your browser so you can inspect full items or whisper/buy.",
        ),
        "act_sell_strict" => {
            let mut tip = glossary_tooltip("sell_strictness").unwrap();
            if let Some(h) = detail {
                tip = tip.section("Active Calibration", h);
            }
            tip
        }
        "guide_toggle_source" => RichTooltip::new(
            "Link or Change Build Guide",
            "build",
            "Opens the in-HUD guide bar so you can paste any Maxroll, pobb.in, poe.ninja, poe2db, PoB share code, or local .xml/.build path without touching the terminal.",
        )
        .note("Automatically saves to your active character profile.")
        .keywords(&["build_guide"]),
        "guide_source_entry" => RichTooltip::new(
            "Build Guide URL, Code, or File Path",
            "control",
            "Paste a Maxroll guide/planner link, pobb.in, poe.ninja character or PoB URL, poe2db, pob.codes, raw PoB code, or local .xml/.build path, then press Enter to load.",
        )
        .note("Click Paste & Load right below to grab whatever you copied in 1 click.")
        .keywords(&["build_guide"]),
        "guide_paste_load" => RichTooltip::new(
            "Paste & Load From Clipboard",
            "build",
            "Reads your clipboard and immediately links + loads the build guide onto your active PoE 2 character profile in 1 click.",
        )
        .note("Works with Maxroll links, pobb.in, poe.ninja character URLs, raw PoB share codes, and copied .xml/.build file paths.")
        .keywords(&["build_guide"]),
        "guide_load" => RichTooltip::new(
            "Load Entered Guide Source",
            "build",
            "Saves and loads the guide URL, PoB share code, or local file path typed in the box above.",
        )
        .keywords(&["build_guide"]),
        "guide_refresh" => RichTooltip::new(
            "Refresh Linked Guide",
            "build",
            "Re-downloads or re-reads your linked [[build_guide|Linked Build Guide]] right now, bypassing the 24-hour local cache so recent author updates appear immediately.",
        )
        .keywords(&["build_guide"]),
        "guide_clear" => RichTooltip::new(
            "Unlink Build Guide",
            "control",
            "Removes the linked [[build_guide|Linked Build Guide]] and saved stage pin from your active character profile.",
        )
        .note("You can link a different guide anytime from this tab.")
        .keywords(&["build_guide"]),
        "guide_stage_auto" => RichTooltip::new(
            "Auto-Select Stage By Level",
            "build",
            "Unlocks manual stage pinning so your [[build_guide|Linked Build Guide]] automatically advances through Campaign Acts and Endgame tiers as your character levels up.",
        )
        .note("Click any stage pill beside Auto to pin a specific stage permanently across restarts.")
        .keywords(&["build_guide"]),
        "guide_preset" => {
            let mut tip = RichTooltip::new(
                "Cycle Scoring Preset",
                "control",
                "Switches how upgrade verdicts weigh damage, tankiness, and clear speed for your active character profile (Balanced → Tank → DPS → Speed).",
            )
            .section(
                "Presets",
                "Balanced = all-rounder · Tank = favors EHP, Max Hit & Resists · DPS = favors raw damage & bossing · Speed = favors Movement Speed & clear.",
            )
            .note("Saved automatically to your active build profile and immediately re-scores the current item.")
            .keywords(&["verdict_tiers", "ehp", "max_hit"]);
            if let Some(d) = detail {
                tip = tip.badge(d);
            }
            tip
        }
        "guide_notes_toggle" => RichTooltip::new(
            "Expand / Collapse Guide Notes",
            "build",
            "Shows or hides the full author notes parsed from your [[build_guide|Linked Build Guide]].",
        )
        .keywords(&["build_guide"]),
        "tab_craft" => explain_craft_tab_button(),
        "maps" => explain_maps_header_btn(false, "", 0.0, 0, 100.0),
        _ => RichTooltip::new(control_id, "control", detail.unwrap_or("HUD control.")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. POE 2 1.0 DETERMINISTIC CRAFTING & REFORGE TOOLTIPS
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_craft_tab_button() -> RichTooltip {
    RichTooltip::new(
        "Craft Tab — Deterministic Craft Inspector",
        "mechanic",
        "Shows exact [[whittling|Omen of Whittling]] targets, [[fracturing_orb]] odds, leave-one-mod-out PoB 2 removal risk, pre-lock checks, guaranteed Essences, and legal modifier pools.",
    )
    .badge("PoE 2 1.0")
    .section(
        "What It Checks",
        "Every line comes directly from PoE 2 1.0 item rules and PoB 2 simulation — deterministic rules are marked Det, while random-roll Next Moves carry explicit [[craft_weights_provenance]] badges (Cal Est. / Range Est.). Also flags [[ilvl_breakpoints]], non-3/3 [[craft_base_caps]], [[desecrated_mods]], and [[bloodmarked]] hazards.",
    )
    .note("For items with hybrid mods (like Phys% + Accuracy), press Alt+Ctrl+C in game so Whittling reads individual mod levels.")
    .keywords(&[
        "whittling",
        "fracturing_orb",
        "ilvl_breakpoints",
        "sanctification",
        "desecrated_mods",
        "craft_weights_provenance",
    ])
}

pub(crate) fn explain_craft_expand_button(expanded: bool) -> RichTooltip {
    if expanded {
        RichTooltip::new(
            "Collapse Craft Bench",
            "control",
            "Returns the Craft tab to the standard compact HUD width so it stays out of the way while mapping.",
        )
        .badge("Expanded")
        .note("Only toggles the Craft tab width — your saved HUD position and zoom scale stay untouched. Click ⤡ Compact Craft or switch tabs to collapse back to compact HUD width.")
        .keywords(&["hud_scale", "whittling"])
    } else {
        RichTooltip::new(
            "Expand Craft Bench",
            "control",
            "Widens the Craft tab in place into a 4-section workbench (searchable Mod Pool, Essences & Guarantees, 2-column Whittling & Risk Audit, and Crafting Wallet) without leaving the game.",
        )
        .badge("Compact")
        .note("Click ⤡ Compact Craft or switch tabs to collapse back to compact HUD width.")
        .keywords(&["hud_scale", "whittling", "fracturing_orb", "craft_wallet"])
    }
}

pub(crate) fn explain_whittling_target(
    title: &str,
    detail: &str,
    is_ambiguous: bool,
    has_unrevealed_desec: bool,
) -> RichTooltip {
    let clean_title = if title.trim().is_empty() {
        "Omen of Whittling Target"
    } else {
        title.trim()
    };
    let badge = if has_unrevealed_desec {
        "⚠ Highlight Desync"
    } else if is_ambiguous {
        "⚠ Press Alt+Ctrl+C"
    } else {
        "Lowest Mod iLv"
    };
    let mut tip = RichTooltip::new(
        clean_title,
        "mechanic",
        "Keep an [[whittling|Omen of Whittling]] active in your inventory before clicking a **Chaos Orb** on a Rare item. Instead of deleting a random stat, the Chaos Orb removes the unlocked stat with the **lowest mod level (i##)** so you can reroll weak stats without risking your best ones.",
    )
    .badge(badge)
    .wiki("https://www.poe2wiki.net/wiki/Omen_of_Whittling")
    .keywords(&["whittling", "mod_tier", "fracturing_orb", "desecrated_mods"]);

    if !detail.trim().is_empty() {
        tip = tip.section("What Gets Removed", detail.trim());
    }

    let watch_out = match (has_unrevealed_desec, is_ambiguous) {
        (true, true) => {
            "This item has an unrevealed [[desecrated_mods|Desecrated mod]] (which breaks PoE 2's orange Whittling highlight in game), AND at least one stat's exact i## level could not be read from plain Ctrl+C. Unveil the Desecrated mod at the Well of Souls first, then press **Alt+Ctrl+C** before spending a Chaos Orb."
        }
        (true, false) => {
            "An unrevealed [[desecrated_mods|Desecrated mod]] causes PoE 2's in-game orange Whittling highlight to point at the wrong stat. Unveil it at the Well of Souls before using a Chaos Orb."
        }
        (false, true) => {
            "One or more lines here could not be matched to an exact i## level from normal Ctrl+C (often merged hybrid stats like Phys% + Accuracy). Press **Alt+Ctrl+C** in game so this panel reads every mod's exact level before you spend a Chaos Orb."
        }
        (false, false) => {
            "Checks each stat's hidden **i## level** (shown in the Mod Risk Ladder), NOT the visual [[mod_tier|T-number]]. [[fracturing_orb|Fractured]] stats are never removed, and tied i## levels are a 50/50 coin flip. Combine with **Sinistral Erasure** ([[prefix|Prefixes]] only) or **Dextral Erasure** ([[suffix|Suffixes]] only) to protect the other side."
        }
    };
    tip.section("How It Works", watch_out)
}

pub(crate) fn explain_whittling_requires_rare(rarity_label: &str) -> RichTooltip {
    let rar = if rarity_label.trim().is_empty() {
        "non-Rare"
    } else {
        rarity_label.trim()
    };
    RichTooltip::new(
        "Omen of Whittling — Requires Rare Item",
        "mechanic",
        format!(
            "[[whittling|Omen of Whittling]] only modifies a **Chaos Orb**, and Chaos Orbs can only be used on **Rare** (yellow) items. This item is currently **{rar}**."
        ),
    )
    .badge("Needs Rare")
    .section(
        "How To Use Whittling Later",
        "Upgrade the item to Rare first (using a Regal Orb, Essence, or Alchemy). Once Rare, an active Omen of Whittling makes your next Chaos Orb replace whichever unlocked stat has the **lowest hidden mod level (i##)** instead of a random stat.",
    )
    .wiki("https://www.poe2wiki.net/wiki/Omen_of_Whittling")
    .keywords(&["whittling", "mod_tier", "fracturing_orb"])
}

pub(crate) fn explain_craft_move_goal(is_profit: bool) -> RichTooltip {
    if is_profit {
        RichTooltip::new(
            "For Profit (Resale Value − Orb Cost)",
            "pricing",
            "Ranks legal next moves by expected **market profit** (Expected Post-Craft Price − Current Price − Orb Cost) using the offline pricing model and live Alva currency rates.",
        )
        .badge("Market EV")
        .section(
            "How It Differs From My Build",
            "Values stats that OTHER builds pay for (e.g., Spell Damage, Energy Shield, Crit, Resistances) even if they are useless on your current character. Clearly flags negative-EV traps when every legal orb loses Exalts on average.",
        )
        .note("Offline pricing has ~25% uncertainty — small positive margins are marked Thin rather than guaranteed profit.")
        .keywords(&["craft_goal_profit", "craft_goal_build", "craft_wallet"])
    } else {
        RichTooltip::new(
            "For My Build (Character Upgrade / Exalt)",
            "mechanic",
            "Ranks legal next moves by how much they improve THIS item for **your current Path of Building 2 build** per Exalt spent.",
        )
        .badge("Build Upgrade")
        .section(
            "How It Scores Orbs",
            "Weights every rollable mod using your live PoB 2 DPS/EHP/Max-Hit sensitivities (75%), slot baseline (25%), and attached guide targets (+40%), then divides expected gain by orb cost. Does NOT check market resale profit.",
        )
        .note("Check the Worth-It banner above the list: on low-iLv downgrades, buying a cheap Rare or waiting for a higher-iLv base beats spending orbs.")
        .keywords(&["craft_goal_build", "craft_goal_profit", "craft_weights_provenance"])
    }
}

pub(crate) fn explain_craft_worth_banner(
    title: &str,
    detail: &str,
    badge: &str,
    is_profit_mode: bool,
) -> RichTooltip {
    let cat = if is_profit_mode { "pricing" } else { "mechanic" };
    let mut tip = RichTooltip::new(title, cat, detail).badge(badge);
    if is_profit_mode {
        tip = tip
            .section(
                "When Is Crafting Profitable?",
                "A move is marked **+EV** only when expected resale value gain exceeds the orb cost PLUS a noise buffer (the largest of 15% of current item value, 0.40 Ex, or 25% of orb cost). Otherwise it is shown as **Thin Margin** or **Negative EV**.",
            )
            .keywords(&["craft_goal_profit", "craft_goal_build", "craft_wallet"]);
    } else {
        tip = tip
            .section(
                "When Is Crafting Worth It For Your Build?",
                "High-iLv bases (iLv 75+ or hitting key tier breakpoints), near-upgrades, and items with T1–T2 keeper mods are worth rolling. Low-iLv leveling bases that are already big downgrades rarely beat buying a cheap Rare or waiting for a better base.",
            )
            .keywords(&["craft_goal_build", "craft_goal_profit", "ilvl_breakpoints"]);
    }
    tip
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_profit_craft_move(
    action: &str,
    current_ex: f64,
    current_q25_ex: f64,
    current_q75_ex: f64,
    post_ex: f64,
    cost_ex: f64,
    net_ex: f64,
    profit_prob: f64,
    upside_ex: f64,
    verdict_badge: &str,
    owned: bool,
    summary_line: &str,
    risk_note: &str,
    current_is_live: bool,
    verification_label: &str,
    ood_note: Option<&str>,
) -> RichTooltip {
    let gain_ex = post_ex - current_ex;
    let sign = if net_ex >= 0.0 { "+" } else { "-" };
    let gain_sign = if gain_ex >= 0.0 { "+" } else { "-" };
    let prob_pct = (profit_prob.clamp(0.0, 1.0) * 100.0).round() as u32;

    let headline = format!(
        "Expected net profit: **{sign}{}** (**{}%** chance this single click beats its currency cost).",
        fmt_ex_plain(net_ex.abs()),
        prob_pct,
    );

    let base_tag = if current_is_live {
        "live Trade2"
    } else {
        "offline estimate"
    };
    let math_block = format!(
        "Current item value ({base_tag}): **~{}** (typical range {}–{})\nExpected after craft: **~{}** ({gain_sign}{} value change)\nCurrency cost: **−{}**{}\nHigh-roll upside (p90): **~{}**\nMarket check: **{}**",
        fmt_ex_plain(current_ex),
        fmt_ex_plain(current_q25_ex),
        fmt_ex_plain(current_q75_ex),
        fmt_ex_plain(post_ex),
        fmt_ex_plain(gain_ex.abs()),
        fmt_ex_plain(cost_ex),
        if owned { " (owned in stash)" } else { " (live Alva rate)" },
        fmt_ex_plain(upside_ex),
        verification_label,
    );

    let mut tip = RichTooltip::new(action, "pricing", headline)
        .badge(verdict_badge)
        .section("Expected Profit Math", math_block)
        .keywords(&["craft_goal_profit", "craft_goal_build", "craft_wallet"]);

    if let Some(ood) = ood_note
        && !ood.trim().is_empty()
    {
        tip = tip.section("Live Market Check", ood.trim());
    }
    if !summary_line.trim().is_empty() {
        tip = tip.section("What Drives This Move", summary_line.trim());
    }
    if !risk_note.trim().is_empty() {
        tip = tip.section("Safety & Risk", risk_note.trim());
    }
    tip.note(
        "Estimates resale value across PoE 2 builds and cross-checks live Trade2 listings whenever a craft looks profitable or unusually high.",
    )
}

pub(crate) fn explain_fracture_odds(
    eligible: bool,
    denom: usize,
    unrevealed_trick: bool,
    detail: &str,
) -> RichTooltip {
    let pct = if denom > 0 { 100.0 / denom as f64 } else { 0.0 };
    let (title, badge, summary, note) = if !eligible {
        (
            "Fracturing Orb — Not Eligible".to_string(),
            "Blocked".to_string(),
            "A [[fracturing_orb]] requires a craftable [[rare_item|Rare item]] with at least 4 explicit modifiers and no existing Fractured modifier.".to_string(),
            "Exalt or Desecrate up to 4 explicit mods (or 3 real mods + 1 unrevealed [[desecrated_mods|Desecrated mod]]) before fracturing.".to_string(),
        )
    } else if unrevealed_trick {
        let frac_title = if denom > 0 {
            format!("Fracturing Orb — 1-in-{denom} ({pct:.1}%)")
        } else {
            "Fracturing Orb — 1-in-3 (33.3%)".to_string()
        };
        (
            frac_title,
            "★ 33.3% Trick".to_string(),
            "Unrevealed [[desecrated_mods|Desecrated mod]] counts toward the 4-mod minimum yet **cannot be fractured**, raising your odds on any target mod from 25% (1-in-4) to **33.3% (1-in-3)**.".to_string(),
            "Do NOT reveal the Desecrated mod before fracturing — unveiling it puts it in the fracture pool and drops your odds back to 25%.".to_string(),
        )
    } else if denom > 0 {
        let note_txt = if denom > 4 {
            format!(
                "Every extra modifier past 4 lowers your target odds ({denom} eligible mods = {pct:.1}% vs 25% at 4 mods). Check if [[whittling]] can strip junk safely first."
            )
        } else {
            "Once fractured, that modifier stays locked through Chaos, Annulment, Essences, and [[whittling]].".to_string()
        };
        (
            format!("Fracturing Orb — 1-in-{denom} ({pct:.1}%)"),
            format!("{pct:.1}% per mod"),
            format!(
                "Locks 1 of the **{denom}** eligible explicit modifiers at random — **{pct:.1}%** chance to hit one specific target mod ([[fracturing_orb]])."
            ),
            note_txt,
        )
    } else {
        (
            "Fracturing Orb Odds".to_string(),
            "Eligible".to_string(),
            "Permanently locks 1 random explicit modifier on a [[rare_item|Rare item]] with 4+ explicit mods so later crafting cannot remove it.".to_string(),
            "An unrevealed [[desecrated_mods|Desecrated mod]] counts toward 4 mods without being fracturable, boosting odds from 25% to 33.3%.".to_string(),
        )
    };

    let mut tip = RichTooltip::new(title, "mechanic", summary)
        .badge(badge)
        .note(note)
        .wiki("https://www.poe2wiki.net/wiki/Fracturing_Orb")
        .keywords(&["fracturing_orb", "desecrated_mods", "whittling", "rare_item"]);
    if !detail.trim().is_empty() {
        tip = tip.section("On This Item", detail.trim());
    }
    tip
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn explain_mod_risk_row(
    mod_line: &str,
    dps_pct: f64,
    ehp_pct: f64,
    max_hit: f64,
    res_uncapped: &[String],
    is_whittle_target: bool,
    is_fractured: bool,
) -> RichTooltip {
    explain_mod_risk_row_with_status(
        mod_line,
        dps_pct,
        ehp_pct,
        max_hit,
        res_uncapped,
        is_whittle_target,
        is_fractured,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_mod_risk_row_with_status(
    mod_line: &str,
    dps_pct: f64,
    ehp_pct: f64,
    max_hit: f64,
    res_uncapped: &[String],
    is_whittle_target: bool,
    is_fractured: bool,
    has_pob_delta: bool,
) -> RichTooltip {
    let dps = if dps_pct.is_finite() { dps_pct } else { 0.0 };
    let ehp = if ehp_pct.is_finite() { ehp_pct } else { 0.0 };
    let mh = if max_hit.is_finite() { max_hit } else { 0.0 };
    let high_loss = has_pob_delta
        && (!res_uncapped.is_empty() || dps <= -8.0 || ehp <= -8.0 || mh <= -500.0);
    let med_loss = has_pob_delta && (dps <= -2.0 || ehp <= -2.0 || mh <= -150.0);

    let (title, badge, summary) = if is_fractured {
        (
            "Fractured Mod — Permanently Protected",
            "LOCKED",
            "This modifier is [[fracturing_orb|Fractured]]: Chaos Orbs, Annulments, Essences, and [[whittling]] cannot delete or reroll it.",
        )
    } else if !has_pob_delta {
        if is_whittle_target {
            (
                "Whittling Target — Not Evaluated",
                "UNSIMULATED · WHITTLE TARGET",
                "[[whittling|Omen of Whittling]] targets this modifier next, but no Path of Building 2 leave-one-mod-out simulation was computed for this line.",
            )
        } else {
            (
                "Modifier Removal Risk — Not Evaluated",
                "NOT EVALUATED",
                "No Path of Building 2 leave-one-mod-out delta was computed for this modifier (for example an unrevealed mod, non-equippable base, or skipped PoB eval).",
            )
        }
    } else if is_whittle_target {
        (
            "Whittling Target — Removal Impact",
            if high_loss {
                "⚠ PROTECT · WHITTLE TARGET"
            } else if med_loss {
                "CAUTION · WHITTLE TARGET"
            } else {
                "SAFE · WHITTLE TARGET"
            },
            "PoB 2 leave-one-mod-out simulation showing what your build loses if [[whittling|Omen of Whittling]] (or Annul/Essence) deletes ONLY this modifier.",
        )
    } else {
        (
            "Modifier Removal Risk (PoB 2)",
            if high_loss {
                "PROTECT"
            } else if med_loss {
                "CAUTION"
            } else {
                "SAFE TO LOSE"
            },
            "Exact Path of Building 2 simulation of removing ONLY this single modifier from the item before you risk an Annul, Chaos, or Essence.",
        )
    };

    let impact = if !has_pob_delta {
        "Not evaluated in Path of Building 2 — do not assume 0.0% build impact without checking this stat manually.".to_string()
    } else {
        let mh_str = if mh >= 0.0 {
            format!("+{}", fmt_num(mh))
        } else {
            format!("-{}", fmt_num(mh.abs()))
        };
        let mut s = format!(
            "DPS: {}  ·  [[ehp|EHP]]: {}  ·  [[max_hit|Worst Max Hit]]: {mh_str}",
            fmt_pct(dps),
            fmt_pct(ehp)
        );
        if !res_uncapped.is_empty() {
            s.push_str(&format!(
                "\nBreaks 75% [[resistance_cap]]: **{}**",
                res_uncapped.join(", ")
            ));
        }
        s
    };

    let note = if is_fractured {
        "Safe to craft around — only a Vaal Orb or [[sanctification|Omen of Sanctification]] can lock or alter its roll."
            .to_string()
    } else if !has_pob_delta {
        if is_whittle_target {
            "Removal impact is unsimulated — double-check whether your build relies on this line before spending an [[whittling|Omen of Whittling]]."
                .to_string()
        } else {
            "Removal impact is not evaluated — verify this line manually or run a Virtual Bench PoB Diff before risking an Annul, Chaos, or Perfect Essence."
                .to_string()
        }
    } else if is_whittle_target && high_loss {
        "WARNING: [[whittling|Omen of Whittling]] hits THIS line next, and losing it hurts your build badly. Add Sinistral/Dextral Erasure or skip whittling."
            .to_string()
    } else if is_whittle_target {
        "[[whittling|Omen of Whittling]] targets this line next and your build barely misses it — clean slot to whittle for an upgrade."
            .to_string()
    } else if !res_uncapped.is_empty() {
        format!(
            "Deleting this line drops {} below your 75% [[resistance_cap]] — have a Rune or swap ready before risking it.",
            res_uncapped.join(", ")
        )
    } else if high_loss {
        "Core stat on this item — use [[crystallisation|Sinistral/Dextral Crystallisation]] or Erasure Omens to protect this half when crafting."
            .to_string()
    } else {
        "Low build impact if removed — acceptable casualty for an Annul, Chaos, or Perfect Essence."
            .to_string()
    };

    let mut tip = RichTooltip::new(title, "mechanic", summary)
        .badge(badge)
        .section("If Removed (PoB 2 Delta)", impact)
        .note(note)
        .keywords(&[
            "whittling",
            "fracturing_orb",
            "crystallisation",
            "resistance_cap",
            "max_hit",
        ]);
    if !mod_line.trim().is_empty() {
        tip = tip.section("Modifier Line", mod_line.trim());
    }
    tip
}

pub(crate) fn explain_safety_warning(title: &str, detail: &str) -> RichTooltip {
    let clean_title = if title.trim().is_empty() {
        "Crafting Safety Warning"
    } else {
        title.trim()
    };
    let clean_detail = if detail.trim().is_empty() {
        "Irreversible crafting hazard detected on this item — double-check before clicking an orb or Omen."
    } else {
        detail.trim()
    };
    let combined = format!(
        "{} {}",
        clean_title.to_ascii_lowercase(),
        clean_detail.to_ascii_lowercase()
    );

    let (why, note, wiki, kws): (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
    ) = if combined.contains("bloodmark") || combined.contains("runeforg") {
        (
            "In PoE 2 1.0, Runeforging an item that grants an active skill from a [[bloodmarked|Bloodmarked suffix]] silently deletes the granted skill with no warning popup.",
            "Do NOT Runeforge this item if you want to keep its Bloodmark skill.",
            Some("https://www.poe2wiki.net/wiki/Reforging_Bench"),
            &["bloodmarked", "sockets_runes", "sanctification"],
        )
    } else if combined.contains("desecrat") || combined.contains("unrevealed") {
        (
            "An unrevealed [[desecrated_mods|Desecrated mod]] desyncs PoE 2's orange [[whittling]] highlight so the preview can point at the wrong stat — though leaving it unrevealed does boost [[fracturing_orb]] odds to 33.3%.",
            "Reveal it at the Well of Souls before whittling; leave it unrevealed only if your next step is a Fracturing Orb.",
            Some("https://www.poe2wiki.net/wiki/Desecrated_modifier"),
            &["desecrated_mods", "whittling", "fracturing_orb", "abyssal_echoes"],
        )
    } else if combined.contains("hybrid") || combined.contains("alt+ctrl+c") {
        (
            "Normal Ctrl+C merges hybrid modifiers (such as Phys% + Accuracy or Armour% + Stun Recovery) into summed stat lines, hiding each mod's real required level from [[whittling]].",
            "Hover the item in PoE 2 and press **Alt+Ctrl+C** so the Craft tab reads exact modifier tiers and levels.",
            Some("https://www.poe2wiki.net/wiki/Omen_of_Whittling"),
            &["whittling", "mod_tier", "item_level"],
        )
    } else if combined.contains("sanctif")
        || combined.contains("corrupt")
        || combined.contains("mirror")
    {
        (
            "[[corrupted|Corrupted]], [[sanctified|Sanctified]], and Mirrored items permanently reject crafting orbs, Quality, Artificer Sockets, and [[amulet_anoint|Amulet Anoints]].",
            "Judge this item strictly on the stats already on it — no further orb crafting is possible.",
            Some("https://www.poe2wiki.net/wiki/Omen_of_Sanctification"),
            &["sanctification", "corrupted", "sanctified"],
        )
    } else if combined.contains("drop tier") {
        (
            "Unidentified Drop Tier (Tier 1–5) only trims weak mods on the initial identification roll — every orb used afterward checks [[item_level]] and [[ilvl_breakpoints]] instead ([[drop_tier_vs_mod_tier]]).",
            "Do not spend extra currency assuming Drop Tier improves Chaos or Exalt rolls.",
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            &["drop_tier_vs_mod_tier", "ilvl_breakpoints", "item_level"],
        )
    } else if combined.contains("cap")
        || combined.contains("dusk")
        || combined.contains("gloam")
        || combined.contains("penumbra")
        || combined.contains("tenebrous")
        || combined.contains("absent")
    {
        (
            "This base does not use the standard 3 Prefix / 3 Suffix layout ([[craft_base_caps]]). Planning Exalts or Essences with 3P/3S assumptions can fill the wrong side.",
            "Check open Prefix/Suffix counts against this base's true cap before slamming orbs.",
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            &["craft_base_caps", "open_affix", "prefix", "suffix"],
        )
    } else {
        (
            "PoE 2 crafting steps are permanent — verify the exact item state and active Omens in your inventory before clicking.",
            "Check the pre-lock checklist and leave-one-mod-out risk rows before spending expensive currency.",
            None,
            &["whittling", "fracturing_orb", "sanctification"],
        )
    };

    let mut tip = RichTooltip::new(clean_title, "mechanic", clean_detail)
        .badge("⚠ Craft Guard")
        .section("Why This Matters", why)
        .note(note)
        .keywords(kws);
    if let Some(url) = wiki {
        tip = tip.wiki(url);
    }
    tip
}

pub(crate) fn explain_pre_lock_item(label: &str, done: bool, detail: &str) -> RichTooltip {
    let clean_lbl = label.trim();
    let low = clean_lbl.to_ascii_lowercase();
    let title = if clean_lbl.is_empty() {
        "Pre-Lock Checklist Step".to_string()
    } else {
        format!("Pre-Lock Check: {clean_lbl}")
    };

    let (summary, wiki, kws): (&'static str, &'static str, &'static [&'static str]) =
        if low.contains("quality") || low.contains("catalyst") {
            (
                "Finish **20%** [[quality]] (Whetstones, Armourer's Scraps, or Jewelry Catalysts) BEFORE locking — [[sanctification]] and Vaal [[corrupted|Corruption]] permanently block Quality upgrades.",
                "https://www.poe2wiki.net/wiki/Quality",
                &["quality", "sanctification", "corrupted"],
            )
        } else if low.contains("socket") || low.contains("artificer") {
            (
                "Add max Artificer Sockets (1 on 1H/helm/gloves/boots, 2 on 2H/body) BEFORE locking — Artificer's Orbs cannot be used on [[corrupted]] or [[sanctified]] items.",
                "https://www.poe2wiki.net/wiki/Rune",
                &["sockets_runes", "sanctification", "corrupted"],
            )
        } else if low.contains("anoint") || low.contains("instill") {
            (
                "Apply your 3-Emotion [[amulet_anoint]] BEFORE locking — [[corrupted]] and [[sanctified]] Amulets can never be instilled with a [[notable]].",
                "https://www.poe2wiki.net/wiki/Liquid_Emotion",
                &["amulet_anoint", "notable", "sanctification"],
            )
        } else if low.contains("rune") || low.contains("soul core") {
            (
                "Slot your final [[sockets_runes|Runes or Soul Cores]] before locking the item so no socket goes to waste (and watch [[bloodmarked]] skills before Runeforging).",
                "https://www.poe2wiki.net/wiki/Rune",
                &["sockets_runes", "sanctification", "bloodmarked"],
            )
        } else {
            (
                "Complete this reversible step BEFORE using a Vaal Orb or [[sanctification|Omen of Sanctification]], which permanently locks the item.",
                "https://www.poe2wiki.net/wiki/Omen_of_Sanctification",
                &["sanctification", "corrupted", "quality", "sockets_runes"],
            )
        };

    let status_body = if !detail.trim().is_empty() {
        detail.trim().to_string()
    } else if done {
        "Completed on this item — safe on this check.".to_string()
    } else {
        "Still missing — finish this before clicking a Vaal Orb or Omen of Sanctification."
            .to_string()
    };

    RichTooltip::new(title, "mechanic", summary)
        .badge(if done {
            "✓ Ready"
        } else {
            "⚠ Do Before Locking"
        })
        .section("On This Item", status_body)
        .note(if done {
            "This check is done — confirm every other pre-lock pill is green before corrupting or sanctifying."
        } else {
            "Do NOT Vaal or Sanctify yet — once locked, you can never come back to finish this step."
        })
        .wiki(wiki)
        .keywords(kws)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_pool_entry(
    stat_line: &str,
    group: &str,
    req_ilvl: u8,
    tier_rank: u8,
    total_tiers: u8,
    pool_kind: &str,
    tags: &[String],
    blocked_by_existing: bool,
) -> RichTooltip {
    let title = if stat_line.trim().is_empty() {
        "Legal Modifier Pool Entry"
    } else {
        stat_line.trim()
    };
    let badge = if tier_rank > 0 && total_tiers > 0 {
        format!("T{tier_rank}/{total_tiers} · iLv {req_ilvl}")
    } else {
        format!("iLv {req_ilvl}")
    };

    let pk = pool_kind.to_ascii_lowercase();
    let (pool_desc, wiki, mut kws): (&'static str, &'static str, Vec<&'static str>) =
        if pk.contains("blood") {
            (
                "Rolls from the PoE 2 1.0 [[bloodmarked|Bloodmarked suffix]] pool via Bloodvials at Varric's Reforging Bench (max 1 per item).",
                "https://www.poe2wiki.net/wiki/Reforging_Bench",
                vec!["bloodmarked", "mod_tier", "ilvl_breakpoints", "whittling"],
            )
        } else if pk.contains("desec") || pk.contains("abyss") {
            (
                "Rolls from the [[desecrated_mods|Desecrated / Abyssal]] Well of Souls unveil pool (max 1 Desecrated mod per item; rerollable once with [[abyssal_echoes]]).",
                "https://www.poe2wiki.net/wiki/Desecrated_modifier",
                vec![
                    "desecrated_mods",
                    "abyssal_echoes",
                    "mod_tier",
                    "ilvl_breakpoints",
                ],
            )
        } else if pk.contains("essence") {
            (
                "Guaranteed by a matching Essence (pair Perfect/Corrupted Essences on Rares with [[crystallisation]] to control which half is removed).",
                "https://www.poe2wiki.net/wiki/Essence",
                vec!["crystallisation", "mod_tier", "ilvl_breakpoints"],
            )
        } else {
            (
                "Part of this base's legal standard modifier pool at its current [[item_level]] ([[ilvl_breakpoints]]).",
                "https://www.poe2wiki.net/wiki/Modifier",
                vec!["mod_tier", "ilvl_breakpoints", "whittling", "item_level"],
            )
        };

    let tier_lead = if tier_rank == 1 && total_tiers > 0 {
        format!("Top bracket (**T1** of {total_tiers}) requiring **iLv {req_ilvl}+**. {pool_desc}")
    } else if tier_rank > 0 && total_tiers > 0 {
        format!(
            "Modifier tier **T{tier_rank}** of {total_tiers} ([[mod_tier|T1 is best]]), requiring **iLv {req_ilvl}+**. {pool_desc}"
        )
    } else {
        format!("Requires base **iLv {req_ilvl}+**. {pool_desc}")
    };

    let mut details = Vec::new();
    if !group.trim().is_empty() {
        details.push(format!(
            "Exclusive group: {} (an item can hold at most one modifier from the same group).",
            group.trim()
        ));
    }
    let clean_tags: Vec<&str> = tags
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !clean_tags.is_empty() {
        details.push(format!("Mod tags: {}", clean_tags.join(", ")));
    }

    let note = if blocked_by_existing {
        let g = if group.trim().is_empty() {
            "this exclusive group"
        } else {
            group.trim()
        };
        format!(
            "BLOCKED RIGHT NOW: This item already has a modifier in {g}, so this line cannot roll until the existing one is removed."
        )
    } else {
        format!(
            "Can roll right now. Its required level (**iLv {req_ilvl}**) is also what [[whittling|Omen of Whittling]] checks if this mod lands on the item."
        )
    };

    if blocked_by_existing && !kws.contains(&"open_affix") {
        kws.push("open_affix");
    }

    let mut tip = RichTooltip::new(title, "modifier", tier_lead)
        .badge(badge)
        .note(note)
        .wiki(wiki)
        .keywords(&kws);
    if !details.is_empty() {
        tip = tip.section("Pool Rules", details.join("\n"));
    }
    tip
}

pub(crate) fn explain_essence_guarantee(
    name: &str,
    tier: &str,
    stat: &str,
    applies: bool,
    note: &str,
) -> RichTooltip {
    let clean_name = if name.trim().is_empty() {
        "Essence Guarantee"
    } else {
        name.trim()
    };
    let clean_tier = tier.trim();
    let tier_low = clean_tier.to_ascii_lowercase();
    let is_rare_essence = tier_low.contains("perfect") || tier_low.contains("corrupted");

    let badge = if clean_tier.is_empty() {
        if applies {
            "Usable Now".to_string()
        } else {
            "Wrong Rarity".to_string()
        }
    } else if applies {
        format!("{clean_tier} · Usable Now")
    } else {
        format!("{clean_tier} · Needs Different Rarity")
    };

    let tier_mech = if is_rare_essence {
        "Removes 1 random non-fractured modifier from a [[rare_item|Rare item]] and adds its guaranteed stat. Pair with [[crystallisation|Sinistral or Dextral Crystallisation]] to restrict removal to Prefixes only or Suffixes only."
    } else {
        "Upgrades a [[magic_item|Magic]] item into a [[rare_item|Rare]] while keeping its existing mod(s) and guaranteeing this stat."
    };

    let summary = if stat.trim().is_empty() {
        tier_mech.to_string()
    } else {
        format!("Guarantees **{}**. {tier_mech}", stat.trim())
    };

    let on_item = if !note.trim().is_empty() {
        note.trim().to_string()
    } else if applies {
        "Matches this base type and current rarity — ready to apply.".to_string()
    } else {
        "Matches this base type, but your item's current rarity does not match this Essence tier."
            .to_string()
    };

    let footer_note = if !applies {
        "Lesser, Normal, and Greater Essences upgrade Magic items to Rare; Perfect and Corrupted Essences modify existing Rares."
    } else if is_rare_essence {
        "Before clicking on a multi-mod Rare, check if [[crystallisation|Sinistral or Dextral Crystallisation]] protects your good Prefixes or Suffixes."
    } else {
        "Cannot duplicate a modifier group already present on the Magic base — check existing mods first."
    };

    RichTooltip::new(clean_name, "mechanic", summary)
        .badge(badge)
        .section("On This Item", on_item)
        .note(footer_note)
        .wiki("https://www.poe2wiki.net/wiki/Essence")
        .keywords(&["crystallisation", "rare_item", "magic_item", "prefix", "suffix"])
}

pub(crate) fn explain_base_craft_hint(hint: &crate::types::BaseCraftHint) -> RichTooltip {
    let clean_badge = hint.badge.trim();
    let title = if !clean_badge.is_empty() && hint.ilvl > 0 {
        format!("{clean_badge} — iLv {}", hint.ilvl)
    } else if !clean_badge.is_empty() {
        clean_badge.to_string()
    } else if hint.ilvl > 0 {
        format!("Base iLv Cutoff Check — iLv {}", hint.ilvl)
    } else {
        "Base iLv Cutoff Check".to_string()
    };

    let badge = if hint.worth_crafting {
        "Worth Crafting"
    } else if !hint.missed_breakpoints.is_empty() {
        "Below Top iLv"
    } else {
        "Base Info"
    };

    let summary = if !hint.headline.trim().is_empty() {
        format!(
            "{} Evaluated against PoE 2 1.0 [[ilvl_breakpoints]] and [[craft_base_caps]].",
            hint.headline.trim()
        )
    } else if hint.worth_crafting {
        format!(
            "At **iLv {}**, this base clears key PoE 2 1.0 [[ilvl_breakpoints]] for endgame crafting.",
            hint.ilvl
        )
    } else {
        format!(
            "Checked base **iLv {}** against PoE 2 1.0 [[ilvl_breakpoints]].",
            hint.ilvl
        )
    };

    let mut tip = RichTooltip::new(title, "mechanic", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Item_level")
        .keywords(&[
            "ilvl_breakpoints",
            "item_level",
            "drop_tier_vs_mod_tier",
            "craft_base_caps",
            "fracturing_orb",
        ]);

    if !hint.unlocked_highlights.is_empty() {
        let lines: Vec<String> = hint
            .unlocked_highlights
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("• {s}"))
            .collect();
        if !lines.is_empty() {
            tip = tip.section("Unlocked At This iLv", lines.join("\n"));
        }
    }
    if !hint.missed_breakpoints.is_empty() {
        let lines: Vec<String> = hint
            .missed_breakpoints
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("• {s}"))
            .collect();
        if !lines.is_empty() {
            tip = tip.section("Missed iLv Cutoffs", lines.join("\n"));
        }
    }
    if let Some(dt) = hint
        .drop_tier_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tip = tip.section(
            "Drop Tier vs iLv",
            format!("{dt} ([[drop_tier_vs_mod_tier]])"),
        );
    }

    let note = if hint.worth_crafting && hint.missed_breakpoints.is_empty() {
        "Open the Craft tab to check exact legal T1 mods, guaranteed Essences, and [[fracturing_orb]] odds."
    } else if !hint.missed_breakpoints.is_empty() {
        "Fine for cheap Essences or leveling upgrades, but save Divines and Omens for an iLv 81–82+ base that unlocks every T1 roll."
    } else {
        "Check [[ilvl_breakpoints]] and [[craft_base_caps]] before sinking expensive orbs into this base."
    };
    tip.note(note)
}

pub(crate) fn explain_summary_craft_callout(
    build_reason: Option<&str>,
    profit: Option<&crate::types::SummaryProfitSignal>,
    hint: Option<&crate::types::BaseCraftHint>,
) -> RichTooltip {
    let (title, cat, badge, summary) = match (build_reason, profit) {
        (Some(b), Some(p)) => (
            "Worth Crafting — Build & Market Profit".to_string(),
            "mechanic",
            if p.verified {
                "Build + Trade2 ✓"
            } else {
                "Build + Profit"
            },
            format!(
                "Fits your build ({b}) AND clears the market-profit craft floor ({}). Click Build → or Profit → to inspect exact moves.",
                p.summary_line
            ),
        ),
        (Some(b), None) => (
            "Worth Crafting for Your Build".to_string(),
            "build",
            "Build Craft",
            format!(
                "{b}. Open Craft → My Build to see guaranteed Essences, [[exalted_orb|Exalt]] / [[abyssal_bones|Abyssal Bone]] odds, and safe [[whittling|Whittling]] targets."
            ),
        ),
        (None, Some(p)) => (
            format!("Profitable Craft — {}", p.best_move_name),
            "pricing",
            if p.verified {
                "Trade2 Verified"
            } else {
                "Profit Est."
            },
            format!(
                "{}. Open Craft → Profit to inspect the full post-craft distribution and live Trade2 comps before clicking currency.",
                p.summary_line
            ),
        ),
        (None, None) => {
            if let Some(h) = hint {
                return explain_base_craft_hint(h);
            }
            return RichTooltip::new(
                "Crafting Callout",
                "mechanic",
                "Open the Craft tab to inspect legal mods, Essences, and expected value on this item.",
            );
        }
    };

    let mut tip = RichTooltip::new(title, cat, summary)
        .badge(badge)
        .keywords(&[
            "craft_goal_build",
            "craft_goal_profit",
            "ilvl_breakpoints",
            "fracturing_orb",
            "whittling",
        ]);

    if let Some(p) = profit {
        let ver_note = if p.verified {
            "Verified against live Trade2 substitution listings."
        } else {
            "Estimated from offline pricing model — check live Trade2 before spending Divines."
        };
        tip = tip.section(
            "Market Profit Math",
            format!("{}\n{}\n{ver_note}", p.summary_line, p.detail),
        );
    }
    if let Some(h) = hint {
        let mut base_lines = Vec::new();
        if h.ilvl > 0 {
            let slots = if h.rarity == "Normal" {
                "Normal white base".to_string()
            } else if h.rarity == "Magic" {
                format!("Magic · {}P / {}S open", h.open_prefixes, h.open_suffixes)
            } else {
                format!("{}P / {}S open", h.open_prefixes, h.open_suffixes)
            };
            base_lines.push(format!("iLv {} · {slots}", h.ilvl));
        }
        if !h.badge.trim().is_empty() && !h.headline.trim().is_empty() {
            base_lines.push(format!("{} — {}", h.badge.trim(), h.headline.trim()));
        }
        for hl in h.unlocked_highlights.iter().take(2) {
            if !hl.trim().is_empty() {
                base_lines.push(format!("• {}", hl.trim()));
            }
        }
        if !base_lines.is_empty() {
            tip = tip.section("Base & Open Slots", base_lines.join("\n"));
        }
    }
    tip
}

pub(crate) fn explain_copied_anoint(notable: &str) -> RichTooltip {
    let clean = notable.trim();
    let (title, summary) = if clean.is_empty() {
        (
            "Carried-Over Equipped Anoint".to_string(),
            "This raw Amulet has no [[amulet_anoint|Anoint / Instill]] yet, so PoB 2 copied your equipped Amulet's [[notable]] onto it for a fair comparison.".to_string(),
        )
    } else {
        (
            format!("Carried-Over Anoint: {clean}"),
            format!(
                "This raw Amulet has no [[amulet_anoint|Anoint / Instill]] yet, so PoB 2 temporarily copied **Allocates {clean}** from your equipped Amulet for a fair comparison."
            ),
        )
    };

    RichTooltip::new(title, "build", summary)
        .badge("Fair Amulet Diff")
        .section(
            "Why This Happens",
            "Anointed [[notable|Notables]] are large DPS or defense multipliers. Without carrying yours over, almost every un-anointed ground Amulet would look like a fake downgrade.",
        )
        .note("Instill this Amulet with 3 Liquid Emotions before equipping it — and always anoint BEFORE using a Vaal Orb or [[sanctification|Omen of Sanctification]].")
        .wiki("https://www.poe2wiki.net/wiki/Liquid_Emotion")
        .keywords(&["amulet_anoint", "notable", "sanctification", "corrupted"])
}

pub(crate) fn explain_reforge_ev(ev: &crate::types::ReforgeEvInfo) -> RichTooltip {
    let input = if ev.input_name.trim().is_empty() {
        "Input"
    } else {
        ev.input_name.trim()
    };
    let output = if ev.output_name.trim().is_empty() {
        "Next Tier"
    } else {
        ev.output_name.trim()
    };
    let in_ex = if ev.input_ex.is_finite() {
        ev.input_ex.max(0.0)
    } else {
        0.0
    };
    let out_ex = if ev.output_ex.is_finite() {
        ev.output_ex.max(0.0)
    } else {
        0.0
    };
    let profit = if ev.profit_ex.is_finite() {
        ev.profit_ex
    } else {
        out_ex - in_ex * 3.0
    };
    let roi = if ev.roi_pct.is_finite() {
        ev.roi_pct
    } else {
        0.0
    };
    let cost_3 = in_ex * 3.0;

    let (title, summary, note) = if ev.profitable {
        (
            format!("Reforge 3→1 Profit: {input} → {output}"),
            format!(
                "Combining 3× **{input}** at the [[reforge_3to1|Reforging Bench]] yields 1× **{output}**, netting about **+{profit:.1} Ex ({roi:+.0}%)** over selling the 3 inputs directly."
            ),
            "Zero-RNG profit: reforge in multiples of 3 before listing on Alva, watching thin buy orders on huge stacks.",
        )
    } else if profit > 0.0 {
        (
            format!("Reforge 3→1 Marginal: {input} → {output}"),
            format!(
                "Combining 3× **{input}** into 1× **{output}** at the [[reforge_3to1|Reforging Bench]] clears only **+{profit:.1} Ex ({roi:+.0}%)** — too thin below the 5% ROI fee buffer, so sell the 3 inputs directly."
            ),
            "Thin positive gain below the 5% ROI fee buffer: skip the bench and sell the 3 inputs directly on Alva.",
        )
    } else {
        (
            format!("Reforge 3→1 Loss: {input} → {output}"),
            format!(
                "Combining 3× **{input}** into 1× **{output}** at the [[reforge_3to1|Reforging Bench]] loses about **{:.1} Ex ({roi:.0}%)** — sell the inputs as-is instead.",
                profit.abs()
            ),
            "Skip reforging at current league prices: selling 3 inputs on Alva pays more than 1 upgraded tier.",
        )
    };

    RichTooltip::new(title, "pricing", summary)
        .badge(format!("{profit:+.1} Ex ({roi:+.0}%)"))
        .section(
            "3-to-1 Math (Alva Rates)",
            format!(
                "3× {input} = {cost_3:.2} Ex  vs  1× {output} = {out_ex:.2} Ex\nNet per reforge: {profit:+.2} Ex ({roi:+.1}% ROI)"
            ),
        )
        .note(note)
        .wiki("https://www.poe2wiki.net/wiki/Reforging_Bench")
        .keywords(&["reforge_3to1", "fair_value", "divine_exalt_rate"])
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. WAVE 2 TOOLTIPS (BREAKAGE, ANGE SAFETY, CRAFT MOVES, BUILD DOCTOR, QUEUE)
// ═══════════════════════════════════════════════════════════════════════════

fn fmt_ex_plain(ex: f64) -> String {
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

pub(crate) fn explain_build_breakage(rep: &crate::types::BuildBreakageReport) -> RichTooltip {
    let hard_cnt = rep
        .issues
        .iter()
        .filter(|i| i.severity.eq_ignore_ascii_case("hard"))
        .count();
    let soft_cnt = rep.issues.len().saturating_sub(hard_cnt);

    let title = if rep.has_hard_break || hard_cnt > 0 {
        "Hard Build Breakage"
    } else if !rep.issues.is_empty() {
        "Soft Build Caution"
    } else {
        "Clean Equip Audit"
    };

    let badge = if hard_cnt > 0 && soft_cnt > 0 {
        format!("{hard_cnt} Hard · {soft_cnt} Soft")
    } else if hard_cnt > 0 {
        if hard_cnt == 1 {
            "1 Hard Break".to_string()
        } else {
            format!("{hard_cnt} Hard Breaks")
        }
    } else if soft_cnt > 0 {
        if soft_cnt == 1 {
            "1 Caution".to_string()
        } else {
            format!("{soft_cnt} Cautions")
        }
    } else {
        "✓ Clean Swap".to_string()
    };

    let summary = if !rep.summary.trim().is_empty() {
        format!(
            "{} ([[build_breakage|Pre-Equip Breakage Audit]]).",
            rep.summary.trim()
        )
    } else if rep.has_hard_break || hard_cnt > 0 {
        "Equipping this item breaks at least one hard requirement ([[attributes]], [[spirit]], or active gem/gear threshold) — affected skills or gear will turn off until patched ([[build_breakage]])."
            .to_string()
    } else if !rep.issues.is_empty() {
        "This swap does not disable gems, but it breaks a safety margin such as your 75% [[resistance_cap]] or [[spirit]] headroom ([[build_breakage]])."
            .to_string()
    } else {
        "Swapping this item keeps all [[attributes]], [[spirit]] reservations, active gems, and 75% [[resistance_cap]] intact ([[build_breakage]])."
            .to_string()
    };

    let mut tip = RichTooltip::new(title, "build", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Attribute")
        .keywords(&[
            "build_breakage",
            "attributes",
            "resistance_cap",
            "spirit",
            "sockets_runes",
        ]);

    if !rep.issues.is_empty() {
        let lines: Vec<String> = rep
            .issues
            .iter()
            .map(|iss| {
                let sev = if iss.severity.eq_ignore_ascii_case("hard") {
                    "HARD"
                } else {
                    "SOFT"
                };
                let lbl = iss.label.trim();
                let det = iss.detail.trim();
                match (lbl.is_empty(), det.is_empty()) {
                    (false, false) => format!("• [{sev}] **{lbl}** — {det}"),
                    (false, true) => format!("• [{sev}] **{lbl}**"),
                    (true, false) => format!("• [{sev}] {det}"),
                    (true, true) => format!("• [{sev}] Build requirement shortfall"),
                }
            })
            .collect();
        tip = tip.section("What Breaks", lines.join("\n"));
    }

    if !rep.fixes.is_empty() {
        let lines: Vec<String> = rep
            .fixes
            .iter()
            .map(|fix| {
                let lbl = if fix.label.trim().is_empty() {
                    "Recovery option"
                } else {
                    fix.label.trim()
                };
                let cost = if !fix.estimated_ex.is_finite() || fix.estimated_ex <= 0.0 {
                    "Free / gold respec".to_string()
                } else {
                    format!("~{}", fmt_ex_plain(fix.estimated_ex))
                };
                let full_tag = if fix.solves_all { " · fixes all" } else { "" };
                let det = fix.detail.trim();
                if det.is_empty() {
                    format!("• **{lbl}** ({cost}{full_tag})")
                } else {
                    format!("• **{lbl}** ({cost}{full_tag}) — {det}")
                }
            })
            .collect();
        tip = tip.section("Cheapest Recovery Options", lines.join("\n"));
    }

    let note = if rep.has_hard_break || hard_cnt > 0 {
        "Have your [[sockets_runes|Rune / Soul Core]] swap or passive travel node respec ready before equipping or buying so skills never go dark mid-map."
    } else if !rep.issues.is_empty() {
        "Patch uncapped resistances with a cheap Resistance Rune before running high-tier Waystones."
    } else {
        "No hidden attribute, Spirit, or resist breakage detected — safe to equip right away."
    };
    tip.note(note)
}

pub(crate) fn explain_ange_safety(
    info: &crate::types::AngeSafetyInfo,
    div_rate: f64,
) -> RichTooltip {
    let div = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let floor_ex = if info.safe_floor_ex.is_finite() && info.safe_floor_ex > 0.0 {
        info.safe_floor_ex
    } else {
        0.0
    };
    let patient_ex = if info.patient_list_ex.is_finite() && info.patient_list_ex > 0.0 {
        info.patient_list_ex.max(floor_ex)
    } else {
        floor_ex
    };
    let floor_str = format_price_ex(floor_ex, div);
    let patient_str = format_price_ex(patient_ex, div);

    let title = if info.is_meta_sleeper {
        "Meta Sleeper — Ange Safe Listing"
    } else {
        "Ange / Merchant Tab Safe Listing"
    };
    let badge = if info.is_meta_sleeper {
        "★ Meta Sleeper".to_string()
    } else {
        format!("Floor {floor_str}")
    };

    let summary = if info.is_meta_sleeper {
        format!(
            "Hits a cross-build [[meta_sleeper]] roll that other archetypes pay real Divines for. Because [[ange_safe_floor|Ange Instant Buyout]] sells in seconds with zero whisper warning, start at **{patient_str}** and do not list below **{floor_str}**."
        )
    } else {
        format!(
            "[[ange_safe_floor|Ange / Merchant Tab]] buyouts sell automatically with zero whisper check. Start at **{patient_str}** (Patient List) and never undercut below **{floor_str}** (Safe Floor)."
        )
    };

    let mut tip = RichTooltip::new(title, "pricing", summary)
        .badge(badge)
        .section(
            "Anti-Snipe Listing Ladder",
            format!(
                "Start (Patient List): **{patient_str}**\nDo-Not-Cross Floor: **{floor_str}**\nStep down 10–15% every few hours if unsold instead of dumping straight to the bottom."
            ),
        )
        .keywords(&[
            "ange_safe_floor",
            "meta_sleeper",
            "instant_buyout",
            "price_fixer",
            "fair_value",
        ]);

    let clean_reasons: Vec<String> = info
        .sleeper_reasons
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| format!("• {s}"))
        .collect();
    if info.is_meta_sleeper && !clean_reasons.is_empty() {
        tip = tip.section(
            "Cross-Build Meta Sleeper Hits",
            format!(
                "{}\nValuable to another PoE 2 archetype even if this piece is a downgrade for your build ([[meta_sleeper]]).",
                clean_reasons.join("\n")
            ),
        );
    }

    if let Some(callout) = info
        .fixer_callout
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tip = tip.section(
            "Price-Fixer Bait Stripped",
            format!("{callout} ([[price_fixer]])."),
        );
    }

    let note = if info.is_meta_sleeper {
        "Do NOT vendor or drop this into a flat dump tab — confirm live Trade comps before listing."
    } else {
        "Merchant Tab buyouts give zero second chances: start at Patient List and step down toward Safe Floor."
    };
    tip.note(note)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_next_craft_move(
    action: &str,
    hit_label: &str,
    provenance: &str,
    cost_ex: f64,
    owned: bool,
    gain_note: &str,
    risk_note: &str,
) -> RichTooltip {
    let clean_action = if action.trim().is_empty() {
        "Recommended Next Craft Move"
    } else {
        action.trim()
    };
    let clean_hit = if hit_label.trim().is_empty() {
        "Check pool odds"
    } else {
        hit_label.trim()
    };
    let cost = if cost_ex.is_finite() && cost_ex > 0.0 {
        cost_ex
    } else {
        0.0
    };
    let prov_low = provenance.trim().to_ascii_lowercase();
    let (prov_short, prov_explain) = if prov_low.contains("det") {
        (
            "Deterministic",
            "**Deterministic (100%)** — exact PoE 2 rule math, zero guessed weights",
        )
    } else if prov_low.contains("cal") {
        (
            "Calibrated Est.",
            "**Calibrated Est.** — fitted empirical relative weights (~±15% band)",
        )
    } else {
        (
            "Unweighted Range",
            "**Unweighted Range** — honest min–max band because GGG keeps exact spawn weights server-side",
        )
    };

    let badge = if owned {
        format!("{prov_short} · Owned")
    } else if cost > 0.0 {
        format!("{prov_short} · ~{}", fmt_ex_plain(cost))
    } else {
        prov_short.to_string()
    };

    let cost_line = if owned && cost > 0.0 {
        format!(
            "Materials: **Owned in Stash** (~{} Alva resale value via [[craft_wallet]])",
            fmt_ex_plain(cost)
        )
    } else if owned {
        "Materials: **Owned in Stash** (ready right now via [[craft_wallet]])".to_string()
    } else if cost > 0.0 {
        format!("Estimated step cost: **~{}** at live Alva rates", fmt_ex_plain(cost))
    } else {
        "Estimated step cost: **Free / negligible**".to_string()
    };

    let summary = format!(
        "Build-upgrade score ([[craft_goal_build|For My Build]]): hit odds **{clean_hit}** ({prov_short}). {cost_line} — switch to [[craft_goal_profit|For Profit]] if you want resale EV minus orb cost."
    );

    let mut tip = RichTooltip::new(clean_action, "mechanic", summary)
        .badge(badge)
        .section(
            "Odds & Weight Provenance",
            format!("Displayed hit rate: **{clean_hit}**\nSource: {prov_explain} ([[craft_weights_provenance]])"),
        )
        .wiki("https://www.poe2wiki.net/wiki/Modifier")
        .keywords(&[
            "craft_weights_provenance",
            "craft_wallet",
            "whittling",
            "fracturing_orb",
            "crystallisation",
        ]);

    if !gain_note.trim().is_empty() {
        tip = tip.section("Expected Gain", gain_note.trim());
    }
    if !risk_note.trim().is_empty() {
        tip = tip.section("Risk & Safeguards", risk_note.trim());
    }

    let note = if owned {
        "You already have the materials recorded in your [[craft_wallet|Crafting Wallet]] — still check Opportunity Cost vs buying a finished upgrade."
    } else {
        "Compare expected crafting cost (cost ÷ hit chance) against buying a finished rare on Trade before slamming."
    };
    tip.note(note)
}

pub(crate) fn explain_wallet_mode(
    mode: &str,
    valuation: &str,
    budget_ex: Option<f64>,
    owned_count: usize,
) -> RichTooltip {
    let mode_low = mode.trim().to_ascii_lowercase();
    let val_low = valuation.trim().to_ascii_lowercase();

    let (mode_title, mode_desc) =
        if mode_low.contains("own") || mode_low.contains("stash") || mode_low.contains("ssf") {
            (
                "SSF Owned Only",
                "**SSF Owned Only** limits crafting moves to currency stacks captured automatically whenever you press Ctrl+C in stash.",
            )
        } else {
            (
                "Trade Liquid",
                "**Trade Liquid** prices every orb, Omen, Essence, and Abyssal Bone at live Alva league rates against your Ex/Div budget cap.",
            )
        };

    let val_desc = if val_low.contains("sunk") || val_low.contains("free") {
        "**Owned = Free** — treats orbs already sitting in your stash as 0 Ex outlay so you can see every craft step available without trading."
    } else {
        "**Opportunity Cost** — values owned stash orbs at what they sell for on Alva right now, stopping you from burning a 2-Divine Omen on a 40-Exalt base."
    };

    let clean_budget = budget_ex.filter(|b| b.is_finite() && *b >= 0.0);
    let badge = match (clean_budget, owned_count) {
        (Some(b), n) if b > 0.0 && n > 0 => format!("{} · {n} stacks", fmt_ex_plain(b)),
        (Some(b), _) if b > 0.0 => format!("Budget {}", fmt_ex_plain(b)),
        (_, n) if n > 0 => format!("{n} stash stacks"),
        _ => mode_title.to_string(),
    };

    let budget_line = match clean_budget {
        Some(b) if b > 0.0 => format!("Budget cap: **{}**", fmt_ex_plain(b)),
        _ => "Budget cap: **Uncapped**".to_string(),
    };
    let stash_line = if owned_count == 1 {
        "Tracked stash currency stacks: **1 stack**".to_string()
    } else {
        format!("Tracked stash currency stacks: **{owned_count} stacks**")
    };

    RichTooltip::new(
        format!("Crafting Wallet — {mode_title}"),
        "control",
        "Controls how the [[craft_wallet|2-Tier Crafting Wallet]] budgets orb, Omen, Essence, and Abyssal Bone steps without external API logins.",
    )
    .badge(badge)
    .section(
        "Active Settings",
        format!("{mode_desc}\nValuation: {val_desc}\n{budget_line}  ·  {stash_line}"),
    )
    .note("Press Ctrl+C on any currency stack in stash to refresh your tracked stack counts automatically.")
    .keywords(&["craft_wallet", "fair_value", "divine_exalt_rate"])
}

pub(crate) fn explain_doctor_finding(f: &crate::types::DoctorFinding) -> RichTooltip {
    let sev_low = f.severity.trim().to_ascii_lowercase();
    let cat_low = f.category.trim().to_ascii_lowercase();

    let (tip_cat, wiki, kws): (&'static str, Option<&'static str>, &'static [&'static str]) =
        match cat_low.as_str() {
            "defense" => (
                "defense",
                Some("https://www.poe2wiki.net/wiki/Armour"),
                &["max_hit", "ehp", "weakest_vector", "life", "energy_shield"],
            ),
            "resists" => (
                "defense",
                Some("https://www.poe2wiki.net/wiki/Resistance"),
                &[
                    "resistance_cap",
                    "overcap",
                    "chaos_resistance",
                    "resistances",
                ],
            ),
            "stun_freeze" => (
                "defense",
                Some("https://www.poe2wiki.net/wiki/Stun"),
                &[
                    "ci_stun_freeze",
                    "stun_threshold",
                    "ailment_threshold",
                    "chaos_inoculation",
                ],
            ),
            "spirit" => (
                "mechanic",
                Some("https://www.poe2wiki.net/wiki/Spirit"),
                &["spirit", "build_breakage"],
            ),
            "sockets" => (
                "mechanic",
                Some("https://www.poe2wiki.net/wiki/Rune"),
                &["sockets_runes", "quality", "resistance_cap"],
            ),
            _ => (
                "build",
                None,
                &["max_hit", "resistance_cap", "spirit", "ci_stun_freeze"],
            ),
        };

    let badge = if sev_low == "critical" {
        "✕ Critical"
    } else if sev_low == "warn" {
        "⚠ Watch"
    } else if sev_low == "good" {
        "✓ Healthy"
    } else {
        "Build Audit"
    };

    let title = if f.title.trim().is_empty() {
        "Build Doctor Check"
    } else {
        f.title.trim()
    };
    let summary = if f.detail.trim().is_empty() {
        "Live Path of Building 2 check against your active character's defenses, resistances, Spirit, and sockets."
    } else {
        f.detail.trim()
    };

    let mut tip = RichTooltip::new(title, tip_cat, summary)
        .badge(badge)
        .keywords(kws);
    if let Some(url) = wiki {
        tip = tip.wiki(url);
    }

    if let Some(fix_txt) = f
        .cheapest_fix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let cost_suffix = match f.fix_cost_ex.filter(|c| c.is_finite() && *c >= 0.0) {
            Some(c) if c > 0.0 => format!("\nEstimated cost: **~{}**", fmt_ex_plain(c)),
            Some(_) => "\nEstimated cost: **Free / gold or quest reward**".to_string(),
            None => String::new(),
        };
        tip = tip.section("Cheapest Fix", format!("{fix_txt}{cost_suffix}"));
    }

    let note = if sev_low == "critical" {
        "Fix this before pushing higher Waystone tiers — this gap is the #1 cause of sudden one-shots or stalled clears."
    } else if sev_low == "warn" {
        "High-payoff weakness to close on your next Rune swap, passive respec, or gear upgrade."
    } else {
        "This defensive layer is in healthy shape for your current level and map tier."
    };
    tip.note(note)
}

pub(crate) fn explain_upgrade_roi(u: &crate::types::UpgradeRoiItem) -> RichTooltip {
    let rank = u.rank.max(1);
    let cat_low = u.category.trim().to_ascii_lowercase();
    let (cat_lbl, mut kws): (&'static str, Vec<&'static str>) = match cat_low.as_str() {
        "anoint" => (
            "Amulet Anoint",
            vec!["amulet_anoint", "notable", "weighted_sum_trade", "max_hit"],
        ),
        "gem" => (
            "Skill Gem",
            vec!["skill_level", "combo_dps", "mana_cost", "weighted_sum_trade"],
        ),
        "rune" => (
            "Rune / Socket",
            vec!["sockets_runes", "resistance_cap", "quality", "max_hit"],
        ),
        "jewel" => (
            "Jewel Slot",
            vec!["weighted_sum_trade", "ehp", "max_hit", "ci_stun_freeze"],
        ),
        _ => (
            "Gear Slot",
            vec!["weighted_sum_trade", "build_breakage", "ehp", "max_hit"],
        ),
    };
    if !kws.contains(&"fair_value") {
        kws.push("fair_value");
    }

    let title = if u.title.trim().is_empty() {
        format!("Upgrade Lever #{rank} ({cat_lbl})")
    } else {
        u.title.trim().to_string()
    };
    let cost = if u.est_cost_ex.is_finite() && u.est_cost_ex > 0.0 {
        u.est_cost_ex
    } else {
        0.0
    };
    let cost_str = if cost > 0.0 {
        format!("~{}", fmt_ex_plain(cost))
    } else {
        "Free / minimal".to_string()
    };
    let impact = if u.impact_label.trim().is_empty() {
        "Meaningful DPS / EHP gain"
    } else {
        u.impact_label.trim()
    };

    let summary = format!(
        "Ranked **#{rank}** by power gained per Exalt spent: **{impact}** for **{cost_str}** ({cat_lbl})."
    );

    let mut body = format!("Expected gain: **{impact}**\nEstimated cost: **{cost_str}**");
    if u.roi_score.is_finite() && u.roi_score > 0.0 {
        body.push_str(&format!("\nROI score: **{:.1}**", u.roi_score));
    }
    if !u.detail.trim().is_empty() {
        body.push_str(&format!("\n{}", u.detail.trim()));
    }

    let note = if u
        .trade_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        "Click the Trade button on this row to open a pre-weighted [[weighted_sum_trade|Weighted Sum Trade2 Search]] tuned to your PoB 2 build."
    } else {
        "Apply this upgrade in game and sync your character to confirm the exact PoB 2 gain."
    };

    RichTooltip::new(title, "build", summary)
        .badge(format!("#{rank} · {cat_lbl}"))
        .section("Impact vs Cost", body)
        .section(
            "How ROI Ranking Works",
            "Weighs cheap guaranteed upgrades (missing Runes, Artificer Sockets, [[amulet_anoint|Amulet Anoints]], gem levels) alongside full gear slots so your next Exalts buy the biggest real DPS and [[max_hit]] jump.",
        )
        .note(note)
        .keywords(&kws)
}

pub(crate) fn explain_anoint_option(a: &crate::types::AnointOption) -> RichTooltip {
    let notable = if a.notable.trim().is_empty() {
        "Amulet Notable"
    } else {
        a.notable.trim()
    };
    let cost = if a.cost_ex.is_finite() && a.cost_ex > 0.0 {
        a.cost_ex
    } else {
        0.0
    };
    let cost_str = if cost > 0.0 {
        format!("~{}", fmt_ex_plain(cost))
    } else {
        "Check Alva rates".to_string()
    };

    let badge = if a.already_allocated {
        "Already On Tree".to_string()
    } else if cost > 0.0 {
        format!("~{}", fmt_ex_plain(cost))
    } else {
        "Amulet Instill".to_string()
    };

    let summary = if a.already_allocated {
        format!(
            "You already allocate **{notable}** on your passive tree — instilling it on your Amulet ([[amulet_anoint]]) does NOT stack, and only pays off if you refund those tree points afterward."
        )
    } else {
        format!(
            "Instills the [[notable|Notable]] **{notable}** directly onto your Amulet with 3 Liquid Emotions ({cost_str}), granting its full bonus without spending passive tree travel points ([[amulet_anoint]])."
        )
    };

    let mut tip = RichTooltip::new(format!("Anoint: {notable}"), "build", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Liquid_Emotion")
        .keywords(&["amulet_anoint", "notable", "sanctification", "corrupted"]);

    let recipe_parts: Vec<&str> = a
        .recipe
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !recipe_parts.is_empty() {
        tip = tip.section(
            "Liquid Emotion Recipe",
            format!("{}  (Total: **{cost_str}**)", recipe_parts.join(" + ")),
        );
    }

    if !a.stats_summary.trim().is_empty() {
        tip = tip.section("Stats Granted", a.stats_summary.trim());
    }

    let note = if !a.note.trim().is_empty() {
        format!(
            "{} Always instill BEFORE using a Vaal Orb or [[sanctification|Omen of Sanctification]].",
            a.note.trim()
        )
    } else if a.already_allocated {
        "Only anoint this if it frees multiple travel points on your tree — otherwise pick an unallocated Notable."
            .to_string()
    } else {
        "Always instill your Amulet BEFORE corrupting or using [[sanctification|Omen of Sanctification]] — locked Amulets cannot be anointed."
            .to_string()
    };
    tip.note(note)
}

pub(crate) fn explain_weighted_trade_link(link: &crate::types::SlotTradeLink) -> RichTooltip {
    let slot = link.slot.trim();
    let title = if !link.label.trim().is_empty() {
        link.label.trim().to_string()
    } else if !slot.is_empty() {
        format!("Weighted Trade2 — {slot}")
    } else {
        "Weighted Sum Trade2 Search".to_string()
    };

    let budget = if link.budget_ex.is_finite() && link.budget_ex > 0.0 {
        link.budget_ex
    } else {
        0.0
    };
    let badge = if budget > 0.0 {
        format!("Budget ≤ {}", fmt_ex_plain(budget))
    } else {
        "Weighted Sum".to_string()
    };

    let slot_phrase = if slot.is_empty() {
        "this gear slot".to_string()
    } else {
        format!("**{slot}**")
    };
    let summary = format!(
        "Opens a pre-built [[weighted_sum_trade]] for {slot_phrase} scored by your character's real Path of Building 2 DPS, [[ehp]], and [[resistances]] sensitivities instead of rigid AND filters."
    );

    let mut tip = RichTooltip::new(title, "pricing", summary)
        .badge(badge)
        .keywords(&[
            "weighted_sum_trade",
            "build_breakage",
            "fair_value",
            "instant_buyout",
        ]);

    let mut details = Vec::new();
    if !link.top_weights_summary.trim().is_empty() {
        details.push(format!("Top stat weights: {}", link.top_weights_summary.trim()));
    }
    if budget > 0.0 {
        details.push(format!("Max buyout filter: **{}**", fmt_ex_plain(budget)));
    }
    if !details.is_empty() {
        tip = tip.section("Search Weights & Cap", details.join("\n"));
    }

    tip.note("Press Ctrl+C on top Trade listings to verify exact PoB 2 stat deltas and [[build_breakage]] before buying.")
}

pub(crate) fn explain_dump_queue_button(count: usize) -> RichTooltip {
    let badge = match count {
        0 => "Empty".to_string(),
        1 => "1 Item".to_string(),
        n => format!("{n} Items"),
    };

    let body = if count == 0 {
        "No priced items queued yet this session. Ctrl+C rares from your dump tab to log their [[ange_safe_floor|Safe Ange floor]] prices here."
            .to_string()
    } else if count == 1 {
        "Tracking **1** session item with its [[ange_safe_floor|Safe Ange floor]] price. Click the row's copy button to put the exact listing price on your clipboard."
            .to_string()
    } else {
        format!(
            "Tracking **{count}** session items with their [[ange_safe_floor|Safe Ange floor]] prices. Click any row's copy button to paste exact Merchant Tab prices without re-checking Trade."
        )
    };

    RichTooltip::new(
        "Session Dump & Pricing Queue",
        "pricing",
        "Logs items you price-checked with Ctrl+C this session so you can clear a dump tab fast without underpricing [[meta_sleeper|Meta Sleepers]] in Merchant Tabs.",
    )
    .badge(badge)
    .section("Queue Status", body)
    .note("[[meta_sleeper|Meta Sleepers]] stay highlighted so you never toss a multi-Divine rare into a flat 5 Ex dump tab.")
    .keywords(&[
        "ange_safe_floor",
        "meta_sleeper",
        "instant_buyout",
        "sell_callout",
    ])
}

// ═══════════════════════════════════════════════════════════════════════════
// 7. WAVE 3 TOOLTIPS (MAPS REGEX, SESSION DIV/HR, PRECURSOR TABLETS & RELICS)
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_maps_header_btn(
    in_map: bool,
    active_zone: &str,
    div_per_hour: f64,
    maps_completed: usize,
    div_rate: f64,
) -> RichTooltip {
    let zone = active_zone.trim();
    let mut tip = RichTooltip::new(
        "Maps & Session Drawer",
        "waystone",
        "Opens the build-aware 250-char [[stash_regex|Stash & Vendor Regex]] builder, live [[map_session|Map Pace & Div/hr]] tracker, and [[precursor_tablet]] / [[sekhema_relic]] scanner.",
    )
    .badge(if in_map {
        "● In Map"
    } else if maps_completed > 0 {
        "Session Active"
    } else {
        "Endgame Suite"
    })
    .keywords(&[
        "stash_regex",
        "map_session",
        "precursor_tablet",
        "sekhema_relic",
    ]);

    if in_map || maps_completed > 0 {
        let rate_str = if div_per_hour.is_finite() && div_per_hour > 0.01 {
            if div_per_hour >= 1.0 {
                format!("{div_per_hour:.1} Div/hr")
            } else {
                let rate = if div_rate.is_finite() && div_rate > 1.0 {
                    div_rate
                } else {
                    100.0
                };
                format!("{:.0} Ex/hr", div_per_hour * rate)
            }
        } else {
            "0 Ex/hr".to_string()
        };
        let z_txt = if zone.is_empty() { "Hideout" } else { zone };
        tip = tip.section(
            "Current Session",
            format!("Zone: **{z_txt}** · Maps completed: **{maps_completed}** · Pace: **{rate_str}**"),
        );
    }

    tip.note("Zero text inputs — click chips to build your regex and paste directly into PoE 2's Ctrl+F box.")
}

pub(crate) fn explain_maps_regex_mode(mode: crate::maps::RegexMode) -> RichTooltip {
    use crate::maps::RegexMode;
    match mode {
        RegexMode::Waystones => RichTooltip::new(
            "Waystone Stash Regex",
            "waystone",
            "Builds a 250-char [[stash_regex]] that hides Waystones with your build's lethal brick mods and highlights high-juice Pack Size, Quantity, Rarity, and Rare Monster maps.",
        )
        .badge("Build-Seeded")
        .section(
            "Auto-Seeding",
            "Reads your PoB 2 defenses (Armour, Evasion, ES/CI, Regen, Leech, Block, Overcap, Chaos Res) plus your config danger_mods to pre-select personal bricks.",
        )
        .note("Paste into your Waystone stash tab with Ctrl+F to roll a full quad tab in seconds.")
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["stash_regex", "waystone", "resistance_cap"]),
        RegexMode::PrecursorTablets => RichTooltip::new(
            "Precursor Tablet Regex",
            "waystone",
            "Highlights top [[precursor_tablet|Precursor Tablets]] (Quantity, Rarity, Pack Size, Rare Monsters, Breach, Delirium, Ritual, Expedition) while excluding hazard ground mods.",
        )
        .badge("Atlas Towers")
        .note("Great for pulling your best Tower tablets out of a dump tab before juicing an Atlas cluster.")
        .wiki("https://www.poe2wiki.net/wiki/Precursor_Tablet")
        .keywords(&["stash_regex", "precursor_tablet", "reforge_3to1"]),
        RegexMode::SekhemaRelics => RichTooltip::new(
            "Sekhema Relic Regex",
            "waystone",
            "Highlights high-value [[sekhema_relic|Trial of the Sekhemas Relics]] (Honour Resistance, Merchant Choices, Boss Damage, Relic Quantity, Movement Speed) and hides filler.",
        )
        .badge("Trial Altar")
        .note("Use after a Trial run to separate keeper Relics from 3:1 Reforge fodder fast.")
        .wiki("https://www.poe2wiki.net/wiki/Relic")
        .keywords(&["stash_regex", "sekhema_relic", "reforge_3to1"]),
        RegexMode::VendorGear => RichTooltip::new(
            "Town Vendor & Dump Gear Regex",
            "waystone",
            "Highlights useful Town Vendor and dump-tab gear: Movement Speed boots, +Skill Level weapons/amulets, Spirit, Life/ES, and salvageable Sockets & Quality.",
        )
        .badge("1-Click Vendor Check")
        .section(
            "Archetype Aware",
            "Automatically seeds your build's weapon class and defense layer (Life vs ES), plus Socket/Quality salvage chips during leveling.",
        )
        .note("Paste once into every Act vendor window after leveling up — vendors refresh every level.")
        .keywords(&["stash_regex", "move_speed", "skill_level", "spirit"]),
    }
}

pub(crate) fn explain_maps_regex_chip(
    rule: &crate::maps::RegexRule,
    selected: bool,
    dropped: bool,
) -> RichTooltip {
    let state_badge = if dropped {
        "Dropped (250ch Cap)"
    } else if selected && rule.exclude {
        "Blocking Brick"
    } else if selected {
        "Highlighting"
    } else if rule.exclude {
        "Click To Block"
    } else {
        "Click To Match"
    };

    let mut tip = RichTooltip::new(rule.label, "waystone", rule.plain_tip)
        .badge(state_badge)
        .section(
            "Compiled Pattern",
            format!(
                "{} fragment: **{}** (priority {})",
                if rule.exclude { "Exclusion (!)" } else { "Include" },
                rule.pattern,
                rule.priority
            ),
        )
        .keywords(&["stash_regex", "waystone"]);

    if dropped {
        tip = tip.note(
            "This chip is selected, but higher-priority bricks used up the 250-byte PoE 2 search box first. Uncheck a lower-value chip to make room.",
        );
    } else if rule.exclude {
        tip = tip.note("Any item matching this fragment stays dimmed out in your stash tab.");
    } else {
        tip = tip.note("Items matching this fragment glow bright in your stash or vendor window.");
    }
    tip
}

pub(crate) fn explain_maps_regex_budget(
    byte_len: usize,
    max_len: usize,
    dropped_count: usize,
) -> RichTooltip {
    let remaining = max_len.saturating_sub(byte_len);
    let badge = if dropped_count > 0 {
        format!("{dropped_count} Dropped")
    } else {
        format!("{byte_len} / {max_len} ch")
    };
    let summary = format!(
        "Path of Exile 2's stash and vendor Ctrl+F box truncates anything past **{max_len} bytes**. Current query uses **{byte_len}** bytes ({remaining} remaining)."
    );
    let mut tip = RichTooltip::new("PoE 2 250-Character Search Cap", "waystone", summary)
        .badge(badge)
        .keywords(&["stash_regex"]);
    if dropped_count > 0 {
        tip = tip.section(
            "Priority Packing Active",
            format!(
                "{dropped_count} lower-priority chip(s) were skipped automatically so your top build bricks always fit cleanly inside the 250-byte limit."
            ),
        );
    }
    tip.note("Exclusions (bricks) pack ahead of positive juice filters whenever space gets tight.")
}

pub(crate) fn explain_maps_session_kpi(
    kpi: &str,
    snap: &crate::maps::MapSessionSnapshot,
) -> RichTooltip {
    let rate = if snap.divine_exalt_rate.is_finite() && snap.divine_exalt_rate > 1.0 {
        snap.divine_exalt_rate
    } else {
        100.0
    };
    match kpi {
        "MAPS/HR" => RichTooltip::new(
            "Maps Completed Per Hour",
            "waystone",
            format!(
                "Completed **{}** map(s) this session across {:.1} minutes of tracked play ([[map_session]]).",
                snap.maps_completed,
                (snap.total_map_secs + snap.total_hideout_secs) as f64 / 60.0
            ),
        )
        .badge(if snap.maps_per_hour > 0.0 {
            format!("{:.1}/hr", snap.maps_per_hour)
        } else {
            "Waiting".to_string()
        })
        .section(
            "How Runs Count",
            "Counts every combat map run lasting at least 15 seconds. Quick hideout dumps under 90 seconds resume the same map instead of splitting it.",
        )
        .keywords(&["map_session", "mapping_axis"]),
        "AVG TIME" => RichTooltip::new(
            "Average Map Clear Time",
            "waystone",
            format!(
                "Average combat time per completed map, excluding hideout downtime (currently **{:.0}%** of session spent in Hideout/Town).",
                snap.hideout_pct.clamp(0.0, 100.0)
            ),
        )
        .badge(format!("HO {:.0}%", snap.hideout_pct.clamp(0.0, 100.0)))
        .note("Cutting Hideout time between maps raises real Div/hr faster than most small DPS upgrades.")
        .keywords(&["map_session", "mapping_axis"]),
        "DIV/HR" => RichTooltip::new(
            "Session Loot Pace (Div/hr)",
            "pricing",
            format!(
                "Estimated **{}** total loot logged from **{}** Ctrl+C valued drop(s) at **1 Div ≈ {:.0} Ex** ([[map_session]]).",
                format_price_ex(snap.gross_ex, rate),
                snap.drops_logged,
                rate.round()
            ),
        )
        .badge(format!("{} drops", snap.drops_logged))
        .section(
            "Passive Ctrl+C Tracking",
            "Every time you press Ctrl+C on an item valued at 1 Exalt or higher, it logs once into this session (re-copying the same item within 3 minutes is ignored).",
        )
        .keywords(&["map_session", "divine_exalt_rate", "fair_value"]),
        _ => RichTooltip::new(
            "Session Deaths",
            "defense",
            format!(
                "Total player deaths parsed from Client.txt this session (**{}**). Each completed map row marks deaths with a red ✕ rail.",
                snap.deaths
            ),
        )
        .badge(if snap.deaths == 0 {
            "Deathless".to_string()
        } else {
            format!("{} Deaths", snap.deaths)
        })
        .note("Repeated deaths in maps usually point to a low [[max_hit]] or an unchecked Waystone brick mod.")
        .keywords(&["map_session", "max_hit", "waystone"]),
    }
}

pub(crate) fn explain_tablet_relic_report(
    rep: &crate::maps::TabletRelicReport,
    div_rate: f64,
) -> RichTooltip {
    let is_tablet = rep.kind == crate::maps::TabletRelicKind::PrecursorTablet;
    let concept = if is_tablet {
        "precursor_tablet"
    } else {
        "sekhema_relic"
    };
    let wiki = if is_tablet {
        "https://www.poe2wiki.net/wiki/Precursor_Tablet"
    } else {
        "https://www.poe2wiki.net/wiki/Relic"
    };

    let mut tip = RichTooltip::new(
        format!("{} ({}-Tier)", rep.name, rep.tier),
        "waystone",
        format!("{} ([[{concept}]]).", rep.plain_summary.trim_end_matches('.')),
    )
    .badge(format!("{} · {}/100", rep.verdict, rep.juice_score))
    .wiki(wiki)
    .keywords(&[concept, "reforge_3to1", "fair_value"]);

    if !rep.synergies.is_empty() {
        let lines: Vec<String> = rep.synergies.iter().map(|s| format!("• {s}")).collect();
        tip = tip.section("Detected Synergies", lines.join("\n"));
    }
    if let Some(ex) = rep.economy_price_ex.filter(|v| v.is_finite() && *v > 0.0) {
        let rate = if div_rate.is_finite() && div_rate > 1.0 {
            div_rate
        } else {
            100.0
        };
        tip = tip.section(
            "League Market Quote",
            format!("~**{}** from cached economy rates.", format_price_ex(ex, rate)),
        );
    }

    let note = if rep.verdict.contains("REFORGE") {
        "Low endgame value — combine 3 of these at the [[reforge_3to1|Reforging Bench]] to roll a fresh one."
    } else if rep.verdict.contains("JUICE") {
        "Top-tier roll — save this for a high-reach Atlas Tower cluster or Floor 4 Sekhema run."
    } else {
        "Solid usable roll — run it yourself or price-check comparable rolls before listing."
    };
    tip.note(note)
}

pub(crate) fn explain_tablet_relic_mod(m: &crate::maps::TabletRelicModScore) -> RichTooltip {
    let title = if m.tag.trim().is_empty() {
        "Scored Modifier"
    } else {
        m.tag.trim()
    };
    let summary = if m.note.trim().is_empty() {
        m.text.clone()
    } else {
        m.note.clone()
    };
    RichTooltip::new(title, "waystone", summary)
        .badge(format!("{}-Tier · {} pts", m.tier, m.points))
        .section("Modifier Text", &m.text)
        .keywords(&["precursor_tablet", "sekhema_relic", "reforge_3to1"])
}

// ═══════════════════════════════════════════════════════════════════════════
// Craft M3 Dynamic Tooltips (Plan & Risk, 10k MC, Craft-vs-Buy, Virtual Bench)
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_craft_target_chip(
    label: &str,
    slot_code: &str,
    min_tier: u8,
    min_ilvl: u8,
    active: bool,
) -> RichTooltip {
    let tier_txt = match min_tier {
        1 => "T1 only".to_string(),
        n if n > 1 => format!("T{n}+"),
        _ => "Any tier".to_string(),
    };
    let summary = if active {
        format!(
            "Target modifier for the [[craft_mdp_plan|Multi-Step Craft Plan]] (**{tier_txt}**, required mod iLv **{min_ilvl}+**). Click the tier badge to cycle T1 / T2+ / T3+, or click × to remove."
        )
    } else {
        format!(
            "Click to add **{label}** ({slot_code}, {tier_txt}) as a crafting target (up to 4 targets)."
        )
    };
    RichTooltip::new(label, "modifier", summary)
        .badge(format!("{slot_code} · {tier_txt}"))
        .keywords(&["craft_mdp_plan", "mod_tier", "ilvl_breakpoints"])
}

pub(crate) fn explain_craft_solve_mode(mode: crate::craft::SolveMode) -> RichTooltip {
    match mode {
        crate::craft::SolveMode::MinExpectedCost => RichTooltip::new(
            "Min Expected Cost (EV)",
            "control",
            "Finds the legal PoE 2 1.0 crafting path with the lowest average Exalt spend, including restarting on a fresh base when salvaging a bad roll costs more.",
        )
        .badge("Lowest Avg Cost")
        .keywords(&["craft_mdp_plan", "mc_percentiles", "craft_weights_provenance"]),
        crate::craft::SolveMode::MaxBudgetSurvival => RichTooltip::new(
            "Max Budget Survival %",
            "control",
            "Maximizes the probability of finishing inside your [[craft_wallet|Wallet]] Exalt/Divine budget cap instead of chasing a volatile average.",
        )
        .badge("Fixed Budget")
        .keywords(&["budget_survival_dp", "mc_percentiles", "craft_wallet"]),
        crate::craft::SolveMode::SsfOwnedOnly => RichTooltip::new(
            "SSF Owned-Only Plan",
            "control",
            "Restricts every crafting step strictly to currency, Omen, Essence, and Bone stacks tracked in your [[craft_wallet|Crafting Wallet]] — zero trade purchases assumed.",
        )
        .badge("Zero Trade")
        .keywords(&["craft_wallet", "craft_mdp_plan", "mc_percentiles"]),
    }
}

pub(crate) fn explain_craft_mc_bar(
    mc: &crate::craft::McVerificationReport,
    budget_ex: f64,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let mut body = format!(
        "Lucky (p10): **{}**  ·  Typical (p50): **{}**\nAverage (mean): **{}**  ·  Unlucky (p90): **{}**\nFinished across {} concrete trials: **{:.1}%**",
        format_price_ex(mc.p10_ex, rate),
        format_price_ex(mc.p50_ex, rate),
        format_price_ex(mc.mean_ex, rate),
        format_price_ex(mc.p90_ex, rate),
        mc.trials,
        (mc.success_rate * 100.0).clamp(0.0, 100.0),
    );
    if budget_ex.is_finite() && budget_ex > 0.0 {
        body.push_str(&format!(
            "\nChance to finish within **{}** budget: **{:.1}%**",
            format_price_ex(budget_ex, rate),
            (mc.prob_within_budget * 100.0).clamp(0.0, 100.0),
        ));
    }
    let mut tip = RichTooltip::new(
        "10,000-Trial Concrete Cost Spread",
        "mechanic",
        "Simulated directly against PoE 2's concrete modifier pool, required mod iLvls, dynamic element blockers, and real Fracturing/Whittling rules.",
    )
    .badge(format!("p50 {}", format_price_ex(mc.p50_ex, rate)))
    .section("Simulated Percentiles", body)
    .keywords(&[
        "mc_percentiles",
        "craft_mdp_plan",
        "budget_survival_dp",
        "craft_weights_provenance",
    ]);
    if let Some(ref w) = mc.gap_warning {
        tip = tip.note(w.clone());
    } else {
        tip = tip.note(
            "Bring closer to p75–p90 than p50 if you want a high chance of finishing without running out of currency.",
        );
    }
    tip
}

pub(crate) fn explain_craft_recipe_step(
    step: &crate::craft::CraftRecipeStep,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let hit_txt = if let Some((lo, hi)) = step.hit_prob_range {
        format!(
            "{:.0}–{:.0}%",
            (lo * 100.0).clamp(0.0, 100.0),
            (hi * 100.0).clamp(0.0, 100.0)
        )
    } else {
        format!("{:.0}%", (step.hit_prob * 100.0).clamp(0.0, 100.0))
    };
    let summary = if step.plain_tip.trim().is_empty() {
        format!(
            "Step {} — **{}** (~{}, hit odds **{}**).",
            step.step_num,
            step.action_label,
            format_price_ex(step.cost_ex, rate),
            hit_txt,
        )
    } else {
        step.plain_tip.trim().to_string()
    };
    let branches = format!(
        "On Hit: {}\nOn Miss: {}\nStash: {}",
        step.on_hit_summary, step.on_miss_summary, step.wallet_owned_note
    );
    RichTooltip::new(
        format!("Step {}: {}", step.step_num, step.action_label),
        "mechanic",
        summary,
    )
    .badge(format!("{hit_txt} · {}", format_price_ex(step.cost_ex, rate)))
    .section("Branches & Materials", branches)
    .keywords(&[
        "craft_mdp_plan",
        "craft_weights_provenance",
        "craft_wallet",
        "whittling",
        "fracturing_orb",
    ])
}

pub(crate) fn explain_craft_vs_buy(
    verdict: &crate::craft::CraftVsBuyVerdict,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    match verdict {
        crate::craft::CraftVsBuyVerdict::CraftWins {
            expected_craft_ex,
            market_buy_ex,
            savings_ex,
            summary,
        } => RichTooltip::new("Craft Wins vs. Market", "pricing", summary.clone())
            .badge(format!("Save ~{}", format_price_ex(*savings_ex, rate)))
            .section(
                "Comparison",
                format!(
                    "Expected Craft: **{}**\nMarket Estimate: **{}**",
                    format_price_ex(*expected_craft_ex, rate),
                    format_price_ex(*market_buy_ex, rate),
                ),
            )
            .note("Click Buy Similar to verify current instant-buyout listings on Trade2 before starting.")
            .keywords(&["craft_vs_buy_trade", "mc_percentiles"]),
        crate::craft::CraftVsBuyVerdict::BuyInstead {
            expected_craft_ex,
            market_buy_ex,
            extra_cost_ex,
            summary,
        } => RichTooltip::new("Buy Instead of Crafting", "pricing", summary.clone())
            .badge(format!("+{} to craft", format_price_ex(*extra_cost_ex, rate)))
            .section(
                "Comparison",
                format!(
                    "Expected Craft: **{}**\nMarket Estimate: **{}**",
                    format_price_ex(*expected_craft_ex, rate),
                    format_price_ex(*market_buy_ex, rate),
                ),
            )
            .note("Click Buy Similar to open live Trade2 instant-buyout matches for these exact target mods.")
            .keywords(&["craft_vs_buy_trade", "mc_percentiles"]),
        crate::craft::CraftVsBuyVerdict::CloseCall {
            expected_craft_ex,
            market_buy_ex,
            summary,
        } => RichTooltip::new("Craft vs. Buy — Close Call", "pricing", summary.clone())
            .badge("Close Call")
            .section(
                "Comparison",
                format!(
                    "Expected Craft: **{}**\nMarket Estimate: **{}**",
                    format_price_ex(*expected_craft_ex, rate),
                    format_price_ex(*market_buy_ex, rate),
                ),
            )
            .keywords(&["craft_vs_buy_trade", "mc_percentiles"]),
        crate::craft::CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex,
            reason,
        } => RichTooltip::new("Check Live Trade2 Before Crafting", "pricing", reason.clone())
            .badge(format!("Est {}", format_price_ex(*expected_craft_ex, rate)))
            .note("Click Buy Similar to search live PoE 2 Trade2 instant buyouts using these target mods' official stat hashes.")
            .keywords(&["craft_vs_buy_trade", "mc_percentiles"]),
    }
}

pub(crate) fn explain_virtual_bench_orb(
    name: &str,
    cost_ex: f64,
    detail: &str,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    RichTooltip::new(name, "control", detail)
        .badge(format!("~{}", format_price_ex(cost_ex, rate)))
        .note("Simulated only — spends zero currency in game. Use Undo or Reset at any time.")
        .keywords(&["virtual_craft_bench", "whittling", "fracturing_orb"])
}

pub(crate) fn explain_virtual_bench_omen(name: &str, active: bool, detail: &str) -> RichTooltip {
    RichTooltip::new(name, "control", detail)
        .badge(if active { "Active" } else { "Off" })
        .note("Toggle Omens on before clicking Exalt, Chaos, Annul, or Abyssal Bone on the Virtual Bench.")
        .keywords(&[
            "virtual_craft_bench",
            "whittling",
            "crystallisation",
            "abyssal_echoes",
        ])
}

pub(crate) fn explain_compact_plan_tracker(
    tracker_line: &str,
    outcome_note: Option<&str>,
) -> RichTooltip {
    let mut tip = RichTooltip::new(
        "Pinned Craft Plan Tracker",
        "mechanic",
        "Tracks your pinned [[craft_mdp_plan|Multi-Step Craft Plan]] directly in Compact Craft. Re-copying the item with Ctrl+C after each orb automatically diffs added/removed mods and highlights the next step.",
    )
    .badge("Click to Open Bench")
    .section("Current Step", tracker_line)
    .keywords(&["craft_mdp_plan", "mc_percentiles", "craft_wallet"]);
    if let Some(note) = outcome_note.filter(|s| !s.trim().is_empty()) {
        tip = tip.note(note.trim());
    }
    tip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glossary_entry_has_unique_key_valid_links_clean_prose_and_valid_wiki_urls() {
        let mut seen = std::collections::HashSet::new();
        for entry in GLOSSARY {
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
                    url.starts_with("https://www.poe2wiki.net/wiki/")
                        && !url.contains("..")
                        && !url.chars().any(char::is_whitespace),
                    "invalid wiki URL on {}: {url}",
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
                let parsed = parse_rich_text(txt, "#e6cc80", "#8c682b");
                assert!(
                    !parsed.plain_text.contains("**"),
                    "unclosed bold marker on '{}': {}",
                    entry.key,
                    parsed.plain_text
                );
                for raw_key in extract_inline_keys(txt) {
                    assert!(
                        canonical_glossary_key(raw_key).is_some(),
                        "broken inline link [[{raw_key}]] inside glossary entry '{}'",
                        entry.key
                    );
                }
            }
        }
        assert!(GLOSSARY.len() >= 65, "expected rich glossary, got {}", GLOSSARY.len());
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

        let stun = explain_modifier_line("+9 to Stun Threshold", Some("SUF"), None, None, None, None);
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
            "Stack: 10×",
            "Area Lv 79",
            "Rarity +80%",
            "Pack +25%",
            "Drop +120%",
        ] {
            let t = explain_prop_chip(chip);
            assert!(!t.summary.is_empty(), "{chip}");
            assert!(!t.summary.contains('`'), "{chip}");
        }
        for slot in ["HELMET", "BODY ARMOUR", "BOOTS", "GLOVES", "BELT", "RING 1", "AMULET", "WEAPON 1", "WEAPON 2", "T15 WAYSTONE"] {
            let t = explain_slot_badge(slot);
            assert!(!t.summary.is_empty(), "{slot}");
        }
        for sec in ["KEY CHANGES", "AFFIXES  ·  BY IMPORTANCE", "SKILLS & COMBO DPS", "DEFENSES, RESISTS & KEY STATS", "PRICE DISTRIBUTION", "SEARCH CRITERIA", "TOP COMPARABLE LISTINGS", "DETECTED ARCHETYPE & COMBOS", "SKILL COMBO MATRIX", "WEAPON SET 1 ↔ SET 2"] {
            let t = explain_section_header(sec);
            assert!(!t.summary.is_empty(), "{sec}");
        }
        for col in ["Metric", "Now", "New", "Change"] {
            let t = explain_table_column(col);
            assert!(!t.summary.is_empty(), "{col}");
        }
        for ctl in [
            "drag", "scale", "vs", "dock", "pin", "sync", "compact", "close", "hist_prev",
            "hist_next", "equip", "tab_summary", "tab_breakdown", "tab_full_pob", "tab_guide",
            "tab_price", "tab_craft", "opt_same_base", "opt_instant", "opt_corrupted", "opt_roll",
            "act_reprice", "act_open_trade", "act_sell_strict", "guide_toggle_source",
            "guide_source_entry", "guide_paste_load", "guide_load", "guide_refresh", "guide_clear",
            "guide_stage_auto", "guide_preset", "guide_notes_toggle",
        ] {
            let t = explain_control(ctl, Some("1920×1080 · Auto 1.00×"));
            assert!(!t.summary.is_empty(), "{ctl}");
            assert!(!t.summary.contains('`'), "{ctl}");
        }
        assert_eq!(
            explain_section_header("GUIDE NOTES (4)").title,
            "Build Guide Notes"
        );
    }

    #[test]
    fn every_glossary_label_resolves_for_cycle_filtering_and_no_shadowing() {
        for e in GLOSSARY {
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
            explain_modifier_line("Damage Penetrates 15% Fire Resistance", None, None, None, None, Some("Weapon 1")).title,
            "Resistance Penetration"
        );
        assert_eq!(
            explain_modifier_line("Inflict Fire Exposure on Hit, lowering Fire Resistance by 20%", None, None, None, None, Some("Gloves")).title,
            "Elemental Exposure"
        );
        assert_eq!(
            explain_modifier_line("Regenerate 1.5% of Maximum Life per second", None, None, None, None, Some("Belt")).title,
            "Life Regeneration"
        );
        assert_eq!(
            explain_modifier_line("Recover 2% of Maximum Life on Kill", None, None, None, None, Some("Ring 1")).title,
            "Life / Mana on Hit or Kill"
        );
        assert_eq!(
            explain_modifier_line("Gain 15 Life per Enemy Killed", None, None, None, None, Some("Ring 1")).title,
            "Life / Mana on Hit or Kill"
        );
        assert_eq!(
            explain_modifier_line("Break 30% increased Armour", None, None, None, None, Some("Weapon 1")).title,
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
            assert_ne!(t.title, "Item Modifier", "synthetic filter '{synthetic}' fell back");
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
            source: "poe2scout".into(),
            comp_count: 0,
            confidence: String::new(),
            confidence_pct: 0,
            ..Default::default()
        };
        let src_tip = explain_price_kpi("SOURCE", &index_quote);
        assert!(!src_tip.title.contains(" 0%"), "{}", src_tip.title);
        assert!(
            !src_tip.sections.iter().any(|s| s.body.contains("0 unique sellers")),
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
                source: crate::price::SOURCE_OFFLINE_MODEL.into(),
                divine_ex_rate: 100.0,
                quick_sell_ex: 80.0,
                fair_ex: 140.0,
                patient_ex: 240.0,
                confidence: "LOW".into(),
                confidence_pct: 32,
                ..Default::default()
            }),
            ..Default::default()
        };
        let stage0_tip = explain_price_pill(&stage0_res, false);
        assert!(stage0_tip.title.contains("Checking Live"), "{}", stage0_tip.title);
        let offline_kpi_tip =
            explain_price_kpi("CONFIDENCE", stage0_res.price.as_ref().unwrap());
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
    ];

    fn assert_clean_tooltip(label: &str, tip: &RichTooltip) {
        assert!(!tip.title.trim().is_empty(), "{label}: empty title");
        assert!(!tip.summary.trim().is_empty(), "{label}: empty summary");

        let mut texts: Vec<&str> = vec![tip.title.as_str(), tip.summary.as_str()];
        for sec in &tip.sections {
            assert!(!sec.heading.trim().is_empty(), "{label}: empty section heading");
            assert!(!sec.body.trim().is_empty(), "{label}: empty section body");
            texts.push(sec.heading.as_str());
            texts.push(sec.body.as_str());
        }
        if let Some(n) = tip.note.as_deref() {
            texts.push(n);
        }
        if let Some(url) = tip.wiki_url {
            assert!(
                url.starts_with("https://www.poe2wiki.net/wiki/")
                    && !url.contains("..")
                    && !url.chars().any(char::is_whitespace),
                "{label}: invalid wiki URL {url}"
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
            (
                "whittle_both",
                explain_whittling_target("", "", true, true),
            ),
            (
                "fracture_blocked",
                explain_fracture_odds(false, 3, false, "Only 3 explicit mods — needs 4+."),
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
                explain_mod_risk_row("+140 to maximum Life", -12.4, -18.0, -900.0, &[], false, true),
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
                    "Do NOT Runeforge this item — Runeforging silently deletes Bloodmark-granted skills!",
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
                explain_pre_lock_item("Quality 20%", false, "Currently Q8 — add 12 Whetstones."),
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
                    headline: "iLv 82 Siphoning Wand — unlocks +5 Spell Skills".to_string(),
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
                    headline: "iLv 80 Boots — 2 iLv short of 35% Move Speed".to_string(),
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
        assert!(!craft_tab.sections[0].body.contains("no guessed spawn weights"));
        assert!(craft_tab.sections[0].body.contains("craft_weights_provenance"));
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
                            kind: "attr".to_string(),
                            severity: "hard".to_string(),
                            label: "Strength -18".to_string(),
                            detail: "Disables Level 19 Hammer of the Gods (requires 172 STR).".to_string(),
                        },
                        BreakageIssue {
                            kind: "resist".to_string(),
                            severity: "soft".to_string(),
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
                            "5 fake/lowball listings stripped — real Instant floor: 1.4 Div"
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
                    severity: "critical".to_string(),
                    category: "stun_freeze".to_string(),
                    title: "CI 1-Life Stun & Freeze Vulnerability".to_string(),
                    detail: "Chaos Inoculation sets Life to 1 with no ES-to-Stun conversion allocated.".to_string(),
                    cheapest_fix: Some("Anoint Icebreaker or slot Thawing + Stun Charms".to_string()),
                    fix_cost_ex: Some(24.0),
                }),
            ),
            (
                "doctor_warn_resists",
                explain_doctor_finding(&DoctorFinding {
                    severity: "warn".to_string(),
                    category: "resists".to_string(),
                    title: "Low Chaos Resistance (8%)".to_string(),
                    detail: "Chaos hits are your lowest Max Hit in T15 Waystones.".to_string(),
                    cheapest_fix: Some("Socket Soul Core of Tacati".to_string()),
                    fix_cost_ex: Some(15.0),
                }),
            ),
            (
                "doctor_good_defense",
                explain_doctor_finding(&DoctorFinding {
                    severity: "good".to_string(),
                    category: "defense".to_string(),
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
                    category: "slot".to_string(),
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
                    category: "rune".to_string(),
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
            TabletRelicReport, rules_for_mode,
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
            rarity: "Magic".into(),
            mechanic: TabletMechanic::Breach,
            relic_shape: None,
            maps_in_range: Some(8),
            item_level: Some(82),
            unidentified: false,
            corrupted: false,
            tier: "S".into(),
            verdict: "KEEP / JUICE".into(),
            juice_score: 94,
            synergies: vec!["Combo: Quantity + Rarity across 8 maps".into()],
            plain_summary: "Breach Tablet (S-tier · 94/100) — Combo: Quantity + Rarity across 8 maps.".into(),
            mods: vec![TabletRelicModScore {
                text: "7% increased Quantity of Items found in your Maps".into(),
                tag: "Item Quantity".into(),
                tier: "S".into(),
                rolled_value: Some(7.0),
                points: 46,
                note: "Top Tower multiplier — directly scales raw currency and splinter drops.".into(),
            }],
            economy_price_ex: Some(85.0),
        };

        let mut cases = vec![
            ("maps_ctl", explain_control("maps", None)),
            ("maps_hdr_live", explain_maps_header_btn(true, "Steaming Springs", 6.3, 6, 100.0)),
            ("maps_hdr_idle", explain_maps_header_btn(false, "", 0.0, 0, f64::NAN)),
            ("maps_budget_ok", explain_maps_regex_budget(142, 250, 0)),
            ("maps_budget_drop", explain_maps_regex_budget(248, 250, 2)),
            ("maps_kpi_mhr", explain_maps_session_kpi("MAPS/HR", &snap)),
            ("maps_kpi_avg", explain_maps_session_kpi("AVG TIME", &snap)),
            ("maps_kpi_dhr", explain_maps_session_kpi("DIV/HR", &snap)),
            ("maps_kpi_rip", explain_maps_session_kpi("DEATHS", &snap)),
            ("tablet_report", explain_tablet_relic_report(&tablet_rep, 100.0)),
            ("tablet_mod", explain_tablet_relic_mod(&tablet_rep.mods[0])),
        ];
        for &mode in RegexMode::ALL {
            cases.push(("mode", explain_maps_regex_mode(mode)));
            if let Some(first_rule) = rules_for_mode(mode).first() {
                cases.push(("chip_on", explain_maps_regex_chip(first_rule, true, false)));
                cases.push(("chip_off", explain_maps_regex_chip(first_rule, false, false)));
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
            reason: "No live price cached — click Buy Similar to compare Trade2 instant buyouts."
                .into(),
        };

        let cases = [
            ("tgt_on", explain_craft_target_chip("T2+ Life", "PRE", 2, 54, true)),
            ("tgt_off", explain_craft_target_chip("Fire Res", "SUF", 1, 82, false)),
            ("mode_ev", explain_craft_solve_mode(crate::craft::SolveMode::MinExpectedCost)),
            ("mode_bud", explain_craft_solve_mode(crate::craft::SolveMode::MaxBudgetSurvival)),
            ("mode_ssf", explain_craft_solve_mode(crate::craft::SolveMode::SsfOwnedOnly)),
            ("mc_bar", explain_craft_mc_bar(&mc, 80.0, 100.0)),
            ("step", explain_craft_recipe_step(&step, 100.0)),
            ("verdict", explain_craft_vs_buy(&verdict, 100.0)),
            ("orb", explain_virtual_bench_orb("Exalted Orb", 1.0, "Adds 1 random affix to a Rare.", 100.0)),
            ("omen", explain_virtual_bench_omen("Whittling", true, "Removes lowest required mod iLvl on Chaos.")),
            ("tracker", explain_compact_plan_tracker("Step 1/3: Greater Exalt (6 Ex) -> 32%", Some("Hit! +112 Life"))),
            ("goal_build", explain_craft_move_goal(false)),
            ("goal_profit", explain_craft_move_goal(true)),
            (
                "worth_build",
                explain_craft_worth_banner("Worth Crafting", "iLv 82 base with T1 Life.", "Worth Crafting", false),
            ),
            (
                "worth_profit",
                explain_craft_worth_banner("Market-Profit Crafting Verdict", "Positive EV on Greater Exalt.", "+EV Craft", true),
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
                    "Safe — fills open slot without removing existing mods.",
                    true,
                    "Trade2 Verified (12 comps, 85 total listings)",
                    None,
                ),
            ),
            (
                "mod_risk_unsim",
                explain_mod_risk_row_with_status("+80 to maximum Life", 0.0, 0.0, 0.0, &[], false, false, false),
            ),
            (
                "mod_risk_unsim_whittle",
                explain_mod_risk_row_with_status("+12% Light Radius", 0.0, 0.0, 0.0, &[], true, false, false),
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
        assert_eq!(unsim_wh.badge.as_deref(), Some("UNSIMULATED · WHITTLE TARGET"));

        // R14-16 & R14-17: Verified PoE 2 0.3+/1.0 tooltip accuracy
        let desec = glossary_tooltip("desecrated_mods").expect("desecrated_mods");
        assert!(desec.sections[0].body.contains("Chaos Orbs"));
        assert!(desec.sections[0].body.contains("guarantees removing ONLY the Desecrated mod"));

        let blk = glossary_tooltip("block").expect("block");
        assert!(blk.note.as_deref().unwrap_or("").contains("50%"));
        assert!(!blk.note.as_deref().unwrap_or("").contains("75%"));

        let dex = glossary_tooltip("dexterity").expect("dexterity");
        assert!(dex.summary.contains("+6 Accuracy Rating"));
        let acc = glossary_tooltip("accuracy").expect("accuracy");
        assert!(acc.sections[0].body.contains("+6 Accuracy Rating"));
        let attr_mod = explain_modifier_line("+35 to Dexterity", Some("SUF"), Some(1), None, None, None);
        assert!(attr_mod.summary.contains("DEX = +6"));

        // P05-09: O(1) glossary index resolves every canonical key, label, and alias cleanly
        for e in GLOSSARY {
            assert_eq!(canonical_glossary_key(e.key), Some(e.key));
            assert_eq!(canonical_glossary_key(&e.key.to_ascii_uppercase()), Some(e.key));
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
}
