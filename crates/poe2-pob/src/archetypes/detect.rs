//! Live Zero-AI build detection, static atlas candidate matching, and upgrade-axis classification.

use super::atlas::defense_layer_bit;
use super::demand::lookup_affix_strength;
use super::live_analysis::{
    build_live_weapon_set_audit, clean_display_arrows, collect_defense_diagnostics,
    collect_enabled_skills, collect_enabled_supports, collect_live_defense_diagnostics,
    collect_main_skills, collect_token_socket_groups, derive_live_scaling_priorities,
    human_affix_label, infer_defense_layers, is_trigger_or_meta_token, norm_token_present_in_set,
    normalize_gem_token, normalize_set, token_present_in_set, weapon_token_matches,
};
use super::live_combos::{discover_live_combos, pick_live_primary_skill};
use super::{
    ArchetypeMatch, BuildArchetypeAtlas, BuildArchetypeReport, BuildDetectionInput, ComboState,
    ComboStatus, OptimizationTip, ParsedDemandItem, ScalingPriority, UpgradeAxisFocus,
    WeaponSetAudit,
};
use poe2_core::text::round1;

impl BuildArchetypeAtlas {
    // -------------------------------------------------------------------------
    // 1. Live Zero-AI Build Analysis + Fixed Secondary Static Atlas Matcher
    // -------------------------------------------------------------------------

    /// Primary entrypoint for evaluating the loaded PoB 2 build.
    /// When PoB 2 live engine data (`live_skills` or `stat_sensitivities`) is present,
    /// delegates to the deterministic Zero-AI `analyze_live_build` engine and uses the
    /// static atlas strictly as an optional secondary meta label (never hallucinating an
    /// archetype from ascendancy alone).
    pub fn detect_build_archetype(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        if !input.live_skills.is_empty() || !input.stat_sensitivities.is_empty() {
            return self.analyze_live_build(input);
        }
        self.detect_static_atlas_only(input)
    }

    /// Deterministic Zero-AI mechanic combo & sensitivity engine operating directly on
    /// PoB 2's live `SkillType` graph, link verification, damage shares, and measured
    /// marginal stat sensitivities — works for all 572+ current & future gems, all
    /// Lineage supports, and every homebrew build with zero hand-authored JSON.
    pub fn analyze_live_build(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        let keystones = normalize_set(&input.allocated_keystones);
        let defense_layers = infer_defense_layers(&input.base_stats, &keystones);

        // Optional secondary meta label from fixed static atlas (requires >=1 matched skill or unique)
        let (atlas_candidates, _top_idx) =
            self.match_static_atlas_candidates(input, &defense_layers);
        let meta_primary = atlas_candidates.first().cloned();

        let live = &input.live_skills;
        let primary_skill = pick_live_primary_skill(live);
        let asc_or_cls = if !input.ascendancy.trim().is_empty() {
            input.ascendancy.trim()
        } else if !input.class_name.trim().is_empty() {
            input.class_name.trim()
        } else {
            "Character"
        };

        let live_skill_names: Vec<String> = live
            .iter()
            .filter(|s| !s.name.trim().is_empty() && !s.name.eq_ignore_ascii_case("thorns"))
            .map(|s| s.name.clone())
            .collect();

        let primary = if let Some(mut mp) = meta_primary {
            // Keep the genuine static meta label as secondary metadata while listing live skills
            if mp.matched_skills.is_empty() {
                mp.matched_skills = live_skill_names.iter().take(6).cloned().collect();
            }
            Some(mp)
        } else if !live_skill_names.is_empty() || !input.stat_sensitivities.is_empty() {
            let lead_name = primary_skill
                .map(|s| s.name.as_str())
                .or_else(|| live_skill_names.first().map(String::as_str))
                .unwrap_or("Custom");
            Some(ArchetypeMatch {
                id: "live_build".to_string(),
                name: format!("{lead_name} {asc_or_cls} (Live)"),
                ascendancy: asc_or_cls.to_string(),
                meta_share_pct: 0.0,
                confidence: 100.0,
                matched_skills: live_skill_names.iter().take(6).cloned().collect(),
                matched_supports: Vec::new(),
                matched_uniques: input.equipped_uniques.clone(),
                matched_keystones: input.allocated_keystones.clone(),
                defense_fit_pct: 100.0,
            })
        } else {
            None
        };

        let mut combos = Vec::new();
        let mut aoe_clear_tips = Vec::new();
        let mut single_target_tips = Vec::new();
        let mut defense_sustain_tips = Vec::new();

        // 1. Discover live mechanic combos from PoB 2 engine SkillTypes, links, ailments & damage shares
        discover_live_combos(
            live,
            input,
            &keystones,
            &mut combos,
            &mut aoe_clear_tips,
            &mut single_target_tips,
            &mut defense_sustain_tips,
        );

        // 2. Live Weapon Set 1 <-> Set 2 Audit from actual weaponSet bindings
        let weapon_set_audit = build_live_weapon_set_audit(live, input, &mut single_target_tips);

        // 3. Derive AoE Clear & Single-Target priorities directly from PoB statSensitivities + live skills
        let (aoe_clear_priorities, single_target_priorities) = derive_live_scaling_priorities(
            live,
            &input.stat_sensitivities,
            &defense_layers,
            &mut aoe_clear_tips,
            &mut single_target_tips,
        );

        // 4. Live Defense & Sustain diagnostics from base_stats + defensive sensitivities
        collect_live_defense_diagnostics(
            input,
            &defense_layers,
            &input.stat_sensitivities,
            &mut defense_sustain_tips,
        );

        BuildArchetypeReport {
            primary,
            candidates: atlas_candidates,
            detected_defense_layers: defense_layers,
            weapon_set_audit,
            combos,
            aoe_clear_tips,
            single_target_tips,
            defense_sustain_tips,
            aoe_clear_priorities,
            single_target_priorities,
            stat_sensitivities: input.stat_sensitivities.clone(),
        }
    }

