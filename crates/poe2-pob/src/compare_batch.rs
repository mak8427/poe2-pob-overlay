use crate::bridge::f64_map;
use crate::compare::{
    now_epoch_f64, parse_comp_skills, parse_shared_base_skills, resolve_lua_attr_reqs,
};
use crate::guide::pick_stage_index;
use crate::item_parse::{
    is_unidentified_item, normalize_item_potential_for_level, normalize_item_potential_with_runes,
    parse_clipboard_item_extras, parse_item_header,
};
use crate::scoring::evaluate_slot_with_rotation_opts;
use crate::tiering;
use crate::waystone::{build_waystone_comparison, evaluate_waystone};
use crate::{PobEngine, PobError};
use poe2_core::affix::contains_ascii_ci;
use poe2_core::item_text::parse_item_header_slices;
use poe2_core::types::{
    ComparisonResult, ItemMeta, ItemProps, ItemRarity, PotentialSummary, SlotEvaluation,
};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Instant;

const BATCH_CHUNK_SIZE: usize = 16;

impl PobEngine {
    /// Fast batch evaluation for the Trade Page Ranker:
    /// - Hoists build freshness check, profile, weights, and guide stage ONCE for the whole batch.
    /// - Resolves cached hits in O(1).
    /// - Evaluates uncached items (optionally Q20 + Iron Rune normalized) in chunks of 16 via
    ///   Lua `compare_batch_raw` (with automatic fallback to `compare_item_raw`), checking
    ///   `cancel_check()` between chunks.
    pub fn compare_batch_items(
        &mut self,
        items: &[String],
        normalize_q20: bool,
        cancel_check: impl Fn() -> bool,
    ) -> Vec<ComparisonResult> {
        if items.is_empty() {
            return Vec::new();
        }

        let (xml_path, reloaded) = match self.ensure_build_fresh() {
            Ok(v) => v,
            Err(e) => {
                let msg = e.to_string();
                return items
                    .iter()
                    .map(|raw| self.make_error_result(raw, msg.clone()))
                    .collect();
            }
        };

        let mut xml_path = xml_path;
        let mut loaded_mtime = self.loaded_mtime;
        let mut profile = self.active_profile();
        let mut build_file = xml_path.to_string_lossy().to_string();
        let mut build_name = self.active_build_name();
        let sync_info = self.sync_info();
        let archetype_report = self.current_archetype_report();

        let mut results: Vec<Option<ComparisonResult>> = vec![None; items.len()];
        let mut uncached: Vec<(usize, Cow<'_, str>)> = Vec::new();
        let char_level = (self.character.level > 0).then_some(self.character.level as u32);

        for (idx, raw) in items.iter().enumerate() {
            if is_unidentified_item(raw) {
                results[idx] = Some(self.make_error_result(
                    raw,
                    "Unidentified item: identify it in-game before comparing".to_string(),
                ));
                continue;
            }
            let (item_class, _, _, _) = parse_item_header_slices(raw);
            if contains_ascii_ci(item_class, "waystone") {
                let header = parse_item_header(raw);
                let t0 = Instant::now();
                let report = evaluate_waystone(
                    raw,
                    &header,
                    &self.last_base_stats,
                    &self.config.waystone.danger_mods,
                );
                let ts = now_epoch_f64();
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
                let mut ws_res = build_waystone_comparison(
                    raw,
                    header,
                    report,
                    self.last_base_stats.clone(),
                    self.character.clone(),
                    build_file.clone(),
                    build_name.clone(),
                    profile.build_match.clone(),
                    profile.preset.clone(),
                    profile.pinned_stats.clone(),
                    sync_info.clone(),
                    ts,
                    elapsed_ms,
                );
                ws_res.archetype_report = archetype_report.clone();
                results[idx] = Some(ws_res);
                continue;
            }

            let eval_text: Cow<'_, str> = if normalize_q20 {
                normalize_item_potential_for_level(raw, char_level)
                    .map(|(n, _)| Cow::Owned(n))
                    .unwrap_or_else(|| Cow::Borrowed(raw.as_str()))
            } else {
                Cow::Borrowed(raw.as_str())
            };

            // Slim batch cache hit: skip base_stats, guide_progress, archetype_report, item_demand,
            // and new_stats rehydration since Trade Page Ranker does not consume them.
            if let Some(mt) = loaded_mtime
                && let Some(arc_res) = self.cache_get(&xml_path, mt, &eval_text)
            {
                let mut cached = (*arc_res).clone();
                cached.reloaded_build = false;
                cached.elapsed_ms = 0.0;
                cached.timestamp = now_epoch_f64();
                cached.sync_info = sync_info.clone();
                results[idx] = Some(cached);
                continue;
            }

            uncached.push((idx, eval_text));
        }

        let mut use_batch_rpc = true;
        for chunk in uncached.chunks(BATCH_CHUNK_SIZE) {
            if cancel_check() {
                break;
            }
            let chunk_t0 = Instant::now();
            let mut fallback_sequential = !use_batch_rpc;

            if use_batch_rpc {
                let texts: Vec<&str> = chunk.iter().map(|(_, t)| t.as_ref()).collect();
                let skip_base = !reloaded && !self.last_base_stats.is_empty();
                let prev_lp = self.loaded_path.clone();
                let prev_mt = self.loaded_mtime;
                match self.rpc(
                    "compare_batch_raw",
                    json!({
                        "items": texts,
                        "defaultFields": true,
                        "skipBaseStats": skip_base,
                    }),
                ) {
                    Ok(batch_val) => {
                        // Re-read build/profile/stage state AFTER rpc() in case recovery reloaded the build.
                        let rpc_reloaded =
                            self.loaded_path != prev_lp || self.loaded_mtime != prev_mt;
                        if let Some(lp) = self.loaded_path.clone() {
                            xml_path = lp;
                        }
                        loaded_mtime = self.loaded_mtime;
                        profile = self.active_profile();
                        let weights = profile.effective_weights();
                        let guide_stage_idx = self.parsed_guide.as_ref().map(|g| {
                            pick_stage_index(
                                g,
                                self.character.level,
                                self.stage_override.or(profile.guide_stage),
                            )
                        });
                        build_file = xml_path.to_string_lossy().to_string();
                        build_name = self.active_build_name();

                        let shared_base = batch_val
                            .get("baseStats")
                            .filter(|v| v.is_object())
                            .map(f64_map)
                            .filter(|m| !m.is_empty());
                        if let Some(ref sb) = shared_base {
                            self.last_base_stats = sb.clone();
                        }
                        let shared_base_skills = parse_shared_base_skills(&batch_val);
                        let entries = batch_val
                            .get("results")
                            .or_else(|| batch_val.get("items"))
                            .and_then(|v| v.as_array());

                        if let Some(arr) = entries.filter(|a| a.len() == chunk.len()) {
                            let per_item_ms = ((chunk_t0.elapsed().as_secs_f64() * 10000.0)
                                / (chunk.len().max(1) as f64))
                                .round()
                                / 10.0;
                            for ((orig_idx, eval_text), raw_entry) in chunk.iter().zip(arr.iter()) {
                                if raw_entry.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                                    let emsg = raw_entry
                                        .get("error")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("batch item compare failed")
                                        .to_string();
                                    results[*orig_idx] =
                                        Some(self.make_error_result(&items[*orig_idx], emsg));
                                    continue;
                                }
                                match self.build_comparison_from_raw_inner(
                                    eval_text.as_ref(),
                                    raw_entry,
                                    shared_base.as_ref(),
                                    shared_base_skills.as_deref(),
                                    &profile,
                                    &weights,
                                    guide_stage_idx,
                                    &build_file,
                                    &build_name,
                                    (reloaded && *orig_idx == 0) || rpc_reloaded,
                                    per_item_ms,
                                    true,
                                    true,
                                ) {
                                    Ok(res) => {
                                        if let Some(mt) = loaded_mtime {
                                            self.cache_insert(
                                                &xml_path,
                                                mt,
                                                eval_text.as_ref().to_string(),
                                                &res,
                                            );
                                        }
                                        results[*orig_idx] = Some(res);
                                    }
                                    Err(e) => {
                                        results[*orig_idx] =
                                            Some(self.make_error_result(
                                                &items[*orig_idx],
                                                e.to_string(),
                                            ));
                                    }
                                }
                            }
                        } else {
                            let emsg =
                                "compare_batch_raw returned unexpected result count".to_string();
                            for (orig_idx, _) in chunk {
                                results[*orig_idx] =
                                    Some(self.make_error_result(&items[*orig_idx], emsg.clone()));
                            }
                        }
                    }
                    Err(e) => {
                        let emsg = e.to_string();
                        if emsg.contains("unknown method") {
                            use_batch_rpc = false;
                            fallback_sequential = true;
                        } else {
                            for (orig_idx, _) in chunk {
                                results[*orig_idx] =
                                    Some(self.make_error_result(&items[*orig_idx], emsg.clone()));
                            }
                        }
                    }
                }
            }

            if fallback_sequential {
                for (orig_idx, eval_text) in chunk {
                    if cancel_check() {
                        break;
                    }
                    let t0 = Instant::now();
                    let skip_base = !reloaded && !self.last_base_stats.is_empty();
                    let prev_lp = self.loaded_path.clone();
                    let prev_mt = self.loaded_mtime;
                    match self.rpc(
                        "compare_item_raw",
                        json!({
                            "text": eval_text.as_ref(),
                            "defaultFields": true,
                            "skipBaseStats": skip_base,
                        }),
                    ) {
                        Ok(raw_entry) => {
                            let rpc_reloaded =
                                self.loaded_path != prev_lp || self.loaded_mtime != prev_mt;
                            if let Some(lp) = self.loaded_path.clone() {
                                xml_path = lp;
                            }
                            loaded_mtime = self.loaded_mtime;
                            profile = self.active_profile();
                            let weights = profile.effective_weights();
                            let guide_stage_idx = self.parsed_guide.as_ref().map(|g| {
                                pick_stage_index(
                                    g,
                                    self.character.level,
                                    self.stage_override.or(profile.guide_stage),
                                )
                            });
                            build_file = xml_path.to_string_lossy().to_string();
                            build_name = self.active_build_name();
                            let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
                            match self.build_comparison_from_raw_inner(
                                eval_text.as_ref(),
                                &raw_entry,
                                None,
                                None,
                                &profile,
                                &weights,
                                guide_stage_idx,
                                &build_file,
                                &build_name,
                                (reloaded && *orig_idx == 0) || rpc_reloaded,
                                elapsed_ms,
                                true,
                                true,
                            ) {
                                Ok(res) => {
                                    if let Some(mt) = loaded_mtime {
                                        self.cache_insert(
                                            &xml_path,
                                            mt,
                                            eval_text.as_ref().to_string(),
                                            &res,
                                        );
                                    }
                                    results[*orig_idx] = Some(res);
                                }
                                Err(e) => {
                                    results[*orig_idx] = Some(
                                        self.make_error_result(&items[*orig_idx], e.to_string()),
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            results[*orig_idx] =
                                Some(self.make_error_result(&items[*orig_idx], e.to_string()));
                        }
                    }
                }
            }
        }

        results
            .into_iter()
            .enumerate()
            .map(|(i, opt)| {
                opt.unwrap_or_else(|| self.make_error_result(&items[i], "cancelled".to_string()))
            })
            .collect()
    }

    pub fn build_summary_for_trade(&mut self) -> Value {
        self.reload_config_if_changed();
        let _ = self.ensure_build_fresh();
        let profile = self.active_profile();
        json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "build_name": self.active_build_name(),
            "class_name": self.character.class_name,
            "ascend_class_name": self.character.ascend_class_name,
            "level": self.character.level,
            "preset": profile.preset,
            "profile": profile.build_match,
            "sync_status": self.last_sync_status,
        })
    }

