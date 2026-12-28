use crate::bridge::{bridge_lua_env, resolve_abs_path};
use crate::{PobEngine, PobError};
use poe2_core::types::ModRemovalDelta;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const CRAFT_POOL_ONESHOT_TIMEOUT_SECS: u64 = 30;

impl PobEngine {
    /// Exports PoB 2's craft mod/essence/bloodmarked/liquid-emotion pool as raw JSON bytes,
    /// backed by an atomic versioned disk cache at `~/.cache/poe2-pob-overlay/craft_pool_<hash>.json`.
    ///
    /// On a cold cache miss, spawns an ephemeral one-shot `luajit pob_bridge.lua --export-craft-pool`
    /// process (~18 MiB peak, exits immediately with 0 MiB retained in the long-lived daemon!),
    /// falling back to the bridge RPC only if the one-shot process cannot run. Validates cached
    /// files so corrupt/empty `{}` caches automatically regenerate, and returns raw UTF-8 JSON
    /// bytes so callers can deserialize directly into `CraftPoolExport` without a `serde_json::Value`
    /// DOM spike.
    #[allow(dead_code)]
    pub fn load_or_export_craft_pool_bytes(&mut self) -> Result<Vec<u8>, PobError> {
        let cache_root = poe2_core::config::cache_dir();
        self.load_or_export_craft_pool_bytes_in(&cache_root)
    }

    fn run_oneshot_export_craft_pool(&self) -> Result<Vec<u8>, PobError> {
        self.craft_pool_export_spec().run_oneshot_export()
    }

    pub(super) fn load_or_export_craft_pool_bytes_in(
        &mut self,
        cache_root: &Path,
    ) -> Result<Vec<u8>, PobError> {
        let pob_hash = pob_craft_pool_hash(&self.pob_dir);
        let cache_path = cache_root.join(format!("craft_pool_{pob_hash}.json"));
        if let Ok(bytes) = fs::read(&cache_path) {
            if is_valid_craft_pool_bytes(&bytes) {
                return Ok(bytes);
            }
            eprintln!(
                "Warning: removing corrupt/empty craft pool cache at {:?} and regenerating",
                cache_path
            );
            let _ = fs::remove_file(&cache_path);
        }

        let bytes = match self.run_oneshot_export_craft_pool() {
            Ok(raw) => raw,
            Err(oneshot_err) => {
                let val = self
                    .rpc("export_craft_pool", json!({}))
                    .map_err(|rpc_err| {
                        PobError::Invalid(format!(
                            "craft pool export failed (one-shot: {oneshot_err}): {rpc_err}"
                        ))
                    })?;
                serde_json::to_vec(&val)?
            }
        };

        if !is_valid_craft_pool_bytes(&bytes) {
            return Err(PobError::Invalid(
                "craft pool export returned invalid or empty base/mod data".to_string(),
            ));
        }
        let _ = atomic_write_craft_cache_bytes(&cache_path, &bytes);
        Ok(bytes)
    }

    /// Exports PoB 2's craft pool directly via the live bridge RPC (skipping the one-shot
    /// subprocess path for callers that already attempted `CraftPoolExportSpec::load_cached_or_run_oneshot`),
    /// validates the payload, atomically updates the disk cache, and returns the raw UTF-8 JSON bytes.
    #[allow(dead_code)]
    pub fn export_craft_pool_rpc_only_bytes(&mut self) -> Result<Vec<u8>, PobError> {
        let cache_root = poe2_core::config::cache_dir();
        self.export_craft_pool_rpc_only_bytes_in(&cache_root)
    }