    fn match_static_atlas_candidates(
        &self,
        input: &BuildDetectionInput,
        defense_layers: &[String],
    ) -> (Vec<ArchetypeMatch>, Option<usize>) {
        let index = self.embedded_index();
        let mut active_skills = collect_enabled_skills(&input.skill_groups);
        let mut main_skills = collect_main_skills(&input.skill_groups);
        let mut supports = collect_enabled_supports(&input.skill_groups);
        for ls in &input.live_skills {
            if !ls.name.trim().is_empty() {
                let norm = normalize_gem_token(&ls.name);
                if !norm.is_empty() {
                    if ls.is_main {
                        main_skills.insert(norm.clone());
                    }
                    active_skills.insert(norm);
                }
            }
            for sup in &ls.linked_supports {
                let norm = normalize_gem_token(sup);
                if !norm.is_empty() {
                    supports.insert(norm);
                }
            }
        }
        let uniques = normalize_set(&input.equipped_uniques);
        let keystones = normalize_set(&input.allocated_keystones);
        let mut detected_def_bits = 0u8;
        for d in defense_layers {
            detected_def_bits |= defense_layer_bit(d);
        }
        let weapon_types_all: Vec<&str> = input
            .weapon_set1_types
            .iter()
            .chain(input.weapon_set2_types.iter())
            .map(|w| w.trim())
            .filter(|w| !w.is_empty())
            .collect();

        let asc_trim = input.ascendancy.trim();
        let cls_trim = input.class_name.trim();

        let mut scored: Vec<(f64, usize, f64, f64)> = Vec::with_capacity(8);

        for (arch_idx, arch) in self.archetypes.iter().enumerate() {
            let idx_entry = index.map(|ix| &ix.entries[arch_idx]);
            let mut raw_pts = 0.0f64;

            // A. Ascendancy / Class signal (up to 30 pts)
            if !asc_trim.is_empty() && asc_trim.eq_ignore_ascii_case(&arch.ascendancy) {
                raw_pts += 30.0;
            } else if !cls_trim.is_empty() && cls_trim.eq_ignore_ascii_case(&arch.class) {
                raw_pts += 9.0;
            }

            // B. Primary skills signal (up to 40 pts; main skill gets extra weight)
            let mut matched_skills_cnt = 0usize;
            let mut main_hit = false;
            if let Some(ie) = idx_entry {
                for norm in &ie.primary_skills_norm {
                    if norm_token_present_in_set(norm, &active_skills) {
                        matched_skills_cnt += 1;
                        if !main_hit && norm_token_present_in_set(norm, &main_skills) {
                            main_hit = true;
                        }
                    }
                }
            } else {
                for sk in &arch.primary_skills {
                    let norm = normalize_gem_token(sk);
                    if norm_token_present_in_set(&norm, &active_skills) {
                        matched_skills_cnt += 1;
                        if !main_hit && norm_token_present_in_set(&norm, &main_skills) {
                            main_hit = true;
                        }
                    }
                }
            }

            // D. Key uniques (up to 12 pts — huge signal for Radiant Grief, Greentusk, Voltaxic, etc.)
            let mut matched_uniques_cnt = 0usize;
            if !uniques.is_empty() {
                if let Some(ie) = idx_entry {
                    for norm in &ie.key_uniques_norm {
                        if norm_token_present_in_set(norm, &uniques) {
                            matched_uniques_cnt += 1;
                        }
                    }
                } else {
                    for u in &arch.key_uniques {
                        if token_present_in_set(u, &uniques) {
                            matched_uniques_cnt += 1;
                        }
                    }
                }
            }

            // CRITICAL GUARD: Require >= 1 matched primary skill OR >= 1 build-defining unique!
            // Eliminates Ascendancy-only false-positive hallucinations on homebrew/off-meta builds.
            if matched_skills_cnt == 0 && matched_uniques_cnt == 0 {
                continue;
            }
            // When player already has an ascendancy and it does NOT match this archetype,
            // don't cross-match a completely different ascendancy from 1 shared utility skill (e.g. Seismic Cry).
            let asc_mismatch =
                !asc_trim.is_empty() && !asc_trim.eq_ignore_ascii_case(&arch.ascendancy);
            if asc_mismatch && !main_hit && matched_skills_cnt < 2 && matched_uniques_cnt == 0 {
                continue;
            }

            if !arch.primary_skills.is_empty() && matched_skills_cnt > 0 {
                let denom = (arch.primary_skills.len().min(4)) as f64;
                let ratio = (matched_skills_cnt as f64 / denom).min(1.0);
                raw_pts += ratio * 32.0 + if main_hit { 8.0 } else { 0.0 };
            }

            // C. Support tags / trigger gems (up to 12 pts)
            let mut matched_supports_cnt = 0usize;
            if let Some(ie) = idx_entry {
                for norm in &ie.support_tags_norm {
                    if norm_token_present_in_set(norm, &supports)
                        || norm_token_present_in_set(norm, &active_skills)
                    {
                        matched_supports_cnt += 1;
                    }
                }
            } else {
                for st in &arch.support_tags {
                    let norm = normalize_gem_token(st);
                    if norm_token_present_in_set(&norm, &supports)
                        || norm_token_present_in_set(&norm, &active_skills)
                    {
                        matched_supports_cnt += 1;
                    }
                }
            }
            if !arch.support_tags.is_empty() && matched_supports_cnt > 0 {
                let ratio =
                    (matched_supports_cnt as f64 / arch.support_tags.len().min(4) as f64).min(1.0);
                raw_pts += ratio * 12.0;
            }

            if matched_uniques_cnt > 0 {
                raw_pts += (matched_uniques_cnt as f64 * 7.5).min(12.0);
            }

            // E. Keystones (up to 6 pts)
            let mut matched_keystones_cnt = 0usize;
            if !keystones.is_empty() {
                if let Some(ie) = idx_entry {
                    for norm in &ie.keystones_norm {
                        if norm_token_present_in_set(norm, &keystones) {
                            matched_keystones_cnt += 1;
                        }
                    }
                } else {
                    for ks in &arch.keystones {
                        if token_present_in_set(ks, &keystones) {
                            matched_keystones_cnt += 1;
                        }
                    }
                }
            }
            if matched_keystones_cnt > 0 {
                raw_pts += (matched_keystones_cnt as f64 * 3.5).min(6.0);
            }

            // F. Defense layer overlap (up to 6 pts)
            let def_fit_pct = if arch.defense_layer.is_empty() || defense_layers.is_empty() {
                50.0
            } else if let Some(ie) = idx_entry {
                let hits = (ie.def_bits & detected_def_bits).count_ones() as usize;
                (hits as f64 / arch.defense_layer.len() as f64) * 100.0
            } else {
                let hits = arch
                    .defense_layer
                    .iter()
                    .filter(|dl| defense_layers.iter().any(|d| d == *dl))
                    .count();
                (hits as f64 / arch.defense_layer.len() as f64) * 100.0
            };
            raw_pts += (def_fit_pct / 100.0) * 6.0;

            // G. Weapon type / unique / Buckler subtype hint (up to 4 pts):
            // Exact match prevents Crossbow->Bow / Quarterstaff->Staff false hits while
            // properly matching Buckler subtypes and unique weapon names like Greentusk.
            if !weapon_types_all.is_empty() || !uniques.is_empty() {
                let wants_wep = if let Some(ie) = idx_entry {
                    ie.weapon_types_low
                        .iter()
                        .any(|wl| weapon_token_matches(wl, &weapon_types_all, &uniques))
                } else if let Some(ref wsr) = arch.weapon_sets {
                    wsr.set1_weapons
                        .iter()
                        .chain(wsr.set2_weapons.iter())
                        .any(|w| {
                            let wt = w.trim().to_ascii_lowercase();
                            !wt.is_empty() && weapon_token_matches(&wt, &weapon_types_all, &uniques)
                        })
                } else {
                    false
                };
                if wants_wep {
                    raw_pts += 4.0;
                }
            }

            // Tiny tiebreaker from live poe.ninja meta share (max +1.5 pts) so true ties favor active meta
            let tie_break = idx_entry
                .map(|ie| ie.tie_break)
                .unwrap_or_else(|| (arch.meta_share_pct.max(0.0).sqrt() * 0.35).min(1.5));
            let confidence = ((raw_pts / 92.0) * 100.0).clamp(0.0, 100.0);
            let rank_score = raw_pts + tie_break;

            if confidence >= 18.0 {
                scored.push((rank_score, arch_idx, confidence, def_fit_pct));
            }
        }

        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top_idx = scored.first().map(|&(_, idx, _, _)| idx);

        // Materialize matched token lists ONLY for the top 3 candidates!
        let candidates: Vec<ArchetypeMatch> = scored
            .into_iter()
            .take(3)
            .map(|(_, arch_idx, confidence, def_fit_pct)| {
                let arch = &self.archetypes[arch_idx];
                let ie = index.map(|ix| &ix.entries[arch_idx]);
                let matched_skills = if let Some(ie) = ie {
                    arch.primary_skills
                        .iter()
                        .zip(&ie.primary_skills_norm)
                        .filter(|(_, norm)| norm_token_present_in_set(norm, &active_skills))
                        .map(|(sk, _)| sk.clone())
                        .collect()
                } else {
                    arch.primary_skills
                        .iter()
                        .filter(|sk| token_present_in_set(sk, &active_skills))
                        .cloned()
                        .collect()
                };
                let matched_supports = if let Some(ie) = ie {
                    arch.support_tags
                        .iter()
                        .zip(&ie.support_tags_norm)
                        .filter(|(_, norm)| {
                            norm_token_present_in_set(norm, &supports)
                                || norm_token_present_in_set(norm, &active_skills)
                        })
                        .map(|(st, _)| st.clone())
                        .collect()
                } else {
                    arch.support_tags
                        .iter()
                        .filter(|st| {
                            token_present_in_set(st, &supports)
                                || token_present_in_set(st, &active_skills)
                        })
                        .cloned()
                        .collect()
                };
                let matched_uniques = if uniques.is_empty() {
                    Vec::new()
                } else if let Some(ie) = ie {
                    arch.key_uniques
                        .iter()
                        .zip(&ie.key_uniques_norm)
                        .filter(|(_, norm)| norm_token_present_in_set(norm, &uniques))
                        .map(|(u, _)| u.clone())
                        .collect()
                } else {
                    arch.key_uniques
                        .iter()
                        .filter(|u| token_present_in_set(u, &uniques))
                        .cloned()
                        .collect()
                };
                let matched_keystones = if keystones.is_empty() {
                    Vec::new()
                } else if let Some(ie) = ie {
                    arch.keystones
                        .iter()
                        .zip(&ie.keystones_norm)
                        .filter(|(_, norm)| norm_token_present_in_set(norm, &keystones))
                        .map(|(ks, _)| ks.clone())
                        .collect()
                } else {
                    arch.keystones
                        .iter()
                        .filter(|ks| token_present_in_set(ks, &keystones))
                        .cloned()
                        .collect()
                };

                ArchetypeMatch {
                    id: arch.id.clone(),
                    name: arch.name.clone(),
                    ascendancy: arch.ascendancy.clone(),
                    meta_share_pct: arch.meta_share_pct,
                    confidence: round1(confidence),
                    matched_skills,
                    matched_supports,
                    matched_uniques,
                    matched_keystones,
                    defense_fit_pct: round1(def_fit_pct),
                }
            })
            .collect();

        (candidates, top_idx)
    }

