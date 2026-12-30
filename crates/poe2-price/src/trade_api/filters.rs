use super::stats_index::{
    TradeStatsIndex, clean_mod_line_cow, extract_mod_filter_value_cleaned,
    is_live_comp_equipment_category, normalize_cleaned_into,
};
use crate::estimator::ItemFeatures;
use crate::model_v3::model_v3;
use poe2_core::affix::{is_downside_mod, is_property_line};
use poe2_core::item_text::{
    first_signed_num as first_signed_number, normalize_mod_skeleton_from_low_into,
    strip_ascii_suffix_ci,
};
use poe2_core::text::strip_ascii_prefix_ci;
use poe2_core::types::{ItemHeader, ItemRarity, PriceFilterSpec, PriceQueryOptions};

// One universal selectivity budget across ALL items (campaign & endgame):
// up to 3 top native stats in strict AND hits the 10–60 comp sweet spot on POST #1
// without brittle level-specific filter count or roll-ratio overrides.
const MAX_AUTO_ENABLED: usize = 3;
const MAX_TOTAL_FILTERS: usize = 16;

// Exact same `n_brick` percentile boundary (`0.30`) used by `model_v3/features_pass2.rs`.
const NON_BRICK_ROLL_PCT: f64 = 0.30;
const DISCRETE_CHASE_POB_RATIO: f64 = 0.45;

fn scaled_filter_min(val: f64, ratio: f64) -> f64 {
    if !val.is_finite() || val <= 0.0 {
        return 1.0;
    }
    let raw = val * ratio;
    if (val - val.round()).abs() < 0.01 {
        raw.floor().max(1.0)
    } else {
        ((raw * 10.0).floor() / 10.0).max(0.1)
    }
}

#[inline]
pub(super) fn is_ignored_cleaned_mod(cleaned: &str) -> bool {
    strip_ascii_prefix_ci(cleaned, "bonded:").is_some()
        || strip_ascii_prefix_ci(cleaned, "grants skill:").is_some()
}

#[inline]
fn has_filter_id(list: &[PriceFilterSpec], id: &str) -> bool {
    list.iter().any(|f| f.id == id)
}

#[inline]
fn push_filter(list: &mut Vec<PriceFilterSpec>, spec: PriceFilterSpec) -> bool {
    if list.len() < MAX_TOTAL_FILTERS && !spec.id.is_empty() && !has_filter_id(list, &spec.id) {
        list.push(spec);
        true
    } else {
        false
    }
}

