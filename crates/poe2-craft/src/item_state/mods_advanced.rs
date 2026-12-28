//! `Alt+Ctrl+C` advanced modifier header/block parser and pool matcher.

use crate::data::{AffixSlot, CraftMod, CraftPool, ModPoolKind, normalize_stat_skeleton};
use poe2_core::text::ends_with_ascii_ci;
use std::collections::{HashMap, HashSet};

use super::ResolvedCraftMod;
use super::mods_plain::is_unrevealed_desecrated_line;
use super::range_match::{
    extract_advanced_bounds, extract_rolled_numbers, mod_stat_ranges_contain_scaled,
    mod_stat_ranges_exact_match, pick_best_mod_candidate_scored, strip_advanced_value_ranges,
};

pub(super) struct ParsedAdvancedHeader {
    slot: AffixSlot,
    affix_name: Option<String>,
    tier_rank: Option<u8>,
    is_fractured: bool,
    is_desecrated: bool,
    is_bloodmarked: bool,
    header_tags: Vec<String>,
}

pub(super) fn parse_advanced_header(line: &str) -> Option<ParsedAdvancedHeader> {
    let t = line.trim();
    if !(t.starts_with('{') && t.ends_with('}')) {
        return None;
    }
    let low = t.to_ascii_lowercase();
    if low.contains("implicit modifier")
        || low.contains("enchant modifier")
        || low.contains("rune modifier")
    {
        return None;
    }
    let slot = if low.contains("prefix modifier") || low.contains("desecrated prefix") {
        AffixSlot::Prefix
    } else if low.contains("suffix modifier") || low.contains("desecrated suffix") {
        AffixSlot::Suffix
    } else {
        return None;
    };
    let is_fractured = low.contains("fractured");
    let is_desecrated = low.contains("desecrated");

    let affix_name = t.find('"').and_then(|start| {
        let rest = &t[start + 1..];
        rest.find('"').map(|end| rest[..end].to_string())
    });

    let is_bloodmarked = low.contains("bloodmarked")
        || affix_name
            .as_deref()
            .map(|n| n.eq_ignore_ascii_case("of Blood"))
            .unwrap_or(false);

    let tier_rank = low.find("(tier:").and_then(|pos| {
        let rest = t[pos + 6..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u8>().ok()
    });

    let mut header_tags = Vec::new();
    if let Some((_, rhs)) = t.split_once('—').or_else(|| t.split_once(" - ")) {
        let rhs_clean = rhs.trim().trim_end_matches('}').trim();
        for tok in rhs_clean.split(',') {
            let tag = tok.trim().to_ascii_lowercase().replace(' ', "_");
            if !tag.is_empty() && !tag.chars().all(|c| c.is_ascii_digit() || c == '%') {
                header_tags.push(tag);
            }
        }
    }

    Some(ParsedAdvancedHeader {
        slot,
        affix_name,
        tier_rank,
        is_fractured,
        is_desecrated,
        is_bloodmarked,
        header_tags,
    })
}

pub(super) type TierRankCache<'a> = HashMap<(ModPoolKind, &'a str, AffixSlot), [u128; 2]>;

/// Strips trailing `(fractured)` / `(desecrated)` / `(unscalable)` / `(augmented)` tags in any order.
pub(super) fn strip_trailing_mod_tags(raw: &str) -> (&str, bool, bool) {
    let mut cur = raw.trim();
    let mut is_fractured = false;
    let mut is_desecrated = false;
    loop {
        if ends_with_ascii_ci(cur, "(fractured)") {
            is_fractured = true;
            cur = cur[..cur.len() - "(fractured)".len()].trim_end();
        } else if ends_with_ascii_ci(cur, "(desecrated)") {
            is_desecrated = true;
            cur = cur[..cur.len() - "(desecrated)".len()].trim_end();
        } else {
            let mut stripped_neutral = false;
            for neutral in [
                "(unscalable)",
                "(augmented)",
                "(forgemarked)",
                "(unmet)",
                "(scourged)",
                "(mutated)",
            ] {
                if ends_with_ascii_ci(cur, neutral) {
                    cur = cur[..cur.len() - neutral.len()].trim_end();
                    stripped_neutral = true;
                    break;
                }
            }
            if !stripped_neutral {
                break;
            }
        }
    }
    (cur, is_fractured, is_desecrated)
}