    fn detect_static_atlas_only(&self, input: &BuildDetectionInput) -> BuildArchetypeReport {
        let index = self.embedded_index();
        let active_skills = collect_enabled_skills(&input.skill_groups);
        let supports = collect_enabled_supports(&input.skill_groups);
        let uniques = normalize_set(&input.equipped_uniques);
        let keystones = normalize_set(&input.allocated_keystones);
        let defense_layers = infer_defense_layers(&input.base_stats, &keystones);
        let token_groups = collect_token_socket_groups(&input.skill_groups);

        let (candidates, top_idx) = self.match_static_atlas_candidates(input, &defense_layers);
        let top_arch = top_idx.map(|i| &self.archetypes[i]);
        let primary = candidates.first().cloned();

        let mut combos = Vec::new();
        let mut aoe_clear_tips = Vec::new();
        let mut single_target_tips = Vec::new();
        let mut defense_sustain_tips = Vec::new();
        let mut weapon_set_audit = None;
        let mut aoe_clear_priorities = Vec::new();
        let mut single_target_priorities = Vec::new();

        if let (Some(arch), Some(t_idx)) = (top_arch, top_idx) {
            let ie = index.map(|ix| &ix.entries[t_idx]);
            let has_token = |norm: &str| {
                norm_token_present_in_set(norm, &active_skills)
                    || norm_token_present_in_set(norm, &supports)
                    || norm_token_present_in_set(norm, &uniques)
                    || norm_token_present_in_set(norm, &keystones)
            };

            // 1. Evaluate every combo chain with OR-vs-AND semantics & link-awareness for triggers
            for (ci, chain) in arch.combo_chains.iter().enumerate() {
                let (setup_part, payoff_part) = chain
                    .name
                    .split_once("->")
                    .unwrap_or((chain.name.as_str(), ""));
                let setup_min_req = if chain.trigger_or_setup.is_empty() {
                    0
                } else if setup_part.contains(" + ") && !setup_part.contains('/') {
                    setup_part
                        .split(" + ")
                        .count()
                        .min(chain.trigger_or_setup.len())
                } else {
                    1
                };
                let payoff_min_req = if chain.payoff.is_empty() {
                    0
                } else if payoff_part.contains(" + ") && !payoff_part.contains('/') {
                    payoff_part.split(" + ").count().min(chain.payoff.len())
                } else {
                    1
                };

                let mut matched_setup = Vec::new();
                let mut missing_setup = Vec::new();
                let mut setup_norms = Vec::with_capacity(chain.trigger_or_setup.len());
                for (ti, tok) in chain.trigger_or_setup.iter().enumerate() {
                    let norm = if let Some(ie) = ie {
                        ie.combo_setup_norm[ci][ti].clone()
                    } else {
                        normalize_gem_token(tok)
                    };
                    if has_token(&norm) {
                        matched_setup.push(tok.clone());
                    } else {
                        missing_setup.push(tok.clone());
                    }
                    setup_norms.push((tok.as_str(), norm));
                }

                let mut matched_payoff = Vec::new();
                let mut missing_payoff = Vec::new();
                let mut payoff_norms = Vec::with_capacity(chain.payoff.len());
                for (ti, tok) in chain.payoff.iter().enumerate() {
                    let norm = if let Some(ie) = ie {
                        ie.combo_payoff_norm[ci][ti].clone()
                    } else {
                        normalize_gem_token(tok)
                    };
                    if has_token(&norm) {
                        matched_payoff.push(tok.clone());
                    } else {
                        missing_payoff.push(tok.clone());
                    }
                    payoff_norms.push((tok.as_str(), norm));
                }

                let has_setup = matched_setup.len() >= setup_min_req;
                let has_payoff = matched_payoff.len() >= payoff_min_req;

                // Enforce trigger/meta gem presence & same-socket-group link verification!
                let mut trigger_unlinked_msg: Option<String> = None;
                let trigger_tokens: Vec<(&str, &str)> = setup_norms
                    .iter()
                    .chain(payoff_norms.iter())
                    .filter(|(_, n)| is_trigger_or_meta_token(n))
                    .map(|(raw, n)| (*raw, n.as_str()))
                    .collect();

                let mut trigger_ok = true;
                if !trigger_tokens.is_empty() {
                    let matched_trigs: Vec<(&str, &str)> = trigger_tokens
                        .iter()
                        .copied()
                        .filter(|(_, n)| has_token(n))
                        .collect();
                    if matched_trigs.is_empty() {
                        trigger_ok = false;
                    } else if !token_groups.is_empty() {
                        // When socketGroupIndex is known, verify trigger & at least one payoff share a group!
                        let mut linked = false;
                        for (_, tn) in &matched_trigs {
                            if let Some(t_groups) = token_groups.get(*tn) {
                                for (_, pn) in &payoff_norms {
                                    if *pn == *tn || is_trigger_or_meta_token(pn) {
                                        continue;
                                    }
                                    if let Some(p_groups) = token_groups.get(pn.as_str())
                                        && t_groups.iter().any(|g| p_groups.contains(g))
                                    {
                                        linked = true;
                                        break;
                                    }
                                }
                            }
                            if linked {
                                break;
                            }
                        }
                        if !linked && !matched_payoff.is_empty() {
                            trigger_ok = false;
                            let t_name = matched_trigs[0].0;
                            let p_name = matched_payoff[0].clone();
                            trigger_unlinked_msg = Some(format!(
                                "{t_name} and {p_name} are in different socket groups: link both in the same group."
                            ));
                            matched_payoff.clear();
                            missing_payoff.push(format!("Link {p_name} inside {t_name}"));
                        }
                    }
                }

                let state = if has_setup && has_payoff && trigger_ok {
                    ComboState::Active
                } else if !matched_setup.is_empty()
                    || !matched_payoff.is_empty()
                    || trigger_unlinked_msg.is_some()
                {
                    ComboState::Partial
                } else {
                    ComboState::Missing
                };

                let display_name = clean_display_arrows(&chain.name);

                // Emit targeted gap tip into the exact axis!
                let mechanics = if let Some(ref unlinked) = trigger_unlinked_msg {
                    unlinked.clone()
                } else {
                    clean_display_arrows(&chain.mechanics)
                };
                if state != ComboState::Active {
                    let mut missing_all: Vec<&str> = Vec::new();
                    if !has_setup {
                        missing_all.extend(missing_setup.iter().map(String::as_str));
                    }
                    if !has_payoff || !trigger_ok {
                        missing_all.extend(missing_payoff.iter().map(String::as_str));
                    }
                    if !missing_all.is_empty() {
                        let severity = if state == ComboState::Partial {
                            "high"
                        } else {
                            "medium"
                        };
                        let title = if trigger_unlinked_msg.is_some() {
                            format!(
                                "Unlinked trigger in {display_name}: {}",
                                missing_all.join(" + ")
                            )
                        } else {
                            format!(
                                "Missing {display_name} combo piece: {}",
                                missing_all.join(" + ")
                            )
                        };
                        let tip = OptimizationTip {
                            kind: "combo_gap".to_string(),
                            severity: severity.to_string(),
                            title,
                            detail: mechanics.clone(),
                        };
                        match chain.role.as_str() {
                            "clear" => aoe_clear_tips.push(tip),
                            "boss" => single_target_tips.push(tip),
                            "defense" => defense_sustain_tips.push(tip),
                            _ => single_target_tips.push(tip),
                        }
                    }
                }

                combos.push(ComboStatus {
                    name: display_name,
                    role: chain.role.clone(),
                    state,
                    matched_setup,
                    missing_setup,
                    matched_payoff,
                    missing_payoff,
                    mechanics,
                    scaling_keys: chain.scaling_keys.clone(),
                });
            }

            // 2. Audit weapon-set swap utilization (Set 1 Clear vs Set 2 Boss/Charge/Sigil)
            if let Some(ref wsr) = arch.weapon_sets {
                let has_set2_wep = !input.weapon_set2_types.is_empty();
                let has_set2_skill = input
                    .skill_groups
                    .iter()
                    .any(|g| g.enabled && g.weapon_set == Some(2));
                let swap_configured = has_set2_wep || has_set2_skill;
                let swap_mechanic_clean = clean_display_arrows(&wsr.swap_mechanic);
                let tip = if !swap_configured {
                    let msg = format!(
                        "Set up Weapon Set 2 ({}): {swap_mechanic_clean}",
                        wsr.set2_weapons.join("/"),
                    );
                    single_target_tips.push(OptimizationTip {
                        kind: "weapon_swap".to_string(),
                        severity: "high".to_string(),
                        title: format!("Unused Weapon Set 2 ({})", wsr.set2_role.replace('_', " ")),
                        detail: msg.clone(),
                    });
                    Some(msg)
                } else {
                    None
                };
                weapon_set_audit = Some(WeaponSetAudit {
                    set1_role: wsr.set1_role.clone(),
                    set2_role: wsr.set2_role.clone(),
                    swap_mechanic: swap_mechanic_clean,
                    swap_configured,
                    tip,
                });
            }

            // 3. Emit AoE / Clear scaling priorities
            aoe_clear_priorities = arch.aoe_clear_priorities.clone();
            for pr in &arch.aoe_clear_priorities {
                aoe_clear_tips.push(OptimizationTip {
                    kind: "scaling".to_string(),
                    severity: "info".to_string(),
                    title: format!("Clear Priority: {}", human_affix_label(pr.key())),
                    detail: clean_display_arrows(pr.reason()),
                });
            }

            // 4. Emit Single-Target / Bossing scaling priorities
            single_target_priorities = arch.single_target_priorities.clone();
            for pr in &arch.single_target_priorities {
                single_target_tips.push(OptimizationTip {
                    kind: "scaling".to_string(),
                    severity: "info".to_string(),
                    title: format!("Boss Priority: {}", human_affix_label(pr.key())),
                    detail: clean_display_arrows(pr.reason()),
                });
            }

            // 5. Defense / Sustain / Spirit / Resist gap diagnostics from PoB base_stats
            collect_defense_diagnostics(arch, input, &defense_layers, &mut defense_sustain_tips);
        }

        BuildArchetypeReport {
            primary,
            candidates,
            detected_defense_layers: defense_layers,
            weapon_set_audit,
            combos,
            aoe_clear_tips,
            single_target_tips,
            defense_sustain_tips,
            aoe_clear_priorities,
            single_target_priorities,
            stat_sensitivities: Vec::new(),
        }
    }

