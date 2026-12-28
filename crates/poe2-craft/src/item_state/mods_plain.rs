//! Plain `Ctrl+C` explicit modifier parser, Magic title refinement, desecrated/stamp helpers, and slot heuristics.

use crate::data::{
    AffixSlot, CraftBase, CraftMod, CraftPool, ModPoolKind, normalize_stat_skeleton,
};
use std::collections::HashSet;

use super::ResolvedCraftMod;
use super::hybrid::{first_stat_range_of_scaled, range_contains};
use super::item_meta::{is_balanced_reminder_line, is_base_implicit_granted_skill};
use super::mods_advanced::{
    TierRankCache, line_looks_like_bloodmarked_trigger, strip_trailing_mod_tags,
};
use super::range_match::{
    BestCandidateMatch, candidate_tier_rank_in_pool, extract_advanced_bounds,
    extract_rolled_numbers, mod_stat_ranges_contain_scaled, pick_best_mod_candidate_detailed,
    strip_advanced_value_ranges,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn parse_plain_explicit_mods<'a>(
    sections: &[Vec<&str>],
    pool: Option<&'a CraftPool>,
    base_meta: Option<&CraftBase>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    strip_adv_ranges: bool,
    allow_multiline_merge: bool,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) -> (Vec<ResolvedCraftMod>, bool) {
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut plain_slot_ambiguous = false;
    let mut cand_buf: Vec<&'a CraftMod> = Vec::new();
    let mut multi_buf: Vec<&'a CraftMod> = Vec::new();

    for sec in sections {
        let lines: Vec<&str> = sec
            .iter()
            .copied()
            .filter(|raw| {
                !is_balanced_reminder_line(raw) && !(raw.starts_with('{') && raw.ends_with('}'))
            })
            .collect();
        let mut used = vec![false; lines.len()];

        // Precompute cleaned text, flags, skeletons, and skeleton IDs once per section line
        // so non-adjacent multi-line hybrid matching does zero redundant work.
        let line_meta: Vec<(&str, bool, bool, String, Option<u32>)> = lines
            .iter()
            .map(|&raw| {
                let (clean, f, d) = strip_trailing_mod_tags(raw);
                let skel = normalize_stat_skeleton(clean);
                let sid = pool.and_then(|p| p.stat_skeleton_id(&skel));
                (clean, f, d, skel, sid)
            })
            .collect();

        for i in 0..lines.len() {
            if used[i] {
                continue;
            }
            let raw = lines[i];
            if is_unrevealed_desecrated_line(raw) {
                used[i] = true;
                let low = raw.to_ascii_lowercase();
                let slot = if low.contains("prefix") {
                    AffixSlot::Prefix
                } else if low.contains("suffix") {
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
                    line: raw.to_string(),
                });
                continue;
            }

            let (clean_first, is_fractured, is_desecrated, ref first_skel, _) = line_meta[i];
            let prefer_pool = if is_desecrated {
                Some(ModPoolKind::Veiled)
            } else {
                None
            };

            let first_lookup = pool.and_then(|p| p.stat_skeleton_lookup(first_skel));

            // 1) Try merging contiguous adjacent unused lines (k = 3, then k = 2) ONLY when
            //    `allow_multiline_merge` is enabled (skipped on plain Ctrl+C Magic items so
            //    `refine_magic_mods_from_title` merges true 2/3-line Magic hybrids authoritatively)
            //    AND the first line's skeleton bucket contains at least one multi-line `CraftMod`.
            let mut merged_match: Option<(Vec<usize>, BestCandidateMatch<'a>, String)> = None;
            if allow_multiline_merge
                && let (Some(p), Some((first_skel_id, first_cands_idx, true))) =
                    (pool, first_lookup)
            {
                let max_k = 3usize.min(lines.len() - i);
                for k in (2..=max_k).rev() {
                    if (0..k).any(|off| {
                        let idx = i + off;
                        used[idx]
                            || is_unrevealed_desecrated_line(lines[idx])
                            || line_meta[idx].1 != is_fractured
                            || line_meta[idx].2 != is_desecrated
                    }) {
                        continue;
                    }
                    let idxs: Vec<usize> = (i..i + k).collect();
                    let cleans: Vec<&str> = idxs.iter().map(|&idx| line_meta[idx].0).collect();
                    let skels: Vec<String> =
                        idxs.iter().map(|&idx| line_meta[idx].3.clone()).collect();
                    let skel_ids: Vec<Option<u32>> =
                        idxs.iter().map(|&idx| line_meta[idx].4).collect();
                    let nums: Vec<f64> = cleans
                        .iter()
                        .flat_map(|c| extract_rolled_numbers(c))
                        .collect();

                    multi_buf.clear();
                    for &midx in first_cands_idx {
                        let m = &p.mods[midx as usize];
                        if m.stats.len() != k
                            || !p.is_mod_eligible(m, &tag_refs)
                            || (ilvl > 0 && m.level > ilvl)
                            || (!is_desecrated && m.pool == ModPoolKind::Veiled)
                        {
                            continue;
                        }
                        if let Some(m_sids) = p.mod_stat_skel_ids(m) {
                            let skel_eq = m_sids.len() == k
                                && m_sids
                                    .iter()
                                    .zip(skel_ids.iter())
                                    .all(|(&msid, &lsid)| lsid == Some(msid));
                            if !skel_eq {
                                continue;
                            }
                        }
                        // Only merge numeric hybrids when rolled values fit a single multi-line tier.
                        if nums.is_empty()
                            || mod_stat_ranges_contain_scaled(Some(p), m, &nums, catalyst)
                        {
                            multi_buf.push(m);
                        }
                    }

                    if let Some(best) = pick_best_mod_candidate_detailed(
                        Some(p),
                        &multi_buf,
                        &skels,
                        Some(&skel_ids),
                        &nums,
                        &[],
                        &tag_refs,
                        ilvl,
                        None,
                        prefer_pool,
                        catalyst,
                        tier_cache,
                    ) {
                        let joined = if strip_adv_ranges {
                            cleans
                                .iter()
                                .map(|c| strip_advanced_value_ranges(c))
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            cleans.join("\n")
                        };
                        merged_match = Some((idxs, best, joined));
                        break;
                    }
                }

                // 2) R02-07: Non-adjacent multi-line hybrid matching when contiguous match misses
                //    (e.g. another stat line sits between `% increased Physical Damage` and `+Accuracy`).
                if merged_match.is_none() {
                    let mut best_nonadj: Option<(Vec<usize>, BestCandidateMatch<'a>, String)> =
                        None;
                    let mut seen_m_sids: Vec<&[u32]> = Vec::new();
                    for k in [3usize, 2usize] {
                        seen_m_sids.clear();
                        for &midx in first_cands_idx {
                            let m = &p.mods[midx as usize];
                            if m.stats.len() != k
                                || !p.is_mod_eligible(m, &tag_refs)
                                || (ilvl > 0 && m.level > ilvl)
                                || (!is_desecrated && m.pool == ModPoolKind::Veiled)
                            {
                                continue;
                            }
                            let Some(m_sids) = p.mod_stat_skel_ids(m) else {
                                continue;
                            };
                            if m_sids.len() != k || seen_m_sids.contains(&m_sids) {
                                continue;
                            }
                            seen_m_sids.push(m_sids);
                            let Some(pos_first) =
                                m_sids.iter().position(|&sid| sid == first_skel_id)
                            else {
                                continue;
                            };
                            let mut matched_idxs = vec![usize::MAX; k];
                            matched_idxs[pos_first] = i;
                            let mut ok = true;
                            for (slot_pos, &want_sid) in m_sids.iter().enumerate() {
                                if slot_pos == pos_first {
                                    continue;
                                }
                                if let Some(j) = ((i + 1)..lines.len()).find(|&j| {
                                    !used[j]
                                        && !matched_idxs.contains(&j)
                                        && !is_unrevealed_desecrated_line(lines[j])
                                        && line_meta[j].1 == is_fractured
                                        && line_meta[j].2 == is_desecrated
                                        && line_meta[j].4 == Some(want_sid)
                                }) {
                                    matched_idxs[slot_pos] = j;
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if !ok {
                                continue;
                            }
                            let ordered_cleans: Vec<&str> =
                                matched_idxs.iter().map(|&idx| line_meta[idx].0).collect();
                            let ordered_nums: Vec<f64> = ordered_cleans
                                .iter()
                                .flat_map(|c| extract_rolled_numbers(c))
                                .collect();
                            // Collect all eligible candidates in `first_cands_idx` matching this exact stat tuple
                            // so ties across tiers are detected accurately!
                            multi_buf.clear();
                            for &cidx in first_cands_idx {
                                let cm = &p.mods[cidx as usize];
                                if cm.stats.len() == k
                                    && p.is_mod_eligible(cm, &tag_refs)
                                    && (ilvl == 0 || cm.level <= ilvl)
                                    && (is_desecrated || cm.pool != ModPoolKind::Veiled)
                                    && p.mod_stat_skel_ids(cm) == Some(m_sids)
                                    && (ordered_nums.is_empty()
                                        || mod_stat_ranges_contain_scaled(
                                            Some(p),
                                            cm,
                                            &ordered_nums,
                                            catalyst,
                                        ))
                                {
                                    multi_buf.push(cm);
                                }
                            }
                            if multi_buf.is_empty() {
                                continue;
                            }
                            let ordered_skels: Vec<String> = matched_idxs
                                .iter()
                                .map(|&idx| line_meta[idx].3.clone())
                                .collect();
                            let ordered_sids: Vec<Option<u32>> =
                                matched_idxs.iter().map(|&idx| line_meta[idx].4).collect();
                            if let Some(best) = pick_best_mod_candidate_detailed(
                                Some(p),
                                &multi_buf,
                                &ordered_skels,
                                Some(&ordered_sids),
                                &ordered_nums,
                                &[],
                                &tag_refs,
                                ilvl,
                                None,
                                prefer_pool,
                                catalyst,
                                tier_cache,
                            ) {
                                let joined = if strip_adv_ranges {
                                    ordered_cleans
                                        .iter()
                                        .map(|c| strip_advanced_value_ranges(c))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                } else {
                                    ordered_cleans.join("\n")
                                };
                                if best_nonadj
                                    .as_ref()
                                    .is_none_or(|(_, prev, _)| best.score > prev.score)
                                {
                                    best_nonadj = Some((matched_idxs, best, joined));
                                }
                            }
                        }
                        if best_nonadj.is_some() {
                            break;
                        }
                    }
                    merged_match = best_nonadj;
                }
            }

            let (clean_owned, matched_detail) = if let Some((idxs, best, joined)) = merged_match {
                for idx in idxs {
                    used[idx] = true;
                }
                (joined, Some(best))
            } else {
                used[i] = true;
                let single = if let (Some(p), Some((first_skel_id, first_cands_idx, _))) =
                    (pool, first_lookup)
                {
                    cand_buf.clear();
                    cand_buf.extend(first_cands_idx.iter().map(|&idx| &p.mods[idx as usize]));
                    let skels = std::slice::from_ref(first_skel);
                    let skel_ids = [Some(first_skel_id)];
                    let nums = extract_rolled_numbers(clean_first);
                    let adv_bounds = if strip_adv_ranges {
                        extract_advanced_bounds(clean_first)
                    } else {
                        Vec::new()
                    };
                    pick_best_mod_candidate_detailed(
                        Some(p),
                        &cand_buf,
                        skels,
                        Some(&skel_ids),
                        &nums,
                        &adv_bounds,
                        &tag_refs,
                        ilvl,
                        None,
                        prefer_pool,
                        catalyst,
                        tier_cache,
                    )
                } else {
                    None
                };
                let display = if strip_adv_ranges {
                    strip_advanced_value_ranges(clean_first)
                } else {
                    clean_first.to_string()
                };
                (display, single)
            };

            let matched = matched_detail.as_ref().map(|d| d.best);
            let disagrees_on_level = !strip_adv_ranges
                && matched_detail
                    .as_ref()
                    .is_some_and(|d| d.disagrees_on_level);
            let disagrees_on_slot =
                !strip_adv_ranges && matched_detail.as_ref().is_some_and(|d| d.disagrees_on_slot);
            if disagrees_on_slot {
                plain_slot_ambiguous = true;
            }

            let clean_low = clean_owned.to_ascii_lowercase();
            let looks_trigger = line_looks_like_bloodmarked_trigger(&clean_low);
            let is_base_imp_skill = is_base_implicit_granted_skill(&clean_owned, base_meta);
            let is_bloodmarked = matched
                .map(|m| m.pool == ModPoolKind::Bloodmarked)
                .unwrap_or(false)
                || clean_low.contains("bloodmarked")
                || (!is_base_imp_skill
                    && clean_owned.starts_with("Grants Skill:")
                    && !clean_owned.contains("Level "))
                || looks_trigger;
            let grants_skill = matched.map(CraftMod::grants_skill).unwrap_or_else(|| {
                (!is_base_imp_skill && clean_low.contains("grants skill:")) || looks_trigger
            });

            let (mod_id, group, slot, affix_name, tier_ilvl, mod_tags, added_tags) =
                if let Some(m) = matched {
                    let pool_mod_tags = match pool {
                        Some(p) => p.mod_tags_iter(m).map(str::to_string).collect(),
                        None => m.mod_tags.clone(),
                    };
                    let pool_added_tags = match pool {
                        Some(p) => p.mod_added_tags_iter(m).map(str::to_string).collect(),
                        None => m.added_tags.clone(),
                    };
                    let slot = if disagrees_on_slot {
                        AffixSlot::Unknown
                    } else {
                        pool.map_or_else(|| m.slot(), |p| p.mod_slot(m))
                    };
                    (
                        if disagrees_on_level || disagrees_on_slot {
                            None
                        } else {
                            Some(m.id.clone())
                        },
                        if disagrees_on_slot {
                            String::new()
                        } else {
                            m.group.clone()
                        },
                        slot,
                        if m.name.is_empty() || disagrees_on_level || disagrees_on_slot {
                            None
                        } else {
                            Some(m.name.clone())
                        },
                        if disagrees_on_level || disagrees_on_slot {
                            None
                        } else {
                            Some(m.level)
                        },
                        pool_mod_tags,
                        pool_added_tags,
                    )
                } else {
                    (
                        None,
                        String::new(),
                        heuristic_slot_from_line(&clean_owned),
                        None,
                        None,
                        Vec::new(),
                        Vec::new(),
                    )
                };

            let tier_rank = if disagrees_on_level || disagrees_on_slot {
                None
            } else {
                matched.and_then(|m| {
                    pool.and_then(|p| candidate_tier_rank_in_pool(p, m, &tag_refs, tier_cache))
                })
            };

            out.push(ResolvedCraftMod {
                index: out.len(),
                mod_id,
                group,
                slot,
                affix_name,
                tier_rank,
                tier_ilvl,
                is_fractured,
                is_desecrated,
                is_unrevealed_desecrated: false,
                is_bloodmarked,
                grants_skill,
                mod_tags,
                added_tags,
                line: clean_owned,
            });
        }
    }

    (out, plain_slot_ambiguous)
}

pub(super) fn is_unrevealed_desecrated_line(line: &str) -> bool {
    let low = line.trim().to_ascii_lowercase();
    low == "desecrated prefix"
        || low == "desecrated suffix"
        || low == "desecrated modifier"
        || low.contains("unrevealed desecrated")
        || low.contains("desecrated prefix (unrevealed)")
        || low.contains("desecrated suffix (unrevealed)")
}

/// Finds a case-insensitive word-boundary match of `needle` inside `haystack`.
fn find_word_boundary_ci(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    let h_low = haystack.to_ascii_lowercase();
    let n_low = needle.to_ascii_lowercase();
    if n_low.is_empty() || n_low.len() > h_low.len() {
        return None;
    }
    let mut off = 0usize;
    while let Some(rel) = h_low[off..].find(&n_low) {
        let start = off + rel;
        let end = start + n_low.len();
        let left_ok = start == 0
            || haystack[..start]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
        let right_ok = end == haystack.len()
            || haystack[end..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace);
        if left_ok && right_ok {
            return Some((start, end));
        }
        off = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
        if off >= h_low.len() {
            break;
        }
    }
    None
}

/// Resolves a Magic item's exact Prefix and Suffix mods from its title
/// (e.g. `"Bully's Vagabond Armour of the Lizard"`, `"Bully's Fists of Stone of the Lizard"`,
/// renamed bases, Jewel/Flask/Charm, 3-line hybrids, and merged Prefix+Suffix Rarity)
/// using O(1) affix-name lookup and interned skeleton IDs.
#[allow(clippy::too_many_arguments)]
pub(super) fn refine_magic_mods_from_title<'a>(
    item_name: &str,
    base_name: &str,
    explicit_mods: &mut Vec<ResolvedCraftMod>,
    pool: &'a CraftPool,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
    tier_cache: &mut TierRankCache<'a>,
) {
    let base_trim = base_name.trim();
    if base_trim.is_empty() || explicit_mods.is_empty() {
        return;
    }
    let (title, lead_off) = CraftPool::strip_leading_qualifiers(item_name);
    if title.is_empty() {
        return;
    }
    let (base_start, base_end) =
        if let Some((_, s, e)) = pool.find_base_span_in_magic_name(item_name) {
            if s >= lead_off && e <= lead_off + title.len() {
                (s - lead_off, e - lead_off)
            } else {
                let Some(span) = find_word_boundary_ci(title, base_trim) else {
                    return;
                };
                span
            }
        } else {
            let Some(span) = find_word_boundary_ci(title, base_trim) else {
                return;
            };
            span
        };

    let prefix_name = title
        .get(..base_start)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let suffix_name = title
        .get(base_end..)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut stamped = vec![false; explicit_mods.len()];

    for (want_name_opt, want_slot) in [
        (prefix_name, AffixSlot::Prefix),
        (suffix_name, AffixSlot::Suffix),
    ] {
        let Some(want_name) = want_name_opt else {
            continue;
        };
        // P03-04 + R02-10: O(1) CSR lookup by affix name, covering Item, Jewel, Flask, and Charm pools!
        let cands: Vec<&'a CraftMod> = pool
            .find_mods_by_affix_name(want_name)
            .into_iter()
            .filter(|m| {
                matches!(
                    m.pool,
                    ModPoolKind::Item
                        | ModPoolKind::Jewel
                        | ModPoolKind::Flask
                        | ModPoolKind::Charm
                ) && pool.mod_slot(m) == want_slot
                    && pool.is_mod_eligible(m, &tag_refs)
                    && (ilvl == 0 || m.level <= ilvl)
            })
            .collect();
        if cands.is_empty() {
            continue;
        }

        // 1) Try matching an unstamped existing `ResolvedCraftMod` (single or already-merged multi-line).
        let mut applied = false;
        for (idx, rm) in explicit_mods.iter_mut().enumerate() {
            if stamped[idx] || rm.is_unrevealed_desecrated {
                continue;
            }
            let lines: Vec<&str> = rm
                .line
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let skel_ids: Vec<Option<u32>> = lines
                .iter()
                .map(|l| pool.stat_skeleton_id(&normalize_stat_skeleton(l)))
                .collect();
            let nums: Vec<f64> = lines
                .iter()
                .flat_map(|l| extract_rolled_numbers(l))
                .collect();
            if let Some(best) = pick_magic_title_candidate(pool, &cands, &skel_ids, &nums, catalyst)
            {
                stamp_resolved_from_craft_mod(rm, best, pool, &tag_refs, tier_cache);
                stamped[idx] = true;
                applied = true;
                break;
            }
        }
        if applied {
            continue;
        }

        // 2) R02-10: Support both 3-line and 2-line Magic hybrids parsed as separate unstamped lines!
        let unstamped_singles: Vec<(usize, Option<u32>)> = explicit_mods
            .iter()
            .enumerate()
            .filter(|&(idx, rm)| {
                !stamped[idx] && !rm.is_unrevealed_desecrated && !rm.line.contains('\n')
            })
            .map(|(idx, rm)| {
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(&rm.line));
                (idx, sid)
            })
            .collect();

        let mut merged_multi: Option<(Vec<usize>, &'a CraftMod)> = None;
        for k in [3usize, 2usize] {
            if unstamped_singles.len() < k {
                continue;
            }
            let mut best_k: Option<(Vec<usize>, &'a CraftMod, i32)> = None;
            for &m in &cands {
                if m.stats.len() != k {
                    continue;
                }
                let Some(m_sids) = pool.mod_stat_skel_ids(m) else {
                    continue;
                };
                if m_sids.len() != k {
                    continue;
                }
                let mut picked: Vec<usize> = Vec::with_capacity(k);
                let mut ok = true;
                for &want_sid in m_sids {
                    if let Some(&(mod_idx, _)) = unstamped_singles
                        .iter()
                        .find(|&&(mi, sid)| sid == Some(want_sid) && !picked.contains(&mi))
                    {
                        picked.push(mod_idx);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                let nums: Vec<f64> = picked
                    .iter()
                    .flat_map(|&mi| extract_rolled_numbers(&explicit_mods[mi].line))
                    .collect();
                let mut score = 40;
                if !nums.is_empty()
                    && mod_stat_ranges_contain_scaled(Some(pool), m, &nums, catalyst)
                {
                    score += 60;
                }
                if best_k.as_ref().is_none_or(|(_, _, bs)| score > *bs) {
                    best_k = Some((picked, m, score));
                }
            }
            if let Some((picked, best_m, _)) = best_k {
                merged_multi = Some((picked, best_m));
                break;
            }
        }
        if let Some((picked, best_m)) = merged_multi {
            let merged_line = picked
                .iter()
                .map(|&mi| explicit_mods[mi].line.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let keep_idx = *picked.iter().min().unwrap();
            let mut to_remove: Vec<usize> =
                picked.into_iter().filter(|&mi| mi != keep_idx).collect();
            to_remove.sort_unstable_by(|a, b| b.cmp(a));
            explicit_mods[keep_idx].line = merged_line;
            stamp_resolved_from_craft_mod(
                &mut explicit_mods[keep_idx],
                best_m,
                pool,
                &tag_refs,
                tier_cache,
            );
            stamped[keep_idx] = true;
            for drop_idx in to_remove {
                explicit_mods.remove(drop_idx);
                stamped.remove(drop_idx);
            }
            continue;
        }

        // 3) R02-10: Merged same-stat Prefix+Suffix (e.g. Prefix Rarity + Suffix Rarity rendered as
        //    one combined line on a Magic Ring/Helmet): NEVER overwrite the already-stamped Prefix!
        //    Append the resolved Suffix mod so both slots and tiers are accurately tracked.
        if want_slot == AffixSlot::Suffix {
            let mut split_add: Option<(ResolvedCraftMod,)> = None;
            for (idx, rm) in explicit_mods.iter().enumerate() {
                if !stamped[idx] || rm.slot != AffixSlot::Prefix || rm.line.contains('\n') {
                    continue;
                }
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(&rm.line));
                let nums = extract_rolled_numbers(&rm.line);
                let pre_range = rm
                    .mod_id
                    .as_deref()
                    .and_then(|id| pool.find_mod(id))
                    .and_then(|pm| first_stat_range_of_scaled(pool, pm, 0, catalyst));
                let mut best_suf: Option<(&'a CraftMod, i32)> = None;
                for &m in &cands {
                    if m.stats.len() != 1 {
                        continue;
                    }
                    let Some(m_sids) = pool.mod_stat_skel_ids(m) else {
                        continue;
                    };
                    if m_sids.len() != 1 || sid != Some(m_sids[0]) {
                        continue;
                    }
                    let mut score = 40;
                    if let (Some(&val), Some(pr), Some(sr)) = (
                        nums.first(),
                        pre_range,
                        first_stat_range_of_scaled(pool, m, 0, catalyst),
                    ) && range_contains((pr.0 + sr.0, pr.1 + sr.1), val)
                    {
                        score += 60;
                    }
                    if best_suf.is_none_or(|(_, bs)| score > bs) {
                        best_suf = Some((m, score));
                    }
                }
                if let Some((suf_m, _)) = best_suf {
                    let mut new_rm = ResolvedCraftMod {
                        index: explicit_mods.len(),
                        mod_id: None,
                        group: String::new(),
                        slot: AffixSlot::Suffix,
                        affix_name: None,
                        tier_rank: None,
                        tier_ilvl: None,
                        is_fractured: rm.is_fractured,
                        is_desecrated: rm.is_desecrated,
                        is_unrevealed_desecrated: false,
                        is_bloodmarked: false,
                        grants_skill: suf_m.grants_skill(),
                        mod_tags: Vec::new(),
                        added_tags: Vec::new(),
                        line: rm.line.clone(),
                    };
                    stamp_resolved_from_craft_mod(&mut new_rm, suf_m, pool, &tag_refs, tier_cache);
                    split_add = Some((new_rm,));
                    break;
                }
            }
            if let Some((new_rm,)) = split_add {
                explicit_mods.push(new_rm);
                stamped.push(true);
            }
        }
    }
}

fn pick_magic_title_candidate<'a>(
    pool: &'a CraftPool,
    cands: &[&'a CraftMod],
    line_skel_ids: &[Option<u32>],
    rolled_nums: &[f64],
    catalyst: Option<(u8, &str)>,
) -> Option<&'a CraftMod> {
    let mut best: Option<(&'a CraftMod, i32)> = None;
    for &m in cands {
        if m.stats.len() != line_skel_ids.len() {
            continue;
        }
        let Some(m_sids) = pool.mod_stat_skel_ids(m) else {
            continue;
        };
        if m_sids.len() != line_skel_ids.len()
            || !m_sids
                .iter()
                .zip(line_skel_ids.iter())
                .all(|(&msid, &lsid)| lsid == Some(msid))
        {
            continue;
        }
        let mut score = 40;
        if !rolled_nums.is_empty()
            && mod_stat_ranges_contain_scaled(Some(pool), m, rolled_nums, catalyst)
        {
            score += 60;
        }
        if best.is_none_or(|(_, bs)| score > bs) {
            best = Some((m, score));
        }
    }
    best.map(|(m, _)| m)
}

fn stamp_resolved_from_craft_mod<'a>(
    rm: &mut ResolvedCraftMod,
    m: &'a CraftMod,
    pool: &'a CraftPool,
    tag_refs: &HashSet<&str>,
    tier_cache: &mut TierRankCache<'a>,
) {
    rm.mod_id = Some(m.id.clone());
    rm.group = m.group.clone();
    rm.slot = pool.mod_slot(m);
    rm.affix_name = if m.name.is_empty() {
        None
    } else {
        Some(m.name.clone())
    };
    rm.tier_ilvl = Some(m.level);
    rm.tier_rank = candidate_tier_rank_in_pool(pool, m, tag_refs, tier_cache);
    rm.mod_tags = pool.mod_tags_iter(m).map(str::to_string).collect();
    rm.added_tags = pool.mod_added_tags_iter(m).map(str::to_string).collect();
}

fn heuristic_slot_from_line(line: &str) -> AffixSlot {
    let low = line.to_ascii_lowercase();
    if low.contains("to fire resistance")
        || low.contains("to cold resistance")
        || low.contains("to lightning resistance")
        || low.contains("to chaos resistance")
        || low.contains("to all elemental resistances")
        || low.contains("to strength")
        || low.contains("to dexterity")
        || low.contains("to intelligence")
        || low.contains("to all attributes")
        || low.contains("increased attack speed")
        || low.contains("increased cast speed")
        || low.contains("critical hit chance")
        || low.contains("critical damage bonus")
        || low.contains("life regeneration")
        || low.contains("mana regeneration")
        || low.contains("reduced attribute requirements")
        || low.contains("to level of all melee")
        || low.contains("to level of all projectile")
        || low.contains("grants skill:")
    {
        AffixSlot::Suffix
    } else if low.contains("to maximum life")
        || low.contains("to maximum mana")
        || low.contains("to maximum energy shield")
        || low.contains("to armour")
        || low.contains("to evasion rating")
        || low.contains("% increased armour")
        || low.contains("% increased evasion")
        || low.contains("% increased energy shield")
        || low.contains("% increased physical damage")
        || low.contains("more spell damage")
        || low.contains("increased movement speed")
        || low.starts_with("adds ")
        || low.contains("to spirit")
        || low.contains("to level of all spell")
        || low.contains("to level of all fire spell")
        || low.contains("to level of all cold spell")
        || low.contains("to level of all lightning spell")
        || low.contains("to level of all chaos spell")
        || low.contains("to level of all physical spell")
    {
        AffixSlot::Prefix
    } else {
        AffixSlot::Unknown
    }
}
