//! Abyssal Bone (Desecrate Apply) and Well of Souls (Desecrate Unveil) move evaluators.

use std::collections::HashSet;

use super::NextMoveRecommendation;
use super::moves_exalt::{effective_tags_without_mod, slot_list_label};
use super::prepared::{
    BoneScratch, PreparedMod, bone_unveil_prob_and_hit_val_prepared_scratch,
    filter_prepared_excluding_into, filter_prepared_refs_for_roll, format_targets_note_prepared,
    prepare_mods,
};
use super::pricing::{build_recommendation_str, mats_permitted_by_wallet};
use super::scorer::BuildModScorer;
use crate::data::{AffixSlot, CraftPool, ModPoolKind};
use crate::item_state::CraftItemState;
use crate::rules::{
    AbyssalBoneTier, AbyssalLordOmen, CraftAction, CurrencyOrb, DesecrateApplyOmens,
    DesecrateUnveilOmens, RulesConfig, SideOmen, abyssal_echoes_single_target_prob,
    mod_matches_abyssal_lord_with_pool, orb_level_floor, validate_action,
};
use crate::solver::CraftPlanAction;
use crate::wallet::WalletState;
use crate::weights::{ProbabilityEstimate, WeightProvenance, WeightTable};
use poe2_core::text::clamp_prob;
use poe2_price::economy::EconomySnapshot;

/// Evaluates unveiling an existing unrevealed Desecrated mod at the Well of Souls
/// (both plain and with `Omen of Abyssal Echoes`).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_desecrate_unveil(
    item: &CraftItemState,
    prepared_bone: &[&PreparedMod<'_>],
    existing_groups: &HashSet<&str>,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    if !item.has_unrevealed_desecrated() || prepared_bone.is_empty() {
        return;
    }
    let unrev_slot = item
        .explicit_mods
        .iter()
        .find(|m| m.is_unrevealed_desecrated)
        .map(|m| m.slot)
        .unwrap_or(AffixSlot::Unknown);
    let allowed_slots = match unrev_slot {
        AffixSlot::Prefix => vec![AffixSlot::Prefix],
        AffixSlot::Suffix => vec![AffixSlot::Suffix],
        _ => vec![AffixSlot::Prefix, AffixSlot::Suffix],
    };

    let mut bone_scratch = BoneScratch::new();
    let (p3_est, echoes_est, avg_hit_val, gain_note) = if allowed_slots.len() == 2 {
        let filt_p = filter_prepared_refs_for_roll(
            prepared_bone,
            existing_groups,
            &[AffixSlot::Prefix],
            None,
            true,
        );
        let filt_s = filter_prepared_refs_for_roll(
            prepared_bone,
            existing_groups,
            &[AffixSlot::Suffix],
            None,
            true,
        );
        let (p_p, val_p) =
            bone_unveil_prob_and_hit_val_prepared_scratch(&filt_p, &mut bone_scratch);
        let (p_s, val_s) =
            bone_unveil_prob_and_hit_val_prepared_scratch(&filt_s, &mut bone_scratch);
        let prov = p_p.provenance.combine(p_s.provenance);
        let p3 = ProbabilityEstimate {
            mid: clamp_prob(0.5 * p_p.mid + 0.5 * p_s.mid),
            low: clamp_prob(0.5 * p_p.low + 0.5 * p_s.low),
            high: clamp_prob(0.5 * p_p.high + 0.5 * p_s.high),
            provenance: prov,
        };
        let echoes = ProbabilityEstimate {
            mid: clamp_prob(
                0.5 * abyssal_echoes_single_target_prob(p_p.mid)
                    + 0.5 * abyssal_echoes_single_target_prob(p_s.mid),
            ),
            low: clamp_prob(
                0.5 * abyssal_echoes_single_target_prob(p_p.low)
                    + 0.5 * abyssal_echoes_single_target_prob(p_s.low),
            ),
            high: clamp_prob(
                0.5 * abyssal_echoes_single_target_prob(p_p.high)
                    + 0.5 * abyssal_echoes_single_target_prob(p_s.high),
            ),
            provenance: prov,
        };
        let hit_tot = 0.5 * p_p.mid + 0.5 * p_s.mid;
        let avg_val = if hit_tot > 0.0 {
            (0.5 * p_p.mid * val_p + 0.5 * p_s.mid * val_s) / hit_tot
        } else {
            0.0
        };
        let mut combined = filt_p;
        combined.extend(filt_s);
        (p3, echoes, avg_val, format_targets_note_prepared(&combined))
    } else {
        let filtered = filter_prepared_refs_for_roll(
            prepared_bone,
            existing_groups,
            &allowed_slots,
            None,
            true,
        );
        let (p3, avg_val) =
            bone_unveil_prob_and_hit_val_prepared_scratch(&filtered, &mut bone_scratch);
        let echoes = ProbabilityEstimate {
            mid: abyssal_echoes_single_target_prob(p3.mid),
            low: abyssal_echoes_single_target_prob(p3.low),
            high: abyssal_echoes_single_target_prob(p3.high),
            provenance: p3.provenance,
        };
        (p3, echoes, avg_val, format_targets_note_prepared(&filtered))
    };

    if p3_est.mid <= 0.0 {
        return;
    }

    for (with_echoes, prob_est) in [(false, p3_est), (true, echoes_est)] {
        let action = CraftAction::DesecrateUnveil {
            omens: DesecrateUnveilOmens {
                abyssal_echoes: with_echoes,
            },
        };
        if !validate_action(item, &action, *rules_cfg).legal {
            continue;
        }
        let net_val = prob_est.mid * avg_hit_val;
        if !net_val.is_finite() || net_val <= 0.03 {
            continue;
        }
        let (label, mats, risk_note): (&str, &[(&str, u32)], &str) = if with_echoes {
            (
                "Well of Souls Unveil + Omen of Abyssal Echoes",
                &[("Omen of Abyssal Echoes", 1u32)],
                "✓ Safe: 1-time reroll if first 3 unveil choices miss",
            )
        } else {
            (
                "Well of Souls Unveil",
                &[],
                "✓ Safe: reveals Desecrated mod (pick 1 of 3)",
            )
        };
        if let Some(rec) = build_recommendation_str(
            label.to_string(),
            prob_est,
            mats,
            net_val,
            gain_note.clone(),
            risk_note.to_string(),
            wallet,
            economy,
            div_rate,
        ) {
            recs.push(rec);
        }
    }
}

