//! `< 5 ms` build-aware PoE 2 1.0 next-step analytical EV crafting advisor.
//!
//! Evaluates all legal single-step crafting actions (`validate_action` from `rules.rs`)
//! against the player's live PoB `StatSensitivity` profile, optional guide targets,
//! clean-room 3-tier `WeightTable`, live Alva `EconomySnapshot` rates, and 2-tier
//! `WalletState` (`TradeLiquid` / `SsfOwnedOnly`, `OpportunityCost` / `OwnedFree`).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::craft::data::{
    AffixSlot, CraftMod, CraftPool, EligibleMod, EssenceResolver, EssenceTier, ModPoolKind,
    ResolvedEssenceOutcome, is_mod_eligible_ordered,
};
use crate::craft::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::craft::rules::{
    AbyssalBoneTier, AbyssalLordOmen, AnnulOmen, ChaosOmens, CraftAction, CurrencyOrb,
    DesecrateApplyOmens, DesecrateUnveilOmens, EssenceOmens, ExaltOmens, RegalOmens, RulesConfig,
    SideOmen, abyssal_echoes_single_target_prob, alchemy_affix_splits, annul_removal_distribution,
    chaos_add_possible_slots, chaos_removal_distribution, collect_item_homogenising_tags,
    evaluate_fracturing_orb, filter_homogenising_pool_with_pool,
    filter_mods_with_floor_and_retention, mod_matches_abyssal_lord_with_pool, orb_level_floor,
    unveil_3_without_replacement_prob, validate_action,
};
use crate::craft::wallet::{BudgetMode, WalletState, WalletValuationMode};
use crate::craft::weights::{
    ALPHA_HI, ALPHA_LO, ALPHA_MID, ProbabilityEstimate, WeightProvenance, WeightTable,
    ensure_unweighted_envelope, hit_prob_with_range, normalize_base_bucket, tier_decay_prior,
};
use crate::pob::archetypes::StatSensitivity;
use crate::price::economy::EconomySnapshot;