    #[allow(dead_code)]
    pub(super) fn export_craft_pool_rpc_only_bytes_in(
        &mut self,
        cache_root: &Path,
    ) -> Result<Vec<u8>, PobError> {
        let pob_hash = pob_craft_pool_hash(&self.pob_dir);
        let cache_path = cache_root.join(format!("craft_pool_{pob_hash}.json"));
        let val = self.rpc("export_craft_pool", json!({}))?;
        let bytes = serde_json::to_vec(&val)?;
        if !is_valid_craft_pool_bytes(&bytes) {
            return Err(PobError::Invalid(
                "craft pool export returned invalid or empty base/mod data".to_string(),
            ));
        }
        let _ = atomic_write_craft_cache_bytes(&cache_path, &bytes);
        Ok(bytes)
    }

    /// Exports PoB 2's craft mod/essence/bloodmarked/liquid-emotion pool JSON, backed by the
    /// atomic disk cache and ephemeral one-shot exporter. Prefer [`Self::load_or_export_craft_pool_bytes`]
    /// when deserializing straight into `CraftPoolExport` to avoid intermediate `Value` DOM memory.
    #[allow(dead_code)]
    pub fn export_craft_pool_json(&mut self) -> Result<Value, PobError> {
        let cache_root = poe2_core::config::cache_dir();
        self.export_craft_pool_json_in(&cache_root)
    }

    pub(super) fn export_craft_pool_json_in(
        &mut self,
        cache_root: &Path,
    ) -> Result<Value, PobError> {
        let bytes = self.load_or_export_craft_pool_bytes_in(cache_root)?;
        Ok(serde_json::from_slice::<Value>(&bytes)?)
    }