fn abyssal_lord_omen_name(lord: AbyssalLordOmen) -> &'static str {
    match lord {
        AbyssalLordOmen::Liege => "Omen of the Liege",
        AbyssalLordOmen::Sovereign => "Omen of the Sovereign",
        AbyssalLordOmen::Blackblooded => "Omen of the Blackblooded",
    }
}

struct BoneUnveilOutcome {
    p3_est: ProbabilityEstimate,
    echoes_est: ProbabilityEstimate,
    avg_hit_val: f64,
    gain_note: String,
    risk_penalty: f64,
    risk_note: String,
}

struct BoneEvalBuffers<'pool, 'loc> {
    bone_scratch: BoneScratch<'pool>,
    filt_buf: Vec<&'loc PreparedMod<'pool>>,
    lord_post_refs: Vec<&'loc PreparedMod<'pool>>,
    post_groups_buf: Vec<&'loc str>,
    rem_indices: Vec<usize>,
}

impl<'pool, 'loc> BoneEvalBuffers<'pool, 'loc> {
    fn new(bone_cap: usize, mod_cap: usize) -> Self {
        Self {
            bone_scratch: BoneScratch::new(),
            filt_buf: Vec::with_capacity(bone_cap),
            lord_post_refs: Vec::with_capacity(64),
            post_groups_buf: Vec::with_capacity(mod_cap),
            rem_indices: Vec::with_capacity(mod_cap),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_abyssal_bones(
    pool: &CraftPool,
    item: &CraftItemState,
    prepared_bone: &[&PreparedMod<'_>],
    existing_groups: &HashSet<&str>,
    existing_values: &[f64],
    ilvl: u8,
    is_jewel: bool,
    scorer: &BuildModScorer,
    target_threshold: f64,
    weights: &WeightTable,
    base_bucket: &str,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let Some(bone_noun) = CraftPlanAction::bone_noun_for_type(&item.item_type) else {
        return;
    };
    if item.has_desecrated() || prepared_bone.is_empty() {
        return;
    }

    let is_full = item.open_prefixes == 0 && item.open_suffixes == 0;
    let necro_sides = collect_necromancy_sides(item, is_full);
    let lord_options = collect_abyssal_lord_options(pool, prepared_bone);

    let gnawed_bone_name = format!("Gnawed {bone_noun}");
    let pres_bone_name = format!("Preserved {bone_noun}");
    let anc_bone_name = format!("Ancient {bone_noun}");
    if !mats_permitted_by_wallet(&[(pres_bone_name.as_str(), 1)], wallet, economy)
        && !mats_permitted_by_wallet(&[(anc_bone_name.as_str(), 1)], wallet, economy)
        && !(item.ilvl <= 64
            && mats_permitted_by_wallet(&[(gnawed_bone_name.as_str(), 1)], wallet, economy))
    {
        return;
    }

    // Hoist per-`rem_idx` post-removal prepared pool cache OUTSIDE the nested
    // `bone_tier × necro × lord` loops!
    let post_removal_bone_mods = if is_full {
        build_post_removal_bone_mods(
            pool,
            item,
            ilvl,
            is_jewel,
            scorer,
            target_threshold,
            weights,
            base_bucket,
        )
    } else {
        Vec::new()
    };

    let mut bufs = BoneEvalBuffers::new(prepared_bone.len(), item.explicit_mods.len());
    let mut active_bone_pool: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_bone.len());
    // Full-item Bone `necro` dedup: per-`rem_idx` unveil outcome depends only on
    // `(bone_tier, lord, rem_idx)`, so allocate once and `.fill(None)` per `bone_tier`!
    let mut full_rem_cache: Vec<Option<(ProbabilityEstimate, f64, String)>> =
        vec![None; item.explicit_mods.len()];
    let mut bone_candidates: Vec<(f64, NextMoveRecommendation)> = Vec::new();

    for &lord in &lord_options {
        populate_lord_bone_pool(pool, prepared_bone, lord, &mut active_bone_pool);
        if active_bone_pool.is_empty() {
            continue;
        }
        evaluate_lord_bone_tiers(
            pool,
            item,
            is_full,
            &active_bone_pool,
            &post_removal_bone_mods,
            existing_groups,
            existing_values,
            &necro_sides,
            lord,
            [
                (AbyssalBoneTier::Gnawed, gnawed_bone_name.as_str()),
                (AbyssalBoneTier::Preserved, pres_bone_name.as_str()),
                (AbyssalBoneTier::Ancient, anc_bone_name.as_str()),
            ],
            wallet,
            economy,
            div_rate,
            rules_cfg,
            &mut full_rem_cache,
            &mut bufs,
            &mut bone_candidates,
        );
    }

    bone_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    recs.extend(bone_candidates.into_iter().take(2).map(|(_, r)| r));
}

#[allow(clippy::too_many_arguments)]
fn evaluate_lord_bone_tiers<'pool, 'loc>(
    pool: &CraftPool,
    item: &'loc CraftItemState,
    is_full: bool,
    active_bone_pool: &[&'loc PreparedMod<'pool>],
    post_removal_bone_mods: &'loc [Option<Vec<PreparedMod<'pool>>>],
    existing_groups: &HashSet<&str>,
    existing_values: &[f64],
    necro_sides: &[Option<SideOmen>],
    lord: Option<AbyssalLordOmen>,
    bone_tiers: [(AbyssalBoneTier, &str); 3],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    full_rem_cache: &mut [Option<(ProbabilityEstimate, f64, String)>],
    bufs: &mut BoneEvalBuffers<'pool, 'loc>,
    bone_candidates: &mut Vec<(f64, NextMoveRecommendation)>,
) {
    for (bone_tier, bone_name) in bone_tiers {
        let floor = orb_level_floor(CurrencyOrb::AbyssalBone(bone_tier));
        full_rem_cache.fill(None);

        for &necro in necro_sides {
            if !is_bone_combo_legal_and_permitted(
                item, bone_tier, bone_name, necro, lord, rules_cfg, wallet, economy,
            ) {
                continue;
            }

            let outcome = if is_full {
                evaluate_full_item_bone_unveil(
                    pool,
                    item,
                    active_bone_pool,
                    post_removal_bone_mods,
                    existing_values,
                    necro,
                    lord,
                    floor,
                    full_rem_cache,
                    bufs,
                )
            } else {
                evaluate_open_slot_bone_unveil(
                    item,
                    active_bone_pool,
                    existing_groups,
                    necro,
                    floor,
                    &mut bufs.bone_scratch,
                )
            };
            let Some(outcome) = outcome else {
                continue;
            };
            if outcome.p3_est.mid <= 0.0 {
                continue;
            }

            push_bone_echoes_candidates(
                bone_name,
                necro,
                lord,
                &outcome,
                wallet,
                economy,
                div_rate,
                bone_candidates,
            );
        }
    }
}

fn collect_necromancy_sides(item: &CraftItemState, is_full: bool) -> Vec<Option<SideOmen>> {
    let mut necro_sides = vec![None];
    if (!is_full && item.open_prefixes > 0 && item.open_suffixes > 0)
        || (is_full
            && item.non_fractured_count(Some(AffixSlot::Prefix)) > 0
            && item.non_fractured_count(Some(AffixSlot::Suffix)) > 0)
    {
        necro_sides.push(Some(SideOmen::Sinistral));
        necro_sides.push(Some(SideOmen::Dextral));
    }
    necro_sides
}

fn collect_abyssal_lord_options(
    pool: &CraftPool,
    prepared_bone: &[&PreparedMod<'_>],
) -> Vec<Option<AbyssalLordOmen>> {
    let mut lord_options = vec![None];
    for lord in [
        AbyssalLordOmen::Liege,
        AbyssalLordOmen::Sovereign,
        AbyssalLordOmen::Blackblooded,
    ] {
        if prepared_bone.iter().any(|pm| {
            pm.is_target && mod_matches_abyssal_lord_with_pool(pm.em.mod_entry, lord, Some(pool))
        }) {
            lord_options.push(Some(lord));
        }
    }
    lord_options
}

#[allow(clippy::too_many_arguments)]
fn build_post_removal_bone_mods<'a>(
    pool: &'a CraftPool,
    item: &CraftItemState,
    ilvl: u8,
    is_jewel: bool,
    scorer: &BuildModScorer,
    target_threshold: f64,
    weights: &WeightTable,
    base_bucket: &str,
) -> Vec<Option<Vec<PreparedMod<'a>>>> {
    item.explicit_mods
        .iter()
        .enumerate()
        .map(|(rem_idx, m)| {
            if m.is_fractured || m.added_tags.is_empty() {
                return None;
            }
            let post_tags = effective_tags_without_mod(pool, item, rem_idx);
            let post_tag_refs: HashSet<&str> = post_tags.iter().map(String::as_str).collect();
            let elig = pool.eligible_mods_for_item(
                &post_tag_refs,
                ilvl,
                &[ModPoolKind::Item, ModPoolKind::Veiled],
                None,
                !is_jewel,
            );
            Some(prepare_mods(
                &elig,
                scorer,
                target_threshold,
                weights,
                base_bucket,
            ))
        })
        .collect()
}

fn populate_lord_bone_pool<'pool, 'r>(
    pool: &CraftPool,
    prepared_bone: &[&'r PreparedMod<'pool>],
    lord: Option<AbyssalLordOmen>,
    active_bone_pool: &mut Vec<&'r PreparedMod<'pool>>,
) {
    active_bone_pool.clear();
    if let Some(l) = lord {
        for &pm in prepared_bone {
            if mod_matches_abyssal_lord_with_pool(pm.em.mod_entry, l, Some(pool)) {
                active_bone_pool.push(pm);
            }
        }
    } else {
        active_bone_pool.extend_from_slice(prepared_bone);
    }
}

#[allow(clippy::too_many_arguments)]
fn is_bone_combo_legal_and_permitted(
    item: &CraftItemState,
    bone_tier: AbyssalBoneTier,
    bone_name: &str,
    necro: Option<SideOmen>,
    lord: Option<AbyssalLordOmen>,
    rules_cfg: &RulesConfig,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
) -> bool {
    let action = CraftAction::DesecrateApply {
        bone: bone_tier,
        omens: DesecrateApplyOmens {
            necromancy: necro,
            lord,
        },
    };
    if !validate_action(item, &action, *rules_cfg).legal {
        return false;
    }
    let mut base_mats: [(&str, u32); 3] = [(bone_name, 1), ("", 0), ("", 0)];
    let mut base_mats_len = 1usize;
    if let Some(s) = necro {
        base_mats[base_mats_len] = (
            match s {
                SideOmen::Sinistral => "Omen of Sinistral Necromancy",
                SideOmen::Dextral => "Omen of Dextral Necromancy",
            },
            1,
        );
        base_mats_len += 1;
    }
    if let Some(l) = lord {
        base_mats[base_mats_len] = (abyssal_lord_omen_name(l), 1);
        base_mats_len += 1;
    }
    mats_permitted_by_wallet(&base_mats[..base_mats_len], wallet, economy)
}

#[allow(clippy::too_many_arguments)]
fn compute_full_rem_idx_bone_outcome<'pool, 'loc>(
    pool: &CraftPool,
    item: &'loc CraftItemState,
    active_bone_pool: &[&'loc PreparedMod<'pool>],
    post_removal_bone_mods: &'loc [Option<Vec<PreparedMod<'pool>>>],
    rem_idx: usize,
    lord: Option<AbyssalLordOmen>,
    floor: Option<u8>,
    bufs: &mut BoneEvalBuffers<'pool, 'loc>,
) -> (ProbabilityEstimate, f64, String) {
    let rem_mod = &item.explicit_mods[rem_idx];
    bufs.post_groups_buf.clear();
    for (i, m) in item.explicit_mods.iter().enumerate() {
        if i != rem_idx && !m.group.is_empty() {
            bufs.post_groups_buf.push(m.group.as_str());
        }
    }
    let post_groups = bufs.post_groups_buf.as_slice();
    let unveil_slots = match rem_mod.slot {
        AffixSlot::Prefix => [AffixSlot::Prefix],
        AffixSlot::Suffix => [AffixSlot::Suffix],
        _ => [AffixSlot::Prefix],
    };

    if rem_mod.added_tags.is_empty() {
        filter_prepared_excluding_into(
            active_bone_pool.iter().copied(),
            post_groups,
            &unveil_slots,
            floor,
            true,
            &mut bufs.filt_buf,
        );
    } else {
        let prep = post_removal_bone_mods
            .get(rem_idx)
            .and_then(|o| o.as_deref())
            .unwrap_or(&[]);
        if let Some(l) = lord {
            bufs.lord_post_refs.clear();
            for pm in prep.iter() {
                if mod_matches_abyssal_lord_with_pool(pm.em.mod_entry, l, Some(pool)) {
                    bufs.lord_post_refs.push(pm);
                }
            }
            filter_prepared_excluding_into(
                bufs.lord_post_refs.iter().copied(),
                post_groups,
                &unveil_slots,
                floor,
                true,
                &mut bufs.filt_buf,
            );
        } else {
            filter_prepared_excluding_into(
                prep,
                post_groups,
                &unveil_slots,
                floor,
                true,
                &mut bufs.filt_buf,
            );
        }
    }

    let (pi, vi) =
        bone_unveil_prob_and_hit_val_prepared_scratch(&bufs.filt_buf, &mut bufs.bone_scratch);
    let note = format_targets_note_prepared(&bufs.filt_buf);
    (pi, vi, note)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_full_item_bone_unveil<'pool, 'loc>(
    pool: &CraftPool,
    item: &'loc CraftItemState,
    active_bone_pool: &[&'loc PreparedMod<'pool>],
    post_removal_bone_mods: &'loc [Option<Vec<PreparedMod<'pool>>>],
    existing_values: &[f64],
    necro: Option<SideOmen>,
    lord: Option<AbyssalLordOmen>,
    floor: Option<u8>,
    full_rem_cache: &mut [Option<(ProbabilityEstimate, f64, String)>],
    bufs: &mut BoneEvalBuffers<'pool, 'loc>,
) -> Option<BoneUnveilOutcome> {
    bufs.rem_indices.clear();
    for (idx, m) in item.explicit_mods.iter().enumerate() {
        if !m.is_fractured && necro.map(|s| m.slot == s.target_slot()).unwrap_or(true) {
            bufs.rem_indices.push(idx);
        }
    }
    if bufs.rem_indices.is_empty() {
        return None;
    }

    let n_rem = bufs.rem_indices.len();
    let p_rem = 1.0 / (n_rem as f64);
    let mut p3_mid = 0.0f64;
    let mut p3_lo = 0.0f64;
    let mut p3_hi = 0.0f64;
    let mut ec_mid = 0.0f64;
    let mut ec_lo = 0.0f64;
    let mut ec_hi = 0.0f64;
    let mut hit_val_weighted = 0.0f64;
    let mut hit_prob_sum = 0.0f64;
    let mut prov = WeightProvenance::Deterministic;
    let mut sample_note = String::new();
    let mut rem_val_sum = 0.0f64;

    for step_idx in 0..n_rem {
        let rem_idx = bufs.rem_indices[step_idx];
        rem_val_sum += existing_values.get(rem_idx).copied().unwrap_or(0.0);
        if full_rem_cache.get(rem_idx).is_some_and(Option::is_none) {
            let computed = compute_full_rem_idx_bone_outcome(
                pool,
                item,
                active_bone_pool,
                post_removal_bone_mods,
                rem_idx,
                lord,
                floor,
                bufs,
            );
            full_rem_cache[rem_idx] = Some(computed);
        }

        if let Some((p_i, val_i, note_i)) = full_rem_cache.get(rem_idx).and_then(Option::as_ref) {
            p3_mid += p_rem * p_i.mid;
            p3_lo += p_rem * p_i.low;
            p3_hi += p_rem * p_i.high;
            ec_mid += p_rem * abyssal_echoes_single_target_prob(p_i.mid);
            ec_lo += p_rem * abyssal_echoes_single_target_prob(p_i.low);
            ec_hi += p_rem * abyssal_echoes_single_target_prob(p_i.high);
            hit_val_weighted += p_rem * p_i.mid * val_i;
            hit_prob_sum += p_rem * p_i.mid;
            prov = prov.combine(p_i.provenance);
            if step_idx == 0 {
                sample_note = note_i.clone();
            }
        }
    }

    let p3_m = clamp_prob(p3_mid);
    let ec_m = clamp_prob(ec_mid);
    let avg_rem_v = rem_val_sum / (n_rem as f64);
    let avg_hit_val = if hit_prob_sum > 0.0 {
        hit_val_weighted / hit_prob_sum
    } else {
        0.0
    };
    Some(BoneUnveilOutcome {
        p3_est: ProbabilityEstimate {
            mid: p3_m,
            low: clamp_prob(p3_lo).min(p3_m),
            high: clamp_prob(p3_hi).max(p3_m),
            provenance: prov,
        },
        echoes_est: ProbabilityEstimate {
            mid: ec_m,
            low: clamp_prob(ec_lo).min(ec_m),
            high: clamp_prob(ec_hi).max(ec_m),
            provenance: prov,
        },
        avg_hit_val,
        gain_note: sample_note,
        risk_penalty: avg_rem_v * 0.75,
        risk_note: format!(
            "⚠ Full item: removes 1 random {}",
            necro.map_or("mod", |s| s.target_slot().short_label())
        ),
    })
}