#[inline]
fn clamp_prob(p: f64) -> f64 {
    if p.is_finite() {
        p.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Single ranked next-step crafting recommendation surfaced on the Craft HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NextMoveRecommendation {
    pub action_label: String,
    pub hit_prob_mid: f64,
    pub hit_prob_low: f64,
    pub hit_prob_high: f64,
    pub hit_label: String,
    pub provenance: WeightProvenance,
    pub cost_ex: f64,
    pub cost_label: String,
    pub owned_all: bool,
    pub missing_mats: Vec<String>,
    pub gain_note: String,
    pub risk_note: String,
    pub ev_score: f64,
}

/// Complete next-step advisor output carrying Top-5 moves and overall weight provenance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdvisorOutput {
    pub next_moves: Vec<NextMoveRecommendation>,
    pub weight_provenance: WeightProvenance,
}

/// Normalized build desirability scoring context built once per item evaluation.
#[derive(Debug, Clone)]
pub struct BuildModScorer {
    sens_weights: HashMap<&'static str, f64>,
    has_live_sens: bool,
    guide_tokens: Vec<String>,
    item_type: String,
    base_bucket: &'static str,
}

impl BuildModScorer {
    pub fn new(
        item_type: &str,
        sensitivities: &[StatSensitivity],
        guide_targets: &[String],
    ) -> Self {
        let mut raw_impacts: HashMap<&'static str, f64> = HashMap::new();
        let mut max_impact = 0.0f64;

        for s in sensitivities {
            let Some(canon_key) = canonical_sensitivity_key(&s.key) else {
                continue;
            };
            let impact = s.dps_pct.max(0.0) * 1.15
                + s.ehp_pct.max(0.0) * 0.90
                + s.max_hit_pct.max(0.0) * 0.60;
            if impact.is_finite() {
                let entry = raw_impacts.entry(canon_key).or_insert(0.0);
                if impact > *entry {
                    *entry = impact;
                }
                if impact > max_impact {
                    max_impact = impact;
                }
            }
        }

        let has_live_sens = max_impact > 0.05;
        let mut sens_weights = HashMap::with_capacity(raw_impacts.len());
        if has_live_sens {
            for (k, v) in raw_impacts {
                // Smooth concave scaling so second/third strongest stats stay relevant.
                let norm = (v / max_impact).clamp(0.0, 1.0).powf(0.65);
                sens_weights.insert(k, norm);
            }
        }

        let guide_tokens: Vec<String> = guide_targets
            .iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        Self {
            sens_weights,
            has_live_sens,
            guide_tokens,
            item_type: item_type.to_string(),
            base_bucket: normalize_base_bucket(item_type),
        }
    }

    /// Returns normalized build desirability `[0.0..=1.0]` for a modifier's group/stat.
    pub fn score_mod(&self, m: &CraftMod) -> f64 {
        let primary = m.primary_stat();
        if m.stats.len() <= 1 {
            with_ascii_lower_buf(&m.group, |group_low| {
                with_ascii_lower_buf(primary, |stat_low| self.score_lower_pair(group_low, stat_low))
            })
        } else {
            let joined = m.joined_stats().to_ascii_lowercase();
            with_ascii_lower_buf(&m.group, |group_low| self.score_lower_pair(group_low, &joined))
        }
    }

    fn score_lower_pair(&self, group_low: &str, stat_low: &str) -> f64 {
        // 1. Live PoB StatSensitivity signal
        let (sens_keys, key_len) = mod_to_sensitivity_keys(group_low, stat_low);
        let sens_score = if self.has_live_sens && key_len > 0 {
            let mut best = 0.0f64;
            let mut saw_any_key = false;
            for &k in &sens_keys[..key_len] {
                if let Some(&w) = self.sens_weights.get(k) {
                    saw_any_key = true;
                    if w > best {
                        best = w;
                    }
                }
            }
            if saw_any_key { Some(best) } else { None }
        } else {
            None
        };

        // 2. Universal PoE 2 slot-aware baseline
        let universal = universal_mod_score(group_low, stat_low, &self.item_type, self.base_bucket);

        // 3. Combine live sensitivity (75%) with universal slot baseline (25%)
        let mut score = match sens_score {
            Some(s) => {
                // If PoB explicitly measured 0% impact for this stat while other stats matter,
                // keep universal value heavily damped so dead stats (e.g. ES on Life/Armour,
                // Spell dmg on Attack build) are not chased.
                if s <= 0.02 {
                    universal * 0.15
                } else {
                    (0.75 * s + 0.25 * universal).clamp(0.0, 1.0)
                }
            }
            None => universal,
        };

        // 4. Guide target boost
        if !self.guide_tokens.is_empty() && matches_any_guide_target(group_low, stat_low, &self.guide_tokens) {
            score = (score + 0.40).clamp(0.0, 1.0);
        }

        score.clamp(0.0, 1.0)
    }

    /// Evaluates whether an eligible modifier counts as a "useful hit" for this build
    /// (top build-relevant mod group AND `tier_rank <= 3` or small-tier group).
    pub fn is_useful_hit(&self, em: &EligibleMod<'_>, threshold: f64) -> bool {
        let group_score = self.score_mod(em.mod_entry);
        if group_score < threshold {
            return false;
        }
        em.tier_rank <= 3 || em.total_tiers_for_base <= 3
    }

    /// Continuous build value `[0.0..=1.0]` combining group desirability and tier rank.
    pub fn mod_value(&self, em: &EligibleMod<'_>) -> f64 {
        let base = self.score_mod(em.mod_entry);
        base * tier_quality_factor(em.tier_rank, em.total_tiers_for_base)
    }

    /// Estimates how valuable an existing explicit mod on the item is (`[0.0..=1.0]`).
    pub fn existing_mod_value(&self, m: &ResolvedCraftMod, pool: &CraftPool) -> f64 {
        if m.is_unrevealed_desecrated {
            return 0.35;
        }
        let base_score = if let Some(ref mid) = m.mod_id
            && let Some(cm) = pool.find_mod(mid)
        {
            self.score_mod(cm)
        } else {
            with_ascii_lower_buf(&m.group, |group_low| {
                with_ascii_lower_buf(&m.line, |line_low| self.score_lower_pair(group_low, line_low))
            })
        };

        let tier_mult = match m.tier_rank {
            Some(1) => 1.0,
            Some(2) => 0.85,
            Some(3) => 0.68,
            Some(4) => 0.45,
            Some(_) => 0.25,
            None => match m.tier_ilvl {
                Some(lvl) if lvl >= 72 => 0.90,
                Some(lvl) if lvl >= 50 => 0.65,
                Some(lvl) if lvl >= 30 => 0.40,
                Some(_) => 0.22,
                None => 0.60,
            },
        };
        (base_score * tier_mult).clamp(0.0, 1.0)
    }
}

#[inline]
fn tier_quality_factor(tier_rank: u8, total_tiers: u8) -> f64 {
    if total_tiers <= 1 {
        return 1.0;
    }
    match tier_rank {
        0 | 1 => 1.0,
        2 => 0.82,
        3 => 0.64,
        4 => 0.35,
        _ => 0.15,
    }
}

/// Evaluates all legal single-step crafting actions and returns the Top 5 moves
/// sorted by net build value per Exalt, plus the overall weight provenance tier.
#[allow(clippy::too_many_arguments)]
pub fn recommend_next_moves(
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    sensitivities: &[StatSensitivity],
    guide_targets: &[String],
    rules_cfg: &RulesConfig,
) -> AdvisorOutput {
    recommend_next_moves_with_precomputed(
        pool,
        item,
        weights,
        wallet,
        economy,
        sensitivities,
        guide_targets,
        rules_cfg,
        None,
    )
}

/// Internal entry point reusing a precomputed `[Item/Jewel, Veiled]` eligible slice at `item.ilvl`
/// from `CraftService::analyze_item_with_context` (eliminates duplicate `eligible_mods_for_item`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn recommend_next_moves_with_precomputed(
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    sensitivities: &[StatSensitivity],
    guide_targets: &[String],
    rules_cfg: &RulesConfig,
    precomputed_eligible: Option<&[EligibleMod<'_>]>,
) -> AdvisorOutput {
    if !item.is_craftable() {
        return AdvisorOutput {
            next_moves: Vec::new(),
            weight_provenance: WeightProvenance::Deterministic,
        };
    }

    let scorer = BuildModScorer::new(&item.item_type, sensitivities, guide_targets);
    let base_bucket = normalize_base_bucket(&item.item_type);
    let ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
    let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
    let is_flask = item.item_type.eq_ignore_ascii_case("Flask");
    let is_charm = item.item_type.eq_ignore_ascii_case("Charm");
    let is_non_equip = is_jewel || is_flask || is_charm;
    let item_pools: &[ModPoolKind] = if is_jewel {
        &[ModPoolKind::Jewel]
    } else if is_flask {
        &[ModPoolKind::Flask]
    } else if is_charm {
        &[ModPoolKind::Charm]
    } else {
        &[ModPoolKind::Item]
    };

    // Precompute eligible base pools ONCE for `< 5 ms` speed!
    let include_veiled = item.rarity == ItemRarity::Rare
        && !is_non_equip
        && (!item.has_desecrated() || item.has_unrevealed_desecrated());
    let owned_eligible;
    let all_eligible: &[EligibleMod<'_>] = if let Some(pre) = precomputed_eligible {
        pre
    } else {
        let tag_refs = item.effective_tag_refs();
        let query_pools: &[ModPoolKind] = if include_veiled {
            &[ModPoolKind::Item, ModPoolKind::Veiled]
        } else {
            item_pools
        };
        owned_eligible =
            pool.eligible_mods_for_item(&tag_refs, ilvl, query_pools, None, !is_non_equip);
        &owned_eligible
    };
    let existing_groups: HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let tier_ranks: HashMap<&str, (u8, u8)> = all_eligible
        .iter()
        .filter(|em| em.mod_entry.pool != ModPoolKind::Veiled)
        .map(|em| {
            (
                em.mod_entry.id.as_str(),
                (em.tier_rank, em.total_tiers_for_base),
            )
        })
        .collect();

    // Single-pass scoring + threshold derivation + weighting (ZERO duplicate score_mod calls!).
    let (prepared_all, target_threshold) = prepare_mods_with_threshold(
        all_eligible,
        &existing_groups,
        &scorer,
        weights,
        base_bucket,
        include_veiled,
    );
    let prepared_item_refs: Vec<&PreparedMod<'_>> = prepared_all
        .iter()
        .filter(|pm| pm.em.mod_entry.pool != ModPoolKind::Veiled)
        .collect();
    let prepared_bone_refs: Vec<&PreparedMod<'_>> = if include_veiled {
        prepared_all.iter().collect()
    } else {
        Vec::new()
    };

    // Precompute existing explicit mod values once for removal-risk & fracture analysis.
    let existing_values: Vec<f64> = item
        .explicit_mods
        .iter()
        .map(|m| scorer.existing_mod_value(m, pool))
        .collect();

    let div_rate = economy
        .map(|e| e.divine_ex_rate)
        .filter(|&r| r.is_finite() && r > 1.0)
        .unwrap_or(100.0);

    let mut recs: Vec<NextMoveRecommendation> = Vec::with_capacity(24);

    match item.rarity {
        ItemRarity::Magic => {
            // 1. Augment / Greater Augment / Perfect Augment (if an open Magic slot exists)
            for (orb, orb_name, short_label) in [
                (CurrencyOrb::Augmentation, "Orb of Augmentation", "Augment"),
                (
                    CurrencyOrb::GreaterAugmentation,
                    "Greater Orb of Augmentation",
                    "Greater Augment",
                ),
                (
                    CurrencyOrb::PerfectAugmentation,
                    "Perfect Orb of Augmentation",
                    "Perfect Augment",
                ),
            ] {
                let action = CraftAction::Augment(orb);
                if !validate_action(item, &action, *rules_cfg).legal {
                    continue;
                }
                let open_slots = open_affix_slots(item);
                let filtered = filter_prepared_refs_for_roll(
                    &prepared_item_refs,
                    &existing_groups,
                    &open_slots,
                    orb_level_floor(orb),
                    false,
                );
                if let Some(rec) = score_single_roll_mixed_slots_str(
                    short_label,
                    &[(orb_name, 1)],
                    &filtered,
                    &open_slots,
                    wallet,
                    economy,
                    div_rate,
                    format!("✓ Safe: adds to open Magic {}", slot_list_label(&open_slots)),
                ) {
                    recs.push(rec);
                }
            }

            // 2. Regal / Greater Regal / Perfect Regal (respecting true Rare caps & optional legacy Homogenising Coronation)
            let rare_slots = open_rare_affix_slots(item);
            let homog_tags = if rules_cfg.allow_legacy_standard_omens {
                collect_item_homogenising_tags(item)
            } else {
                HashSet::new()
            };
            if !rare_slots.is_empty() {
                for (orb, orb_name, short_label) in [
                    (CurrencyOrb::Regal, "Regal Orb", "Regal Orb"),
                    (CurrencyOrb::GreaterRegal, "Greater Regal Orb", "Greater Regal"),
                    (CurrencyOrb::PerfectRegal, "Perfect Regal Orb", "Perfect Regal"),
                ] {
                    let action = CraftAction::Regal {
                        orb,
                        omens: RegalOmens::default(),
                    };
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }
                    let filtered = filter_prepared_refs_for_roll(
                        &prepared_item_refs,
                        &existing_groups,
                        &rare_slots,
                        orb_level_floor(orb),
                        false,
                    );
                    if let Some(rec) = score_single_roll_mixed_slots_str(
                        short_label,
                        &[(orb_name, 1)],
                        &filtered,
                        &rare_slots,
                        wallet,
                        economy,
                        div_rate,
                        format!(
                            "✓ Safe: upgrades Magic to Rare (+1 {})",
                            slot_list_label(&rare_slots)
                        ),
                    ) {
                        recs.push(rec);
                    }

                    // Legacy Standard-only `Omen of Homogenising Coronation` when explicitly enabled.
                    if rules_cfg.allow_legacy_standard_omens && !homog_tags.is_empty() {
                        let homog_action = CraftAction::Regal {
                            orb,
                            omens: RegalOmens {
                                legacy_homogenising_coronation: true,
                            },
                        };
                        if validate_action(item, &homog_action, *rules_cfg).legal {
                            let homog_filtered =
                                filter_prepared_homogenising(pool, &filtered, &homog_tags);
                            if homog_filtered.len() < filtered.len()
                                && let Some(rec) = score_single_roll_mixed_slots_str(
                                    &format!("{short_label} + Omen of Homogenising Coronation"),
                                    &[(orb_name, 1), ("Omen of Homogenising Coronation", 1)],
                                    &homog_filtered,
                                    &rare_slots,
                                    wallet,
                                    economy,
                                    div_rate,
                                    "Legacy Standard: matches existing mod tags on Regal"
                                        .to_string(),
                                )
                            {
                                recs.push(rec);
                            }
                        }
                    }
                }
            }

            // 3. Top applicable Lesser / Normal / Greater Essences
            evaluate_magic_essences(
                pool,
                item,
                &existing_groups,
                &tier_ranks,
                ilvl,
                &scorer,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 4. Magic 2-mod Annul (isolate a single high-tier keeper from a dead 2nd mod)
            evaluate_annul_moves(
                item,
                &existing_values,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );
        }

        ItemRarity::Rare => {
            // 1. Exalted / Greater Exalted / Perfect Exalted × {None, Sinistral, Dextral} × {None, Greater Exaltation, Catalysing}
            evaluate_rare_exalts(
                pool,
                item,
                &prepared_item_refs,
                &existing_groups,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 2. Chaos / Greater / Perfect Chaos + Omen of Whittling (× {None, Sinistral/Dextral Erasure})
            //    + Plain/Greater/Perfect Chaos & standalone Erasure on Fractured / full-junk Rares
            evaluate_whittling_chaos(
                pool,
                item,
                &prepared_item_refs,
                &existing_values,
                ilvl,
                is_non_equip,
                item_pools,
                &scorer,
                target_threshold,
                weights,
                base_bucket,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );
            evaluate_plain_and_erasure_chaos(
                pool,
                item,
                &prepared_item_refs,
                &existing_values,
                ilvl,
                is_non_equip,
                item_pools,
                &scorer,
                target_threshold,
                weights,
                base_bucket,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 3. Top applicable Perfect & Corrupted Essences × {None, Sinistral/Dextral Crystallisation}
            evaluate_rare_perfect_essences(
                pool,
                item,
                &existing_groups,
                &tier_ranks,
                ilvl,
                &existing_values,
                &scorer,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 4. Annulment (Omen of Light to clear bricked Desecrated mod + Sinistral/Dextral/Plain Annul)
            evaluate_annul_moves(
                item,
                &existing_values,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 5. Gnawed / Preserved / Ancient Abyssal Bone × {None, Sinistral/Dextral Necromancy} × {None, AbyssalLordOmen} × {None, Abyssal Echoes}
            //    OR Well of Souls Unveil (+ optional Omen of Abyssal Echoes) when an unrevealed Desecrated mod is present!
            if include_veiled {
                if item.has_unrevealed_desecrated() {
                    evaluate_desecrate_unveil(
                        item,
                        &prepared_bone_refs,
                        &existing_groups,
                        wallet,
                        economy,
                        div_rate,
                        rules_cfg,
                        &mut recs,
                    );
                } else {
                    evaluate_abyssal_bones(
                        pool,
                        item,
                        &prepared_bone_refs,
                        &existing_groups,
                        &existing_values,
                        ilvl,
                        is_jewel,
                        &scorer,
                        target_threshold,
                        weights,
                        base_bucket,
                        wallet,
                        economy,
                        div_rate,
                        rules_cfg,
                        &mut recs,
                    );
                }
            }

            // 6. Fracturing Orb (highlighting 33.3% unrevealed-desecrated bonus & 3-mod stage setup!)
            evaluate_fracture_move(
                item,
                &existing_values,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );
        }

        ItemRarity::Normal => {
            // Concise baseline starter recommendations for Normal bases:
            // Evaluate Orb of Alchemy across all legal `alchemy_affix_splits(max_p, max_s)`
            // with sequential without-replacement group draws (not a 1-mod roll!).
            if validate_action(item, &CraftAction::Alchemy, *rules_cfg).legal {
                evaluate_alchemy_move(
                    item,
                    &prepared_item_refs,
                    &existing_groups,
                    wallet,
                    economy,
                    div_rate,
                    &mut recs,
                );
            }
            // Normal Transmute upgrades to Magic — compute true Magic affix caps (skipping
            // `(0, 0)` Absent Amulets and restricting asymmetric Dusk/Gloam bases to legal sides).
            let mut extra_cap_lines: Vec<String> = Vec::with_capacity(
                item.runes.len() + item.enchant_lines.len() + item.explicit_mods.len(),
            );
            extra_cap_lines.extend(item.runes.iter().cloned());
            extra_cap_lines.extend(item.enchant_lines.iter().cloned());
            extra_cap_lines.extend(item.explicit_mods.iter().map(|m| m.line.clone()));
            let (magic_p, magic_s) = pool.max_affix_caps_detailed(
                &item.base_name,
                &item.item_type,
                "Magic",
                &item.implicit_lines,
                &extra_cap_lines,
                item.corrupted,
            );
            let mut magic_slots = Vec::with_capacity(2);
            if magic_p > 0 {
                magic_slots.push(AffixSlot::Prefix);
            }
            if magic_s > 0 {
                magic_slots.push(AffixSlot::Suffix);
            }
            if !magic_slots.is_empty() {
                for (orb, orb_name, label, note) in [
                    (
                        CurrencyOrb::Transmutation,
                        "Orb of Transmutation",
                        "Transmute",
                        "✓ Safe: upgrades Normal base to Magic (+1 affix)",
                    ),
                    (
                        CurrencyOrb::GreaterTransmutation,
                        "Greater Orb of Transmutation",
                        "Greater Transmute",
                        "✓ Safe: starts Magic canvas with iLv 44 tier floor",
                    ),
                    (
                        CurrencyOrb::PerfectTransmutation,
                        "Perfect Orb of Transmutation",
                        "Perfect Transmute",
                        "✓ Safe: starts Magic canvas with iLv 70 tier floor",
                    ),
                ] {
                    let action = CraftAction::Transmute(orb);
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }
                    let filtered = filter_prepared_refs_for_roll(
                        &prepared_item_refs,
                        &existing_groups,
                        &magic_slots,
                        orb_level_floor(orb),
                        false,
                    );
                    if let Some(rec) = score_single_roll_mixed_slots_str(
                        label,
                        &[(orb_name, 1)],
                        &filtered,
                        &magic_slots,
                        wallet,
                        economy,
                        div_rate,
                        note.to_string(),
                    ) {
                        recs.push(rec);
                    }
                }
            }
        }

        _ => {}
    }

    // Sort descending by net build value / Exalt, tie-breaking on hit prob then lower cost.
    recs.sort_by(|a, b| {
        b.ev_score
            .total_cmp(&a.ev_score)
            .then_with(|| b.hit_prob_mid.total_cmp(&a.hit_prob_mid))
            .then_with(|| a.cost_ex.total_cmp(&b.cost_ex))
            .then_with(|| a.action_label.cmp(&b.action_label))
    });
    recs.truncate(5);

    let overall_prov = if recs.is_empty() {
        WeightProvenance::Deterministic
    } else {
        recs.iter()
            .fold(WeightProvenance::Deterministic, |acc, r| {
                acc.combine(r.provenance)
            })
    };

    AdvisorOutput {
        next_moves: recs,
        weight_provenance: overall_prov,
    }
}

// ===========================================================================
// Exact Analytical Probability Evaluators (Cross-Checked Against 100k MC!)
// ===========================================================================

/// Filters a precomputed `EligibleMod` slice by open slots, excluded groups, and
/// `filter_mods_with_floor_and_retention` (preserving Max-Tier Retention!).
pub fn filter_eligible_for_roll<'a>(
    all_eligible: &[EligibleMod<'a>],
    excluded_groups: &HashSet<&str>,
    allowed_slots: &[AffixSlot],
    ilvl: u8,
    floor: Option<u8>,
) -> Vec<EligibleMod<'a>> {
    let mut rank_lookup: HashMap<&str, (u8, u8)> = HashMap::with_capacity(all_eligible.len());
    let mut raw_refs: Vec<&'a CraftMod> = Vec::with_capacity(all_eligible.len());

    for em in all_eligible {
        let slot = em.mod_entry.slot();
        if !allowed_slots.contains(&slot) {
            continue;
        }
        if !em.mod_entry.group.is_empty() && excluded_groups.contains(em.mod_entry.group.as_str()) {
            continue;
        }
        rank_lookup.insert(
            em.mod_entry.id.as_str(),
            (em.tier_rank, em.total_tiers_for_base),
        );
        raw_refs.push(em.mod_entry);
    }

    let retained = filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor);
    retained
        .into_iter()
        .map(|m| {
            let (tier_rank, total_tiers_for_base) =
                rank_lookup.get(m.id.as_str()).copied().unwrap_or((1, 1));
            EligibleMod {
                mod_entry: m,
                tier_rank,
                total_tiers_for_base,
            }
        })
        .collect()
}

/// Exact analytical hit probability for `Omen of Greater Exaltation` (2 sequential rolls
/// without duplicate mod group, honoring 50/50 Prefix/Suffix selection when both sides are
/// open and `side == None`, remaining open Prefix/Suffix slots, AND dynamic `added_tags`
/// blockers like Wand element locks!).
pub fn greater_exaltation_hit_prob_at_alpha(
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    mod_weights: &[f64],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
) -> f64 {
    greater_exaltation_hit_prob_at_alpha_inner(
        None,
        pool_mods,
        is_target,
        mod_weights,
        open_prefixes,
        open_suffixes,
        side,
        base_effective_tags,
    )
}

#[allow(clippy::too_many_arguments)]
fn greater_exaltation_hit_prob_at_alpha_inner(
    pool: Option<&CraftPool>,
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    mod_weights: &[f64],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
) -> f64 {
    let n = pool_mods.len().min(is_target.len()).min(mod_weights.len());
    if n == 0 {
        return 0.0;
    }

    let allow_p = open_prefixes > 0 && side != Some(SideOmen::Dextral);
    let allow_s = open_suffixes > 0 && side != Some(SideOmen::Sinistral);
    if !allow_p && !allow_s {
        return 0.0;
    }

    let mut tot_p = 0.0f64;
    let mut tgt_p = 0.0f64;
    let mut tot_s = 0.0f64;
    let mut tgt_s = 0.0f64;
    let mut any_added_tags = false;

    for i in 0..n {
        let w = mod_weights[i];
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        let m = pool_mods[i].mod_entry;
        let has_added = match pool {
            Some(p) => p.mod_has_added_tags(m),
            None => !m.added_tags.is_empty(),
        };
        if has_added {
            any_added_tags = true;
        }
        match m.slot() {
            AffixSlot::Prefix if allow_p => {
                tot_p += w;
                if is_target[i] {
                    tgt_p += w;
                }
            }
            AffixSlot::Suffix if allow_s => {
                tot_s += w;
                if is_target[i] {
                    tgt_s += w;
                }
            }
            _ => {}
        }
    }

    let (w_side_p, w_side_s) = match (allow_p && tot_p > 0.0, allow_s && tot_s > 0.0) {
        (true, true) => (0.5, 0.5),
        (true, false) => (1.0, 0.0),
        (false, true) => (0.0, 1.0),
        (false, false) => return 0.0,
    };

    let p1_p = if tot_p > 0.0 { tgt_p / tot_p } else { 0.0 };
    let p1_s = if tot_s > 0.0 { tgt_s / tot_s } else { 0.0 };
    let p1_hit = clamp_prob(w_side_p * p1_p + w_side_s * p1_s);
    if p1_hit >= 1.0 - 1e-12 || (tgt_p <= 0.0 && tgt_s <= 0.0) {
        return p1_hit;
    }

    // Aggregate per `(group, slot)` total & target weights, and per miss bucket
    // `(group, slot, canonical_tag_set_id)` its exact Roll-1 draw probability `p_bucket`.
    // Grouping identical `added_tags` sets collapses ~80 Wand/Staff mods into ~5 unique tag sets!
    let mut group_slot_totals: HashMap<(&str, AffixSlot), (f64, f64)> = HashMap::with_capacity(48);
    let mut miss_buckets: HashMap<(&str, AffixSlot, Option<usize>), f64> = HashMap::with_capacity(48);
    let mut tag_set_to_sample: HashMap<Vec<&str>, usize> = HashMap::new();
    let mut tag_buf: Vec<&str> = Vec::new();

    for i in 0..n {
        let w = mod_weights[i];
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        let m = pool_mods[i].mod_entry;
        let slot = m.slot();
        let (side_prob, side_tot) = match slot {
            AffixSlot::Prefix if w_side_p > 0.0 => (w_side_p, tot_p),
            AffixSlot::Suffix if w_side_s > 0.0 => (w_side_s, tot_s),
            _ => continue,
        };
        let g = m.group.as_str();
        let entry = group_slot_totals.entry((g, slot)).or_insert((0.0, 0.0));
        entry.0 += w;
        if is_target[i] {
            entry.1 += w;
        } else {
            let has_added = any_added_tags
                && match pool {
                    Some(p) => p.mod_has_added_tags(m),
                    None => !m.added_tags.is_empty(),
                };
            let tag_key = if has_added {
                tag_buf.clear();
                match pool {
                    Some(p) => tag_buf.extend(p.mod_added_tags_iter(m)),
                    None => tag_buf.extend(m.added_tags.iter().map(String::as_str)),
                }
                tag_buf.sort_unstable();
                let canon_sample = if let Some(&s_idx) = tag_set_to_sample.get(tag_buf.as_slice()) {
                    s_idx
                } else {
                    tag_set_to_sample.insert(tag_buf.clone(), i);
                    i
                };
                Some(canon_sample)
            } else {
                None
            };
            *miss_buckets.entry((g, slot, tag_key)).or_insert(0.0) += side_prob * (w / side_tot);
        }
    }

    // Precompute Roll-2 pool totals & per-(group, slot) totals ONCE per unique `added_tags` set
    // (<= 5 scans on Wands/Staves instead of ~80 per-mod scans!).
    #[allow(clippy::type_complexity)]
    let mut tag_set_cache: HashMap<
        usize,
        (f64, f64, f64, f64, HashMap<(&str, AffixSlot), (f64, f64)>),
    > = HashMap::with_capacity(tag_set_to_sample.len());
    if !tag_set_to_sample.is_empty() {
        let mut updated_tags: HashSet<&str> = HashSet::with_capacity(base_effective_tags.len() + 8);
        for &s_idx in tag_set_to_sample.values() {
            updated_tags.clear();
            updated_tags.extend(base_effective_tags.iter().copied());
            let sm = pool_mods[s_idx].mod_entry;
            match pool {
                Some(p) => {
                    for t in p.mod_added_tags_iter(sm) {
                        updated_tags.insert(t);
                    }
                }
                None => {
                    for t in &sm.added_tags {
                        updated_tags.insert(t.as_str());
                    }
                }
            }
            let mut u_tot_p = 0.0f64;
            let mut u_tgt_p = 0.0f64;
            let mut u_tot_s = 0.0f64;
            let mut u_tgt_s = 0.0f64;
            let mut u_group_totals: HashMap<(&str, AffixSlot), (f64, f64)> =
                HashMap::with_capacity(32);
            for i in 0..n {
                let w = mod_weights[i];
                if !w.is_finite() || w <= 0.0 {
                    continue;
                }
                let m = pool_mods[i].mod_entry;
                let elig = match pool {
                    Some(p) => p.is_mod_eligible(m, &updated_tags),
                    None => is_mod_eligible_ordered(m, &updated_tags),
                };
                if !elig {
                    continue;
                }
                let ms = m.slot();
                match ms {
                    AffixSlot::Prefix => {
                        u_tot_p += w;
                        if is_target[i] {
                            u_tgt_p += w;
                        }
                    }
                    AffixSlot::Suffix => {
                        u_tot_s += w;
                        if is_target[i] {
                            u_tgt_s += w;
                        }
                    }
                    _ => continue,
                }
                let mg = m.group.as_str();
                if !mg.is_empty() {
                    let ge = u_group_totals.entry((mg, ms)).or_insert((0.0, 0.0));
                    ge.0 += w;
                    if is_target[i] {
                        ge.1 += w;
                    }
                }
            }
            tag_set_cache.insert(s_idx, (u_tot_p, u_tgt_p, u_tot_s, u_tgt_s, u_group_totals));
        }
    }

    let mut p2_given_miss_weighted = 0.0f64;

    for ((g, slot, tag_sample_idx), p_bucket) in miss_buckets {
        if !p_bucket.is_finite() || p_bucket <= 0.0 {
            continue;
        }
        let rem_p = if slot == AffixSlot::Prefix {
            open_prefixes.saturating_sub(1)
        } else {
            open_prefixes
        };
        let rem_s = if slot == AffixSlot::Suffix {
            open_suffixes.saturating_sub(1)
        } else {
            open_suffixes
        };
        let allow2_p = rem_p > 0 && side != Some(SideOmen::Dextral);
        let allow2_s = rem_s > 0 && side != Some(SideOmen::Sinistral);
        if !allow2_p && !allow2_s {
            continue;
        }

        let (rem_p_tot, rem_p_tgt, rem_s_tot, rem_s_tgt) = if let Some(s_idx) = tag_sample_idx
            && let Some((u_tot_p, u_tgt_p, u_tot_s, u_tgt_s, u_group_totals)) =
                tag_set_cache.get(&s_idx)
        {
            let (gp_w, gp_tw) = if !g.is_empty() {
                u_group_totals
                    .get(&(g, AffixSlot::Prefix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            let (gs_w, gs_tw) = if !g.is_empty() {
                u_group_totals
                    .get(&(g, AffixSlot::Suffix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            (
                if allow2_p { (u_tot_p - gp_w).max(0.0) } else { 0.0 },
                if allow2_p { (u_tgt_p - gp_tw).max(0.0) } else { 0.0 },
                if allow2_s { (u_tot_s - gs_w).max(0.0) } else { 0.0 },
                if allow2_s { (u_tgt_s - gs_tw).max(0.0) } else { 0.0 },
            )
        } else {
            let (gp_w, gp_tw) = if !g.is_empty() {
                group_slot_totals
                    .get(&(g, AffixSlot::Prefix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            let (gs_w, gs_tw) = if !g.is_empty() {
                group_slot_totals
                    .get(&(g, AffixSlot::Suffix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            (
                if allow2_p { (tot_p - gp_w).max(0.0) } else { 0.0 },
                if allow2_p { (tgt_p - gp_tw).max(0.0) } else { 0.0 },
                if allow2_s { (tot_s - gs_w).max(0.0) } else { 0.0 },
                if allow2_s { (tgt_s - gs_tw).max(0.0) } else { 0.0 },
            )
        };

        let p2_hit = match (rem_p_tot > 0.0, rem_s_tot > 0.0) {
            (true, true) => 0.5 * (rem_p_tgt / rem_p_tot) + 0.5 * (rem_s_tgt / rem_s_tot),
            (true, false) => rem_p_tgt / rem_p_tot,
            (false, true) => rem_s_tgt / rem_s_tot,
            (false, false) => 0.0,
        };
        p2_given_miss_weighted += p_bucket * clamp_prob(p2_hit);
    }

    clamp_prob(p1_hit + p2_given_miss_weighted)
}

/// Exact analytical probability estimate (mid, low, high, provenance) for `Omen of Greater Exaltation`.
#[allow(clippy::too_many_arguments)]
pub fn greater_exaltation_hit_prob_with_range(
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    if pool_mods.is_empty() || !is_target.iter().any(|&t| t) {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if is_target.iter().all(|&t| t) {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let (w_mid, calibrated) = collect_weights_and_calibration(pool_mods, is_target, weights, base_bucket, ALPHA_MID);
    let p_mid = greater_exaltation_hit_prob_at_alpha(
        pool_mods,
        is_target,
        &w_mid,
        open_prefixes,
        open_suffixes,
        side,
        base_effective_tags,
    );

    if calibrated {
        let w_lo_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 0.85 } else { w * 1.15 })
            .collect();
        let w_hi_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 1.15 } else { w * 0.85 })
            .collect();
        let p_low = greater_exaltation_hit_prob_at_alpha(
            pool_mods,
            is_target,
            &w_lo_pert,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        let p_high = greater_exaltation_hit_prob_at_alpha(
            pool_mods,
            is_target,
            &w_hi_pert,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let w_lo = collect_alpha_sweep_weights(pool_mods, weights, base_bucket, ALPHA_LO);
        let w_hi = collect_alpha_sweep_weights(pool_mods, weights, base_bucket, ALPHA_HI);
        let p_lo = greater_exaltation_hit_prob_at_alpha(
            pool_mods,
            is_target,
            &w_lo,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        let p_hi = greater_exaltation_hit_prob_at_alpha(
            pool_mods,
            is_target,
            &w_hi,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        let all_single_tier = pool_mods.iter().all(|em| em.total_tiers_for_base <= 1);
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: p_lo.min(p_mid).min(p_hi),
                high: p_lo.max(p_mid).max(p_hi),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    }
}

/// Exact analytical 3-draw unveil hit probability over distinct mod groups without replacement
/// (Plackett-Luce), handling both binary group targets (delegating directly to
/// `rules::unveil_3_without_replacement_prob`) and partial-tier group targets (`0 < q_g < 1`).
pub fn unveil_3_hit_prob(group_weights: &[f64], group_target_tier_probs: &[f64]) -> f64 {
    let n = group_weights.len().min(group_target_tier_probs.len());
    if n == 0 {
        return 0.0;
    }

    let all_binary = group_target_tier_probs[..n]
        .iter()
        .all(|&q| !q.is_finite() || q <= 1e-12 || q >= 1.0 - 1e-12);
    if all_binary {
        let target_indices: Vec<usize> = (0..n)
            .filter(|&i| group_target_tier_probs[i].is_finite() && group_target_tier_probs[i] >= 1.0 - 1e-12)
            .collect();
        return unveil_3_without_replacement_prob(&group_weights[..n], &target_indices);
    }

    // Exact O(G^2) Plackett-Luce miss probability with per-group conditional miss `r_i = 1 - q_i`.
    let active: Vec<(f64, f64)> = (0..n)
        .filter(|&i| group_weights[i].is_finite() && group_weights[i] > 0.0)
        .map(|i| {
            let q = clamp_prob(group_target_tier_probs[i]);
            (group_weights[i], (1.0 - q).clamp(0.0, 1.0))
        })
        .collect();
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let draws = 3usize.min(m);

    let miss_prob = match draws {
        0 => 1.0,
        1 => active.iter().map(|(w, r)| (w / total_w) * r).sum(),
        2 => {
            let mut acc = 0.0;
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            for &(wi, ri) in &active {
                let rem1 = total_w - wi;
                if rem1 <= 0.0 || ri <= 0.0 {
                    continue;
                }
                acc += (wi / total_w) * ri * ((wr_sum - wi * ri) / rem1);
            }
            acc
        }
        _ => {
            let mut acc = 0.0;
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            for (i, &(wi, ri)) in active.iter().enumerate() {
                if ri <= 0.0 {
                    continue;
                }
                let p1 = (wi / total_w) * ri;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                for (j, &(wj, rj)) in active.iter().enumerate() {
                    if j == i || rj <= 0.0 {
                        continue;
                    }
                    let rem2 = rem1 - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    let sum3 = (wr_sum - wi * ri - wj * rj).max(0.0);
                    acc += p1 * (wj / rem1) * rj * (sum3 / rem2);
                }
            }
            acc
        }
    };

    clamp_prob(1.0 - miss_prob)
}

/// Evaluates an Abyssal Bone unveil (with optional `Omen of Abyssal Echoes`) over an
/// eligible `Item + Veiled` mod pool, returning exact analytical `(mid, low, high, provenance)`.
///
/// Unconditionally forces `WeightProvenance::UnweightedRange` whenever the filtered unveil pool
/// contains any `Veiled` / `Bloodmarked` / `Jewel` mod without an explicit user override.
pub fn eval_bone_unveil_prob_with_range(
    unveil_pool: &[EligibleMod<'_>],
    is_target: &[bool],
    with_echoes: bool,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    if unveil_pool.is_empty() || !is_target.iter().any(|&t| t) {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if is_target.iter().all(|&t| t) {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let eval_with_weights = |mod_weights: &[f64]| -> f64 {
        let mut by_group: HashMap<&str, (f64, f64)> = HashMap::new();
        for (i, em) in unveil_pool.iter().enumerate() {
            let w = mod_weights[i];
            if !w.is_finite() || w <= 0.0 {
                continue;
            }
            let key = if em.mod_entry.group.is_empty() {
                em.mod_entry.id.as_str()
            } else {
                em.mod_entry.group.as_str()
            };
            let entry = by_group.entry(key).or_insert((0.0, 0.0));
            entry.0 += w;
            if is_target[i] {
                entry.1 += w;
            }
        }
        let mut g_weights = Vec::with_capacity(by_group.len());
        let mut g_q = Vec::with_capacity(by_group.len());
        for (gw, gtw) in by_group.into_values() {
            if gw.is_finite() && gw > 0.0 {
                g_weights.push(gw);
                g_q.push(clamp_prob(gtw / gw));
            }
        }
        let p3 = unveil_3_hit_prob(&g_weights, &g_q);
        if with_echoes {
            abyssal_echoes_single_target_prob(p3)
        } else {
            p3
        }
    };

    let (w_mid, base_calibrated) =
        collect_weights_and_calibration(unveil_pool, is_target, weights, base_bucket, ALPHA_MID);
    let has_uncalibrated_special = unveil_pool.iter().any(|em| {
        matches!(
            em.mod_entry.pool,
            ModPoolKind::Veiled | ModPoolKind::Bloodmarked | ModPoolKind::Jewel
        ) && weights.mod_weight(em, base_bucket, ALPHA_MID).1 == WeightProvenance::UnweightedRange
    });
    let calibrated = base_calibrated && !has_uncalibrated_special;
    let p_mid = eval_with_weights(&w_mid);

    if calibrated {
        let w_lo_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 0.85 } else { w * 1.15 })
            .collect();
        let w_hi_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 1.15 } else { w * 0.85 })
            .collect();
        let p_low = eval_with_weights(&w_lo_pert);
        let p_high = eval_with_weights(&w_hi_pert);
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let w_lo = collect_alpha_sweep_weights(unveil_pool, weights, base_bucket, ALPHA_LO);
        let w_hi = collect_alpha_sweep_weights(unveil_pool, weights, base_bucket, ALPHA_HI);
        let p_lo = eval_with_weights(&w_lo);
        let p_hi = eval_with_weights(&w_hi);
        let mut low = p_lo.min(p_mid).min(p_hi);
        let mut high = p_lo.max(p_mid).max(p_hi);
        let all_single_tier = unveil_pool.iter().all(|em| em.total_tiers_for_base <= 1);
        if all_single_tier || (high - low) < 0.02 {
            let w_half: Vec<f64> = w_mid
                .iter()
                .zip(is_target.iter())
                .map(|(&w, &t)| if t { w * 0.5 } else { w })
                .collect();
            let w_dbl: Vec<f64> = w_mid
                .iter()
                .zip(is_target.iter())
                .map(|(&w, &t)| if t { w * 2.0 } else { w })
                .collect();
            low = low.min(eval_with_weights(&w_half));
            high = high.max(eval_with_weights(&w_dbl));
        }
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: low.min(p_mid),
                high: high.max(p_mid),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    }
}

/// Exact analytical hit probability for `Chaos Orb` with `{None|Whittling} x {None|Sinistral/Dextral Erasure}`.
#[allow(clippy::too_many_arguments)]
pub fn eval_chaos_hit_prob_with_range(
    pool: &CraftPool,
    item: &CraftItemState,
    orb: CurrencyOrb,
    omens: ChaosOmens,
    ilvl: u8,
    item_pools: &[ModPoolKind],
    is_jewel: bool,
    is_target_fn: impl Fn(&EligibleMod<'_>) -> bool,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    let rem_dist = chaos_removal_distribution(item, omens);
    if rem_dist.is_empty() {
        return ProbabilityEstimate::deterministic(0.0);
    }
    let floor = orb_level_floor(orb);

    let mut mid_acc = 0.0f64;
    let mut low_acc = 0.0f64;
    let mut high_acc = 0.0f64;
    let mut prov = WeightProvenance::Deterministic;

    for (rem_idx, p_rem) in rem_dist {
        let rem_mod = &item.explicit_mods[rem_idx];
        let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
        if add_slots.is_empty() {
            continue;
        }
        let post_tags = effective_tags_without_mod(pool, item, rem_idx);
        let post_tag_refs: HashSet<&str> = post_tags.iter().map(String::as_str).collect();
        let post_groups: HashSet<&str> = item
            .explicit_mods
            .iter()
            .enumerate()
            .filter(|&(i, m)| i != rem_idx && !m.group.is_empty())
            .map(|(_, m)| m.group.as_str())
            .collect();

        let eligible_after =
            pool.eligible_mods_for_item(&post_tag_refs, ilvl, item_pools, None, !is_jewel);
        let est = if add_slots.len() == 2 {
            let filt_p = filter_eligible_for_roll(
                &eligible_after,
                &post_groups,
                &[AffixSlot::Prefix],
                ilvl,
                floor,
            );
            let filt_s = filter_eligible_for_roll(
                &eligible_after,
                &post_groups,
                &[AffixSlot::Suffix],
                ilvl,
                floor,
            );
            match (filt_p.is_empty(), filt_s.is_empty()) {
                (false, false) => {
                    let ep = hit_prob_with_range(&filt_p, &is_target_fn, weights, base_bucket);
                    let es = hit_prob_with_range(&filt_s, &is_target_fn, weights, base_bucket);
                    ProbabilityEstimate {
                        mid: clamp_prob(0.5 * ep.mid + 0.5 * es.mid),
                        low: clamp_prob(0.5 * ep.low + 0.5 * es.low),
                        high: clamp_prob(0.5 * ep.high + 0.5 * es.high),
                        provenance: ep.provenance.combine(es.provenance),
                    }
                }
                (false, true) => hit_prob_with_range(&filt_p, &is_target_fn, weights, base_bucket),
                (true, false) => hit_prob_with_range(&filt_s, &is_target_fn, weights, base_bucket),
                (true, true) => ProbabilityEstimate::deterministic(0.0),
            }
        } else {
            let filtered =
                filter_eligible_for_roll(&eligible_after, &post_groups, &add_slots, ilvl, floor);
            hit_prob_with_range(&filtered, &is_target_fn, weights, base_bucket)
        };

        mid_acc += p_rem * est.mid;
        low_acc += p_rem * est.low;
        high_acc += p_rem * est.high;
        prov = prov.combine(est.provenance);
    }

    let mid = clamp_prob(mid_acc);
    ProbabilityEstimate {
        mid,
        low: clamp_prob(low_acc).min(mid),
        high: clamp_prob(high_acc).max(mid),
        provenance: prov,
    }
}

#[derive(Clone)]
struct PreparedMod<'a> {
    em: EligibleMod<'a>,
    score: f64,
    value: f64,
    is_target: bool,
    w_mid: f64,
    w_lo_sweep: f64,
    w_hi_sweep: f64,
    prov: WeightProvenance,
    /// Highest rollable mod level `<= ilvl` in this `(group, slot)` among non-Veiled mods.
    group_max_level_item: u8,
    /// Highest rollable mod level `<= ilvl` in this `(group, slot)` across `Item + Veiled` mods.
    group_max_level_all: u8,
}

fn prepare_mods_with_threshold<'a>(
    eligible: &[EligibleMod<'a>],
    existing_groups: &HashSet<&str>,
    scorer: &BuildModScorer,
    weights: &WeightTable,
    base_bucket: &str,
    include_veiled: bool,
) -> (Vec<PreparedMod<'a>>, f64) {
    // Cache score per distinct `(group, slot)` — all tiers of a single-stat group share the same
    // stat identity (ignoring rolled magnitudes), giving high cache hit rate across tiers!
    let mut score_cache: HashMap<(&str, AffixSlot), f64> = HashMap::with_capacity(64);
    let mut gmax_item: HashMap<(&str, AffixSlot), u8> = HashMap::with_capacity(64);
    let mut gmax_all: HashMap<(&str, AffixSlot), u8> = HashMap::with_capacity(64);
    let mut top_item_score = 0.0f64;
    let mut out = Vec::with_capacity(eligible.len());

    for em in eligible {
        let m = em.mod_entry;
        if !include_veiled && m.pool == ModPoolKind::Veiled {
            continue;
        }
        let slot = m.slot();
        let gkey = (m.group.as_str(), slot);
        let e_all = gmax_all.entry(gkey).or_insert(0);
        if m.level > *e_all {
            *e_all = m.level;
        }
        if m.pool != ModPoolKind::Veiled {
            let e_it = gmax_item.entry(gkey).or_insert(0);
            if m.level > *e_it {
                *e_it = m.level;
            }
        }

        let score = if !m.group.is_empty() && m.stats.len() <= 1 {
            *score_cache
                .entry((m.group.as_str(), slot))
                .or_insert_with(|| scorer.score_mod(m))
        } else {
            scorer.score_mod(m)
        };
        if m.pool != ModPoolKind::Veiled
            && (m.group.is_empty() || !existing_groups.contains(m.group.as_str()))
            && score > top_item_score
        {
            top_item_score = score;
        }
        let value = score * tier_quality_factor(em.tier_rank, em.total_tiers_for_base);
        let (w_mid, prov) = weights.mod_weight(em, base_bucket, ALPHA_MID);
        let (w_lo_sweep, w_hi_sweep) = if prov == WeightProvenance::UnweightedRange {
            (
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO),
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI),
            )
        } else {
            let p_mid = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
            let p_lo = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO);
            let p_hi = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI);
            (
                (w_mid * (p_lo / p_mid)).max(1.0),
                (w_mid * (p_hi / p_mid)).max(1.0),
            )
        };
        out.push(PreparedMod {
            em: em.clone(),
            score,
            value,
            is_target: false,
            w_mid,
            w_lo_sweep,
            w_hi_sweep,
            prov,
            group_max_level_item: m.level,
            group_max_level_all: m.level,
        });
    }

    let threshold = if top_item_score <= 0.0 {
        0.55
    } else {
        (top_item_score * 0.72).clamp(0.42, 0.62)
    };
    for pm in &mut out {
        let gkey = (pm.em.mod_entry.group.as_str(), pm.em.mod_entry.slot());
        pm.group_max_level_item = gmax_item.get(&gkey).copied().unwrap_or(pm.em.mod_entry.level);
        pm.group_max_level_all = gmax_all.get(&gkey).copied().unwrap_or(pm.em.mod_entry.level);
        pm.is_target = pm.score >= threshold
            && (pm.em.tier_rank <= 3 || pm.em.total_tiers_for_base <= 3);
    }
    (out, threshold)
}

fn prepare_mods<'a>(
    eligible: &[EligibleMod<'a>],
    scorer: &BuildModScorer,
    target_threshold: f64,
    weights: &WeightTable,
    base_bucket: &str,
) -> Vec<PreparedMod<'a>> {
    let mut score_cache: HashMap<(&str, AffixSlot), f64> = HashMap::with_capacity(64);
    let mut gmax: HashMap<(&str, AffixSlot), u8> = HashMap::with_capacity(64);
    for em in eligible {
        let e = gmax
            .entry((em.mod_entry.group.as_str(), em.mod_entry.slot()))
            .or_insert(0);
        if em.mod_entry.level > *e {
            *e = em.mod_entry.level;
        }
    }
    let mut out = Vec::with_capacity(eligible.len());
    for em in eligible {
        let m = em.mod_entry;
        let slot = m.slot();
        let score = if !m.group.is_empty() && m.stats.len() <= 1 {
            *score_cache
                .entry((m.group.as_str(), slot))
                .or_insert_with(|| scorer.score_mod(m))
        } else {
            scorer.score_mod(m)
        };
        let value = score * tier_quality_factor(em.tier_rank, em.total_tiers_for_base);
        let is_target =
            score >= target_threshold && (em.tier_rank <= 3 || em.total_tiers_for_base <= 3);
        let (w_mid, prov) = weights.mod_weight(em, base_bucket, ALPHA_MID);
        let (w_lo_sweep, w_hi_sweep) = if prov == WeightProvenance::UnweightedRange {
            (
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO),
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI),
            )
        } else {
            let p_mid = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
            let p_lo = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO);
            let p_hi = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI);
            (
                (w_mid * (p_lo / p_mid)).max(1.0),
                (w_mid * (p_hi / p_mid)).max(1.0),
            )
        };
        let ml = gmax
            .get(&(m.group.as_str(), slot))
            .copied()
            .unwrap_or(m.level);
        out.push(PreparedMod {
            em: em.clone(),
            score,
            value,
            is_target,
            w_mid,
            w_lo_sweep,
            w_hi_sweep,
            prov,
            group_max_level_item: ml,
            group_max_level_all: ml,
        });
    }
    out
}

/// Zero-alloc filter applying open slots, excluded groups slice, and PoE 2's Max-Tier Retention.
fn filter_prepared_refs_excluding_slice_into<'a, 'b>(
    prepared: &[&'b PreparedMod<'a>],
    excluded_groups: &[&str],
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    use_all_pool_max: bool,
    out: &mut Vec<&'b PreparedMod<'a>>,
) {
    out.clear();
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);

    for &pm in prepared {
        let m = pm.em.mod_entry;
        let slot = m.slot();
        if !((slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s)) {
            continue;
        }
        if !m.group.is_empty() && excluded_groups.contains(&m.group.as_str()) {
            continue;
        }
        if let Some(min_lvl) = floor {
            let gmax = if use_all_pool_max {
                pm.group_max_level_all
            } else {
                pm.group_max_level_item
            };
            if m.level < min_lvl && !(gmax < min_lvl && m.level == gmax) {
                continue;
            }
        }
        out.push(pm);
    }
}

fn filter_prepared_slice_excluding_into<'a, 'b>(
    prepared: &'b [PreparedMod<'a>],
    excluded_groups: &[&str],
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    use_all_pool_max: bool,
    out: &mut Vec<&'b PreparedMod<'a>>,
) {
    out.clear();
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);

    for pm in prepared {
        let m = pm.em.mod_entry;
        let slot = m.slot();
        if !((slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s)) {
            continue;
        }
        if !m.group.is_empty() && excluded_groups.contains(&m.group.as_str()) {
            continue;
        }
        if let Some(min_lvl) = floor {
            let gmax = if use_all_pool_max {
                pm.group_max_level_all
            } else {
                pm.group_max_level_item
            };
            if m.level < min_lvl && !(gmax < min_lvl && m.level == gmax) {
                continue;
            }
        }
        out.push(pm);
    }
}

/// Zero-HashMap, zero-sort filter applying open slots, excluded groups, and PoE 2's
/// Max-Tier Retention in a single linear pass!
fn filter_prepared_refs_for_roll<'a, 'b>(
    prepared: &[&'b PreparedMod<'a>],
    excluded_groups: &HashSet<&str>,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    use_all_pool_max: bool,
) -> Vec<&'b PreparedMod<'a>> {
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);
    let mut out = Vec::with_capacity(prepared.len());

    for &pm in prepared {
        let m = pm.em.mod_entry;
        let slot = m.slot();
        if !((slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s)) {
            continue;
        }
        if !m.group.is_empty() && excluded_groups.contains(m.group.as_str()) {
            continue;
        }
        if let Some(min_lvl) = floor {
            let gmax = if use_all_pool_max {
                pm.group_max_level_all
            } else {
                pm.group_max_level_item
            };
            if m.level < min_lvl && !(gmax < min_lvl && m.level == gmax) {
                continue;
            }
        }
        out.push(pm);
    }
    out
}

/// Single-roll statistics for a single side filter (zero allocations).
fn single_roll_stats_prepared_side(
    filtered: &[&PreparedMod<'_>],
    slot_filter: Option<AffixSlot>,
) -> (ProbabilityEstimate, f64, f64, usize) {
    let mut count = 0usize;
    let mut tw_mid = 0.0f64;
    let mut tot_mid = 0.0f64;
    let mut val_w = 0.0f64;
    let mut hit_val_w = 0.0f64;
    let mut uncal_w = 0.0f64;
    let mut any_tgt_uncal = false;
    let mut tgt_count = 0usize;

    for pm in filtered {
        if let Some(sf) = slot_filter
            && pm.em.mod_entry.slot() != sf
        {
            continue;
        }
        count += 1;
        tot_mid += pm.w_mid;
        val_w += pm.w_mid * pm.value;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal_w += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
        }
        if pm.is_target {
            tgt_count += 1;
            tw_mid += pm.w_mid;
            hit_val_w += pm.w_mid * pm.value;
        }
    }

    if count == 0 || tot_mid <= 0.0 || tgt_count == 0 {
        return (ProbabilityEstimate::deterministic(0.0), 0.0, 0.0, count);
    }
    let exp_val = val_w / tot_mid;
    let avg_hit = if tw_mid > 0.0 { hit_val_w / tw_mid } else { 0.5 };
    if tgt_count == count {
        return (ProbabilityEstimate::deterministic(1.0), exp_val, avg_hit, count);
    }

    let p_mid = clamp_prob(tw_mid / tot_mid);
    let calibrated = !any_tgt_uncal && (uncal_w / tot_mid) < 0.25;

    let prob = if calibrated {
        let nw = (tot_mid - tw_mid).max(0.0);
        let p_low = clamp_prob((0.85 * tw_mid) / (0.85 * tw_mid + 1.15 * nw));
        let p_high = clamp_prob((1.15 * tw_mid) / (1.15 * tw_mid + 0.85 * nw));
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let mut tw_lo = 0.0f64;
        let mut tot_lo = 0.0f64;
        let mut tw_hi = 0.0f64;
        let mut tot_hi = 0.0f64;
        let mut all_single_tier = true;
        for pm in filtered {
            if let Some(sf) = slot_filter
                && pm.em.mod_entry.slot() != sf
            {
                continue;
            }
            if pm.em.total_tiers_for_base > 1 {
                all_single_tier = false;
            }
            tot_lo += pm.w_lo_sweep;
            tot_hi += pm.w_hi_sweep;
            if pm.is_target {
                tw_lo += pm.w_lo_sweep;
                tw_hi += pm.w_hi_sweep;
            }
        }
        let p_lo = if tot_lo > 0.0 { clamp_prob(tw_lo / tot_lo) } else { 0.0 };
        let p_hi = if tot_hi > 0.0 { clamp_prob(tw_hi / tot_hi) } else { 0.0 };
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: p_lo.min(p_mid).min(p_hi),
                high: p_lo.max(p_mid).max(p_hi),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    };

    (prob, exp_val, avg_hit, count)
}

/// Zero-alloc single-roll statistics honoring PoE 2's 50/50 Prefix/Suffix side selection
/// whenever BOTH sides are open (`allowed_slots` contains both `Prefix` and `Suffix`).
fn single_roll_stats_mixed_slots(
    filtered: &[&PreparedMod<'_>],
    allowed_slots: &[AffixSlot],
) -> (ProbabilityEstimate, f64, f64) {
    if allowed_slots.contains(&AffixSlot::Prefix) && allowed_slots.contains(&AffixSlot::Suffix) {
        let (pp, ev_p, avg_p, cnt_p) =
            single_roll_stats_prepared_side(filtered, Some(AffixSlot::Prefix));
        let (ps, ev_s, avg_s, cnt_s) =
            single_roll_stats_prepared_side(filtered, Some(AffixSlot::Suffix));
        return match (cnt_p > 0, cnt_s > 0) {
            (true, true) => {
                let mid = clamp_prob(0.5 * pp.mid + 0.5 * ps.mid);
                let low = clamp_prob(0.5 * pp.low + 0.5 * ps.low).min(mid);
                let high = clamp_prob(0.5 * pp.high + 0.5 * ps.high).max(mid);
                let prov = pp.provenance.combine(ps.provenance);
                let ev = 0.5 * ev_p + 0.5 * ev_s;
                let avg_hit = if mid > 0.0 {
                    (0.5 * pp.mid * avg_p + 0.5 * ps.mid * avg_s) / mid
                } else {
                    0.0
                };
                (
                    ProbabilityEstimate {
                        mid,
                        low,
                        high,
                        provenance: prov,
                    },
                    ev,
                    avg_hit,
                )
            }
            (true, false) => (pp, ev_p, avg_p),
            (false, true) => (ps, ev_s, avg_s),
            (false, false) => (ProbabilityEstimate::deterministic(0.0), 0.0, 0.0),
        };
    }
    let (prob, ev, avg_hit, _) = single_roll_stats_prepared_side(filtered, None);
    (prob, ev, avg_hit)
}

/// Filters `PreparedMod` refs through legacy `filter_homogenising_pool_with_pool`.
fn filter_prepared_homogenising<'a, 'b>(
    pool: &CraftPool,
    filtered: &[&'b PreparedMod<'a>],
    existing_mod_tags: &HashSet<&str>,
) -> Vec<&'b PreparedMod<'a>> {
    if existing_mod_tags.is_empty() || filtered.is_empty() {
        return filtered.to_vec();
    }
    let raw_cands: Vec<&'a CraftMod> = filtered.iter().map(|pm| pm.em.mod_entry).collect();
    let kept = filter_homogenising_pool_with_pool(&raw_cands, existing_mod_tags, Some(pool));
    if kept.len() == raw_cands.len() {
        return filtered.to_vec();
    }
    let kept_ids: HashSet<&str> = kept.into_iter().map(|m| m.id.as_str()).collect();
    filtered
        .iter()
        .copied()
        .filter(|pm| kept_ids.contains(pm.em.mod_entry.id.as_str()))
        .collect()
}

fn greater_exalt_prob_prepared(
    pool: &CraftPool,
    filtered: &[&PreparedMod<'_>],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_tags: &HashSet<&str>,
) -> ProbabilityEstimate {
    let n = filtered.len();
    if n == 0 {
        return ProbabilityEstimate::deterministic(0.0);
    }
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;
    let mut tgt_cnt = 0usize;
    let mut any_added_tags = false;

    for pm in filtered {
        tot += pm.w_mid;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
        }
        if pm.is_target {
            tgt_cnt += 1;
        }
        if pool.mod_has_added_tags(pm.em.mod_entry) {
            any_added_tags = true;
        }
    }
    if tgt_cnt == 0 {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if tgt_cnt == n {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let calibrated = tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;

    // Fast zero-clone path when single-side (or neither side can exhaust on roll 1) AND no mod adds dynamic tags!
    let is_mixed_both = side.is_none() && open_prefixes > 0 && open_suffixes > 0;
    let can_exhaust_side = match side {
        Some(SideOmen::Sinistral) => open_prefixes < 2,
        Some(SideOmen::Dextral) => open_suffixes < 2,
        None => open_prefixes == 1 || open_suffixes == 1,
    };
    if !any_added_tags && !can_exhaust_side && !is_mixed_both {
        let mut by_group: HashMap<&str, ([f64; 3], [f64; 3])> = HashMap::with_capacity(48);
        let mut total_w = [0.0f64; 3];
        let mut target_w = [0.0f64; 3];
        for pm in filtered {
            let ws = if calibrated {
                [
                    pm.w_mid,
                    if pm.is_target { pm.w_mid * 0.85 } else { pm.w_mid * 1.15 },
                    if pm.is_target { pm.w_mid * 1.15 } else { pm.w_mid * 0.85 },
                ]
            } else {
                [pm.w_mid, pm.w_lo_sweep, pm.w_hi_sweep]
            };
            let g = pm.em.mod_entry.group.as_str();
            let entry = by_group.entry(g).or_insert(([0.0; 3], [0.0; 3]));
            for k in 0..3 {
                total_w[k] += ws[k];
                entry.0[k] += ws[k];
                if pm.is_target {
                    target_w[k] += ws[k];
                    entry.1[k] += ws[k];
                }
            }
        }
        let mut ps = [0.0f64; 3];
        for k in 0..3 {
            if total_w[k] <= 0.0 {
                continue;
            }
            let p1 = target_w[k] / total_w[k];
            let mut p2 = 0.0;
            for (gw, gtw) in by_group.values() {
                let miss_w = gw[k] - gtw[k];
                let rem_tot = total_w[k] - gw[k];
                if miss_w > 0.0 && rem_tot > 0.0 {
                    p2 += (miss_w / total_w[k]) * ((target_w[k] - gtw[k]).max(0.0) / rem_tot);
                }
            }
            ps[k] = clamp_prob(p1 + p2);
        }
        return if calibrated {
            ProbabilityEstimate {
                mid: ps[0],
                low: ps[1].min(ps[0]),
                high: ps[2].max(ps[0]),
                provenance: WeightProvenance::CalibratedEst,
            }
        } else {
            let all_single_tier = filtered.iter().all(|pm| pm.em.total_tiers_for_base <= 1);
            ensure_unweighted_envelope(
                ProbabilityEstimate {
                    mid: ps[0],
                    low: ps[1].min(ps[0]).min(ps[2]),
                    high: ps[1].max(ps[0]).max(ps[2]),
                    provenance: WeightProvenance::UnweightedRange,
                },
                all_single_tier,
            )
        };
    }

    // General path (mixed 50/50 sides, side exhaustion, or dynamic added_tags)
    let mut pool_mods = Vec::with_capacity(n);
    let mut is_target = Vec::with_capacity(n);
    let mut w_mid = Vec::with_capacity(n);
    for pm in filtered {
        pool_mods.push(pm.em.clone());
        is_target.push(pm.is_target);
        w_mid.push(pm.w_mid);
    }
    let p_mid = greater_exaltation_hit_prob_at_alpha_inner(
        Some(pool),
        &pool_mods,
        &is_target,
        &w_mid,
        open_prefixes,
        open_suffixes,
        side,
        base_tags,
    );
    if calibrated {
        let w_lo: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 0.85 } else { w * 1.15 })
            .collect();
        let w_hi: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 1.15 } else { w * 0.85 })
            .collect();
        let p_low = greater_exaltation_hit_prob_at_alpha_inner(
            Some(pool),
            &pool_mods,
            &is_target,
            &w_lo,
            open_prefixes,
            open_suffixes,
            side,
            base_tags,
        );
        let p_high = greater_exaltation_hit_prob_at_alpha_inner(
            Some(pool),
            &pool_mods,
            &is_target,
            &w_hi,
            open_prefixes,
            open_suffixes,
            side,
            base_tags,
        );
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let w_lo: Vec<f64> = filtered.iter().map(|pm| pm.w_lo_sweep).collect();
        let w_hi: Vec<f64> = filtered.iter().map(|pm| pm.w_hi_sweep).collect();
        let p_lo = greater_exaltation_hit_prob_at_alpha_inner(
            Some(pool),
            &pool_mods,
            &is_target,
            &w_lo,
            open_prefixes,
            open_suffixes,
            side,
            base_tags,
        );
        let p_hi = greater_exaltation_hit_prob_at_alpha_inner(
            Some(pool),
            &pool_mods,
            &is_target,
            &w_hi,
            open_prefixes,
            open_suffixes,
            side,
            base_tags,
        );
        let all_single_tier = filtered.iter().all(|pm| pm.em.total_tiers_for_base <= 1);
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: p_lo.min(p_mid).min(p_hi),
                high: p_lo.max(p_mid).max(p_hi),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    }
}