pub(super) fn parse_advanced_explicit_mods<'a>(
    sections: &[Vec<&str>],
    pool: Option<&'a CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Vec<ResolvedCraftMod> {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();

    for sec in sections {
        let mut cur_hdr: Option<ParsedAdvancedHeader> = None;
        let mut cur_lines: Vec<String> = Vec::new();

        let mut flush = |hdr: Option<ParsedAdvancedHeader>,
                         lines: &mut Vec<String>,
                         out: &mut Vec<ResolvedCraftMod>| {
            if let Some(h) = hdr {
                let joined = lines.join("\n");
                let clean_display = strip_advanced_value_ranges(&joined);
                let is_unrev = is_unrevealed_desecrated_line(&clean_display)
                    || (h.is_desecrated && clean_display.is_empty());
                let matched = if is_unrev {
                    None
                } else {
                    pool.and_then(|p| {
                        match_mod_for_advanced(
                            p,
                            &h,
                            lines,
                            &tag_refs,
                            ilvl,
                            catalyst,
                            tier_cache,
                        )
                    })
                };
                let clean_low = clean_display.to_ascii_lowercase();
                let looks_trigger = line_looks_like_bloodmarked_trigger(&clean_low);
                let is_bloodmarked = h.is_bloodmarked
                    || matched
                        .map(|m| m.pool == ModPoolKind::Bloodmarked)
                        .unwrap_or(false)
                    || looks_trigger;
                let grants_skill = matched.map(CraftMod::grants_skill).unwrap_or_else(|| {
                    clean_low.contains("grants skill:")
                        || (is_bloodmarked && (looks_trigger || clean_low.contains("trigger ")))
                });
                let (mod_id, group, tier_ilvl, mod_tags, added_tags) = if let Some(m) = matched {
                    let pool_mod_tags: Vec<String> = match pool {
                        Some(p) => p.mod_tags_iter(m).map(str::to_string).collect(),
                        None => m.mod_tags.clone(),
                    };
                    let pool_added_tags: Vec<String> = match pool {
                        Some(p) => p.mod_added_tags_iter(m).map(str::to_string).collect(),
                        None => m.added_tags.clone(),
                    };
                    (
                        Some(m.id.clone()),
                        m.group.clone(),
                        Some(m.level),
                        if pool_mod_tags.is_empty() {
                            h.header_tags.clone()
                        } else {
                            pool_mod_tags
                        },
                        pool_added_tags,
                    )
                } else {
                    (
                        None,
                        if is_unrev {
                            "UnrevealedDesecrated".to_string()
                        } else {
                            h.affix_name.clone().unwrap_or_default()
                        },
                        None,
                        if is_unrev && h.header_tags.is_empty() {
                            vec!["unveiled_mod".to_string()]
                        } else {
                            h.header_tags.clone()
                        },
                        Vec::new(),
                    )
                };
                let display_line = if clean_display.is_empty() && is_unrev {
                    if h.slot == AffixSlot::Suffix {
                        "Desecrated Suffix".to_string()
                    } else {
                        "Desecrated Prefix".to_string()
                    }
                } else {
                    clean_display
                };
                out.push(ResolvedCraftMod {
                    index: out.len(),
                    mod_id,
                    group,
                    slot: h.slot,
                    affix_name: h.affix_name,
                    tier_rank: h.tier_rank,
                    tier_ilvl,
                    is_fractured: h.is_fractured
                        || lines.iter().any(|l| strip_trailing_mod_tags(l).1),
                    is_desecrated: h.is_desecrated
                        || lines.iter().any(|l| strip_trailing_mod_tags(l).2)
                        || is_unrev,
                    is_unrevealed_desecrated: is_unrev,
                    is_bloodmarked,
                    grants_skill,
                    mod_tags,
                    added_tags,
                    line: display_line,
                });
            }
            lines.clear();
        };

        for &line in sec {
            if let Some(hdr) = parse_advanced_header(line) {
                flush(cur_hdr.take(), &mut cur_lines, &mut out);
                cur_hdr = Some(hdr);
            } else if line.starts_with('{') && line.ends_with('}') {
                // Non-explicit advanced header (e.g. Implicit/Enchant mixed in): close current block.
                flush(cur_hdr.take(), &mut cur_lines, &mut out);
            } else if line.starts_with('(') && line.ends_with(')') {
                // Skip Alt+Ctrl+C parenthesized keyword reminder lines so they never pollute
                // mod skeletons, rolled numbers, or advanced bounds.
                continue;
            } else if is_unrevealed_desecrated_line(line) {
                if cur_hdr
                    .as_ref()
                    .is_some_and(|h| h.is_desecrated && cur_lines.is_empty())
                {
                    // Body line belonging to the immediately preceding `{ Desecrated ... }` header.
                    cur_lines.push(line.to_string());
                    flush(cur_hdr.take(), &mut cur_lines, &mut out);
                } else {
                    // Bare unrevealed line directly after a revealed mod (no header): flush previous
                    // mod first, then push the unrevealed desecrated entry!
                    flush(cur_hdr.take(), &mut cur_lines, &mut out);
                    let slot = if line.to_ascii_lowercase().contains("prefix") {
                        AffixSlot::Prefix
                    } else if line.to_ascii_lowercase().contains("suffix") {
                        AffixSlot::Suffix
                    } else {
                        AffixSlot::Unknown
                    };
                    out.push(ResolvedCraftMod {
                        index: out.len(),
                        mod_id: None,
                        group: "UnrevealedDesecrated".to_string(),
                        slot,
                        affix_name: None,
                        tier_rank: None,
                        tier_ilvl: None,
                        is_fractured: false,
                        is_desecrated: true,
                        is_unrevealed_desecrated: true,
                        is_bloodmarked: false,
                        grants_skill: false,
                        mod_tags: vec!["unveiled_mod".to_string()],
                        added_tags: Vec::new(),
                        line: line.to_string(),
                    });
                }
            } else if cur_hdr.is_some() {
                cur_lines.push(line.to_string());
            }
        }
        flush(cur_hdr, &mut cur_lines, &mut out);
    }

    out
}

