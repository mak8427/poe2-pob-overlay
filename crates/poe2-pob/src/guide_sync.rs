use crate::archetypes;
use crate::breakage;
use crate::cache::rehydrate_trimmed_new_stats_if_needed;
use crate::guide::{
    FetchedGuide, ParsedGuide, ParsedGuideStage, ResolvedGemMeta, ResolvedNodeMeta,
    cache_parsed_guide, compute_guide_progress, evaluate_item_against_guide, fetch_guide_unlocked,
    normalize_pob_slot, parse_pob_xml_guide, pick_stage_index, provider_for_pob_source,
    try_load_cached_or_local_guide,
};
use crate::item_parse::{parse_clipboard_item_extras, parse_lightweight_item_meta};
use crate::scoring::{RotationContext, evaluate_slot_with_rotation};
use crate::tiering;
use crate::{PobEngine, PobError};
use poe2_core::affix::rank_item_affixes;
use poe2_core::types::{
    ComparisonResult, GuideItemMatch, GuideMatch, GuideProgress, ItemMeta, SlotDecision,
    UpgradeTierCode,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

impl PobEngine {
    fn resolve_guide_metadata_for(&mut self, parsed: &ParsedGuide) {
        if self.loaded_path.is_none() {
            return;
        }
        let mut all_nodes = Vec::new();
        let mut node_seen = HashSet::new();
        let mut all_gems = Vec::new();
        let mut gem_seen = HashSet::new();
        for st in &parsed.stages {
            for &nid in &st.passive_order {
                if node_seen.insert(nid) {
                    all_nodes.push(nid);
                }
            }
            for grp in &st.skill_groups {
                if gem_seen.insert(grp.active_id.clone()) {
                    all_gems.push(grp.active_id.clone());
                }
                for sid in &grp.support_ids {
                    if gem_seen.insert(sid.clone()) {
                        all_gems.push(sid.clone());
                    }
                }
            }
        }

        if let Ok(meta) = self.rpc(
            "resolve_guide_metadata",
            json!({ "nodeIds": all_nodes, "gemIds": all_gems }),
        ) {
            self.guide_node_meta.clear();
            if let Some(nmap) = meta.get("nodes").and_then(|v| v.as_object()) {
                for (k, v) in nmap {
                    if let Ok(id) = k.parse::<i64>() {
                        let stats = v
                            .get("stats")
                            .and_then(|s| s.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        self.guide_node_meta.insert(
                            id,
                            ResolvedNodeMeta {
                                id,
                                name: v
                                    .get("name")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("Passive")
                                    .to_string(),
                                node_type: v
                                    .get("nodeType")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("Small")
                                    .to_string(),
                                stats,
                            },
                        );
                    }
                }
            }
            self.guide_gem_meta.clear();
            if let Some(gmap) = meta.get("gems").and_then(|v| v.as_object()) {
                for (k, v) in gmap {
                    self.guide_gem_meta.insert(
                        k.clone(),
                        ResolvedGemMeta {
                            name: v
                                .get("name")
                                .and_then(|x| x.as_str())
                                .unwrap_or(k)
                                .to_string(),
                            is_support: v
                                .get("isSupport")
                                .and_then(|x| x.as_bool())
                                .unwrap_or(false),
                        },
                    );
                }
            }
            self.guide_meta_resolved = true;
        }
    }

    pub fn loaded_guide_source(&self) -> Option<&str> {
        self.loaded_guide_src.as_deref()
    }

    pub fn pending_remote_guide_source(&self) -> Option<String> {
        let desired = self
            .active_profile()
            .guide_source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_string();
        if self.loaded_guide_src.as_deref().map(str::trim) == Some(desired.as_str())
            && self.parsed_guide.is_some()
        {
            return None;
        }
        Some(desired)
    }

    fn clear_loaded_guide(&mut self) {
        let had_guide = self.loaded_guide_src.is_some() || self.parsed_guide.is_some();
        self.loaded_guide_src = None;
        self.parsed_guide = None;
        self.guide_meta_resolved = false;
        self.guide_node_meta.clear();
        self.guide_gem_meta.clear();
        self.cached_guide_progress = None;
        if had_guide {
            self.stage_override = None;
            self.clear_compare_cache();
        }
    }

    pub fn apply_fetched_guide(
        &mut self,
        source: &str,
        fetched: FetchedGuide,
    ) -> Result<(), PobError> {
        self.apply_fetched_guide_opts(source, fetched, true)
    }

    pub fn apply_fetched_guide_opts(
        &mut self,
        source: &str,
        fetched: FetchedGuide,
        allow_stale_fallback: bool,
    ) -> Result<(), PobError> {
        #[cfg(test)]
        let cache_base = self.guide_cache_base.clone();
        #[cfg(not(test))]
        let cache_base: Option<std::path::PathBuf> = None;
        self.apply_fetched_guide_inner(source, fetched, allow_stale_fallback, cache_base.as_deref())
    }

    fn apply_fetched_guide_inner(
        &mut self,
        source: &str,
        fetched: FetchedGuide,
        allow_stale_fallback: bool,
        cache_base: Option<&Path>,
    ) -> Result<(), PobError> {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return Err(PobError::Invalid("empty guide source".to_string()));
        }
        let parsed = match fetched {
            FetchedGuide::Parsed(g) => g,
            FetchedGuide::PobCode { source_url, code } => {
                let decoded_res: Result<ParsedGuide, PobError> = self
                    .rpc("decode_pob_code", json!({ "code": code }))
                    .map_err(PobError::from)
                    .and_then(|res| {
                        let xml = res
                            .get("xml")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| {
                                PobError::Invalid("decode_pob_code returned no xml".to_string())
                            })?;
                        let provider = provider_for_pob_source(&source_url);
                        parse_pob_xml_guide(xml, &source_url, provider).map_err(PobError::from)
                    });
                match decoded_res {
                    Ok(parsed) => {
                        if let Some(base) = cache_base {
                            write_cached_guide_in(base, trimmed, &parsed);
                        } else {
                            cache_parsed_guide(trimmed, &parsed);
                        }
                        parsed
                    }
                    Err(e) => {
                        let cached = if allow_stale_fallback {
                            match cache_base {
                                Some(base) => read_cached_guide_fallback_in(base, trimmed),
                                None => read_cached_guide_fallback(trimmed),
                            }
                        } else {
                            None
                        };
                        if let Some(cached) = cached {
                            eprintln!(
                                "Warning: PoB code guide decode/parse failed ({e}); falling back to cached guide"
                            );
                            cached
                        } else {
                            return Err(e);
                        }
                    }
                }
            }
        };

        if self.loaded_guide_src.as_deref().map(str::trim) != Some(trimmed) {
            self.stage_override = None;
        }
        self.guide_meta_resolved = false;
        self.resolve_guide_metadata_for(&parsed);
        self.loaded_guide_src = Some(trimmed.to_string());
        self.parsed_guide = Some(parsed);
        self.clear_compare_cache();
        self.rebuild_guide_progress_cache();
        Ok(())
    }

    pub(super) fn sync_local_or_cached_guide(&mut self) {
        let profile = self.active_profile();
        let Some(desired) = profile
            .guide_source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            self.clear_loaded_guide();
            return;
        };

        if self.loaded_guide_src.as_deref().map(str::trim) == Some(desired.as_str())
            && self.parsed_guide.is_some()
        {
            if !self.guide_meta_resolved
                && self.loaded_path.is_some()
                && let Some(parsed) = self.parsed_guide.clone()
            {
                self.resolve_guide_metadata_for(&parsed);
                self.rebuild_guide_progress_cache();
                self.clear_compare_cache();
            }
            return;
        }

        if let Some(fetched) = try_load_cached_or_local_guide(&desired) {
            if let Err(e) = self.apply_fetched_guide(&desired, fetched) {
                eprintln!("Warning: failed to apply local/cached guide '{desired}': {e}");
                self.clear_loaded_guide();
            }
        } else if self.loaded_guide_src.as_deref().map(str::trim) != Some(desired.as_str()) {
            // Clear any stale guide from a different source while leaving `loaded_guide_src`
            // unmatching so `pending_remote_guide_source()` triggers off-lock background fetch.
            self.clear_loaded_guide();
        }
    }

    #[allow(dead_code)]
    pub fn ensure_guide_loaded(&mut self, force_refresh: bool) -> Result<(), PobError> {
        let profile = self.active_profile();
        let Some(src) = profile
            .guide_source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            self.clear_loaded_guide();
            return Ok(());
        };
        if !force_refresh
            && self.loaded_guide_src.as_deref().map(str::trim) == Some(src.as_str())
            && self.parsed_guide.is_some()
        {
            if !self.guide_meta_resolved
                && self.loaded_path.is_some()
                && let Some(parsed) = self.parsed_guide.clone()
            {
                self.resolve_guide_metadata_for(&parsed);
                self.rebuild_guide_progress_cache();
            }
            return Ok(());
        }

        let fetched = fetch_guide_unlocked(&src, force_refresh)?;
        self.apply_fetched_guide_opts(&src, fetched, !force_refresh)
    }

    pub(super) fn rebuild_guide_progress_cache(&mut self) {
        let Some(guide) = self.parsed_guide.as_ref() else {
            self.cached_guide_progress = None;
            return;
        };
        let profile = self.active_profile();
        let idx = pick_stage_index(
            guide,
            self.character.level,
            self.stage_override.or(profile.guide_stage),
        );
        self.cached_guide_progress = Some(compute_guide_progress(
            guide,
            &self.snapshot,
            idx,
            &self.guide_node_meta,
            &self.guide_gem_meta,
        ));
    }

    pub fn set_stage_override(&mut self, idx: Option<usize>) {
        if self.stage_override != idx {
            self.stage_override = idx;
            self.clear_compare_cache();
        }
        self.rebuild_guide_progress_cache();
    }

    /// Explicitly pin a skill into (`Some(true)`) or out of (`Some(false)`) the COMBO DPS
    /// rotation sum, or clear the user override (`None`) to return to PoB 2 SkillType auto-detection.
    pub fn set_rotation_override(&mut self, skill: &str, include: Option<bool>) {
        let key = skill.trim().to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        match include {
            Some(v) => {
                self.rotation_overrides.insert(key, v);
            }
            None => {
                self.rotation_overrides.remove(&key);
            }
        }
        self.clear_compare_cache();
    }

    /// Snapshots a cached comparison for `candidate_raw` (if present), applies `mutate(self)`
    /// (e.g., changing guide stage, clearing guide, or toggling a rotation skill), and
    /// re-evaluates the comparison in-memory with zero LuaJIT calls.
    pub fn mutate_and_reevaluate_cached<F>(
        &mut self,
        candidate_raw: &str,
        mutate: F,
    ) -> Option<ComparisonResult>
    where
        F: FnOnce(&mut Self),
    {
        let prev = if candidate_raw.is_empty() {
            None
        } else if let Some((ref active_raw, ref active_res)) = self.last_active_comparison
            && active_raw == candidate_raw
        {
            Some(active_res.clone())
        } else {
            self.compare_cache.get(candidate_raw).map(|(_, rc)| {
                let mut cloned = (**rc).clone();
                self.hydrate_cached_comparison(&mut cloned);
                cloned
            })
        };
        let prev_stamp = self.cache_stamp.clone();
        mutate(self);
        let mut res = prev?;
        res.guide_progress = self.current_guide_progress();
        res.archetype_report = self.current_archetype_report();
        self.reevaluate_comparison_for_stage(&mut res);
        self.last_active_comparison = Some((candidate_raw.to_string(), res.clone()));
        if let Some((xml_path, mtime, _)) = prev_stamp {
            self.cache_insert(&xml_path, mtime, candidate_raw.to_string(), &res);
        }
        Some(res)
    }

    pub(super) fn build_rotation_context(&self) -> RotationContext<'_> {
        RotationContext {
            skill_types_by_name: &self.cached_skill_types,
            user_overrides: &self.rotation_overrides,
        }
    }

    pub fn current_guide_progress(&self) -> Option<GuideProgress> {
        self.cached_guide_progress.clone()
    }

    pub fn current_archetype_report(&self) -> Option<archetypes::BuildArchetypeReport> {
        self.cached_archetype_report.clone()
    }

    pub(super) fn evaluate_slot_guide_or_auto_match(
        &self,
        slot: &str,
        item_meta: &ItemMeta,
        guide_stage_idx: Option<usize>,
    ) -> Option<GuideItemMatch> {
        if let (Some(g), Some(st_i)) = (&self.parsed_guide, guide_stage_idx)
            && let Some(gm) = evaluate_item_against_guide(g, st_i, slot, item_meta)
        {
            return Some(gm);
        }
        if let Some(ref auto_guide) = self.cached_auto_target_guide
            && let Some(gm) = evaluate_item_against_guide(auto_guide, 0, slot, item_meta)
        {
            return Some(gm);
        }
        if self.stat_sensitivities.is_empty() {
            return None;
        }
        let norm_slot = normalize_pob_slot(slot);
        let auto_targets = archetypes::auto_target_affixes_from_sensitivities(
            &norm_slot,
            &self.stat_sensitivities,
            &self.last_base_stats,
            &self.archetype_input.live_skills,
        );
        if auto_targets.is_empty() {
            return None;
        }
        let mut slot_affixes = HashMap::with_capacity(1);
        slot_affixes.insert(norm_slot, auto_targets);
        let auto_guide = ParsedGuide {
            title: "PoB Live Scaling".to_string(),
            provider: "pob2-live".to_string(),
            source_url: String::new(),
            stages: vec![ParsedGuideStage {
                name: "Auto Targets".to_string(),
                min_level: 1,
                max_level: 100,
                passive_order: Vec::new(),
                skill_groups: Vec::new(),
                slot_affixes,
                notes: Vec::new(),
            }],
        };
        evaluate_item_against_guide(&auto_guide, 0, slot, item_meta)
    }

    /// Re-evaluates how `raw_item` fits the currently selected guide stage for `slot`
    /// (falling back to live PoB sensitivity auto targets when no guide covers `slot`),
    /// without invoking LuaJIT.
    pub fn evaluate_slot_guide_match(&self, slot: &str, raw_item: &str) -> Option<GuideMatch> {
        let profile = self.active_profile();
        let stage_idx = self.parsed_guide.as_ref().map(|guide| {
            pick_stage_index(
                guide,
                self.character.level,
                self.stage_override.or(profile.guide_stage),
            )
        });
        let meta = parse_lightweight_item_meta(raw_item);
        self.evaluate_slot_guide_or_auto_match(slot, &meta, stage_idx)
    }

    /// Cleanly recomputes `guide_match`, `ranked_affixes`, `advice`, `score`, `verdict`,
    /// `badge`, `decision`, `blockers`, `tier_report`, and `best_slot_index` across an
    /// existing `ComparisonResult` when the active guide stage or rotation overrides change
    /// (zero LuaJIT calls!).
    pub fn reevaluate_comparison_for_stage(&self, result: &mut ComparisonResult) {
        let profile = self.active_profile();
        let weights = profile.effective_weights();
        let stage_idx = self.parsed_guide.as_ref().map(|guide| {
            pick_stage_index(
                guide,
                self.character.level,
                self.stage_override.or(profile.guide_stage),
            )
        });
        let rot_ctx = self.build_rotation_context();
        let base_stats = if !result.base_stats.is_empty() {
            &result.base_stats
        } else {
            &self.last_base_stats
        };

        let clip = parse_clipboard_item_extras(&result.candidate_raw);
        let meta_unpopulated = result.item_meta.item_name.is_empty()
            && result.item_meta.base_name.is_empty()
            && result.item_meta.req_level == 0
            && result.item_meta.req_str == 0
            && result.item_meta.req_dex == 0
            && result.item_meta.req_int == 0;
        for eval in &mut result.slots {
            rehydrate_trimmed_new_stats_if_needed(eval);
            let eff_base_stats = if !eval.slot_base_stats.is_empty() {
                &eval.slot_base_stats
            } else {
                base_stats
            };
            let ignores_attr = if !eval.new_stats.is_empty() {
                eval.new_stats
                    .get("IgnoreAttributeRequirements")
                    .copied()
                    .is_some_and(|v| v > 0.5)
            } else {
                eff_base_stats
                    .get("IgnoreAttributeRequirements")
                    .copied()
                    .is_some_and(|v| v > 0.5)
            };
            let mut eff_meta = result.item_meta.clone();
            if eff_meta.req_level == 0 && meta_unpopulated {
                eff_meta.req_level = clip.req_level;
            }
            if ignores_attr {
                eff_meta.req_str = 0;
                eff_meta.req_dex = 0;
                eff_meta.req_int = 0;
            } else if meta_unpopulated {
                // Only fall back to clipboard requirements when item_meta was not populated by PoB;
                // never clobber PoB-computed reduced/converted/Jarngreipr requirements!
                eff_meta.req_str = clip.req_str;
                eff_meta.req_dex = clip.req_dex;
                eff_meta.req_int = clip.req_int;
            }
            let guide_match =
                self.evaluate_slot_guide_or_auto_match(&eval.slot, &eff_meta, stage_idx);
            let ranked_affixes = rank_item_affixes(
                &eval.slot,
                &eff_meta,
                eff_base_stats,
                &profile.pinned_stats,
                guide_match.as_ref(),
                &result.candidate_raw,
            );
            let prev_potential = eval.potential.clone();
            let prev_sim = eval.simulated_socket;
            let prev_focus = eval.upgrade_focus.clone();
            let prev_slot_base = eval.slot_base_stats.clone();
            let prev_copied_anoint = eval.copied_anoint.clone();
            let prev_pot_label = eval
                .tier_report
                .as_ref()
                .and_then(|tr| tr.potential_tier_label.clone());

            let mut updated = evaluate_slot_with_rotation(
                &self.character,
                &eff_meta,
                &weights,
                guide_match,
                ranked_affixes,
                eval.slot.clone(),
                eval.equipped_name.clone(),
                eval.unequips_offhand.clone(),
                eff_base_stats,
                eval.new_stats.clone(),
                eval.skills.clone(),
                Some(&rot_ctx),
            );
            updated.slot_base_stats = prev_slot_base;
            updated.simulated_socket = prev_sim;
            updated.copied_anoint = prev_copied_anoint;
            if prev_sim {
                updated.blockers.insert(
                    0,
                    "No Jewel socket allocated on your tree yet: simulated in 1 open socket"
                        .to_string(),
                );
            }
            updated.potential = prev_potential;
            let mut tr = tiering::evaluate_upgrade_tier_with_stats(
                &self.character,
                &eff_meta,
                &updated.slot,
                &updated.deltas,
                &updated.skills,
                &updated.blockers,
                updated.potential.as_ref(),
                &profile.preset,
                Some(&self.encounter_bench),
                &self.slot_leverage,
                Some(eff_base_stats),
                Some(&updated.new_stats),
            );
            if updated.potential.is_none() {
                tr.potential_tier_label = prev_pot_label;
            }
            updated.tier_report = Some(tr);
            updated.upgrade_focus = prev_focus;
            updated.breakage = breakage::analyze_slot_breakage_with_meta(
                &updated,
                &eff_meta,
                eff_base_stats,
                self.cached_breakage_economy_ref(),
            );
            *eval = updated;
        }

        if !result.slots.is_empty() {
            result.best_slot_index = result
                .slots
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
                .unwrap_or(0);
        }
        result.guide_progress = self.current_guide_progress();
    }
}