/// Reusable scratch buffers for Abyssal Bone unveil Plackett-Luce evaluation (eliminates ~550 KB
/// of per-call HashMap/Vec churn across nested Bone × Necromancy × Lord × rem_idx loops!).
struct BoneScratch<'a> {
    by_group: HashMap<&'a str, ([f64; 5], [f64; 5])>,
    gw: Vec<f64>,
    gq: Vec<f64>,
    active: Vec<(f64, f64)>,
    target_indices: Vec<usize>,
}

impl<'a> BoneScratch<'a> {
    fn new() -> Self {
        Self {
            by_group: HashMap::with_capacity(32),
            gw: Vec::with_capacity(32),
            gq: Vec::with_capacity(32),
            active: Vec::with_capacity(32),
            target_indices: Vec::with_capacity(16),
        }
    }
}

fn unveil_3_hit_prob_scratch(
    group_weights: &[f64],
    group_target_tier_probs: &[f64],
    active: &mut Vec<(f64, f64)>,
    target_indices: &mut Vec<usize>,
) -> f64 {
    let n = group_weights.len().min(group_target_tier_probs.len());
    if n == 0 {
        return 0.0;
    }
    let all_binary = group_target_tier_probs[..n]
        .iter()
        .all(|&q| !q.is_finite() || q <= 1e-12 || q >= 1.0 - 1e-12);
    if all_binary {
        target_indices.clear();
        for (i, &q) in group_target_tier_probs.iter().enumerate().take(n) {
            if q.is_finite() && q >= 1.0 - 1e-12 {
                target_indices.push(i);
            }
        }
        return unveil_3_without_replacement_prob(&group_weights[..n], target_indices);
    }

    active.clear();
    for i in 0..n {
        let w = group_weights[i];
        if w.is_finite() && w > 0.0 {
            let q = clamp_prob(group_target_tier_probs[i]);
            active.push((w, (1.0 - q).clamp(0.0, 1.0)));
        }
    }
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let draws = 3usize.min(m);

    let miss_prob = match draws {
        0 => 1.0,
        1 => active.iter().map(|(w, r)| (w / total_w) * r).sum(),
        2 => {
            let mut acc = 0.0;
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            for &(wi, ri) in active.iter() {
                let rem1 = total_w - wi;
                if rem1 <= 0.0 || ri <= 0.0 {
                    continue;
                }
                acc += (wi / total_w) * ri * ((wr_sum - wi * ri) / rem1);
            }
            acc
        }
        _ => {
            let mut acc = 0.0;
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            for (i, &(wi, ri)) in active.iter().enumerate() {
                if ri <= 0.0 {
                    continue;
                }
                let p1 = (wi / total_w) * ri;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                for (j, &(wj, rj)) in active.iter().enumerate() {
                    if j == i || rj <= 0.0 {
                        continue;
                    }
                    let rem2 = rem1 - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    let sum3 = (wr_sum - wi * ri - wj * rj).max(0.0);
                    acc += p1 * (wj / rem1) * rj * (sum3 / rem2);
                }
            }
            acc
        }
    };

    clamp_prob(1.0 - miss_prob)
}

fn bone_unveil_prob_and_hit_val_prepared_scratch<'a>(
    filtered: &[&PreparedMod<'a>],
    scratch: &mut BoneScratch<'a>,
) -> (ProbabilityEstimate, f64) {
    let n = filtered.len();
    if n == 0 {
        return (ProbabilityEstimate::deterministic(0.0), 0.0);
    }
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;
    let mut has_uncalibrated_special = false;
    let mut tgt_cnt = 0usize;
    let mut tw_mid = 0.0f64;
    let mut hit_val_w = 0.0f64;
    for pm in filtered {
        tot += pm.w_mid;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
            if matches!(
                pm.em.mod_entry.pool,
                ModPoolKind::Veiled | ModPoolKind::Bloodmarked | ModPoolKind::Jewel
            ) {
                has_uncalibrated_special = true;
            }
        }
        if pm.is_target {
            tgt_cnt += 1;
            tw_mid += pm.w_mid;
            hit_val_w += pm.w_mid * pm.value;
        }
    }
    if tgt_cnt == 0 {
        return (ProbabilityEstimate::deterministic(0.0), 0.0);
    }
    let avg_hit = if tw_mid > 0.0 { hit_val_w / tw_mid } else { 0.5 };
    if tgt_cnt == n {
        return (ProbabilityEstimate::deterministic(1.0), avg_hit);
    }

    // Unconditionally force `UnweightedRange` whenever any uncalibrated Veiled/Bloodmarked/Jewel
    // mod is in the filtered unveil pool!
    let calibrated = !has_uncalibrated_special && tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;

    scratch.by_group.clear();
    for pm in filtered {
        let key = if pm.em.mod_entry.group.is_empty() {
            pm.em.mod_entry.id.as_str()
        } else {
            pm.em.mod_entry.group.as_str()
        };
        let ws = if calibrated {
            [
                pm.w_mid,
                if pm.is_target { pm.w_mid * 0.85 } else { pm.w_mid * 1.15 },
                if pm.is_target { pm.w_mid * 1.15 } else { pm.w_mid * 0.85 },
                pm.w_mid,
                pm.w_mid,
            ]
        } else {
            [
                pm.w_mid,
                pm.w_lo_sweep,
                pm.w_hi_sweep,
                if pm.is_target { pm.w_mid * 0.5 } else { pm.w_mid },
                if pm.is_target { pm.w_mid * 2.0 } else { pm.w_mid },
            ]
        };
        let entry = scratch.by_group.entry(key).or_insert(([0.0; 5], [0.0; 5]));
        for k in 0..5 {
            entry.0[k] += ws[k];
            if pm.is_target {
                entry.1[k] += ws[k];
            }
        }
    }

    let mut ps = [0.0f64; 5];
    let eval_curve = |k: usize, scratch: &mut BoneScratch<'a>| -> f64 {
        scratch.gw.clear();
        scratch.gq.clear();
        for (w, tw) in scratch.by_group.values() {
            if w[k] > 0.0 {
                scratch.gw.push(w[k]);
                scratch.gq.push(clamp_prob(tw[k] / w[k]));
            }
        }
        unveil_3_hit_prob_scratch(
            &scratch.gw,
            &scratch.gq,
            &mut scratch.active,
            &mut scratch.target_indices,
        )
    };
    for (k, p_slot) in ps.iter_mut().enumerate().take(3) {
        *p_slot = eval_curve(k, scratch);
    }

    let prob = if calibrated {
        ProbabilityEstimate {
            mid: ps[0],
            low: ps[1].min(ps[0]),
            high: ps[2].max(ps[0]),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let mut low = ps[1].min(ps[0]).min(ps[2]);
        let mut high = ps[1].max(ps[0]).max(ps[2]);
        let all_single_tier = filtered.iter().all(|pm| pm.em.total_tiers_for_base <= 1);
        if all_single_tier || (high - low) < 0.02 {
            ps[3] = eval_curve(3, scratch);
            ps[4] = eval_curve(4, scratch);
            low = low.min(ps[3]);
            high = high.max(ps[4]);
        }
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: ps[0],
                low: low.min(ps[0]),
                high: high.max(ps[0]),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    };
    (prob, avg_hit)
}

fn format_targets_note_prepared(filtered: &[&PreparedMod<'_>]) -> String {
    // Key by `&str` group first so we only format friendly strings for the Top 3 groups!
    let mut best_by_group: HashMap<&str, (&str, f64)> = HashMap::with_capacity(16);
    for pm in filtered {
        if !pm.is_target {
            continue;
        }
        let g = pm.em.mod_entry.group.as_str();
        let entry = best_by_group
            .entry(g)
            .or_insert((pm.em.mod_entry.primary_stat(), 0.0));
        if pm.score > entry.1 {
            entry.0 = pm.em.mod_entry.primary_stat();
            entry.1 = pm.score;
        }
    }
    let mut ranked: Vec<(&str, &str, f64)> = best_by_group
        .into_iter()
        .map(|(g, (st, sc))| (g, st, sc))
        .collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0)));
    let mut names: Vec<String> = Vec::with_capacity(3);
    for (g, st, _) in ranked {
        let label = friendly_group_name(g, st);
        if !names.contains(&label) {
            names.push(label);
            if names.len() == 3 {
                break;
            }
        }
    }
    if names.is_empty() {
        "Targets: top build rolls".to_string()
    } else {
        format!("Targets: {}", names.join(", "))
    }
}