pub(super) fn line_looks_like_bloodmarked_trigger(clean_lower: &str) -> bool {
    clean_lower.lines().any(|ln| {
        let t = ln.trim();
        t.starts_with("trigger ") || t.contains(" to trigger ")
    })
}

fn filter_candidates_for_header_pool<'a>(
    cands: &[&'a CraftMod],
    hdr: &ParsedAdvancedHeader,
) -> Vec<&'a CraftMod> {
    if hdr.is_bloodmarked {
        let blood: Vec<&'a CraftMod> = cands
            .iter()
            .copied()
            .filter(|m| m.pool == ModPoolKind::Bloodmarked)
            .collect();
        if !blood.is_empty() {
            return blood;
        }
    } else if hdr.is_desecrated {
        let veiled: Vec<&'a CraftMod> = cands
            .iter()
            .copied()
            .filter(|m| m.pool == ModPoolKind::Veiled)
            .collect();
        if !veiled.is_empty() {
            return veiled;
        }
    }
    cands.to_vec()
}

fn candidate_matches_ranges(
    pool: Option<&CraftPool>,
    m: &CraftMod,
    rolled_nums: &[f64],
    adv_bounds: &[(f64, f64)],
    catalyst: Option<(u8, &str)>,
) -> bool {
    if !adv_bounds.is_empty() && mod_stat_ranges_exact_match(pool, m, adv_bounds, catalyst) {
        return true;
    }
    !rolled_nums.is_empty() && mod_stat_ranges_contain_scaled(pool, m, rolled_nums, catalyst)
}