#[inline]
fn to_lowercase_into(src: &str, out: &mut String) {
    out.clear();
    out.reserve(src.len());
    if src.is_ascii() {
        for b in src.bytes() {
            out.push(b.to_ascii_lowercase() as char);
        }
    } else {
        for ch in src.chars() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum PseudoStatKind {
    Life,
    EleRes,
    ChaosRes,
    Attrs,
}

/// Evaluates whether an aggregate pseudo total (Life / Ele Res / Chaos Res / Attributes) is a
/// non-brick roll on `cat` using the empirical roll distributions baked into `price_model_v4.bin`.
fn is_non_brick_pseudo_stat(cat: &str, val: f64, kind: PseudoStatKind) -> bool {
    if !val.is_finite() || val <= 0.0 {
        return false;
    }
    let Some(model) = model_v3() else {
        return true;
    };
    match kind {
        PseudoStatKind::Life => {
            let Some(sig) = model.mod_filter_signal(cat, "# to maximum life", Some(val)) else {
                return true;
            };
            let Some(pct) = sig.roll_pct else {
                return true;
            };
            let pob = sig.pob_ratio.unwrap_or(0.0);
            pct >= NON_BRICK_ROLL_PCT || (pct >= 0.20 && pob >= 0.35)
        }
        PseudoStatKind::EleRes => {
            let single = model.stat_roll_pct(cat, "#% to fire resistance", val);
            let all_res = model.stat_roll_pct(cat, "#% to all elemental resistances", val / 3.0);
            match (single, all_res) {
                (Some(a), Some(b)) => a.max(b) >= NON_BRICK_ROLL_PCT,
                (Some(p), None) | (None, Some(p)) => p >= NON_BRICK_ROLL_PCT,
                (None, None) => true,
            }
        }
        PseudoStatKind::ChaosRes => model
            .stat_roll_pct(cat, "#% to chaos resistance", val)
            .is_none_or(|pct| pct >= NON_BRICK_ROLL_PCT),
        PseudoStatKind::Attrs => {
            let mut best: Option<f64> = None;
            for skel in ["# to strength", "# to dexterity", "# to intelligence"] {
                if let Some(p) = model.stat_roll_pct(cat, skel, val) {
                    best = Some(best.map_or(p, |cur| cur.max(p)));
                }
            }
            best.is_none_or(|pct| pct >= NON_BRICK_ROLL_PCT)
        }
    }
}

/// Scores an explicit modifier using `model_v3()`'s learned sparse linear `market_weight`,
/// empirical slot roll percentile (`roll_pct`), and PoB 2 slot max-roll ratio (`pob_ratio`),
/// returning `(priority_score, is_brick)`. Falls back to `explicit_mod_market_priority` only for
/// boolean/unseen mods or categories outside `model_v3()`.
fn score_explicit_mod(
    low: &str,
    val: Option<f64>,
    cat: &str,
    skel_buf: &mut String,
) -> (i32, bool) {
    if val.is_none() {
        return (explicit_mod_market_priority(low), false);
    }
    let Some(model) = model_v3() else {
        return (explicit_mod_market_priority(low), false);
    };
    normalize_mod_skeleton_from_low_into(low, skel_buf);
    let Some(sig) = model.mod_filter_signal(cat, skel_buf, val) else {
        return (explicit_mod_market_priority(low), false);
    };

    let is_brick = match (sig.roll_pct, sig.pob_ratio) {
        (Some(pct), pob) => {
            let pr = pob.unwrap_or(0.0);
            if sig.roll_pct_is_cat {
                pct < NON_BRICK_ROLL_PCT && pr < DISCRETE_CHASE_POB_RATIO
            } else {
                // Global `gm::` fallback aggregates across slots (e.g. 2H Staves + Quivers/Jewels);
                // avoid misclassifying solid small-slot offensive mods with positive learned weight.
                pct < NON_BRICK_ROLL_PCT
                    && pr < DISCRETE_CHASE_POB_RATIO
                    && !(pr >= 0.35 && sig.market_weight > 0.15)
            }
        }
        (None, Some(pr)) => pr < NON_BRICK_ROLL_PCT,
        (None, None) => false,
    };
    if is_brick {
        return (0, true);
    }

    let qual = sig
        .roll_pct
        .unwrap_or(0.5)
        .max(sig.pob_ratio.unwrap_or(0.0).min(1.0));
    let combined = sig.market_weight + 0.35 * qual;
    if (sig.market_weight < -0.05 && sig.pob_ratio.unwrap_or(0.0) < 0.65) || combined < 0.15 {
        return (35, false);
    }
    let score = (50.0 + combined * 40.0).round().clamp(50.0, 140.0) as i32;
    (score, false)
}

#[derive(Clone, Copy, Default)]
struct ExplicitModFlags(u8);

impl ExplicitModFlags {
    const DOWNSIDE: u8 = 1 << 0;
    const PLUS_SKILLS: u8 = 1 << 1;
    const FLAT_LIFE: u8 = 1 << 2;
    const ELE_RES: u8 = 1 << 3;
    const CHAOS_RES: u8 = 1 << 4;
    const ATTR: u8 = 1 << 5;
    const WEAPON_DMG: u8 = 1 << 6;

    #[inline]
    fn from_low(low: &str, is_downside: bool) -> Self {
        let mut bits = 0u8;
        if is_downside {
            bits |= Self::DOWNSIDE;
        } else {
            if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
                bits |= Self::PLUS_SKILLS;
            }
            if low.contains("to maximum life") {
                bits |= Self::FLAT_LIFE;
            }
            if low.contains("resistance") && !low.contains("chaos") && !low.contains("maximum") {
                bits |= Self::ELE_RES;
            }
            if low.contains("chaos resistance") {
                bits |= Self::CHAOS_RES;
            }
            if !low.contains("requirement")
                && (low.contains("to strength")
                    || low.contains("to dexterity")
                    || low.contains("to intelligence")
                    || low.contains("to all attributes"))
            {
                bits |= Self::ATTR;
            }
            if low.contains("increased physical damage")
                || (low.starts_with("adds ") && low.contains("damage"))
            {
                bits |= Self::WEAPON_DMG;
            }
        }
        Self(bits)
    }

    #[inline]
    fn is_downside(self) -> bool {
        (self.0 & Self::DOWNSIDE) != 0
    }
    #[inline]
    fn is_plus_skills(self) -> bool {
        (self.0 & Self::PLUS_SKILLS) != 0
    }
    #[inline]
    fn is_flat_life(self) -> bool {
        (self.0 & Self::FLAT_LIFE) != 0
    }
    #[inline]
    fn is_ele_res(self) -> bool {
        (self.0 & Self::ELE_RES) != 0
    }
    #[inline]
    fn is_chaos_res(self) -> bool {
        (self.0 & Self::CHAOS_RES) != 0
    }
    #[inline]
    fn is_attr(self) -> bool {
        (self.0 & Self::ATTR) != 0
    }
    #[inline]
    fn is_weapon_dmg(self) -> bool {
        (self.0 & Self::WEAPON_DMG) != 0
    }
}

struct ParsedExplicitMod<'a> {
    flags: ExplicitModFlags,
    priority: i32,
    is_brick: bool,
    val: Option<f64>,
    stat: Option<(&'a str, &'a str)>,
}

struct ParsedImplicitMod<'a> {
    stat_id: &'a str,
    raw_label: &'a str,
    val: f64,
    is_chase_charm_slots: bool,
}

struct ParsedClipboardMods<'a> {
    explicit_mods: Vec<ParsedExplicitMod<'a>>,
    implicit_mods: Vec<ParsedImplicitMod<'a>>,
    explicit_move_speed: f64,
    explicit_spirit: f64,
}

#[derive(Clone, Copy)]
struct SlotFlags {
    is_jewel: bool,
    is_boots: bool,
    is_gloves: bool,
    is_chest: bool,
    is_helm: bool,
    is_shield_or_focus: bool,
    is_armour_piece: bool,
    is_sceptre: bool,
    is_martial_weapon: bool,
    is_offensive_slot: bool,
}

impl SlotFlags {
    fn from_category(cat: &str) -> Self {
        let is_jewel = cat.starts_with("jewel");
        let is_boots = cat == "armour.boots";
        let is_gloves = cat == "armour.gloves";
        let is_chest = cat == "armour.chest";
        let is_helm = cat == "armour.helmet";
        let is_shield_or_focus = matches!(cat, "armour.shield" | "armour.buckler" | "armour.focus");
        let is_armour_piece = cat.starts_with("armour.") && cat != "armour.quiver";
        let is_sceptre = cat == "weapon.sceptre";
        let is_caster_weapon = matches!(cat, "weapon.wand" | "weapon.staff" | "weapon.sceptre");
        let is_martial_weapon = cat.starts_with("weapon") && !is_caster_weapon;
        let is_offensive_slot = is_martial_weapon
            || matches!(
                cat,
                "weapon.wand"
                    | "weapon.staff"
                    | "weapon.sceptre"
                    | "armour.quiver"
                    | "armour.focus"
            )
            || is_jewel;
        Self {
            is_jewel,
            is_boots,
            is_gloves,
            is_chest,
            is_helm,
            is_shield_or_focus,
            is_armour_piece,
            is_sceptre,
            is_martial_weapon,
            is_offensive_slot,
        }
    }
}

