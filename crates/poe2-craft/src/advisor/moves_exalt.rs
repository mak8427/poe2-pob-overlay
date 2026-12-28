//! Exalt, Alchemy, Fracture move evaluators and affix-slot / tag-diff helpers.

use std::collections::HashSet;

use super::NextMoveRecommendation;
use super::moves_bone::abyssal_bone_noun_for_type;
use super::prepared::{
    PreparedMod, filter_prepared_homogenising, filter_prepared_refs_for_roll,
    format_targets_note_prepared, greater_exalt_prob_prepared, single_roll_stats_mixed_slots,
};
use super::pricing::{build_recommendation, build_recommendation_str};
use super::probability::aggregate_side_groups_for_draws;
use super::scorer::short_stat_line;
use crate::data::{AffixSlot, CraftPool};
use crate::item_state::{CraftItemState, ItemRarity};
use crate::rules::{
    AbyssalBoneTier, CraftAction, CurrencyOrb, DesecrateApplyOmens, ExaltOmens, RulesConfig,
    SideOmen, alchemy_affix_splits, collect_item_homogenising_tags, evaluate_fracturing_orb,
    orb_level_floor, validate_action,
};
use crate::wallet::WalletState;
use crate::weights::{ProbabilityEstimate, ensure_unweighted_envelope};
use poe2_core::text::clamp_prob;
use poe2_price::economy::EconomySnapshot;

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_rare_exalts(
    pool: &CraftPool,
    item: &CraftItemState,
    prepared_item: &[&PreparedMod<'_>],
    existing_groups: &HashSet<&str>,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let base_tags = item.effective_tag_refs();
    let orbs = [
        (CurrencyOrb::Exalted, "Exalted Orb", "Exalted Orb"),
        (
            CurrencyOrb::GreaterExalted,
            "Greater Exalted Orb",
            "Greater Exalt",
        ),
        (
            CurrencyOrb::PerfectExalted,
            "Perfect Exalted Orb",
            "Perfect Exalt",
        ),
    ];

    let mut side_options: Vec<Option<SideOmen>> = vec![None];
    // Only add side-targeting omens when BOTH sides are open (otherwise plain Exalt already targets that side!).
    if item.open_prefixes > 0 && item.open_suffixes > 0 {
        side_options.push(Some(SideOmen::Sinistral));
        side_options.push(Some(SideOmen::Dextral));
    }

    let homog_tags = if rules_cfg.allow_legacy_standard_omens {
        collect_item_homogenising_tags(item)
    } else {
        HashSet::new()
    };

    for (orb, orb_mat, orb_label) in orbs {
        for &side in &side_options {
            let open_on_target = match side {
                Some(SideOmen::Sinistral) => item.open_prefixes,
                Some(SideOmen::Dextral) => item.open_suffixes,
                None => item.open_prefixes.saturating_add(item.open_suffixes),
            };
            if open_on_target == 0 {
                continue;
            }
            let allowed_slots = match side {
                Some(SideOmen::Sinistral) => vec![AffixSlot::Prefix],
                Some(SideOmen::Dextral) => vec![AffixSlot::Suffix],
                None => open_affix_slots(item),
            };
            let base_filtered = filter_prepared_refs_for_roll(
                prepared_item,
                existing_groups,
                &allowed_slots,
                orb_level_floor(orb),
                false,
            );
            if base_filtered.is_empty() {
                continue;
            }

            let homog_modes: &[bool] =
                if rules_cfg.allow_legacy_standard_omens && !homog_tags.is_empty() {
                    &[false, true]
                } else {
                    &[false]
                };

            for &legacy_homog in homog_modes {
                let filtered = if legacy_homog {
                    let hf = filter_prepared_homogenising(pool, &base_filtered, &homog_tags);
                    if hf.len() == base_filtered.len() {
                        continue;
                    }
                    hf
                } else {
                    base_filtered.clone()
                };

                let (single_prob, single_ev, avg_hit_val) =
                    single_roll_stats_mixed_slots(&filtered, &allowed_slots);
                if single_prob.mid <= 0.0 {
                    continue;
                }
                let mut cached_gain_note: Option<String> = None;

                // Evaluate without Greater Exaltation, and WITH Greater Exaltation ONLY when >= 2 open slots!
                let ge_modes: &[bool] = if open_on_target >= 2 {
                    &[false, true]
                } else {
                    &[false]
                };

                for &greater_ex in ge_modes {
                    let action = CraftAction::Exalt {
                        orb,
                        omens: ExaltOmens {
                            side,
                            greater_exaltation: greater_ex,
                            catalysing: false,
                            legacy_homogenising: legacy_homog,
                        },
                    };
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }

                    let has_omen = side.is_some() || greater_ex || legacy_homog;
                    let mut mats: [(&str, u32); 4] = [("", 0); 4];
                    let mut mats_len = 0usize;
                    mats[mats_len] = (orb_mat, 1);
                    mats_len += 1;

                    let mut label_parts: [&str; 4] = [""; 4];
                    let mut lp_len = 0usize;
                    label_parts[lp_len] = if has_omen && orb == CurrencyOrb::Exalted {
                        "Exalt"
                    } else {
                        orb_label
                    };
                    lp_len += 1;

                    if let Some(s) = side {
                        let (omen_mat, omen_short) = match s {
                            SideOmen::Sinistral => {
                                ("Omen of Sinistral Exaltation", "Sinistral Exaltation")
                            }
                            SideOmen::Dextral => {
                                ("Omen of Dextral Exaltation", "Dextral Exaltation")
                            }
                        };
                        mats[mats_len] = (omen_mat, 1);
                        mats_len += 1;
                        label_parts[lp_len] = omen_short;
                        lp_len += 1;
                    }
                    if greater_ex {
                        mats[mats_len] = ("Omen of Greater Exaltation", 1);
                        mats_len += 1;
                        label_parts[lp_len] = "Greater Exaltation";
                        lp_len += 1;
                    }
                    if legacy_homog {
                        mats[mats_len] = ("Omen of Homogenising Exaltation", 1);
                        mats_len += 1;
                        label_parts[lp_len] = "Homogenising Exaltation";
                        lp_len += 1;
                    }

                    let (prob_est, exp_value) = if greater_ex {
                        let est = greater_exalt_prob_prepared(
                            pool,
                            &filtered,
                            item.open_prefixes,
                            item.open_suffixes,
                            side,
                            &base_tags,
                        );
                        // 2-draw additive expectation (`ev1 + ev2` adjusted slightly for group exclusion).
                        let ev = (single_ev * 1.92).max(est.mid * avg_hit_val);
                        (est, ev)
                    } else {
                        (single_prob, single_ev)
                    };

                    let action_label = label_parts[..lp_len].join(" + ");
                    let risk_note = if legacy_homog {
                        format!(
                            "Legacy Standard: matches existing tags on open {}",
                            slot_list_label(&allowed_slots)
                        )
                    } else if greater_ex {
                        format!(
                            "✓ Safe: adds 2 mods to open {} slots",
                            slot_list_label(&allowed_slots)
                        )
                    } else {
                        format!("✓ Safe: adds to open {}", slot_list_label(&allowed_slots))
                    };

                    let gain_note = cached_gain_note
                        .get_or_insert_with(|| format_targets_note_prepared(&filtered))
                        .clone();

                    if let Some(rec) = build_recommendation_str(
                        action_label,
                        prob_est,
                        &mats[..mats_len],
                        exp_value,
                        gain_note,
                        risk_note,
                        wallet,
                        economy,
                        div_rate,
                    ) {
                        recs.push(rec);
                    }
                }

                // Omen of Catalysing Exaltation (when item already has Catalyst quality on Ring/Amulet/Grasping Mail)
                if !legacy_homog
                    && item.quality > 0
                    && let Some(cat_kind) = item.catalyst_kind.as_deref()
                {
                    let cat_action = CraftAction::Exalt {
                        orb,
                        omens: ExaltOmens {
                            side,
                            greater_exaltation: false,
                            catalysing: true,
                            legacy_homogenising: false,
                        },
                    };
                    if validate_action(item, &cat_action, *rules_cfg).legal {
                        let cat_filtered =
                            filter_prepared_by_catalyst_kind(pool, &filtered, cat_kind);
                        if !cat_filtered.is_empty() && cat_filtered.len() < filtered.len() {
                            let (c_prob, c_ev, _) =
                                single_roll_stats_mixed_slots(&cat_filtered, &allowed_slots);
                            if c_prob.mid > single_prob.mid + 0.02 {
                                let mut c_mats: [(&str, u32); 3] = [
                                    (orb_mat, 1),
                                    ("Omen of Catalysing Exaltation", 1),
                                    ("", 0),
                                ];
                                let mut c_len = 2usize;
                                let c_label = match side {
                                    None => format!("{orb_label} + Catalysing Exaltation"),
                                    Some(SideOmen::Sinistral) => {
                                        c_mats[c_len] = ("Omen of Sinistral Exaltation", 1);
                                        c_len += 1;
                                        format!("{orb_label} + Sinistral + Catalysing Exaltation")
                                    }
                                    Some(SideOmen::Dextral) => {
                                        c_mats[c_len] = ("Omen of Dextral Exaltation", 1);
                                        c_len += 1;
                                        format!("{orb_label} + Dextral + Catalysing Exaltation")
                                    }
                                };
                                let note = format_targets_note_prepared(&cat_filtered);
                                if let Some(rec) = build_recommendation_str(
                                    c_label,
                                    c_prob,
                                    &c_mats[..c_len],
                                    c_ev,
                                    note,
                                    format!(
                                        "Consumes {}% {cat_kind} Catalyst quality to target matching tags",
                                        item.quality
                                    ),
                                    wallet,
                                    economy,
                                    div_rate,
                                ) {
                                    recs.push(rec);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn catalyst_matching_tags(catalyst_kind: &str) -> &'static [&'static str] {
    let low = catalyst_kind.trim().to_ascii_lowercase();
    if low.contains("flesh") || low.contains("life") {
        &["life"]
    } else if low.contains("neural") || low.contains("mana") {
        &["mana"]
    } else if low.contains("carapace") || low.contains("defen") {
        &["defences"]
    } else if low.contains("uul") || low.contains("phys") {
        &["physical"]
    } else if low.contains("xoph") || low.contains("fire") {
        &["fire"]
    } else if low.contains("tul") || low.contains("cold") {
        &["cold"]
    } else if low.contains("esh") || low.contains("light") {
        &["lightning"]
    } else if low.contains("chayula") || low.contains("chaos") {
        &["chaos"]
    } else if low.contains("adaptive") || low.contains("attr") {
        &["attribute"]
    } else if low.contains("reaver") || low.contains("attack") {
        &["attack"]
    } else if low.contains("sibilant") || low.contains("caster") {
        &["caster"]
    } else if low.contains("skitter") || low.contains("speed") {
        &["speed"]
    } else {
        &[]
    }
}

fn filter_prepared_by_catalyst_kind<'a, 'b>(
    pool: &CraftPool,
    prepared: &[&'b PreparedMod<'a>],
    catalyst_kind: &str,
) -> Vec<&'b PreparedMod<'a>> {
    let want_tags = catalyst_matching_tags(catalyst_kind);
    if want_tags.is_empty() || prepared.is_empty() {
        return Vec::new();
    }
    prepared
        .iter()
        .copied()
        .filter(|pm| {
            pool.mod_tags_iter(pm.em.mod_entry)
                .any(|mt| want_tags.iter().any(|w| mt.eq_ignore_ascii_case(w)))
        })
        .collect()
}

/// Evaluates `Orb of Alchemy` across all legal `alchemy_affix_splits(max_p, max_s)`
/// using sequential without-replacement group draws on Prefix and Suffix pools separately.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_alchemy_move(
    item: &CraftItemState,
    prepared_item: &[&PreparedMod<'_>],
    existing_groups: &HashSet<&str>,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let rare_p = if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        item.rare_max_prefixes
    } else {
        item.max_prefixes
    };
    let rare_s = if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        item.rare_max_suffixes
    } else {
        item.max_suffixes
    };
    let splits = alchemy_affix_splits(rare_p, rare_s);
    if splits.is_empty() {
        return;
    }

    let filt_p = filter_prepared_refs_for_roll(
        prepared_item,
        existing_groups,
        &[AffixSlot::Prefix],
        None,
        false,
    );
    let filt_s = filter_prepared_refs_for_roll(
        prepared_item,
        existing_groups,
        &[AffixSlot::Suffix],
        None,
        false,
    );
    if filt_p.is_empty() && filt_s.is_empty() {
        return;
    }

    let gp = aggregate_side_groups_for_draws(&filt_p);
    let gs = aggregate_side_groups_for_draws(&filt_s);
    let prov = gp.provenance.combine(gs.provenance);

    let mut mid_acc = 0.0f64;
    let mut low_acc = 0.0f64;
    let mut high_acc = 0.0f64;
    let mut ev_acc = 0.0f64;
    let split_w = 1.0 / (splits.len() as f64);

    for &(np, ns) in &splits {
        let p_pre = gp.k_draw_hit_probs(np as usize);
        let p_suf = gs.k_draw_hit_probs(ns as usize);
        let hit_mid = clamp_prob(1.0 - (1.0 - p_pre[0]) * (1.0 - p_suf[0]));
        let hit_lo = clamp_prob(1.0 - (1.0 - p_pre[1]) * (1.0 - p_suf[1]));
        let hit_hi = clamp_prob(1.0 - (1.0 - p_pre[2]) * (1.0 - p_suf[2]));

        mid_acc += split_w * hit_mid;
        low_acc += split_w * hit_lo.min(hit_mid).min(hit_hi);
        high_acc += split_w * hit_lo.max(hit_mid).max(hit_hi);
        ev_acc += split_w
            * (gp.k_draw_expected_value(np as usize) + gs.k_draw_expected_value(ns as usize));
    }

    let mid = clamp_prob(mid_acc);
    if mid <= 0.0 {
        return;
    }
    let all_single_tier = filt_p
        .iter()
        .chain(filt_s.iter())
        .all(|pm| pm.em.total_tiers_for_base <= 1);
    let prob = ensure_unweighted_envelope(
        ProbabilityEstimate {
            mid,
            low: clamp_prob(low_acc).min(mid),
            high: clamp_prob(high_acc).max(mid),
            provenance: prov,
        },
        all_single_tier,
    );

    let mut combined = filt_p;
    combined.extend(filt_s);
    let gain_note = format_targets_note_prepared(&combined);
    let total_mods = 4u8.min(rare_p.saturating_add(rare_s));

    if let Some(rec) = build_recommendation(
        "Orb of Alchemy".to_string(),
        prob,
        &[("Orb of Alchemy".to_string(), 1)],
        ev_acc,
        gain_note,
        format!("Upgrades Normal base to {total_mods}-mod Rare"),
        wallet,
        economy,
        div_rate,
    ) {
        recs.push(rec);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_fracture_move(
    item: &CraftItemState,
    existing_values: &[f64],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    // 3-mod Rare Fracture setup: recommend staging an unrevealed Preserved Bone (leave unrevealed!)
    // so the next step gets 1/3 (33.3%) Fracture odds instead of 1/4 (25%).
    if item.rarity == ItemRarity::Rare
        && !item.has_fractured()
        && !item.has_desecrated()
        && !item.item_type.eq_ignore_ascii_case("Jewel")
        && item.explicit_mods.len() == 3
        && let Some(bone_noun) = abyssal_bone_noun_for_type(&item.item_type)
        && validate_action(
            item,
            &CraftAction::DesecrateApply {
                bone: AbyssalBoneTier::Preserved,
                omens: DesecrateApplyOmens::default(),
            },
            *rules_cfg,
        )
        .legal
        && let Some((best_idx, &best_val)) = existing_values
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
        && best_val >= 0.72
    {
        let bone_name = format!("Preserved {bone_noun}");
        let best_line = short_stat_line(&item.explicit_mods[best_idx].line);
        if let Some(rec) = build_recommendation_str(
            format!("{bone_name} (Unrevealed) + Fracturing Orb Setup"),
            ProbabilityEstimate::deterministic(1.0 / 3.0),
            &[(bone_name.as_str(), 1), ("Fracturing Orb", 1)],
            (best_val / 3.0) * 1.20,
            format!("Stage unrevealed Bone then Fracture {best_line} at 33.3% odds (vs 25%)"),
            "⚠ 66.7% chance Fracture locks one of the other 2 mods".to_string(),
            wallet,
            economy,
            div_rate,
        ) {
            recs.push(rec);
        }
    }

    if !validate_action(item, &CraftAction::Fracture, *rules_cfg).legal {
        return;
    }
    let frac = evaluate_fracturing_orb(item);
    if !frac.eligible || frac.fracturable_mod_indices.is_empty() {
        return;
    }

    // Find the best keep-worthy mod(s) among fracturable explicit mods.
    let mut ranked_frac: Vec<(usize, f64)> = frac
        .fracturable_mod_indices
        .iter()
        .map(|&idx| (idx, existing_values.get(idx).copied().unwrap_or(0.0)))
        .collect();
    ranked_frac.sort_by(|a, b| b.1.total_cmp(&a.1));

    let (best_idx, best_val) = ranked_frac[0];
    if best_val < 0.60 {
        return;
    }

    let valuable_mods: Vec<(usize, f64)> = {
        let mut v: Vec<(usize, f64)> = ranked_frac
            .iter()
            .copied()
            .filter(|(_, val)| *val >= 0.65)
            .collect();
        if v.is_empty() {
            v.push(ranked_frac[0]);
        }
        v
    };
    let valuable_count = valuable_mods.len();
    let avg_valuable_val =
        valuable_mods.iter().map(|(_, val)| *val).sum::<f64>() / (valuable_count as f64);
    let display_prob = clamp_prob((valuable_count as f64) * frac.per_mod_probability);

    let best_line = short_stat_line(&item.explicit_mods[best_idx].line);
    let gain_note = if frac.uses_unrevealed_desecrated_trick {
        if valuable_count == 1 {
            format!("33.3% Fracture trick on {best_line} (unrevealed Desecrated cannot fracture)")
        } else {
            format!(
                "{:.1}% Fracture trick across {valuable_count} top mods (33.3% each; unrevealed Desecrated cannot fracture)",
                display_prob * 100.0
            )
        }
    } else if valuable_count == 1 {
        format!(
            "Locks {best_line} permanently ({:.1}%)",
            display_prob * 100.0
        )
    } else {
        format!(
            "Locks 1 of {valuable_count} top mods permanently ({:.1}% combined, {:.1}% each)",
            display_prob * 100.0,
            frac.per_mod_probability * 100.0
        )
    };
    let risk_note = format!(
        "⚠ {:.0}% chance to lock a weaker mod permanently",
        (1.0 - display_prob) * 100.0
    );

    let trick_bonus = if frac.uses_unrevealed_desecrated_trick {
        1.35
    } else {
        1.0
    };
    let net_val = display_prob * avg_valuable_val * trick_bonus;

    let prob = ProbabilityEstimate::deterministic(display_prob);
    let mats = [("Fracturing Orb", 1u32)];

    if let Some(rec) = build_recommendation_str(
        "Fracturing Orb".to_string(),
        prob,
        &mats,
        net_val,
        gain_note,
        risk_note,
        wallet,
        economy,
        div_rate,
    ) {
        recs.push(rec);
    }
}

pub(super) fn effective_tags_without_mod(
    pool: &CraftPool,
    item: &CraftItemState,
    removed_idx: usize,
) -> HashSet<String> {
    let mut tags: HashSet<String> = HashSet::new();
    if let Some(base) = pool.find_base(&item.base_name) {
        for t in pool.base_tags_iter(base) {
            tags.insert(t.to_string());
        }
    } else {
        tags = item.effective_tags.clone();
        for t in &item.explicit_mods[removed_idx].added_tags {
            tags.remove(t);
        }
    }
    for (idx, m) in item.explicit_mods.iter().enumerate() {
        if idx != removed_idx {
            for t in &m.added_tags {
                tags.insert(t.clone());
            }
        }
    }
    tags
}

pub(super) fn open_affix_slots(item: &CraftItemState) -> Vec<AffixSlot> {
    let mut slots = Vec::with_capacity(2);
    if item.open_prefixes > 0 {
        slots.push(AffixSlot::Prefix);
    }
    if item.open_suffixes > 0 {
        slots.push(AffixSlot::Suffix);
    }
    slots
}

pub(super) fn open_rare_affix_slots(item: &CraftItemState) -> Vec<AffixSlot> {
    let mut slots = Vec::with_capacity(2);
    if item.rare_open_prefixes() > 0 {
        slots.push(AffixSlot::Prefix);
    }
    if item.rare_open_suffixes() > 0 {
        slots.push(AffixSlot::Suffix);
    }
    slots
}

pub(super) fn slot_list_label(slots: &[AffixSlot]) -> &'static str {
    match (
        slots.contains(&AffixSlot::Prefix),
        slots.contains(&AffixSlot::Suffix),
    ) {
        (true, false) => "Prefix",
        (false, true) => "Suffix",
        _ => "Prefix/Suffix",
    }
}