    /// Evaluates exact Leave-One-Mod-Out PoB impact for removing up to 6 explicit modifiers
    /// from `item_text` in `slot`, caching results in a bounded LRU (`cap = 32`, invalidated
    /// automatically on build reload/equip/sync) keyed by `(slot, item_text, canonical_mods)`.
    #[allow(dead_code)]
    pub fn eval_item_mod_removals(
        &mut self,
        item_text: &str,
        slot: &str,
        mods: &[(usize, String)],
    ) -> Result<Vec<ModRemovalDelta>, PobError> {
        if mods.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_build_fresh_in_place()?;
        let capped = &mods[..mods.len().min(6)];
        let mods_key: Vec<(usize, String)> = capped
            .iter()
            .map(|(idx, line)| (*idx, line.trim().to_string()))
            .collect();
        if let (Some(lp), Some(mt)) = (self.loaded_path.clone(), self.loaded_mtime)
            && let Some(cached) = self.mod_removal_cache_get(&lp, mt, slot, item_text, &mods_key)
        {
            return Ok(cached);
        }

        let mods_json: Vec<Value> = capped
            .iter()
            .map(|(idx, line)| {
                json!({
                    "index": *idx,
                    "modIndex": *idx,
                    "line": line,
                    "modLine": line,
                })
            })
            .collect();

        let resp = self.rpc(
            "eval_mod_removal",
            json!({
                "itemText": item_text,
                "slot": slot,
                "mods": mods_json,
            }),
        )?;
        let deltas = parse_mod_removal_deltas(&resp);

        if let (Some(lp), Some(mt)) = (self.loaded_path.clone(), self.loaded_mtime) {
            self.mod_removal_cache_insert(
                &lp,
                mt,
                slot.to_string(),
                item_text.to_string(),
                mods_key,
                deltas.clone(),
            );
        }
        Ok(deltas)
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct CraftPoolExportSpec {
    pub(crate) pob_dir: PathBuf,
    pub(crate) bridge_lua: PathBuf,
    pub(crate) luajit: String,
    pub(crate) zlib_path: String,
}

#[allow(dead_code)]
impl CraftPoolExportSpec {
    pub fn cache_path_in(&self, cache_root: &Path) -> PathBuf {
        let pob_hash = pob_craft_pool_hash(&self.pob_dir);
        cache_root.join(format!("craft_pool_{pob_hash}.json"))
    }

    /// Lock-free disk-cache check + ephemeral one-shot `luajit --export-craft-pool` path.
    /// Does not require holding `Mutex<PobEngine>`, eliminating 1-30s HUD stalls on cold misses.
    pub fn load_cached_or_run_oneshot(&self) -> Result<Vec<u8>, PobError> {
        let cache_root = poe2_core::config::cache_dir();
        let cache_path = self.cache_path_in(&cache_root);
        if let Ok(bytes) = fs::read(&cache_path) {
            if is_valid_craft_pool_bytes(&bytes) {
                return Ok(bytes);
            }
            eprintln!(
                "Warning: removing corrupt/empty craft pool cache at {:?} and regenerating",
                cache_path
            );
            let _ = fs::remove_file(&cache_path);
        }
        let bytes = self.run_oneshot_export()?;
        if !is_valid_craft_pool_bytes(&bytes) {
            return Err(PobError::Invalid(
                "craft pool export returned invalid or empty base/mod data".to_string(),
            ));
        }
        let _ = atomic_write_craft_cache_bytes(&cache_path, &bytes);
        Ok(bytes)
    }

    pub fn run_oneshot_export(&self) -> Result<Vec<u8>, PobError> {
        let (abs_pob_dir, lua_path, lua_cpath) = bridge_lua_env(&self.pob_dir);
        let abs_bridge_lua = resolve_abs_path(&self.bridge_lua);
        if !abs_bridge_lua.is_file() || !abs_pob_dir.is_dir() {
            return Err(PobError::Invalid(
                "PoB 2 install or export script missing for craft data".to_string(),
            ));
        }

        let mut child = Command::new(&self.luajit)
            .arg(&abs_bridge_lua)
            .arg("--export-craft-pool")
            .current_dir(&abs_pob_dir)
            .env("LUA_PATH", lua_path)
            .env("LUA_CPATH", lua_cpath)
            .env("POB_MCP_ZLIB_PATH", &self.zlib_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| PobError::Io {
                context: "failed to spawn one-shot luajit craft pool exporter",
                source,
            })?;

        let stdout_handle = child.stdout.take().and_then(|mut out| {
            thread::Builder::new()
                .name("pob-craft-out".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut buf = Vec::with_capacity(512 * 1024);
                    let res = out.read_to_end(&mut buf);
                    (res, buf)
                })
                .ok()
        });
        let stderr_handle = child.stderr.take().and_then(|mut err| {
            thread::Builder::new()
                .name("pob-craft-err".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut s = String::new();
                    let _ = err.read_to_string(&mut s);
                    s
                })
                .ok()
        });

        let deadline = Instant::now() + Duration::from_secs(CRAFT_POOL_ONESHOT_TIMEOUT_SECS);
        let status = loop {
            match child.try_wait().map_err(|source| PobError::Io {
                context: "failed waiting on one-shot craft pool exporter",
                source,
            })? {
                Some(st) => break st,
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PobError::Invalid(format!(
                        "one-shot --export-craft-pool timed out after {CRAFT_POOL_ONESHOT_TIMEOUT_SECS}s"
                    )));
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        };

        let stderr_text = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let Some((read_res, mut bytes)) = stdout_handle.and_then(|h| h.join().ok()) else {
            return Err(PobError::Invalid(
                "one-shot --export-craft-pool stdout missing".to_string(),
            ));
        };
        read_res.map_err(|source| PobError::Io {
            context: "failed reading one-shot craft pool stdout",
            source,
        })?;

        if !status.success() {
            return Err(PobError::Invalid(format!(
                "one-shot --export-craft-pool exited with {}: {}",
                status,
                stderr_text.trim()
            )));
        }

        while bytes.last().is_some_and(|b| b.is_ascii_whitespace()) {
            bytes.pop();
        }
        if !is_valid_craft_pool_bytes(&bytes) {
            return Err(PobError::Invalid(
                "one-shot craft pool export produced invalid or empty data".to_string(),
            ));
        }
        Ok(bytes)
    }

    pub fn load_or_export_oneshot_bytes(&self) -> Result<Vec<u8>, PobError> {
        self.load_or_export_oneshot_bytes_in(&poe2_core::config::cache_dir())
    }