/// Strips trailing neutral tags (`(unscalable)`, `(augmented)`, `(unmet)`, `(scourged)`,
/// `(mutated)`) so source tags like `(implicit)`, `(rune)`, and `(enchant)` are exposed.
fn strip_neutral_mod_tags(mut tag_view: &str) -> &str {
    loop {
        let trimmed_end = tag_view.trim_end();
        let next = strip_ascii_suffix_ci(trimmed_end, "(unscalable)")
            .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(augmented)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(unmet)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(scourged)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(mutated)"));
        match next {
            Some(rest) => tag_view = rest,
            None => return trimmed_end,
        }
    }
}

fn try_parse_implicit_mod<'a>(
    tag_view: &str,
    stats_idx: &'a TradeStatsIndex,
    clean_buf: &mut String,
    low_buf: &mut String,
    norm_buf: &mut String,
) -> Option<ParsedImplicitMod<'a>> {
    let cleaned = clean_mod_line_cow(tag_view, clean_buf);
    if cleaned.is_empty() || is_ignored_cleaned_mod(cleaned) {
        return None;
    }
    to_lowercase_into(cleaned, low_buf);
    if is_downside_mod(low_buf) {
        return None;
    }
    let val =
        extract_mod_filter_value_cleaned(cleaned, low_buf).filter(|v| v.is_finite() && *v > 0.0)?;
    normalize_cleaned_into(cleaned, norm_buf);
    let (stat_id, raw_label) = stats_idx.lookup_implicit_norm_ref(norm_buf)?;
    let is_chase_charm_slots = low_buf.contains("charm slot") && val >= 2.0;
    Some(ParsedImplicitMod {
        stat_id,
        raw_label,
        val,
        is_chase_charm_slots,
    })
}

struct ModParseScratch<'a> {
    clean_buf: &'a mut String,
    low_buf: &'a mut String,
    norm_buf: &'a mut String,
    skel_buf: &'a mut String,
}

fn ingest_explicit_mod_line<'a>(
    tag_view: &str,
    cat: &str,
    stats_idx: &'a TradeStatsIndex,
    scratch: &mut ModParseScratch<'_>,
    explicit_mods: &mut Vec<ParsedExplicitMod<'a>>,
    explicit_ms_sum: &mut f64,
    explicit_spirit_sum: &mut f64,
) {
    let cleaned = clean_mod_line_cow(tag_view, scratch.clean_buf);
    if cleaned.is_empty() || is_ignored_cleaned_mod(cleaned) {
        return;
    }
    to_lowercase_into(cleaned, scratch.low_buf);
    let is_downside = is_downside_mod(scratch.low_buf);
    let flags = ExplicitModFlags::from_low(scratch.low_buf, is_downside);
    let val = (!is_downside)
        .then(|| extract_mod_filter_value_cleaned(cleaned, scratch.low_buf))
        .flatten()
        .filter(|v| v.is_finite() && *v > 0.0);

    let stat = if !is_downside {
        normalize_cleaned_into(cleaned, scratch.norm_buf);
        stats_idx.lookup_norm_for_category_ref(scratch.norm_buf, cat)
    } else {
        None
    };

    // Restrict explicit MS / Spirit anchor totals strictly to unconditional templates so
    // conditional mods ("while Sprinting", "per Socket filled") never over-constrain anchors.
    if let (Some(v), Some((stat_id, _))) = (val, stat) {
        if stat_id == "explicit.stat_2250533757" {
            *explicit_ms_sum += v;
        } else if stat_id == "explicit.stat_3981240776" {
            *explicit_spirit_sum += v;
        }
    } else if is_downside && let Some(v) = first_signed_number(cleaned) {
        normalize_cleaned_into(cleaned, scratch.norm_buf);
        if scratch.norm_buf == "#% reduced movement speed"
            || scratch.norm_buf == "-#% increased movement speed"
        {
            *explicit_ms_sum -= v.abs();
        } else if scratch.norm_buf == "-# to spirit" || scratch.norm_buf == "# reduced spirit" {
            *explicit_spirit_sum -= v.abs();
        }
    }

    // Aggregate duplicate `stat_id` values emitted by `Alt+Ctrl+C` hybrid+pure splits
    // (e.g. `60% increased Energy Shield` + `24% increased Energy Shield` -> `84%`).
    if let (Some(v), Some((stat_id, _))) = (val, stat)
        && let Some(existing) = explicit_mods.iter_mut().find(|prev| {
            !prev.flags.is_downside()
                && prev.val.is_some()
                && prev.stat.is_some_and(|(prev_id, _)| prev_id == stat_id)
        })
    {
        if let Some(ref mut prev_v) = existing.val {
            *prev_v += v;
            let (priority, is_brick) =
                score_explicit_mod(scratch.low_buf, Some(*prev_v), cat, scratch.skel_buf);
            existing.priority = priority;
            existing.is_brick = is_brick;
        }
        return;
    }

    let (priority, is_brick) = if is_downside {
        (0, false)
    } else {
        score_explicit_mod(scratch.low_buf, val, cat, scratch.skel_buf)
    };
    explicit_mods.push(ParsedExplicitMod {
        flags,
        priority,
        is_brick,
        val,
        stat,
    });
}