    /// Evaluates the Q20 + Iron Rune normalized potential of `item_text` once and attaches it to
    /// every matching compatible slot in `slots` (zero extra Lua calls across multi-slot items).
    /// Uses `potentialMode: true, skipBaseStats: true` on Lua and skips unused guide/affix/archetype
    /// analysis in Rust while producing bit-for-bit identical `PotentialSummary` & `potential_tier_label`.
    pub(super) fn attach_item_potentials(
        &mut self,
        item_text: &str,
        known_used_runes: Option<i64>,
        slots: &mut [SlotEvaluation],
    ) -> bool {
        let char_level = (self.character.level > 0).then_some(self.character.level as u32);
        let Some((norm_text, label)) =
            normalize_item_potential_with_runes(item_text, char_level, known_used_runes)
        else {
            return false;
        };

        // Fast path: if norm_text is already cached (e.g. from Trade Page Ranker batch Q20), reuse it!
        if let (Some(lp), Some(mt)) = (self.loaded_path.clone(), self.loaded_mtime)
            && let Some(arc_pot) = self.cache_get(&lp, mt, &norm_text)
        {
            return apply_potential_from_slots(
                &arc_pot.slots,
                arc_pot.item_meta.props.armour,
                arc_pot.item_meta.props.phys_dps,
                &label,
                slots,
            );
        }

        let Ok((pot_slots, armour_new, phys_dps_new)) = self.compare_potential_light(&norm_text)
        else {
            return false;
        };
        apply_potential_from_slots(&pot_slots, armour_new, phys_dps_new, &label, slots)
    }