fn evaluate_open_slot_bone_unveil<'pool>(
    item: &CraftItemState,
    active_bone_pool: &[&PreparedMod<'pool>],
    existing_groups: &HashSet<&str>,
    necro: Option<SideOmen>,
    floor: Option<u8>,
    bone_scratch: &mut BoneScratch<'pool>,
) -> Option<BoneUnveilOutcome> {
    let allowed_slots = match necro {
        Some(SideOmen::Sinistral) => vec![AffixSlot::Prefix],
        Some(SideOmen::Dextral) => vec![AffixSlot::Suffix],
        None => item.open_affix_slots(),
    };
    if allowed_slots.is_empty() {
        return None;
    }

    let (p3_est, echoes_est, avg_hit_val, gain_note) = if allowed_slots.len() == 2 {
        let filt_p = filter_prepared_refs_for_roll(
            active_bone_pool,
            existing_groups,
            &[AffixSlot::Prefix],
            floor,
            true,
        );
        let filt_s = filter_prepared_refs_for_roll(
            active_bone_pool,
            existing_groups,
            &[AffixSlot::Suffix],
            floor,
            true,
        );
        let (p_p, val_p) = bone_unveil_prob_and_hit_val_prepared_scratch(&filt_p, bone_scratch);
        let (p_s, val_s) = bone_unveil_prob_and_hit_val_prepared_scratch(&filt_s, bone_scratch);
        let (w_p, w_s) = match (filt_p.is_empty(), filt_s.is_empty()) {
            (false, false) => (0.5, 0.5),
            (false, true) => (1.0, 0.0),
            (true, false) => (0.0, 1.0),
            (true, true) => return None,
        };
        let prov = p_p.provenance.combine(p_s.provenance);
        let p3_m = clamp_prob(w_p * p_p.mid + w_s * p_s.mid);
        let p3_mix = ProbabilityEstimate {
            mid: p3_m,
            low: clamp_prob(w_p * p_p.low + w_s * p_s.low).min(p3_m),
            high: clamp_prob(w_p * p_p.high + w_s * p_s.high).max(p3_m),
            provenance: prov,
        };
        let ec_m = clamp_prob(
            w_p * abyssal_echoes_single_target_prob(p_p.mid)
                + w_s * abyssal_echoes_single_target_prob(p_s.mid),
        );
        let echoes_mix = ProbabilityEstimate {
            mid: ec_m,
            low: clamp_prob(
                w_p * abyssal_echoes_single_target_prob(p_p.low)
                    + w_s * abyssal_echoes_single_target_prob(p_s.low),
            )
            .min(ec_m),
            high: clamp_prob(
                w_p * abyssal_echoes_single_target_prob(p_p.high)
                    + w_s * abyssal_echoes_single_target_prob(p_s.high),
            )
            .max(ec_m),
            provenance: prov,
        };
        let hit_w_p = w_p * p_p.mid;
        let hit_w_s = w_s * p_s.mid;
        let hit_w_tot = hit_w_p + hit_w_s;
        let avg_val = if hit_w_tot > 0.0 {
            (hit_w_p * val_p + hit_w_s * val_s) / hit_w_tot
        } else {
            0.0
        };
        let mut combined_for_note = filt_p;
        combined_for_note.extend(filt_s);
        (
            p3_mix,
            echoes_mix,
            avg_val,
            format_targets_note_prepared(&combined_for_note),
        )
    } else {
        let filtered = filter_prepared_refs_for_roll(
            active_bone_pool,
            existing_groups,
            &allowed_slots,
            floor,
            true,
        );
        let (p3_single, avg_val) =
            bone_unveil_prob_and_hit_val_prepared_scratch(&filtered, bone_scratch);
        let echoes_single = ProbabilityEstimate {
            mid: abyssal_echoes_single_target_prob(p3_single.mid),
            low: abyssal_echoes_single_target_prob(p3_single.low),
            high: abyssal_echoes_single_target_prob(p3_single.high),
            provenance: p3_single.provenance,
        };
        (
            p3_single,
            echoes_single,
            avg_val,
            format_targets_note_prepared(&filtered),
        )
    };

    Some(BoneUnveilOutcome {
        p3_est,
        echoes_est,
        avg_hit_val,
        gain_note,
        risk_penalty: 0.0,
        risk_note: format!(
            "✓ Safe: unveils 3 choices on open {}",
            slot_list_label(&allowed_slots)
        ),
    })
}