    pub fn load_or_export_oneshot_bytes_in(&self, cache_root: &Path) -> Result<Vec<u8>, PobError> {
        let cache_path = self.cache_path_in(cache_root);
        if let Ok(bytes) = fs::read(&cache_path) {
            if is_valid_craft_pool_bytes(&bytes) {
                return Ok(bytes);
            }
            eprintln!(
                "Warning: removing corrupt/empty craft pool cache at {:?} and regenerating",
                cache_path
            );
            let _ = fs::remove_file(&cache_path);
        }
        let bytes = self.run_oneshot_export()?;
        let _ = atomic_write_craft_cache_bytes(&cache_path, &bytes);
        Ok(bytes)
    }
}

#[derive(Deserialize)]
struct CraftPoolProbe {
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    bases: Option<Vec<serde::de::IgnoredAny>>,
    #[serde(default)]
    mods: Option<Vec<serde::de::IgnoredAny>>,
}

pub(super) fn is_valid_craft_pool_bytes(bytes: &[u8]) -> bool {
    let Ok(probe) = serde_json::from_slice::<CraftPoolProbe>(bytes) else {
        return false;
    };
    probe.ok != Some(false)
        && probe.bases.as_ref().is_some_and(|b| !b.is_empty())
        && probe.mods.as_ref().is_some_and(|m| !m.is_empty())
}

fn parse_tree_version_key(name: &str) -> (Vec<u64>, String) {
    let nums: Vec<u64> = name
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    (nums, name.to_string())
}

fn find_latest_tree_lua(pob_dir: &Path) -> Option<(String, PathBuf)> {
    let tree_dir = pob_dir.join("TreeData");
    let entries = fs::read_dir(&tree_dir).ok()?;
    let mut best: Option<((Vec<u64>, String), String, PathBuf)> = None;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let ver = entry.file_name().to_string_lossy().into_owned();
        let candidate = entry.path().join("tree.lua");
        if !candidate.is_file() {
            continue;
        }
        let key = parse_tree_version_key(&ver);
        if best.as_ref().is_none_or(|(bkey, _, _)| key > *bkey) {
            best = Some((key, format!("TreeData/{ver}/tree.lua"), candidate));
        }
    }
    best.map(|(_, rel, path)| (rel, path))
}

/// Hashes mtimes and sizes of PoB 2's core craft data files, all `.lua` files under
/// `pob_dir/Data/Bases/` (sorted), and the latest `TreeData/*/tree.lua` into a 16-hex digest.
pub(super) fn pob_craft_pool_hash(pob_dir: &Path) -> String {
    const CRAFT_DATA_FILES: &[&str] = &[
        "Data/ModItem.lua",
        "Data/ModVeiled.lua",
        "Data/ModBloodmarked.lua",
        "Data/ModJewel.lua",
        "Data/ModCorrupted.lua",
        "Data/ModFlask.lua",
        "Data/ModCharm.lua",
        "Data/ModAssassinCoin.lua",
        "Data/ModRunes.lua",
        "Data/Essence.lua",
        "Data/LiquidEmotions.lua",
        "Data/RenamedBases_1_0.lua",
        "GameVersions.lua",
        "manifest.xml",
    ];
    let mut hash: u64 = 0xcbf29ce484222325;
    let feed_into = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed_into(&mut hash, b"craft_pool_v4\0");
    let mut hash_file = |rel_label: &str, path: &Path| {
        feed_into(&mut hash, rel_label.as_bytes());
        feed_into(&mut hash, b":");
        if let Ok(meta) = fs::metadata(path) {
            feed_into(&mut hash, &meta.len().to_le_bytes());
            if let Ok(mt) = meta.modified()
                && let Ok(dur) = mt.duration_since(UNIX_EPOCH)
            {
                feed_into(&mut hash, &dur.as_secs().to_le_bytes());
                feed_into(&mut hash, &dur.subsec_nanos().to_le_bytes());
            } else {
                feed_into(&mut hash, &[0u8; 12]);
            }
        } else {
            feed_into(&mut hash, b"missing");
        }
        feed_into(&mut hash, b"\n");
    };
    for &rel_path in CRAFT_DATA_FILES {
        hash_file(rel_path, &pob_dir.join(rel_path));
    }

    // Hash every `.lua` file under `Data/Bases/` in deterministic sorted order.
    let bases_dir = pob_dir.join("Data").join("Bases");
    if let Ok(entries) = fs::read_dir(&bases_dir) {
        let mut base_files: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) == Some("lua") && path.is_file() {
                    let fname = e.file_name().to_string_lossy().into_owned();
                    Some((format!("Data/Bases/{fname}"), path))
                } else {
                    None
                }
            })
            .collect();
        base_files.sort_by(|a, b| a.0.cmp(&b.0));
        for (rel_label, path) in base_files {
            hash_file(&rel_label, &path);
        }
    }

    // Hash the latest `TreeData/*/tree.lua`.
    if let Some((rel_label, path)) = find_latest_tree_lua(pob_dir) {
        hash_file(&rel_label, &path);
    } else {
        hash_file(
            "TreeData/1_0/tree.lua",
            &pob_dir.join("TreeData/1_0/tree.lua"),
        );
    }

    format!("{hash:016x}")
}

