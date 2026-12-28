//! Mod candidate scoring, Catalyst range scaling, and bound/range parsing & stripping.

use crate::data::{
    CraftMod, CraftPool, ModPoolKind, is_mod_eligible_ordered, normalize_stat_skeleton,
};
use std::borrow::Cow;
use std::collections::HashSet;

use super::mods_advanced::{TierRankCache, strip_trailing_mod_tags};

pub(super) fn candidate_tier_rank_in_pool<'a>(
    pool: &'a CraftPool,
    m: &'a CraftMod,
    tag_refs: &HashSet<&str>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<u8> {
    if m.group.is_empty() {
        return None;
    }
    let m_slot = pool.mod_slot(m);
    let key = (m.pool, m.group.as_str(), m_slot);
    let mask = *tier_cache.entry(key).or_insert_with(|| {
        let mut bits = [0u128; 2];
        for &idx in pool.mods_in_group_indices(&m.group) {
            let other = &pool.mods[idx as usize];
            if other.pool == m.pool
                && pool.mod_slot(other) == m_slot
                && pool.is_mod_eligible(other, tag_refs)
            {
                let lvl = other.level;
                bits[(lvl >> 7) as usize] |= 1u128 << (lvl & 127);
            }
        }
        bits
    });
    if mask == [0, 0] {
        return None;
    }
    let lvl = m.level;
    let present = (mask[(lvl >> 7) as usize] & (1u128 << (lvl & 127))) != 0;
    if !present {
        return None;
    }
    let higher = if lvl < 128 {
        let hi0 = if lvl == 127 {
            0
        } else {
            (mask[0] >> (lvl + 1)).count_ones()
        };
        hi0 + mask[1].count_ones()
    } else {
        let s = lvl - 128;
        if s == 127 {
            0
        } else {
            (mask[1] >> (s + 1)).count_ones()
        }
    };
    Some((higher + 1).min(u8::MAX as u32) as u8)
}