#[allow(clippy::too_many_arguments)]
fn push_bone_echoes_candidates(
    bone_name: &str,
    necro: Option<SideOmen>,
    lord: Option<AbyssalLordOmen>,
    outcome: &BoneUnveilOutcome,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    bone_candidates: &mut Vec<(f64, NextMoveRecommendation)>,
) {
    for (with_echoes, prob_est) in [(false, outcome.p3_est), (true, outcome.echoes_est)] {
        let net_val = (prob_est.mid * outcome.avg_hit_val - outcome.risk_penalty).max(0.0);
        if !net_val.is_finite() || net_val <= 0.03 {
            continue;
        }

        let mut mats: [(&str, u32); 4] = [(bone_name, 1), ("", 0), ("", 0), ("", 0)];
        let mut mats_len = 1usize;
        let mut label_parts: [&str; 4] = [bone_name, "", "", ""];
        let mut lp_len = 1usize;
        if let Some(s) = necro {
            let n_name = match s {
                SideOmen::Sinistral => "Omen of Sinistral Necromancy",
                SideOmen::Dextral => "Omen of Dextral Necromancy",
            };
            mats[mats_len] = (n_name, 1);
            mats_len += 1;
            label_parts[lp_len] = n_name;
            lp_len += 1;
        }
        if let Some(l) = lord {
            let l_name = abyssal_lord_omen_name(l);
            mats[mats_len] = (l_name, 1);
            mats_len += 1;
            label_parts[lp_len] = l_name;
            lp_len += 1;
        }
        if with_echoes {
            mats[mats_len] = ("Omen of Abyssal Echoes", 1);
            mats_len += 1;
            label_parts[lp_len] = "Omen of Abyssal Echoes";
            lp_len += 1;
        }

        if let Some(rec) = build_recommendation_str(
            label_parts[..lp_len].join(" + "),
            prob_est,
            &mats[..mats_len],
            net_val,
            outcome.gain_note.clone(),
            outcome.risk_note.clone(),
            wallet,
            economy,
            div_rate,
        ) {
            bone_candidates.push((rec.ev_score, rec));
        }
    }
}