    /// Explains whether a hovered upgrade moves Clear/AoE, Single-Target Bossing, Combo-Enabler,
    /// or Defense/EHP relative to the player's live build or detected archetype.
    pub fn classify_upgrade_focus(
        &self,
        report: &BuildArchetypeReport,
        item: &ParsedDemandItem,
        dps_pct: f64,
        ehp_pct: f64,
        move_speed_delta: f64,
        aoe_delta: f64,
    ) -> UpgradeAxisFocus {
        let mut matched_clear = Vec::new();
        let mut matched_boss = Vec::new();
        let mut clear_score = 0.0f64;
        let mut boss_score = 0.0f64;
        let mut def_score = 0.0f64;

        let arch_fallback = report.primary.as_ref().and_then(|p| self.get(&p.id));
        let clear_prios: &[ScalingPriority] = if !report.aoe_clear_priorities.is_empty() {
            &report.aoe_clear_priorities
        } else if let Some(arch) = arch_fallback {
            &arch.aoe_clear_priorities
        } else {
            &[]
        };
        let boss_prios: &[ScalingPriority] = if !report.single_target_priorities.is_empty() {
            &report.single_target_priorities
        } else if let Some(arch) = arch_fallback {
            &arch.single_target_priorities
        } else {
            &[]
        };
        let def_layers: &[String] = if !report.detected_defense_layers.is_empty() {
            &report.detected_defense_layers
        } else if let Some(arch) = arch_fallback {
            &arch.defense_layer
        } else {
            &[]
        };

        for pr in clear_prios {
            let v = lookup_affix_strength(&item.affixes, pr.key());
            if v >= 0.35 {
                let lbl = human_affix_label(pr.key()).to_string();
                if !matched_clear.contains(&lbl) {
                    matched_clear.push(lbl);
                }
                clear_score += v * 2.0;
            }
        }
        for pr in boss_prios {
            let v = lookup_affix_strength(&item.affixes, pr.key());
            if v >= 0.35 {
                let lbl = human_affix_label(pr.key()).to_string();
                if !matched_boss.contains(&lbl) {
                    matched_boss.push(lbl);
                }
                boss_score += v * 2.0;
            }
        }
        for dl in def_layers {
            let dk = match dl.as_str() {
                "ci" => "es",
                "mom" => "mana",
                other => other,
            };
            if let Some(&v) = item.affixes.get(dk)
                && v >= 0.35
            {
                def_score += v * 1.5;
            }
        }

        if move_speed_delta >= 5.0 {
            clear_score += 2.5;
        }
        if aoe_delta >= 8.0 {
            clear_score += 2.0;
        }
        if dps_pct >= 5.0 {
            boss_score += (dps_pct / 8.0).min(3.5);
            clear_score += (dps_pct / 16.0).min(1.5);
        }
        if ehp_pct >= 5.0 {
            def_score += (ehp_pct / 6.0).min(4.0);
        }

        let primary_axis = if boss_score > clear_score + 0.8 && boss_score >= def_score {
            "Boss / Single-Target"
        } else if clear_score > boss_score + 0.8 && clear_score >= def_score {
            "Clear / AoE"
        } else if def_score > boss_score + 0.8 && def_score > clear_score + 0.8 {
            "Defense / EHP"
        } else if !matched_clear.is_empty() && !matched_boss.is_empty() {
            "Balanced"
        } else if boss_score > 0.5 || clear_score > 0.5 {
            "Boss / Single-Target"
        } else {
            "Defense / EHP"
        };

        let summary = match primary_axis {
            "Clear / AoE" => format!(
                "Boosts mapping clear speed via {}.",
                if matched_clear.is_empty() {
                    "Move Speed and AoE".to_string()
                } else {
                    matched_clear.join(", ")
                }
            ),
            "Boss / Single-Target" => format!(
                "Boosts single-target boss DPS via {}.",
                if matched_boss.is_empty() {
                    "direct damage scaling".to_string()
                } else {
                    matched_boss.join(", ")
                }
            ),
            "Defense / EHP" => "Strengthens defense, Max Hit, and sustain.".to_string(),
            _ => "Balanced upgrade across clear speed, boss DPS, and defense.".to_string(),
        };

        UpgradeAxisFocus {
            primary_axis: primary_axis.to_string(),
            matched_clear_keys: matched_clear,
            matched_boss_keys: matched_boss,
            summary,
        }
    }
}