fn atomic_write_craft_cache_bytes(path: &Path, content: &[u8]) -> Result<(), PobError> {
    poe2_core::platform::atomic_write_file_with(
        path,
        content,
        poe2_core::platform::AtomicWriteOptions::CACHE,
    )
    .map_err(|source| PobError::Io {
        context: "failed to write craft pool cache",
        source,
    })?;
    Ok(())
}

#[cfg(test)]
pub(super) fn atomic_write_craft_cache(path: &Path, content: &str) -> Result<(), PobError> {
    atomic_write_craft_cache_bytes(path, content.as_bytes())
}

/// Parses `eval_mod_removal` RPC response JSON (`{ "deltas": [...] }`) into `Vec<ModRemovalDelta>`,
/// accepting both snake_case (`mod_index`, `dps_delta_pct`, ...) and Lua camelCase (`modIndex`,
/// `dpsDeltaPct`, ...).
pub(crate) fn parse_mod_removal_deltas(resp: &Value) -> Vec<ModRemovalDelta> {
    let arr = resp
        .get("deltas")
        .and_then(|v| v.as_array())
        .or_else(|| resp.as_array());
    let Some(entries) = arr else {
        return Vec::new();
    };
    let finite_f64 = |v: Option<&Value>| {
        v.and_then(|x| x.as_f64())
            .filter(|x| x.is_finite())
            .unwrap_or(0.0)
    };
    let mut out = Vec::with_capacity(entries.len());
    for (fallback_idx, entry) in entries.iter().enumerate() {
        let mod_index = entry
            .get("mod_index")
            .or_else(|| entry.get("modIndex"))
            .or_else(|| entry.get("index"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(fallback_idx);
        let mod_line = entry
            .get("mod_line")
            .or_else(|| entry.get("modLine"))
            .or_else(|| entry.get("line"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let dps_delta_pct = finite_f64(
            entry
                .get("dps_delta_pct")
                .or_else(|| entry.get("dpsDeltaPct")),
        );
        let ehp_delta_pct = finite_f64(
            entry
                .get("ehp_delta_pct")
                .or_else(|| entry.get("ehpDeltaPct")),
        );
        let max_hit_delta = finite_f64(
            entry
                .get("max_hit_delta")
                .or_else(|| entry.get("maxHitDelta")),
        );
        let res_uncapped = entry
            .get("res_uncapped")
            .or_else(|| entry.get("resUncapped"))
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.push(ModRemovalDelta {
            mod_index,
            mod_line,
            dps_delta_pct,
            ehp_delta_pct,
            max_hit_delta,
            res_uncapped,
        });
    }
    out
}
