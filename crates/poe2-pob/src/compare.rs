use crate::archetypes;
use crate::breakage;
use crate::bridge::f64_map;
use crate::cache::trim_cached_slot_new_stats;
use crate::compare_batch::apply_potential_from_slots;
use crate::guide::{normalize_pob_slot, pick_stage_index};
use crate::item_parse::{
    self, is_two_hand_type, is_unidentified_item, normalize_item_potential_with_runes_detailed,
    parse_clipboard_item_extras, parse_item_header,
};
use crate::scoring::evaluate_slot_with_rotation;
use crate::tiering;
use crate::waystone::{build_waystone_comparison, evaluate_waystone};
use crate::{PobEngine, PobError};
use poe2_core::affix::{
    contains_ascii_ci, count_open_affixes, is_property_line, rank_item_affixes,
};
use poe2_core::config::{BuildProfile, ScoringWeights};
use poe2_core::types::{
    CharacterInfo, ComparisonResult, GuideItemMatch, ItemMeta, ItemProps, ItemRarity, ModKind,
    RankedAffix, RawMod, SkillDelta, SlotDecision, SlotEvaluation, UpgradeAxisFocus,
    UpgradeTierCode,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

impl PobEngine {
    pub(super) fn make_error_result(&self, item_text: &str, err_msg: String) -> ComparisonResult {
        let is_loaded = self.loaded_path.is_some();
        let build_name = if is_loaded {
            self.active_build_name()
        } else {
            String::new()
        };
        let profile = if is_loaded {
            self.active_profile()
        } else {
            self.config.profile_for_build("")
        };
        let item_demand = if !is_unidentified_item(item_text) {
            Some(archetypes::BuildArchetypeAtlas::embedded().match_clipboard_item(item_text))
        } else {
            None
        };
        ComparisonResult {
            ok: false,
            error: Some(err_msg),
            timestamp: now_epoch_f64(),
            build_file: self
                .loaded_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            build_name,
            profile_name: profile.build_match,
            preset_name: profile.preset,
            character: if is_loaded {
                self.character.clone()
            } else {
                CharacterInfo::default()
            },
            item_header: parse_item_header(item_text),
            candidate_raw: item_text.to_string(),
            sync_info: self.sync_info(),
            archetype_report: if is_loaded {
                self.cached_archetype_report.clone()
            } else {
                None
            },
            item_demand,
            ..Default::default()
        }
    }

    pub fn compare(&mut self, item_text: &str) -> ComparisonResult {
        match self.compare_inner(item_text, true, true) {
            Ok(res) => res,
            Err(e) => self.make_error_result(item_text, e.to_string()),
        }
    }

    /// Evaluates a simulated / virtual item against the loaded PoB 2 build without persisting
    /// comparison state or running Q20 potential normalization (used by the Virtual Craft Bench).
    pub fn compare_item_readonly(&mut self, item_text: &str) -> ComparisonResult {
        match self.compare_inner(item_text, false, false) {
            Ok(res) => res,
            Err(e) => self.make_error_result(item_text, e.to_string()),
        }
    }

    fn compare_waystone_fast(
        &mut self,
        item_text: &str,
        t0: Instant,
        persist_state: bool,
    ) -> ComparisonResult {
        let header = parse_item_header(item_text);
        let _ = self.ensure_build_fresh_in_place();
        let report = evaluate_waystone(
            item_text,
            &header,
            &self.last_base_stats,
            &self.config.waystone.danger_mods,
        );
        let profile = self.active_profile();
        let build_file = self
            .loaded_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
        let mut result = build_waystone_comparison(
            item_text,
            header,
            report,
            self.last_base_stats.clone(),
            self.character.clone(),
            build_file,
            self.active_build_name(),
            profile.build_match.clone(),
            profile.preset.clone(),
            profile.pinned_stats.clone(),
            self.sync_info(),
            now_epoch_f64(),
            elapsed_ms,
        );
        result.archetype_report = self.current_archetype_report();
        if persist_state {
            self.persist_comparison(Arc::new(result.clone()));
        }
        result
    }

    fn try_cached_comparison(
        &mut self,
        item_text: &str,
        loaded_mtime: Option<SystemTime>,
        t0: Instant,
        compute_potential: bool,
    ) -> Option<ComparisonResult> {
        let (lp, mt) = (self.loaded_path.as_deref()?, loaded_mtime?);
        if !self.cache_stamp_matches(lp, mt) {
            return None;
        }
        self.cache_tick = self.cache_tick.wrapping_add(1);
        let tick = self.cache_tick;
        let arc_cached = {
            let entry = self.compare_cache.get_mut(item_text)?;
            entry.0 = tick;
            Arc::clone(&entry.1)
        };

        let mut cached = (*arc_cached).clone();
        cached.reloaded_build = false;
        cached.elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
        cached.timestamp = now_epoch_f64();
        cached.sync_info = self.sync_info();
        self.hydrate_cached_comparison(&mut cached);

        let mut mutated = false;
        let needs_demand = cached.item_demand.is_none();
        let needs_focus = self.cached_archetype_report.is_some()
            && cached.slots.iter().any(|s| s.upgrade_focus.is_none());
        if needs_demand || needs_focus {
            let atlas = archetypes::BuildArchetypeAtlas::embedded();
            let parsed = archetypes::ParsedDemandItem::from_clipboard(item_text);
            if needs_demand {
                cached.item_demand = Some(atlas.match_item_to_archetypes(&parsed));
                mutated = true;
            }
            if let Some(rep) = self.cached_archetype_report.as_ref() {
                for slot in &mut cached.slots {
                    if slot.upgrade_focus.is_none() {
                        slot.upgrade_focus =
                            Some(classify_slot_upgrade_focus(atlas, rep, &parsed, slot));
                        mutated = true;
                    }
                }
            }
        }
        // Still attach potential if single-item compare requested it and cached entry came from batch
        if compute_potential
            && cached.slots.iter().any(|s| s.potential.is_none())
            && self.attach_item_potentials(
                item_text,
                Some(cached.item_meta.props.rune_count),
                &mut cached.slots,
            )
        {
            mutated = true;
        }
        let arc_out = Arc::new(cached.clone());
        self.last_active_comparison = Some((item_text.to_string(), Arc::clone(&arc_out)));
        if mutated && let Some(xml_path) = self.loaded_path.clone() {
            self.cache_insert(&xml_path, mt, item_text.to_string(), &cached);
        }
        self.persist_comparison(arc_out);
        Some(cached)
    }

    fn prepare_inline_potential(
        &self,
        item_text: &str,
        loaded_mtime: Option<SystemTime>,
        pre_char_level: Option<u32>,
    ) -> Option<(String, String, i64)> {
        normalize_item_potential_with_runes_detailed(item_text, pre_char_level, None).filter(
            |(norm_text, _, _)| {
                // If Q20 potential is already in compare_cache (e.g. from Trade Page Ranker),
                // skip asking Lua to recompute it inline.
                let already_cached =
                    if let (Some(lp), Some(mt)) = (self.loaded_path.as_deref(), loaded_mtime) {
                        self.cache_stamp_matches(lp, mt)
                            && self.compare_cache.contains_key(norm_text.as_str())
                    } else {
                        false
                    };
                !already_cached
            },
        )
    }

    fn attach_post_rpc_potential(
        &mut self,
        item_text: &str,
        raw: &Value,
        inline_potential: Option<&(String, String, i64)>,
        pre_char_level: Option<u32>,
        result: &mut ComparisonResult,
    ) {
        let post_char_level = (self.character.level > 0).then_some(self.character.level as u32);
        let actual_runes = result.item_meta.props.rune_count;
        let applied_inline = if let (Some((norm_text, label, expected_used_runes)), Some(pot_raw)) =
            (inline_potential, raw.get("potentialResult"))
            && actual_runes == *expected_used_runes
            && post_char_level == pre_char_level
            && let Ok((pot_slots, armour_new, phys_dps_new)) =
                self.evaluate_potential_from_raw(pot_raw, norm_text)
        {
            apply_potential_from_slots(
                &pot_slots,
                armour_new,
                phys_dps_new,
                label,
                &mut result.slots,
            );
            true
        } else {
            false
        };
        if !applied_inline {
            self.attach_item_potentials(item_text, Some(actual_runes), &mut result.slots);
        }
    }

    fn compare_inner(
        &mut self,
        item_text: &str,
        persist_state: bool,
        compute_potential: bool,
    ) -> Result<ComparisonResult, PobError> {
        let t0 = Instant::now();

        // Check unidentified BEFORE the Waystone fast-path so unidentified Waystones
        // never report "SAFE TO RUN".
        if is_unidentified_item(item_text) {
            return Err(PobError::Invalid(
                "Unidentified item: identify it in-game before comparing".to_string(),
            ));
        }

        // Instant pure-Rust Waystone Risk Scanner (< 1 ms, zero LuaJIT calls)
        if let Some(first_line) = item_text.lines().map(str::trim).find(|l| !l.is_empty())
            && first_line.starts_with("Item Class:")
            && contains_ascii_ci(first_line, "waystone")
        {
            return Ok(self.compare_waystone_fast(item_text, t0, persist_state));
        }

        let reloaded = self.ensure_build_fresh_in_place()?;
        let loaded_mtime = self.loaded_mtime;

        // O(1) zero-allocation LRU cache check (skipped when `!persist_state` so readonly
        // Virtual Bench diffs never read/mutate `compare_cache` or advance LRU ticks).
        if persist_state
            && let Some(cached) =
                self.try_cached_comparison(item_text, loaded_mtime, t0, compute_potential)
        {
            return Ok(cached);
        }

        let prev_loaded_path = self.loaded_path.clone();
        let prev_loaded_mtime = self.loaded_mtime;
        let pre_char_level = (self.character.level > 0).then_some(self.character.level as u32);
        let inline_potential = if compute_potential {
            self.prepare_inline_potential(item_text, loaded_mtime, pre_char_level)
        } else {
            None
        };

        let skip_base = !reloaded && !self.last_base_stats.is_empty();
        let mut rpc_params = json!({
            "text": item_text,
            "defaultFields": true,
            "skipBaseStats": skip_base,
        });
        if let Some((ref norm_text, _, expected_used_runes)) = inline_potential {
            rpc_params["potentialText"] = json!(norm_text);
            rpc_params["expectedUsedRunes"] = json!(expected_used_runes);
            let pinned_groups = self.pinned_rotation_groups();
            if !pinned_groups.is_empty() {
                rpc_params["pinnedRotationGroups"] = json!(pinned_groups);
            }
        }
        let raw = self.rpc("compare_item_raw", rpc_params)?;

        // Re-read build/profile/stage state AFTER rpc() in case bridge crash recovery reloaded the build.
        let post_loaded_path = self.loaded_path.clone();
        let post_loaded_mtime = self.loaded_mtime;
        let effective_reloaded = reloaded
            || post_loaded_path != prev_loaded_path
            || post_loaded_mtime != prev_loaded_mtime;
        let profile = self.active_profile();
        let weights = profile.effective_weights();
        let guide_stage_idx = self.parsed_guide.as_ref().map(|g| {
            pick_stage_index(
                g,
                self.character.level,
                self.stage_override.or(profile.guide_stage),
            )
        });
        let xml_path = post_loaded_path.unwrap_or_default();
        let build_file = xml_path.to_string_lossy().to_string();
        let build_name = self.active_build_name();
        let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;

        let mut result = self.build_comparison_from_raw_inner(
            item_text,
            &raw,
            None,
            None,
            &profile,
            &weights,
            guide_stage_idx,
            &build_file,
            &build_name,
            effective_reloaded,
            elapsed_ms,
            persist_state,
            false,
        )?;

        if compute_potential {
            self.attach_post_rpc_potential(
                item_text,
                &raw,
                inline_potential.as_ref(),
                pre_char_level,
                &mut result,
            );
            result.elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
        }

        if persist_state {
            let arc_out = Arc::new(result.clone());
            self.last_active_comparison = Some((item_text.to_string(), Arc::clone(&arc_out)));
            if let Some(mt) = post_loaded_mtime {
                self.cache_insert(&xml_path, mt, item_text.to_string(), &result);
            }
            self.persist_comparison(arc_out);
        }

        Ok(result)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_comparison_from_raw(
        &mut self,
        item_text: &str,
        raw: &Value,
        shared_base_stats: Option<&HashMap<String, f64>>,
        profile: &BuildProfile,
        weights: &ScoringWeights,
        guide_stage_idx: Option<usize>,
        build_file: &str,
        build_name: &str,
        reloaded: bool,
        elapsed_ms: f64,
    ) -> Result<ComparisonResult, PobError> {
        self.build_comparison_from_raw_inner(
            item_text,
            raw,
            shared_base_stats,
            None,
            profile,
            weights,
            guide_stage_idx,
            build_file,
            build_name,
            reloaded,
            elapsed_ms,
            true,
            false,
        )
    }

    fn resolve_slot_unequips_offhand(
        &self,
        comp: &Value,
        slot_name: &str,
        item_type: &str,
    ) -> Option<String> {
        // Respect Lua's explicit `"unequipsOffhand": ""` (key present, empty string) so
        // keystones like Giant's Blood / Instruments of Power aren't overridden by Rust's fallback.
        match comp.get("unequipsOffhand") {
            Some(v) if v.is_string() => {
                let s = v.as_str().unwrap_or("");
                if s.is_empty() {
                    None
                } else {
                    Some(s.to_string())
                }
            }
            Some(v) if v.is_null() => None,
            _ => {
                let offhand_slot = match slot_name {
                    "Weapon 1" => Some("Weapon 2"),
                    "Weapon 1 Swap" => Some("Weapon 2 Swap"),
                    "Weapon 1 Set 3" => Some("Weapon 2 Set 3"),
                    _ => None,
                };
                if let Some(oh_slot) = offhand_slot
                    && is_two_hand_type(item_type)
                    && let Some((oh_name, oh_type)) = self.equipped_items.get(oh_slot)
                {
                    let bow_quiver = contains_ascii_ci(item_type, "bow")
                        && !contains_ascii_ci(item_type, "crossbow")
                        && oh_type.eq_ignore_ascii_case("quiver");
                    if !oh_name.is_empty() && !bow_quiver {
                        return Some(oh_name.clone());
                    }
                }
                None
            }
        }
    }

    fn resolve_slot_guide_and_affixes(
        &self,
        slot_name: &str,
        slot_base_stats: &HashMap<String, f64>,
        has_custom_base_stats: bool,
        ctx: &RawSlotEvalCtx<'_>,
        item_meta: &mut ItemMeta,
        caches: &mut SlotEvalCaches,
    ) -> (Option<GuideItemMatch>, Vec<RankedAffix>) {
        let norm_slot = normalize_pob_slot(slot_name);
        let guide_match = caches
            .guide_matches
            .entry(norm_slot.clone())
            .or_insert_with(|| {
                self.evaluate_slot_guide_or_auto_match(slot_name, item_meta, ctx.guide_stage_idx)
            })
            .clone();

        let ranked_affixes = if has_custom_base_stats {
            rank_item_affixes(
                slot_name,
                item_meta,
                slot_base_stats,
                &ctx.profile.pinned_stats,
                guide_match.as_ref(),
                ctx.item_text,
            )
        } else {
            caches
                .affixes
                .entry(norm_slot)
                .or_insert_with(|| {
                    rank_item_affixes(
                        slot_name,
                        item_meta,
                        slot_base_stats,
                        &ctx.profile.pinned_stats,
                        guide_match.as_ref(),
                        ctx.item_text,
                    )
                })
                .clone()
        };

        // Fill open_prefixes / open_suffixes from classified affixes if Lua didn't provide them
        if item_meta.props.open_prefixes.is_none() && item_meta.props.open_suffixes.is_none() {
            let (op, os) = count_open_affixes(
                item_meta.rarity.as_str(),
                &item_meta.item_type,
                &ranked_affixes,
                ctx.item_text,
            );
            item_meta.props.open_prefixes = op;
            item_meta.props.open_suffixes = os;
        }
        (guide_match, ranked_affixes)
    }

    fn evaluate_raw_slot_comparison(
        &self,
        comp: &Value,
        ctx: &RawSlotEvalCtx<'_>,
        item_meta: &mut ItemMeta,
        caches: &mut SlotEvalCaches,
    ) -> SlotEvaluation {
        let simulated_socket = comp
            .get("simulatedSocket")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let slot_name = if simulated_socket {
            "Jewel Socket (Preview)".to_string()
        } else {
            comp.get("slot")
                .and_then(|v| v.as_str())
                .unwrap_or("Slot")
                .to_string()
        };
        let equipped_name = comp
            .get("equippedItemName")
            .and_then(|v| v.as_str())
            .unwrap_or("(empty)")
            .to_string();
        let new_stats = f64_map(comp.get("newStats").unwrap_or(&Value::Null));
        let unequips_offhand =
            self.resolve_slot_unequips_offhand(comp, &slot_name, &item_meta.item_type);

        let comp_base_stats_owned = comp
            .get("baseStats")
            .filter(|v| v.is_object())
            .map(f64_map)
            .filter(|m| !m.is_empty());
        let slot_shared_base_skills = if comp.get("baseStats").is_some_and(Value::is_object) {
            None
        } else {
            ctx.shared_base_skills
        };
        let skills = parse_comp_skills_with_base(comp, slot_shared_base_skills);
        let slot_base_stats: &HashMap<String, f64> =
            comp_base_stats_owned.as_ref().unwrap_or(ctx.base_stats_ref);

        let (guide_match, ranked_affixes) = self.resolve_slot_guide_and_affixes(
            &slot_name,
            slot_base_stats,
            comp_base_stats_owned.is_some(),
            ctx,
            item_meta,
            caches,
        );

        let slot_meta_override = resolve_slot_meta_override(
            comp,
            item_meta,
            ctx.req_hints,
            slot_base_stats,
            &new_stats,
            ctx.clip,
        );
        let slot_meta = slot_meta_override.as_ref().unwrap_or(item_meta);

        let copied_anoint = comp
            .get("copiedAnoint")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut eval = evaluate_slot_with_rotation(
            &self.character,
            slot_meta,
            ctx.weights,
            guide_match,
            ranked_affixes,
            slot_name,
            equipped_name,
            unequips_offhand,
            slot_base_stats,
            new_stats,
            skills,
            Some(&ctx.rot_ctx),
        );
        eval.simulated_socket = simulated_socket;
        eval.copied_anoint = copied_anoint;
        if simulated_socket {
            eval.blockers.insert(
                0,
                "No Jewel socket allocated on your tree yet: simulated in 1 open socket"
                    .to_string(),
            );
        }
        eval.tier_report = Some(tiering::evaluate_upgrade_tier_with_stats(
            &self.character,
            slot_meta,
            &eval.slot,
            &eval.deltas,
            &eval.skills,
            &eval.blockers,
            eval.potential.as_ref(),
            &ctx.profile.preset,
            Some(&self.encounter_bench),
            &self.slot_leverage,
            Some(slot_base_stats),
            Some(&eval.new_stats),
        ));
        eval.breakage = breakage::analyze_slot_breakage_with_meta(
            &eval,
            slot_meta,
            slot_base_stats,
            ctx.breakage_econ,
        );
        if let Some(sb) = comp_base_stats_owned {
            eval.slot_base_stats = sb;
        }
        eval.upgrade_focus = if let (Some(rep), Some(pd)) = (
            self.cached_archetype_report.as_ref(),
            ctx.parsed_demand.as_ref(),
        ) {
            Some(classify_slot_upgrade_focus(ctx.atlas, rep, pd, &eval))
        } else {
            None
        };
        if ctx.batch_slim {
            trim_cached_slot_new_stats(&mut eval.new_stats);
        }
        eval
    }

    fn resolve_raw_base_stats(
        &mut self,
        raw: &Value,
        shared_base_stats: Option<&HashMap<String, f64>>,
        update_base_stats: bool,
        batch_slim: bool,
    ) -> Option<HashMap<String, f64>> {
        let parsed_raw_base_stats = raw
            .get("baseStats")
            .filter(|v| v.is_object())
            .map(f64_map)
            .filter(|m| !m.is_empty());
        if let Some(ref parsed) = parsed_raw_base_stats
            && update_base_stats
        {
            self.last_base_stats = parsed.clone();
        }
        if batch_slim {
            parsed_raw_base_stats
        } else if let Some(parsed) = parsed_raw_base_stats {
            Some(parsed)
        } else if let Some(sb) = shared_base_stats {
            Some(sb.clone())
        } else {
            Some(self.last_base_stats.clone())
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_comparison_from_raw_inner(
        &mut self,
        item_text: &str,
        raw: &Value,
        shared_base_stats: Option<&HashMap<String, f64>>,
        shared_base_skills: Option<&[SharedBaseSkill]>,
        profile: &BuildProfile,
        weights: &ScoringWeights,
        guide_stage_idx: Option<usize>,
        build_file: &str,
        build_name: &str,
        reloaded: bool,
        elapsed_ms: f64,
        update_base_stats: bool,
        batch_slim: bool,
    ) -> Result<ComparisonResult, PobError> {
        let breakage_econ = self.breakage_economy_snapshot();
        let header = parse_item_header(item_text);
        let owned_base_stats =
            self.resolve_raw_base_stats(raw, shared_base_stats, update_base_stats, batch_slim);
        let base_stats_ref: &HashMap<String, f64> = owned_base_stats
            .as_ref()
            .or(shared_base_stats)
            .unwrap_or(&self.last_base_stats);

        let clip = parse_clipboard_item_extras(item_text);
        let item_props = parse_raw_item_props(raw, &clip);
        let comps = raw
            .get("comparisons")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (mut item_meta, req_hints) =
            parse_raw_item_meta(raw, comps, base_stats_ref, &clip, item_props);

        // Deduplicate guide_match and ranked_affixes across symmetric slots (e.g. Ring 1 & Ring 2)
        let mut caches = SlotEvalCaches::default();

        // Pure-Rust cross-build meta demand & per-slot archetype focus (< 0.1 ms, zero Lua calls).
        // Skipped in `batch_slim` mode since Trade Page Ranker doesn't consume item_demand or upgrade_focus.
        let atlas = archetypes::BuildArchetypeAtlas::embedded();
        let (parsed_demand, item_demand) = if batch_slim {
            (None, None)
        } else {
            let parsed = archetypes::ParsedDemandItem::from_clipboard(item_text);
            let demand = atlas.match_item_to_archetypes(&parsed);
            (Some(parsed), Some(demand))
        };

        let slot_ctx = RawSlotEvalCtx {
            item_text,
            base_stats_ref,
            shared_base_skills,
            profile,
            weights,
            guide_stage_idx,
            clip: &clip,
            req_hints,
            rot_ctx: self.build_rotation_context(),
            breakage_econ: breakage_econ.as_deref(),
            atlas,
            parsed_demand,
            batch_slim,
        };

        let mut slots = Vec::with_capacity(comps.len());
        for comp in comps {
            slots.push(self.evaluate_raw_slot_comparison(
                comp,
                &slot_ctx,
                &mut item_meta,
                &mut caches,
            ));
        }

        if slots.is_empty() {
            return Err(PobError::Invalid(
                "no compatible equipment slot found".to_string(),
            ));
        }

        let best_slot_index = select_best_slot_index(&slots);

        Ok(ComparisonResult {
            ok: true,
            error: None,
            timestamp: now_epoch_f64(),
            elapsed_ms,
            reloaded_build: reloaded,
            build_file: build_file.to_string(),
            build_name: build_name.to_string(),
            profile_name: profile.build_match.clone(),
            preset_name: profile.preset.clone(),
            pinned_stats: profile.pinned_stats.clone(),
            character: self.character.clone(),
            item_header: header,
            item_meta,
            candidate_raw: item_text.to_string(),
            best_slot_index,
            slots,
            base_stats: if batch_slim {
                HashMap::new()
            } else {
                owned_base_stats.unwrap_or_default()
            },
            guide_progress: if batch_slim {
                None
            } else {
                self.current_guide_progress()
            },
            sync_info: self.sync_info(),
            waystone: None,
            price: None,
            price_only: false,
            sell_threshold_ex: None,
            sell_hint: None,
            sell_strictness: None,
            archetype_report: if batch_slim {
                None
            } else {
                self.cached_archetype_report.clone()
            },
            item_demand,
            base_craft_hint: None,
        })
    }
}

#[derive(Default)]
struct SlotEvalCaches {
    guide_matches: HashMap<String, Option<GuideItemMatch>>,
    affixes: HashMap<String, Vec<RankedAffix>>,
}

#[derive(Clone, Copy)]
struct RawAttrReqHints {
    has_computed: bool,
    req_str: Option<i64>,
    req_dex: Option<i64>,
    req_int: Option<i64>,
}

struct RawSlotEvalCtx<'a> {
    item_text: &'a str,
    base_stats_ref: &'a HashMap<String, f64>,
    shared_base_skills: Option<&'a [SharedBaseSkill]>,
    profile: &'a BuildProfile,
    weights: &'a ScoringWeights,
    guide_stage_idx: Option<usize>,
    clip: &'a item_parse::ClipboardItemExtras,
    req_hints: RawAttrReqHints,
    rot_ctx: crate::scoring::RotationContext<'a>,
    breakage_econ: Option<&'a poe2_price::economy::EconomySnapshot>,
    atlas: &'a archetypes::BuildArchetypeAtlas,
    parsed_demand: Option<archetypes::ParsedDemandItem>,
    batch_slim: bool,
}

fn parse_raw_item_props(raw: &Value, clip: &item_parse::ClipboardItemExtras) -> ItemProps {
    let ip = raw.get("itemProps").unwrap_or(&Value::Null);
    let mods_len = ip
        .get("mods")
        .and_then(|v| v.as_array())
        .map_or(0, Vec::len);
    let mut raw_mods = Vec::with_capacity(mods_len);
    let mut flat_mods = Vec::with_capacity(mods_len);
    let mut rune_mod_count = 0i64;
    if let Some(arr) = ip.get("mods").and_then(|v| v.as_array()) {
        for x in arr {
            if let Some(s) = x.as_str() {
                if is_property_line(s) {
                    continue;
                }
                flat_mods.push(s.to_string());
                raw_mods.push(RawMod {
                    line: s.to_string(),
                    kind: ModKind::Explicit,
                });
            } else if let Some(obj) = x.as_object() {
                let line = obj
                    .get("line")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let kind = ModKind::from_wire_str(
                    obj.get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("explicit"),
                );
                if kind == ModKind::Rune {
                    rune_mod_count += 1;
                }
                if !line.is_empty() && !is_property_line(&line) {
                    flat_mods.push(line.clone());
                    raw_mods.push(RawMod { line, kind });
                }
            }
        }
    }

    let lua_sockets = ip.get("sockets").and_then(|v| v.as_i64()).unwrap_or(0);
    let total_sockets = lua_sockets.max(clip.sockets);
    let lua_corrupted = ip
        .get("corrupted")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || ip
            .get("mirrored")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        || ip
            .get("sanctified")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let corrupted = lua_corrupted || clip.corrupted;
    let item_level = ip
        .get("itemLevel")
        .and_then(|v| v.as_i64())
        .filter(|&v| v > 0)
        .unwrap_or(clip.item_level);
    let lua_rune_count = ip.get("runeCount").and_then(|v| v.as_i64());
    let raw_runes = lua_rune_count.unwrap_or_else(|| rune_mod_count.max(clip.est_runes));
    let rune_count = if total_sockets > 0 {
        raw_runes.min(total_sockets)
    } else {
        raw_runes
    };
    let empty_sockets = ip
        .get("emptySockets")
        .and_then(|v| v.as_i64())
        .map(|e| e.min((total_sockets - rune_count).max(0)))
        .unwrap_or_else(|| (total_sockets - rune_count).max(0));

    ItemProps {
        quality: ip.get("quality").and_then(|v| v.as_i64()).unwrap_or(0),
        armour: ip.get("armour").and_then(|v| v.as_f64()).unwrap_or(0.0),
        evasion: ip.get("evasion").and_then(|v| v.as_f64()).unwrap_or(0.0),
        energy_shield: ip
            .get("energyShield")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        block_chance: ip
            .get("blockChance")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        phys_dps: ip.get("pDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
        ele_dps: ip.get("eDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
        chaos_dps: ip.get("cDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
        total_dps: ip.get("totalDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
        sockets: total_sockets,
        mods: flat_mods,
        raw_mods,
        corrupted,
        item_level,
        rune_count,
        open_prefixes: ip
            .get("openPrefixes")
            .and_then(|v| v.as_u64())
            .map(|v| v as u8),
        open_suffixes: ip
            .get("openSuffixes")
            .and_then(|v| v.as_u64())
            .map(|v| v as u8),
        empty_sockets,
    }
}

fn parse_raw_item_meta(
    raw: &Value,
    comps: &[Value],
    base_stats_ref: &HashMap<String, f64>,
    clip: &item_parse::ClipboardItemExtras,
    item_props: ItemProps,
) -> (ItemMeta, RawAttrReqHints) {
    let raw_has_computed = raw
        .get("hasComputedReqs")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let first_comp_has_computed = comps
        .first()
        .and_then(|c| c.get("hasComputedReqs"))
        .and_then(|v| v.as_bool())
        .unwrap_or(raw_has_computed);
    let first_comp_ignores = comps
        .first()
        .and_then(|c| c.get("ignoreAttrReqs"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let first_comp_str_satisfies = comps
        .first()
        .and_then(|c| c.get("strSatisfiesReqs"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let raw_req_lvl = raw.get("reqLevel").and_then(|v| v.as_i64()).unwrap_or(0);
    let req_hints = RawAttrReqHints {
        has_computed: raw_has_computed,
        req_str: raw.get("reqStr").and_then(|v| v.as_i64()),
        req_dex: raw.get("reqDex").and_then(|v| v.as_i64()),
        req_int: raw.get("reqInt").and_then(|v| v.as_i64()),
    };
    let base_ignores_attr = first_comp_ignores
        || (comps.is_empty()
            && base_stats_ref
                .get("IgnoreAttributeRequirements")
                .copied()
                .is_some_and(|v| v > 0.5));
    let (top_req_str, top_req_dex, top_req_int) = resolve_lua_attr_reqs(
        req_hints.req_str,
        req_hints.req_dex,
        req_hints.req_int,
        first_comp_has_computed,
        base_ignores_attr,
        first_comp_str_satisfies,
        clip,
    );
    let item_meta = ItemMeta {
        item_name: raw
            .get("itemName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        base_name: raw
            .get("baseName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        item_type: raw
            .get("itemType")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        rarity: ItemRarity::from_str_lossy(
            raw.get("rarity").and_then(|v| v.as_str()).unwrap_or(""),
        ),
        req_level: if raw_req_lvl > 0 {
            raw_req_lvl
        } else {
            clip.req_level
        },
        req_str: top_req_str,
        req_dex: top_req_dex,
        req_int: top_req_int,
        props: item_props,
    };
    (item_meta, req_hints)
}

fn resolve_slot_meta_override(
    comp: &Value,
    item_meta: &ItemMeta,
    req_hints: RawAttrReqHints,
    slot_base_stats: &HashMap<String, f64>,
    new_stats: &HashMap<String, f64>,
    clip: &item_parse::ClipboardItemExtras,
) -> Option<ItemMeta> {
    let comp_ignores_attr = comp
        .get("ignoreAttrReqs")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || if !new_stats.is_empty() {
            new_stats
                .get("IgnoreAttributeRequirements")
                .copied()
                .is_some_and(|v| v > 0.5)
        } else {
            slot_base_stats
                .get("IgnoreAttributeRequirements")
                .copied()
                .is_some_and(|v| v > 0.5)
        };
    let comp_str_satisfies = comp
        .get("strSatisfiesReqs")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let comp_has_computed = comp
        .get("hasComputedReqs")
        .and_then(|v| v.as_bool())
        .unwrap_or(req_hints.has_computed);
    let lua_slot_str = comp
        .get("reqStr")
        .and_then(|v| v.as_i64())
        .or(req_hints.req_str);
    let lua_slot_dex = comp
        .get("reqDex")
        .and_then(|v| v.as_i64())
        .or(req_hints.req_dex);
    let lua_slot_int = comp
        .get("reqInt")
        .and_then(|v| v.as_i64())
        .or(req_hints.req_int);
    let (slot_req_str, slot_req_dex, slot_req_int) = resolve_lua_attr_reqs(
        lua_slot_str,
        lua_slot_dex,
        lua_slot_int,
        comp_has_computed,
        comp_ignores_attr,
        comp_str_satisfies,
        clip,
    );
    if slot_req_str != item_meta.req_str
        || slot_req_dex != item_meta.req_dex
        || slot_req_int != item_meta.req_int
    {
        Some(ItemMeta {
            req_str: slot_req_str,
            req_dex: slot_req_dex,
            req_int: slot_req_int,
            ..item_meta.clone()
        })
    } else {
        None
    }
}

fn select_best_slot_index(slots: &[SlotEvaluation]) -> usize {
    // Prefer usable slots over unusable slots, ranking by tier_report.net_score when present
    // (falling back to legacy score) and guarding against NaN/Inf.
    slots
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let a_usable = a.decision != SlotDecision::Unusable
                && a.tier_report
                    .as_ref()
                    .is_none_or(|tr| tr.tier_code != UpgradeTierCode::Blocked);
            let b_usable = b.decision != SlotDecision::Unusable
                && b.tier_report
                    .as_ref()
                    .is_none_or(|tr| tr.tier_code != UpgradeTierCode::Blocked);
            a_usable.cmp(&b_usable).then_with(|| {
                let raw_a = a
                    .tier_report
                    .as_ref()
                    .map(|tr| tr.net_score)
                    .unwrap_or(a.score);
                let raw_b = b
                    .tier_report
                    .as_ref()
                    .map(|tr| tr.net_score)
                    .unwrap_or(b.score);
                let sa = if raw_a.is_finite() {
                    raw_a
                } else {
                    f64::NEG_INFINITY
                };
                let sb = if raw_b.is_finite() {
                    raw_b
                } else {
                    f64::NEG_INFINITY
                };
                sa.total_cmp(&sb)
            })
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}

pub(super) struct SharedBaseSkill {
    pub index: i64,
    pub name: String,
    pub is_main: bool,
    pub include_in_full_dps: bool,
    pub base_dps: f64,
    pub base_avg_hit: f64,
    pub base_ignite_dps: f64,
    pub base_bleed_dps: f64,
    pub base_poison_dps: f64,
    pub base_dot_dps: f64,
    pub base_speed: f64,
    pub base_hit_chance: f64,
    pub base_crit_chance: f64,
    pub base_crit_multi: f64,
    pub base_mana_cost: f64,
    pub base_aoe_mod: f64,
}

pub(super) fn parse_shared_base_skills(val: &Value) -> Option<Vec<SharedBaseSkill>> {
    let arr = val.get("baseSkills")?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for sk in arr {
        out.push(SharedBaseSkill {
            index: sk.get("index").and_then(|v| v.as_i64()).unwrap_or(0),
            name: sk
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Skill")
                .to_string(),
            is_main: sk.get("isMain").and_then(|v| v.as_bool()).unwrap_or(false),
            include_in_full_dps: sk
                .get("includeInFullDPS")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            base_dps: sk.get("baseDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_avg_hit: sk.get("baseAvgHit").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_ignite_dps: sk
                .get("baseIgniteDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_bleed_dps: sk
                .get("baseBleedDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_poison_dps: sk
                .get("basePoisonDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_dot_dps: sk.get("baseDotDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_speed: sk.get("baseSpeed").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_hit_chance: sk
                .get("baseHitChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_crit_chance: sk
                .get("baseCritChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_crit_multi: sk
                .get("baseCritMulti")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_mana_cost: sk
                .get("baseManaCost")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_aoe_mod: sk.get("baseAoeMod").and_then(|v| v.as_f64()).unwrap_or(1.0),
        });
    }
    Some(out)
}

pub(super) fn resolve_lua_attr_reqs(
    lua_str: Option<i64>,
    lua_dex: Option<i64>,
    lua_int: Option<i64>,
    has_computed_reqs: bool,
    ignores_attr: bool,
    str_satisfies: bool,
    clip: &item_parse::ClipboardItemExtras,
) -> (i64, i64, i64) {
    if ignores_attr {
        return (0, 0, 0);
    }
    let s = lua_str.unwrap_or(0).max(0);
    let d = lua_dex.unwrap_or(0).max(0);
    let i = lua_int.unwrap_or(0).max(0);
    if has_computed_reqs {
        return (s, d, i);
    }
    if str_satisfies {
        let eff_s = if s > 0 { s } else { clip.req_str };
        return (eff_s, d, i);
    }
    if s > 0 || d > 0 || i > 0 {
        return (s, d, i);
    }
    (clip.req_str, clip.req_dex, clip.req_int)
}

pub(super) fn parse_comp_skills(comp: &Value) -> Vec<SkillDelta> {
    parse_comp_skills_with_base(comp, None)
}

pub(super) fn parse_comp_skills_with_base(
    comp: &Value,
    shared_base: Option<&[SharedBaseSkill]>,
) -> Vec<SkillDelta> {
    let Some(arr) = comp.get("skills").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut skills = Vec::with_capacity(arr.len());
    for (pos, sk) in arr.iter().enumerate() {
        let index = sk.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
        // Only inherit from `shared_base` for compact wire entries that omit inline base fields
        // (`baseDps` absent). Full skill entries (such as non-default weapon-swap baselines) omit
        // zero `base*DotDps` keys to save wire bytes and must never inherit Weapon Set 1 DoTs.
        let base_ref = if sk.get("baseDps").is_none() {
            shared_base.and_then(|bs| {
                bs.get(pos)
                    .filter(|b| b.index == index)
                    .or_else(|| bs.iter().find(|b| b.index == index))
            })
        } else {
            None
        };
        let base_dps = sk
            .get("baseDps")
            .and_then(|v| v.as_f64())
            .or_else(|| base_ref.map(|b| b.base_dps))
            .unwrap_or(0.0);
        let new_dps = sk.get("newDps").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let delta = new_dps - base_dps;
        let pct = if base_dps > 0.0 {
            delta / base_dps * 100.0
        } else if new_dps > 0.0 {
            100.0
        } else {
            0.0
        };
        skills.push(SkillDelta {
            index,
            name: sk
                .get("name")
                .and_then(|v| v.as_str())
                .or_else(|| base_ref.map(|b| b.name.as_str()))
                .unwrap_or("Skill")
                .to_string(),
            is_main: sk
                .get("isMain")
                .and_then(|v| v.as_bool())
                .or_else(|| base_ref.map(|b| b.is_main))
                .unwrap_or(false),
            include_in_full_dps: sk
                .get("includeInFullDPS")
                .and_then(|v| v.as_bool())
                .or_else(|| base_ref.map(|b| b.include_in_full_dps))
                .unwrap_or(false),
            in_rotation: false,
            base_dps,
            new_dps,
            dps_delta: delta,
            dps_pct: pct,
            base_avg_hit: sk
                .get("baseAvgHit")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_avg_hit))
                .unwrap_or(0.0),
            new_avg_hit: sk.get("newAvgHit").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_ignite_dps: sk
                .get("baseIgniteDps")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_ignite_dps))
                .unwrap_or(0.0),
            new_ignite_dps: sk
                .get("newIgniteDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_bleed_dps: sk
                .get("baseBleedDps")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_bleed_dps))
                .unwrap_or(0.0),
            new_bleed_dps: sk
                .get("newBleedDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_poison_dps: sk
                .get("basePoisonDps")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_poison_dps))
                .unwrap_or(0.0),
            new_poison_dps: sk
                .get("newPoisonDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_dot_dps: sk
                .get("baseDotDps")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_dot_dps))
                .unwrap_or(0.0),
            new_dot_dps: sk.get("newDotDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_speed: sk
                .get("baseSpeed")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_speed))
                .unwrap_or(0.0),
            new_speed: sk.get("newSpeed").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_hit_chance: sk
                .get("baseHitChance")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_hit_chance))
                .unwrap_or(0.0),
            new_hit_chance: sk
                .get("newHitChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_crit_chance: sk
                .get("baseCritChance")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_crit_chance))
                .unwrap_or(0.0),
            new_crit_chance: sk
                .get("newCritChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_crit_multi: sk
                .get("baseCritMulti")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_crit_multi))
                .unwrap_or(0.0),
            new_crit_multi: sk
                .get("newCritMulti")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_mana_cost: sk
                .get("baseManaCost")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_mana_cost))
                .unwrap_or(0.0),
            new_mana_cost: sk
                .get("newManaCost")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_aoe_mod: sk
                .get("baseAoeMod")
                .and_then(|v| v.as_f64())
                .or_else(|| base_ref.map(|b| b.base_aoe_mod))
                .unwrap_or(1.0),
            new_aoe_mod: sk.get("newAoeMod").and_then(|v| v.as_f64()).unwrap_or(1.0),
        });
    }
    skills
}

fn classify_slot_upgrade_focus(
    atlas: &archetypes::BuildArchetypeAtlas,
    report: &archetypes::BuildArchetypeReport,
    parsed: &archetypes::ParsedDemandItem,
    slot: &SlotEvaluation,
) -> UpgradeAxisFocus {
    atlas.classify_upgrade_focus(
        report,
        parsed,
        slot.deltas.dps_pct,
        slot.deltas.ehp_pct,
        slot.deltas.move_speed_pct,
        slot.deltas.new_aoe_mod - slot.deltas.old_aoe_mod,
    )
}

pub(super) fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{make_stub_engine, unique_test_dir};
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn r4_9_weapon_swap_full_skills_do_not_inherit_shared_dot_bases_while_compact_entries_do() {
        let batch_base = json!({
            "baseSkills": [{
                "index": 1,
                "name": "Gas Arrow",
                "isMain": true,
                "includeInFullDPS": true,
                "baseDps": 12000.0,
                "baseAvgHit": 1500.0,
                "baseIgniteDps": 3200.0,
                "baseBleedDps": 4100.0,
                "basePoisonDps": 5600.0,
                "baseDotDps": 12900.0,
                "baseSpeed": 2.4,
                "baseHitChance": 98.0,
                "baseCritChance": 15.0,
                "baseCritMulti": 2.5,
                "baseManaCost": 18.0,
                "baseAoeMod": 1.25
            }]
        });
        let shared = parse_shared_base_skills(&batch_base).expect("shared base skills parse");

        // 1. Direct parse_comp_skills_with_base: full skill with `baseDps` and omitted zero DoT
        // keys must NOT inherit Weapon Set 1 DoT values from `shared`.
        let swap_comp = json!({
            "slot": "Weapon 1 Swap",
            "equippedItemName": "Swap Staff",
            "baseStats": { "TotalDPS": 8000.0, "TotalEHP": 15000.0 },
            "newStats": { "TotalDPS": 9500.0, "TotalEHP": 15000.0 },
            "skills": [{
                "index": 1,
                "name": "Spark",
                "isMain": true,
                "includeInFullDPS": true,
                "baseDps": 8000.0,
                "newDps": 9500.0,
                "baseAvgHit": 2000.0,
                "newAvgHit": 2375.0,
                "baseSpeed": 4.0,
                "newSpeed": 4.0,
                "baseHitChance": 100.0,
                "newHitChance": 100.0,
                "baseCritChance": 20.0,
                "newCritChance": 22.0,
                "baseCritMulti": 3.0,
                "newCritMulti": 3.0,
                "baseManaCost": 24.0,
                "newManaCost": 24.0,
                "baseAoeMod": 1.0,
                "newAoeMod": 1.0
            }]
        });
        let direct_swap_skills = parse_comp_skills_with_base(&swap_comp, Some(&shared));
        assert_eq!(direct_swap_skills.len(), 1);
        let sk_direct = &direct_swap_skills[0];
        assert_eq!(sk_direct.name, "Spark");
        assert_eq!(sk_direct.base_dps, 8000.0);
        assert_eq!(sk_direct.base_ignite_dps, 0.0);
        assert_eq!(sk_direct.base_bleed_dps, 0.0);
        assert_eq!(sk_direct.base_poison_dps, 0.0);
        assert_eq!(sk_direct.base_dot_dps, 0.0);

        // 2. End-to-end build_comparison_from_raw_inner with both a compact Weapon Set 1 entry
        // (omitting `baseDps` and `baseStats`) and a non-default Weapon Set 2 swap entry (with
        // `baseStats` + inline `baseDps` and omitted zero `base*DotDps`).
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/SwapDot.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let shared_stats: HashMap<String, f64> =
            HashMap::from([("TotalDPS".into(), 12000.0), ("TotalEHP".into(), 15000.0)]);
        let raw = json!({
            "itemName": "Storm Staff",
            "baseName": "Voltaic Staff",
            "itemType": "Staff",
            "rarity": "Rare",
            "comparisons": [
                {
                    "slot": "Weapon 1",
                    "equippedItemName": "Main Bow",
                    "newStats": { "TotalDPS": 13500.0, "TotalEHP": 15000.0 },
                    "skills": [{
                        "index": 1,
                        "newDps": 13500.0,
                        "newAvgHit": 1700.0,
                        "newSpeed": 2.4,
                        "newHitChance": 98.0,
                        "newCritChance": 16.0,
                        "newCritMulti": 2.5,
                        "newManaCost": 18.0,
                        "newAoeMod": 1.25,
                        "newPoisonDps": 6100.0
                    }]
                },
                swap_comp
            ]
        });

        let res = eng
            .build_comparison_from_raw_inner(
                "Item Class: Staves\nRarity: Rare\nStorm Staff\nVoltaic Staff\n",
                &raw,
                Some(&shared_stats),
                Some(&shared),
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/SwapDot.xml",
                "SwapDot",
                false,
                1.0,
                true,
                true,
            )
            .expect("batch comparison succeeds");

        let w1 = res
            .slots
            .iter()
            .find(|s| s.slot == "Weapon 1")
            .expect("Weapon 1 slot present");
        assert_eq!(w1.skills.len(), 1);
        assert_eq!(w1.skills[0].name, "Gas Arrow");
        assert_eq!(w1.skills[0].base_dps, 12000.0);
        assert_eq!(w1.skills[0].base_ignite_dps, 3200.0);
        assert_eq!(w1.skills[0].base_bleed_dps, 4100.0);
        assert_eq!(w1.skills[0].base_poison_dps, 5600.0);
        assert_eq!(w1.skills[0].base_dot_dps, 12900.0);

        let w2 = res
            .slots
            .iter()
            .find(|s| s.slot == "Weapon 1 Swap")
            .expect("Weapon 1 Swap slot present");
        assert_eq!(w2.skills.len(), 1);
        assert_eq!(w2.skills[0].name, "Spark");
        assert_eq!(w2.skills[0].base_dps, 8000.0);
        assert_eq!(w2.skills[0].base_ignite_dps, 0.0);
        assert_eq!(w2.skills[0].base_bleed_dps, 0.0);
        assert_eq!(w2.skills[0].base_poison_dps, 0.0);
        assert_eq!(w2.skills[0].base_dot_dps, 0.0);
    }

    #[test]
    fn r9_new_1_batch_slim_cache_hit_backfills_item_demand_and_upgrade_focus() {
        let tmp_dir = unique_test_dir("r9-new-1-batch-slim-focus");
        let builds_dir = tmp_dir.join("builds");
        fs::create_dir_all(&builds_dir).unwrap();
        let xml_path = builds_dir.join("FocusBuild.xml");
        fs::write(
            &xml_path,
            "<PathOfBuilding2><Build level=\"88\"/></PathOfBuilding2>",
        )
        .unwrap();
        let mtime = fs::metadata(&xml_path).unwrap().modified().unwrap();
        let dir_mtime = fs::metadata(&builds_dir).unwrap().modified().ok();

        let mut eng = make_stub_engine(Some(xml_path.clone()), builds_dir.clone());
        eng.loaded_mtime = Some(mtime);
        eng.watched_build_dirs = vec![(builds_dir, dir_mtime)];
        eng.last_dir_scan = Some(Instant::now());
        eng.cached_archetype_report = Some(
            archetypes::BuildArchetypeAtlas::embedded()
                .detect_build_archetype(&archetypes::BuildDetectionInput::default()),
        );

        let ring_text = "\
Item Class: Rings
Rarity: Rare
Viper Loop
Breach Ring
--------
Requirements:
Level: 64
--------
+65 to maximum Life
+38% to Fire Resistance
+24% to Global Critical Strike Multiplier
";
        let raw = json!({
            "itemName": "Viper Loop",
            "baseName": "Breach Ring",
            "itemType": "Ring",
            "rarity": "Rare",
            "comparisons": [
                {
                    "slot": "Ring 1",
                    "equippedItemName": "Old Ring 1",
                    "newStats": { "TotalDPS": 12000.0, "TotalEHP": 22000.0, "Life": 3200.0 }
                },
                {
                    "slot": "Ring 2",
                    "equippedItemName": "Old Ring 2",
                    "newStats": { "TotalDPS": 11500.0, "TotalEHP": 21500.0, "Life": 3150.0 }
                }
            ]
        });
        let base_stats: HashMap<String, f64> = HashMap::from([
            ("TotalDPS".into(), 10000.0),
            ("TotalEHP".into(), 20000.0),
            ("Life".into(), 3000.0),
        ]);
        eng.last_base_stats = base_stats.clone();
        let profile = eng.active_profile();
        let weights = profile.effective_weights();

        // Populate compare_cache with a `batch_slim` result (item_demand = None, upgrade_focus = None).
        let slim = eng
            .build_comparison_from_raw_inner(
                ring_text,
                &raw,
                Some(&base_stats),
                None,
                &profile,
                &weights,
                None,
                &xml_path.to_string_lossy(),
                "FocusBuild",
                false,
                1.0,
                true,
                true,
            )
            .expect("batch_slim comparison succeeds");
        assert!(slim.item_demand.is_none());
        assert_eq!(slim.slots.len(), 2);
        assert!(slim.slots.iter().all(|s| s.upgrade_focus.is_none()));

        eng.cache_insert(&xml_path, mtime, ring_text.to_string(), &slim);

        // Single-item compare() hits the cached batch_slim entry and must backfill both
        // `item_demand` and every slot's `upgrade_focus`, persisting them back to compare_cache.
        let hit = eng.compare(ring_text);
        assert!(hit.ok, "cache-hit compare must succeed: {:?}", hit.error);
        assert!(
            hit.item_demand.is_some(),
            "cache-hit compare must backfill item_demand"
        );
        assert!(
            hit.slots.iter().all(|s| s.upgrade_focus.is_some()),
            "cache-hit compare must backfill slot.upgrade_focus for all slots"
        );

        let persisted = eng
            .compare_cache
            .get(ring_text)
            .map(|(_, v)| Arc::clone(v))
            .expect("enriched entry remains in compare_cache");
        assert!(persisted.item_demand.is_some());
        assert!(persisted.slots.iter().all(|s| s.upgrade_focus.is_some()));

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