fn match_mod_for_advanced<'a>(
    pool: &'a CraftPool,
    hdr: &ParsedAdvancedHeader,
    lines: &[String],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> Option<&'a CraftMod> {
    let line_skels: Vec<String> = lines.iter().map(|l| normalize_stat_skeleton(l)).collect();
    let line_skel_ids: Vec<Option<u32>> = line_skels
        .iter()
        .map(|s| pool.stat_skeleton_id(s))
        .collect();
    let rolled_nums: Vec<f64> = lines
        .iter()
        .flat_map(|l| extract_rolled_numbers(l))
        .collect();
    let adv_bounds: Vec<(f64, f64)> = lines
        .iter()
        .flat_map(|l| extract_advanced_bounds(l))
        .collect();
    let prefer_pool = if hdr.is_bloodmarked {
        Some(ModPoolKind::Bloodmarked)
    } else if hdr.is_desecrated {
        Some(ModPoolKind::Veiled)
    } else {
        None
    };

    let mut best_from_name: Option<(&'a CraftMod, i32)> = None;

    if let Some(ref name) = hdr.affix_name {
        let mut raw_cands = pool.find_mods_by_affix_name(name);
        raw_cands.retain(|m| pool.mod_slot(m) == hdr.slot);
        let pool_cands = filter_candidates_for_header_pool(&raw_cands, hdr);
        best_from_name = pick_best_mod_candidate_scored(
            Some(pool),
            &pool_cands,
            &line_skels,
            Some(&line_skel_ids),
            &rolled_nums,
            &adv_bounds,
            tag_refs,
            ilvl,
            hdr.tier_rank,
            prefer_pool,
            catalyst,
            tier_cache,
        );
        // If desecrated mod unveiled a regular ModItem entry and Veiled subset missed range/match,
        // also check full `raw_cands`.
        if hdr.is_desecrated
            && pool_cands.len() < raw_cands.len()
            && best_from_name
                .map(|(m, _)| {
                    !rolled_nums.is_empty()
                        && !candidate_matches_ranges(
                            Some(pool),
                            m,
                            &rolled_nums,
                            &adv_bounds,
                            catalyst,
                        )
                })
                .unwrap_or(true)
            && let Some(full_best) = pick_best_mod_candidate_scored(
                Some(pool),
                &raw_cands,
                &line_skels,
                Some(&line_skel_ids),
                &rolled_nums,
                &adv_bounds,
                tag_refs,
                ilvl,
                hdr.tier_rank,
                prefer_pool,
                catalyst,
                tier_cache,
            )
            && best_from_name.map(|(_, s)| full_best.1 > s).unwrap_or(true)
        {
            best_from_name = Some(full_best);
        }

        // Fast return ONLY when affix-name match also passes range containment / exact bounds
        // (or has no numeric values to validate). Otherwise also check `find_mods_by_stat_line`!
        if let Some((m, _)) = best_from_name
            && (rolled_nums.is_empty()
                || candidate_matches_ranges(Some(pool), m, &rolled_nums, &adv_bounds, catalyst))
        {
            return Some(m);
        }
    }

    // Stat-line lookup (also runs as fallback when affix-name candidate failed range validation!).
    let mut best_from_stat: Option<(&'a CraftMod, i32)> = None;
    if let Some(first_skel) = line_skels.first()
        && let Some((_, cand_indices, _)) = pool.stat_skeleton_lookup(first_skel)
    {
        let raw_cands: Vec<&'a CraftMod> = cand_indices
            .iter()
            .map(|&idx| &pool.mods[idx as usize])
            .filter(|m| pool.mod_slot(m) == hdr.slot)
            .collect();
        let pool_cands = filter_candidates_for_header_pool(&raw_cands, hdr);
        best_from_stat = pick_best_mod_candidate_scored(
            Some(pool),
            &pool_cands,
            &line_skels,
            Some(&line_skel_ids),
            &rolled_nums,
            &adv_bounds,
            tag_refs,
            ilvl,
            hdr.tier_rank,
            prefer_pool,
            catalyst,
            tier_cache,
        );
        if hdr.is_desecrated
            && pool_cands.len() < raw_cands.len()
            && best_from_stat
                .map(|(m, _)| {
                    !rolled_nums.is_empty()
                        && !candidate_matches_ranges(
                            Some(pool),
                            m,
                            &rolled_nums,
                            &adv_bounds,
                            catalyst,
                        )
                })
                .unwrap_or(true)
            && let Some(full_best) = pick_best_mod_candidate_scored(
                Some(pool),
                &raw_cands,
                &line_skels,
                Some(&line_skel_ids),
                &rolled_nums,
                &adv_bounds,
                tag_refs,
                ilvl,
                hdr.tier_rank,
                prefer_pool,
                catalyst,
                tier_cache,
            )
            && best_from_stat.map(|(_, s)| full_best.1 > s).unwrap_or(true)
        {
            best_from_stat = Some(full_best);
        }
    }

    match (best_from_name, best_from_stat) {
        (Some((mn, sn)), Some((ms, ss))) => {
            let n_ok =
                candidate_matches_ranges(Some(pool), mn, &rolled_nums, &adv_bounds, catalyst);
            let s_ok =
                candidate_matches_ranges(Some(pool), ms, &rolled_nums, &adv_bounds, catalyst);
            if s_ok && !n_ok {
                Some(ms)
            } else if n_ok && !s_ok {
                Some(mn)
            } else if ss > sn {
                Some(ms)
            } else {
                Some(mn)
            }
        }
        (Some((mn, _)), None) => Some(mn),
        (None, Some((ms, _))) => Some(ms),
        (None, None) => None,
    }
}