/// Single-pass extraction + pre-parsing of explicit & implicit mod lines using reusable buffers,
/// `Copy` mod flags, and `model_v3()` roll-distribution scoring.
fn parse_clipboard_mods<'a>(
    raw_text: &str,
    hdr: &ItemHeader,
    cat: &str,
    stats_idx: &'a TradeStatsIndex,
    norm_buf: &mut String,
) -> ParsedClipboardMods<'a> {
    let mut clean_buf = String::with_capacity(96);
    let mut low_buf = String::with_capacity(96);
    let mut skel_buf = String::with_capacity(96);
    let mut explicit_mods: Vec<ParsedExplicitMod<'a>> = Vec::with_capacity(8);
    let mut implicit_mods: Vec<ParsedImplicitMod<'a>> = Vec::new();
    let mut explicit_ms_sum = 0.0f64;
    let mut explicit_spirit_sum = 0.0f64;
    let mut seen_first_non_empty = false;

    for sec_str in raw_text.split("--------") {
        let mut sec_has_line = false;
        for raw_l in sec_str.lines() {
            let l = raw_l.trim();
            if l.is_empty() {
                continue;
            }
            if !seen_first_non_empty {
                sec_has_line = true;
                break;
            }
            if l.starts_with('{')
                || (l.starts_with('(') && l.ends_with(')'))
                || is_property_line(l)
                || l == hdr.name
                || l == hdr.base
            {
                continue;
            }
            let tag_view = strip_neutral_mod_tags(l);
            if strip_ascii_suffix_ci(tag_view, "(implicit)").is_some() {
                if let Some(imp) = try_parse_implicit_mod(
                    tag_view,
                    stats_idx,
                    &mut clean_buf,
                    &mut low_buf,
                    norm_buf,
                ) {
                    implicit_mods.push(imp);
                }
                continue;
            }
            if strip_ascii_suffix_ci(tag_view, "(rune)").is_some()
                || strip_ascii_suffix_ci(tag_view, "(enchant)").is_some()
            {
                continue;
            }
            let mut scratch = ModParseScratch {
                clean_buf: &mut clean_buf,
                low_buf: &mut low_buf,
                norm_buf,
                skel_buf: &mut skel_buf,
            };
            ingest_explicit_mod_line(
                tag_view,
                cat,
                stats_idx,
                &mut scratch,
                &mut explicit_mods,
                &mut explicit_ms_sum,
                &mut explicit_spirit_sum,
            );
        }
        if !seen_first_non_empty && sec_has_line {
            seen_first_non_empty = true;
        }
    }

    ParsedClipboardMods {
        explicit_mods,
        implicit_mods,
        explicit_move_speed: explicit_ms_sum.max(0.0),
        explicit_spirit: explicit_spirit_sum.max(0.0),
    }
}

fn push_equip_anchor(
    filters: &mut Vec<PriceFilterSpec>,
    anchor_count: &mut usize,
    enabled_count: &mut usize,
    id: &str,
    label: &str,
    val: f64,
    ratio: f64,
) -> bool {
    let pushed = push_filter(
        filters,
        PriceFilterSpec {
            id: id.to_string(),
            label: label.to_string(),
            item_value: val.round(),
            min_value: Some((val * ratio).floor().max(1.0)),
            enabled: true,
            is_anchor: true,
        },
    );
    if pushed {
        *anchor_count += 1;
        *enabled_count += 1;
    }
    pushed
}