pub(super) struct BestCandidateMatch<'a> {
    pub(super) best: &'a CraftMod,
    pub(super) score: i32,
    pub(super) disagrees_on_level: bool,
    pub(super) disagrees_on_slot: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pick_best_mod_candidate_scored<'a>(
    pool: Option<&'a CraftPool>,
    cands: &[&'a CraftMod],
    line_skels: &[String],
    line_skel_ids: Option<&[Option<u32>]>,
    rolled_nums: &[f64],
    adv_bounds: &[(f64, f64)],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    want_tier_rank: Option<u8>,
    prefer_pool: Option<ModPoolKind>,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<(&'a CraftMod, i32)> {
    pick_best_mod_candidate_detailed(
        pool,
        cands,
        line_skels,
        line_skel_ids,
        rolled_nums,
        adv_bounds,
        tag_refs,
        ilvl,
        want_tier_rank,
        prefer_pool,
        catalyst,
        tier_cache,
    )
    .map(|d| (d.best, d.score))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pick_best_mod_candidate_detailed<'a>(
    pool: Option<&'a CraftPool>,
    cands: &[&'a CraftMod],
    line_skels: &[String],
    line_skel_ids: Option<&[Option<u32>]>,
    rolled_nums: &[f64],
    adv_bounds: &[(f64, f64)],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    want_tier_rank: Option<u8>,
    prefer_pool: Option<ModPoolKind>,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<BestCandidateMatch<'a>> {
    if cands.is_empty() {
        return None;
    }
    let mut best: Option<BestCandidateMatch<'a>> = None;
    for &m in cands {
        let mut score: i32 = 0;

        let (all_match, any_match, same_len) = if let (Some(p), Some(lids)) = (pool, line_skel_ids)
            && let Some(mids) = p.mod_stat_skel_ids(m)
        {
            let all = !lids.is_empty()
                && lids
                    .iter()
                    .all(|&lid| lid.is_some_and(|id| mids.contains(&id)));
            let any = if all {
                true
            } else {
                lids.iter()
                    .any(|&lid| lid.is_some_and(|id| mids.contains(&id)))
            };
            (all, any, mids.len() == lids.len())
        } else {
            let mod_skels: Vec<String> =
                m.stats.iter().map(|s| normalize_stat_skeleton(s)).collect();
            let all = !line_skels.is_empty()
                && line_skels
                    .iter()
                    .all(|ls| mod_skels.iter().any(|ms| ms == ls));
            let any = if all {
                true
            } else {
                line_skels
                    .iter()
                    .any(|ls| mod_skels.iter().any(|ms| ms == ls))
            };
            (all, any, mod_skels.len() == line_skels.len())
        };

        if all_match {
            score += 40;
            if same_len {
                score += 15;
            }
        } else if any_match {
            score += 15;
        } else {
            continue;
        }

        let is_elig = match pool {
            Some(p) => p.is_mod_eligible(m, tag_refs),
            None => is_mod_eligible_ordered(m, tag_refs),
        };
        if is_elig {
            score += 30;
        }
        if ilvl == 0 || m.level <= ilvl {
            score += 10;
        }
        if !adv_bounds.is_empty() && mod_stat_ranges_exact_match(pool, m, adv_bounds, catalyst) {
            score += 80;
        }
        if !rolled_nums.is_empty() && mod_stat_ranges_contain_scaled(pool, m, rolled_nums, catalyst)
        {
            score += 50;
        }
        if let (Some(want_rank), Some(p)) = (want_tier_rank, pool)
            && let Some(cand_rank) = candidate_tier_rank_in_pool(p, m, tag_refs, tier_cache)
        {
            if cand_rank == want_rank {
                score += 12;
            } else {
                let diff = cand_rank.abs_diff(want_rank).min(4) as i32;
                score -= diff * 2;
            }
        }
        if let Some(pp) = prefer_pool
            && m.pool == pp
        {
            score += 15;
        }
        // Prefer Item/Veiled/Bloodmarked over Corrupted/auxiliary pools for explicit matching.
        match m.pool {
            ModPoolKind::Item => score += 8,
            ModPoolKind::Veiled | ModPoolKind::Bloodmarked => score += 6,
            ModPoolKind::Jewel => score += 4,
            ModPoolKind::Corrupted => score -= 10,
            ModPoolKind::Flask
            | ModPoolKind::Charm
            | ModPoolKind::AssassinCoin
            | ModPoolKind::Unknown => score -= 5,
        }

        let m_slot = pool.map_or_else(|| m.slot(), |p| p.mod_slot(m));
        match &mut best {
            None => {
                best = Some(BestCandidateMatch {
                    best: m,
                    score,
                    disagrees_on_level: false,
                    disagrees_on_slot: false,
                });
            }
            Some(cur) if score > cur.score => {
                *cur = BestCandidateMatch {
                    best: m,
                    score,
                    disagrees_on_level: false,
                    disagrees_on_slot: false,
                };
            }
            Some(cur) if score == cur.score => {
                let cur_slot = pool.map_or_else(|| cur.best.slot(), |p| p.mod_slot(cur.best));
                if m.level != cur.best.level {
                    cur.disagrees_on_level = true;
                }
                if m_slot != cur_slot {
                    cur.disagrees_on_slot = true;
                }
            }
            _ => {}
        }
    }
    best
}

pub(super) fn mod_stat_ranges_exact_match(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    adv_bounds: &[(f64, f64)],
    catalyst: Option<(u8, &str)>,
) -> bool {
    let cat_q =
        catalyst.and_then(|(q, kind)| (q > 0 && mod_matches_catalyst(pool, m, kind)).then_some(q));
    let check_exact = |(l1, h1): (f64, f64), (l2, h2): (f64, f64)| -> bool {
        let (a1, b1) = if let Some(q) = cat_q {
            scale_range_for_catalyst((l1, h1), q)
        } else if l1 <= h1 {
            (l1, h1)
        } else {
            (h1, l1)
        };
        let (a2, b2) = if l2 <= h2 { (l2, h2) } else { (h2, l2) };
        let tol = if cat_q.is_some() { 0.05 } else { 0.01 };
        (a1 - a2).abs() <= tol && (b1 - b2).abs() <= tol
    };
    if let Some(p) = pool
        && let Some(ranges) = p.mod_stat_ranges(m)
    {
        if ranges.is_empty() || ranges.len() != adv_bounds.len() {
            return false;
        }
        return ranges
            .iter()
            .zip(adv_bounds.iter())
            .all(|(&(l1, h1), &b2)| check_exact((f64::from(l1), f64::from(h1)), b2));
    }
    let ranges: Vec<(f64, f64)> = m
        .stats
        .iter()
        .flat_map(|s| extract_template_ranges(s))
        .collect();
    if ranges.is_empty() || ranges.len() != adv_bounds.len() {
        return false;
    }
    ranges
        .iter()
        .zip(adv_bounds.iter())
        .all(|(&r1, &b2)| check_exact(r1, b2))
}

pub(super) fn extract_advanced_bounds(line: &str) -> Vec<(f64, f64)> {
    let (trimmed, _, _) = strip_trailing_mod_tags(line);
    let mut out = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = trimmed[i + 1..].find(')')
        {
            let inner = &trimmed[i + 1..i + 1 + close_rel];
            if let Some((a, b)) = split_range_pair(inner) {
                out.push((a, b));
                i += close_rel + 2;
                continue;
            } else if let Ok(v) = inner.trim().parse::<f64>()
                && v.is_finite()
            {
                out.push((v, v));
                i += close_rel + 2;
                continue;
            }
        }
        if bytes[i].is_ascii_digit() {
            let start = if is_leading_negative_sign(bytes, i) {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let num_val = trimmed[start..i].parse::<f64>().ok();
            // If immediately followed by `(<lo>-<hi>)` or `(<val>)`, emit the bound range!
            if i < bytes.len()
                && bytes[i] == b'('
                && let Some(close_rel) = trimmed[i + 1..].find(')')
            {
                let inner = &trimmed[i + 1..i + 1 + close_rel];
                if let Some((a, b)) = split_range_pair(inner) {
                    out.push((a, b));
                    i += close_rel + 2;
                    continue;
                } else if let Ok(v) = inner.trim().parse::<f64>()
                    && v.is_finite()
                {
                    out.push((v, v));
                    i += close_rel + 2;
                    continue;
                }
            }
            if let Some(v) = num_val {
                out.push((v, v));
            }
            continue;
        }
        i += 1;
    }
    out
}

#[inline]
fn is_leading_negative_sign(bytes: &[u8], digit_idx: usize) -> bool {
    digit_idx > 0
        && bytes[digit_idx - 1] == b'-'
        && (digit_idx == 1 || !bytes[digit_idx - 2].is_ascii_alphanumeric())
}

/// Zero-allocation ASCII case-insensitive substring check (`needle` must be lowercase ASCII).
#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

/// Returns `true` if `m` is boosted by a PoE 2 Catalyst of `cat_kind` (e.g., `"Life Modifiers"`,
/// `"Fire Modifiers"`, `"Attack Modifiers"`, `"Defence Modifiers"`, `"Attribute Modifiers"`).
pub(super) fn mod_matches_catalyst(pool: Option<&CraftPool>, m: &CraftMod, cat_kind: &str) -> bool {
    // Unscalable modifiers (e.g., `+N to Level of all ... Skills`) are never scaled by Catalysts.
    if m.stats.iter().any(|s| {
        contains_ascii_ci(s, "to level of")
            || contains_ascii_ci(s, "unscalable")
            || contains_ascii_ci(s, "cannot ")
    }) {
        return false;
    }

    let ck = cat_kind.trim();
    let want_tags: &[&str] = if contains_ascii_ci(ck, "life and mana") {
        &["life", "mana"]
    } else if contains_ascii_ci(ck, "life") {
        &["life"]
    } else if contains_ascii_ci(ck, "mana") {
        &["mana"]
    } else if contains_ascii_ci(ck, "defence") || contains_ascii_ci(ck, "defense") {
        &["defences", "armour", "evasion", "energy_shield"]
    } else if contains_ascii_ci(ck, "physical") {
        &["physical", "physical_damage"]
    } else if contains_ascii_ci(ck, "fire") {
        &["fire", "fire_resistance"]
    } else if contains_ascii_ci(ck, "cold") {
        &["cold", "cold_resistance"]
    } else if contains_ascii_ci(ck, "lightning") {
        &["lightning", "lightning_resistance"]
    } else if contains_ascii_ci(ck, "chaos") {
        &["chaos", "chaos_damage", "chaos_resistance"]
    } else if contains_ascii_ci(ck, "elemental") {
        &[
            "elemental",
            "fire",
            "cold",
            "lightning",
            "elemental_damage",
            "elemental_resistance",
            "fire_resistance",
            "cold_resistance",
            "lightning_resistance",
        ]
    } else if contains_ascii_ci(ck, "resistance") {
        &[
            "resistance",
            "elemental_resistance",
            "fire_resistance",
            "cold_resistance",
            "lightning_resistance",
            "chaos_resistance",
        ]
    } else if contains_ascii_ci(ck, "attack") {
        &["attack"]
    } else if contains_ascii_ci(ck, "caster") {
        &["caster", "caster_damage", "caster_speed", "caster_critical"]
    } else if contains_ascii_ci(ck, "speed") {
        &["speed", "caster_speed"]
    } else if contains_ascii_ci(ck, "attribute") {
        &["attribute"]
    } else if contains_ascii_ci(ck, "critical") {
        &["critical", "caster_critical"]
    } else if contains_ascii_ci(ck, "minion") || contains_ascii_ci(ck, "necrotic") {
        &["minion", "minion_damage", "minion_speed"]
    } else if contains_ascii_ci(ck, "gem") || contains_ascii_ci(ck, "skill") {
        &["gem"]
    } else {
        return false;
    };

    let mut has_any_mod_tag = false;
    let tag_hit = match pool {
        Some(p) => p.mod_tags_iter(m).any(|t| {
            has_any_mod_tag = true;
            want_tags.iter().any(|w| t.eq_ignore_ascii_case(w))
        }),
        None => m.mod_tags.iter().any(|t| {
            has_any_mod_tag = true;
            want_tags.iter().any(|w| t.eq_ignore_ascii_case(w))
        }),
    };
    if tag_hit {
        return true;
    }
    if has_any_mod_tag {
        return false;
    }

    // Fallback for test/untagged mods: inspect stat text directly (zero heap allocations).
    m.stats.iter().any(|s| {
        (want_tags.contains(&"life") && contains_ascii_ci(s, "life"))
            || (want_tags.contains(&"mana") && contains_ascii_ci(s, "mana"))
            || (want_tags.contains(&"defences")
                && (contains_ascii_ci(s, "armour")
                    || contains_ascii_ci(s, "evasion")
                    || contains_ascii_ci(s, "energy shield")))
            || (want_tags.contains(&"physical") && contains_ascii_ci(s, "physical"))
            || (want_tags.contains(&"fire") && contains_ascii_ci(s, "fire"))
            || (want_tags.contains(&"cold") && contains_ascii_ci(s, "cold"))
            || (want_tags.contains(&"lightning") && contains_ascii_ci(s, "lightning"))
            || (want_tags.contains(&"chaos") && contains_ascii_ci(s, "chaos"))
            || (want_tags.contains(&"resistance") && contains_ascii_ci(s, "resistance"))
            || (want_tags.contains(&"attack")
                && (contains_ascii_ci(s, "attack") || contains_ascii_ci(s, "accuracy")))
            || (want_tags.contains(&"caster")
                && (contains_ascii_ci(s, "spell") || contains_ascii_ci(s, "cast")))
            || (want_tags.contains(&"speed") && contains_ascii_ci(s, "speed"))
            || (want_tags.contains(&"attribute")
                && (contains_ascii_ci(s, "strength")
                    || contains_ascii_ci(s, "dexterity")
                    || contains_ascii_ci(s, "intelligence")
                    || contains_ascii_ci(s, "all attributes")))
            || (want_tags.contains(&"critical") && contains_ascii_ci(s, "critical"))
            || (want_tags.contains(&"minion") && contains_ascii_ci(s, "minion"))
    })
}

#[inline]
fn scale_trunc(v: f64, scale: f64) -> f64 {
    let prod = v * scale;
    if prod >= 0.0 {
        (prod + 1e-9).trunc()
    } else {
        (prod - 1e-9).trunc()
    }
}

/// Scales a modifier stat range `(lo, hi)` by Catalyst quality `q` (`1 + q/100`) using PoE 2's
/// integer truncation rule for integer-bounded stats (and proportional scaling for decimals).
#[inline]
pub(super) fn scale_range_for_catalyst(r: (f64, f64), quality: u8) -> (f64, f64) {
    let (a, b) = if r.0 <= r.1 { r } else { (r.1, r.0) };
    let scale = 1.0 + f64::from(quality) / 100.0;
    if a.fract().abs() < 1e-6 && b.fract().abs() < 1e-6 {
        let sa = scale_trunc(a, scale);
        let sb = scale_trunc(b, scale);
        if sa <= sb { (sa, sb) } else { (sb, sa) }
    } else {
        let sa = a * scale;
        let sb = b * scale;
        if sa <= sb { (sa, sb) } else { (sb, sa) }
    }
}

pub(super) fn mod_stat_ranges_contain_scaled(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    rolled_nums: &[f64],
    catalyst: Option<(u8, &str)>,
) -> bool {
    let cat_q =
        catalyst.and_then(|(q, kind)| (q > 0 && mod_matches_catalyst(pool, m, kind)).then_some(q));
    let check_pair = |(lo, hi): (f64, f64), val: f64| -> bool {
        let (a, b) = if let Some(q) = cat_q {
            scale_range_for_catalyst((lo, hi), q)
        } else if lo <= hi {
            (lo, hi)
        } else {
            (hi, lo)
        };
        let tol = if cat_q.is_some() { 0.05 } else { 0.01 };
        val >= a - tol && val <= b + tol
    };
    if let Some(p) = pool
        && let Some(ranges) = p.mod_stat_ranges(m)
    {
        if ranges.is_empty() || ranges.len() != rolled_nums.len() {
            return false;
        }
        return ranges
            .iter()
            .zip(rolled_nums.iter())
            .all(|(&(lo, hi), &val)| check_pair((f64::from(lo), f64::from(hi)), val));
    }
    let ranges: Vec<(f64, f64)> = m
        .stats
        .iter()
        .flat_map(|s| extract_template_ranges(s))
        .collect();
    if ranges.is_empty() || ranges.len() != rolled_nums.len() {
        return false;
    }
    ranges
        .iter()
        .zip(rolled_nums.iter())
        .all(|(&r, &val)| check_pair(r, val))
}

pub(super) fn extract_template_ranges(stat: &str) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let bytes = stat.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = stat[i + 1..].find(')')
        {
            let inner = &stat[i + 1..i + 1 + close_rel];
            if let Some((a, b)) = split_range_pair(inner) {
                out.push((a, b));
                i += close_rel + 2;
                continue;
            }
        }
        if bytes[i].is_ascii_digit() {
            let start = if is_leading_negative_sign(bytes, i) {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = stat[start..i].parse::<f64>() {
                out.push((v, v));
            }
            continue;
        }
        i += 1;
    }
    out
}

fn split_range_pair(inner: &str) -> Option<(f64, f64)> {
    // Handle `10-20`, `-50-30`, and `-50 - -10` (skip leading `-` when finding separator `-`)
    let s = inner.trim();
    if s.is_empty() {
        return None;
    }
    let search_start = usize::from(s.starts_with('-'));
    let dash = s[search_start..].find('-')? + search_start;
    let a = s[..dash].trim().parse::<f64>().ok()?;
    let b = s[dash + 1..].trim().parse::<f64>().ok()?;
    if a.is_finite() && b.is_finite() {
        Some((a, b))
    } else {
        None
    }
}

pub(super) fn extract_rolled_numbers(line: &str) -> Vec<f64> {
    let clean: Cow<'_, str> = if line.contains('(') {
        Cow::Owned(strip_advanced_value_ranges(line))
    } else {
        Cow::Borrowed(line)
    };
    let mut out = Vec::new();
    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = if is_leading_negative_sign(bytes, i) {
                i - 1
            } else {
                i
            };
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = clean[start..i].parse::<f64>() {
                out.push(v);
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Strips `Alt+Ctrl+C` parenthesized roll ranges like `95(80-99)` -> `95`, `(unscalable)` markers,
/// and trailing modifier source tags cleanly while preserving multi-byte UTF-8 characters.
pub fn strip_advanced_value_ranges(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = text[i + 1..].find(')')
        {
            let inner = text[i + 1..i + 1 + close_rel].trim();
            if inner.eq_ignore_ascii_case("unscalable") {
                let next_i = i + close_rel + 2;
                if out.ends_with(' ') && (next_i >= bytes.len() || text[next_i..].starts_with(' '))
                {
                    out.pop();
                }
                i = next_i;
                continue;
            }
            if i > 0
                && bytes[i - 1].is_ascii_digit()
                && !inner.is_empty()
                && inner
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'+' | b' '))
                && inner.bytes().any(|c| c.is_ascii_digit())
            {
                i += close_rel + 2;
                continue;
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    let (clean, _, _) = strip_trailing_mod_tags(&out);
    clean.to_string()
}