    fn compare_potential_light(
        &mut self,
        norm_text: &str,
    ) -> Result<(Vec<SlotEvaluation>, f64, f64), PobError> {
        let skip_base = !self.last_base_stats.is_empty();
        let pinned_groups = self.pinned_rotation_groups();
        let mut rpc_params = json!({
            "text": norm_text,
            "defaultFields": true,
            "potentialMode": true,
            "skipBaseStats": skip_base,
        });
        if !pinned_groups.is_empty() {
            rpc_params["pinnedRotationGroups"] = json!(pinned_groups);
        }
        let raw = self.rpc("compare_item_raw", rpc_params)?;
        self.evaluate_potential_from_raw(&raw, norm_text)
    }

    pub(super) fn evaluate_potential_from_raw(
        &self,
        raw: &Value,
        norm_text: &str,
    ) -> Result<(Vec<SlotEvaluation>, f64, f64), PobError> {
        let owned_base_stats = raw
            .get("baseStats")
            .filter(|v| v.is_object())
            .map(f64_map)
            .filter(|m| !m.is_empty());
        let base_stats: &HashMap<String, f64> =
            owned_base_stats.as_ref().unwrap_or(&self.last_base_stats);

        let ip = raw.get("itemProps").unwrap_or(&Value::Null);
        let armour_new = ip.get("armour").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let phys_dps_new = ip.get("pDps").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let clip = parse_clipboard_item_extras(norm_text);
        let raw_has_computed = raw
            .get("hasComputedReqs")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let raw_req_lvl = raw.get("reqLevel").and_then(|v| v.as_i64()).unwrap_or(0);
        let raw_req_str = raw.get("reqStr").and_then(|v| v.as_i64());
        let raw_req_dex = raw.get("reqDex").and_then(|v| v.as_i64());
        let raw_req_int = raw.get("reqInt").and_then(|v| v.as_i64());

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
            req_str: raw_req_str.unwrap_or(0),
            req_dex: raw_req_dex.unwrap_or(0),
            req_int: raw_req_int.unwrap_or(0),
            props: ItemProps {
                armour: armour_new,
                phys_dps: phys_dps_new,
                ..Default::default()
            },
        };