fn append_charm_slot_anchors(
    filters: &mut Vec<PriceFilterSpec>,
    anchor_count: &mut usize,
    enabled_count: &mut usize,
    implicit_mods: &[ParsedImplicitMod<'_>],
) {
    for imp in implicit_mods {
        if imp.is_chase_charm_slots && *anchor_count < 2 && !has_filter_id(filters, imp.stat_id) {
            let label = if strip_ascii_suffix_ci(imp.raw_label, "(implicit)").is_some() {
                imp.raw_label.to_string()
            } else {
                format!("{} (implicit)", imp.raw_label)
            };
            if push_filter(
                filters,
                PriceFilterSpec {
                    id: imp.stat_id.to_string(),
                    label,
                    item_value: imp.val,
                    min_value: Some(imp.val.floor()),
                    enabled: true,
                    is_anchor: true,
                },
            ) {
                *anchor_count += 1;
                *enabled_count += 1;
            }
        }
    }
}

fn append_equip_property_anchors(
    filters: &mut Vec<PriceFilterSpec>,
    anchor_count: &mut usize,
    enabled_count: &mut usize,
    slots: SlotFlags,
    features: &ItemFeatures,
    ratio: f64,
) {
    if slots.is_martial_weapon {
        if features.pdps >= 50.0 && features.pdps >= features.edps * 0.5 && *anchor_count < 2 {
            push_equip_anchor(
                filters,
                anchor_count,
                enabled_count,
                "equip.pdps",
                "Physical DPS",
                features.pdps,
                ratio,
            );
        }
        if features.edps >= 50.0 && features.edps >= features.pdps * 0.5 && *anchor_count < 2 {
            push_equip_anchor(
                filters,
                anchor_count,
                enabled_count,
                "equip.edps",
                "Elemental DPS",
                features.edps,
                ratio,
            );
        }
    }
    if slots.is_sceptre && features.spirit >= 100.0 && *anchor_count < 2 {
        push_equip_anchor(
            filters,
            anchor_count,
            enabled_count,
            "equip.spirit",
            "Spirit",
            features.spirit,
            ratio,
        );
    }
    if (slots.is_chest || slots.is_helm || slots.is_shield_or_focus) && *anchor_count < 2 {
        let es_min = if slots.is_chest { 200.0 } else { 120.0 };
        let ar_ev_min = if slots.is_chest { 400.0 } else { 220.0 };
        if features.es >= es_min && features.es * 2.0 >= features.armour.max(features.evasion) {
            push_equip_anchor(
                filters,
                anchor_count,
                enabled_count,
                "equip.es",
                "Energy Shield",
                features.es,
                ratio,
            );
        } else if features.armour >= ar_ev_min && features.armour >= features.evasion {
            push_equip_anchor(
                filters,
                anchor_count,
                enabled_count,
                "equip.ar",
                "Armour",
                features.armour,
                ratio,
            );
        } else if features.evasion >= ar_ev_min {
            push_equip_anchor(
                filters,
                anchor_count,
                enabled_count,
                "equip.ev",
                "Evasion Rating",
                features.evasion,
                ratio,
            );
        }
    }
    if (slots.is_boots || slots.is_gloves)
        && features.es >= 180.0
        && features.es * 2.0 >= features.armour.max(features.evasion)
        && *anchor_count < 2
    {
        push_equip_anchor(
            filters,
            anchor_count,
            enabled_count,
            "equip.es",
            "Energy Shield",
            features.es,
            ratio,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn append_explicit_mod_anchors(
    filters: &mut Vec<PriceFilterSpec>,
    anchor_count: &mut usize,
    enabled_count: &mut usize,
    cat: &str,
    slots: SlotFlags,
    stats_idx: &TradeStatsIndex,
    parsed: &ParsedClipboardMods<'_>,
    ratio: f64,
) {
    // Boots Movement Speed anchor uses explicit-only MS (never rune/implicit MS).
    if slots.is_boots
        && parsed.explicit_move_speed >= 10.0
        && *anchor_count < 2
        && let Some((ms_id, _)) =
            stats_idx.lookup_norm_for_category_ref("#% increased movement speed", cat)
        && !has_filter_id(filters, ms_id)
        && push_filter(
            filters,
            PriceFilterSpec {
                id: ms_id.to_string(),
                label: "Movement Speed".to_string(),
                item_value: parsed.explicit_move_speed.round(),
                min_value: Some((parsed.explicit_move_speed * ratio).floor().max(10.0)),
                enabled: true,
                is_anchor: true,
            },
        )
    {
        *anchor_count += 1;
        *enabled_count += 1;
    }

    // +Level of all ... Skills anchor (allow even when hybrid martial weapons used both DPS slots).
    let skill_anchor_cap = if slots.is_martial_weapon { 3 } else { 2 };
    if *anchor_count < skill_anchor_cap {
        for m in &parsed.explicit_mods {
            if m.flags.is_plus_skills()
                && let Some(val) = m.val
                && val >= 1.0
                && let Some((stat_id, label)) = m.stat
                && !has_filter_id(filters, stat_id)
            {
                let min_s = if val <= 2.0 {
                    val
                } else {
                    (val * ratio).ceil().clamp(1.0, val)
                };
                if push_filter(
                    filters,
                    PriceFilterSpec {
                        id: stat_id.to_string(),
                        label: label.to_string(),
                        item_value: val,
                        min_value: Some(min_s),
                        enabled: true,
                        is_anchor: true,
                    },
                ) {
                    *anchor_count += 1;
                    *enabled_count += 1;
                    if *anchor_count >= skill_anchor_cap {
                        break;
                    }
                }
            }
        }
    }

    // Spirit anchor on Body Armour / Amulet uses explicit-only Spirit (`equip.spirit` is Sceptre-only).
    if (slots.is_chest || cat == "accessory.amulet")
        && parsed.explicit_spirit >= 20.0
        && *anchor_count < 2
        && let Some((sp_id, _)) = stats_idx.lookup_norm_for_category_ref("+# to spirit", cat)
        && !has_filter_id(filters, sp_id)
        && push_filter(
            filters,
            PriceFilterSpec {
                id: sp_id.to_string(),
                label: "+Spirit".to_string(),
                item_value: parsed.explicit_spirit.round(),
                min_value: Some((parsed.explicit_spirit * ratio).floor().max(10.0)),
                enabled: true,
                is_anchor: true,
            },
        )
    {
        *enabled_count += 1;
    }
}

/// Phase 1: Smart Default Anchors (`enabled: true`, `is_anchor: true`, max 2, or 3 for martial +Skills).
#[allow(clippy::too_many_arguments)]
fn append_anchor_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    cat: &str,
    slots: SlotFlags,
    is_high_ilvl_normal: bool,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    parsed: &ParsedClipboardMods<'_>,
    ratio: f64,
) {
    let mut anchor_count = 0usize;
    append_charm_slot_anchors(
        filters,
        &mut anchor_count,
        enabled_count,
        &parsed.implicit_mods,
    );
    if !is_high_ilvl_normal {
        append_equip_property_anchors(
            filters,
            &mut anchor_count,
            enabled_count,
            slots,
            features,
            ratio,
        );
    }
    append_explicit_mod_anchors(
        filters,
        &mut anchor_count,
        enabled_count,
        cat,
        slots,
        stats_idx,
        parsed,
        ratio,
    );
}

#[derive(Default)]
struct CoveredPseudos {
    life: bool,
    ele_res: bool,
    chaos_res: bool,
    attrs: bool,
}

fn append_pseudo_flex_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    cat: &str,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    ratio: f64,
) -> CoveredPseudos {
    let mut covered = CoveredPseudos::default();
    let specs = [
        (
            PseudoStatKind::Life,
            features.life,
            stats_idx.pseudo_life(),
            "Total Maximum Life",
        ),
        (
            PseudoStatKind::EleRes,
            features.total_ele_res,
            stats_idx.pseudo_ele_res(),
            "Total Elemental Resistance",
        ),
        (
            PseudoStatKind::ChaosRes,
            features.chaos_res,
            stats_idx.pseudo_chaos_res(),
            "Total Chaos Resistance",
        ),
        (
            PseudoStatKind::Attrs,
            features.total_attrs,
            stats_idx.pseudo_attrs(),
            "Total Attributes",
        ),
    ];
    for (kind, val, id_opt, label) in specs {
        if *enabled_count >= MAX_AUTO_ENABLED {
            break;
        }
        if is_non_brick_pseudo_stat(cat, val, kind)
            && let Some(id) = id_opt
            && !has_filter_id(filters, id)
            && push_filter(
                filters,
                PriceFilterSpec {
                    id: id.to_string(),
                    label: label.to_string(),
                    item_value: val.round(),
                    min_value: Some(scaled_filter_min(val.round(), ratio)),
                    enabled: true,
                    is_anchor: false,
                },
            )
        {
            match kind {
                PseudoStatKind::Life => covered.life = true,
                PseudoStatKind::EleRes => covered.ele_res = true,
                PseudoStatKind::ChaosRes => covered.chaos_res = true,
                PseudoStatKind::Attrs => covered.attrs = true,
            }
            *enabled_count += 1;
        }
    }
    covered
}

#[allow(clippy::too_many_arguments)]
fn append_top_explicit_flex_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    cat: &str,
    slots: SlotFlags,
    features: &ItemFeatures,
    covered: &CoveredPseudos,
    explicit_mods: &[ParsedExplicitMod<'_>],
    ratio: f64,
) {
    let has_weapon_dps_anchor = slots.is_martial_weapon
        && (has_filter_id(filters, "equip.pdps") || has_filter_id(filters, "equip.edps"));
    let skip_life = covered.life
        || slots.is_offensive_slot
        || !is_non_brick_pseudo_stat(cat, features.life, PseudoStatKind::Life);
    let skip_ele_res = covered.ele_res
        || slots.is_offensive_slot
        || !is_non_brick_pseudo_stat(cat, features.total_ele_res, PseudoStatKind::EleRes);
    let skip_chaos_res = covered.chaos_res
        || slots.is_offensive_slot
        || !is_non_brick_pseudo_stat(cat, features.chaos_res, PseudoStatKind::ChaosRes);
    let skip_attrs = covered.attrs
        || (!slots.is_offensive_slot
            && !is_non_brick_pseudo_stat(cat, features.total_attrs, PseudoStatKind::Attrs));

    let mut top: [(i32, &str, &str, Option<f64>); MAX_AUTO_ENABLED] =
        [(0, "", "", None); MAX_AUTO_ENABLED];
    let mut top_len = 0usize;

    for m in explicit_mods {
        if m.flags.is_downside() || m.is_brick {
            continue;
        }
        if (skip_life && m.flags.is_flat_life())
            || (skip_ele_res && m.flags.is_ele_res())
            || (skip_chaos_res && m.flags.is_chaos_res())
            || (skip_attrs && m.flags.is_attr())
            || (has_weapon_dps_anchor && m.flags.is_weapon_dmg())
        {
            continue;
        }
        let Some((stat_id, label)) = m.stat else {
            continue;
        };
        if has_filter_id(filters, stat_id) || m.priority < 50 {
            continue;
        }
        if top[..top_len].iter().any(|(_, id, _, _)| *id == stat_id) {
            continue;
        }
        let mut pos = top_len;
        while pos > 0 && m.priority > top[pos - 1].0 {
            pos -= 1;
        }
        if pos < MAX_AUTO_ENABLED {
            let end = top_len.min(MAX_AUTO_ENABLED - 1);
            for i in (pos..end).rev() {
                top[i + 1] = top[i];
            }
            top[pos] = (m.priority, stat_id, label, m.val);
            if top_len < MAX_AUTO_ENABLED {
                top_len += 1;
            }
        }
    }

    for &(_score, stat_id, label, val_opt) in &top[..top_len] {
        if *enabled_count >= MAX_AUTO_ENABLED {
            break;
        }
        if has_filter_id(filters, stat_id) {
            continue;
        }
        let (item_value, min_value) = match val_opt {
            Some(v) => (v, Some(scaled_filter_min(v, ratio))),
            None => (0.0, None),
        };
        if push_filter(
            filters,
            PriceFilterSpec {
                id: stat_id.to_string(),
                label: label.to_string(),
                item_value,
                min_value,
                enabled: true,
                is_anchor: false,
            },
        ) {
            *enabled_count += 1;
        }
    }
}

/// Natural Campaign vs. Endgame Equipability Cap (`req_filters.filters.lvl.max`).
fn maybe_append_campaign_req_lvl_cap(
    filters: &mut Vec<PriceFilterSpec>,
    cat: &str,
    slots: SlotFlags,
    features: &ItemFeatures,
) -> bool {
    let tier_lvl = features.req_lvl.max(features.ilvl);
    let is_campaign_gear = !slots.is_jewel
        && is_live_comp_equipment_category(cat)
        && tier_lvl >= 1
        && features.req_lvl < 60
        && features.ilvl < 65;
    if is_campaign_gear && !has_filter_id(filters, "req.lvl_max") {
        let cap = (tier_lvl + 15).clamp(40, 62) as f64;
        let display_lvl = if features.req_lvl > 0 {
            features.req_lvl
        } else {
            tier_lvl
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: "req.lvl_max".to_string(),
                label: "Max Req. Level".to_string(),
                item_value: display_lvl as f64,
                min_value: Some(cap),
                enabled: true,
                is_anchor: true,
            },
        );
    }
    is_campaign_gear
}

/// Phase 2: High-Signal Enabled Flex Group (`enabled: true`, total enabled <= 3) + Campaign cap.
/// On offensive slots (Weapons, Quivers, Focus, Jewels), defer generic pseudos until AFTER primary
/// offensive explicit mods so Spell/Attack Damage, Speed, Crit, Gain as Extra, and Radius mods
/// are never starved by Life/Res/Attrs.
#[allow(clippy::too_many_arguments)]
fn append_flex_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    cat: &str,
    slots: SlotFlags,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    explicit_mods: &[ParsedExplicitMod<'_>],
    ratio: f64,
) -> bool {
    let covered = if !slots.is_offensive_slot {
        append_pseudo_flex_filters(filters, enabled_count, cat, features, stats_idx, ratio)
    } else {
        CoveredPseudos::default()
    };

    if *enabled_count < MAX_AUTO_ENABLED {
        append_top_explicit_flex_filters(
            filters,
            enabled_count,
            cat,
            slots,
            features,
            &covered,
            explicit_mods,
            ratio,
        );
    }

    if slots.is_offensive_slot && *enabled_count < MAX_AUTO_ENABLED {
        let _ = append_pseudo_flex_filters(filters, enabled_count, cat, features, stats_idx, ratio);
    }

    maybe_append_campaign_req_lvl_cap(filters, cat, slots, features)
}

fn push_unchecked_equip_stat(
    filters: &mut Vec<PriceFilterSpec>,
    id: &str,
    label: &str,
    raw_val: f64,
    ratio: f64,
) {
    if raw_val > 0.0 && !has_filter_id(filters, id) {
        let v = raw_val.round();
        push_filter(
            filters,
            PriceFilterSpec {
                id: id.to_string(),
                label: label.to_string(),
                item_value: v,
                min_value: Some(scaled_filter_min(v, ratio)),
                enabled: false,
                is_anchor: false,
            },
        );
    }
}

fn append_unchecked_equipment_stats(
    filters: &mut Vec<PriceFilterSpec>,
    slots: SlotFlags,
    features: &ItemFeatures,
    ratio: f64,
) {
    if slots.is_martial_weapon {
        push_unchecked_equip_stat(filters, "equip.pdps", "Physical DPS", features.pdps, ratio);
        push_unchecked_equip_stat(filters, "equip.edps", "Elemental DPS", features.edps, ratio);
    }
    if slots.is_sceptre {
        push_unchecked_equip_stat(filters, "equip.spirit", "Spirit", features.spirit, ratio);
    }
    if slots.is_armour_piece {
        push_unchecked_equip_stat(filters, "equip.ar", "Armour", features.armour, ratio);
        push_unchecked_equip_stat(
            filters,
            "equip.ev",
            "Evasion Rating",
            features.evasion,
            ratio,
        );
        push_unchecked_equip_stat(filters, "equip.es", "Energy Shield", features.es, ratio);
        push_unchecked_equip_stat(
            filters,
            "equip.block",
            "Block Chance",
            features.block,
            ratio,
        );
    }
}

fn append_unchecked_metadata_filters(
    filters: &mut Vec<PriceFilterSpec>,
    cat: &str,
    slots: SlotFlags,
    is_campaign_gear: bool,
    features: &ItemFeatures,
) {
    if !slots.is_jewel
        && !is_campaign_gear
        && features.req_lvl > 0
        && !has_filter_id(filters, "req.lvl_max")
    {
        push_filter(
            filters,
            PriceFilterSpec {
                id: "req.lvl_max".to_string(),
                label: "Max Req. Level".to_string(),
                item_value: features.req_lvl as f64,
                min_value: Some(features.req_lvl as f64),
                enabled: false,
                is_anchor: false,
            },
        );
    }
    if features.ilvl >= 1 && !has_filter_id(filters, "type.ilvl") {
        let max_useful_ilvl = if matches!(cat, "weapon.wand" | "weapon.staff") {
            81
        } else {
            82
        };
        let smart_min_ilvl = if features.ilvl >= max_useful_ilvl {
            max_useful_ilvl as f64
        } else if features.ilvl >= 80 {
            80.0
        } else {
            (features.ilvl - 2).max(1) as f64
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: "type.ilvl".to_string(),
                label: "Item Level".to_string(),
                item_value: features.ilvl as f64,
                min_value: Some(smart_min_ilvl),
                enabled: false,
                is_anchor: false,
            },
        );
    }
}

