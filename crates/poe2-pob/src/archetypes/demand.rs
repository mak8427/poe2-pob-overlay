//! Cross-build item demand matching and universal slot affix-combo synthesis.

use super::atlas::{
    DEF_ARMOUR, DEF_CI, DEF_ES, DEF_LIFE, DemandAffixKey, DenseAffixTable, IndexedArchetype,
    SynthCombo, defense_layer_bit, universal_category_slot,
};
use super::{
    BuildArchetype, BuildArchetypeAtlas, ItemArchetypeDemand, ItemDemandFeatures, ItemDemandReport,
    ParsedDemandItem,
};
use poe2_core::text::round2;
use std::collections::HashMap;

impl BuildArchetypeAtlas {
    // -------------------------------------------------------------------------
    // 2. Cross-Build Item Demand & Affix-Combo Synergy Detection
    // -------------------------------------------------------------------------

    /// Convenience wrapper: parses raw PoE 2 clipboard text and scores cross-build demand.
    pub fn match_clipboard_item(&self, raw_clipboard: &str) -> ItemDemandReport {
        let parsed = ParsedDemandItem::from_clipboard(raw_clipboard);
        self.match_item_to_archetypes(&parsed)
    }

    /// Matches any parsed rare/magic/unique/jewel item against all 35 meta archetypes,
    /// returning ranked cross-build demand and compact v0.6 pricing demand features.
    pub fn match_item_to_archetypes(&self, item: &ParsedDemandItem) -> ItemDemandReport {
        let index = self.embedded_index();
        let mut extracted: Vec<(String, f64)> = item
            .affixes
            .iter()
            .filter(|(_, v)| **v >= 0.15)
            .map(|(k, v)| (k.clone(), round2(*v)))
            .collect();
        extracted.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut matches: Vec<ItemArchetypeDemand> = Vec::new();
        let mut total_meta_demand = 0.0f64;
        let mut top_fit = 0.0f64;
        let mut strong_count = 0usize;
        let mut enabler_peak = 0.0f64;
        let mut clear_demand = 0.0f64;
        let mut boss_demand = 0.0f64;
        let mut defense_demand = 0.0f64;

        let mut record_match = |arch: &BuildArchetype,
                                fit: f64,
                                role: String,
                                matched_af: Vec<String>,
                                missing_af: Vec<String>| {
            let share_frac = (arch.meta_share_pct / 100.0).clamp(0.0, 1.0);
            total_meta_demand += fit * share_frac;
            top_fit = top_fit.max(fit);
            if fit >= 0.50 {
                strong_count += 1;
            }
            match role.as_str() {
                "enabler" => {
                    enabler_peak = enabler_peak.max(fit);
                    boss_demand += fit * share_frac * 0.5;
                    clear_demand += fit * share_frac * 0.5;
                }
                "clear" => clear_demand += fit * share_frac,
                "boss" => boss_demand += fit * share_frac,
                "defense" => defense_demand += fit * share_frac,
                _ => {}
            }

            matches.push(ItemArchetypeDemand {
                archetype_id: arch.id.clone(),
                archetype_name: arch.name.clone(),
                ascendancy: arch.ascendancy.clone(),
                meta_share_pct: arch.meta_share_pct,
                fit_score: round2(fit),
                role,
                matched_affixes: matched_af,
                missing_affixes: missing_af,
            });
        };

        if item.is_unique {
            let item_name_low = item.item_name.trim().to_ascii_lowercase();
            if let Some(ix) = index {
                if let Some(arch_indices) = ix.unique_to_archs.get(&item_name_low) {
                    for &ai in arch_indices {
                        let arch = &self.archetypes[ai];
                        record_match(
                            arch,
                            0.95,
                            "enabler".to_string(),
                            vec![format!("Unique: {}", item.item_name)],
                            Vec::new(),
                        );
                    }
                }
            } else {
                for arch in &self.archetypes {
                    if arch
                        .key_uniques
                        .iter()
                        .any(|u| u.eq_ignore_ascii_case(&item_name_low))
                    {
                        record_match(
                            arch,
                            0.95,
                            "enabler".to_string(),
                            vec![format!("Unique: {}", item.item_name)],
                            Vec::new(),
                        );
                    }
                }
            }
        } else if !item.category.is_empty() {
            let dense = DenseAffixTable::from_map(&item.affixes);
            let is_armour_base = matches!(
                item.category.as_str(),
                "armour.chest" | "armour.helmet" | "armour.boots" | "armour.gloves"
            );
            let item_def = if is_armour_base {
                (
                    dense.get_exact(DemandAffixKey::Es),
                    dense.get_exact(DemandAffixKey::Armour),
                    dense.get_exact(DemandAffixKey::Evasion),
                    dense.get_exact(DemandAffixKey::Life),
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            let univ_slot = universal_category_slot(&item.category);
            let item_ms = if item.category == "armour.boots" {
                dense.lookup(DemandAffixKey::Ms)
            } else {
                1.0
            };

            for (ai, arch) in self.archetypes.iter().enumerate() {
                let ie = index.map(|ix| &ix.entries[ai]);
                if is_armour_base {
                    let def_bits = ie.map(|e| e.def_bits).unwrap_or_else(|| {
                        let mut b = 0u8;
                        for d in &arch.defense_layer {
                            b |= defense_layer_bit(d);
                        }
                        b
                    });
                    if !armour_defense_compatible_bits(item_def, def_bits) {
                        continue;
                    }
                }

                if let Some((fit, role, matched_af, missing_af)) =
                    score_rare_against_archetype_fast(item, &dense, arch, ie, univ_slot, item_ms)
                {
                    record_match(arch, fit, role, matched_af, missing_af);
                }
            }
        }

        // Rank by synergy fit blended with live poe.ninja meta demand
        matches.sort_by(|a, b| {
            let sa = a.fit_score * (0.35 + 0.65 * a.meta_share_pct.max(0.0).sqrt());
            let sb = b.fit_score * (0.35 + 0.65 * b.meta_share_pct.max(0.0).sqrt());
            sb.total_cmp(&sa)
        });

        let norm_meta = total_meta_demand.clamp(0.0, 1.0);
        let clear_s = (clear_demand * 2.2).clamp(0.0, 1.0);
        let boss_s = (boss_demand * 2.2).clamp(0.0, 1.0);
        let def_s = (defense_demand * 2.2).clamp(0.0, 1.0);

        let primary_role = if enabler_peak >= 0.72 {
            "Combo-Enabler"
        } else if boss_s >= clear_s + 0.08 && boss_s >= def_s {
            "Boss / Single-Target"
        } else if clear_s >= boss_s + 0.08 && clear_s >= def_s {
            "Clear / AoE"
        } else if def_s > boss_s && def_s > clear_s && def_s >= 0.12 {
            "Defense / EHP"
        } else if enabler_peak >= 0.50 {
            "Combo-Enabler"
        } else {
            "General"
        };

        ItemDemandReport {
            item_name: item.item_name.clone(),
            category: item.category.clone(),
            is_unique: item.is_unique,
            extracted_affixes: extracted,
            matches,
            features: ItemDemandFeatures {
                meta_demand_share: round3(norm_meta),
                top_archetype_fit: round3(top_fit),
                matching_build_count: strong_count,
                combo_enabler_score: round3(enabler_peak),
                clear_role_score: round3(clear_s),
                boss_role_score: round3(boss_s),
                defense_role_score: round3(def_s),
                primary_role: primary_role.to_string(),
            },
        }
    }
}

// =============================================================================
// Rare / Magic / Jewel Cross-Build Combo Scoring
// =============================================================================

#[inline]
fn eval_combo_fit_dense(
    category: &str,
    dense: &DenseAffixTable,
    weight: f64,
    req_affixes: &[DemandAffixKey],
    item_ms: f64,
) -> Option<f64> {
    if req_affixes.is_empty() {
        return None;
    }
    let mut matched_cnt = 0usize;
    let mut strength_sum = 0.0f64;
    let mut chase_anchor_hit = false;
    let mut has_ms_req = false;

    for &dk in req_affixes {
        if dk == DemandAffixKey::Ms {
            has_ms_req = true;
        }
        let val = dense.lookup(dk);
        if val >= 0.25 {
            matched_cnt += 1;
            strength_sum += val.clamp(0.0, 1.35);
            if !chase_anchor_hit && dk.is_chase_anchor() && val >= 0.65 {
                chase_anchor_hit = true;
            }
        }
    }

    let min_hits = if category == "jewel" || req_affixes.len() <= 2 {
        if chase_anchor_hit { 1 } else { 2 }
    } else {
        2
    };
    if matched_cnt < min_hits {
        return None;
    }

    if category == "armour.boots" && has_ms_req && item_ms < 0.40 {
        return None;
    }

    let coverage = matched_cnt as f64 / req_affixes.len() as f64;
    let mean_str = (strength_sum / matched_cnt as f64).clamp(0.0, 1.25);
    let mut fit = coverage.powf(1.15) * (0.55 + 0.45 * mean_str.min(1.0)) * weight;
    if chase_anchor_hit && coverage >= 0.50 {
        fit += 0.08 * (mean_str - 0.6).max(0.0);
    }
    Some(fit.clamp(0.0, 1.0))
}

fn materialize_combo_affixes_dense(
    dense: &DenseAffixTable,
    req_affixes: &[DemandAffixKey],
) -> (Vec<String>, Vec<String>) {
    let mut matched = Vec::with_capacity(req_affixes.len());
    let mut missing = Vec::new();
    for &dk in req_affixes {
        if dense.lookup(dk) >= 0.25 {
            matched.push(dk.as_str().to_string());
        } else {
            missing.push(dk.as_str().to_string());
        }
    }
    (matched, missing)
}

#[inline]
fn eval_combo_fit<S: AsRef<str>>(
    item: &ParsedDemandItem,
    weight: f64,
    req_affixes: &[S],
    item_ms: f64,
) -> Option<f64> {
    if req_affixes.is_empty() {
        return None;
    }
    let mut matched_cnt = 0usize;
    let mut strength_sum = 0.0f64;
    let mut chase_anchor_hit = false;
    let mut has_ms_req = false;

    for af in req_affixes {
        let af_s = af.as_ref();
        if af_s == "ms" {
            has_ms_req = true;
        }
        let val = lookup_affix_strength(&item.affixes, af_s);
        if val >= 0.25 {
            matched_cnt += 1;
            strength_sum += val.clamp(0.0, 1.35);
            if !chase_anchor_hit && is_chase_anchor_affix(af_s) && val >= 0.65 {
                chase_anchor_hit = true;
            }
        }
    }

    // Require conjunctive synergy: >= 2 matched affixes (or 1 strong chase anchor on 2-affix jewels/slots)
    let min_hits = if item.category == "jewel" || req_affixes.len() <= 2 {
        if chase_anchor_hit { 1 } else { 2 }
    } else {
        2
    };
    if matched_cnt < min_hits {
        return None;
    }

    // Boots MUST have Movement Speed for Clear/general meta demand
    if item.category == "armour.boots" && has_ms_req && item_ms < 0.40 {
        return None;
    }

    let coverage = matched_cnt as f64 / req_affixes.len() as f64;
    let mean_str = (strength_sum / matched_cnt as f64).clamp(0.0, 1.25);
    // Conjunctive synergy curve: rewards hitting ALL combo pieces at high tiers
    let mut fit = coverage.powf(1.15) * (0.55 + 0.45 * mean_str.min(1.0)) * weight;
    if chase_anchor_hit && coverage >= 0.50 {
        fit += 0.08 * (mean_str - 0.6).max(0.0);
    }
    Some(fit.clamp(0.0, 1.0))
}

fn materialize_combo_affixes<S: AsRef<str>>(
    item_affixes: &HashMap<String, f64>,
    req_affixes: &[S],
) -> (Vec<String>, Vec<String>) {
    let mut matched = Vec::with_capacity(req_affixes.len());
    let mut missing = Vec::new();
    for af in req_affixes {
        let af_s = af.as_ref();
        if lookup_affix_strength(item_affixes, af_s) >= 0.25 {
            matched.push(af_s.to_string());
        } else {
            missing.push(af_s.to_string());
        }
    }
    (matched, missing)
}

fn score_rare_against_archetype_fast(
    item: &ParsedDemandItem,
    dense: &DenseAffixTable,
    arch: &BuildArchetype,
    ie: Option<&IndexedArchetype>,
    univ_slot: Option<usize>,
    item_ms: f64,
) -> Option<(f64, String, Vec<String>, Vec<String>)> {
    if let Some(indexed) = ie.and_then(|e| e.slot_combos.get(item.category.as_str())) {
        let mut best: Option<(f64, usize)> = None;
        for (ci, sc) in indexed.iter().enumerate() {
            if let Some(fit) =
                eval_combo_fit_dense(&item.category, dense, sc.weight, &sc.affixes, item_ms)
                && best.is_none_or(|b| fit > b.0)
            {
                best = Some((fit, ci));
            }
        }
        let (fit, best_ci) = best?;
        if fit < 0.42 {
            return None;
        }
        let sc = &indexed[best_ci];
        let (matched, missing) = materialize_combo_affixes_dense(dense, &sc.affixes);
        return Some((fit, sc.role.to_string(), matched, missing));
    }

    if let Some(explicit) = arch.slot_affix_combos.get(&item.category) {
        let mut best: Option<(f64, usize)> = None;
        for (ci, sc) in explicit.iter().enumerate() {
            if let Some(fit) = eval_combo_fit(item, sc.weight(), sc.affixes(), item_ms)
                && best.is_none_or(|b| fit > b.0)
            {
                best = Some((fit, ci));
            }
        }
        let (fit, best_ci) = best?;
        if fit < 0.42 {
            return None;
        }
        let sc = &explicit[best_ci];
        let (matched, missing) = materialize_combo_affixes(&item.affixes, sc.affixes());
        return Some((fit, sc.role().to_string(), matched, missing));
    }

    let synth = if let (Some(ie), Some(slot_i)) = (ie, univ_slot) {
        ie.synth_combos[slot_i]?
    } else {
        synthesize_universal_slot_combo(&item.category, arch)?
    };
    let fit = eval_combo_fit_dense(
        &item.category,
        dense,
        synth.weight,
        synth.affixes(),
        item_ms,
    )?;
    if fit < 0.42 {
        return None;
    }
    let (matched, missing) = materialize_combo_affixes_dense(dense, synth.affixes());
    Some((fit, synth.role.to_string(), matched, missing))
}

#[inline]
fn armour_defense_compatible_bits(item_def: (f64, f64, f64, f64), def_bits: u8) -> bool {
    let (es, arm, eva, life) = item_def;
    let arch_ci = (def_bits & DEF_CI) != 0;
    let arch_es = (def_bits & (DEF_ES | DEF_CI)) != 0;
    let arch_life = (def_bits & DEF_LIFE) != 0;
    let arch_arm = (def_bits & DEF_ARMOUR) != 0;

    // CI builds never want pure Life+Armour with zero ES
    if arch_ci && es < 0.25 && (arm >= 0.45 || life >= 0.45) {
        return false;
    }
    // Pure Life+Armour (non-ES) builds don't want pure ES armour with zero Life & zero Armour
    if arch_life && arch_arm && !arch_es && es >= 0.50 && arm < 0.20 && life < 0.25 {
        return false;
    }
    // Pure ES builds (no Armour) don't want heavy Armour-only body/helm
    if arch_es && !arch_arm && arm >= 0.55 && es < 0.20 && eva < 0.20 {
        return false;
    }
    true
}

/// Synthesizes an archetype-consistent affix combo for universal gear slots (`boots`, `chest`,
/// `helmet`, `gloves`, `ring`, `amulet`, `belt`, `jewel`) without heap allocations.
pub(super) fn synthesize_universal_slot_combo(
    category: &str,
    arch: &BuildArchetype,
) -> Option<SynthCombo> {
    let is_ci = arch.defense_layer.iter().any(|d| d == "ci");
    let has_es = arch.defense_layer.iter().any(|d| d == "es" || d == "ci");
    let has_arm = arch.defense_layer.iter().any(|d| d == "armour");
    let has_eva = arch.defense_layer.iter().any(|d| d == "evasion");
    let has_mom = arch.defense_layer.iter().any(|d| d == "mom");

    let primary_def = if is_ci || (has_es && !has_arm && !has_eva) {
        DemandAffixKey::Es
    } else if has_arm && !has_es {
        DemandAffixKey::Armour
    } else if has_eva && !has_es {
        DemandAffixKey::Evasion
    } else if has_es {
        DemandAffixKey::Es
    } else {
        DemandAffixKey::Life
    };
    let pool_key = if is_ci {
        DemandAffixKey::Es
    } else {
        DemandAffixKey::Life
    };

    let st_top = arch.single_target_priorities.first().map(|p| p.key());
    let is_caster = arch
        .single_target_priorities
        .iter()
        .any(|p| p.key() == "spell_lvls")
        || arch
            .aoe_clear_priorities
            .iter()
            .any(|p| p.key() == "cast_spd");
    let is_minion = arch
        .single_target_priorities
        .iter()
        .any(|p| p.key() == "minion_lvls");
    let is_melee = arch
        .single_target_priorities
        .iter()
        .any(|p| p.key() == "melee_lvls");
    let is_proj = arch
        .single_target_priorities
        .iter()
        .any(|p| p.key() == "proj_lvls");

    let combo = match category {
        "armour.boots" => {
            let fourth = if primary_def != pool_key {
                primary_def
            } else {
                DemandAffixKey::ChaosRes
            };
            SynthCombo {
                role: "clear",
                weight: 0.80,
                affixes: [DemandAffixKey::Ms, pool_key, DemandAffixKey::EleRes, fourth],
                len: 4,
            }
        }
        "armour.chest" => {
            let mut affixes = [
                primary_def,
                DemandAffixKey::EleRes,
                DemandAffixKey::Life,
                DemandAffixKey::Life,
            ];
            let mut len = 2;
            if !is_ci {
                affixes[len] = DemandAffixKey::Life;
                len += 1;
            }
            affixes[len] = if has_arm {
                DemandAffixKey::ArmourEle
            } else if is_minion || is_caster {
                DemandAffixKey::Spirit
            } else {
                DemandAffixKey::ChaosRes
            };
            len += 1;
            SynthCombo {
                role: "defense",
                weight: 0.78,
                affixes,
                len,
            }
        }
        "armour.helmet" => {
            let third = if is_minion {
                DemandAffixKey::MinionLvls
            } else if !is_ci {
                DemandAffixKey::Life
            } else {
                DemandAffixKey::Rarity
            };
            let mut affixes = [
                primary_def,
                DemandAffixKey::EleRes,
                third,
                DemandAffixKey::ArmourEle,
            ];
            let mut len = 3;
            if has_arm {
                affixes[len] = DemandAffixKey::ArmourEle;
                len += 1;
            }
            SynthCombo {
                role: "defense",
                weight: 0.76,
                affixes,
                len,
            }
        }
        "armour.gloves" => {
            if is_melee {
                SynthCombo {
                    role: "boss",
                    weight: 0.78,
                    affixes: [
                        DemandAffixKey::MeleeLvls,
                        DemandAffixKey::AtkSpd,
                        DemandAffixKey::FlatAtk,
                        pool_key,
                    ],
                    len: 4,
                }
            } else if is_proj {
                SynthCombo {
                    role: "boss",
                    weight: 0.78,
                    affixes: [
                        DemandAffixKey::FlatAtk,
                        DemandAffixKey::AtkSpd,
                        DemandAffixKey::CritDmg,
                        pool_key,
                    ],
                    len: 4,
                }
            } else {
                SynthCombo {
                    role: "defense",
                    weight: 0.74,
                    affixes: [
                        primary_def,
                        pool_key,
                        DemandAffixKey::EleRes,
                        DemandAffixKey::Rarity,
                    ],
                    len: 4,
                }
            }
        }
        "accessory.ring" => {
            if is_caster || has_mom {
                SynthCombo {
                    role: "boss",
                    weight: 0.76,
                    affixes: [
                        DemandAffixKey::CastSpd,
                        DemandAffixKey::Mana,
                        DemandAffixKey::EleRes,
                        pool_key,
                    ],
                    len: 4,
                }
            } else if is_melee || is_proj {
                SynthCombo {
                    role: "boss",
                    weight: 0.78,
                    affixes: [
                        DemandAffixKey::FlatAtk,
                        DemandAffixKey::EleRes,
                        pool_key,
                        DemandAffixKey::Rarity,
                    ],
                    len: 4,
                }
            } else {
                SynthCombo {
                    role: "defense",
                    weight: 0.74,
                    affixes: [
                        pool_key,
                        DemandAffixKey::EleRes,
                        DemandAffixKey::ChaosRes,
                        DemandAffixKey::Rarity,
                    ],
                    len: 4,
                }
            }
        }
        "accessory.amulet" => {
            let lvl_key = if is_minion {
                DemandAffixKey::MinionLvls
            } else if is_caster {
                DemandAffixKey::SpellLvls
            } else if is_melee {
                DemandAffixKey::MeleeLvls
            } else if is_proj {
                DemandAffixKey::ProjLvls
            } else {
                DemandAffixKey::AllLvls
            };
            SynthCombo {
                role: "boss",
                weight: 0.80,
                affixes: [
                    lvl_key,
                    DemandAffixKey::Spirit,
                    pool_key,
                    DemandAffixKey::EleRes,
                ],
                len: 4,
            }
        }
        "accessory.belt" => SynthCombo {
            role: "defense",
            weight: 0.76,
            affixes: [
                if !is_ci {
                    DemandAffixKey::Life
                } else {
                    DemandAffixKey::Mana
                },
                DemandAffixKey::EleRes,
                DemandAffixKey::ChaosRes,
                DemandAffixKey::CharmSlot,
            ],
            len: 4,
        },
        "jewel" => {
            let second = match st_top {
                Some("crit") => DemandAffixKey::Crit,
                Some("crit_dmg") => DemandAffixKey::CritDmg,
                Some("atk_spd") => DemandAffixKey::AtkSpd,
                Some("cast_spd") => DemandAffixKey::CastSpd,
                Some("spell_dmg") => DemandAffixKey::SpellDmg,
                Some("ailment") => DemandAffixKey::Ailment,
                Some("minion_dmg") => DemandAffixKey::MinionDmg,
                Some("proj_spd") => DemandAffixKey::ProjSpd,
                Some("aoe") => DemandAffixKey::Aoe,
                _ if is_caster => DemandAffixKey::SpellDmg,
                _ if is_minion => DemandAffixKey::MinionDmg,
                _ => DemandAffixKey::AtkSpd,
            };
            SynthCombo {
                role: "boss",
                weight: 0.74,
                affixes: [primary_def, second, primary_def, primary_def],
                len: 2,
            }
        }
        _ => return None,
    };
    Some(combo)
}

pub(super) fn lookup_affix_strength(map: &HashMap<String, f64>, key: &str) -> f64 {
    if let Some(&v) = map.get(key) {
        return v;
    }
    // `all_lvls` satisfies any specific +skills slot combo; specific +skills also satisfies `all_lvls`.
    match key {
        "melee_lvls" | "spell_lvls" | "proj_lvls" | "minion_lvls" => {
            map.get("all_lvls").copied().unwrap_or(0.0)
        }
        "all_lvls" => ["melee_lvls", "spell_lvls", "proj_lvls", "minion_lvls"]
            .iter()
            .filter_map(|k| map.get(*k).copied())
            .fold(0.0f64, f64::max),
        "str" | "dex" | "int" => map.get("attrs").copied().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn is_chase_anchor_affix(key: &str) -> bool {
    matches!(
        key,
        "melee_lvls"
            | "spell_lvls"
            | "proj_lvls"
            | "minion_lvls"
            | "all_lvls"
            | "spirit"
            | "ms"
            | "pdps"
            | "edps"
            | "armour_ele"
            | "light_rad"
            | "trap"
            | "attrs"
    )
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}