fn guide_cache_key(source: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in source.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}.json")
}

fn read_cached_guide_fallback_in(cache_base: &Path, src: &str) -> Option<ParsedGuide> {
    let cfile = cache_base.join("guides").join(guide_cache_key(src));
    let raw = fs::read_to_string(&cfile).ok()?;
    let parsed = serde_json::from_str::<ParsedGuide>(&raw).ok()?;
    let has_content = parsed.stages.iter().any(|s| {
        !s.passive_order.is_empty() || !s.skill_groups.is_empty() || !s.slot_affixes.is_empty()
    });
    has_content.then_some(parsed)
}

pub(super) fn write_cached_guide_in(cache_base: &Path, src: &str, parsed: &ParsedGuide) {
    let dir = cache_base.join("guides");
    if fs::create_dir_all(&dir).is_ok()
        && let Ok(body) = serde_json::to_string(parsed)
    {
        let _ = fs::write(dir.join(guide_cache_key(src)), body);
    }
}

/// Reads any existing disk-cached guide (even if stale past the 24h TTL) matching
/// `crate::guide::cache_parsed_guide`'s exact path & content check, so PoB code decode/parse
/// failures (e.g. HTTP 200 Cloudflare interstitial) never wipe a working cached guide.
fn read_cached_guide_fallback(src: &str) -> Option<ParsedGuide> {
    read_cached_guide_fallback_in(&poe2_core::config::cache_dir(), src)
}