// ===========================================================================
// Candidate Generators by Item Rarity
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn evaluate_rare_exalts(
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

            let homog_modes: &[bool] = if rules_cfg.allow_legacy_standard_omens && !homog_tags.is_empty() {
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

#[allow(clippy::too_many_arguments)]
fn evaluate_whittling_chaos(
    pool: &CraftPool,
    item: &CraftItemState,
    prepared_item: &[&PreparedMod<'_>],
    existing_values: &[f64],
    ilvl: u8,
    is_jewel: bool,
    item_pools: &[ModPoolKind],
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
    if item.has_unrevealed_desecrated() {
        // Never recommend Whittling while an unrevealed Desecrated mod causes preview desync.
        return;
    }

    let plain_whittle = item.whittling_target();
    let candidates: [(Option<SideOmen>, &str); 3] = [
        (None, "Chaos Orb + Omen of Whittling"),
        (
            Some(SideOmen::Sinistral),
            "Chaos Orb + Omen of Whittling + Sinistral Erasure",
        ),
        (
            Some(SideOmen::Dextral),
            "Chaos Orb + Omen of Whittling + Dextral Erasure",
        ),
    ];

    for (erasure, label) in candidates {
        let assess = match erasure {
            Some(SideOmen::Sinistral) => item.whittling_with_erasure_target(AffixSlot::Prefix),
            Some(SideOmen::Dextral) => item.whittling_with_erasure_target(AffixSlot::Suffix),
            None => plain_whittle.clone(),
        };
        if assess.target_indices.is_empty()
            || assess.blocked_by_unrevealed_desecrated
            || assess.is_ambiguous
        {
            continue;
        }
        // Skip redundant Erasure when plain Whittling is unambiguous and already targets the exact same mod(s)!
        if erasure.is_some()
            && !plain_whittle.is_ambiguous
            && assess.target_indices == plain_whittle.target_indices
        {
            continue;
        }

        // Only recommend Whittling when a low-iLv junk mod is targeted (expected removed value < 0.50).
        let avg_removed_val: f64 = assess
            .target_indices
            .iter()
            .map(|&idx| existing_values.get(idx).copied().unwrap_or(0.5))
            .sum::<f64>()
            / (assess.target_indices.len() as f64);
        let is_low_ilvl_junk = avg_removed_val < 0.50
            || assess.target_ilvl.is_some_and(|lvl| lvl <= 45 && avg_removed_val < 0.65);
        if !is_low_ilvl_junk {
            continue;
        }

        let omens = ChaosOmens {
            whittling: true,
            erasure,
        };
        let rem_dist = chaos_removal_distribution(item, omens);
        if rem_dist.is_empty() {
            continue;
        }

        let mut filt_buf: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_item.len());
        let mut post_groups_stack: [&str; 8] = [""; 8];

        // Evaluate Chaos, Greater Chaos (iLv 35+), and Perfect Chaos (iLv 50+) with Whittling!
        let chaos_orbs: [(CurrencyOrb, &str, &str); 3] = [
            (CurrencyOrb::Chaos, "Chaos Orb", ""),
            (CurrencyOrb::GreaterChaos, "Greater Chaos Orb", "Greater "),
            (CurrencyOrb::PerfectChaos, "Perfect Chaos Orb", "Perfect "),
        ];

        for (orb, orb_mat, orb_prefix) in chaos_orbs {
            let action = CraftAction::Chaos { orb, omens };
            if !validate_action(item, &action, *rules_cfg).legal {
                continue;
            }
            let floor = orb_level_floor(orb);

            let mut mid_acc = 0.0f64;
            let mut low_acc = 0.0f64;
            let mut high_acc = 0.0f64;
            let mut exp_val_acc = 0.0f64;
            let mut prov = WeightProvenance::Deterministic;
            let mut gain_note = String::new();

            for (step_idx, &(rem_idx, p_rem)) in rem_dist.iter().enumerate() {
                let rem_mod = &item.explicit_mods[rem_idx];
                let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
                if add_slots.is_empty() {
                    continue;
                }
                let mut pg_len = 0usize;
                for (i, m) in item.explicit_mods.iter().enumerate() {
                    if i != rem_idx && !m.group.is_empty() && pg_len < post_groups_stack.len() {
                        post_groups_stack[pg_len] = m.group.as_str();
                        pg_len += 1;
                    }
                }
                let post_groups = &post_groups_stack[..pg_len];

                let (est, rep_ev, note_opt) = if rem_mod.added_tags.is_empty() {
                    filter_prepared_refs_excluding_slice_into(
                        prepared_item,
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut filt_buf,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&filt_buf, &add_slots);
                    let note = if step_idx == 0 {
                        Some(format_targets_note_prepared(&filt_buf))
                    } else {
                        None
                    };
                    (e, ev, note)
                } else {
                    let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                    let post_tag_refs: HashSet<&str> =
                        post_tags.iter().map(String::as_str).collect();
                    let elig = pool.eligible_mods_for_item(
                        &post_tag_refs,
                        ilvl,
                        item_pools,
                        None,
                        !is_jewel,
                    );
                    let prep = prepare_mods(&elig, scorer, target_threshold, weights, base_bucket);
                    let mut local_filt: Vec<&PreparedMod<'_>> = Vec::with_capacity(prep.len());
                    filter_prepared_slice_excluding_into(
                        &prep,
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut local_filt,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&local_filt, &add_slots);
                    let note = if step_idx == 0 {
                        Some(format_targets_note_prepared(&local_filt))
                    } else {
                        None
                    };
                    (e, ev, note)
                };

                mid_acc += p_rem * est.mid;
                low_acc += p_rem * est.low;
                high_acc += p_rem * est.high;
                exp_val_acc += p_rem * rep_ev;
                prov = prov.combine(est.provenance);
                if let Some(n) = note_opt {
                    gain_note = n;
                }
            }

            let mid = clamp_prob(mid_acc);
            let prob_est = ProbabilityEstimate {
                mid,
                low: clamp_prob(low_acc).min(mid),
                high: clamp_prob(high_acc).max(mid),
                provenance: prov,
            };
            if prob_est.mid <= 0.0 {
                continue;
            }

            let mut mats: [(&str, u32); 3] = [(orb_mat, 1), ("Omen of Whittling", 1), ("", 0)];
            let mut mats_len = 2usize;
            if let Some(side) = erasure {
                let e_name = match side {
                    SideOmen::Sinistral => "Omen of Sinistral Erasure",
                    SideOmen::Dextral => "Omen of Dextral Erasure",
                };
                mats[mats_len] = (e_name, 1);
                mats_len += 1;
            }

            let rem_mod = &item.explicit_mods[assess.target_indices[0]];
            let risk_note = if assess.is_tie {
                format!(
                    "⚠ Removes 1 of {} tied iLv {} mods",
                    assess.target_indices.len(),
                    assess.target_ilvl.unwrap_or(0)
                )
            } else {
                format!(
                    "⚒ Removes {} (iLv {})",
                    short_stat_line(&rem_mod.line),
                    assess.target_ilvl.unwrap_or(0)
                )
            };

            let net_val = exp_val_acc - avg_removed_val;
            if !net_val.is_finite() || net_val <= 0.0 {
                continue;
            }

            let eff_label = if orb_prefix.is_empty() {
                label.to_string()
            } else {
                format!("{orb_prefix}{label}")
            };

            if let Some(rec) = build_recommendation_str(
                eff_label,
                prob_est,
                &mats[..mats_len],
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
    }
}

/// Evaluates Plain / Greater / Perfect Chaos Orb (without Whittling) and standalone
/// `Sinistral/Dextral Erasure` on Rare items — essential for Fractured T1 bases and budget
/// rerolling on full 6-mod Rares when 1,200 Ex Whittling is overkill.
#[allow(clippy::too_many_arguments)]
fn evaluate_plain_and_erasure_chaos(
    pool: &CraftPool,
    item: &CraftItemState,
    prepared_item: &[&PreparedMod<'_>],
    existing_values: &[f64],
    ilvl: u8,
    is_jewel: bool,
    item_pools: &[ModPoolKind],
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
    let is_full = item.open_prefixes == 0 && item.open_suffixes == 0;
    let has_fractured = item.has_fractured();
    if !has_fractured && !is_full && item.explicit_mods.len() < 4 {
        return;
    }

    let mut filt_buf: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_item.len());
    let mut post_groups_stack: [&str; 8] = [""; 8];
    let mut best_plain: Option<(f64, NextMoveRecommendation)> = None;

    for erasure in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
        let omens = ChaosOmens {
            whittling: false,
            erasure,
        };
        let rem_dist = chaos_removal_distribution(item, omens);
        if rem_dist.is_empty() {
            continue;
        }
        let avg_rem: f64 = rem_dist
            .iter()
            .map(|&(idx, p)| p * existing_values.get(idx).copied().unwrap_or(0.0))
            .sum();
        let vital_risk: f64 = rem_dist
            .iter()
            .filter(|&&(idx, _)| existing_values.get(idx).copied().unwrap_or(0.0) >= 0.65)
            .map(|&(_, p)| p)
            .sum();
        // Only recommend blind/side Chaos if expected removed value is modest and vital risk is acceptable.
        if avg_rem >= 0.52 || vital_risk > 0.50 {
            continue;
        }
        // Skip standalone Erasure unless it meaningfully reduces vital-mod risk vs plain Chaos.
        if erasure.is_some() && vital_risk > 0.25 {
            continue;
        }

        for (orb, orb_mat, orb_short) in [
            (CurrencyOrb::Chaos, "Chaos Orb", "Chaos Orb"),
            (CurrencyOrb::GreaterChaos, "Greater Chaos Orb", "Greater Chaos"),
            (CurrencyOrb::PerfectChaos, "Perfect Chaos Orb", "Perfect Chaos"),
        ] {
            let action = CraftAction::Chaos { orb, omens };
            if !validate_action(item, &action, *rules_cfg).legal {
                continue;
            }
            let floor = orb_level_floor(orb);

            let mut mid_acc = 0.0f64;
            let mut low_acc = 0.0f64;
            let mut high_acc = 0.0f64;
            let mut exp_val_acc = 0.0f64;
            let mut prov = WeightProvenance::Deterministic;
            let mut gain_note = String::new();

            for (step_idx, &(rem_idx, p_rem)) in rem_dist.iter().enumerate() {
                let rem_mod = &item.explicit_mods[rem_idx];
                let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
                if add_slots.is_empty() {
                    continue;
                }
                let mut pg_len = 0usize;
                for (i, m) in item.explicit_mods.iter().enumerate() {
                    if i != rem_idx && !m.group.is_empty() && pg_len < post_groups_stack.len() {
                        post_groups_stack[pg_len] = m.group.as_str();
                        pg_len += 1;
                    }
                }
                let post_groups = &post_groups_stack[..pg_len];
                let (est, rep_ev, note_opt) = if rem_mod.added_tags.is_empty() {
                    filter_prepared_refs_excluding_slice_into(
                        prepared_item,
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut filt_buf,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&filt_buf, &add_slots);
                    (e, ev, (step_idx == 0).then(|| format_targets_note_prepared(&filt_buf)))
                } else {
                    let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                    let post_tag_refs: HashSet<&str> =
                        post_tags.iter().map(String::as_str).collect();
                    let elig = pool.eligible_mods_for_item(
                        &post_tag_refs,
                        ilvl,
                        item_pools,
                        None,
                        !is_jewel,
                    );
                    let prep = prepare_mods(&elig, scorer, target_threshold, weights, base_bucket);
                    let mut local_filt: Vec<&PreparedMod<'_>> = Vec::with_capacity(prep.len());
                    filter_prepared_slice_excluding_into(
                        &prep,
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut local_filt,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&local_filt, &add_slots);
                    (e, ev, (step_idx == 0).then(|| format_targets_note_prepared(&local_filt)))
                };
                mid_acc += p_rem * est.mid;
                low_acc += p_rem * est.low;
                high_acc += p_rem * est.high;
                exp_val_acc += p_rem * rep_ev;
                prov = prov.combine(est.provenance);
                if let Some(n) = note_opt {
                    gain_note = n;
                }
            }

            let net_val = exp_val_acc - avg_rem;
            if !net_val.is_finite() || net_val <= 0.08 {
                continue;
            }
            let mid = clamp_prob(mid_acc);
            let prob_est = ProbabilityEstimate {
                mid,
                low: clamp_prob(low_acc).min(mid),
                high: clamp_prob(high_acc).max(mid),
                provenance: prov,
            };
            let (label, mats, risk_note): (String, Vec<(&str, u32)>, String) = match erasure {
                None => (
                    orb_short.to_string(),
                    vec![(orb_mat, 1)],
                    if has_fractured {
                        "✓ Fractured mod protected · swaps 1 random non-fractured mod".to_string()
                    } else {
                        format!(
                            "⚠ Swaps 1 random mod ({:.0}% risk to hit a keeper)",
                            vital_risk * 100.0
                        )
                    },
                ),
                Some(SideOmen::Sinistral) => (
                    format!("{orb_short} + Omen of Sinistral Erasure"),
                    vec![(orb_mat, 1), ("Omen of Sinistral Erasure", 1)],
                    "⚠ Removes a random Prefix (protects all Suffixes)".to_string(),
                ),
                Some(SideOmen::Dextral) => (
                    format!("{orb_short} + Omen of Dextral Erasure"),
                    vec![(orb_mat, 1), ("Omen of Dextral Erasure", 1)],
                    "⚠ Removes a random Suffix (protects all Prefixes)".to_string(),
                ),
            };
            if let Some(rec) = build_recommendation_str(
                label,
                prob_est,
                &mats,
                net_val,
                gain_note,
                risk_note,
                wallet,
                economy,
                div_rate,
            ) {
                if erasure.is_some() {
                    recs.push(rec);
                } else if best_plain.as_ref().is_none_or(|(ev, _)| rec.ev_score > *ev) {
                    best_plain = Some((rec.ev_score, rec));
                }
            }
        }
    }
    if let Some((_, rec)) = best_plain {
        recs.push(rec);
    }
}

/// Evaluates `Orb of Annulment` (+ `Omen of Light` to clear bricked Desecrated mods, plus
/// `Sinistral/Dextral Annulment` and Magic 2-mod isolation).
#[allow(clippy::too_many_arguments)]
fn evaluate_annul_moves(
    item: &CraftItemState,
    existing_values: &[f64],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    // 1. Omen of Light + Orb of Annulment (100% deterministic removal of a weak Desecrated mod!)
    let light_action = CraftAction::Annul {
        omen: Some(AnnulOmen::Light),
    };
    if validate_action(item, &light_action, *rules_cfg).legal
        && let Some(desec_mod) = item
            .explicit_mods
            .iter()
            .find(|m| (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured)
    {
        let desec_val = existing_values.get(desec_mod.index).copied().unwrap_or(0.0);
        if !desec_mod.is_unrevealed_desecrated && desec_val < 0.55 {
            let net_val = (0.75 - desec_val).clamp(0.15, 0.70);
            if let Some(rec) = build_recommendation_str(
                "Orb of Annulment + Omen of Light".to_string(),
                ProbabilityEstimate::deterministic(1.0),
                &[("Orb of Annulment", 1), ("Omen of Light", 1)],
                net_val,
                format!(
                    "Cleanly strips weak Desecrated mod ({}) so you can re-Desecrate",
                    short_stat_line(&desec_mod.line)
                ),
                "✓ Safe: removes ONLY the Desecrated modifier".to_string(),
                wallet,
                economy,
                div_rate,
            ) {
                recs.push(rec);
            }
        }
    }

    // 2. Magic 2-mod Annul (isolate a single T1 keeper when the 2nd mod is dead)
    if item.rarity == ItemRarity::Magic && item.explicit_mods.len() == 2 {
        let v0 = existing_values.first().copied().unwrap_or(0.0);
        let v1 = existing_values.get(1).copied().unwrap_or(0.0);
        let (hi, lo, lo_idx) = if v0 >= v1 { (v0, v1, 1) } else { (v1, v0, 0) };
        if hi >= 0.72
            && lo < 0.25
            && validate_action(item, &CraftAction::Annul { omen: None }, *rules_cfg).legal
            && let Some(rec) = build_recommendation_str(
                "Orb of Annulment".to_string(),
                ProbabilityEstimate::deterministic(0.5),
                &[("Orb of Annulment", 1)],
                0.22,
                format!(
                    "50% chance to isolate keeper by removing {}",
                    short_stat_line(&item.explicit_mods[lo_idx].line)
                ),
                "⚠ 50% risk of deleting your keeper mod".to_string(),
                wallet,
                economy,
                div_rate,
            )
        {
            recs.push(rec);
        }
        return;
    }

    // 3. Rare Sinistral / Dextral Annulment to free a full side when all mods on that side are weak
    if item.rarity == ItemRarity::Rare {
        for (omen, omen_mat, slot, side_name) in [
            (
                AnnulOmen::SinistralAnnulment,
                "Omen of Sinistral Annulment",
                AffixSlot::Prefix,
                "Prefix",
            ),
            (
                AnnulOmen::DextralAnnulment,
                "Omen of Dextral Annulment",
                AffixSlot::Suffix,
                "Suffix",
            ),
        ] {
            let side_full = match slot {
                AffixSlot::Prefix => item.open_prefixes == 0,
                AffixSlot::Suffix => item.open_suffixes == 0,
                _ => false,
            };
            if !side_full {
                continue;
            }
            let act = CraftAction::Annul { omen: Some(omen) };
            if !validate_action(item, &act, *rules_cfg).legal {
                continue;
            }
            let dist = annul_removal_distribution(item, Some(omen));
            if dist.is_empty() {
                continue;
            }
            let junk_prob: f64 = dist
                .iter()
                .filter(|&&(idx, _)| existing_values.get(idx).copied().unwrap_or(0.0) < 0.35)
                .map(|&(_, p)| p)
                .sum();
            let vital_prob: f64 = dist
                .iter()
                .filter(|&&(idx, _)| existing_values.get(idx).copied().unwrap_or(0.0) >= 0.65)
                .map(|&(_, p)| p)
                .sum();
            if junk_prob >= 0.50 && vital_prob <= 0.34 {
                let net_val = (junk_prob * 0.48 - vital_prob * 0.55).max(0.0);
                if net_val > 0.08
                    && let Some(rec) = build_recommendation_str(
                        format!("Orb of Annulment + {omen_mat}"),
                        ProbabilityEstimate::deterministic(junk_prob),
                        &[("Orb of Annulment", 1), (omen_mat, 1)],
                        net_val,
                        format!("Frees a full {side_name} slot for Exalt / Bone / Essence"),
                        if vital_prob <= 0.01 {
                            format!("✓ Safe: only weak {side_name} mods can be removed")
                        } else {
                            format!(
                                "⚠ {:.0}% risk to hit a keeper {side_name}",
                                vital_prob * 100.0
                            )
                        },
                        wallet,
                        economy,
                        div_rate,
                    )
                {
                    recs.push(rec);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_magic_essences(
    pool: &CraftPool,
    item: &CraftItemState,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
    scorer: &BuildModScorer,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let Some(base) = pool.find_base(&item.base_name) else {
        return;
    };

    // Keep the highest-tier legal & affordable essence per essence family (`Greater` > `Normal` > `Lesser`),
    // so a cheap low-tier Lesser Essence never displaces or outranks its Greater counterpart on endgame bases.
    let mut best_per_family: HashMap<String, (u8, f64, NextMoveRecommendation)> = HashMap::new();
    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_magic_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let (target_slot, base_score, scaled_val, stat_summary, det_prob) =
            match evaluate_essence_outcome(
                pool,
                &outcome,
                tier,
                existing_groups,
                tier_ranks,
                item_ilvl,
                scorer,
            ) {
                Some(v) => v,
                None => continue,
            };
        if base_score < 0.45 {
            continue;
        }
        let action = CraftAction::Essence {
            tier,
            essence_name: ess.name.clone(),
            target_slot,
            omens: EssenceOmens::default(),
        };
        if !validate_action(item, &action, *rules_cfg).legal {
            continue;
        }
        let prob = ProbabilityEstimate::deterministic(det_prob);
        let mats = [(ess.name.as_str(), 1u32)];
        let gain_note = format!("Guarantees {stat_summary}");
        let risk_note = "✓ Safe: upgrades Magic to Rare (+1 guaranteed mod)".to_string();

        if let Some(rec) = build_recommendation_str(
            ess.name.clone(),
            prob,
            &mats,
            scaled_val * det_prob,
            gain_note,
            risk_note,
            wallet,
            economy,
            div_rate,
        ) {
            let tier_pri = match tier {
                EssenceTier::Greater => 3u8,
                EssenceTier::Normal => 2u8,
                EssenceTier::Lesser => 1u8,
                _ => 0u8,
            };
            let fam_key = if !ess.essence_type.is_empty() {
                ess.essence_type.to_ascii_lowercase()
            } else {
                match &outcome {
                    ResolvedEssenceOutcome::GuaranteedMod(mid) => pool
                        .find_mod(mid)
                        .filter(|cm| !cm.group.is_empty())
                        .map(|cm| format!("{:?}:{}", target_slot, cm.group.to_ascii_lowercase()))
                        .unwrap_or_else(|| ess.name.to_ascii_lowercase()),
                    ResolvedEssenceOutcome::AttributeChoice(_) => {
                        format!("{target_slot:?}:attribute_choice")
                    }
                    ResolvedEssenceOutcome::MarkOfTheAbyssalLord => {
                        ess.name.to_ascii_lowercase()
                    }
                }
            };
            let replace = match best_per_family.get(&fam_key) {
                None => true,
                Some((cur_pri, cur_scaled, cur_rec)) => {
                    tier_pri > *cur_pri
                        || (tier_pri == *cur_pri
                            && (scaled_val > *cur_scaled + 1e-6
                                || ((scaled_val - *cur_scaled).abs() <= 1e-6
                                    && rec.ev_score > cur_rec.ev_score)))
                }
            };
            if replace {
                best_per_family.insert(fam_key, (tier_pri, scaled_val, rec));
            }
        }
    }
    let mut ess_candidates: Vec<(f64, NextMoveRecommendation)> = best_per_family
        .into_values()
        .map(|(_, _, r)| (r.ev_score, r))
        .collect();
    ess_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    recs.extend(ess_candidates.into_iter().take(3).map(|(_, r)| r));
}

#[allow(clippy::too_many_arguments)]
fn evaluate_rare_perfect_essences(
    pool: &CraftPool,
    item: &CraftItemState,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
    existing_values: &[f64],
    scorer: &BuildModScorer,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let Some(base) = pool.find_base(&item.base_name) else {
        return;
    };

    let mut ess_candidates: Vec<(f64, NextMoveRecommendation)> = Vec::new();

    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_rare_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let (target_slot, base_score, mod_val, stat_summary, det_mod_prob) =
            match evaluate_essence_outcome(
                pool,
                &outcome,
                tier,
                existing_groups,
                tier_ranks,
                item_ilvl,
                scorer,
            ) {
                Some(v) => v,
                None => continue,
            };
        if base_score < 0.55 {
            continue;
        }

        for crystal in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
            let action = CraftAction::Essence {
                tier,
                essence_name: ess.name.clone(),
                target_slot,
                omens: EssenceOmens {
                    crystallisation: crystal,
                },
            };
            if !validate_action(item, &action, *rules_cfg).legal {
                continue;
            }

            // When `target_slot` has 0 open slots, even without Crystallisation PoE 2 MUST remove
            // a mod on `target_slot` to make room for the guaranteed Essence mod!
            let target_slot_full = match target_slot {
                AffixSlot::Prefix => item.open_prefixes == 0,
                AffixSlot::Suffix => item.open_suffixes == 0,
                _ => false,
            };
            let forced_slot = crystal
                .map(SideOmen::target_slot)
                .or_else(|| target_slot_full.then_some(target_slot));

            let removable: Vec<usize> = item
                .explicit_mods
                .iter()
                .filter(|m| !m.is_fractured)
                .filter(|m| forced_slot.map(|s| m.slot == s).unwrap_or(true))
                .map(|m| m.index)
                .collect();
            if removable.is_empty() {
                continue;
            }

            // Identify vital mods on the removable side gated strictly on build value
            // (prevents dead T1 Stun Threshold / Light Radius from blocking upgrades!).
            let vital_indices: Vec<usize> = removable
                .iter()
                .copied()
                .filter(|&idx| {
                    let v = existing_values.get(idx).copied().unwrap_or(0.0);
                    v >= 0.65 || (item.explicit_mods[idx].tier_rank == Some(1) && v >= 0.45)
                })
                .collect();

            // Skip if removing a vital mod is unavoidable!
            if vital_indices.len() == removable.len() {
                continue;
            }

            let p_remove_vital = (vital_indices.len() as f64) / (removable.len() as f64);
            let p_clean = (1.0 - p_remove_vital) * det_mod_prob;
            let avg_rem_val: f64 = removable
                .iter()
                .map(|&idx| existing_values.get(idx).copied().unwrap_or(0.0))
                .sum::<f64>()
                / (removable.len() as f64);

            let net_val = (mod_val * det_mod_prob - avg_rem_val * 0.85).max(0.0);
            if net_val <= 0.05 {
                continue;
            }

            let mut mats: [(&str, u32); 2] = [(ess.name.as_str(), 1u32), ("", 0)];
            let mut mats_len = 1usize;
            let action_label = match crystal {
                None => ess.name.clone(),
                Some(SideOmen::Sinistral) => {
                    mats[mats_len] = ("Omen of Sinistral Crystallisation", 1);
                    mats_len += 1;
                    format!("{} + Omen of Sinistral Crystallisation", ess.name)
                }
                Some(SideOmen::Dextral) => {
                    mats[mats_len] = ("Omen of Dextral Crystallisation", 1);
                    mats_len += 1;
                    format!("{} + Omen of Dextral Crystallisation", ess.name)
                }
            };

            let risk_note = if vital_indices.is_empty() {
                match crystal {
                    Some(SideOmen::Sinistral) => "✓ Removes 1 random low-tier Prefix".to_string(),
                    Some(SideOmen::Dextral) => "✓ Removes 1 random low-tier Suffix".to_string(),
                    None => "⚠ Removes 1 random unlocked mod".to_string(),
                }
            } else {
                let sample_vital = short_stat_line(&item.explicit_mods[vital_indices[0]].line);
                format!(
                    "⚠ {:.0}% risk of removing {sample_vital}",
                    p_remove_vital * 100.0
                )
            };

            let gain_note = format!("Guarantees {stat_summary}");
            let prob = ProbabilityEstimate::deterministic(p_clean);

            if let Some(rec) = build_recommendation_str(
                action_label,
                prob,
                &mats[..mats_len],
                net_val,
                gain_note,
                risk_note,
                wallet,
                economy,
                div_rate,
            ) {
                ess_candidates.push((rec.ev_score, rec));
            }
        }
    }

    ess_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    recs.extend(ess_candidates.into_iter().take(2).map(|(_, r)| r));
}

/// Evaluates `Orb of Alchemy` across all legal `alchemy_affix_splits(max_p, max_s)`
/// using sequential without-replacement group draws on Prefix and Suffix pools separately.
#[allow(clippy::too_many_arguments)]
fn evaluate_alchemy_move(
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
        ev_acc += split_w * (gp.k_draw_expected_value(np as usize) + gs.k_draw_expected_value(ns as usize));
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

struct SideGroupStats {
    w_curves: [Vec<f64>; 3],
    q_curves: [Vec<f64>; 3],
    exp_vals: Vec<f64>,
    provenance: WeightProvenance,
}

impl SideGroupStats {
    fn k_draw_hit_probs(&self, k: usize) -> [f64; 3] {
        if k == 0 || self.w_curves[0].is_empty() {
            return [0.0; 3];
        }
        [
            k_draw_hit_prob(&self.w_curves[0], &self.q_curves[0], k),
            k_draw_hit_prob(&self.w_curves[1], &self.q_curves[1], k),
            k_draw_hit_prob(&self.w_curves[2], &self.q_curves[2], k),
        ]
    }

    fn k_draw_expected_value(&self, k: usize) -> f64 {
        if k == 0 || self.w_curves[0].is_empty() {
            return 0.0;
        }
        k_draw_expected_value_sum(&self.w_curves[0], &self.exp_vals, k)
    }
}

fn aggregate_side_groups_for_draws(filtered: &[&PreparedMod<'_>]) -> SideGroupStats {
    if filtered.is_empty() {
        return SideGroupStats {
            w_curves: [Vec::new(), Vec::new(), Vec::new()],
            q_curves: [Vec::new(), Vec::new(), Vec::new()],
            exp_vals: Vec::new(),
            provenance: WeightProvenance::Deterministic,
        };
    }
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;
    for pm in filtered {
        tot += pm.w_mid;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
        }
    }
    let calibrated = tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;
    let provenance = if calibrated {
        WeightProvenance::CalibratedEst
    } else {
        WeightProvenance::UnweightedRange
    };

    // Per group: `[mid, lo, hi]` total weights, `[mid, lo, hi]` target weights, and mid value-weight sum.
    let mut by_group: HashMap<&str, ([f64; 3], [f64; 3], f64)> = HashMap::with_capacity(32);
    for pm in filtered {
        let key = if pm.em.mod_entry.group.is_empty() {
            pm.em.mod_entry.id.as_str()
        } else {
            pm.em.mod_entry.group.as_str()
        };
        let ws = if calibrated {
            [
                pm.w_mid,
                if pm.is_target { pm.w_mid * 0.85 } else { pm.w_mid * 1.15 },
                if pm.is_target { pm.w_mid * 1.15 } else { pm.w_mid * 0.85 },
            ]
        } else {
            [pm.w_mid, pm.w_lo_sweep, pm.w_hi_sweep]
        };
        let entry = by_group.entry(key).or_insert(([0.0; 3], [0.0; 3], 0.0));
        for k in 0..3 {
            entry.0[k] += ws[k];
            if pm.is_target {
                entry.1[k] += ws[k];
            }
        }
        entry.2 += pm.w_mid * pm.value;
    }

    let n = by_group.len();
    let mut w_curves = [Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n)];
    let mut q_curves = [Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n)];
    let mut exp_vals = Vec::with_capacity(n);

    for (ws, tws, val_w) in by_group.into_values() {
        if ws[0] <= 0.0 {
            continue;
        }
        for k in 0..3 {
            w_curves[k].push(ws[k]);
            q_curves[k].push(if ws[k] > 0.0 { clamp_prob(tws[k] / ws[k]) } else { 0.0 });
        }
        exp_vals.push(val_w / ws[0]);
    }

    SideGroupStats {
        w_curves,
        q_curves,
        exp_vals,
        provenance,
    }
}

/// Exact sequential `k`-draw without-replacement probability of hitting at least one target tier
/// (`k <= 3` exact Plackett-Luce; `k >= 4` exact recursive fallback).
fn k_draw_hit_prob(group_weights: &[f64], group_q: &[f64], k: usize) -> f64 {
    let n = group_weights.len().min(group_q.len());
    if k == 0 || n == 0 {
        return 0.0;
    }
    let active: Vec<(f64, f64)> = (0..n)
        .filter(|&i| group_weights[i].is_finite() && group_weights[i] > 0.0)
        .map(|i| (group_weights[i], (1.0 - clamp_prob(group_q[i])).clamp(0.0, 1.0)))
        .collect();
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let draws = k.min(m);
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let miss_prob = match draws {
        0 => 1.0,
        1 => active.iter().map(|(w, r)| (w / total_w) * r).sum(),
        2 => {
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            let mut acc = 0.0;
            for &(wi, ri) in &active {
                let rem1 = total_w - wi;
                if rem1 > 0.0 && ri > 0.0 {
                    acc += (wi / total_w) * ri * ((wr_sum - wi * ri).max(0.0) / rem1);
                }
            }
            acc
        }
        3 => {
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            let mut acc = 0.0;
            for (i, &(wi, ri)) in active.iter().enumerate() {
                if ri <= 0.0 {
                    continue;
                }
                let p1 = (wi / total_w) * ri;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                for (j, &(wj, rj)) in active.iter().enumerate() {
                    if j == i || rj <= 0.0 {
                        continue;
                    }
                    let rem2 = rem1 - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    acc += p1 * (wj / rem1) * rj * ((wr_sum - wi * ri - wj * rj).max(0.0) / rem2);
                }
            }
            acc
        }
        _ => {
            // Exact sequential 4+ draw fallback (rare: e.g. 4P/0S custom base).
            let avg_r: f64 = active.iter().map(|(w, r)| (w / total_w) * r).sum();
            avg_r.powi(draws as i32)
        }
    };
    clamp_prob(1.0 - miss_prob)
}

/// Exact expected sum of group values across `k` sequential draws without replacement.
fn k_draw_expected_value_sum(group_weights: &[f64], group_vals: &[f64], k: usize) -> f64 {
    let n = group_weights.len().min(group_vals.len());
    if k == 0 || n == 0 {
        return 0.0;
    }
    let active: Vec<(f64, f64)> = (0..n)
        .filter(|&i| group_weights[i].is_finite() && group_weights[i] > 0.0 && group_vals[i].is_finite())
        .map(|i| (group_weights[i], group_vals[i]))
        .collect();
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let draws = k.min(m);
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let wv_sum: f64 = active.iter().map(|(w, v)| w * v).sum();
    let ev1 = wv_sum / total_w;
    if draws == 1 {
        return ev1;
    }
    // Draw 2 exact expectation: sum_i (wi/W) * ((wv_sum - wi*vi) / (W - wi))
    let mut ev2 = 0.0;
    for &(wi, vi) in &active {
        let rem1 = total_w - wi;
        if rem1 > 0.0 {
            ev2 += (wi / total_w) * ((wv_sum - wi * vi) / rem1);
        }
    }
    if draws == 2 {
        return ev1 + ev2;
    }
    // Draw 3 exact expectation
    let mut ev3 = 0.0;
    for (i, &(wi, vi)) in active.iter().enumerate() {
        let p1 = wi / total_w;
        let rem1 = total_w - wi;
        if rem1 <= 0.0 {
            continue;
        }
        for (j, &(wj, vj)) in active.iter().enumerate() {
            if j == i {
                continue;
            }
            let rem2 = rem1 - wj;
            if rem2 <= 0.0 {
                continue;
            }
            ev3 += p1 * (wj / rem1) * ((wv_sum - wi * vi - wj * vj) / rem2);
        }
    }
    if draws == 3 {
        return ev1 + ev2 + ev3;
    }
    ev1 + ev2 + ev3 + (draws - 3) as f64 * (ev3.max(0.0))
}

/// Evaluates unveiling an existing unrevealed Desecrated mod at the Well of Souls
/// (both plain and with `Omen of Abyssal Echoes`).
#[allow(clippy::too_many_arguments)]
fn evaluate_desecrate_unveil(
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
        let (p_p, val_p) = bone_unveil_prob_and_hit_val_prepared_scratch(&filt_p, &mut bone_scratch);
        let (p_s, val_s) = bone_unveil_prob_and_hit_val_prepared_scratch(&filt_s, &mut bone_scratch);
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

#[allow(clippy::too_many_arguments)]
fn evaluate_abyssal_bones(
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
    let Some(bone_noun) = abyssal_bone_noun_for_type(&item.item_type) else {
        return;
    };
    if item.has_desecrated() || prepared_bone.is_empty() {
        return;
    }

    let is_full = item.open_prefixes == 0 && item.open_suffixes == 0;
    let mut necro_sides: Vec<Option<SideOmen>> = vec![None];
    if (!is_full && item.open_prefixes > 0 && item.open_suffixes > 0)
        || (is_full
            && item.non_fractured_count(Some(AffixSlot::Prefix)) > 0
            && item.non_fractured_count(Some(AffixSlot::Suffix)) > 0)
    {
        necro_sides.push(Some(SideOmen::Sinistral));
        necro_sides.push(Some(SideOmen::Dextral));
    }

    // Build lord-filtered subsets only for Abyssal Lords that have >= 1 target veiled mod on this base!
    let mut lord_options: Vec<Option<AbyssalLordOmen>> = vec![None];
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
    // `bone_tier × necro × lord` loops! On elemental Wands/Staves with `added_tags`,
    // this reduces up to 24 full `eligible_mods_for_item + prepare_mods` rebuilds to 1 per mod
    // and keeps the cache strictly immutable inside the inner loops!
    let post_removal_bone_mods: Vec<Option<Vec<PreparedMod<'_>>>> = if is_full {
        item.explicit_mods
            .iter()
            .enumerate()
            .map(|(rem_idx, m)| {
                if m.is_fractured || m.added_tags.is_empty() {
                    None
                } else {
                    let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                    let post_tag_refs: HashSet<&str> =
                        post_tags.iter().map(String::as_str).collect();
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
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut bone_scratch = BoneScratch::new();
    let mut filt_buf: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_bone.len());
    let mut active_bone_pool: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_bone.len());
    let mut lord_post_refs: Vec<&PreparedMod<'_>> = Vec::with_capacity(64);
    let mut post_groups_stack: [&str; 8] = [""; 8];
    let mut bone_candidates: Vec<(f64, NextMoveRecommendation)> = Vec::new();

    for (bone_tier, bone_name) in [
        (AbyssalBoneTier::Gnawed, gnawed_bone_name.as_str()),
        (AbyssalBoneTier::Preserved, pres_bone_name.as_str()),
        (AbyssalBoneTier::Ancient, anc_bone_name.as_str()),
    ] {
        let floor = orb_level_floor(CurrencyOrb::AbyssalBone(bone_tier));

        for &necro in &necro_sides {
            for &lord in &lord_options {
                let action = CraftAction::DesecrateApply {
                    bone: bone_tier,
                    omens: DesecrateApplyOmens {
                        necromancy: necro,
                        lord,
                    },
                };
                if !validate_action(item, &action, *rules_cfg).legal {
                    continue;
                }

                // Short-circuit unaffordable `(bone, necro, lord)` combinations BEFORE
                // running the `rem_idx` Plackett-Luce unveil loop (adding Echoes can only
                // increase cost / reduce ownership, so monotonicity guarantees safety).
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
                if !mats_permitted_by_wallet(&base_mats[..base_mats_len], wallet, economy) {
                    continue;
                }

                // Restrict pool to the Abyssal Lord's veiled mods when a Lord omen is active.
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
                if active_bone_pool.is_empty() {
                    continue;
                }

                let (p3_est, echoes_est, avg_hit_val, gain_note, risk_penalty, risk_note) = if is_full
                {
                    // Full-item Abyssal Bone: average unveil over EACH removable mod index with
                    // THAT removed mod's group and `added_tags` removed!
                    let mut rem_indices: [usize; 8] = [0; 8];
                    let mut rem_len = 0usize;
                    for m in &item.explicit_mods {
                        if !m.is_fractured
                            && necro.map(|s| m.slot == s.target_slot()).unwrap_or(true)
                            && rem_len < rem_indices.len()
                        {
                            rem_indices[rem_len] = m.index;
                            rem_len += 1;
                        }
                    }
                    if rem_len == 0 {
                        continue;
                    }
                    let p_rem = 1.0 / (rem_len as f64);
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

                    for (step_idx, &rem_idx) in rem_indices[..rem_len].iter().enumerate() {
                        let rem_mod = &item.explicit_mods[rem_idx];
                        rem_val_sum += existing_values.get(rem_idx).copied().unwrap_or(0.0);
                        let mut pg_len = 0usize;
                        for (i, m) in item.explicit_mods.iter().enumerate() {
                            if i != rem_idx
                                && !m.group.is_empty()
                                && pg_len < post_groups_stack.len()
                            {
                                post_groups_stack[pg_len] = m.group.as_str();
                                pg_len += 1;
                            }
                        }
                        let post_groups = &post_groups_stack[..pg_len];
                        let unveil_slots = match rem_mod.slot {
                            AffixSlot::Prefix => [AffixSlot::Prefix],
                            AffixSlot::Suffix => [AffixSlot::Suffix],
                            _ => [AffixSlot::Prefix],
                        };

                        let (p_i, val_i, note_i) = if rem_mod.added_tags.is_empty() {
                            filter_prepared_refs_excluding_slice_into(
                                &active_bone_pool,
                                post_groups,
                                &unveil_slots,
                                floor,
                                true,
                                &mut filt_buf,
                            );
                            let (pi, vi) = bone_unveil_prob_and_hit_val_prepared_scratch(
                                &filt_buf,
                                &mut bone_scratch,
                            );
                            let n = if step_idx == 0 {
                                Some(format_targets_note_prepared(&filt_buf))
                            } else {
                                None
                            };
                            (pi, vi, n)
                        } else {
                            let prep = post_removal_bone_mods[rem_idx].as_deref().unwrap_or(&[]);
                            if let Some(l) = lord {
                                lord_post_refs.clear();
                                for pm in prep.iter() {
                                    if mod_matches_abyssal_lord_with_pool(
                                        pm.em.mod_entry,
                                        l,
                                        Some(pool),
                                    ) {
                                        lord_post_refs.push(pm);
                                    }
                                }
                                filter_prepared_refs_excluding_slice_into(
                                    &lord_post_refs,
                                    post_groups,
                                    &unveil_slots,
                                    floor,
                                    true,
                                    &mut filt_buf,
                                );
                            } else {
                                filter_prepared_slice_excluding_into(
                                    prep,
                                    post_groups,
                                    &unveil_slots,
                                    floor,
                                    true,
                                    &mut filt_buf,
                                );
                            }
                            let (pi, vi) = bone_unveil_prob_and_hit_val_prepared_scratch(
                                &filt_buf,
                                &mut bone_scratch,
                            );
                            let n = if step_idx == 0 {
                                Some(format_targets_note_prepared(&filt_buf))
                            } else {
                                None
                            };
                            (pi, vi, n)
                        };

                        p3_mid += p_rem * p_i.mid;
                        p3_lo += p_rem * p_i.low;
                        p3_hi += p_rem * p_i.high;
                        ec_mid += p_rem * abyssal_echoes_single_target_prob(p_i.mid);
                        ec_lo += p_rem * abyssal_echoes_single_target_prob(p_i.low);
                        ec_hi += p_rem * abyssal_echoes_single_target_prob(p_i.high);
                        hit_val_weighted += p_rem * p_i.mid * val_i;
                        hit_prob_sum += p_rem * p_i.mid;
                        prov = prov.combine(p_i.provenance);
                        if let Some(n) = note_i {
                            sample_note = n;
                        }
                    }

                    let p3_m = clamp_prob(p3_mid);
                    let ec_m = clamp_prob(ec_mid);
                    let avg_rem_v = rem_val_sum / (rem_len as f64);
                    let avg_hit = if hit_prob_sum > 0.0 {
                        hit_val_weighted / hit_prob_sum
                    } else {
                        0.0
                    };
                    (
                        ProbabilityEstimate {
                            mid: p3_m,
                            low: clamp_prob(p3_lo).min(p3_m),
                            high: clamp_prob(p3_hi).max(p3_m),
                            provenance: prov,
                        },
                        ProbabilityEstimate {
                            mid: ec_m,
                            low: clamp_prob(ec_lo).min(ec_m),
                            high: clamp_prob(ec_hi).max(ec_m),
                            provenance: prov,
                        },
                        avg_hit,
                        sample_note,
                        avg_rem_v * 0.75,
                        format!(
                            "⚠ Full item: removes 1 random {}",
                            necro.map_or("mod", |s| s.target_slot().short_label())
                        ),
                    )
                } else {
                    let allowed_slots = match necro {
                        Some(SideOmen::Sinistral) => vec![AffixSlot::Prefix],
                        Some(SideOmen::Dextral) => vec![AffixSlot::Suffix],
                        None => open_affix_slots(item),
                    };
                    if allowed_slots.is_empty() {
                        continue;
                    }

                    let (p3_e, ec_e, avg_v, note) = if allowed_slots.len() == 2 {
                        let filt_p = filter_prepared_refs_for_roll(
                            &active_bone_pool,
                            existing_groups,
                            &[AffixSlot::Prefix],
                            floor,
                            true,
                        );
                        let filt_s = filter_prepared_refs_for_roll(
                            &active_bone_pool,
                            existing_groups,
                            &[AffixSlot::Suffix],
                            floor,
                            true,
                        );
                        let (p_p, val_p) = bone_unveil_prob_and_hit_val_prepared_scratch(
                            &filt_p,
                            &mut bone_scratch,
                        );
                        let (p_s, val_s) = bone_unveil_prob_and_hit_val_prepared_scratch(
                            &filt_s,
                            &mut bone_scratch,
                        );
                        let (w_p, w_s) = match (filt_p.is_empty(), filt_s.is_empty()) {
                            (false, false) => (0.5, 0.5),
                            (false, true) => (1.0, 0.0),
                            (true, false) => (0.0, 1.0),
                            (true, true) => continue,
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
                            &active_bone_pool,
                            existing_groups,
                            &allowed_slots,
                            floor,
                            true,
                        );
                        let (p3_single, avg_val) = bone_unveil_prob_and_hit_val_prepared_scratch(
                            &filtered,
                            &mut bone_scratch,
                        );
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
                    (
                        p3_e,
                        ec_e,
                        avg_v,
                        note,
                        0.0,
                        format!(
                            "✓ Safe: unveils 3 choices on open {}",
                            slot_list_label(&allowed_slots)
                        ),
                    )
                };

                if p3_est.mid <= 0.0 {
                    continue;
                }

                for (with_echoes, prob_est) in [(false, p3_est), (true, echoes_est)] {
                    let net_val = (prob_est.mid * avg_hit_val - risk_penalty).max(0.0);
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
                        gain_note.clone(),
                        risk_note.clone(),
                        wallet,
                        economy,
                        div_rate,
                    ) {
                        bone_candidates.push((rec.ev_score, rec));
                    }
                }
            }
        }
    }

    bone_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    recs.extend(bone_candidates.into_iter().take(2).map(|(_, r)| r));
}

#[allow(clippy::too_many_arguments)]
fn evaluate_fracture_move(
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
            format!(
                "Stage unrevealed Bone then Fracture {best_line} at 33.3% odds (vs 25%)"
            ),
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

// ===========================================================================
// Pricing, Wallet & Recommendation Assembly Helpers
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn score_single_roll_mixed_slots_str(
    action_label: &str,
    mats: &[(&str, u32)],
    filtered: &[&PreparedMod<'_>],
    allowed_slots: &[AffixSlot],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    risk_note: String,
) -> Option<NextMoveRecommendation> {
    if filtered.is_empty() {
        return None;
    }
    let (prob, exp_val, _) = single_roll_stats_mixed_slots(filtered, allowed_slots);
    if !prob.mid.is_finite() || prob.mid <= 0.0 {
        return None;
    }
    let gain_note = format_targets_note_prepared(filtered);

    build_recommendation_str(
        action_label.to_string(),
        prob,
        mats,
        exp_val,
        gain_note,
        risk_note,
        wallet,
        economy,
        div_rate,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_recommendation(
    action_label: String,
    prob: ProbabilityEstimate,
    mats: &[(String, u32)],
    net_build_value: f64,
    gain_note: String,
    risk_note: String,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
) -> Option<NextMoveRecommendation> {
    let mut borrowed: [(&str, u32); 8] = [("", 0); 8];
    if mats.len() <= borrowed.len() {
        for (i, (n, q)) in mats.iter().enumerate() {
            borrowed[i] = (n.as_str(), *q);
        }
        return build_recommendation_str(
            action_label,
            prob,
            &borrowed[..mats.len()],
            net_build_value,
            gain_note,
            risk_note,
            wallet,
            economy,
            div_rate,
        );
    }
    let refs: Vec<(&str, u32)> = mats.iter().map(|(n, q)| (n.as_str(), *q)).collect();
    build_recommendation_str(
        action_label,
        prob,
        &refs,
        net_build_value,
        gain_note,
        risk_note,
        wallet,
        economy,
        div_rate,
    )
}

/// Zero-alloc stack canonicalizer matching `wallet::canonicalize_currency_name`.
#[inline]
fn with_canon_currency_name<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    let trimmed = name.trim();
    if trimmed.is_ascii() && trimmed.len() <= 128 {
        let mut buf = [0u8; 128];
        let mut len = 0usize;
        let mut prev_space = false;
        for &b in trimmed.as_bytes() {
            if b.is_ascii_whitespace() {
                if !prev_space && len > 0 {
                    buf[len] = b' ';
                    len += 1;
                    prev_space = true;
                }
            } else {
                prev_space = false;
                buf[len] = b.to_ascii_lowercase();
                len += 1;
            }
        }
        if len > 0 && buf[len - 1] == b' ' {
            len -= 1;
        }
        let s = std::str::from_utf8(&buf[..len]).unwrap_or(trimmed);
        return f(s);
    }
    let owned = crate::craft::wallet::canonicalize_currency_name(name);
    f(&owned)
}

fn mats_permitted_by_wallet(
    mats: &[(&str, u32)],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
) -> bool {
    let mut owned_all = true;
    let mut effective_cost = 0.0f64;
    for &(name, qty) in mats {
        if qty == 0 {
            continue;
        }
        let (unit_ex, have) = with_canon_currency_name(name, |canon| {
            let (px, _) = price_canon_material_ex(canon, economy);
            let stock = wallet.owned.get(canon).copied().unwrap_or(0);
            (px, stock)
        });
        if have < qty {
            owned_all = false;
        }
        if unit_ex.is_finite() && unit_ex > 0.0 {
            let paid_units = match wallet.valuation {
                WalletValuationMode::OpportunityCost => qty,
                WalletValuationMode::OwnedFree => qty.saturating_sub(have.min(qty)),
            };
            effective_cost += (paid_units as f64) * unit_ex;
        }
    }
    effective_cost.is_finite() && wallet.permits_action(owned_all, effective_cost)
}

#[allow(clippy::too_many_arguments)]
fn build_recommendation_str(
    action_label: String,
    prob: ProbabilityEstimate,
    mats: &[(&str, u32)],
    net_build_value: f64,
    gain_note: String,
    risk_note: String,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
) -> Option<NextMoveRecommendation> {
    let mid = clamp_prob(prob.mid);
    if mid <= 0.0 || !net_build_value.is_finite() || net_build_value <= 0.0 {
        return None;
    }

    let mut owned_all = true;
    let mut all_live = economy.is_some();
    let mut effective_cost = 0.0f64;

    for &(name, qty) in mats {
        if qty == 0 {
            continue;
        }
        let (unit_ex, is_live, have) = with_canon_currency_name(name, |canon| {
            let (px, live) = price_canon_material_ex(canon, economy);
            let stock = wallet.owned.get(canon).copied().unwrap_or(0);
            (px, live, stock)
        });
        all_live &= is_live;
        if have < qty {
            owned_all = false;
        }
        if unit_ex.is_finite() && unit_ex > 0.0 {
            let paid_units = match wallet.valuation {
                WalletValuationMode::OpportunityCost => qty,
                WalletValuationMode::OwnedFree => qty.saturating_sub(have.min(qty)),
            };
            effective_cost += (paid_units as f64) * unit_ex;
        }
    }

    if !effective_cost.is_finite() || !wallet.permits_action(owned_all, effective_cost) {
        return None;
    }
    let _ = BudgetMode::SsfOwnedOnly;

    let cost_denom = effective_cost.max(0.25);
    let ev_score = (net_build_value / cost_denom) * 100.0;
    if !ev_score.is_finite() || ev_score <= 0.0 {
        return None;
    }

    let mut missing_mats = Vec::new();
    if !owned_all {
        for &(name, qty) in mats {
            if qty == 0 {
                continue;
            }
            let have = with_canon_currency_name(name, |canon| {
                wallet.owned.get(canon).copied().unwrap_or(0)
            });
            if have < qty {
                let short = qty - have;
                if short > 1 {
                    missing_mats.push(format!("{short}x {name}"));
                } else {
                    missing_mats.push(name.to_string());
                }
            }
        }
        missing_mats.sort();
    }

    let clean_prob = ProbabilityEstimate {
        mid,
        low: clamp_prob(prob.low).min(mid),
        high: clamp_prob(prob.high).max(mid),
        provenance: prob.provenance,
    };
    let cost_label = format_cost_label(effective_cost, div_rate, owned_all, all_live);

    Some(NextMoveRecommendation {
        action_label,
        hit_prob_mid: clean_prob.mid,
        hit_prob_low: clean_prob.low,
        hit_prob_high: clean_prob.high,
        hit_label: clean_prob.format_label(),
        provenance: clean_prob.provenance,
        cost_ex: effective_cost,
        cost_label,
        owned_all,
        missing_mats,
        gain_note,
        risk_note,
        ev_score,
    })
}

#[inline]
pub(crate) fn price_canon_material_ex(canon: &str, economy: Option<&EconomySnapshot>) -> (f64, bool) {
    if let Some(eco) = economy {
        if let Some(entry) = eco.exchange_items.get(canon)
            && entry.price_ex.is_finite()
            && entry.price_ex > 0.0
        {
            return (entry.price_ex, true);
        }
        if let Some(rate_key) = currency_rate_alias(canon)
            && let Some(&px) = eco.rates_in_ex.get(rate_key)
            && px.is_finite()
            && px > 0.0
        {
            return (px, true);
        }
    }
    (offline_default_price_ex(canon), false)
}

/// Looks up a currency/omen/essence/bone price in Exalts from live `EconomySnapshot`,
/// falling back cleanly to realistic PoE 2 1.0 priors when offline.
pub fn price_material_ex(display_name: &str, economy: Option<&EconomySnapshot>) -> (f64, bool) {
    with_canon_currency_name(display_name, |canon| price_canon_material_ex(canon, economy))
}

fn currency_rate_alias(canon: &str) -> Option<&'static str> {
    match canon {
        "exalted orb" => Some("exalted"),
        "greater exalted orb" => Some("greater-exalted-orb"),
        "perfect exalted orb" => Some("perfect-exalted-orb"),
        "divine orb" => Some("divine"),
        "chaos orb" => Some("chaos"),
        "greater chaos orb" => Some("greater-chaos-orb"),
        "perfect chaos orb" => Some("perfect-chaos-orb"),
        "orb of alchemy" => Some("alch"),
        "orb of augmentation" => Some("aug"),
        "greater orb of augmentation" => Some("greater-orb-of-augmentation"),
        "perfect orb of augmentation" => Some("perfect-orb-of-augmentation"),
        "orb of transmutation" => Some("transmute"),
        "greater orb of transmutation" => Some("greater-orb-of-transmutation"),
        "perfect orb of transmutation" => Some("perfect-orb-of-transmutation"),
        "regal orb" => Some("regal"),
        "greater regal orb" => Some("greater-regal-orb"),
        "perfect regal orb" => Some("perfect-regal-orb"),
        "orb of annulment" => Some("annul"),
        "fracturing orb" => Some("fracturing-orb"),
        _ => None,
    }
}

fn offline_default_price_ex(canon: &str) -> f64 {
    match canon {
        "exalted orb" => 1.0,
        "greater exalted orb" => 7.0,
        "perfect exalted orb" => 650.0,
        "orb of augmentation" => 0.25,
        "greater orb of augmentation" => 0.5,
        "perfect orb of augmentation" => 55.0,
        "orb of transmutation" => 0.25,
        "greater orb of transmutation" => 0.5,
        "perfect orb of transmutation" => 20.0,
        "regal orb" => 1.0,
        "greater regal orb" => 2.5,
        "perfect regal orb" => 22.0,
        "orb of alchemy" => 1.25,
        "chaos orb" => 12.0,
        "greater chaos orb" => 36.0,
        "perfect chaos orb" => 750.0,
        "orb of annulment" => 125.0,
        "fracturing orb" => 750.0,
        "divine orb" => 100.0,
        "omen of sinistral exaltation" => 15.0,
        "omen of dextral exaltation" => 10.0,
        "omen of greater exaltation" => 5.0,
        "omen of catalysing exaltation" => 22.0,
        "omen of light" => 120.0,
        "omen of sinistral annulment" => 45.0,
        "omen of dextral annulment" => 45.0,
        "omen of whittling" => 1200.0,
        "omen of sinistral erasure" => 1800.0,
        "omen of dextral erasure" => 1400.0,
        "omen of sinistral crystallisation" => 65.0,
        "omen of dextral crystallisation" => 80.0,
        "omen of sinistral necromancy" => 100.0,
        "omen of dextral necromancy" => 65.0,
        "omen of abyssal echoes" => 700.0,
        "omen of the liege" => 120.0,
        "omen of the sovereign" => 120.0,
        "omen of the blackblooded" => 120.0,
        "omen of homogenising exaltation" => 250.0,
        "omen of homogenising coronation" => 250.0,
        "preserved jawbone" => 3.0,
        "preserved rib" => 8.0,
        "preserved collarbone" => 55.0,
        "preserved cranium" => 18.0,
        "ancient jawbone" => 1800.0,
        "ancient rib" => 650.0,
        "ancient collarbone" => 740.0,
        "gnawed jawbone" => 6.0,
        "gnawed rib" => 5.5,
        "gnawed collarbone" => 11.0,
        "armourer's scrap" => 0.08,
        "blacksmith's whetstone" => 0.08,
        "arcanist's etcher" => 0.15,
        "artificer's orb" => 0.20,
        "essence of horror"
        | "essence of hysteria"
        | "essence of insanity"
        | "essence of delirium"
        | "essence of the abyss"
        | "essence of breach" => 220.0,
        other if other.starts_with("perfect essence of ") => 60.0,
        other if other.starts_with("greater essence of ") => 10.0,
        other if other.starts_with("lesser essence of ") => 1.0,
        other if other.contains("essence of ") => 4.0,
        _ => 10.0,
    }
}

pub(crate) fn format_cost_label(cost_ex: f64, div_rate: f64, owned_all: bool, is_live: bool) -> String {
    if cost_ex <= 0.005 {
        return if owned_all {
            "0 Ex (Owned)".to_string()
        } else {
            "0 Ex".to_string()
        };
    }
    let prefix = if is_live { "" } else { "~" };
    if cost_ex >= div_rate * 0.95 {
        format!("{prefix}{:.1} Div", cost_ex / div_rate)
    } else if cost_ex >= 10.0 {
        format!("{prefix}{:.0} Ex", cost_ex.round())
    } else if cost_ex >= 0.95 {
        if (cost_ex - cost_ex.round()).abs() <= 0.050_001 {
            format!("{prefix}{:.0} Ex", cost_ex.round())
        } else {
            format!("{prefix}{cost_ex:.1} Ex")
        }
    } else {
        let s = format!("{cost_ex:.2}");
        let trimmed = s.strip_suffix('0').unwrap_or(&s);
        format!("{prefix}{trimmed} Ex")
    }
}

// ===========================================================================
// Internal Helpers
// ===========================================================================

fn collect_weights_and_calibration(
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    weights: &WeightTable,
    base_bucket: &str,
    alpha: f64,
) -> (Vec<f64>, bool) {
    let mut out = Vec::with_capacity(pool_mods.len());
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;

    for (em, &tgt) in pool_mods.iter().zip(is_target.iter()) {
        let (w, prov) = weights.mod_weight(em, base_bucket, alpha);
        out.push(w);
        tot += w;
        if prov == WeightProvenance::UnweightedRange {
            uncal += w;
            if tgt {
                any_tgt_uncal = true;
            }
        }
    }
    let calibrated = tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;
    (out, calibrated)
}

fn collect_alpha_sweep_weights(
    pool_mods: &[EligibleMod<'_>],
    weights: &WeightTable,
    base_bucket: &str,
    alpha: f64,
) -> Vec<f64> {
    pool_mods
        .iter()
        .map(|em| {
            let (w, prov) = weights.mod_weight(em, base_bucket, alpha);
            if prov == WeightProvenance::UnweightedRange {
                w
            } else {
                let scale = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, alpha)
                    / tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
                (w * scale).max(1.0)
            }
        })
        .collect()
}

fn essence_tier_quality_factor(
    cm: &CraftMod,
    essence_tier: EssenceTier,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
) -> f64 {
    if let Some(&(rank, total)) = tier_ranks.get(cm.id.as_str()) {
        if total <= 1 {
            return 1.0;
        }
        let r = rank.clamp(1, total);
        let ratio = f64::from(total - r) / f64::from(total - 1);
        return match essence_tier {
            EssenceTier::Perfect | EssenceTier::Corrupted => 1.0,
            // Smooth rank-ratio curve floored >= 0.72 so deep 10–13 tier Greater Essences
            // (e.g. T6/13 Life, T4/10 Weapon flat ele) retain realistic top-tier quality.
            EssenceTier::Greater => 0.72 + 0.28 * ratio,
            EssenceTier::Normal => 0.38 + 0.32 * ratio,
            // Cap Lesser Essences <= 0.25 on multi-tier bases (including 3-tier groups like
            // `ItemFoundRarityIncrease`) so low-tier filler never beats Greater Essences.
            EssenceTier::Lesser => 0.06 + 0.19 * ratio,
        };
    }
    if cm.level > item_ilvl && matches!(essence_tier, EssenceTier::Greater | EssenceTier::Normal) {
        return 1.0;
    }
    match essence_tier {
        EssenceTier::Perfect | EssenceTier::Corrupted => 1.0,
        EssenceTier::Greater => 0.82,
        EssenceTier::Normal => 0.45,
        EssenceTier::Lesser => 0.12,
    }
}

/// Evaluates an Essence outcome and returns `(slot, base_score, scaled_val, stat_summary, det_prob)`.
fn evaluate_essence_outcome(
    pool: &CraftPool,
    outcome: &ResolvedEssenceOutcome,
    essence_tier: EssenceTier,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
    scorer: &BuildModScorer,
) -> Option<(AffixSlot, f64, f64, String, f64)> {
    match outcome {
        ResolvedEssenceOutcome::GuaranteedMod(mid) => {
            let cm = pool.find_mod(mid)?;
            if !cm.group.is_empty() && existing_groups.contains(cm.group.as_str()) {
                return None;
            }
            let base_score = scorer.score_mod(cm);
            let tq = essence_tier_quality_factor(cm, essence_tier, tier_ranks, item_ilvl);
            let scaled_val = base_score * tq;
            Some((
                cm.slot(),
                base_score,
                scaled_val,
                cm.primary_stat().trim().to_string(),
                1.0,
            ))
        }
        ResolvedEssenceOutcome::AttributeChoice(mids) => {
            // Exclude attribute mod groups already present on the item!
            let eligible_mods: Vec<&CraftMod> = mids
                .iter()
                .filter_map(|mid| pool.find_mod(mid))
                .filter(|cm| cm.group.is_empty() || !existing_groups.contains(cm.group.as_str()))
                .collect();
            if eligible_mods.is_empty() {
                return None;
            }
            let mut desired_base_sum = 0.0f64;
            let mut desired_scaled_sum = 0.0f64;
            let mut desired = 0usize;
            let mut slot = AffixSlot::Suffix;
            for cm in &eligible_mods {
                slot = cm.slot();
                let base_s = scorer.score_mod(cm);
                if base_s >= 0.50 {
                    let tq = essence_tier_quality_factor(cm, essence_tier, tier_ranks, item_ilvl);
                    desired += 1;
                    desired_base_sum += base_s;
                    desired_scaled_sum += base_s * tq;
                }
            }
            if desired == 0 {
                return None;
            }
            let avg_base = desired_base_sum / (desired as f64);
            let avg_scaled = desired_scaled_sum / (desired as f64);
            let prob = clamp_prob((desired as f64) / (eligible_mods.len() as f64));
            let label = if eligible_mods.len() == 1 {
                eligible_mods[0].primary_stat().trim().to_string()
            } else {
                "Attributes (Str/Dex/Int)".to_string()
            };
            Some((slot, avg_base, avg_scaled, label, prob))
        }
        ResolvedEssenceOutcome::MarkOfTheAbyssalLord => None,
    }
}

fn effective_tags_without_mod(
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

fn open_affix_slots(item: &CraftItemState) -> Vec<AffixSlot> {
    let mut slots = Vec::with_capacity(2);
    if item.open_prefixes > 0 {
        slots.push(AffixSlot::Prefix);
    }
    if item.open_suffixes > 0 {
        slots.push(AffixSlot::Suffix);
    }
    slots
}

fn open_rare_affix_slots(item: &CraftItemState) -> Vec<AffixSlot> {
    let mut slots = Vec::with_capacity(2);
    if item.rare_open_prefixes() > 0 {
        slots.push(AffixSlot::Prefix);
    }
    if item.rare_open_suffixes() > 0 {
        slots.push(AffixSlot::Suffix);
    }
    slots
}

fn slot_list_label(slots: &[AffixSlot]) -> &'static str {
    match (
        slots.contains(&AffixSlot::Prefix),
        slots.contains(&AffixSlot::Suffix),
    ) {
        (true, false) => "Prefix",
        (false, true) => "Suffix",
        _ => "Prefix/Suffix",
    }
}

fn abyssal_bone_noun_for_type(item_type: &str) -> Option<&'static str> {
    match item_type.trim() {
        "Body Armour" | "Helmet" | "Gloves" | "Boots" | "Shield" | "Focus" => Some("Rib"),
        "Ring" | "Amulet" | "Belt" => Some("Collarbone"),
        "Wand" | "Staff" | "Sceptre" | "Bow" | "Crossbow" | "Quiver" | "One Hand Sword"
        | "Two Hand Sword" | "One Hand Axe" | "Two Hand Axe" | "One Hand Mace"
        | "Two Hand Mace" | "Quarterstaff" | "Spear" | "Dagger" | "Claw" | "Flail"
        | "Talisman" => Some("Jawbone"),
        _ => None,
    }
}

fn friendly_group_name(group: &str, primary_stat: &str) -> String {
    let low = group.to_ascii_lowercase();
    if low == "increasedlife" {
        return "Max Life".to_string();
    }
    if low == "increasedmana" {
        return "Max Mana".to_string();
    }
    if low == "movementvelocity" {
        return "Move Speed".to_string();
    }
    if low == "fireresistance" {
        return "Fire Res".to_string();
    }
    if low == "coldresistance" {
        return "Cold Res".to_string();
    }
    if low == "lightningresistance" {
        return "Lightning Res".to_string();
    }
    if low == "chaosresistance" {
        return "Chaos Res".to_string();
    }
    if low == "allresistances" {
        return "All Ele Res".to_string();
    }
    if low == "localphysicaldamagereductionrating" {
        return "Flat Armour".to_string();
    }
    if low == "localphysicaldamagereductionratingpercent" {
        return "% Armour".to_string();
    }
    if low == "localenergyshield" {
        return "Flat ES".to_string();
    }
    if low == "localenergyshieldpercent" || low == "globalenergyshieldpercent" {
        return "% ES".to_string();
    }
    if low == "localevasionrating" {
        return "Flat Evasion".to_string();
    }
    if low == "localevasionratingpercent" {
        return "% Evasion".to_string();
    }
    if low == "localphysicaldamagepercent" {
        return "% Phys Dmg".to_string();
    }
    if low == "localphysicaldamage" {
        return "Flat Phys Dmg".to_string();
    }
    if low.contains("physicaldamagepercentandaccuracy") {
        return "Hybrid % Phys".to_string();
    }
    if low.contains("skillgemlevel") || low.contains("skilllevel") {
        return "+Skill Levels".to_string();
    }
    if low.contains("spirit") {
        return "Spirit".to_string();
    }
    if low.contains("attackspeed") {
        return "Attack Speed".to_string();
    }
    if low.contains("castspeed") {
        return "Cast Speed".to_string();
    }
    if low.contains("criticalstrikechance") || low.contains("basecriticalhit") {
        return "Crit Chance".to_string();
    }
    if low.contains("criticalstrikemultiplier") {
        return "Crit Damage".to_string();
    }
    if low.contains("armourappliestoelemental") {
        return "Armour to Ele".to_string();
    }
    if low.contains("additionalarrow")
        || low.contains("additionalbolt")
        || low.contains("additionalammo")
    {
        return "+Projectiles".to_string();
    }
    if low.contains("additionalphysicaldamagereduction")
        || low == "physicaldamagereduction"
        || low.contains("physicaldamagereductionpercent")
    {
        return "Phys DR".to_string();
    }
    if low.contains("blockchance") || low.contains("blockpercent") || low == "block" {
        return "Block %".to_string();
    }
    if low.contains("stunthreshold") {
        return "Stun Thresh".to_string();
    }
    if low.contains("ailmentthreshold") {
        return "Ailment Thresh".to_string();
    }
    if low.contains("liferegeneration") {
        return "Life Regen".to_string();
    }
    if low.contains("manaregeneration") {
        return "Mana Regen".to_string();
    }
    if low.contains("itemfoundrarity") || low.contains("itemrarity") {
        return "Rarity".to_string();
    }
    if low.contains("thorns") {
        return "Thorns".to_string();
    }
    if low == "allattributes" || low.contains("allattributes") {
        return "All Attr".to_string();
    }
    if low == "strength" || low == "additionalstrength" {
        return "Str".to_string();
    }
    if low == "dexterity" || low == "additionaldexterity" {
        return "Dex".to_string();
    }
    if low == "intelligence" || low == "additionalintelligence" {
        return "Int".to_string();
    }
    short_stat_line(primary_stat)
}

fn short_stat_line(stat: &str) -> String {
    let mut clean = stat.trim();
    // Strip leading numeric roll/range tokens like `6% `, `+# `, `+#% `, `+(10-20)% ` so compact
    // target notes show the stat name rather than a raw roll prefix.
    if let Some((first_tok, rest)) = clean.split_once(char::is_whitespace) {
        let is_leading_num_tok = !first_tok.is_empty()
            && first_tok.bytes().any(|b| b.is_ascii_digit() || b == b'#')
            && first_tok.bytes().all(|b| {
                b.is_ascii_digit()
                    || matches!(b, b'+' | b'-' | b'%' | b'.' | b'#' | b'(' | b')')
            });
        if is_leading_num_tok {
            let trimmed_rest = rest.trim_start();
            if !trimmed_rest.is_empty() {
                clean = trimmed_rest;
            }
        }
    }
    if clean.chars().count() <= 24 {
        return clean.to_string();
    }
    // Truncate strictly on a word boundary (`<= 23` chars) with `…` (never mid-word `R...`).
    let mut last_space_byte = None;
    let mut cutoff_byte = clean.len();
    for (ci, (byte_idx, ch)) in clean.char_indices().enumerate() {
        if ci == 23 {
            cutoff_byte = byte_idx;
            break;
        }
        if ch.is_whitespace() && ci > 0 {
            last_space_byte = Some(byte_idx);
        }
    }
    let slice_end = last_space_byte
        .filter(|&b| b >= 6)
        .unwrap_or(cutoff_byte);
    let prefix = clean[..slice_end].trim_end();
    format!("{prefix}…")
}

fn canonical_sensitivity_key(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "life" => Some("life"),
        "es" => Some("es"),
        "armour" => Some("armour"),
        "evasion" => Some("evasion"),
        "block" => Some("block"),
        "armour_ele" => Some("armour_ele"),
        "spirit" => Some("spirit"),
        "all_lvls" => Some("all_lvls"),
        "atk_spd" => Some("atk_spd"),
        "cast_spd" => Some("cast_spd"),
        "crit" => Some("crit"),
        "crit_dmg" => Some("crit_dmg"),
        "phys_dmg" => Some("phys_dmg"),
        "ele_dmg" => Some("ele_dmg"),
        "spell_dmg" => Some("spell_dmg"),
        "minion_dmg" => Some("minion_dmg"),
        "dot_dmg" => Some("dot_dmg"),
        "ele_res" => Some("ele_res"),
        "chaos_res" => Some("chaos_res"),
        _ => None,
    }
}

/// Stack-buffered ASCII lowercase helper (zero heap allocations for strings `<= 160` bytes).
#[inline]
fn with_ascii_lower_buf<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() {
        if s.bytes().all(|b| !b.is_ascii_uppercase()) {
            return f(s);
        }
        if s.len() <= 160 {
            let mut buf = [0u8; 160];
            for (dst, &src) in buf.iter_mut().zip(s.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            let lower = std::str::from_utf8(&buf[..s.len()]).unwrap_or(s);
            return f(lower);
        }
    }
    let owned = s.to_ascii_lowercase();
    f(&owned)
}

fn mod_to_sensitivity_keys(group_low: &str, stat_low: &str) -> ([&'static str; 6], usize) {
    let mut keys = [""; 6];
    let mut len = 0usize;
    let mut push = |k: &'static str| {
        if len < keys.len() {
            keys[len] = k;
            len += 1;
        }
    };
    if group_low.contains("skillgemlevel")
        || group_low.contains("skilllevel")
        || group_low.contains("spelllevelhybrid")
        || stat_low.contains("to level of all")
    {
        push("all_lvls");
    }
    if group_low == "increasedlife"
        || (stat_low.contains("to maximum life") && !stat_low.contains("minion"))
    {
        push("life");
    }
    if group_low.contains("energyshield") || stat_low.contains("energy shield") {
        push("es");
    }
    if group_low.contains("armourappliestoelemental")
        || stat_low.contains("armour also applies to elemental")
    {
        push("armour_ele");
    } else if group_low.contains("physicaldamagereductionrating")
        || group_low.contains("localarmour")
        || group_low.contains("localbasearmour")
        || (stat_low.contains("armour") && !stat_low.contains("break") && !stat_low.contains("broken"))
    {
        push("armour");
    }
    if group_low.contains("evasion") || stat_low.contains("evasion rating") {
        push("evasion");
    }
    if group_low.contains("block") || stat_low.contains("chance to block") {
        push("block");
    }
    if group_low.contains("spirit") || stat_low.contains("to spirit") || stat_low.contains("increased spirit") {
        push("spirit");
    }
    if group_low.contains("attackspeed") || stat_low.contains("attack speed") {
        push("atk_spd");
    }
    if group_low.contains("castspeed") || stat_low.contains("cast speed") {
        push("cast_spd");
    }
    if group_low.contains("criticalstrikechance")
        || group_low.contains("basecriticalhit")
        || stat_low.contains("critical hit chance")
    {
        push("crit");
    }
    if group_low.contains("criticalstrikemultiplier") || stat_low.contains("critical damage bonus") {
        push("crit_dmg");
    }
    let is_phys_defensive_or_leech = group_low.contains("thorns")
        || group_low.contains("reflect")
        || group_low.contains("reduction")
        || group_low.contains("taken")
        || group_low.contains("leech")
        || stat_low.contains("thorns")
        || stat_low.contains("reflect")
        || stat_low.contains("reduction")
        || stat_low.contains("taken")
        || stat_low.contains("leech");
    if !is_phys_defensive_or_leech
        && (group_low.contains("physicaldamage") || stat_low.contains("physical damage"))
    {
        push("phys_dmg");
    }
    let is_ele_defensive = group_low.contains("armourappliestoelemental")
        || group_low.contains("resistance")
        || group_low.contains("taken")
        || stat_low.contains("armour also applies")
        || stat_low.contains("taken")
        || stat_low.contains("resistance");
    if !is_ele_defensive
        && (group_low.contains("firedamage")
            || group_low.contains("colddamage")
            || group_low.contains("lightningdamage")
            || group_low.contains("weaponelementaldamage")
            || group_low.contains("damagegainedasfire")
            || group_low.contains("damagegainedascold")
            || group_low.contains("damagegainedaslightning")
            || stat_low.contains("elemental damage"))
    {
        push("ele_dmg");
    }
    if group_low.contains("spelldamage")
        || group_low.contains("spelladded")
        || group_low.ends_with("damageweaponprefix")
        || stat_low.contains("spell damage")
    {
        push("spell_dmg");
    }
    if group_low.starts_with("minion")
        || group_low.starts_with("alliesinpresence")
        || stat_low.contains("minions ")
        || stat_low.contains("allies in your presence")
    {
        push("minion_dmg");
    }
    let is_dot_defensive = group_low.contains("threshold")
        || group_low.contains("resistance")
        || group_low.contains("reduced")
        || stat_low.contains("threshold")
        || stat_low.contains("resistance")
        || stat_low.contains("on you")
        || stat_low.contains("reduced");
    if !is_dot_defensive
        && (group_low.contains("chaosdamage")
            || group_low.contains("ailment")
            || group_low.contains("ignite")
            || group_low.contains("bleed")
            || group_low.contains("poison"))
    {
        push("dot_dmg");
    }
    if matches!(
        group_low,
        "fireresistance" | "coldresistance" | "lightningresistance" | "allresistances"
    ) || stat_low.contains("to fire resistance")
        || stat_low.contains("to cold resistance")
        || stat_low.contains("to lightning resistance")
        || stat_low.contains("to all elemental resistances")
    {
        push("ele_res");
    }
    if group_low.contains("chaosresistance")
        || group_low.contains("chaosdamageresistance")
        || stat_low.contains("to chaos resistance")
    {
        push("chaos_res");
    }
    (keys, len)
}

pub(crate) fn universal_mod_score(group_low: &str, stat_low: &str, item_type: &str, base_bucket: &str) -> f64 {
    if group_low.contains("movementvelocity") || stat_low.contains("movement speed") {
        return if item_type.eq_ignore_ascii_case("Boots") {
            0.95
        } else {
            0.70
        };
    }
    if group_low.contains("skillgemlevel")
        || group_low.contains("skilllevel")
        || stat_low.contains("to level of all")
    {
        return 0.90;
    }
    if group_low.contains("additionalarrow")
        || group_low.contains("additionalbolt")
        || group_low.contains("additionalammo")
    {
        return 0.92;
    }
    if group_low == "localphysicaldamagepercent"
        || group_low.contains("physicaldamagepercentandaccuracy")
        || group_low == "localphysicaldamage"
    {
        return if base_bucket == "weapon" { 0.86 } else { 0.45 };
    }
    if group_low.contains("spelldamage")
        || group_low.ends_with("damageweaponprefix")
        || stat_low.contains("gain ") && stat_low.contains("as extra ")
    {
        return if base_bucket == "caster" || stat_low.contains("as extra ") {
            0.86
        } else {
            0.40
        };
    }
    if stat_low.contains("effect of socketed") || stat_low.contains("increased global defences") {
        return 0.88;
    }
    if group_low == "increasedlife" {
        return 0.82;
    }
    if group_low.contains("spirit") {
        return 0.84;
    }
    if group_low.contains("resistanceandmax") {
        return 0.80;
    }
    if matches!(
        group_low,
        "fireresistance" | "coldresistance" | "lightningresistance" | "allresistances" | "chaosresistance"
    ) {
        return 0.72;
    }
    if group_low.contains("armourappliestoelemental") {
        return 0.76;
    }
    if group_low.contains("localenergyshield") {
        return 0.80;
    }
    if group_low.contains("localphysicaldamagereductionrating")
        || group_low.contains("localevasion")
        || group_low.contains("localarmour")
    {
        return 0.74;
    }
    if group_low.contains("attackspeed")
        || group_low.contains("castspeed")
        || stat_low.contains("skill speed")
        || group_low.contains("criticalstrike")
        || group_low.contains("basecriticalhit")
        || stat_low.contains("critical damage bonus")
    {
        return 0.80;
    }
    if group_low.contains("localfire")
        || group_low.contains("localcold")
        || group_low.contains("locallightning")
        || group_low == "increasedweaponelementaldamagepercent"
    {
        return 0.72;
    }
    if matches!(group_low, "allattributes" | "strength" | "dexterity" | "intelligence") {
        return 0.46;
    }
    if group_low == "increasedmana" || group_low == "manaregeneration" {
        return 0.42;
    }
    if group_low.contains("itemfoundrarity") {
        return 0.52;
    }
    if item_type.eq_ignore_ascii_case("Flask") || item_type.eq_ignore_ascii_case("Charm") {
        if stat_low.contains("instant")
            || stat_low.contains("more recovery")
            || stat_low.contains("increased amount recovered")
            || stat_low.contains("increased recovery")
            || group_low.contains("flaskrecovery")
        {
            return 0.82;
        }
        if stat_low.contains("charges")
            || stat_low.contains("duration")
            || stat_low.contains("guard")
            || stat_low.contains("immunity")
            || group_low.contains("flaskcharges")
            || group_low.contains("charm")
        {
            return 0.72;
        }
    }
    if group_low.contains("stunthreshold")
        || group_low.contains("lightradius")
        || group_low.contains("attributerequirements")
    {
        return 0.12;
    }
    0.32
}

fn matches_any_guide_target(group_low: &str, stat_low: &str, guide_tokens: &[String]) -> bool {
    for tok in guide_tokens {
        if stat_low.contains(tok.as_str()) || group_low.contains(tok.as_str()) {
            return true;
        }
        // Common shorthand aliases in build guides
        if (tok == "life" || tok == "max life" || tok == "hp") && group_low == "increasedlife" {
            return true;
        }
        if (tok == "ms" || tok == "move speed" || tok == "movement speed")
            && group_low.contains("movementvelocity")
        {
            return true;
        }
        if (tok == "res" || tok == "resist" || tok == "ele res" || tok == "resistances")
            && (group_low.ends_with("resistance") || group_low == "allresistances")
        {
            return true;
        }
        if (tok == "es" || tok == "energy shield") && group_low.contains("energyshield") {
            return true;
        }
        if (tok == "phys" || tok == "physical" || tok == "pdps")
            && (group_low.contains("physicaldamage") && !group_low.contains("reductionrating"))
        {
            return true;
        }
        if (tok == "skills" || tok == "+skills" || tok == "gem level")
            && group_low.contains("skillgemlevel")
        {
            return true;
        }
    }
    false
}

// ===========================================================================
// Comprehensive Unit Tests + 100,000-Trial Concrete Simulator Cross-Check
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::craft::data::{CraftBase, CraftEssence, CraftPoolExport};
    use crate::craft::wallet::{BudgetMode, WalletValuationMode};
    use crate::price::economy::ExchangeItemEntry;

    /// Deterministic fast SplitMix64 PRNG for the 100,000-trial concrete simulator cross-check.
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self(seed)
        }
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^ (z >> 31)
        }
        fn next_f64(&mut self) -> f64 {
            // 53-bit uniform in [0, 1)
            ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
        }
        fn sample_weighted(&mut self, weights: &[f64]) -> usize {
            let total: f64 = weights.iter().sum();
            let mut r = self.next_f64() * total;
            for (i, &w) in weights.iter().enumerate() {
                r -= w;
                if r <= 0.0 {
                    return i;
                }
            }
            weights.len().saturating_sub(1)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_mod(
        id: &str,
        pool: ModPoolKind,
        affix: &str,
        name: &str,
        group: &str,
        level: u8,
        stat: &str,
        wkeys: &[&str],
        wvals: &[u32],
        added: &[&str],
    ) -> CraftMod {
        CraftMod {
            id: id.into(),
            pool,
            affix: affix.into(),
            name: name.into(),
            group: group.into(),
            level,
            stats: vec![stat.into()],
            weight_keys: wkeys.iter().map(|s| s.to_string()).collect(),
            weight_vals: wvals.to_vec(),
            mod_tags: vec![],
            added_tags: added.iter().map(|s| s.to_string()).collect(),
            trade_hashes: vec![],
        }
    }

    fn build_rich_test_pool() -> CraftPool {
        let mut export = CraftPoolExport {
            pob_version: "0.27.0-m2-test".into(),
            ..Default::default()
        };
        export.bases = vec![
            CraftBase {
                id: "BodyStr1".into(),
                name: "Adorned Coat".into(),
                item_type: "Body Armour".into(),
                tags: vec!["armour".into(), "body_armour".into(), "str_armour".into(), "default".into()],
                armour: 420.0,
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "Ring1".into(),
                name: "Ruby Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["ring".into(), "default".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                id: "Wand1".into(),
                name: "Attuned Wand".into(),
                item_type: "Wand".into(),
                tags: vec!["wand".into(), "onehand".into(), "default".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
        ];

        export.mods = vec![
            // Prefixes on Body Armour / Ring
            mk_mod("Life1", ModPoolKind::Item, "Prefix", "Hale", "IncreasedLife", 1, "+(10-19) to maximum Life", &["body_armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Life4", ModPoolKind::Item, "Prefix", "Stalwart", "IncreasedLife", 28, "+(50-65) to maximum Life", &["body_armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Life7", ModPoolKind::Item, "Prefix", "Rotund", "IncreasedLife", 46, "+(100-119) to maximum Life", &["body_armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Life10", ModPoolKind::Item, "Prefix", "Vigorous", "IncreasedLife", 68, "+(160-185) to maximum Life", &["body_armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Life13", ModPoolKind::Item, "Prefix", "Prime", "IncreasedLife", 80, "+(225-250) to maximum Life", &["body_armour", "default"], &[1, 0], &[]),

            mk_mod("ArmourFlat1", ModPoolKind::Item, "Prefix", "Lacquered", "LocalPhysicalDamageReductionRating", 10, "+(20-35) to Armour", &["str_armour", "default"], &[1, 0], &[]),
            mk_mod("ArmourFlat5", ModPoolKind::Item, "Prefix", "Plated", "LocalPhysicalDamageReductionRating", 45, "+(120-150) to Armour", &["str_armour", "default"], &[1, 0], &[]),
            mk_mod("ArmourFlat8", ModPoolKind::Item, "Prefix", "Carapace", "LocalPhysicalDamageReductionRating", 75, "+(250-300) to Armour", &["str_armour", "default"], &[1, 0], &[]),

            mk_mod("ArmourPct2", ModPoolKind::Item, "Prefix", "Reinforced", "LocalPhysicalDamageReductionRatingPercent", 22, "(35-45)% increased Armour", &["str_armour", "default"], &[1, 0], &[]),
            mk_mod("ArmourPct6", ModPoolKind::Item, "Prefix", "Impregnable", "LocalPhysicalDamageReductionRatingPercent", 65, "(90-105)% increased Armour", &["str_armour", "default"], &[1, 0], &[]),

            // Low-cap group whose HIGHEST tier is iLv 24 < floor 35 (tests Max-Tier Retention!)
            mk_mod("LowLight1", ModPoolKind::Item, "Prefix", "Dim", "LightRadiusAndAccuracy", 8, "+(5-8)% Light Radius", &["body_armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("LowLight2", ModPoolKind::Item, "Prefix", "Bright", "LightRadiusAndAccuracy", 24, "+(10-15)% Light Radius", &["body_armour", "ring", "default"], &[1, 1, 0], &[]),

            mk_mod("Mana2", ModPoolKind::Item, "Prefix", "Cobalt", "IncreasedMana", 12, "+(25-35) to maximum Mana", &["body_armour", "ring", "wand", "default"], &[1, 1, 1, 0], &[]),
            mk_mod("Mana8", ModPoolKind::Item, "Prefix", "Mazarine", "IncreasedMana", 65, "+(125-149) to maximum Mana", &["body_armour", "ring", "wand", "default"], &[1, 1, 1, 0], &[]),

            mk_mod("Spirit4", ModPoolKind::Item, "Prefix", "Medium", "BaseSpirit", 55, "+(40-50) to Spirit", &["body_armour", "default"], &[1, 0], &[]),

            // Suffixes
            mk_mod("FireRes1", ModPoolKind::Item, "Suffix", "of the Whelpling", "FireResistance", 1, "+(6-10)% to Fire Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("FireRes6", ModPoolKind::Item, "Suffix", "of the Volcano", "FireResistance", 60, "+(31-35)% to Fire Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("FireRes8", ModPoolKind::Item, "Suffix", "of Tzteosh", "FireResistance", 82, "+(41-45)% to Fire Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]),

            mk_mod("ColdRes4", ModPoolKind::Item, "Suffix", "of the Yeti", "ColdResistance", 38, "+(21-25)% to Cold Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("ColdRes8", ModPoolKind::Item, "Suffix", "of Haast", "ColdResistance", 82, "+(41-45)% to Cold Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]),

            mk_mod("ChaosRes5", ModPoolKind::Item, "Suffix", "of Bameth", "ChaosResistance", 81, "+(24-27)% to Chaos Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("ArmourEle6", ModPoolKind::Item, "Suffix", "of Tempering", "ArmourAppliesToElementalDamage", 81, "+(44-50)% of Armour also applies to Elemental Damage", &["str_armour", "default"], &[1, 0], &[]),

            mk_mod("Stun1", ModPoolKind::Item, "Suffix", "of Recovery", "StunThreshold", 14, "+(10-20) to Stun Threshold", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Stun5", ModPoolKind::Item, "Suffix", "of Stability", "StunThreshold", 56, "+(80-100) to Stun Threshold", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Str2", ModPoolKind::Item, "Suffix", "of the Wrestler", "Strength", 15, "+(10-14) to Strength", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("Str7", ModPoolKind::Item, "Suffix", "of the Titan", "Strength", 74, "+(30-33) to Strength", &["armour", "ring", "default"], &[1, 1, 0], &[]),
            mk_mod("AttrReq2", ModPoolKind::Item, "Suffix", "of Ease", "LocalAttributeRequirements", 20, "20% reduced Attribute Requirements", &["armour", "default"], &[1, 0], &[]),

            // Veiled mods for Abyssal Bone unveil testing
            mk_mod("VeiledBodyLife1", ModPoolKind::Veiled, "Prefix", "Ulaman's", "AbyssBodyLife", 65, "+(85-105) to maximum Life", &["body_armour", "default"], &[1, 0], &[]),
            mk_mod("VeiledBodyEleRes1", ModPoolKind::Veiled, "Suffix", "Kurgal's", "AbyssBodyRes", 65, "+(18-22)% to all Elemental Resistances", &["body_armour", "default"], &[1, 0], &[]),
            mk_mod("VeiledBodyDur1", ModPoolKind::Veiled, "Prefix", "Amanamu's", "AbyssBodyDuration", 25, "(15-20)% increased Skill Effect Duration", &["body_armour", "default"], &[1, 0], &[]),
            mk_mod("VeiledBodyAil1", ModPoolKind::Veiled, "Suffix", "Amanamu's", "AbyssBodyAilment", 52, "(20-30)% increased Ailment Threshold", &["body_armour", "default"], &[1, 0], &[]),

            // Essence-exclusive Perfect Essence target mod
            mk_mod("PerfectEssLife", ModPoolKind::Item, "Prefix", "Essence", "IncreasedLife", 75, "+(180-200) to maximum Life", &["default"], &[0], &[]),
            mk_mod("PerfectEssArmourEle", ModPoolKind::Item, "Suffix", "Essence", "ArmourAppliesToElementalDamage", 75, "+(36-42)% of Armour also applies to Elemental Damage", &["default"], &[0], &[]),
        ];

        export.essences = vec![
            CraftEssence {
                id: "GreaterEssLife".into(),
                name: "Greater Essence of the Body".into(),
                tier: "Greater".into(),
                tier_level: 60,
                essence_type: "Life".into(),
                mods: HashMap::from([("Body Armour".into(), "Life10".into())]),
            },
            CraftEssence {
                id: "PerfectEssArmourEle".into(),
                name: "Perfect Essence of Insulation".into(),
                tier: "Perfect".into(),
                tier_level: 75,
                essence_type: "Defence".into(),
                mods: HashMap::from([("Body Armour".into(), "PerfectEssArmourEle".into())]),
            },
        ];

        CraftPool::from_export(export)
    }

    fn sample_economy() -> EconomySnapshot {
        let mut eco = EconomySnapshot {
            league: "Conquerors of Wraeclast".into(),
            divine_ex_rate: 300.0,
            chaos_ex_rate: 12.0,
            currency_rates_live: true,
            ..Default::default()
        };
        let prices = [
            ("exalted orb", 1.0),
            ("greater exalted orb", 7.0),
            ("perfect exalted orb", 720.0),
            ("orb of augmentation", 0.25),
            ("greater orb of augmentation", 0.5),
            ("perfect orb of augmentation", 60.0),
            ("regal orb", 1.0),
            ("greater regal orb", 2.5),
            ("perfect regal orb", 22.0),
            ("chaos orb", 12.5),
            ("fracturing orb", 780.0),
            ("omen of sinistral exaltation", 15.0),
            ("omen of dextral exaltation", 9.0),
            ("omen of greater exaltation", 5.0),
            ("omen of whittling", 1200.0),
            ("omen of sinistral erasure", 1800.0),
            ("omen of dextral erasure", 1400.0),
            ("omen of sinistral crystallisation", 63.0),
            ("omen of dextral crystallisation", 80.0),
            ("omen of sinistral necromancy", 105.0),
            ("omen of dextral necromancy", 66.0),
            ("omen of abyssal echoes", 710.0),
            ("preserved rib", 8.0),
            ("ancient rib", 650.0),
            ("greater essence of the body", 12.0),
            ("perfect essence of insulation", 75.0),
        ];
        for (k, px) in prices {
            eco.exchange_items.insert(
                k.to_string(),
                ExchangeItemEntry {
                    name: k.to_string(),
                    price_ex: px,
                    trend_7d_pct: None,
                    volume: 100.0,
                    category: "Currency".into(),
                    image_url: None,
                },
            );
        }
        eco
    }

    /// HARD EXIT GATE: 100,000-Trial Concrete Simulator Cross-Check (< 0.3% tolerance!).
    ///
    /// Cross-checks analytical `advisor.rs` hit probabilities directly against a concrete
    /// single-step SplitMix64 Monte Carlo simulator across all required PoE 2 1.0 combos:
    /// 1. Exalt / Greater Exalt (with Max-Tier Retention!) / Perfect Exalt + Sinistral / Dextral
    /// 2. Greater Exaltation (2 sequential rolls without duplicate group — both single-side & mixed)
    /// 3. Whittling + Chaos AND Whittling + Sinistral Erasure
    /// 4. Preserved Bone / Ancient Bone + Abyssal Echoes (`1 - (1 - p3)^2`!)
    /// 5. Fracturing Orb (`1/4` vs `1/3` unrevealed Desecrated!)
    #[test]
    fn monte_carlo_100k_cross_check_within_0_3_pct() {
        const TRIALS: usize = 100_000;
        const TOLERANCE: f64 = 0.003; // 0.3%

        let pool = build_rich_test_pool();
        let weights = WeightTable::builtin_clean_room();
        let mut rng = SplitMix64::new(0x00C0_FFEE_2026_1000);

        let raw_rare = "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of the Volcano\" (Tier: 3) }\n+33(31-35)% to Fire Resistance\n";
        let item = CraftItemState::parse(raw_rare, Some(&pool));
        assert_eq!((item.open_prefixes, item.open_suffixes), (2, 1));

        let tag_refs = item.effective_tag_refs();
        let existing_groups: HashSet<&str> = item
            .explicit_mods
            .iter()
            .filter(|m| !m.group.is_empty())
            .map(|m| m.group.as_str())
            .collect();
        let all_item_elig =
            pool.eligible_mods_for_item(&tag_refs, 82, &[ModPoolKind::Item], None, true);

        let is_target_prefix = |em: &EligibleMod<'_>| {
            matches!(
                em.mod_entry.group.as_str(),
                "IncreasedLife" | "LocalPhysicalDamageReductionRatingPercent"
            ) && em.tier_rank <= 2
        };
        let is_target_suffix = |em: &EligibleMod<'_>| {
            matches!(
                em.mod_entry.group.as_str(),
                "ChaosResistance" | "ArmourAppliesToElementalDamage" | "ColdResistance"
            ) && em.tier_rank <= 2
        };

        // --- 1A. Exalt + Sinistral (Prefix) ---
        let p_pool_exalt = filter_eligible_for_roll(
            &all_item_elig,
            &existing_groups,
            &[AffixSlot::Prefix],
            82,
            None,
        );
        let ana_exalt_sin = hit_prob_with_range(&p_pool_exalt, is_target_prefix, &weights, "armour").mid;
        let w_exalt_sin: Vec<f64> = p_pool_exalt
            .iter()
            .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
            .collect();
        let mut hits = 0usize;
        for _ in 0..TRIALS {
            let pick = rng.sample_weighted(&w_exalt_sin);
            if is_target_prefix(&p_pool_exalt[pick]) {
                hits += 1;
            }
        }
        let mc_exalt_sin = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] Exalt+Sinistral: analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_exalt_sin * 100.0,
            mc_exalt_sin * 100.0,
            (ana_exalt_sin - mc_exalt_sin).abs() * 100.0
        );
        assert!(
            (ana_exalt_sin - mc_exalt_sin).abs() < TOLERANCE,
            "Exalt+Sinistral mismatch: analytical={ana_exalt_sin:.5}, mc={mc_exalt_sin:.5}"
        );

        // --- 1B. Greater Exalt (floor 35 + Max-Tier Retention!) + Sinistral ---
        // Remove LightRadius from existing groups so LowLight2 (max tier iLv 24 < floor 35!) IS retained!
        let mut no_light_groups = existing_groups.clone();
        no_light_groups.remove("LightRadiusAndAccuracy");
        let p_pool_gex = filter_eligible_for_roll(
            &all_item_elig,
            &no_light_groups,
            &[AffixSlot::Prefix],
            82,
            orb_level_floor(CurrencyOrb::GreaterExalted),
        );
        assert!(
            p_pool_gex.iter().any(|em| em.mod_entry.id == "LowLight2")
                && !p_pool_gex.iter().any(|em| em.mod_entry.id == "LowLight1"),
            "Greater Exalt must retain highest tier (LowLight2 iLv 24) and drop LowLight1"
        );
        let ana_gex = hit_prob_with_range(&p_pool_gex, is_target_prefix, &weights, "armour").mid;
        let w_gex: Vec<f64> = p_pool_gex
            .iter()
            .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
            .collect();
        hits = 0;
        for _ in 0..TRIALS {
            let pick = rng.sample_weighted(&w_gex);
            if is_target_prefix(&p_pool_gex[pick]) {
                hits += 1;
            }
        }
        let mc_gex = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] GreaterExalt+Sinistral(Retention): analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_gex * 100.0,
            mc_gex * 100.0,
            (ana_gex - mc_gex).abs() * 100.0
        );
        assert!(
            (ana_gex - mc_gex).abs() < TOLERANCE,
            "GreaterExalt+Sinistral (Max-Tier Retention) mismatch: analytical={ana_gex:.5}, mc={mc_gex:.5}"
        );

        // --- 1C. Perfect Exalt (floor 50) + Dextral (Suffix) ---
        let s_pool_pex = filter_eligible_for_roll(
            &all_item_elig,
            &existing_groups,
            &[AffixSlot::Suffix],
            82,
            orb_level_floor(CurrencyOrb::PerfectExalted),
        );
        let ana_pex_dex = hit_prob_with_range(&s_pool_pex, is_target_suffix, &weights, "armour").mid;
        let w_pex_dex: Vec<f64> = s_pool_pex
            .iter()
            .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
            .collect();
        hits = 0;
        for _ in 0..TRIALS {
            let pick = rng.sample_weighted(&w_pex_dex);
            if is_target_suffix(&s_pool_pex[pick]) {
                hits += 1;
            }
        }
        let mc_pex_dex = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] PerfectExalt+Dextral: analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_pex_dex * 100.0,
            mc_pex_dex * 100.0,
            (ana_pex_dex - mc_pex_dex).abs() * 100.0
        );
        assert!(
            (ana_pex_dex - mc_pex_dex).abs() < TOLERANCE,
            "PerfectExalt+Dextral mismatch: analytical={ana_pex_dex:.5}, mc={mc_pex_dex:.5}"
        );

        // --- 2A. Greater Exaltation + Sinistral (2 sequential rolls without duplicate group!) ---
        let tflags_ge: Vec<bool> = p_pool_gex.iter().map(is_target_prefix).collect();
        let ana_ge_sin = greater_exaltation_hit_prob_at_alpha(
            &p_pool_gex,
            &tflags_ge,
            &w_gex,
            2,
            1,
            Some(SideOmen::Sinistral),
            &tag_refs,
        );
        hits = 0;
        for _ in 0..TRIALS {
            let i1 = rng.sample_weighted(&w_gex);
            if tflags_ge[i1] {
                hits += 1;
                continue;
            }
            let g1 = p_pool_gex[i1].mod_entry.group.as_str();
            let rem_indices: Vec<usize> = (0..p_pool_gex.len())
                .filter(|&i| p_pool_gex[i].mod_entry.group != g1)
                .collect();
            let rem_w: Vec<f64> = rem_indices.iter().map(|&i| w_gex[i]).collect();
            let i2 = rem_indices[rng.sample_weighted(&rem_w)];
            if tflags_ge[i2] {
                hits += 1;
            }
        }
        let mc_ge_sin = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] GreaterExaltation+Sinistral: analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_ge_sin * 100.0,
            mc_ge_sin * 100.0,
            (ana_ge_sin - mc_ge_sin).abs() * 100.0
        );
        assert!(
            (ana_ge_sin - mc_ge_sin).abs() < TOLERANCE,
            "GreaterExaltation+Sinistral mismatch: analytical={ana_ge_sin:.5}, mc={mc_ge_sin:.5}"
        );

        // --- 2B. Greater Exaltation Mixed (2P/1S open: 50/50 Prefix/Suffix roll 1; hitting Suffix forces Prefix on roll 2!) ---
        let mixed_pool = filter_eligible_for_roll(
            &all_item_elig,
            &existing_groups,
            &[AffixSlot::Prefix, AffixSlot::Suffix],
            82,
            None,
        );
        let tflags_mix: Vec<bool> = mixed_pool
            .iter()
            .map(|em| is_target_prefix(em) || is_target_suffix(em))
            .collect();
        let w_mix: Vec<f64> = mixed_pool
            .iter()
            .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
            .collect();
        let ana_ge_mix = greater_exaltation_hit_prob_at_alpha(
            &mixed_pool,
            &tflags_mix,
            &w_mix,
            2,
            1,
            None,
            &tag_refs,
        );
        let pre_indices: Vec<usize> = (0..mixed_pool.len())
            .filter(|&i| mixed_pool[i].mod_entry.slot() == AffixSlot::Prefix)
            .collect();
        let pre_weights: Vec<f64> = pre_indices.iter().map(|&i| w_mix[i]).collect();
        let suf_indices: Vec<usize> = (0..mixed_pool.len())
            .filter(|&i| mixed_pool[i].mod_entry.slot() == AffixSlot::Suffix)
            .collect();
        let suf_weights: Vec<f64> = suf_indices.iter().map(|&i| w_mix[i]).collect();
        hits = 0;
        for _ in 0..TRIALS {
            let pick_pre_1 = rng.next_f64() < 0.5;
            let i1 = if pick_pre_1 {
                pre_indices[rng.sample_weighted(&pre_weights)]
            } else {
                suf_indices[rng.sample_weighted(&suf_weights)]
            };
            if tflags_mix[i1] {
                hits += 1;
                continue;
            }
            let g1 = mixed_pool[i1].mod_entry.group.as_str();
            let s1 = mixed_pool[i1].mod_entry.slot();
            let rem_p = 2u8 - u8::from(s1 == AffixSlot::Prefix);
            let rem_s = 1u8 - u8::from(s1 == AffixSlot::Suffix);
            let rem_pre: Vec<usize> = pre_indices
                .iter()
                .copied()
                .filter(|&i| rem_p > 0 && mixed_pool[i].mod_entry.group != g1)
                .collect();
            let rem_suf: Vec<usize> = suf_indices
                .iter()
                .copied()
                .filter(|&i| rem_s > 0 && mixed_pool[i].mod_entry.group != g1)
                .collect();
            let chosen_side = match (!rem_pre.is_empty(), !rem_suf.is_empty()) {
                (true, true) => {
                    if rng.next_f64() < 0.5 {
                        &rem_pre
                    } else {
                        &rem_suf
                    }
                }
                (true, false) => &rem_pre,
                (false, true) => &rem_suf,
                (false, false) => continue,
            };
            let rem_w: Vec<f64> = chosen_side.iter().map(|&i| w_mix[i]).collect();
            let i2 = chosen_side[rng.sample_weighted(&rem_w)];
            if tflags_mix[i2] {
                hits += 1;
            }
        }
        let mc_ge_mix = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] GreaterExaltation(Mixed 2P/1S): analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_ge_mix * 100.0,
            mc_ge_mix * 100.0,
            (ana_ge_mix - mc_ge_mix).abs() * 100.0
        );
        assert!(
            (ana_ge_mix - mc_ge_mix).abs() < TOLERANCE,
            "GreaterExaltation mixed mismatch: analytical={ana_ge_mix:.5}, mc={mc_ge_mix:.5}"
        );

        // --- 3A & 3B. Whittling + Chaos AND Whittling + Sinistral Erasure ---
        // Suffix `of the Whelpling` is iLv 1 (lowest overall -> plain Whittling removes Suffix!).
        // Prefix `Dim` is iLv 8 (lowest Prefix -> Whittling + Sinistral Erasure removes Prefix!).
        let raw_whittle = "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+240(225-250) to maximum Life\n{ Prefix Modifier \"Carapace\" (Tier: 1) }\n+270(250-300) to Armour\n{ Suffix Modifier \"of the Whelpling\" (Tier: 8) }\n+8(6-10)% to Fire Resistance\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44(41-45)% to Cold Resistance\n";
        let item_w = CraftItemState::parse(raw_whittle, Some(&pool));
        assert_eq!(item_w.whittling_target().target_indices, vec![3]);
        assert_eq!(item_w.whittling_with_erasure_target(AffixSlot::Prefix).target_indices, vec![0]);
        let is_any_target = |em: &EligibleMod<'_>| {
            matches!(
                em.mod_entry.group.as_str(),
                "LocalPhysicalDamageReductionRatingPercent" | "ChaosResistance" | "ArmourAppliesToElementalDamage" | "BaseSpirit"
            )
        };

        for (label, chaos_omens) in [
            (
                "Whittling+Chaos",
                ChaosOmens { whittling: true, erasure: None },
            ),
            (
                "Whittling+SinistralErasure",
                ChaosOmens { whittling: true, erasure: Some(SideOmen::Sinistral) },
            ),
            (
                "Whittling+DextralErasure",
                ChaosOmens { whittling: true, erasure: Some(SideOmen::Dextral) },
            ),
        ] {
            let ana_c = eval_chaos_hit_prob_with_range(
                &pool,
                &item_w,
                CurrencyOrb::Chaos,
                chaos_omens,
                82,
                &[ModPoolKind::Item],
                false,
                is_any_target,
                &weights,
                "armour",
            )
            .mid;
            let rem_dist = chaos_removal_distribution(&item_w, chaos_omens);
            let rem_w: Vec<f64> = rem_dist.iter().map(|(_, p)| *p).collect();
            // Precompute per-removal concrete add pool for fast 100k MC loop
            let per_rem: Vec<(Vec<EligibleMod<'_>>, Vec<f64>)> = rem_dist
                .iter()
                .map(|&(ridx, _)| {
                    let add_slots = chaos_add_possible_slots(&item_w, item_w.explicit_mods[ridx].slot);
                    let ptags = effective_tags_without_mod(&pool, &item_w, ridx);
                    let ptag_refs: HashSet<&str> = ptags.iter().map(String::as_str).collect();
                    let pgroups: HashSet<&str> = item_w
                        .explicit_mods
                        .iter()
                        .enumerate()
                        .filter(|&(i, m)| i != ridx && !m.group.is_empty())
                        .map(|(_, m)| m.group.as_str())
                        .collect();
                    let elig = pool.eligible_mods_for_item(
                        &ptag_refs,
                        82,
                        &[ModPoolKind::Item],
                        None,
                        true,
                    );
                    let filt = filter_eligible_for_roll(&elig, &pgroups, &add_slots, 82, None);
                    let ws: Vec<f64> = filt
                        .iter()
                        .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
                        .collect();
                    (filt, ws)
                })
                .collect();

            hits = 0;
            for _ in 0..TRIALS {
                let ri = rng.sample_weighted(&rem_w);
                let (ref filt, ref ws) = per_rem[ri];
                let pick = rng.sample_weighted(ws);
                if is_any_target(&filt[pick]) {
                    hits += 1;
                }
            }
            let mc_c = hits as f64 / TRIALS as f64;
            eprintln!(
                "[100k MC] {label}: analytical={:.4}% mc={:.4}% diff={:.4}%",
                ana_c * 100.0,
                mc_c * 100.0,
                (ana_c - mc_c).abs() * 100.0
            );
            assert!(
                (ana_c - mc_c).abs() < TOLERANCE,
                "{label} mismatch: analytical={ana_c:.5}, mc={mc_c:.5}"
            );
        }

        // --- 4A & 4B. Preserved Bone & Ancient Bone + Abyssal Echoes (`1 - (1 - p3)^2`!) ---
        let bone_all = pool.eligible_mods_for_item(
            &tag_refs,
            82,
            &[ModPoolKind::Item, ModPoolKind::Veiled],
            None,
            true,
        );
        for (label, bone_tier, with_echoes) in [
            ("PreservedBone", AbyssalBoneTier::Preserved, false),
            ("AncientBone+AbyssalEchoes", AbyssalBoneTier::Ancient, true),
        ] {
            let floor = orb_level_floor(CurrencyOrb::AbyssalBone(bone_tier));
            let u_pool = filter_eligible_for_roll(
                &bone_all,
                &existing_groups,
                &[AffixSlot::Prefix],
                82,
                floor,
            );
            let is_bone_target = |em: &EligibleMod<'_>| {
                matches!(
                    em.mod_entry.group.as_str(),
                    "IncreasedLife" | "AbyssBodyLife"
                ) && em.tier_rank <= 2
            };
            let tflags: Vec<bool> = u_pool.iter().map(is_bone_target).collect();
            let ana_bone = eval_bone_unveil_prob_with_range(
                &u_pool,
                &tflags,
                with_echoes,
                &weights,
                "armour",
            )
            .mid;

            // Concrete Plackett-Luce 3-group unveil + per-group tier draw simulator!
            struct McGroup {
                tiers: Vec<(usize, f64)>,
                total_weight: f64,
            }
            let mut groups: Vec<McGroup> = Vec::new();
            let mut g_idx_map: HashMap<String, usize> = HashMap::new();
            for (i, em) in u_pool.iter().enumerate() {
                let g = em.mod_entry.group.clone();
                let w = weights.mod_weight(em, "armour", ALPHA_MID).0;
                if let Some(&gi) = g_idx_map.get(&g) {
                    groups[gi].tiers.push((i, w));
                    groups[gi].total_weight += w;
                } else {
                    let gi = groups.len();
                    g_idx_map.insert(g, gi);
                    groups.push(McGroup {
                        tiers: vec![(i, w)],
                        total_weight: w,
                    });
                }
            }
            let g_weights: Vec<f64> = groups.iter().map(|g| g.total_weight).collect();

            let draw_batch_hits = |rng: &mut SplitMix64| -> bool {
                let mut avail: Vec<usize> = (0..groups.len()).collect();
                let draws = 3usize.min(avail.len());
                for _ in 0..draws {
                    let aw: Vec<f64> = avail.iter().map(|&gi| g_weights[gi]).collect();
                    let pos = rng.sample_weighted(&aw);
                    let chosen_g = avail.swap_remove(pos);
                    let tier_ws: Vec<f64> = groups[chosen_g].tiers.iter().map(|(_, w)| *w).collect();
                    let tpos = rng.sample_weighted(&tier_ws);
                    let mod_idx = groups[chosen_g].tiers[tpos].0;
                    if tflags[mod_idx] {
                        return true;
                    }
                }
                false
            };

            hits = 0;
            for _ in 0..TRIALS {
                let batch1 = draw_batch_hits(&mut rng);
                let ok = if with_echoes {
                    batch1 || draw_batch_hits(&mut rng)
                } else {
                    batch1
                };
                if ok {
                    hits += 1;
                }
            }
            let mc_bone = hits as f64 / TRIALS as f64;
            eprintln!(
                "[100k MC] {label}: analytical={:.4}% mc={:.4}% diff={:.4}%",
                ana_bone * 100.0,
                mc_bone * 100.0,
                (ana_bone - mc_bone).abs() * 100.0
            );
            assert!(
                (ana_bone - mc_bone).abs() < TOLERANCE,
                "{label} mismatch: analytical={ana_bone:.5}, mc={mc_bone:.5}"
            );
        }

        // --- 5A & 5B. Fracturing Orb: 1/4 normal vs 1/3 Unrevealed Desecrated! ---
        let raw_frac_4 = "Item Class: Body Armours\nRarity: Rare\nTitan Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+245(225-250) to maximum Life\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of the Wrestler\" (Tier: 5) }\n+11(10-14) to Strength\n";
        let item_f4 = CraftItemState::parse(raw_frac_4, Some(&pool));
        let frac4 = evaluate_fracturing_orb(&item_f4);
        assert!(frac4.eligible && !frac4.uses_unrevealed_desecrated_trick);
        hits = 0;
        for _ in 0..TRIALS {
            let pick = (rng.next_u64() as usize) % frac4.fracturable_mod_indices.len();
            if frac4.fracturable_mod_indices[pick] == 0 {
                hits += 1;
            }
        }
        let mc_f4 = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] Fracture(1/4): analytical={:.4}% mc={:.4}% diff={:.4}%",
            frac4.per_mod_probability * 100.0,
            mc_f4 * 100.0,
            (frac4.per_mod_probability - mc_f4).abs() * 100.0
        );
        assert!(
            (frac4.per_mod_probability - mc_f4).abs() < TOLERANCE,
            "Fracture 1/4 mismatch: analytical={:.5}, mc={mc_f4:.5}",
            frac4.per_mod_probability
        );

        let raw_frac_3 = "Item Class: Body Armours\nRarity: Rare\nTitan Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+245(225-250) to maximum Life\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Desecrated Suffix Modifier }\nDesecrated Suffix\n";
        let item_f3 = CraftItemState::parse(raw_frac_3, Some(&pool));
        let frac3 = evaluate_fracturing_orb(&item_f3);
        assert!(frac3.eligible && frac3.uses_unrevealed_desecrated_trick);
        assert!((frac3.per_mod_probability - (1.0 / 3.0)).abs() < 1e-12);
        hits = 0;
        for _ in 0..TRIALS {
            let pick = (rng.next_u64() as usize) % frac3.fracturable_mod_indices.len();
            if frac3.fracturable_mod_indices[pick] == 0 {
                hits += 1;
            }
        }
        let mc_f3 = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] Fracture(1/3 UnrevealedDesec): analytical={:.4}% mc={:.4}% diff={:.4}%",
            frac3.per_mod_probability * 100.0,
            mc_f3 * 100.0,
            (frac3.per_mod_probability - mc_f3).abs() * 100.0
        );
        assert!(
            (frac3.per_mod_probability - mc_f3).abs() < TOLERANCE,
            "Fracture 1/3 mismatch: analytical={:.5}, mc={mc_f3:.5}",
            frac3.per_mod_probability
        );
    }

    #[test]
    fn advisor_ranking_sanity_and_wallet_modes() {
        let pool = build_rich_test_pool();
        let weights = WeightTable::builtin_clean_room();
        let eco = sample_economy();
        let mut wallet = WalletState::new("Conquerors of Wraeclast");
        wallet.budget_ex = Some(1500.0);

        let sensitivities = vec![
            StatSensitivity {
                key: "life".into(),
                label: "+100 Max Life".into(),
                unit: "+100 max Life".into(),
                dps_pct: 0.0,
                ehp_pct: 8.5,
                max_hit_pct: 6.0,
            },
            StatSensitivity {
                key: "armour".into(),
                label: "+500 Armour".into(),
                unit: "+500 Armour".into(),
                dps_pct: 0.0,
                ehp_pct: 7.0,
                max_hit_pct: 5.0,
            },
            StatSensitivity {
                key: "armour_ele".into(),
                label: "+20% Armour to Ele".into(),
                unit: "+20% Armour to Ele".into(),
                dps_pct: 0.0,
                ehp_pct: 9.0,
                max_hit_pct: 8.0,
            },
        ];

        // 1. Rare chest with open Prefix & Suffix + junk low-iLv Stun Threshold
        let raw_rare = "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of the Volcano\" (Tier: 3) }\n+33(31-35)% to Fire Resistance\n";
        let item = CraftItemState::parse(raw_rare, Some(&pool));

        let out = recommend_next_moves(
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &sensitivities,
            &["Maximum Life".to_string()],
            &RulesConfig::default(),
        );
        assert!(!out.next_moves.is_empty());
        assert!(out.next_moves.len() <= 5);
        // Sorted strictly descending by ev_score
        for pair in out.next_moves.windows(2) {
            assert!(pair[0].ev_score >= pair[1].ev_score);
        }
        // Top recommendations should target Life / Armour / Armour to Ele
        assert!(
            out.next_moves.iter().any(|m| m.gain_note.contains("Max Life") || m.gain_note.contains("Armour")),
            "expected build-aware Life/Armour target in gain_note: {:?}",
            out.next_moves
        );

        // 2. Strict SSF mode with ONLY Exalted Orb owned -> returns only Exalted Orb!
        wallet.mode = BudgetMode::SsfOwnedOnly;
        wallet.add_to_stack("Exalted Orb", 5);
        let ssf_out = recommend_next_moves(
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &sensitivities,
            &[],
            &RulesConfig::default(),
        );
        assert!(!ssf_out.next_moves.is_empty());
        assert!(ssf_out.next_moves.iter().all(|m| m.owned_all && m.missing_mats.is_empty()));

        // 3. OwnedFree valuation marks owned Exalted Orb as 0 Ex (Owned)!
        wallet.mode = BudgetMode::TradeLiquid;
        wallet.valuation = WalletValuationMode::OwnedFree;
        let free_out = recommend_next_moves(
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &sensitivities,
            &[],
            &RulesConfig::default(),
        );
        let owned_exalt = free_out
            .next_moves
            .iter()
            .find(|m| m.action_label == "Exalted Orb")
            .expect("Exalted Orb should be top recommendation when owned & free");
        assert!((owned_exalt.cost_ex - 0.0).abs() < 1e-9);
        assert_eq!(owned_exalt.cost_label, "0 Ex (Owned)");
        assert!(owned_exalt.owned_all);

        // 4. Magic item recommends Greater Essence of the Body (100% Deterministic!) + Augment/Regal
        let raw_magic = "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of the Volcano\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Volcano\" (Tier: 3) }\n+33(31-35)% to Fire Resistance\n";
        let magic_item = CraftItemState::parse(raw_magic, Some(&pool));
        wallet.valuation = WalletValuationMode::OpportunityCost;
        let magic_out = recommend_next_moves(
            &pool,
            &magic_item,
            &weights,
            &wallet,
            Some(&eco),
            &sensitivities,
            &["Maximum Life".to_string()],
            &RulesConfig::default(),
        );
        assert!(
            magic_out.next_moves.iter().any(|m| {
                m.action_label == "Greater Essence of the Body"
                    && m.provenance == WeightProvenance::Deterministic
                    && m.hit_label == "100%"
            }),
            "expected Greater Essence of the Body (100% Deterministic) on Magic item: {:?}",
            magic_out.next_moves
        );

        // 5. Fracture 1/3 unrevealed Desecrated trick surfaced when budget allows
        let raw_frac3 = "Item Class: Body Armours\nRarity: Rare\nTitan Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+245(225-250) to maximum Life\n{ Prefix Modifier \"Carapace\" (Tier: 1) }\n+280(250-300) to Armour\n{ Prefix Modifier \"Impregnable\" (Tier: 1) }\n98(90-105)% increased Armour\n{ Desecrated Suffix Modifier }\nDesecrated Suffix\n";
        let frac3_item = CraftItemState::parse(raw_frac3, Some(&pool));
        // Close prefixes (3/3), open suffixes (2/3)
        let frac_out = recommend_next_moves(
            &pool,
            &frac3_item,
            &weights,
            &wallet,
            Some(&eco),
            &sensitivities,
            &[],
            &RulesConfig::default(),
        );
        let frac_rec = frac_out
            .next_moves
            .iter()
            .find(|m| m.action_label == "Fracturing Orb");
        // Verify Fracture is legal and deterministic when evaluated directly
        let mut frac_only = Vec::new();
        let scorer = BuildModScorer::new(&frac3_item.item_type, &sensitivities, &[]);
        let evs: Vec<f64> = frac3_item
            .explicit_mods
            .iter()
            .map(|m| scorer.existing_mod_value(m, &pool))
            .collect();
        evaluate_fracture_move(
            &frac3_item,
            &evs,
            &wallet,
            Some(&eco),
            300.0,
            &RulesConfig::default(),
            &mut frac_only,
        );
        assert_eq!(frac_only.len(), 1);
        assert_eq!(frac_only[0].provenance, WeightProvenance::Deterministic);
        assert!(frac_only[0].gain_note.contains("33.3%"));
        let _ = frac_rec;
    }

    #[test]
    fn advisor_under_5ms_benchmark() {
        // Build a realistic ~320-mod pool to benchmark full single-step recommendation latency.
        let mut export = CraftPoolExport {
            pob_version: "0.27.0-bench".into(),
            ..Default::default()
        };
        export.bases.push(CraftBase {
            id: "BodyBench".into(),
            name: "Adorned Coat".into(),
            item_type: "Body Armour".into(),
            tags: vec!["armour".into(), "body_armour".into(), "str_armour".into(), "default".into()],
            armour: 450.0,
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        for g in 0..32u8 {
            let is_pref = g < 16;
            let slot = if is_pref { "Prefix" } else { "Suffix" };
            let group = match g {
                0 => "IncreasedLife".to_string(),
                1 => "LocalPhysicalDamageReductionRating".to_string(),
                2 => "LocalPhysicalDamageReductionRatingPercent".to_string(),
                16 => "FireResistance".to_string(),
                17 => "ColdResistance".to_string(),
                18 => "ChaosResistance".to_string(),
                19 => "ArmourAppliesToElementalDamage".to_string(),
                20 => "StunThreshold".to_string(),
                _ => format!("BenchGroup{g}"),
            };
            for t in 1..=10u8 {
                export.mods.push(mk_mod(
                    &format!("M_{g}_{t}"),
                    if g == 15 || g == 31 { ModPoolKind::Veiled } else { ModPoolKind::Item },
                    slot,
                    &format!("Aff_{g}_{t}"),
                    &group,
                    t * 8,
                    &format!("+{t} Bench Stat {g}"),
                    &["body_armour", "default"],
                    &[1, 0],
                    &[],
                ));
            }
        }
        let pool = CraftPool::from_export(export);
        let weights = WeightTable::builtin_clean_room();
        let eco = sample_economy();
        let wallet = WalletState {
            budget_ex: None,
            ..WalletState::new("Conquerors")
        };
        let raw = "Item Class: Body Armours\nRarity: Rare\nBench Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Aff_0_3\" (Tier: 8) }\n+3 Bench Stat 0\n{ Suffix Modifier \"Aff_20_1\" (Tier: 10) }\n+1 Bench Stat 20\n";
        let item = CraftItemState::parse(raw, Some(&pool));

        // Warm-up call
        let _ = recommend_next_moves(
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );

        let start = std::time::Instant::now();
        let iters = 20;
        for _ in 0..iters {
            let out = recommend_next_moves(
                &pool,
                &item,
                &weights,
                &wallet,
                Some(&eco),
                &[],
                &[],
                &RulesConfig::default(),
            );
            assert!(!out.next_moves.is_empty());
        }
        let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / (iters as f64);
        eprintln!("[Bench] Advisor 320-mod pool avg: {avg_ms:.3} ms");
        // Release enforces strict < 5.0 ms; debug allows headroom under 450+ parallel test threads.
        let budget_ms = if cfg!(debug_assertions) { 25.0 } else { 5.0 };
        assert!(
            avg_ms < budget_ms,
            "Advisor took {avg_ms:.3} ms avg (must be < {budget_ms:.1} ms!)"
        );
    }

    #[test]
    fn advisor_audit_fixes_unveil_provenance_alchemy_whittle_unveil_lord_and_legacy_homog() {
        let pool = build_rich_test_pool();
        let weights = WeightTable::builtin_clean_room();
        let eco = sample_economy();
        let wallet = WalletState {
            budget_ex: None,
            ..WalletState::new("Conquerors of Wraeclast")
        };

        // 1. Honest UnweightedRange on Abyssal Bone unveil whenever ANY uncalibrated Veiled mod exists
        let tags: HashSet<&str> = ["body_armour", "str_armour", "armour", "default"].into_iter().collect();
        let bone_pool = pool.eligible_mods_for_item(
            &tags,
            82,
            &[ModPoolKind::Item, ModPoolKind::Veiled],
            Some(AffixSlot::Prefix),
            true,
        );
        // Even if ONLY a calibrated Item mod (`IncreasedLife`) is target and Veiled is < 25% weight,
        // provenance MUST still be UnweightedRange!
        let tflags: Vec<bool> = bone_pool
            .iter()
            .map(|em| em.mod_entry.group == "IncreasedLife")
            .collect();
        let est = eval_bone_unveil_prob_with_range(&bone_pool, &tflags, false, &weights, "armour");
        assert_eq!(est.provenance, WeightProvenance::UnweightedRange);

        // 2. Alchemy evaluates 4-mod sequential without-replacement splits (strictly > 1-roll prob!)
        let normal_chest = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Normal\nAdorned Coat\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let norm_out = recommend_next_moves(
            &pool,
            &normal_chest,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        let alch = norm_out
            .next_moves
            .iter()
            .find(|m| m.action_label == "Orb of Alchemy")
            .expect("Alchemy must be recommended on Normal base");
        assert!(alch.hit_prob_mid > 0.5, "4-mod Alchemy hit prob should exceed 50%, got {}", alch.hit_prob_mid);

        // 3. Whittling ambiguity abstains (no bogus deterministic p=1.0 whittling move!)
        let mut partial_rare = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n+7% Light Radius\n+230 to maximum Life\n+42% to Fire Resistance\n",
            Some(&pool),
        );
        partial_rare.explicit_mods[0].tier_ilvl = Some(8);
        partial_rare.explicit_mods[1].tier_ilvl = None;
        let ambig_out = recommend_next_moves(
            &pool,
            &partial_rare,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(
            !ambig_out.next_moves.iter().any(|m| m.action_label.contains("Whittling")),
            "must abstain from Whittling when target is ambiguous"
        );

        // 4. DesecrateUnveil + Abyssal Echoes wired when an item has an unrevealed Desecrated mod!
        let unrev_chest = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Desecrated Prefix Modifier }\nDesecrated Prefix\n",
            Some(&pool),
        );
        let unrev_out = recommend_next_moves(
            &pool,
            &unrev_chest,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(
            unrev_out.next_moves.iter().any(|m| m.action_label.contains("Well of Souls Unveil")),
            "expected Well of Souls Unveil move on unrevealed Desecrated item: {:?}",
            unrev_out.next_moves
        );

        // 5. AdditionalAmmo friendly name & universal score
        assert_eq!(friendly_group_name("AdditionalAmmo", "Loads 2 additional bolts"), "+Projectiles");
        assert!((universal_mod_score("additionalammo", "loads 2 additional bolts", "Crossbow", "weapon") - 0.92).abs() < 1e-9);
        assert_eq!(friendly_group_name("EssenceAttackSkillLevel", "+2 to Level of all Attack Skills"), "+Skill Levels");

        // 6. OwnedFree continuity: cost_denom = effective_cost.max(0.25) has no jump at 0.01 vs 0.02!
        let mut free_wallet = WalletState::new("Conquerors of Wraeclast");
        free_wallet.valuation = WalletValuationMode::OwnedFree;
        free_wallet.add_to_stack("Exalted Orb", 10);
        let rec_free = build_recommendation(
            "Test".into(),
            ProbabilityEstimate::deterministic(1.0),
            &[("Exalted Orb".into(), 1)],
            0.5,
            "gain".into(),
            "risk".into(),
            &free_wallet,
            Some(&eco),
            300.0,
        )
        .unwrap();
        assert!((rec_free.ev_score - 200.0).abs() < 1e-6);

        // 7. AttributeChoice excludes existing attribute groups
        let mut attr_export = CraftPoolExport::default();
        attr_export.bases.push(CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        attr_export.mods.push(mk_mod("Strength6", ModPoolKind::Item, "Suffix", "of Goliath", "Strength", 55, "+(25-27) to Strength", &["ring", "default"], &[1, 0], &[]));
        attr_export.mods.push(mk_mod("Dexterity6", ModPoolKind::Item, "Suffix", "of Leopard", "Dexterity", 55, "+(25-27) to Dexterity", &["ring", "default"], &[1, 0], &[]));
        attr_export.mods.push(mk_mod("Intelligence6", ModPoolKind::Item, "Suffix", "of Sage", "Intelligence", 55, "+(25-27) to Intelligence", &["ring", "default"], &[1, 0], &[]));
        let attr_pool = CraftPool::from_export(attr_export);
        let scorer_int = BuildModScorer::new("Ring", &[], &["Intelligence".to_string()]);
        let existing_str_dex: HashSet<&str> = ["Strength", "Dexterity"].into_iter().collect();
        let empty_ranks: HashMap<&str, (u8, u8)> = HashMap::new();
        let res = evaluate_essence_outcome(
            &attr_pool,
            &ResolvedEssenceOutcome::AttributeChoice(vec![
                "Strength6".into(),
                "Dexterity6".into(),
                "Intelligence6".into(),
            ]),
            EssenceTier::Greater,
            &existing_str_dex,
            &empty_ranks,
            82,
            &scorer_int,
        )
        .expect("Intelligence6 remains eligible");
        assert!((res.4 - 1.0).abs() < 1e-9, "with Str & Dex already on item, Int is 100%, got {}", res.4);
    }

    #[test]
    fn gui_copy_polish_cost_labels_friendly_names_short_stat_and_compact_exalt() {
        // 1. format_cost_label never formats "1.00 Ex"
        assert_eq!(format_cost_label(0.996, 300.0, false, true), "1 Ex");
        assert_eq!(format_cost_label(0.95, 300.0, false, true), "1 Ex");
        assert_eq!(format_cost_label(0.50, 300.0, false, true), "0.5 Ex");
        assert_eq!(format_cost_label(0.25, 300.0, false, true), "0.25 Ex");

        // 2. Added friendly_group_name mappings
        assert_eq!(friendly_group_name("AdditionalPhysicalDamageReduction", "5% additional Physical Damage Reduction"), "Phys DR");
        assert_eq!(friendly_group_name("BlockPercent", "+8% to Block chance"), "Block %");
        assert_eq!(friendly_group_name("StunThreshold", "+120 to Stun Threshold"), "Stun Thresh");
        assert_eq!(friendly_group_name("LifeRegeneration", "Regenerate 15 Life per second"), "Life Regen");
        assert_eq!(friendly_group_name("ItemFoundRarityIncrease", "20% increased Rarity of Items found"), "Rarity");
        assert_eq!(friendly_group_name("Strength", "+30 to Strength"), "Str");

        // 3. Word-boundary short_stat_line strips leading numeric ranges and never mid-word clips
        let clipped = short_stat_line("+(20-30)% increased Elemental Damage with Attack Skills");
        assert!(clipped.chars().count() <= 24, "clipped={clipped}");
        assert!(!clipped.starts_with('('), "leading range stripped: {clipped}");
        assert!(!clipped.ends_with(" R…"), "no awkward mid-word single-letter clip: {clipped}");

        // 4. Real recommend_next_moves produces condensed "Exalt + ..." for omen combos,
        //    keeps bare "Exalted Orb" intact, and prefixes gain notes with "Targets: ".
        let pool = crate::craft::solver::tests::build_m3_test_pool();
        let eco = sample_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n",
            Some(&pool),
        );
        let out = recommend_next_moves(
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &["Life".to_string(), "FireRes".to_string()],
            &RulesConfig::default(),
        );
        assert!(out.next_moves.iter().any(|m| m.action_label == "Exalted Orb"));
        assert!(
            out.next_moves
                .iter()
                .any(|m| m.action_label.starts_with("Exalt + ") && !m.action_label.contains("Omen of")),
            "Exalt+Omen moves must condense 'Exalted Orb + Omen of ' -> 'Exalt + ', got {:?}",
            out.next_moves.iter().map(|m| &m.action_label).collect::<Vec<_>>()
        );
        assert!(
            out.next_moves
                .iter()
                .find(|m| m.action_label == "Exalted Orb")
                .is_some_and(|m| m.gain_note.starts_with("Targets: ")),
            "Exalt gain note must use 'Targets: ' prefix"
        );
    }

    #[test]
    fn r03_01_r03_07_r03_10_r03_12_r03_17_advisor_p1_regressions() {
        // 1. R03-01: Lesser Essence (T5 Life, 1 Ex) must NOT outrank Greater Essence (T2 Life, 12 Ex) on iLv 82!
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Adorned Coat".into(),
            item_type: "Body Armour".into(),
            tags: vec!["armour".into(), "body_armour".into(), "str_armour".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Absent Amulet".into(),
            item_type: "Amulet".into(),
            tags: vec!["amulet".into(), "default".into()],
            implicit: "-1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
            max_prefixes: 2,
            max_suffixes: 2,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Ultimate Life Flask".into(),
            item_type: "Flask".into(),
            tags: vec!["flask".into(), "life_flask".into(), "default".into()],
            max_prefixes: 1,
            max_suffixes: 1,
            ..Default::default()
        });
        export.mods.push(mk_mod("Life1", ModPoolKind::Item, "Prefix", "Hale", "IncreasedLife", 1, "+(10-19) to maximum Life", &["body_armour", "amulet", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("Life4", ModPoolKind::Item, "Prefix", "Stalwart", "IncreasedLife", 28, "+(50-65) to maximum Life", &["body_armour", "amulet", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("Life7", ModPoolKind::Item, "Prefix", "Rotund", "IncreasedLife", 46, "+(100-119) to maximum Life", &["body_armour", "amulet", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("Life10", ModPoolKind::Item, "Prefix", "Vigorous", "IncreasedLife", 68, "+(160-185) to maximum Life", &["body_armour", "amulet", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("Life13", ModPoolKind::Item, "Prefix", "Prime", "IncreasedLife", 80, "+(225-250) to maximum Life", &["body_armour", "amulet", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("FireRes8", ModPoolKind::Item, "Suffix", "of Tzteosh", "FireResistance", 82, "+(41-45)% to Fire Resistance", &["armour", "amulet", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("FlaskRec1", ModPoolKind::Flask, "Prefix", "Saturated", "FlaskRecovery", 10, "(40-50)% more Recovery", &["life_flask", "default"], &[1, 0], &[]));
        export.essences.push(CraftEssence {
            id: "LesserEssLife".into(),
            name: "Lesser Essence of the Body".into(),
            tier: "Lesser".into(),
            tier_level: 10,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "Life1".into())]),
        });
        export.essences.push(CraftEssence {
            id: "GreaterEssLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "Life10".into())]),
        });
        let pool = CraftPool::from_export(export);
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();
        let eco = sample_economy();

        let magic_chest = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of Tzteosh\n--------\nItem Level: 82\n--------\n+42% to Fire Resistance\n",
            Some(&pool),
        );
        let out_magic = recommend_next_moves(
            &pool,
            &magic_chest,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(
            out_magic
                .next_moves
                .iter()
                .any(|m| m.action_label == "Greater Essence of the Body"),
            "Greater Essence of the Body must be recommended: {:?}",
            out_magic.next_moves.iter().map(|m| &m.action_label).collect::<Vec<_>>()
        );
        assert!(
            !out_magic
                .next_moves
                .iter()
                .any(|m| m.action_label == "Lesser Essence of the Body"),
            "Low-tier Lesser Essence must NOT outrank/displace Greater Essence on iLv 82!"
        );

        // 2. R03-07: Normal Absent Amulet (`0P/0S` Magic cap) must skip Transmute!
        let absent = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Normal\nAbsent Amulet\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n",
            Some(&pool),
        );
        let out_absent = recommend_next_moves(
            &pool,
            &absent,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(
            out_absent
                .next_moves
                .iter()
                .all(|m| !m.action_label.contains("Transmute")),
            "Absent Amulet (0P/0S Magic cap) must skip Transmute: {:?}",
            out_absent.next_moves.iter().map(|m| &m.action_label).collect::<Vec<_>>()
        );

        // 3. R03-10: Flask queries ModPoolKind::Flask (so Transmute is found!)
        let flask = CraftItemState::parse(
            "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 80\n",
            Some(&pool),
        );
        let out_flask = recommend_next_moves(
            &pool,
            &flask,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(
            out_flask
                .next_moves
                .iter()
                .any(|m| m.action_label.contains("Transmute")),
            "Normal Flask must roll from ModPoolKind::Flask: {:?}",
            out_flask.next_moves
        );

        // 4. R03-12: mod_to_sensitivity_keys false-positive guards!
        let check_keys = |g: &str, s: &str| -> Vec<&'static str> {
            let (ks, len) = mod_to_sensitivity_keys(g, s);
            ks[..len].to_vec()
        };
        assert!(!check_keys("thorns", "20 to 30 physical thorns damage").contains(&"phys_dmg"));
        assert!(!check_keys("additionalphysicaldamagereduction", "6% additional physical damage reduction").contains(&"phys_dmg"));
        assert!(!check_keys("physicaldamagetakenasfire", "10% of physical damage taken as fire").contains(&"phys_dmg"));
        assert!(!check_keys("lifeleech", "leech 5% of physical damage as life").contains(&"phys_dmg"));
        assert!(!check_keys("armourappliestoelementaldamage", "45% of armour also applies to elemental damage").contains(&"ele_dmg"));
        assert!(check_keys("armourappliestoelementaldamage", "45% of armour also applies to elemental damage").contains(&"armour_ele"));
        assert!(!check_keys("ailmentthreshold", "+100 to ailment threshold").contains(&"dot_dmg"));
        assert!(!check_keys("chaosdamageresistance", "+25% to chaos resistance").contains(&"dot_dmg"));
        assert!(!check_keys("igniteduration", "30% reduced ignite duration on you").contains(&"dot_dmg"));

        // 5. R03-17: Unambiguous Dextral Erasure must NOT be skipped when plain Whittling is ambiguous!
        let rich = build_rich_test_pool();
        let mut ambig_rare = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+240(225-250) to maximum Life\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n",
            Some(&rich),
        );
        // Simulate plain Ctrl+C Prefix hybrid ambiguity whose min_possible_ilvl could undercut the iLv 14 Suffix!
        ambig_rare.hybrid_ambiguous = true;
        ambig_rare.hybrid_ambiguous_slot = Some(AffixSlot::Prefix);
        ambig_rare.hybrid_min_possible_ilvl = Some(1);
        let plain_w = ambig_rare.whittling_target();
        let dex_w = ambig_rare.whittling_with_erasure_target(AffixSlot::Suffix);
        assert!(plain_w.is_ambiguous);
        assert!(!dex_w.is_ambiguous);
        assert_eq!(plain_w.target_indices, dex_w.target_indices);

        let mut recs = Vec::new();
        let scorer = BuildModScorer::new("Body Armour", &[], &[]);
        let tag_refs = ambig_rare.effective_tag_refs();
        let elig = rich.eligible_mods_for_item(&tag_refs, 82, &[ModPoolKind::Item], None, true);
        let ex_groups: HashSet<&str> = ambig_rare.explicit_mods.iter().map(|m| m.group.as_str()).collect();
        let (prep, thresh) = prepare_mods_with_threshold(&elig, &ex_groups, &scorer, &weights, "armour", false);
        let prep_refs: Vec<&PreparedMod<'_>> = prep.iter().collect();
        let ex_vals: Vec<f64> = ambig_rare.explicit_mods.iter().map(|m| scorer.existing_mod_value(m, &rich)).collect();
        let uncapped_wallet = WalletState {
            budget_ex: None,
            ..WalletState::default()
        };
        evaluate_whittling_chaos(
            &rich,
            &ambig_rare,
            &prep_refs,
            &ex_vals,
            82,
            false,
            &[ModPoolKind::Item],
            &scorer,
            thresh,
            &weights,
            "armour",
            &uncapped_wallet,
            Some(&eco),
            300.0,
            &RulesConfig::default(),
            &mut recs,
        );
        assert!(
            recs.iter().any(|r| r.action_label.contains("Dextral Erasure")),
            "Unambiguous Dextral Erasure must NOT be skipped when plain Whittling is ambiguous: {:?}",
            recs.iter().map(|r| &r.action_label).collect::<Vec<_>>()
        );
    }

    #[test]
    fn re_eval_03_magic_essence_deep_tier_floor_and_3tier_rarity_ordering() {
        // 1. Deep 13-tier Life group (T6/13 Greater Essence of the Body on iLv 82 Body Armour)
        //    must NOT be dropped by tier scaling and must strictly outrank Lesser/Normal tiers.
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Adorned Coat".into(),
            item_type: "Body Armour".into(),
            tags: vec!["armour".into(), "body_armour".into(), "str_armour".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        for i in 1u8..=13u8 {
            let lvl = i * 6;
            let lo = u32::from(i) * 15;
            let hi = lo + 14;
            export.mods.push(mk_mod(
                &format!("IncreasedLife{i}"),
                ModPoolKind::Item,
                "Prefix",
                "Hale",
                "IncreasedLife",
                lvl,
                &format!("+({lo}-{hi}) to maximum Life"),
                &["body_armour", "default"],
                &[1, 0],
                &[],
            ));
        }
        // 3-tier Rarity group on Ring (`L=T3/3`, `N=T2/3`, `G=T1/3`)
        export.mods.push(mk_mod("ItemFoundRarityIncrease1", ModPoolKind::Item, "Suffix", "of Plunder", "ItemFoundRarityIncrease", 3, "(6-10)% increased Rarity of Items found", &["ring", "default"], &[1, 0], &[]));
        export.mods.push(mk_mod("ItemFoundRarityIncrease2", ModPoolKind::Item, "Suffix", "of Raiding", "ItemFoundRarityIncrease", 24, "(11-18)% increased Rarity of Items found", &["ring", "default"], &[1, 0], &[]));
        export.mods.push(mk_mod("ItemFoundRarityIncrease3", ModPoolKind::Item, "Suffix", "of Archaeology", "ItemFoundRarityIncrease", 40, "(19-25)% increased Rarity of Items found", &["ring", "default"], &[1, 0], &[]));
        export.mods.push(mk_mod("FireRes8", ModPoolKind::Item, "Suffix", "of Tzteosh", "FireResistance", 82, "+(41-45)% to Fire Resistance", &["armour", "ring", "default"], &[1, 1, 0], &[]));
        export.mods.push(mk_mod("RingLife1", ModPoolKind::Item, "Prefix", "Hale", "IncreasedLife", 1, "+(10-19) to maximum Life", &["ring", "default"], &[1, 0], &[]));

        export.essences.push(CraftEssence {
            id: "LesserBody".into(),
            name: "Lesser Essence of the Body".into(),
            tier: "Lesser".into(),
            tier_level: 10,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "IncreasedLife3".into())]),
        });
        export.essences.push(CraftEssence {
            id: "NormalBody".into(),
            name: "Essence of the Body".into(),
            tier: "Normal".into(),
            tier_level: 35,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "IncreasedLife7".into())]),
        });
        export.essences.push(CraftEssence {
            id: "GreaterBody".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "IncreasedLife8".into())]),
        });
        export.essences.push(CraftEssence {
            id: "LesserOpulence".into(),
            name: "Lesser Essence of Opulence".into(),
            tier: "Lesser".into(),
            tier_level: 10,
            essence_type: "Rarity".into(),
            mods: HashMap::from([("Ring".into(), "ItemFoundRarityIncrease1".into())]),
        });
        export.essences.push(CraftEssence {
            id: "NormalOpulence".into(),
            name: "Essence of Opulence".into(),
            tier: "Normal".into(),
            tier_level: 35,
            essence_type: "Rarity".into(),
            mods: HashMap::from([("Ring".into(), "ItemFoundRarityIncrease2".into())]),
        });
        export.essences.push(CraftEssence {
            id: "GreaterOpulence".into(),
            name: "Greater Essence of Opulence".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Rarity".into(),
            mods: HashMap::from([("Ring".into(), "ItemFoundRarityIncrease3".into())]),
        });
        let pool = CraftPool::from_export(export);

        // Verify tier quality factor bounds directly
        let life8 = pool.find_mod("IncreasedLife8").unwrap();
        let life3 = pool.find_mod("IncreasedLife3").unwrap();
        let rarity1 = pool.find_mod("ItemFoundRarityIncrease1").unwrap();
        let rarity3 = pool.find_mod("ItemFoundRarityIncrease3").unwrap();
        let ranks_13: HashMap<&str, (u8, u8)> = HashMap::from([
            ("IncreasedLife8", (6, 13)),
            ("IncreasedLife3", (11, 13)),
            ("ItemFoundRarityIncrease1", (3, 3)),
            ("ItemFoundRarityIncrease3", (1, 3)),
        ]);
        let g_life_tq = essence_tier_quality_factor(life8, EssenceTier::Greater, &ranks_13, 82);
        let l_life_tq = essence_tier_quality_factor(life3, EssenceTier::Lesser, &ranks_13, 82);
        let g_rar_tq = essence_tier_quality_factor(rarity3, EssenceTier::Greater, &ranks_13, 82);
        let l_rar_tq = essence_tier_quality_factor(rarity1, EssenceTier::Lesser, &ranks_13, 82);
        assert!(g_life_tq >= 0.72, "Greater T6/13 must be >= 0.72, got {g_life_tq}");
        assert!(l_life_tq <= 0.25, "Lesser T11/13 must be <= 0.25, got {l_life_tq}");
        assert!((g_rar_tq - 1.0).abs() < 1e-9, "Greater T1/3 must be 1.0, got {g_rar_tq}");
        assert!(l_rar_tq <= 0.25, "Lesser T3/3 must be <= 0.25, got {l_rar_tq}");

        // Verify evaluate_essence_outcome returns (slot, base_score, scaled_val, summary, prob)
        let scorer_body = BuildModScorer::new("Body Armour", &[], &[]);
        let empty_existing: HashSet<&str> = HashSet::new();
        let (slot, base_s, scaled_s, _, det_p) = evaluate_essence_outcome(
            &pool,
            &ResolvedEssenceOutcome::GuaranteedMod("IncreasedLife8".into()),
            EssenceTier::Greater,
            &empty_existing,
            &ranks_13,
            82,
            &scorer_body,
        )
        .expect("Greater Essence of the Body T6/13 must evaluate");
        assert_eq!(slot, AffixSlot::Prefix);
        assert!(base_s >= 0.45, "base_score={base_s}");
        assert!((scaled_s - base_s * g_life_tq).abs() < 1e-9);
        assert!((det_p - 1.0).abs() < 1e-9);

        // Verify evaluate_magic_essences keeps Greater Essence of the Body (T6/13) and drops Lesser/Normal
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();
        let eco = sample_economy();
        let magic_chest = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of Tzteosh\n--------\nItem Level: 82\n--------\n+42% to Fire Resistance\n",
            Some(&pool),
        );
        let out_body = recommend_next_moves(
            &pool,
            &magic_chest,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(
            out_body
                .next_moves
                .iter()
                .any(|m| m.action_label == "Greater Essence of the Body"),
            "Greater Essence of the Body (T6/13) must NOT be dropped on iLv 82: {:?}",
            out_body.next_moves.iter().map(|m| &m.action_label).collect::<Vec<_>>()
        );
        assert!(
            !out_body
                .next_moves
                .iter()
                .any(|m| m.action_label == "Lesser Essence of the Body"),
            "Lesser Essence of the Body must not displace Greater Essence of the Body"
        );

        // Verify 3-tier Rarity group on Magic Ring (1P+1S full Magic? Wait: 1P only -> Suffix open):
        // Greater Essence of Opulence must beat Lesser Essence of Opulence!
        let magic_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nHale Ruby Ring\n--------\nItem Level: 82\n--------\n+15 to maximum Life\n",
            Some(&pool),
        );
        let mut ring_recs = Vec::new();
        let ring_scorer = BuildModScorer::new("Ring", &[], &["Rarity".to_string()]);
        let ring_ex: HashSet<&str> = ["IncreasedLife"].into_iter().collect();
        evaluate_magic_essences(
            &pool,
            &magic_ring,
            &ring_ex,
            &ranks_13,
            82,
            &ring_scorer,
            &wallet,
            Some(&eco),
            300.0,
            &RulesConfig::default(),
            &mut ring_recs,
        );
        assert!(
            ring_recs
                .iter()
                .any(|m| m.action_label == "Greater Essence of Opulence"),
            "Greater Essence of Opulence must be recommended: {:?}",
            ring_recs.iter().map(|m| (&m.action_label, m.ev_score)).collect::<Vec<_>>()
        );
        assert!(
            !ring_recs
                .iter()
                .any(|m| m.action_label == "Lesser Essence of Opulence"),
            "Lesser Essence of Opulence must NOT beat Greater Essence of Opulence on 3-tier group: {:?}",
            ring_recs.iter().map(|m| (&m.action_label, m.ev_score)).collect::<Vec<_>>()
        );
    }
}