        let comps = raw
            .get("comparisons")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if comps.is_empty() {
            return Err(PobError::Invalid(
                "no compatible equipment slot found".to_string(),
            ));
        }

        let profile = self.active_profile();
        let weights = profile.effective_weights();
        let rot_ctx = self.build_rotation_context();
        let mut pot_slots = Vec::with_capacity(comps.len());

        for comp in comps {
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
            let skills = parse_comp_skills(comp);

            let comp_base_stats_owned = comp
                .get("baseStats")
                .filter(|v| v.is_object())
                .map(f64_map)
                .filter(|m| !m.is_empty());
            let slot_base_stats: &HashMap<String, f64> =
                comp_base_stats_owned.as_ref().unwrap_or(base_stats);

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
                .unwrap_or(raw_has_computed);
            let lua_slot_str = comp.get("reqStr").and_then(|v| v.as_i64()).or(raw_req_str);
            let lua_slot_dex = comp.get("reqDex").and_then(|v| v.as_i64()).or(raw_req_dex);
            let lua_slot_int = comp.get("reqInt").and_then(|v| v.as_i64()).or(raw_req_int);
            let (slot_req_str, slot_req_dex, slot_req_int) = resolve_lua_attr_reqs(
                lua_slot_str,
                lua_slot_dex,
                lua_slot_int,
                comp_has_computed,
                comp_ignores_attr,
                comp_str_satisfies,
                &clip,
            );
            let slot_meta_owned;
            let slot_meta = if slot_req_str != item_meta.req_str
                || slot_req_dex != item_meta.req_dex
                || slot_req_int != item_meta.req_int
            {
                slot_meta_owned = ItemMeta {
                    req_str: slot_req_str,
                    req_dex: slot_req_dex,
                    req_int: slot_req_int,
                    ..item_meta.clone()
                };
                &slot_meta_owned
            } else {
                &item_meta
            };

            let copied_anoint = comp
                .get("copiedAnoint")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let mut eval = evaluate_slot_with_rotation_opts(
                &self.character,
                slot_meta,
                &weights,
                None,
                Vec::new(),
                slot_name,
                equipped_name,
                None,
                slot_base_stats,
                new_stats,
                skills,
                Some(&rot_ctx),
                false,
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
                None,
                &profile.preset,
                Some(&self.encounter_bench),
                &self.slot_leverage,
                Some(slot_base_stats),
                Some(&eval.new_stats),
            ));
            if let Some(sb) = comp_base_stats_owned {
                eval.slot_base_stats = sb;
            }
            pot_slots.push(eval);
        }

        Ok((pot_slots, armour_new, phys_dps_new))
    }
}

pub(super) fn apply_potential_from_slots(
    pot_slots: &[SlotEvaluation],
    armour_new: f64,
    phys_dps_new: f64,
    label: &str,
    slots: &mut [SlotEvaluation],
) -> bool {
    let mut attached = false;
    for slot_mut in slots.iter_mut() {
        if let Some(pot_slot) = pot_slots.iter().find(|s| s.slot == slot_mut.slot) {
            slot_mut.potential = Some(PotentialSummary {
                label: label.to_string(),
                dps_pct: pot_slot.deltas.dps_pct,
                ehp_pct: pot_slot.deltas.ehp_pct,
                armour_new,
                phys_dps_new,
            });
            if let (Some(base_tr), Some(pot_tr)) =
                (slot_mut.tier_report.as_mut(), pot_slot.tier_report.as_ref())
            {
                base_tr.potential_tier_label =
                    tiering::compute_potential_tier_label(base_tr, pot_tr, label);
            }
            attached = true;
        }
    }
    attached
}