fn append_unchecked_mod_and_pseudo_filters(
    filters: &mut Vec<PriceFilterSpec>,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    parsed: &ParsedClipboardMods<'_>,
    ratio: f64,
) {
    for m in &parsed.explicit_mods {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if m.flags.is_downside() {
            continue;
        }
        let Some((stat_id, label)) = m.stat else {
            continue;
        };
        if has_filter_id(filters, stat_id) {
            continue;
        }
        let (item_value, min_value) = match m.val {
            Some(val) => (val, Some(scaled_filter_min(val, ratio))),
            None => (0.0, None),
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: stat_id.to_string(),
                label: label.to_string(),
                item_value,
                min_value,
                enabled: false,
                is_anchor: false,
            },
        );
    }

    for imp in &parsed.implicit_mods {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if has_filter_id(filters, imp.stat_id) {
            continue;
        }
        let label = if strip_ascii_suffix_ci(imp.raw_label, "(implicit)").is_some() {
            imp.raw_label.to_string()
        } else {
            format!("{} (implicit)", imp.raw_label)
        };
        let min_v = if imp.is_chase_charm_slots {
            imp.val.floor()
        } else {
            scaled_filter_min(imp.val, ratio)
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: imp.stat_id.to_string(),
                label,
                item_value: imp.val,
                min_value: Some(min_v),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    for (val, id_opt, label) in [
        (features.life, stats_idx.pseudo_life(), "Total Maximum Life"),
        (
            features.total_ele_res,
            stats_idx.pseudo_ele_res(),
            "Total Elemental Resistance",
        ),
        (
            features.chaos_res,
            stats_idx.pseudo_chaos_res(),
            "Total Chaos Resistance",
        ),
        (
            features.total_attrs,
            stats_idx.pseudo_attrs(),
            "Total Attributes",
        ),
    ] {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if val > 0.0
            && let Some(id) = id_opt
            && !has_filter_id(filters, id)
        {
            let v = val.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: id.to_string(),
                    label: label.to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
    }
}

fn promote_crafting_base_or_fallback_filter(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    hdr: &ItemHeader,
    features: &ItemFeatures,
) {
    // High-iLv Normal crafting bases (ilvl >= 75) unconditionally anchor on `type.ilvl`.
    if hdr.rarity == ItemRarity::Normal
        && features.ilvl >= 75
        && let Some(pos) = filters.iter().position(|f| f.id == "type.ilvl")
    {
        if !filters[pos].enabled {
            filters[pos].enabled = true;
            *enabled_count += 1;
        }
        filters[pos].is_anchor = true;
        if pos > 0 {
            let promoted = filters.remove(pos);
            filters.insert(0, promoted);
        }
    }

    // If a leveling/niche rare had no enabled anchor or high-signal mod, promote the first
    // real equipment/mod/pseudo filter — NEVER metadata (`type.ilvl`, `misc.ilvl`, `req.lvl_max`).
    if *enabled_count == 0
        && let Some(pos) = filters
            .iter()
            .position(|f| !matches!(f.id.as_str(), "type.ilvl" | "misc.ilvl" | "req.lvl_max"))
    {
        filters[pos].enabled = true;
        if pos > 0 {
            let promoted = filters.remove(pos);
            filters.insert(0, promoted);
        }
    }
}

/// Phase 3: ALL Remaining Equipment Stats & Selectable Modifiers (`enabled: false`),
/// ordered cleanly: enabled anchors/mods first, then unchecked equipment stats,
/// then unchecked explicit/implicit/pseudo modifiers (capped at 16 total).
#[allow(clippy::too_many_arguments)]
fn append_remaining_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    hdr: &ItemHeader,
    cat: &str,
    slots: SlotFlags,
    is_campaign_gear: bool,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    parsed: &ParsedClipboardMods<'_>,
    ratio: f64,
) {
    append_unchecked_equipment_stats(filters, slots, features, ratio);
    append_unchecked_metadata_filters(filters, cat, slots, is_campaign_gear, features);
    append_unchecked_mod_and_pseudo_filters(filters, features, stats_idx, parsed, ratio);
    promote_crafting_base_or_fallback_filter(filters, enabled_count, hdr, features);
}

/// Builds smart, non-over-restricted default Trade2 filters for an item:
/// - Top 2–3 highest-signal anchors & flex mods pre-checked (`enabled: true`) for fast,
///   accurate 1-click pricing without over-constraining leveling or niche rares.
/// - ALL remaining relevant equipment stats (`equip.*`, `type.ilvl`) and parseable item
///   modifiers (explicit, implicit, pseudos) appended below with `enabled: false` (up to 16
///   total filters) so the user can toggle/adjust any stat on the item in the HUD.
pub fn build_default_filters(
    raw_text: &str,
    hdr: &ItemHeader,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    opts: &PriceQueryOptions,
) -> Vec<PriceFilterSpec> {
    // Unique / foil Relic items search directly by name + base type unless custom filters are provided.
    if hdr.rarity.is_unique_like() {
        return Vec::new();
    }

    let ratio = if opts.min_roll_ratio.is_finite() {
        opts.min_roll_ratio.clamp(0.30, 1.0)
    } else {
        0.85
    };
    let mut filters: Vec<PriceFilterSpec> = Vec::with_capacity(8);
    let mut enabled_count = 0usize;

    let cat = features.category.as_str();
    let slots = SlotFlags::from_category(cat);
    let mut norm_buf = String::with_capacity(96);
    let parsed = parse_clipboard_mods(raw_text, hdr, cat, stats_idx, &mut norm_buf);

    let is_high_ilvl_normal = hdr.rarity == ItemRarity::Normal && features.ilvl >= 75;
    append_anchor_filters(
        &mut filters,
        &mut enabled_count,
        cat,
        slots,
        is_high_ilvl_normal,
        features,
        stats_idx,
        &parsed,
        ratio,
    );
    let is_campaign_gear = append_flex_filters(
        &mut filters,
        &mut enabled_count,
        cat,
        slots,
        features,
        stats_idx,
        &parsed.explicit_mods,
        ratio,
    );
    append_remaining_filters(
        &mut filters,
        &mut enabled_count,
        hdr,
        cat,
        slots,
        is_campaign_gear,
        features,
        stats_idx,
        &parsed,
        ratio,
    );

    filters
}

fn explicit_mod_market_priority(low: &str) -> i32 {
    if low.contains("to level of all") {
        98
    } else if low.contains("movement speed") {
        95
    } else if low.contains("to spirit") {
        92
    } else if low.contains("charm slot")
        || low.contains("upgrades radius")
        || low.contains("loads an additional bolt")
        || low.contains("chain an additional")
        || low.contains("fire an additional projectile")
    {
        88
    } else if low.contains("attack speed")
        || low.contains("cast speed")
        || low.contains("effect of small passive")
    {
        86
    } else if low.contains("critical hit chance")
        || low.contains("critical strike chance")
        || low.contains("critical damage bonus")
        || low.contains("increased maximum energy shield")
        || low.contains("increased maximum life")
    {
        84
    } else if low.contains("mana on kill")
        || low.contains("cannot be frozen")
        || low.contains("corrupted blood cannot")
    {
        82
    } else if low.contains("rarity of items found") {
        80
    } else if low.contains("spell damage")
        || low.contains("elemental damage with attacks")
        || low.contains("additional arrow")
    {
        78
    } else if low.starts_with("adds ") && low.contains("damage to attacks") {
        76
    } else if low.contains("to maximum life") || low.contains("resistance") {
        70
    } else if low.contains("bow damage")
        || low.contains("projectile speed")
        || low.contains("minion")
        || low.contains("area of effect")
    {
        68
    } else if low.contains("to maximum mana") {
        66
    } else if low.contains("to maximum energy shield") || low.contains("increased energy shield") {
        64
    } else if low.contains("block") {
        62
    } else if low.contains("leech") || (low.contains("gain") && low.contains("as extra")) {
        60
    } else {
        35
    }
}
