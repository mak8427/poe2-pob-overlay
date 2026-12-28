pub mod archetypes;
pub mod breakage;
mod bridge;
pub mod build_doctor;
pub mod guide;
mod item_parse;
mod scoring;
pub mod sync;
pub mod tiering;
pub mod trade_gen;
pub mod waystone;

pub use bridge::{BridgeError, BridgeKiller};
pub use item_parse::{is_poe_item, normalize_item_potential_for_level, parse_item_header};
#[allow(unused_imports)]
pub use scoring::render_markdown;

use crate::guide::{
    BuildSnapshotLite, FetchedGuide, HttpClientError, ParsedGuide, ParsedGuideStage,
    ResolvedGemMeta, ResolvedNodeMeta, cache_parsed_guide, compute_guide_progress,
    evaluate_item_against_guide, fetch_guide_unlocked, normalize_pob_slot, parse_pob_xml_guide,
    pick_stage_index, provider_for_pob_source, try_load_cached_or_local_guide,
};
use crate::sync::{FetchedCharacter, SyncRequest};
use bridge::{
    STAT_FIELDS, StdinWriteReq, bridge_lua_env, f64_map, resolve_abs_path, scan_newest_build_xml,
    spawn_state_writer,
};
#[cfg(test)]
use bridge::spawn_stdin_writer;
use item_parse::{
    is_two_hand_type, is_unidentified_item, normalize_item_potential_with_runes,
    parse_clipboard_item_extras, parse_lightweight_item_meta,
};
use poe2_core::affix::{contains_ascii_ci, count_open_affixes, is_property_line, rank_item_affixes};
use poe2_core::config::{AppConfig, BuildProfile, ConfigError, ScoringWeights, config_path, state_dir};
use poe2_core::craft_pool::CraftPoolError;
use poe2_core::types::*;
use scoring::{RotationContext, evaluate_slot_with_rotation};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use waystone::{build_waystone_comparison, evaluate_waystone};

/// Structured error type for `PobEngine` bridge RPCs, build loading, guide application,
/// and craft pool export workflows.
#[derive(Debug)]
pub enum PobError {
    Bridge(BridgeError),
    #[allow(dead_code)]
    Config(ConfigError),
    #[allow(dead_code)]
    CraftPool(CraftPoolError),
    Http(HttpClientError),
    Io {
        context: &'static str,
        source: std::io::Error,
    },
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for PobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bridge(source) => fmt::Display::fmt(source, f),
            Self::Config(source) => fmt::Display::fmt(source, f),
            Self::CraftPool(source) => fmt::Display::fmt(source, f),
            Self::Http(source) => fmt::Display::fmt(source, f),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Json(source) => write!(f, "JSON error: {source}"),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PobError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Bridge(source) => Some(source),
            Self::Config(source) => Some(source),
            Self::CraftPool(source) => Some(source),
            Self::Http(source) => Some(source),
            Self::Io { source, .. } => Some(source),
            Self::Json(source) => Some(source),
            Self::Invalid(_) => None,
        }
    }
}

impl From<BridgeError> for PobError {
    fn from(source: BridgeError) -> Self {
        Self::Bridge(source)
    }
}

impl From<ConfigError> for PobError {
    fn from(source: ConfigError) -> Self {
        Self::Config(source)
    }
}

impl From<CraftPoolError> for PobError {
    fn from(source: CraftPoolError) -> Self {
        Self::CraftPool(source)
    }
}

impl From<HttpClientError> for PobError {
    fn from(source: HttpClientError) -> Self {
        Self::Http(source)
    }
}

impl From<serde_json::Error> for PobError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}

const COMPARE_CACHE_CAP: usize = 128;
const MOD_REMOVAL_CACHE_CAP: usize = 32;
const BATCH_CHUNK_SIZE: usize = 16;
const CRAFT_POOL_ONESHOT_TIMEOUT_SECS: u64 = 30;

const CACHED_NEW_STATS_KEYS: &[&str] = &[
    "ManaOnHitRate",
    "ManaPerSecondCost",
    "IgnoreAttributeRequirements",
    "EnergyShieldProtectsMana",
    "ChaosInoculation",
    "ChaosMaximumHitTaken",
    "Cooldown",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConfigFileStamp {
    mtime: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
}

fn config_file_stamp(path: &Path) -> Option<ConfigFileStamp> {
    let md = fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(ConfigFileStamp {
            mtime: md.modified().ok(),
            len: md.len(),
            ino: md.ino(),
            dev: md.dev(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(ConfigFileStamp {
            mtime: md.modified().ok(),
            len: md.len(),
        })
    }
}

type ModRemovalCacheKey = (String, String, Vec<(usize, String)>);
type ModRemovalCache = HashMap<ModRemovalCacheKey, (u64, Vec<ModRemovalDelta>)>;

pub struct PobEngine {
    pub config: AppConfig,
    config_stamp: Option<ConfigFileStamp>,
    pub(crate) pob_dir: PathBuf,
    builds_dir: PathBuf,
    watched_build_dirs: Vec<(PathBuf, Option<SystemTime>)>,
    last_dir_scan: Option<Instant>,
    settings_xml: PathBuf,
    pub(crate) bridge_lua: PathBuf,
    pub(crate) luajit: String,
    pub(crate) zlib_path: String,
    state_writer: mpsc::Sender<Arc<ComparisonResult>>,
    pub(crate) child: Option<Child>,
    pub(crate) bridge_killer: BridgeKiller,
    pub(crate) stdin_tx: Option<mpsc::Sender<StdinWriteReq>>,
    pub(crate) stdout_rx: Option<mpsc::Receiver<std::io::Result<String>>>,
    pub(crate) stderr_ring: Arc<Mutex<VecDeque<String>>>,
    pub(crate) rpc_write_buf: Vec<u8>,
    pub(crate) in_rpc_recovery: Arc<AtomicBool>,
    pub(crate) next_id: u64,
    pub(crate) loaded_path: Option<PathBuf>,
    pub(crate) loaded_mtime: Option<SystemTime>,
    character: CharacterInfo,
    snapshot: BuildSnapshotLite,
    equipped_items: HashMap<String, (String, String)>, // slot -> (name, type)
    equipped_item_subtypes: HashMap<String, String>,   // slot -> subType (e.g. Warstaff, Evasion)
    equipped_amulet_anoint: Option<String>,
    granted_notables: HashSet<String>,
    passive_points_used: Option<usize>,
    last_base_stats: HashMap<String, f64>,
    encounter_bench: EncounterBench,
    slot_leverage: HashMap<String, SlotLeverage>,
    stat_sensitivities: Vec<archetypes::StatSensitivity>,
    cached_auto_target_guide: Option<ParsedGuide>,
    // Live rotation role metadata & explicit user rotation overrides (skill_lower -> include)
    cached_skill_types: HashMap<String, Vec<String>>,
    rotation_overrides: HashMap<String, bool>,
    // Build archetype & combo analysis cache
    archetype_input: archetypes::BuildDetectionInput,
    cached_archetype_report: Option<archetypes::BuildArchetypeReport>,
    allocated_notable_names: HashSet<String>,
    main_gem_info: Option<(String, i64, i64)>,
    shared_economy: Option<(String, Arc<poe2_price::economy::EconomySnapshot>)>,
    cached_breakage_economy:
        Option<(String, Instant, Arc<poe2_price::economy::EconomySnapshot>)>,
    // Guide state
    loaded_guide_src: Option<String>,
    parsed_guide: Option<ParsedGuide>,
    guide_meta_resolved: bool,
    guide_node_meta: HashMap<i64, ResolvedNodeMeta>,
    guide_gem_meta: HashMap<String, ResolvedGemMeta>,
    stage_override: Option<usize>,
    cached_guide_progress: Option<GuideProgress>,
    // O(1) comparison LRU cache (item_text -> (monotonic tick, stripped Arc<ComparisonResult>))
    pub(crate) cache_stamp: Option<(PathBuf, SystemTime, Option<usize>)>,
    pub(crate) compare_cache: HashMap<String, (u64, Arc<ComparisonResult>)>,
    pub(crate) last_active_comparison: Option<(String, ComparisonResult)>,
    cache_tick: u64,
    // Bounded Leave-One-Mod-Out removal LRU cache ((slot, item_text, mods_key) -> (tick, Vec<ModRemovalDelta>))
    mod_removal_stamp: Option<(PathBuf, SystemTime)>,
    mod_removal_cache: ModRemovalCache,
    mod_removal_tick: u64,
    // Sync state
    resolved_char_name: Option<String>,
    last_sync_epoch: u64,
    last_sync_status: String,
    #[cfg(test)]
    skip_config_reload: bool,
    #[cfg(test)]
    guide_cache_base: Option<PathBuf>,
}

impl fmt::Debug for PobEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PobEngine")
            .field("loaded_path", &self.loaded_path)
            .field("character", &self.character)
            .finish_non_exhaustive()
    }
}

impl PobEngine {
    pub fn new() -> Result<Self, PobError> {
        let (config, _config_mtime) = AppConfig::load_or_create();
        let config_stamp = config_file_stamp(&config_path());
        let pob_dir = config.resolve_pob_dir();
        let builds_dir = config.resolve_builds_dir();
        let settings_xml = config.resolve_settings_xml();
        let bridge_lua = config.resolve_bridge_lua();
        let luajit = config.resolve_luajit();
        let zlib_path = config.resolve_zlib();
        let sdir = state_dir();
        let _ = fs::create_dir_all(&sdir);
        let state_writer = spawn_state_writer(sdir);

        let mut eng = Self {
            config,
            config_stamp,
            pob_dir,
            builds_dir,
            watched_build_dirs: Vec::new(),
            last_dir_scan: None,
            settings_xml,
            bridge_lua,
            luajit,
            zlib_path,
            state_writer,
            child: None,
            bridge_killer: BridgeKiller::new(),
            stdin_tx: None,
            stdout_rx: None,
            stderr_ring: Arc::new(Mutex::new(VecDeque::new())),
            rpc_write_buf: Vec::with_capacity(2048),
            in_rpc_recovery: Arc::new(AtomicBool::new(false)),
            next_id: 1,
            loaded_path: None,
            loaded_mtime: None,
            character: CharacterInfo::default(),
            snapshot: BuildSnapshotLite::default(),
            equipped_items: HashMap::new(),
            equipped_item_subtypes: HashMap::new(),
            equipped_amulet_anoint: None,
            granted_notables: HashSet::new(),
            passive_points_used: None,
            last_base_stats: HashMap::new(),
            encounter_bench: EncounterBench::default(),
            slot_leverage: HashMap::new(),
            stat_sensitivities: Vec::new(),
            cached_auto_target_guide: None,
            cached_skill_types: HashMap::new(),
            rotation_overrides: HashMap::new(),
            archetype_input: archetypes::BuildDetectionInput::default(),
            cached_archetype_report: None,
            allocated_notable_names: HashSet::new(),
            main_gem_info: None,
            shared_economy: None,
            cached_breakage_economy: None,
            loaded_guide_src: None,
            parsed_guide: None,
            guide_meta_resolved: false,
            guide_node_meta: HashMap::new(),
            guide_gem_meta: HashMap::new(),
            stage_override: None,
            cached_guide_progress: None,
            cache_stamp: None,
            compare_cache: HashMap::with_capacity(COMPARE_CACHE_CAP),
            last_active_comparison: None,
            cache_tick: 0,
            mod_removal_stamp: None,
            mod_removal_cache: HashMap::with_capacity(MOD_REMOVAL_CACHE_CAP),
            mod_removal_tick: 0,
            resolved_char_name: None,
            last_sync_epoch: 0,
            last_sync_status: "Not synced yet".to_string(),
            #[cfg(test)]
            skip_config_reload: false,
            #[cfg(test)]
            guide_cache_base: None,
        };
        eng.start_bridge()?;
        if eng.ensure_build_fresh().is_err() {
            eng.sync_local_or_cached_guide();
        }
        Ok(eng)
    }

    pub fn bridge_killer(&self) -> BridgeKiller {
        self.bridge_killer.clone()
    }

    fn apply_reloaded_config(&mut self, cfg: AppConfig, new_stamp: Option<ConfigFileStamp>) {
        let prev_prof = self.active_profile();
        let prev_guide_src = prev_prof
            .guide_source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let prev_guide_stage = prev_prof.guide_stage;
        self.config = cfg;
        self.config_stamp = new_stamp;
        let new_prof = self.active_profile();
        let new_guide_src = new_prof
            .guide_source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let new_guide_stage = new_prof.guide_stage;
        if new_guide_src != prev_guide_src || new_guide_stage != prev_guide_stage {
            self.stage_override = None;
        }
        let new_builds_dir = self.config.resolve_builds_dir();
        if new_builds_dir != self.builds_dir {
            self.builds_dir = new_builds_dir;
            self.watched_build_dirs.clear();
            self.last_dir_scan = None;
        }
        self.settings_xml = self.config.resolve_settings_xml();
        let new_pob_dir = self.config.resolve_pob_dir();
        let new_bridge_lua = self.config.resolve_bridge_lua();
        let new_luajit = self.config.resolve_luajit();
        let new_zlib_path = self.config.resolve_zlib();
        if new_pob_dir != self.pob_dir
            || new_bridge_lua != self.bridge_lua
            || new_luajit != self.luajit
            || new_zlib_path != self.zlib_path
        {
            self.pob_dir = new_pob_dir;
            self.bridge_lua = new_bridge_lua;
            self.luajit = new_luajit;
            self.zlib_path = new_zlib_path;
            self.kill_bridge();
        }
        self.clear_compare_cache();
        self.clear_mod_removal_cache();
        self.sync_local_or_cached_guide();
        self.rebuild_guide_progress_cache();
    }

    pub fn reload_config_if_changed(&mut self) -> bool {
        #[cfg(test)]
        if self.skip_config_reload {
            return false;
        }
        let p = config_path();
        let stamp = config_file_stamp(&p);
        if stamp != self.config_stamp {
            match AppConfig::try_load() {
                Ok((cfg, _)) => {
                    let post_stamp = config_file_stamp(&p).or(stamp);
                    self.apply_reloaded_config(cfg, post_stamp);
                    return true;
                }
                Err(e) => {
                    // Never overwrite user's config.toml or advance config_stamp on partial/invalid
                    // writes so the completed write in the same mtime tick is still reloaded!
                    eprintln!(
                        "Warning: ignoring invalid config.toml reload ({e}); keeping previous config"
                    );
                }
            }
        }
        false
    }

    pub fn active_build_name(&self) -> String {
        self.loaded_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Build")
            .to_string()
    }

    pub fn active_build_path(&self) -> Option<PathBuf> {
        self.loaded_path.clone()
    }

    pub fn active_profile(&self) -> BuildProfile {
        self.config.profile_for_build(&self.active_build_name())
    }

    pub fn active_profile_weights(&self) -> ScoringWeights {
        self.active_profile().effective_weights()
    }

    pub fn sync_info(&self) -> SyncInfo {
        SyncInfo {
            character_name: self
                .resolved_char_name
                .clone()
                .unwrap_or_else(|| self.active_build_name()),
            last_sync_epoch: self.last_sync_epoch,
            last_sync_status: self.last_sync_status.clone(),
            auto_sync_enabled: self.config.sync.auto_sync,
        }
    }

    pub fn record_sync_error(&mut self, err: &str) {
        self.last_sync_status = format!("Sync failed: {err}");
    }

    pub fn clear_compare_cache(&mut self) {
        self.cache_stamp = None;
        self.compare_cache.clear();
        self.last_active_comparison = None;
    }

    pub fn character_level(&self) -> u32 {
        self.character.level.max(0) as u32
    }

    pub fn character_last_league(&self) -> &str {
        self.character.last_league.trim()
    }

    #[allow(dead_code)]
    pub fn active_character_name(&self) -> Option<String> {
        self.active_profile()
            .character_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.resolved_char_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
    }

    #[allow(dead_code)]
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn loaded_path(&self) -> Option<&Path> {
        self.loaded_path.as_deref()
    }

    pub fn loaded_mtime(&self) -> Option<SystemTime> {
        self.loaded_mtime
    }

    pub fn craft_pool_export_spec(&self) -> CraftPoolExportSpec {
        CraftPoolExportSpec {
            pob_dir: self.pob_dir.clone(),
            bridge_lua: self.bridge_lua.clone(),
            luajit: self.luajit.clone(),
            zlib_path: self.zlib_path.clone(),
        }
    }

    fn pinned_rotation_groups(&self) -> Vec<i64> {
        if self.rotation_overrides.is_empty() {
            return Vec::new();
        }
        let mut groups = Vec::new();
        for ls in &self.archetype_input.live_skills {
            if ls.socket_group_index > 0 {
                let key = ls.name.trim().to_ascii_lowercase();
                if self.rotation_overrides.get(&key) == Some(&true)
                    && !groups.contains(&ls.socket_group_index)
                {
                    groups.push(ls.socket_group_index);
                }
            }
        }
        for sg in &self.archetype_input.skill_groups {
            if sg.socket_group_index > 0 {
                let key = sg.active_skill.trim().to_ascii_lowercase();
                if self.rotation_overrides.get(&key) == Some(&true)
                    && !groups.contains(&sg.socket_group_index)
                {
                    groups.push(sg.socket_group_index);
                }
            }
        }
        groups.sort_unstable();
        groups
    }

    fn cache_stamp_matches(&self, xml_path: &Path, mtime: SystemTime) -> bool {
        matches!(
            &self.cache_stamp,
            Some((p, mt, st)) if p == xml_path && *mt == mtime && *st == self.stage_override
        )
    }

    fn cache_get(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        item_text: &str,
    ) -> Option<Arc<ComparisonResult>> {
        if !self.cache_stamp_matches(xml_path, mtime) {
            return None;
        }
        self.cache_tick = self.cache_tick.wrapping_add(1);
        let tick = self.cache_tick;
        if let Some(entry) = self.compare_cache.get_mut(item_text) {
            entry.0 = tick;
            return Some(Arc::clone(&entry.1));
        }
        None
    }

    fn hydrate_cached_comparison(&self, cached: &mut ComparisonResult) {
        if cached.base_stats.is_empty() && !self.last_base_stats.is_empty() {
            cached.base_stats = self.last_base_stats.clone();
        }
        if cached.guide_progress.is_none() && self.cached_guide_progress.is_some() {
            cached.guide_progress = self.current_guide_progress();
        }
        if cached.archetype_report.is_none() && self.cached_archetype_report.is_some() {
            cached.archetype_report = self.current_archetype_report();
        }
        for slot in &mut cached.slots {
            rehydrate_trimmed_new_stats_if_needed(slot);
        }
    }

    fn cache_insert(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        item_text: String,
        res: &ComparisonResult,
    ) {
        if !self.cache_stamp_matches(xml_path, mtime) {
            self.compare_cache.clear();
            self.last_active_comparison = None;
            self.cache_stamp = Some((xml_path.to_path_buf(), mtime, self.stage_override));
        }
        if self.compare_cache.len() >= COMPARE_CACHE_CAP
            && !self.compare_cache.contains_key(&item_text)
            && let Some(oldest_key) = self
                .compare_cache
                .iter()
                .min_by_key(|(_, (tick, _))| *tick)
                .map(|(k, _)| k.clone())
        {
            self.compare_cache.remove(&oldest_key);
        }
        let stripped = strip_comparison_for_cache(res);
        self.cache_tick = self.cache_tick.wrapping_add(1);
        self.compare_cache
            .insert(item_text, (self.cache_tick, stripped));
    }

    fn clear_mod_removal_cache(&mut self) {
        self.mod_removal_stamp = None;
        self.mod_removal_cache.clear();
    }

    fn mod_removal_stamp_matches(&self, xml_path: &Path, mtime: SystemTime) -> bool {
        matches!(&self.mod_removal_stamp, Some((p, mt)) if p == xml_path && *mt == mtime)
    }

    fn mod_removal_cache_get(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        slot: &str,
        item_text: &str,
        mods_key: &[(usize, String)],
    ) -> Option<Vec<ModRemovalDelta>> {
        if !self.mod_removal_stamp_matches(xml_path, mtime) {
            return None;
        }
        let key = (slot.to_string(), item_text.to_string(), mods_key.to_vec());
        self.mod_removal_tick = self.mod_removal_tick.wrapping_add(1);
        let tick = self.mod_removal_tick;
        if let Some(entry) = self.mod_removal_cache.get_mut(&key) {
            entry.0 = tick;
            return Some(entry.1.clone());
        }
        None
    }

    fn mod_removal_cache_insert(
        &mut self,
        xml_path: &Path,
        mtime: SystemTime,
        slot: String,
        item_text: String,
        mods_key: Vec<(usize, String)>,
        deltas: Vec<ModRemovalDelta>,
    ) {
        if !self.mod_removal_stamp_matches(xml_path, mtime) {
            self.mod_removal_cache.clear();
            self.mod_removal_stamp = Some((xml_path.to_path_buf(), mtime));
        }
        let key = (slot, item_text, mods_key);
        if self.mod_removal_cache.len() >= MOD_REMOVAL_CACHE_CAP
            && !self.mod_removal_cache.contains_key(&key)
            && let Some(oldest_key) = self
                .mod_removal_cache
                .iter()
                .min_by_key(|(_, (tick, _))| *tick)
                .map(|(k, _)| k.clone())
        {
            self.mod_removal_cache.remove(&oldest_key);
        }
        self.mod_removal_tick = self.mod_removal_tick.wrapping_add(1);
        self.mod_removal_cache
            .insert(key, (self.mod_removal_tick, deltas));
    }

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

    fn load_or_export_craft_pool_bytes_in(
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
                let val = self.rpc("export_craft_pool", json!({})).map_err(|rpc_err| {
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
    fn export_craft_pool_rpc_only_bytes_in(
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

    fn export_craft_pool_json_in(&mut self, cache_root: &Path) -> Result<Value, PobError> {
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

    fn persist_comparison(&self, result: Arc<ComparisonResult>) {
        let _ = self.state_writer.send(result);
    }

    fn refresh_snapshot(&mut self) -> Result<(), PobError> {
        let snap = self.rpc("get_build_snapshot", json!({ "fields": STAT_FIELDS }))?;
        if let Some(ch) = snap.get("character") {
            self.character = serde_json::from_value(ch.clone()).unwrap_or_default();
        }
        let mut alloc = HashSet::new();
        if let Some(arr) = snap.get("allocatedNodeIds").and_then(|v| v.as_array()) {
            for x in arr {
                if let Some(id) = x.as_i64() {
                    alloc.insert(id);
                }
            }
        }
        let mut gem_names = HashSet::new();
        let mut gem_ids = HashSet::new();
        let mut main_gem_info: Option<(String, i64, i64)> = None;
        let mut fallback_active_gem: Option<(String, i64, i64)> = None;
        if let Some(groups) = snap.get("skills").and_then(|v| v.as_array()) {
            for grp in groups {
                // Skip disabled skill groups so unequipped/disabled skills aren't ticked in Guide
                if grp.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                    continue;
                }
                let grp_idx = grp.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                let is_main_grp = grp.get("isMain").and_then(|v| v.as_bool()).unwrap_or(
                    grp_idx == self.character.main_socket_group
                        && self.character.main_socket_group > 0,
                );
                if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                    for g in gems {
                        if g.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                            continue;
                        }
                        if let Some(n) = g.get("name").and_then(|v| v.as_str())
                            && !n.is_empty()
                        {
                            gem_names.insert(n.to_lowercase());
                            let is_sup = g
                                .get("isSupport")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            if !is_sup {
                                let lvl = g.get("level").and_then(|v| v.as_i64()).unwrap_or(1);
                                let qual = g.get("quality").and_then(|v| v.as_i64()).unwrap_or(0);
                                if is_main_grp && main_gem_info.is_none() {
                                    main_gem_info = Some((n.to_string(), lvl, qual));
                                } else if fallback_active_gem
                                    .as_ref()
                                    .is_none_or(|(_, bl, _)| lvl > *bl)
                                {
                                    fallback_active_gem = Some((n.to_string(), lvl, qual));
                                }
                            }
                        }
                        if let Some(id) = g.get("gemId").and_then(|v| v.as_str())
                            && !id.is_empty()
                        {
                            gem_ids.insert(id.to_lowercase());
                        }
                    }
                }
            }
        }
        self.main_gem_info = main_gem_info.or(fallback_active_gem);
        self.equipped_items.clear();
        self.equipped_item_subtypes.clear();
        if let Some(items_obj) = snap.get("items").and_then(|v| v.as_object()) {
            for (sname, info) in items_obj {
                let name = info
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let itype = info
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.equipped_items.insert(sname.clone(), (name, itype));
                if let Some(st) = info
                    .get("subType")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.equipped_item_subtypes
                        .insert(sname.clone(), st.to_string());
                }
            }
        }
        self.equipped_amulet_anoint = snap
            .get("equippedAmuletAnoint")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.granted_notables.clear();
        if let Some(arr) = snap.get("grantedNotables").and_then(|v| v.as_array()) {
            for gn in arr {
                if let Some(s) = gn.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    self.granted_notables.insert(s.to_ascii_lowercase());
                }
            }
        }
        if let Some(ref an) = self.equipped_amulet_anoint {
            self.granted_notables.insert(an.to_ascii_lowercase());
        }
        self.passive_points_used = snap
            .get("passivePointsUsed")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        let mut got_base_stats = false;
        if let Some(bs) = snap.get("baseStats") {
            let parsed = f64_map(bs);
            if !parsed.is_empty() {
                self.last_base_stats = parsed;
                got_base_stats = true;
            }
        }
        if !got_base_stats
            && let Ok(st) = self.rpc("get_stats", json!({ "fields": STAT_FIELDS }))
        {
            let parsed = f64_map(st.get("stats").unwrap_or(&Value::Null));
            if !parsed.is_empty() {
                self.last_base_stats = parsed;
            }
        }
        self.snapshot = BuildSnapshotLite {
            level: self.character.level,
            allocated_node_ids: alloc,
            equipped_gem_names_lower: gem_names,
            equipped_gem_ids_lower: gem_ids,
        };
        self.update_archetype_input_from_snapshot(&snap);
        self.refresh_allocated_notable_names_from_snapshot(&snap);
        self.refresh_profile_metrics();
        self.rebuild_guide_progress_cache();
        Ok(())
    }

    fn refresh_allocated_notable_names_from_snapshot(&mut self, snap: &Value) {
        self.allocated_notable_names.clear();
        for ks in &self.archetype_input.allocated_keystones {
            let low = ks.trim().to_ascii_lowercase();
            if !low.is_empty() {
                self.allocated_notable_names.insert(low);
            }
        }
        for gn in &self.granted_notables {
            if !gn.is_empty() {
                self.allocated_notable_names.insert(gn.clone());
            }
        }
        if let Some(ref an) = self.equipped_amulet_anoint {
            let low = an.trim().to_ascii_lowercase();
            if !low.is_empty() {
                self.allocated_notable_names.insert(low);
            }
        }
        // Prefer inline `allocatedNotables` emitted directly by `get_build_snapshot` (zero extra RPC).
        if let Some(arr) = snap.get("allocatedNotables").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(name) = item.as_str() {
                    let low = name.trim().to_ascii_lowercase();
                    if !low.is_empty() {
                        self.allocated_notable_names.insert(low);
                    }
                }
            }
            return;
        }
        if self.snapshot.allocated_node_ids.is_empty() {
            return;
        }
        let ids: Vec<i64> = self.snapshot.allocated_node_ids.iter().copied().collect();
        if let Ok(meta) = self.rpc(
            "resolve_guide_metadata",
            json!({ "nodeIds": ids, "gemIds": [] }),
        ) && let Some(nmap) = meta.get("nodes").and_then(|v| v.as_object())
        {
            for v in nmap.values() {
                let ntype = v.get("nodeType").and_then(|x| x.as_str()).unwrap_or("");
                if matches!(ntype, "Notable" | "Keystone" | "Ascendancy")
                    && let Some(name) = v.get("name").and_then(|x| x.as_str())
                {
                    let low = name.trim().to_ascii_lowercase();
                    if !low.is_empty() {
                        self.allocated_notable_names.insert(low);
                    }
                }
            }
        }
    }

    /// Shares `PriceService`'s live `Arc<EconomySnapshot>` with `PobEngine` so breakage pricing
    /// and Build Doctor never duplicate the economy snapshot or stall `Ctrl+C` on synchronous disk I/O.
    pub fn set_shared_economy(
        &mut self,
        league: String,
        snap: Arc<poe2_price::economy::EconomySnapshot>,
    ) {
        self.shared_economy = Some((league, snap));
    }

    /// Returns the cached character league from the currently loaded PoB 2 build without a LuaJIT RPC.
    pub fn cached_character_league(&self) -> &str {
        self.character.last_league.trim()
    }

    fn breakage_economy_snapshot(&mut self) -> Option<Arc<poe2_price::economy::EconomySnapshot>> {
        #[cfg(test)]
        if self.skip_config_reload {
            return self
                .shared_economy
                .as_ref()
                .map(|(_, s)| Arc::clone(s))
                .or_else(|| {
                    self.cached_breakage_economy
                        .as_ref()
                        .map(|(_, _, s)| Arc::clone(s))
                });
        }
        let explicit_league = if !self.character.last_league.trim().is_empty() {
            Some(self.character.last_league.trim())
        } else {
            self.config
                .price
                .league
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        };
        if let Some((ref shared_l, ref snap)) = self.shared_economy
            && explicit_league.is_none_or(|exp| shared_l.eq_ignore_ascii_case(exp))
        {
            return Some(Arc::clone(snap));
        }
        // Check the 60s in-memory TTL BEFORE hitting disk via `load_cached_detected_league()`.
        if let Some((ref cached_l, ts, ref snap)) = self.cached_breakage_economy
            && ts.elapsed() < Duration::from_secs(60)
            && explicit_league.is_none_or(|exp| cached_l.eq_ignore_ascii_case(exp))
        {
            return Some(Arc::clone(snap));
        }
        let league = match explicit_league {
            Some(l) => l.to_string(),
            None => poe2_price::economy::load_cached_detected_league()
                .unwrap_or_else(|| "Standard".to_string()),
        };
        let loaded = poe2_price::economy::load_cached_economy(&league).map(|(s, _)| Arc::new(s));
        if let Some(ref snap) = loaded {
            self.cached_breakage_economy = Some((league, Instant::now(), Arc::clone(snap)));
        }
        loaded
    }

    fn cached_breakage_economy_ref(&self) -> Option<&poe2_price::economy::EconomySnapshot> {
        self.shared_economy
            .as_ref()
            .map(|(_, s)| s.as_ref())
            .or_else(|| self.cached_breakage_economy.as_ref().map(|(_, _, s)| s.as_ref()))
    }

    /// Runs the pure-Rust (`< 5 ms`, zero Lua calls) live PoB 2 Build Doctor, Upgrade ROI
    /// advisor, Liquid Emotion Amulet Anoint optimizer, and per-slot Weighted-Sum Trade2 generator.
    #[allow(dead_code)]
    pub fn build_doctor_report(
        &self,
        economy: Option<&poe2_price::economy::EconomySnapshot>,
        craft_pool: Option<&poe2_core::craft_pool::CraftPool>,
        league: &str,
    ) -> BuildDoctorReport {
        let mut alloc_notables = self.allocated_notable_names.clone();
        for ks in &self.archetype_input.allocated_keystones {
            let low = ks.trim().to_ascii_lowercase();
            if !low.is_empty() {
                alloc_notables.insert(low);
            }
        }
        for gn in &self.granted_notables {
            if !gn.is_empty() {
                alloc_notables.insert(gn.clone());
            }
        }
        if let Some(ref an) = self.equipped_amulet_anoint {
            let low = an.trim().to_ascii_lowercase();
            if !low.is_empty() {
                alloc_notables.insert(low);
            }
        }
        for (&nid, meta) in &self.guide_node_meta {
            if self.snapshot.allocated_node_ids.contains(&nid) {
                let low = meta.name.trim().to_ascii_lowercase();
                if !low.is_empty() {
                    alloc_notables.insert(low);
                }
            }
        }
        let (main_gem_name, main_gem_level, main_gem_quality) = match self.main_gem_info.as_ref() {
            Some((name, lvl, qual)) => (Some(name.as_str()), Some(*lvl), Some(*qual)),
            None => (None, None, None),
        };
        let build_name = self.active_build_name();
        build_doctor::build_doctor_report(&build_doctor::BuildDoctorInput {
            build_name: &build_name,
            character: &self.character,
            base_stats: &self.last_base_stats,
            sensitivities: &self.stat_sensitivities,
            slot_leverage: &self.slot_leverage,
            equipped_items: &self.equipped_items,
            equipped_item_subtypes: Some(&self.equipped_item_subtypes),
            allocated_node_count: self.snapshot.allocated_node_ids.len(),
            passive_points_used: self.passive_points_used,
            allocated_notable_names: &alloc_notables,
            equipped_amulet_anoint: self.equipped_amulet_anoint.as_deref(),
            archetype_input: &self.archetype_input,
            main_gem_name,
            main_gem_level,
            main_gem_quality,
            economy: economy.or_else(|| self.cached_breakage_economy_ref()),
            craft_pool,
            league,
        })
    }

    fn update_archetype_input_from_snapshot(&mut self, snap: &Value) {
        let mut skill_groups = Vec::new();
        if let Some(groups) = snap.get("skills").and_then(|v| v.as_array()) {
            for grp in groups {
                if grp.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                    continue;
                }
                let grp_idx = grp.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                let is_main = grp.get("isMain").and_then(|v| v.as_bool()).unwrap_or(
                    grp_idx == self.character.main_socket_group
                        && self.character.main_socket_group > 0,
                );
                let weapon_set = grp
                    .get("weaponSet")
                    .and_then(|v| v.as_u64())
                    .and_then(|w| u8::try_from(w).ok())
                    .filter(|&w| w == 1 || w == 2);

                let mut active_names = Vec::new();
                let mut supports = Vec::new();
                if let Some(gems) = grp.get("gems").and_then(|v| v.as_array()) {
                    for g in gems {
                        if g.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                            continue;
                        }
                        let name = g
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        if name.is_empty() {
                            continue;
                        }
                        if g.get("isSupport").and_then(|v| v.as_bool()).unwrap_or(false) {
                            supports.push(name.to_string());
                        } else {
                            active_names.push(name.to_string());
                        }
                    }
                }
                if active_names.is_empty()
                    && let Some(lbl) = grp
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    active_names.push(lbl.to_string());
                }
                for (ai, active_skill) in active_names.into_iter().enumerate() {
                    skill_groups.push(archetypes::EquippedSkillGroup {
                        active_skill,
                        supports: supports.clone(),
                        enabled: true,
                        weapon_set,
                        is_main: is_main && ai == 0,
                        socket_group_index: grp_idx,
                    });
                }
            }
        }

        let live_skills: Vec<archetypes::LiveSkill> = snap
            .get("liveSkills")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        self.cached_skill_types.clear();
        for ls in &live_skills {
            let key = ls.name.trim().to_ascii_lowercase();
            if !key.is_empty() && !ls.skill_types.is_empty() {
                self.cached_skill_types.insert(key, ls.skill_types.clone());
            }
        }

        let mut allocated_keystones = Vec::new();
        let mut seen_ks = HashSet::new();
        if let Some(arr) = snap.get("allocatedKeystones").and_then(|v| v.as_array()) {
            for ks in arr {
                if let Some(s) = ks.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && seen_ks.insert(s.to_ascii_lowercase())
                {
                    allocated_keystones.push(s.to_string());
                }
            }
        }

        let mut equipped_uniques = Vec::new();
        let mut seen_uniques = HashSet::new();
        let mut push_unique = |info: &Value| {
            if let Some(uname) = extract_snapshot_unique_name(info)
                && seen_uniques.insert(uname.to_ascii_lowercase())
            {
                equipped_uniques.push(uname);
            }
        };

        if let Some(items_obj) = snap.get("items").and_then(|v| v.as_object()) {
            for info in items_obj.values() {
                push_unique(info);
            }
        }

        let mut weapon_set1_types = Vec::new();
        let mut weapon_set2_types = Vec::new();
        let push_wep_type = |dst: &mut Vec<String>, info: &Value, itype: &str| {
            dst.push(itype.to_string());
            let base = info
                .get("base")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let sub = info
                .get("subType")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if itype.eq_ignore_ascii_case("shield")
                && (contains_ascii_ci(base, "buckler")
                    || sub.eq_ignore_ascii_case("evasion")
                    || contains_ascii_ci(sub, "buckler"))
            {
                dst.push("Buckler".to_string());
            } else if itype.eq_ignore_ascii_case("staff")
                && (contains_ascii_ci(sub, "warstaff") || contains_ascii_ci(sub, "quarterstaff"))
            {
                dst.push("Quarterstaff".to_string());
            }
        };
        if let Some(ws_obj) = snap.get("weaponSetItems").and_then(|v| v.as_object()) {
            for (sname, info) in ws_obj {
                push_unique(info);
                let itype = info
                    .get("type")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if itype.is_empty() {
                    continue;
                }
                let ws = info
                    .get("weaponSet")
                    .and_then(|v| v.as_u64())
                    .unwrap_or_else(|| {
                        if sname.ends_with("Swap") || sname.ends_with("Set 2") {
                            2
                        } else {
                            1
                        }
                    });
                match ws {
                    1 => push_wep_type(&mut weapon_set1_types, info, itype),
                    2 => push_wep_type(&mut weapon_set2_types, info, itype),
                    _ => {}
                }
            }
        } else if let Some(items_obj) = snap.get("items").and_then(|v| v.as_object()) {
            for (sname, info) in items_obj {
                if !sname.starts_with("Weapon ") {
                    continue;
                }
                let itype = info
                    .get("type")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if itype.is_empty() {
                    continue;
                }
                if sname.ends_with("Swap") || sname.ends_with("Set 2") {
                    push_wep_type(&mut weapon_set2_types, info, itype);
                } else {
                    push_wep_type(&mut weapon_set1_types, info, itype);
                }
            }
        }

        self.archetype_input = archetypes::BuildDetectionInput {
            class_name: self.character.class_name.clone(),
            ascendancy: self.character.ascend_class_name.clone().unwrap_or_default(),
            level: self.character.level,
            skill_groups,
            equipped_uniques,
            allocated_keystones,
            weapon_set1_types,
            weapon_set2_types,
            base_stats: self.last_base_stats.clone(),
            live_skills,
            stat_sensitivities: self.stat_sensitivities.clone(),
        };
    }

    #[cfg(test)]
    pub(crate) fn update_archetype_from_snapshot(&mut self, snap: &Value) {
        self.update_archetype_input_from_snapshot(snap);
        self.cached_archetype_report = Some(
            archetypes::BuildArchetypeAtlas::embedded()
                .detect_build_archetype(&self.archetype_input),
        );
    }

    fn rebuild_auto_target_guide_cache(&mut self) {
        if self.stat_sensitivities.is_empty() {
            self.cached_auto_target_guide = None;
            return;
        }
        const CANONICAL_SLOTS: &[&str] = &[
            "Weapon 1",
            "Weapon 2",
            "Body Armour",
            "Helmet",
            "Gloves",
            "Boots",
            "Amulet",
            "Ring",
            "Belt",
            "Jewel",
        ];
        let mut slot_affixes = HashMap::with_capacity(CANONICAL_SLOTS.len());
        for &slot in CANONICAL_SLOTS {
            let targets = archetypes::auto_target_affixes_from_sensitivities(
                slot,
                &self.stat_sensitivities,
                &self.last_base_stats,
                &self.archetype_input.live_skills,
            );
            if !targets.is_empty() {
                slot_affixes.insert(slot.to_string(), targets);
            }
        }
        if slot_affixes.is_empty() {
            self.cached_auto_target_guide = None;
            return;
        }
        self.cached_auto_target_guide = Some(ParsedGuide {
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
        });
    }

    /// Queries Lua once per build load/reload for PoB 2's live encounter scaling tables
    /// (`Data/Misc.lua`), Leave-One-Out slot leverage map, and live Stat Sensitivity probes,
    /// caching all three on `PobEngine` and refreshing the live build archetype report.
    fn refresh_profile_metrics(&mut self) {
        let fallback_bench = tiering::encounter_bench_for_level(self.character.level.max(1));
        self.encounter_bench = fallback_bench;
        self.slot_leverage.clear();
        self.stat_sensitivities.clear();

        if let Ok(resp) = self.rpc("build_profile_metrics", json!({})) {
            if let Some(bench_val) = resp.get("encounter_bench")
                && let Ok(parsed_bench) = serde_json::from_value::<EncounterBench>(bench_val.clone())
                && parsed_bench.map_mob_hp > 0.0
                && parsed_bench.boss_slam_dmg > 0.0
            {
                self.encounter_bench = parsed_bench;
            }
            if let Some(lev_val) = resp.get("slot_leverage")
                && let Ok(parsed_lev) =
                    serde_json::from_value::<HashMap<String, SlotLeverage>>(lev_val.clone())
            {
                self.slot_leverage = parsed_lev;
            }
            if let Some(sens_val) = resp.get("statSensitivities")
                && let Ok(parsed_sens) =
                    serde_json::from_value::<Vec<archetypes::StatSensitivity>>(sens_val.clone())
            {
                self.stat_sensitivities = parsed_sens;
            }
        }
        self.archetype_input.stat_sensitivities = self.stat_sensitivities.clone();
        self.cached_archetype_report = Some(
            archetypes::BuildArchetypeAtlas::embedded()
                .detect_build_archetype(&self.archetype_input),
        );
        self.rebuild_auto_target_guide_cache();
    }

    fn build_dirs_unchanged(&self) -> bool {
        if self.watched_build_dirs.is_empty() {
            return false;
        }
        if self
            .last_dir_scan
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2))
        {
            return false;
        }
        self.watched_build_dirs.iter().all(|(d, old_mt)| {
            let cur_mt = fs::metadata(d).and_then(|m| m.modified()).ok();
            cur_mt == *old_mt && cur_mt.is_some()
        })
    }

    fn ensure_build_fresh_in_place(&mut self) -> Result<bool, PobError> {
        self.reload_config_if_changed();

        // Fast path: if watched build directories haven't changed (within 2s) and loaded_path
        // still exists, skip recursive directory walking and just stat `loaded_path` without cloning.
        if self.build_dirs_unchanged()
            && let Some(ref lp) = self.loaded_path
            && let Ok(md) = fs::metadata(lp)
            && let Ok(mtime) = md.modified()
            && self.loaded_mtime == Some(mtime)
        {
            return Ok(false);
        }

        let xml_path = if let Some(ref lp) = self.loaded_path {
            if lp.exists() && self.build_dirs_unchanged() {
                lp.clone()
            } else {
                let (newest, dirs) = scan_newest_build_xml(&self.builds_dir);
                self.watched_build_dirs = dirs;
                self.last_dir_scan = Some(Instant::now());
                newest.ok_or_else(|| {
                    PobError::Invalid(format!(
                        "No saved PoB 2 build (.xml) found in {:?}",
                        self.builds_dir
                    ))
                })?
            }
        } else {
            let (newest, dirs) = scan_newest_build_xml(&self.builds_dir);
            self.watched_build_dirs = dirs;
            self.last_dir_scan = Some(Instant::now());
            newest.ok_or_else(|| {
                PobError::Invalid(format!(
                    "No saved PoB 2 build (.xml) found in {:?}",
                    self.builds_dir
                ))
            })?
        };

        let mtime = fs::metadata(&xml_path)
            .and_then(|m| m.modified())
            .map_err(|source| PobError::Io {
                context: "failed to stat PoB 2 build XML",
                source,
            })?;
        let path_changed = self.loaded_path.as_ref() != Some(&xml_path);
        let needs_reload = path_changed || self.loaded_mtime != Some(mtime);
        if needs_reload {
            let xml_text = fs::read_to_string(&xml_path).map_err(|source| PobError::Io {
                context: "failed to read PoB 2 build XML",
                source,
            })?;
            let stem = xml_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Build");
            self.rpc("load_build_xml", json!({ "xml": xml_text, "name": stem }))?;
            if path_changed {
                // Switching builds resets cached character name, stage override, and rotation pins
                // so auto-sync and rotation overrides never leak from Build A onto Build B.
                self.resolved_char_name = None;
                self.stage_override = None;
                self.rotation_overrides.clear();
            }
            self.loaded_path = Some(xml_path);
            self.loaded_mtime = Some(mtime);
            self.cache_stamp = None;
            self.clear_compare_cache();
            self.clear_mod_removal_cache();
            self.refresh_snapshot()?;
            self.sync_local_or_cached_guide();
        }
        Ok(needs_reload)
    }

    pub fn ensure_build_fresh(&mut self) -> Result<(PathBuf, bool), PobError> {
        let reloaded = self.ensure_build_fresh_in_place()?;
        let xml_path = self.loaded_path.clone().ok_or_else(|| {
            PobError::Invalid(format!(
                "No saved PoB 2 build (.xml) found in {:?}",
                self.builds_dir
            ))
        })?;
        Ok((xml_path, reloaded))
    }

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
        let cache_base: Option<PathBuf> = None;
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

    fn sync_local_or_cached_guide(&mut self) {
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

    fn rebuild_guide_progress_cache(&mut self) {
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

    fn build_rotation_context(&self) -> RotationContext<'_> {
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

    fn evaluate_slot_guide_or_auto_match(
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

    pub fn ping(&mut self) -> Value {
        self.reload_config_if_changed();
        let build = self
            .loaded_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let profile = self.active_profile();
        json!({
            "ok": true,
            "engine": concat!("rust-poe2-pob-overlay-v", env!("CARGO_PKG_VERSION")),
            "build": build,
            "profile": profile.build_match,
            "preset": profile.preset,
            "theme": self.config.ui.theme,
            "character": self.character,
            "sync": self.sync_info(),
            "guide": self.parsed_guide.as_ref().map(|g| json!({
                "title": g.title,
                "provider": g.provider,
                "stages": g.stages.len(),
            })),
        })
    }

    /// Instantly equips the candidate item into `slot` in PoB 2 and atomically saves the `.xml`.
    pub fn equip_item(&mut self, item_text: &str, slot: &str) -> Result<Value, PobError> {
        let (xml_path, _) = self.ensure_build_fresh()?;
        let path_str = xml_path.to_string_lossy().to_string();
        let res = match self.rpc(
            "equip_and_save",
            json!({
                "text": item_text,
                "slot": slot,
                "path": path_str,
            }),
        ) {
            Ok(v) => v,
            Err(e) => {
                self.loaded_mtime = None;
                self.clear_compare_cache();
                self.clear_mod_removal_cache();
                return Err(e.into());
            }
        };
        self.loaded_mtime = fs::metadata(&xml_path).and_then(|m| m.modified()).ok();
        self.clear_compare_cache();
        self.clear_mod_removal_cache();
        if let Err(e) = self.refresh_snapshot() {
            self.loaded_mtime = None;
            return Err(e);
        }
        self.last_sync_status = format!(
            "Equipped {} in {}",
            res.get("itemName").and_then(|v| v.as_str()).unwrap_or("item"),
            slot
        );
        Ok(res)
    }

    /// Snapshots sync metadata while holding the engine lock so network calls can run lock-free.
    pub fn prepare_sync_request(&mut self) -> Result<SyncRequest, PobError> {
        let (xml_path, _) = self.ensure_build_fresh()?;
        let profile = self.active_profile();
        let char_name_hint = profile
            .character_name
            .clone()
            .or_else(|| self.resolved_char_name.clone());
        Ok(SyncRequest {
            settings_xml: self.settings_xml.clone(),
            char_name_hint,
            expected_hash: self.character.last_character_hash.clone(),
            expected_league: self.character.last_league.clone(),
            loaded_path: xml_path,
        })
    }

    /// Imports an already-fetched character payload into PoB 2 and atomically saves its `.xml`.
    pub fn apply_sync_result(
        &mut self,
        fetched: FetchedCharacter,
        reason: &str,
    ) -> Result<Value, PobError> {
        let (xml_path, _) = self.ensure_build_fresh()?;
        if xml_path != fetched.target_xml {
            return Err(PobError::Invalid(format!(
                "Active build changed during sync; skipping stale import for {}",
                fetched.char_name
            )));
        }

        let path_str = xml_path.to_string_lossy().to_string();
        let res = match self.rpc(
            "import_character_json",
            json!({
                "charJson": fetched.json_str,
                "path": path_str,
                "clearItems": true,
                "clearSkills": true,
                "clearJewels": true,
            }),
        ) {
            Ok(v) => v,
            Err(e) => {
                self.loaded_mtime = None;
                self.cache_stamp = None;
                self.clear_compare_cache();
                self.clear_mod_removal_cache();
                return Err(e.into());
            }
        };
        self.resolved_char_name = Some(fetched.char_name.clone());
        self.loaded_mtime = fs::metadata(&xml_path).and_then(|m| m.modified()).ok();
        self.cache_stamp = None;
        self.clear_compare_cache();
        self.clear_mod_removal_cache();
        if let Err(e) = self.refresh_snapshot() {
            self.loaded_mtime = None;
            return Err(e);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.last_sync_epoch = now;
        let lvl = res
            .get("level")
            .and_then(|v| v.as_i64())
            .unwrap_or(self.character.level);
        self.last_sync_status = format!("Synced {} (Lv {lvl})", fetched.char_name);
        Ok(json!({
            "ok": true,
            "character": fetched.char_name,
            "level": lvl,
            "reason": reason,
            "details": res,
            "guide_progress": self.current_guide_progress(),
        }))
    }

    fn make_error_result(&self, item_text: &str, err_msg: String) -> ComparisonResult {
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

        let loaded_mtime = self.loaded_mtime;
        let profile = self.active_profile();
        let weights = profile.effective_weights();
        let guide_stage_idx = self.parsed_guide.as_ref().map(|g| {
            pick_stage_index(
                g,
                self.character.level,
                self.stage_override.or(profile.guide_stage),
            )
        });
        let build_file = xml_path.to_string_lossy().to_string();
        let build_name = self.active_build_name();
        let sync_info = self.sync_info();
        let guide_progress = self.current_guide_progress();
        let archetype_report = self.current_archetype_report();

        let mut results: Vec<Option<ComparisonResult>> = vec![None; items.len()];
        let mut uncached: Vec<(usize, String)> = Vec::new();

        for (idx, raw) in items.iter().enumerate() {
            if is_unidentified_item(raw) {
                results[idx] = Some(self.make_error_result(
                    raw,
                    "Unidentified item: identify it in-game before comparing".to_string(),
                ));
                continue;
            }
            let header = parse_item_header(raw);
            if contains_ascii_ci(&header.item_class, "waystone") {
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

            let char_level = (self.character.level > 0).then_some(self.character.level as u32);
            let eval_text = if normalize_q20 {
                normalize_item_potential_for_level(raw, char_level)
                    .map(|(n, _)| n)
                    .unwrap_or_else(|| raw.clone())
            } else {
                raw.clone()
            };

            if let Some(mt) = loaded_mtime
                && let Some(arc_res) = self.cache_get(&xml_path, mt, &eval_text)
            {
                let mut cached = (*arc_res).clone();
                cached.reloaded_build = false;
                cached.elapsed_ms = 0.0;
                cached.timestamp = now_epoch_f64();
                cached.sync_info = sync_info.clone();
                if cached.base_stats.is_empty() && !self.last_base_stats.is_empty() {
                    cached.base_stats = self.last_base_stats.clone();
                }
                if cached.guide_progress.is_none() && guide_progress.is_some() {
                    cached.guide_progress = guide_progress.clone();
                }
                if cached.archetype_report.is_none() && archetype_report.is_some() {
                    cached.archetype_report = archetype_report.clone();
                }
                for slot in &mut cached.slots {
                    rehydrate_trimmed_new_stats_if_needed(slot);
                }
                if cached.item_demand.is_none() {
                    cached.item_demand = Some(
                        archetypes::BuildArchetypeAtlas::embedded().match_clipboard_item(raw),
                    );
                }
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
                let texts: Vec<&str> = chunk.iter().map(|(_, t)| t.as_str()).collect();
                match self.rpc(
                    "compare_batch_raw",
                    json!({
                        "items": texts,
                        "fields": STAT_FIELDS,
                    }),
                ) {
                    Ok(batch_val) => {
                        let shared_base = batch_val.get("baseStats").map(f64_map);
                        if let Some(ref sb) = shared_base
                            && !sb.is_empty()
                        {
                            self.last_base_stats = sb.clone();
                        }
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
                                match self.build_comparison_from_raw(
                                    eval_text,
                                    raw_entry,
                                    shared_base.as_ref(),
                                    &profile,
                                    &weights,
                                    guide_stage_idx,
                                    &build_file,
                                    &build_name,
                                    reloaded && *orig_idx == 0,
                                    per_item_ms,
                                ) {
                                    Ok(res) => {
                                        if let Some(mt) = loaded_mtime {
                                            self.cache_insert(&xml_path, mt, eval_text.clone(), &res);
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
                        } else {
                            let emsg =
                                "compare_batch_raw returned unexpected result count".to_string();
                            for (orig_idx, _) in chunk {
                                results[*orig_idx] = Some(
                                    self.make_error_result(&items[*orig_idx], emsg.clone()),
                                );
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
                                results[*orig_idx] = Some(
                                    self.make_error_result(&items[*orig_idx], emsg.clone()),
                                );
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
                    match self.rpc(
                        "compare_item_raw",
                        json!({ "text": eval_text, "fields": STAT_FIELDS }),
                    ) {
                        Ok(raw_entry) => {
                            let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
                            match self.build_comparison_from_raw(
                                eval_text,
                                &raw_entry,
                                None,
                                &profile,
                                &weights,
                                guide_stage_idx,
                                &build_file,
                                &build_name,
                                reloaded && *orig_idx == 0,
                                elapsed_ms,
                            ) {
                                Ok(res) => {
                                    if let Some(mt) = loaded_mtime {
                                        self.cache_insert(&xml_path, mt, eval_text.clone(), &res);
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
        if let Some(first_line) = item_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            && first_line.starts_with("Item Class:")
            && contains_ascii_ci(first_line, "waystone")
        {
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
            return Ok(result);
        }

        let reloaded = self.ensure_build_fresh_in_place()?;
        let loaded_mtime = self.loaded_mtime;

        // O(1) zero-allocation LRU cache check (skipped when `!persist_state` so readonly
        // Virtual Bench diffs never read/mutate `compare_cache` or advance LRU ticks).
        if persist_state
            && let (Some(lp), Some(mt)) = (self.loaded_path.as_deref(), loaded_mtime)
        {
            let stamp_ok = self.cache_stamp_matches(lp, mt);
            if stamp_ok {
                self.cache_tick = self.cache_tick.wrapping_add(1);
                let tick = self.cache_tick;
                if let Some(entry) = self.compare_cache.get_mut(item_text) {
                    entry.0 = tick;
                    let arc_cached = Arc::clone(&entry.1);
                    let mut cached = (*arc_cached).clone();
                    cached.reloaded_build = false;
                    cached.elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
                    cached.timestamp = now_epoch_f64();
                    cached.sync_info = self.sync_info();
                    self.hydrate_cached_comparison(&mut cached);
                    let mut mutated = false;
                    if cached.item_demand.is_none() {
                        cached.item_demand = Some(
                            archetypes::BuildArchetypeAtlas::embedded()
                                .match_clipboard_item(item_text),
                        );
                        mutated = true;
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
                    self.last_active_comparison =
                        Some((item_text.to_string(), cached.clone()));
                    if mutated
                        && let Some(xml_path) = self.loaded_path.clone()
                    {
                        self.cache_insert(&xml_path, mt, item_text.to_string(), &cached);
                    }
                    self.persist_comparison(Arc::new(cached.clone()));
                    return Ok(cached);
                }
            }
        }

        let profile = self.active_profile();
        let weights = profile.effective_weights();
        let guide_stage_idx = self.parsed_guide.as_ref().map(|g| {
            pick_stage_index(
                g,
                self.character.level,
                self.stage_override.or(profile.guide_stage),
            )
        });

        let skip_base = !reloaded && !self.last_base_stats.is_empty();
        let raw = self.rpc(
            "compare_item_raw",
            json!({
                "text": item_text,
                "fields": STAT_FIELDS,
                "skipBaseStats": skip_base,
            }),
        )?;

        let xml_path = self.loaded_path.clone().unwrap_or_default();
        let build_file = xml_path.to_string_lossy().to_string();
        let build_name = self.active_build_name();
        let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;

        let mut result = self.build_comparison_from_raw_inner(
            item_text,
            &raw,
            None,
            &profile,
            &weights,
            guide_stage_idx,
            &build_file,
            &build_name,
            reloaded,
            elapsed_ms,
            persist_state,
        )?;

        if compute_potential {
            let known_runes = Some(result.item_meta.props.rune_count);
            self.attach_item_potentials(item_text, known_runes, &mut result.slots);
            result.elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
        }

        if persist_state {
            self.last_active_comparison = Some((item_text.to_string(), result.clone()));
            if let Some(mt) = loaded_mtime {
                self.cache_insert(&xml_path, mt, item_text.to_string(), &result);
            }
            self.persist_comparison(Arc::new(result.clone()));
        }

        Ok(result)
    }

    /// Evaluates the Q20 + Iron Rune normalized potential of `item_text` once and attaches it to
    /// every matching compatible slot in `slots` (zero extra Lua calls across multi-slot items).
    /// Uses `potentialMode: true, skipBaseStats: true` on Lua and skips unused guide/affix/archetype
    /// analysis in Rust while producing bit-for-bit identical `PotentialSummary` & `potential_tier_label`.
    fn attach_item_potentials(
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
            "fields": STAT_FIELDS,
            "potentialMode": true,
            "skipBaseStats": skip_base,
        });
        if !pinned_groups.is_empty() {
            rpc_params["pinnedRotationGroups"] = json!(pinned_groups);
        }
        let raw = self.rpc("compare_item_raw", rpc_params)?;

        let breakage_econ = self.breakage_economy_snapshot();
        let owned_base_stats = raw
            .get("baseStats")
            .filter(|v| v.is_object())
            .map(f64_map)
            .filter(|m| !m.is_empty());
        let base_stats: &HashMap<String, f64> = owned_base_stats
            .as_ref()
            .unwrap_or(&self.last_base_stats);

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

            let mut eval = evaluate_slot_with_rotation(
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
            eval.breakage = breakage::analyze_slot_breakage_with_meta(
                &eval,
                slot_meta,
                slot_base_stats,
                breakage_econ.as_deref(),
            );
            if let Some(sb) = comp_base_stats_owned {
                eval.slot_base_stats = sb;
            }
            pot_slots.push(eval);
        }

        Ok((pot_slots, armour_new, phys_dps_new))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_comparison_from_raw(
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
            profile,
            weights,
            guide_stage_idx,
            build_file,
            build_name,
            reloaded,
            elapsed_ms,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_comparison_from_raw_inner(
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
        update_base_stats: bool,
    ) -> Result<ComparisonResult, PobError> {
        let header = parse_item_header(item_text);
        let base_stats = if let Some(bs) = raw.get("baseStats").filter(|v| v.is_object()) {
            let parsed = f64_map(bs);
            if !parsed.is_empty() && update_base_stats {
                self.last_base_stats = parsed.clone();
            }
            parsed
        } else if let Some(sb) = shared_base_stats {
            sb.clone()
        } else {
            self.last_base_stats.clone()
        };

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
                        obj.get("kind").and_then(|v| v.as_str()).unwrap_or("explicit"),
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

        let clip = parse_clipboard_item_extras(item_text);
        let lua_sockets = ip.get("sockets").and_then(|v| v.as_i64()).unwrap_or(0);
        let total_sockets = lua_sockets.max(clip.sockets);
        let lua_corrupted = ip.get("corrupted").and_then(|v| v.as_bool()).unwrap_or(false)
            || ip.get("mirrored").and_then(|v| v.as_bool()).unwrap_or(false)
            || ip.get("sanctified").and_then(|v| v.as_bool()).unwrap_or(false);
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

        let item_props = ItemProps {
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
        };

        let comps = raw
            .get("comparisons")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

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
        let raw_req_str = raw.get("reqStr").and_then(|v| v.as_i64());
        let raw_req_dex = raw.get("reqDex").and_then(|v| v.as_i64());
        let raw_req_int = raw.get("reqInt").and_then(|v| v.as_i64());
        let base_ignores_attr = first_comp_ignores
            || (comps.is_empty()
                && base_stats
                    .get("IgnoreAttributeRequirements")
                    .copied()
                    .is_some_and(|v| v > 0.5));
        let (top_req_str, top_req_dex, top_req_int) = resolve_lua_attr_reqs(
            raw_req_str,
            raw_req_dex,
            raw_req_int,
            first_comp_has_computed,
            base_ignores_attr,
            first_comp_str_satisfies,
            &clip,
        );
        let mut item_meta = ItemMeta {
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

        // Deduplicate guide_match and ranked_affixes across symmetric slots (e.g. Ring 1 & Ring 2)
        let mut guide_match_cache: HashMap<String, Option<GuideItemMatch>> = HashMap::new();
        let mut affix_cache: HashMap<String, Vec<RankedAffix>> = HashMap::new();

        // Pure-Rust cross-build meta demand & per-slot archetype focus (< 0.1 ms, zero Lua calls)
        let atlas = archetypes::BuildArchetypeAtlas::embedded();
        let parsed_demand = archetypes::ParsedDemandItem::from_clipboard(item_text);
        let item_demand = atlas.match_item_to_archetypes(&parsed_demand);
        let breakage_econ = self.breakage_economy_snapshot();
        let rot_ctx = self.build_rotation_context();

        let mut slots = Vec::with_capacity(comps.len());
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

            // Respect Lua's explicit `"unequipsOffhand": ""` (key present, empty string) so
            // keystones like Giant's Blood / Instruments of Power aren't overridden by Rust's fallback.
            let unequips_offhand = match comp.get("unequipsOffhand") {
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
                    if slot_name == "Weapon 1" && is_two_hand_type(&item_meta.item_type) {
                        if let Some((oh_name, oh_type)) = self.equipped_items.get("Weapon 2") {
                            let bow_quiver = contains_ascii_ci(&item_meta.item_type, "bow")
                                && !contains_ascii_ci(&item_meta.item_type, "crossbow")
                                && oh_type.eq_ignore_ascii_case("quiver");
                            if !oh_name.is_empty() && !bow_quiver {
                                Some(oh_name.clone())
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };

            let skills = parse_comp_skills(comp);

            let comp_base_stats_owned = comp
                .get("baseStats")
                .filter(|v| v.is_object())
                .map(f64_map)
                .filter(|m| !m.is_empty());
            let slot_base_stats: &HashMap<String, f64> =
                comp_base_stats_owned.as_ref().unwrap_or(&base_stats);

            let norm_slot = normalize_pob_slot(&slot_name);
            let guide_match = guide_match_cache
                .entry(norm_slot.clone())
                .or_insert_with(|| {
                    self.evaluate_slot_guide_or_auto_match(&slot_name, &item_meta, guide_stage_idx)
                })
                .clone();

            let ranked_affixes = if comp_base_stats_owned.is_some() {
                rank_item_affixes(
                    &slot_name,
                    &item_meta,
                    slot_base_stats,
                    &profile.pinned_stats,
                    guide_match.as_ref(),
                    item_text,
                )
            } else {
                affix_cache
                    .entry(norm_slot)
                    .or_insert_with(|| {
                        rank_item_affixes(
                            &slot_name,
                            &item_meta,
                            slot_base_stats,
                            &profile.pinned_stats,
                            guide_match.as_ref(),
                            item_text,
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
                    item_text,
                );
                item_meta.props.open_prefixes = op;
                item_meta.props.open_suffixes = os;
            }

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

            let mut eval = evaluate_slot_with_rotation(
                &self.character,
                slot_meta,
                weights,
                guide_match,
                ranked_affixes,
                slot_name,
                equipped_name,
                unequips_offhand,
                slot_base_stats,
                new_stats,
                skills,
                Some(&rot_ctx),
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
                &profile.preset,
                Some(&self.encounter_bench),
                &self.slot_leverage,
                Some(slot_base_stats),
                Some(&eval.new_stats),
            ));
            eval.breakage = breakage::analyze_slot_breakage_with_meta(
                &eval,
                slot_meta,
                slot_base_stats,
                breakage_econ.as_deref(),
            );
            if let Some(sb) = comp_base_stats_owned {
                eval.slot_base_stats = sb;
            }
            eval.upgrade_focus = self.cached_archetype_report.as_ref().map(|rep| {
                atlas.classify_upgrade_focus(
                    rep,
                    &parsed_demand,
                    eval.deltas.dps_pct,
                    eval.deltas.ehp_pct,
                    eval.deltas.move_speed_pct,
                    eval.deltas.new_aoe_mod - eval.deltas.old_aoe_mod,
                )
            });
            slots.push(eval);
        }

        if slots.is_empty() {
            return Err(PobError::Invalid(
                "no compatible equipment slot found".to_string(),
            ));
        }

        // Prefer usable slots over unusable slots, ranking by tier_report.net_score when present
        // (falling back to legacy score) and guarding against NaN/Inf.
        let best_slot_index = slots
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
            base_stats,
            guide_progress: self.current_guide_progress(),
            sync_info: self.sync_info(),
            waystone: None,
            price: None,
            price_only: false,
            sell_threshold_ex: None,
            sell_hint: None,
            sell_strictness: None,
            archetype_report: self.cached_archetype_report.clone(),
            item_demand: Some(item_demand),
            base_craft_hint: None,
        })
    }
}

impl Drop for PobEngine {
    fn drop(&mut self) {
        self.kill_bridge();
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

    pub fn load_or_export_oneshot_bytes_in(
        &self,
        cache_root: &Path,
    ) -> Result<Vec<u8>, PobError> {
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

fn resolve_lua_attr_reqs(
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

#[derive(Deserialize)]
struct CraftPoolProbe {
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    bases: Option<Vec<serde::de::IgnoredAny>>,
    #[serde(default)]
    mods: Option<Vec<serde::de::IgnoredAny>>,
}

fn is_valid_craft_pool_bytes(bytes: &[u8]) -> bool {
    let Ok(probe) = serde_json::from_slice::<CraftPoolProbe>(bytes) else {
        return false;
    };
    probe.ok != Some(false)
        && probe.bases.as_ref().is_some_and(|b| !b.is_empty())
        && probe.mods.as_ref().is_some_and(|m| !m.is_empty())
}

fn trim_cached_slot_new_stats(stats: &mut HashMap<String, f64>) {
    stats.retain(|k, _| CACHED_NEW_STATS_KEYS.contains(&k.as_str()));
    stats.shrink_to_fit();
}

fn strip_comparison_for_cache(res: &ComparisonResult) -> Arc<ComparisonResult> {
    let mut slim = res.clone();
    slim.base_stats = HashMap::new();
    slim.archetype_report = None;
    slim.guide_progress = None;
    for slot in &mut slim.slots {
        trim_cached_slot_new_stats(&mut slot.new_stats);
    }
    Arc::new(slim)
}

fn rehydrate_trimmed_new_stats_if_needed(slot: &mut SlotEvaluation) {
    let d = &slot.deltas;
    if slot.new_stats.contains_key("TotalEHP") || slot.new_stats.contains_key("Life") {
        return;
    }
    if d.new_dps <= 0.0
        && d.new_ehp <= 0.0
        && d.new_life <= 0.0
        && d.new_es <= 0.0
        && d.new_str <= 0.0
        && d.new_dex <= 0.0
        && d.new_int <= 0.0
    {
        return;
    }
    let m = &mut slot.new_stats;
    if !d.dps_key.is_empty() {
        m.insert(d.dps_key.clone(), d.new_dps);
    }
    m.insert("AverageDamage".into(), d.new_avg_hit);
    m.insert("TotalDotDPS".into(), d.new_dot_dps);
    m.insert("HitChance".into(), d.new_hit_chance);
    m.insert("Speed".into(), d.new_speed);
    m.insert("ActionSpeedMod".into(), d.new_action_speed / 100.0);
    m.insert("CritChance".into(), d.new_crit);
    m.insert("CritMultiplier".into(), d.new_crit_multi / 100.0);
    m.insert("AreaOfEffectMod".into(), d.new_aoe_mod / 100.0);
    m.insert("ArmourBreakPerHit".into(), d.new_armour_break);
    m.insert("HeavyStunBuildupAvg".into(), d.new_stun_buildup);
    m.insert("ManaCost".into(), d.new_mana_cost);
    m.insert(
        "TotalEHP".into(),
        if d.new_ehp_inf { 1e15 } else { d.new_ehp },
    );
    m.insert("PhysicalMaximumHitTaken".into(), d.new_phys_max);
    m.insert("FireMaximumHitTaken".into(), d.new_fire_max);
    m.insert("ColdMaximumHitTaken".into(), d.new_cold_max);
    m.insert("LightningMaximumHitTaken".into(), d.new_light_max);
    m.entry("ChaosMaximumHitTaken".into()).or_insert_with(|| {
        if d.new_chaos_max_hit_inf {
            1e15
        } else {
            d.new_chaos_max
        }
    });
    m.insert("Life".into(), d.new_life);
    m.insert("EnergyShield".into(), d.new_es);
    m.insert("Mana".into(), d.new_mana);
    m.insert("Spirit".into(), d.new_spirit);
    m.insert("SpiritUnreserved".into(), d.new_spirit_unreserved);
    m.insert("Armour".into(), d.new_armour);
    m.insert("PhysicalDamageReduction".into(), d.new_pdr);
    m.insert("FireEffectiveAppliedArmour".into(), d.new_ele_armour);
    m.insert("ColdEffectiveAppliedArmour".into(), d.new_ele_armour);
    m.insert("LightningEffectiveAppliedArmour".into(), d.new_ele_armour);
    m.insert("Evasion".into(), d.new_evasion);
    m.insert("EvadeChance".into(), d.new_evade_chance);
    m.insert("DeflectChance".into(), d.new_deflect_chance);
    m.insert("EffectiveBlockChance".into(), d.new_block);
    m.insert("BlockChance".into(), d.new_block);
    m.insert("EffectiveSpellBlockChance".into(), d.new_spell_block);
    m.insert("LifeRegenRecovery".into(), d.new_life_regen);
    m.insert("LifeLeechRateTotal".into(), d.new_life_leech);
    m.insert("LifeOnHitRate".into(), d.new_life_on_hit);
    m.insert("LifeOnBlock".into(), d.new_life_on_block);
    m.insert("LifeRecoup".into(), d.new_life_recoup);
    m.insert("EnergyShieldRegenRecovery".into(), d.new_es_regen);
    m.insert("EnergyShieldRecharge".into(), d.new_es_recharge);
    m.insert("ManaRegenRecovery".into(), d.new_mana_regen);
    m.insert("ManaLeechRateTotal".into(), d.new_mana_leech);
    m.insert("FireResist".into(), d.new_fire_res);
    m.insert("ColdResist".into(), d.new_cold_res);
    m.insert("LightningResist".into(), d.new_light_res);
    m.insert("ChaosResist".into(), d.new_chaos_res);
    m.insert("FireResistMax".into(), d.fire_res_max_new);
    m.insert("ColdResistMax".into(), d.cold_res_max_new);
    m.insert("LightningResistMax".into(), d.light_res_max_new);
    m.insert("ChaosResistMax".into(), d.chaos_res_max_new);
    m.insert("FireResistOverCap".into(), d.new_fire_overcap);
    m.insert("ColdResistOverCap".into(), d.new_cold_overcap);
    m.insert("LightningResistOverCap".into(), d.new_light_overcap);
    m.insert("ChaosResistOverCap".into(), d.new_chaos_overcap);
    m.insert("StunThreshold".into(), d.new_stun_thresh);
    m.insert("AilmentThreshold".into(), d.new_ailment_thresh);
    m.insert("CritExtraDamageReduction".into(), d.new_crit_dr);
    m.insert("Str".into(), d.new_str);
    m.insert("Dex".into(), d.new_dex);
    m.insert("Int".into(), d.new_int);
    m.insert("ReqStr".into(), d.build_req_str);
    m.insert("ReqDex".into(), d.build_req_dex);
    m.insert("ReqInt".into(), d.build_req_int);
    m.insert(
        "EffectiveMovementSpeedMod".into(),
        1.0 + d.new_ms_pct / 100.0,
    );
    m.insert("LightRadiusMod".into(), d.new_light_radius_pct / 100.0);
    m.insert(
        "EffectiveLootRarityMod".into(),
        1.0 + d.new_rarity_pct / 100.0,
    );
    m.insert("PresenceRadiusMetres".into(), d.new_presence_m);
}

fn parse_comp_skills(comp: &Value) -> Vec<SkillDelta> {
    let Some(arr) = comp.get("skills").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut skills = Vec::with_capacity(arr.len());
    for sk in arr {
        let base_dps = sk.get("baseDps").and_then(|v| v.as_f64()).unwrap_or(0.0);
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
            in_rotation: false,
            base_dps,
            new_dps,
            dps_delta: delta,
            dps_pct: pct,
            base_avg_hit: sk.get("baseAvgHit").and_then(|v| v.as_f64()).unwrap_or(0.0),
            new_avg_hit: sk.get("newAvgHit").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_ignite_dps: sk
                .get("baseIgniteDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_ignite_dps: sk
                .get("newIgniteDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_bleed_dps: sk
                .get("baseBleedDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_bleed_dps: sk
                .get("newBleedDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_poison_dps: sk
                .get("basePoisonDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_poison_dps: sk
                .get("newPoisonDps")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_dot_dps: sk.get("baseDotDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
            new_dot_dps: sk.get("newDotDps").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_speed: sk.get("baseSpeed").and_then(|v| v.as_f64()).unwrap_or(0.0),
            new_speed: sk.get("newSpeed").and_then(|v| v.as_f64()).unwrap_or(0.0),
            base_hit_chance: sk
                .get("baseHitChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_hit_chance: sk
                .get("newHitChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_crit_chance: sk
                .get("baseCritChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_crit_chance: sk
                .get("newCritChance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_crit_multi: sk
                .get("baseCritMulti")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_crit_multi: sk
                .get("newCritMulti")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_mana_cost: sk
                .get("baseManaCost")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            new_mana_cost: sk
                .get("newManaCost")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            base_aoe_mod: sk.get("baseAoeMod").and_then(|v| v.as_f64()).unwrap_or(1.0),
            new_aoe_mod: sk.get("newAoeMod").and_then(|v| v.as_f64()).unwrap_or(1.0),
        });
    }
    skills
}

fn apply_potential_from_slots(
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

fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn extract_snapshot_unique_name(info: &Value) -> Option<String> {
    let rarity = info.get("rarity").and_then(|v| v.as_str()).unwrap_or("");
    if !rarity.eq_ignore_ascii_case("unique") && !rarity.eq_ignore_ascii_case("relic") {
        return None;
    }
    if let Some(title) = info
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(title.to_string());
    }
    let name = info
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let base = info
        .get("base")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !base.is_empty() {
        let suffix = format!(", {base}");
        if let Some(stripped) = name.strip_suffix(&suffix) {
            let trimmed = stripped.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    Some(name.to_string())
}

fn guide_cache_key(source: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in source.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}.json")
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
fn pob_craft_pool_hash(pob_dir: &Path) -> String {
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
        hash_file("TreeData/1_0/tree.lua", &pob_dir.join("TreeData/1_0/tree.lua"));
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
fn atomic_write_craft_cache(path: &Path, content: &str) -> Result<(), PobError> {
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

fn read_cached_guide_fallback_in(cache_base: &Path, src: &str) -> Option<ParsedGuide> {
    let cfile = cache_base.join("guides").join(guide_cache_key(src));
    let raw = fs::read_to_string(&cfile).ok()?;
    let parsed = serde_json::from_str::<ParsedGuide>(&raw).ok()?;
    let has_content = parsed.stages.iter().any(|s| {
        !s.passive_order.is_empty() || !s.skill_groups.is_empty() || !s.slot_affixes.is_empty()
    });
    has_content.then_some(parsed)
}

fn write_cached_guide_in(cache_base: &Path, src: &str, parsed: &ParsedGuide) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(prefix: &str) -> PathBuf {
        let seq = poe2_core::platform::next_unique_id();
        let dir = std::env::temp_dir().join(format!(
            "poe2-overlay-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn make_stub_engine(loaded_path: Option<PathBuf>, builds_dir: PathBuf) -> PobEngine {
        let (tx, _rx) = mpsc::channel();
        PobEngine {
            config: AppConfig::default(),
            config_stamp: None,
            pob_dir: PathBuf::from("/nonexistent/pob"),
            builds_dir,
            watched_build_dirs: Vec::new(),
            last_dir_scan: None,
            settings_xml: PathBuf::from("/nonexistent/Settings.xml"),
            bridge_lua: PathBuf::from("/nonexistent/pob_bridge.lua"),
            luajit: "/nonexistent/luajit-test-stub".to_string(),
            zlib_path: String::new(),
            state_writer: tx,
            child: None,
            bridge_killer: BridgeKiller::new(),
            stdin_tx: None,
            stdout_rx: None,
            stderr_ring: Arc::new(Mutex::new(VecDeque::new())),
            rpc_write_buf: Vec::new(),
            in_rpc_recovery: Arc::new(AtomicBool::new(false)),
            next_id: 1,
            loaded_path,
            loaded_mtime: None,
            character: CharacterInfo {
                level: 23,
                class_name: "Warrior".to_string(),
                ..Default::default()
            },
            snapshot: BuildSnapshotLite::default(),
            equipped_items: HashMap::new(),
            equipped_item_subtypes: HashMap::new(),
            equipped_amulet_anoint: None,
            granted_notables: HashSet::new(),
            passive_points_used: None,
            last_base_stats: HashMap::new(),
            encounter_bench: EncounterBench::default(),
            slot_leverage: HashMap::new(),
            stat_sensitivities: Vec::new(),
            cached_auto_target_guide: None,
            cached_skill_types: HashMap::new(),
            rotation_overrides: HashMap::new(),
            archetype_input: archetypes::BuildDetectionInput::default(),
            cached_archetype_report: None,
            allocated_notable_names: HashSet::new(),
            main_gem_info: None,
            shared_economy: None,
            cached_breakage_economy: None,
            loaded_guide_src: None,
            parsed_guide: None,
            guide_meta_resolved: false,
            guide_node_meta: HashMap::new(),
            guide_gem_meta: HashMap::new(),
            stage_override: None,
            cached_guide_progress: None,
            cache_stamp: None,
            compare_cache: HashMap::new(),
            last_active_comparison: None,
            cache_tick: 0,
            mod_removal_stamp: None,
            mod_removal_cache: HashMap::new(),
            mod_removal_tick: 0,
            resolved_char_name: None,
            last_sync_epoch: 0,
            last_sync_status: "Not synced yet".to_string(),
            skip_config_reload: true,
            guide_cache_base: None,
        }
    }

    #[test]
    fn compare_error_result_preserves_candidate_raw_item_header_and_build_file() {
        let build_path = PathBuf::from("/tmp/fake-pob-builds/The Wall.xml");
        let empty_dir = unique_test_dir("empty-builds");
        let mut eng = make_stub_engine(Some(build_path.clone()), empty_dir.clone());

        let unid_shield = "\
Item Class: Shields
Rarity: Rare
Dusk Duty
Barricade Tower Shield
--------
Unidentified";
        let res = eng.compare(unid_shield);
        assert!(!res.ok);
        assert!(res.error.as_deref().unwrap_or("").contains("Unidentified"));
        assert_eq!(res.candidate_raw, unid_shield);
        assert_eq!(res.item_header.item_class, "Shields");
        assert_eq!(res.item_header.rarity, ItemRarity::Rare);
        assert_eq!(res.item_header.name, "Dusk Duty");
        assert_eq!(res.item_header.base, "Barricade Tower Shield");
        assert_eq!(res.build_file, build_path.to_string_lossy());
        assert_eq!(res.build_name, "The Wall");
        assert_eq!(res.preset_name, "balanced");
        assert_eq!(res.character.level, 23);
        assert!(res.timestamp > 0.0);

        // Missing-build error path on an identified item must also preserve metadata
        let id_item = "\
Item Class: Shields
Rarity: Rare
Dusk Duty
Barricade Tower Shield
--------
Armour: 153
--------
+80 to Armour";
        let res2 = eng.compare(id_item);
        assert!(!res2.ok);
        assert!(res2.error.is_some());
        assert_eq!(res2.candidate_raw, id_item);
        assert_eq!(res2.item_header.name, "Dusk Duty");
        assert_eq!(res2.build_file, build_path.to_string_lossy());
        assert_eq!(res2.build_name, "The Wall");
        assert_eq!(res2.preset_name, "balanced");
        assert_eq!(res2.character.level, 23);
        assert!(res2.timestamp > 0.0);

        // Unloaded engine must emit empty build_name (never bogus "Build") and clean preset_name
        let unloaded = make_stub_engine(None, empty_dir.clone());
        let unloaded_err = unloaded.make_error_result(unid_shield, "no build".to_string());
        assert_eq!(unloaded_err.build_file, "");
        assert_eq!(unloaded_err.build_name, "");
        assert_eq!(unloaded_err.preset_name, "balanced");
        assert_eq!(unloaded_err.character.level, 0);

        // Batch error path on a loaded engine must also retain character.level & preset_name
        let batch_err = eng.compare_batch_items(&[unid_shield.to_string()], false, || false);
        assert_eq!(batch_err.len(), 1);
        assert!(!batch_err[0].ok);
        assert_eq!(batch_err[0].build_name, "The Wall");
        assert_eq!(batch_err[0].preset_name, "balanced");
        assert_eq!(batch_err[0].character.level, 23);

        let _ = fs::remove_dir_all(&empty_dir);
    }

    #[test]
    fn apply_fetched_guide_pob_code_falls_back_to_cached_guide_on_decode_error() {
        let sandbox_cache = unique_test_dir("guide-cache");
        let test_src = format!(
            "https://pobb.in/test-stale-fallback-{}",
            std::process::id()
        );

        let cached_guide = ParsedGuide {
            title: "The Wall Warbringer".to_string(),
            provider: "pobb.in".to_string(),
            source_url: test_src.clone(),
            stages: vec![ParsedGuideStage {
                name: "Act 2".to_string(),
                min_level: 15,
                max_level: 30,
                passive_order: vec![3936, 5710],
                skill_groups: Vec::new(),
                slot_affixes: HashMap::new(),
                notes: Vec::new(),
            }],
        };
        write_cached_guide_in(&sandbox_cache, &test_src, &cached_guide);

        let mut eng = make_stub_engine(None, PathBuf::from("/nonexistent/builds"));
        eng.guide_cache_base = Some(sandbox_cache.clone());

        // With allow_stale_fallback == false (force refresh), stale cache must NOT mask decode error
        let forced_err = eng.apply_fetched_guide_opts(
            &test_src,
            FetchedGuide::PobCode {
                source_url: test_src.clone(),
                code: "<html>Cloudflare challenge interstitial</html>".to_string(),
            },
            false,
        );
        assert!(
            forced_err.is_err(),
            "force refresh (allow_stale_fallback=false) must surface decode error"
        );
        assert!(eng.loaded_guide_source().is_none());

        // Default apply_fetched_guide (allow_stale_fallback=true) falls back to sandboxed cache
        let res = eng.apply_fetched_guide(
            &test_src,
            FetchedGuide::PobCode {
                source_url: test_src.clone(),
                code: "<html>Cloudflare challenge interstitial</html>".to_string(),
            },
        );
        assert!(
            res.is_ok(),
            "expected stale-cache fallback on PobCode decode failure, got: {res:?}"
        );
        assert_eq!(eng.loaded_guide_source(), Some(test_src.as_str()));
        assert_eq!(
            eng.parsed_guide.as_ref().map(|g| g.title.as_str()),
            Some("The Wall Warbringer")
        );

        // Uncached URL with invalid PoB code must still fail
        let uncached_src = format!("https://pobb.in/test-uncached-{}", std::process::id());
        let err_res = eng.apply_fetched_guide(
            &uncached_src,
            FetchedGuide::PobCode {
                source_url: uncached_src.clone(),
                code: "<html>Cloudflare</html>".to_string(),
            },
        );
        assert!(err_res.is_err());

        let _ = fs::remove_dir_all(&sandbox_cache);
    }

    #[test]
    fn sync_local_or_cached_guide_clears_old_guide_on_broken_raw_pob_code() {
        let sandbox_cache = unique_test_dir("guide-sync-clear");
        let mut eng = make_stub_engine(None, PathBuf::from("/nonexistent/builds"));
        eng.guide_cache_base = Some(sandbox_cache.clone());

        let old_src = "https://pobb.in/old-guide".to_string();
        let old_guide = ParsedGuide {
            title: "Old Guide".to_string(),
            provider: "pobb.in".to_string(),
            source_url: old_src.clone(),
            stages: vec![ParsedGuideStage {
                name: "Act 1".to_string(),
                min_level: 1,
                max_level: 20,
                passive_order: vec![101],
                skill_groups: Vec::new(),
                slot_affixes: HashMap::new(),
                notes: Vec::new(),
            }],
        };
        eng.apply_fetched_guide(&old_src, FetchedGuide::Parsed(old_guide))
            .expect("old guide should load");
        assert_eq!(eng.loaded_guide_source(), Some(old_src.as_str()));
        assert!(eng.parsed_guide.is_some());

        // Switch profile guide_source to a malformed raw PoB code (>64 base64-like chars, no URL/file)
        let broken_pob_code = "eNrtBrokenNotValidZlibPayloadAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        eng.config.default_profile.guide_source = Some(broken_pob_code.to_string());
        eng.sync_local_or_cached_guide();

        assert!(
            eng.loaded_guide_source().is_none(),
            "old guide must be cleared when switching to a broken raw PoB code"
        );
        assert!(eng.parsed_guide.is_none());
        assert!(eng.current_guide_progress().is_none());

        let _ = fs::remove_dir_all(&sandbox_cache);
    }

    #[test]
    fn build_comparison_from_raw_trusts_exact_lua_rune_count() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        let wand_text = r#"Item Class: Wands
Rarity: Rare
Arcane Branch
Attuned Wand
--------
Sockets: S S
--------
Item Level: 75
--------
+90 to maximum Mana (rune)
+100% increased Spell Damage (rune)
--------
+60% increased Spell Damage"#;
        // Clipboard heuristic sees 2 (rune) lines, but PoB 2 Lua reports exact runeCount = 1
        // (e.g. a 2-line single Soul Core). Rust must trust Lua's exact 1 rather than max(1, 2)!
        let raw = json!({
            "ok": true,
            "itemName": "Arcane Branch",
            "baseName": "Attuned Wand",
            "itemType": "Wand",
            "rarity": "RARE",
            "reqLevel": 65,
            "reqStr": 0,
            "reqDex": 0,
            "reqInt": 100,
            "baseStats": { "CombinedDPS": 1000.0, "TotalEHP": 5000.0, "Life": 2000.0 },
            "itemProps": {
                "quality": 20,
                "itemLevel": 75,
                "corrupted": false,
                "sockets": 2,
                "runeCount": 1,
                "mods": [
                    { "line": "+90 to maximum Mana", "kind": "rune" },
                    { "line": "+100% increased Spell Damage", "kind": "rune" },
                    { "line": "+60% increased Spell Damage", "kind": "explicit" }
                ]
            },
            "comparisons": [{
                "slot": "Weapon 1",
                "equippedItemId": 0,
                "equippedItemName": null,
                "reqStr": 0,
                "reqDex": 0,
                "reqInt": 100,
                "newStats": { "CombinedDPS": 1200.0, "TotalEHP": 5000.0, "Life": 2000.0, "Int": 150.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });
        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let res = eng
            .build_comparison_from_raw(
                wand_text,
                &raw,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("comparison should succeed");
        assert_eq!(res.item_meta.props.sockets, 2);
        assert_eq!(res.item_meta.props.rune_count, 1);
        assert_eq!(res.item_meta.props.empty_sockets, 1);
    }

    #[test]
    fn snapshot_detects_archetype_and_comparison_attaches_demand_and_focus() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/Eviscerate.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character = CharacterInfo {
            level: 88,
            class_name: "Duelist".to_string(),
            ascend_class_name: Some("Master at Arms".to_string()),
            main_socket_group: 1,
            ..Default::default()
        };
        eng.last_base_stats.insert("Life".into(), 2600.0);
        eng.last_base_stats.insert("Armour".into(), 9500.0);
        eng.last_base_stats.insert("FireResist".into(), 75.0);
        eng.last_base_stats.insert("ColdResist".into(), 75.0);
        eng.last_base_stats.insert("LightningResist".into(), 62.0);
        eng.last_base_stats.insert("SpiritUnreserved".into(), 45.0);

        let snap = json!({
            "ok": true,
            "allocatedKeystones": ["Giant's Blood"],
            "skills": [
                {
                    "index": 1,
                    "label": "Eviscerate",
                    "enabled": true,
                    "isMain": true,
                    "weaponSet": 1,
                    "gems": [
                        { "name": "Eviscerate", "isSupport": false, "enabled": true },
                        { "name": "Brutality II", "isSupport": true, "enabled": true },
                        { "name": "Close Combat I", "isSupport": true, "enabled": true },
                        { "name": "Rapid Attacks II", "isSupport": true, "enabled": true }
                    ]
                },
                {
                    "index": 2,
                    "label": "Herald of Blood",
                    "enabled": true,
                    "isMain": false,
                    "weaponSet": null,
                    "gems": [
                        { "name": "Herald of Blood", "isSupport": false, "enabled": true },
                        { "name": "Magnified Area I", "isSupport": true, "enabled": true }
                    ]
                }
            ],
            "items": {
                "Belt": {
                    "name": "Headhunter, Heavy Belt",
                    "base": "Heavy Belt",
                    "rarity": "UNIQUE",
                    "type": "Belt"
                }
            },
            "weaponSetItems": {
                "Weapon 1": {
                    "name": "Cataclysm Edge, Broad Greatsword",
                    "base": "Broad Greatsword",
                    "rarity": "RARE",
                    "type": "Two Hand Sword",
                    "weaponSet": 1
                }
            }
        });

        eng.update_archetype_from_snapshot(&snap);
        let rep = eng
            .current_archetype_report()
            .expect("archetype report should be cached");
        let primary = rep.primary.as_ref().expect("primary archetype detected");
        assert_eq!(primary.id, "eviscerate_master_at_arms");
        assert!(primary.matched_uniques.iter().any(|u| u == "Headhunter"));
        assert!(primary.matched_keystones.iter().any(|k| k == "Giant's Blood"));
        assert!(!rep.weapon_set_audit.as_ref().unwrap().swap_configured);
        assert!(
            rep.combos
                .iter()
                .any(|c| c.role == "clear" && c.state == archetypes::ComboState::Active)
        );
        assert!(
            rep.combos
                .iter()
                .any(|c| c.role == "boss" && c.state == archetypes::ComboState::Partial)
        );

        let sword_text = r#"Item Class: Two Hand Swords
Rarity: Rare
Cataclysm Edge
Broad Greatsword
--------
Physical Damage: 240-410 (augmented)
Attacks per Second: 1.45 (augmented)
--------
Item Level: 82
--------
145% increased Physical Damage
+5 to Level of all Melee Skills
22% increased Attack Speed"#;

        let raw = json!({
            "ok": true,
            "itemName": "Cataclysm Edge",
            "baseName": "Broad Greatsword",
            "itemType": "Two Hand Sword",
            "rarity": "RARE",
            "reqLevel": 78,
            "reqStr": 140,
            "reqDex": 100,
            "reqInt": 0,
            "baseStats": { "CombinedDPS": 120000.0, "TotalEHP": 35000.0, "Life": 2600.0, "Armour": 9500.0, "FireResist": 75.0, "ColdResist": 75.0, "LightningResist": 75.0 },
            "itemProps": {
                "quality": 20,
                "itemLevel": 82,
                "pDps": 471.0,
                "totalDps": 471.0,
                "mods": [
                    { "line": "145% increased Physical Damage", "kind": "explicit" },
                    { "line": "+5 to Level of all Melee Skills", "kind": "explicit" },
                    { "line": "22% increased Attack Speed", "kind": "explicit" }
                ]
            },
            "comparisons": [{
                "slot": "Weapon 1",
                "equippedItemName": "Old Sword",
                "reqStr": 140,
                "reqDex": 100,
                "reqInt": 0,
                "newStats": { "CombinedDPS": 165000.0, "TotalEHP": 35000.0, "Life": 2600.0, "Armour": 9500.0, "FireResist": 75.0, "ColdResist": 75.0, "LightningResist": 75.0, "Str": 180.0, "Dex": 140.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });

        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let res = eng
            .build_comparison_from_raw(
                sword_text,
                &raw,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/Eviscerate.xml",
                "Eviscerate",
                false,
                1.0,
            )
            .expect("comparison should succeed");

        assert_eq!(
            res.archetype_report
                .as_ref()
                .and_then(|r| r.primary.as_ref())
                .map(|p| p.id.as_str()),
            Some("eviscerate_master_at_arms")
        );
        let demand = res.item_demand.as_ref().expect("item_demand attached");
        assert_eq!(demand.category, "weapon.twosword");
        assert_eq!(demand.matches[0].archetype_id, "eviscerate_master_at_arms");
        assert!(demand.features.meta_demand_share >= 0.15);

        let focus = res.slots[0]
            .upgrade_focus
            .as_ref()
            .expect("upgrade_focus attached");
        assert_eq!(focus.primary_axis, "Boss / Single-Target");
        assert!(focus.matched_boss_keys.iter().any(|k| k == "Physical DPS"));
        let pill = tiering::format_axis_focus_pill(
            res.slots[0].tier_report.as_ref().unwrap(),
            Some(focus),
        );
        assert!(
            pill.as_deref().is_some_and(|p| p.starts_with("Boss / ST")),
            "expected Boss / ST focus pill, got {pill:?}"
        );

        // Non-equippable / error fallback path STILL computes cross-build demand on identified items
        let radiant_grief = r#"Item Class: Helmets
Rarity: Unique
Radiant Grief
Lace Hood
--------
Evasion Rating: 95
--------
Enemies in your Presence are Ignited as though dealt 100 Base Fire Damage"#;
        let err_res = eng.make_error_result(radiant_grief, "no compatible slot".to_string());
        assert!(err_res.archetype_report.is_some());
        let err_demand = err_res.item_demand.as_ref().expect("demand attached on error fallback");
        assert!(err_demand.features.combo_enabler_score >= 0.90);
        assert!(
            err_demand
                .matches
                .iter()
                .any(|m| m.archetype_id == "radiant_grief_thorns_ritualist")
        );
    }

    #[test]
    fn snapshot_reads_weapon_set2_swap_items_and_backwards_compat_deserializes() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/Eviscerate.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character = CharacterInfo {
            level: 91,
            class_name: "Duelist".to_string(),
            ascend_class_name: Some("Master at Arms".to_string()),
            main_socket_group: 1,
            ..Default::default()
        };
        let snap = json!({
            "allocatedKeystones": [],
            "skills": [
                {
                    "index": 1,
                    "enabled": true,
                    "isMain": true,
                    "weaponSet": 1,
                    "gems": [{ "name": "Eviscerate", "isSupport": false, "enabled": true }]
                },
                {
                    "index": 2,
                    "enabled": true,
                    "isMain": false,
                    "weaponSet": 2,
                    "gems": [{ "name": "Engage", "isSupport": false, "enabled": true }]
                }
            ],
            "items": {},
            "weaponSetItems": {
                "Weapon 1": {
                    "name": "Rare Sword",
                    "rarity": "RARE",
                    "type": "Two Hand Sword",
                    "weaponSet": 1
                },
                "Weapon 1 Swap": {
                    "name": "Greentusk, Broad Greatsword",
                    "title": "Greentusk",
                    "base": "Broad Greatsword",
                    "rarity": "UNIQUE",
                    "type": "Two Hand Sword",
                    "weaponSet": 2
                }
            }
        });
        eng.update_archetype_from_snapshot(&snap);
        let rep = eng.current_archetype_report().unwrap();
        assert_eq!(rep.primary.as_ref().unwrap().id, "eviscerate_master_at_arms");
        assert!(rep.weapon_set_audit.as_ref().unwrap().swap_configured);
        assert!(
            rep.combos
                .iter()
                .any(|c| c.role == "boss" && c.state == archetypes::ComboState::Active)
        );
        assert!(
            rep.primary
                .as_ref()
                .unwrap()
                .matched_uniques
                .iter()
                .any(|u| u == "Greentusk")
        );

        // Verify v0.5.1 JSON without new optional fields deserializes cleanly (100% backwards-compat)
        let mut legacy = serde_json::to_value(ComparisonResult::default()).unwrap();
        let obj = legacy.as_object_mut().unwrap();
        obj.remove("archetype_report");
        obj.remove("item_demand");
        let parsed: ComparisonResult = serde_json::from_value(legacy).unwrap();
        assert!(parsed.archetype_report.is_none());
        assert!(parsed.item_demand.is_none());
    }

    #[test]
    fn build_comparison_from_raw_propagates_simulated_jewel_socket_preview() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character = CharacterInfo {
            level: 27,
            class_name: "Warrior".to_string(),
            ..Default::default()
        };
        let jewel_text = r#"Item Class: Jewels
Rarity: Rare
Blight Eye
Ruby
--------
Item Level: 27
--------
12% increased Melee Damage
10% increased Armour
6% increased Attack Speed"#;

        let raw_sim = json!({
            "ok": true,
            "itemName": "Blight Eye",
            "baseName": "Ruby",
            "itemType": "Jewel",
            "rarity": "RARE",
            "reqLevel": 0,
            "reqStr": 0,
            "reqDex": 0,
            "reqInt": 0,
            "baseStats": {
                "CombinedDPS": 1000.0,
                "TotalEHP": 2500.0,
                "Life": 700.0,
                "Armour": 600.0,
                "PhysicalMaximumHitTaken": 1200.0,
                "FireMaximumHitTaken": 1200.0,
                "ColdMaximumHitTaken": 1200.0,
                "LightningMaximumHitTaken": 1200.0
            },
            "itemProps": {
                "quality": 0,
                "itemLevel": 27,
                "mods": [
                    { "line": "12% increased Melee Damage", "kind": "explicit" },
                    { "line": "10% increased Armour", "kind": "explicit" },
                    { "line": "6% increased Attack Speed", "kind": "explicit" }
                ]
            },
            "comparisons": [{
                "slot": "Jewel 26725",
                "equippedItemId": 0,
                "equippedItemName": null,
                "reqStr": 0,
                "reqDex": 0,
                "reqInt": 0,
                "simulatedSocket": true,
                "newStats": {
                    "CombinedDPS": 1180.0,
                    "TotalEHP": 2750.0,
                    "Life": 700.0,
                    "Armour": 660.0,
                    "PhysicalMaximumHitTaken": 1300.0,
                    "FireMaximumHitTaken": 1200.0,
                    "ColdMaximumHitTaken": 1200.0,
                    "LightningMaximumHitTaken": 1200.0
                },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });

        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let sim_res = eng
            .build_comparison_from_raw(
                jewel_text,
                &raw_sim,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("simulated jewel comparison should succeed");
        assert_eq!(sim_res.slots.len(), 1);
        let sim_eval = &sim_res.slots[0];
        assert!(sim_eval.simulated_socket);
        assert_eq!(sim_eval.slot, "Jewel Socket (Preview)");
        assert_eq!(
            sim_eval.blockers.first().map(String::as_str),
            Some("No Jewel socket allocated on your tree yet: simulated in 1 open socket")
        );
        assert!(
            !sim_eval.blockers[0].starts_with('!'),
            "simulated socket notice must be a soft warning, not a '!' hard blocker"
        );
        assert_ne!(
            sim_eval.decision, SlotDecision::Unusable,
            "good simulated jewel must retain its real upgrade verdict, got: {}",
            sim_eval.decision
        );
        assert_ne!(
            sim_eval.tier_report.as_ref().unwrap().tier_code,
            UpgradeTierCode::Blocked,
            "soft simulated socket warning must not trigger BLOCKED tier"
        );

        // Normal allocated jewel socket (simulatedSocket omitted) keeps original slot name & flag false
        let mut raw_normal = raw_sim;
        raw_normal["comparisons"][0]
            .as_object_mut()
            .unwrap()
            .remove("simulatedSocket");
        let norm_res = eng
            .build_comparison_from_raw(
                jewel_text,
                &raw_normal,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("normal jewel comparison should succeed");
        let norm_eval = &norm_res.slots[0];
        assert!(!norm_eval.simulated_socket);
        assert_eq!(norm_eval.slot, "Jewel 26725");
        assert!(
            !norm_eval
                .blockers
                .iter()
                .any(|b| b.contains("No Jewel socket allocated"))
        );
    }

    #[test]
    fn config_reload_resets_stage_override_on_guide_source_change() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.config.default_profile.guide_source = Some("https://pobb.in/guide-a".into());
        eng.set_stage_override(Some(3));
        assert_eq!(eng.stage_override, Some(3));

        // Same guide_source -> stage_override preserved!
        let mut same_cfg = eng.config.clone();
        same_cfg.ui.scale = 1.1;
        eng.apply_reloaded_config(same_cfg, None);
        assert_eq!(eng.stage_override, Some(3));

        // Different guide_source -> stage_override MUST reset to None!
        let mut changed_cfg = eng.config.clone();
        changed_cfg.default_profile.guide_source = Some("https://pobb.in/guide-b".into());
        eng.apply_reloaded_config(changed_cfg, None);
        assert_eq!(
            eng.stage_override, None,
            "stage_override must reset when guide_source changes"
        );
    }

    #[test]
    fn stage_switch_recomputes_ranked_affixes_advice_and_score_plus_zero_guide_sensitivity_fallback() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character = CharacterInfo {
            level: 45,
            class_name: "Warrior".into(),
            ascend_class_name: Some("Warbringer".into()),
            main_socket_group: 1,
            ..Default::default()
        };
        eng.last_base_stats.insert("FireResist".into(), 40.0);
        eng.last_base_stats.insert("FireResistMax".into(), 75.0);
        eng.stat_sensitivities = vec![
            archetypes::StatSensitivity {
                key: "ele_res".into(),
                label: "+25% Ele Res".into(),
                unit: "+25% Ele Res".into(),
                dps_pct: 0.0,
                ehp_pct: 25.0,
                max_hit_pct: 0.0,
            },
            archetypes::StatSensitivity {
                key: "life".into(),
                label: "+100 Max Life".into(),
                unit: "+100 max Life".into(),
                dps_pct: 0.0,
                ehp_pct: 11.0,
                max_hit_pct: 11.0,
            },
        ];

        // 1. Zero-guide fallback: NO guide attached yet, but statSensitivities populates Auto Targets!
        let ring_text = r#"Item Class: Rings
Rarity: Rare
Storm Band
Iron Ring
--------
Item Level: 45
--------
+80 to maximum Life
+35% to Fire Resistance"#;
        let auto_gm = eng
            .evaluate_slot_guide_match("Ring 1", ring_text)
            .expect("zero-guide sensitivity fallback should synthesize auto target affixes");
        assert_eq!(auto_gm.guide_name, "PoB Live Scaling");
        assert!(auto_gm.matched_affixes.iter().any(|a| a == "Maximum Life"));
        assert!(
            auto_gm
                .matched_affixes
                .iter()
                .any(|a| a == "Elemental Resistances")
        );

        // 2. Attach a 2-stage guide where Stage 0 wants Life+Fire Res (100% match) and
        //    Stage 1 wants Energy Shield+Intelligence (0% match), while Helmet slot is empty -> fallback!
        let mut st0_aff = HashMap::new();
        st0_aff.insert(
            "Ring".to_string(),
            vec!["Maximum Life".to_string(), "Fire Resistance".to_string()],
        );
        let mut st1_aff = HashMap::new();
        st1_aff.insert(
            "Ring".to_string(),
            vec!["Energy Shield".to_string(), "Intelligence".to_string()],
        );
        let guide = ParsedGuide {
            title: "Two-Stage Test Guide".into(),
            provider: "local".into(),
            source_url: "local.xml".into(),
            stages: vec![
                ParsedGuideStage {
                    name: "Campaign Life".into(),
                    min_level: 1,
                    max_level: 50,
                    passive_order: Vec::new(),
                    skill_groups: Vec::new(),
                    slot_affixes: st0_aff,
                    notes: Vec::new(),
                },
                ParsedGuideStage {
                    name: "Endgame CI ES".into(),
                    min_level: 51,
                    max_level: 100,
                    passive_order: Vec::new(),
                    skill_groups: Vec::new(),
                    slot_affixes: st1_aff,
                    notes: Vec::new(),
                },
            ],
        };
        eng.apply_fetched_guide("local.xml", FetchedGuide::Parsed(guide))
            .expect("guide applied");
        eng.set_stage_override(Some(0));

        // Empty guide slot (Helmet) falls back to live sensitivity auto targets!
        let helm_text = r#"Item Class: Helmets
Rarity: Rare
Iron Visage
Greathelm
--------
Armour: 240
--------
+85 to maximum Life
+30% to Fire Resistance"#;
        let helm_gm = eng
            .evaluate_slot_guide_match("Helmet", helm_text)
            .expect("empty guide slot should fall back to statSensitivities targets");
        assert_eq!(helm_gm.guide_name, "PoB Live Scaling");

        // Build ComparisonResult under Stage 0 (100% guide match)
        let raw = json!({
            "ok": true,
            "itemName": "Storm Band",
            "baseName": "Iron Ring",
            "itemType": "Ring",
            "rarity": "RARE",
            "reqLevel": 35,
            "reqStr": 0,
            "reqDex": 0,
            "reqInt": 0,
            "baseStats": { "CombinedDPS": 2000.0, "TotalEHP": 5000.0, "Life": 1200.0, "FireResist": 40.0, "ColdResist": 75.0, "LightningResist": 75.0 },
            "itemProps": {
                "itemLevel": 45,
                "mods": [
                    { "line": "+80 to maximum Life", "kind": "explicit" },
                    { "line": "+35% to Fire Resistance", "kind": "explicit" }
                ]
            },
            "comparisons": [{
                "slot": "Ring 1",
                "equippedItemName": "Old Ring",
                "newStats": { "CombinedDPS": 2000.0, "TotalEHP": 5600.0, "Life": 1280.0, "FireResist": 75.0, "ColdResist": 75.0, "LightningResist": 75.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });
        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let mut res = eng
            .build_comparison_from_raw(
                ring_text,
                &raw,
                None,
                &profile,
                &weights,
                Some(0),
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("stage 0 comparison succeeds");

        let score_s0 = res.slots[0].score;
        let life_prio_s0 = res.slots[0]
            .ranked_affixes
            .iter()
            .find(|a| a.text.contains("maximum Life"))
            .unwrap()
            .priority;
        assert_eq!(res.slots[0].guide_match.as_ref().unwrap().match_pct, 100);
        assert!(res.slots[0].advice.iter().any(|t| t.contains("Campaign Life")));

        // Switch to Stage 1 (0% match!) and re-evaluate cleanly without LuaJIT!
        eng.set_stage_override(Some(1));
        eng.reevaluate_comparison_for_stage(&mut res);

        let score_s1 = res.slots[0].score;
        let life_prio_s1 = res.slots[0]
            .ranked_affixes
            .iter()
            .find(|a| a.text.contains("maximum Life"))
            .unwrap()
            .priority;
        assert_eq!(res.slots[0].guide_match.as_ref().unwrap().match_pct, 0);
        assert!(
            score_s1 < score_s0 - 3.0,
            "score must decrease when guide match drops 100% -> 0%: s0={score_s0}, s1={score_s1}"
        );
        assert!(
            life_prio_s1 < life_prio_s0,
            "ranked_affixes priority must drop when Life is no longer a stage goal: s0={life_prio_s0}, s1={life_prio_s1}"
        );
        assert!(
            res.slots[0].advice.iter().any(|t| t.contains("Endgame CI ES")),
            "advice must reflect new stage name, got {:?}",
            res.slots[0].advice
        );
    }

    #[test]
    fn rotation_overrides_and_live_skill_types_control_combo_dps_in_engine() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        let snap = json!({
            "skills": [],
            "liveSkills": [
                { "name": "Shield Wall", "isMain": true, "skillTypes": ["Wall", "Attack", "Area"] },
                { "name": "Frost Blink", "isMain": false, "skillTypes": ["Spell", "Travel", "Blink"] },
                { "name": "Infernal Cry", "isMain": false, "skillTypes": ["Warcry", "EmpowersOtherSkill"] },
                { "name": "Sunder", "isMain": false, "skillTypes": ["Slam", "Attack", "Area"] }
            ],
            "items": {}
        });
        eng.update_archetype_from_snapshot(&snap);

        let raw = json!({
            "ok": true,
            "itemName": "Test Mace",
            "baseName": "Warpick",
            "itemType": "One Hand Mace",
            "rarity": "RARE",
            "baseStats": { "CombinedDPS": 1000.0, "TotalEHP": 5000.0 },
            "itemProps": { "mods": [] },
            "comparisons": [{
                "slot": "Weapon 1",
                "equippedItemName": "Old Mace",
                "newStats": { "CombinedDPS": 1200.0, "TotalEHP": 5000.0 },
                "skills": [
                    { "index": 1, "name": "Shield Wall", "isMain": true, "includeInFullDPS": false, "baseDps": 1000.0, "newDps": 1200.0, "baseSpeed": 1.4, "newSpeed": 1.4 },
                    { "index": 2, "name": "Frost Blink", "isMain": false, "includeInFullDPS": false, "baseDps": 500.0, "newDps": 500.0, "baseSpeed": 1.5, "newSpeed": 1.5 },
                    { "index": 3, "name": "Infernal Cry", "isMain": false, "includeInFullDPS": false, "baseDps": 400.0, "newDps": 440.0, "baseSpeed": 1.0, "newSpeed": 1.0 },
                    { "index": 4, "name": "Sunder", "isMain": false, "includeInFullDPS": false, "baseDps": 600.0, "newDps": 720.0, "baseSpeed": 1.1, "newSpeed": 1.1 }
                ],
                "unequipsOffhand": ""
            }]
        });
        let profile = eng.active_profile();
        let weights = profile.effective_weights();

        // Default: Shield Wall (1000) + Sunder (600) = 1600; Frost Blink (Travel) & Infernal Cry (Warcry) excluded!
        let mut res = eng
            .build_comparison_from_raw(
                "Item Class: One Hand Maces\nRarity: Rare\nTest Mace\nWarpick",
                &raw,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("comparison succeeds");
        assert!((res.slots[0].deltas.rotation_old_dps - 1600.0).abs() < 1e-6);

        // User pins Infernal Cry IN and Sunder OUT -> Shield Wall (1000) + Infernal Cry (400) = 1400!
        eng.set_rotation_override("Infernal Cry", Some(true));
        eng.set_rotation_override("Sunder", Some(false));
        eng.reevaluate_comparison_for_stage(&mut res);
        assert!((res.slots[0].deltas.rotation_old_dps - 1400.0).abs() < 1e-6);
    }

    #[test]
    fn copied_anoint_is_parsed_from_comp_and_preserved_across_stage_reevaluation() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        let amulet_text = "\
Item Class: Amulets
Rarity: Rare
Fate Collar
Solar Amulet
--------
Item Level: 78
--------
+14 to Spirit (implicit)
--------
+75 to maximum Life
+40% to Fire Resistance";

        let raw = json!({
            "ok": true,
            "itemName": "Fate Collar",
            "baseName": "Solar Amulet",
            "itemType": "Amulet",
            "rarity": "RARE",
            "reqLevel": 60,
            "reqStr": 0,
            "reqDex": 0,
            "reqInt": 0,
            "baseStats": { "CombinedDPS": 10000.0, "TotalEHP": 20000.0, "Life": 2000.0 },
            "itemProps": {
                "itemLevel": 78,
                "mods": [
                    { "line": "+14 to Spirit", "kind": "implicit" },
                    { "line": "+75 to maximum Life", "kind": "explicit" },
                    { "line": "+40% to Fire Resistance", "kind": "explicit" }
                ]
            },
            "comparisons": [{
                "slot": "Amulet",
                "equippedItemName": "Old Amulet",
                "copiedAnoint": "Allocates Crushing Verdict",
                "newStats": { "CombinedDPS": 11500.0, "TotalEHP": 22000.0, "Life": 2075.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });

        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let mut res = eng
            .build_comparison_from_raw(
                amulet_text,
                &raw,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("amulet comparison should succeed");
        assert_eq!(
            res.slots[0].copied_anoint.as_deref(),
            Some("Allocates Crushing Verdict")
        );

        // Must survive stage / rotation re-evaluation untouched!
        eng.reevaluate_comparison_for_stage(&mut res);
        assert_eq!(
            res.slots[0].copied_anoint.as_deref(),
            Some("Allocates Crushing Verdict")
        );

        // Empty or absent copiedAnoint maps cleanly to None
        let mut raw_empty = raw;
        raw_empty["comparisons"][0]["copiedAnoint"] = json!("   ");
        let res_empty = eng
            .build_comparison_from_raw(
                amulet_text,
                &raw_empty,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/The Wall.xml",
                "The Wall",
                false,
                1.0,
            )
            .expect("comparison with blank copiedAnoint succeeds");
        assert!(res_empty.slots[0].copied_anoint.is_none());
    }

    #[test]
    fn mod_removal_delta_deserializes_snake_and_camel_case_and_caches_with_lru_cap() {
        // 1. Direct serde deserialization (snake_case contract)
        let snake_json = json!({
            "mod_index": 2,
            "mod_line": "+42% to Fire Resistance",
            "dps_delta_pct": -0.5,
            "ehp_delta_pct": -14.2,
            "max_hit_delta": -1850.0,
            "res_uncapped": ["Fire"]
        });
        let direct: ModRemovalDelta =
            serde_json::from_value(snake_json.clone()).expect("snake_case serde");
        assert_eq!(direct.mod_index, 2);
        assert_eq!(direct.mod_line, "+42% to Fire Resistance");
        assert!((direct.dps_delta_pct - -0.5).abs() < 1e-6);
        assert!((direct.ehp_delta_pct - -14.2).abs() < 1e-6);
        assert!((direct.max_hit_delta - -1850.0).abs() < 1e-6);
        assert_eq!(direct.res_uncapped, vec!["Fire".to_string()]);

        // 2. RPC parser handles both camelCase (Lua bridge) and snake_case inside `{ "deltas": [...] }`
        let rpc_resp = json!({
            "ok": true,
            "deltas": [
                {
                    "modIndex": 0,
                    "modLine": "+85 to maximum Life",
                    "dpsDeltaPct": 0.0,
                    "ehpDeltaPct": -6.4,
                    "maxHitDelta": -420.0,
                    "resUncapped": []
                },
                snake_json
            ]
        });
        let parsed = parse_mod_removal_deltas(&rpc_resp);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].mod_index, 0);
        assert_eq!(parsed[0].mod_line, "+85 to maximum Life");
        assert!((parsed[0].ehp_delta_pct - -6.4).abs() < 1e-6);
        assert!((parsed[0].max_hit_delta - -420.0).abs() < 1e-6);
        assert!(parsed[0].res_uncapped.is_empty());
        assert_eq!(parsed[1].mod_index, 2);
        assert_eq!(parsed[1].res_uncapped, vec!["Fire".to_string()]);

        // 3. Bounded LRU cache (cap = 32) keyed by (slot, item_text, mods_key) evicts oldest,
        //    distinguishes distinct mods lists, and invalidates cleanly on mtime change
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        let xml = PathBuf::from("/tmp/fake-pob-builds/The Wall.xml");
        let t0 = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let mods_a = vec![(0usize, "+85 to maximum Life".to_string())];
        let mods_b = vec![(2usize, "+42% to Fire Resistance".to_string())];
        for i in 0..=MOD_REMOVAL_CACHE_CAP {
            eng.mod_removal_cache_insert(
                &xml,
                t0,
                "Ring 1".to_string(),
                format!("item-{i}"),
                mods_a.clone(),
                parsed.clone(),
            );
        }
        assert_eq!(eng.mod_removal_cache.len(), MOD_REMOVAL_CACHE_CAP);
        assert!(
            eng.mod_removal_cache_get(&xml, t0, "Ring 1", "item-0", &mods_a)
                .is_none(),
            "oldest entry must be evicted once cap=32 is exceeded"
        );
        let last_item = format!("item-{MOD_REMOVAL_CACHE_CAP}");
        assert!(
            eng.mod_removal_cache_get(&xml, t0, "Ring 1", &last_item, &mods_a)
                .is_some()
        );
        assert!(
            eng.mod_removal_cache_get(&xml, t0, "Ring 1", &last_item, &mods_b)
                .is_none(),
            "distinct mods list on same (slot, item_text) must not collide in mod_removal_cache"
        );
        // Changing build mtime invalidates cached results immediately
        let t1 = t0 + std::time::Duration::from_secs(5);
        assert!(
            eng.mod_removal_cache_get(&xml, t1, "Ring 1", &last_item, &mods_a)
                .is_none()
        );
    }

    #[test]
    fn craft_pool_hash_invalidates_on_data_change_and_warm_cache_skips_rpc() {
        let pob_root = unique_test_dir("pob-craft-data");
        let data_dir = pob_root.join("Data");
        fs::create_dir_all(&data_dir).unwrap();
        for fname in [
            "ModItem.lua",
            "Essence.lua",
            "ModBloodmarked.lua",
            "LiquidEmotions.lua",
        ] {
            fs::write(data_dir.join(fname), format!("-- {fname} v1\n")).unwrap();
        }
        let h1 = pob_craft_pool_hash(&pob_root);
        let h1_again = pob_craft_pool_hash(&pob_root);
        assert_eq!(h1, h1_again);
        assert_eq!(h1.len(), 16);

        // Warm cache hit returns cached JSON directly without spawning LuaJIT!
        let cache_root = unique_test_dir("pob-craft-cache");
        let cache_file = cache_root.join(format!("craft_pool_{h1}.json"));
        let payload = json!({
            "ok": true,
            "bases": [{ "id": "Metadata/Items/Rings/FourRing1", "name": "Iron Ring" }],
            "mods": [{ "id": "IncreasedLife8" }]
        });
        atomic_write_craft_cache(&cache_file, &payload.to_string()).unwrap();

        let mut eng = make_stub_engine(None, PathBuf::from("/nonexistent/builds"));
        eng.pob_dir = pob_root.clone();
        let loaded = eng
            .export_craft_pool_json_in(&cache_root)
            .expect("warm craft pool cache hit must succeed without LuaJIT");
        assert_eq!(loaded["mods"][0]["id"], "IncreasedLife8");
        let raw_bytes = eng
            .load_or_export_craft_pool_bytes_in(&cache_root)
            .expect("raw bytes craft pool cache hit must succeed without LuaJIT");
        assert!(is_valid_craft_pool_bytes(&raw_bytes));

        // Corrupt/empty `{}` cache file is rejected and deleted instead of returning an empty pool!
        atomic_write_craft_cache(&cache_file, "{}").unwrap();
        assert!(cache_file.exists());
        assert!(
            eng.load_or_export_craft_pool_bytes_in(&cache_root).is_err(),
            "corrupt empty {{}} craft pool cache must fail regeneration when LuaJIT is unavailable"
        );
        assert!(
            !cache_file.exists(),
            "corrupt empty {{}} craft pool cache file must be removed on validation failure"
        );

        // Changing any tracked PoB Data Lua file alters the hash
        fs::write(data_dir.join("Essence.lua"), "-- Essence.lua v2 updated!\n").unwrap();
        let h2 = pob_craft_pool_hash(&pob_root);
        assert_ne!(h1, h2, "craft pool hash must change when Essence.lua changes");

        let _ = fs::remove_dir_all(&pob_root);
        let _ = fs::remove_dir_all(&cache_root);
    }

    #[test]
    fn engine_build_doctor_and_stage_reeval_wire_breakage_and_anoints() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/CI Spark.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character.level = 86;
        eng.character.class_name = "Witch".to_string();
        eng.character.ascend_class_name = Some("Stormweaver".to_string());
        eng.last_base_stats.insert("Life".into(), 1.0);
        eng.last_base_stats.insert("EnergyShield".into(), 5800.0);
        eng.last_base_stats.insert("StunThreshold".into(), 1.0);
        eng.last_base_stats.insert("AilmentThreshold".into(), 1.0);
        eng.last_base_stats.insert("FireResist".into(), 75.0);
        eng.last_base_stats.insert("ColdResist".into(), 75.0);
        eng.last_base_stats.insert("LightningResist".into(), 75.0);
        eng.last_base_stats.insert("ChaosResist".into(), 100.0);
        eng.last_base_stats.insert("Int".into(), 140.0);
        eng.last_base_stats.insert("ReqInt".into(), 130.0);
        eng.main_gem_info = Some(("Spark".to_string(), 19, 12));
        eng.archetype_input
            .allocated_keystones
            .push("Chaos Inoculation".to_string());

        let doc = eng.build_doctor_report(None, None, "Standard");
        assert!(doc.character_summary.contains("CI Spark"));
        assert!(
            doc.findings
                .iter()
                .any(|f| f.category == poe2_core::types::DoctorCategory::StunFreeze)
        );
        assert!(
            doc.upgrade_roi
                .iter()
                .any(|u| u.category == poe2_core::types::RoiCategory::Gem && u.title.contains("Spark"))
        );
        assert!(!doc.weighted_trade_links.is_empty());

        // Reevaluating a ComparisonResult populates eval.breakage cleanly without Lua
        let mut new_stats = eng.last_base_stats.clone();
        new_stats.insert("Int".into(), 110.0);
        new_stats.insert("ColdResist".into(), 58.0);
        let mut cmp = ComparisonResult {
            ok: true,
            base_stats: eng.last_base_stats.clone(),
            slots: vec![SlotEvaluation {
                slot: "Ring 1".into(),
                new_stats,
                ..Default::default()
            }],
            ..Default::default()
        };
        eng.reevaluate_comparison_for_stage(&mut cmp);
        let brk = cmp.slots[0]
            .breakage
            .as_ref()
            .expect("reevaluate_comparison_for_stage must populate breakage");
        assert!(brk.has_hard_break);
        assert!(
            brk.issues
                .iter()
                .any(|i| i.kind == poe2_core::types::BreakageKind::Attr && i.label == "-20 Int")
        );
        assert!(
            brk.issues
                .iter()
                .any(|i| i.kind == poe2_core::types::BreakageKind::Resist && i.label == "-17% Cold Res")
        );
    }

    #[test]
    fn build_comparison_merges_clipboard_reqs_and_flags_direct_item_meta_breakage() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/Witch.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character.level = 85;
        let chest_text = r#"Item Class: Body Armours
Rarity: Rare
Titan Plate
Steel Plate
--------
Armour: 600
--------
Requirements:
Level: 72
Str: 150 (unmet)
--------
Item Level: 78
--------
+100 to maximum Life"#;
        // Simulate Lua returning reqStr=0 (e.g. parser missed Str req) while clipboard has Str: 150 (unmet)
        let raw = json!({
            "ok": true,
            "itemName": "Titan Plate",
            "baseName": "Steel Plate",
            "itemType": "Body Armour",
            "rarity": "RARE",
            "reqLevel": 72,
            "reqStr": 0,
            "reqDex": 0,
            "reqInt": 0,
            "baseStats": { "CombinedDPS": 10000.0, "TotalEHP": 20000.0, "Str": 20.0, "ReqStr": 0.0 },
            "itemProps": { "itemLevel": 78, "mods": [{ "line": "+100 to maximum Life", "kind": "explicit" }] },
            "comparisons": [{
                "slot": "Body Armour",
                "equippedItemName": "Old Robe",
                "reqStr": 0,
                "reqDex": 0,
                "reqInt": 0,
                "newStats": { "CombinedDPS": 10000.0, "TotalEHP": 22000.0, "Str": 20.0, "ReqStr": 0.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });
        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let res = eng
            .build_comparison_from_raw(
                chest_text,
                &raw,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/Witch.xml",
                "Witch",
                false,
                1.0,
            )
            .expect("comparison succeeds");
        assert_eq!(res.item_meta.req_str, 150);
        let brk = res.slots[0]
            .breakage
            .as_ref()
            .expect("merged clipboard Str req must trigger hard breakage");
        assert!(brk.has_hard_break);
        assert!(
            brk.issues
                .iter()
                .any(|i| i.kind == poe2_core::types::BreakageKind::Attr && i.label == "-130 Str")
        );
    }

    #[test]
    fn compare_item_readonly_leaves_compare_cache_lru_and_last_base_stats_untouched() {
        let builds_dir = unique_test_dir("readonly-cache-builds");
        fs::create_dir_all(&builds_dir).unwrap();
        let xml_path = builds_dir.join("ReadonlyBuild.xml");
        fs::write(&xml_path, "<PathOfBuilding2/>").unwrap();
        let xml_mtime = fs::metadata(&xml_path).unwrap().modified().unwrap();
        let dir_mtime = fs::metadata(&builds_dir).unwrap().modified().ok();

        let mut eng = make_stub_engine(Some(xml_path.clone()), builds_dir.clone());
        eng.loaded_mtime = Some(xml_mtime);
        eng.watched_build_dirs = vec![(builds_dir.clone(), dir_mtime)];
        eng.last_dir_scan = Some(Instant::now());
        eng.last_base_stats.insert("Life".into(), 2500.0);
        eng.last_base_stats.insert("CombinedDPS".into(), 12_000.0);

        let cached_item = "Item Class: Rings\nRarity: Rare\nReal Ring\nRuby Ring\n--------\nItem Level: 82\n--------\n+70 to maximum Life";
        eng.cache_insert(
            &xml_path,
            xml_mtime,
            cached_item.to_string(),
            &ComparisonResult {
                ok: true,
                candidate_raw: cached_item.to_string(),
                ..Default::default()
            },
        );
        let tick_before = eng.cache_tick;
        assert_eq!(eng.compare_cache.len(), 1);

        let synthetic_item = "Item Class: Rings\nRarity: Rare\nVirtual Craft\nRuby Ring\n--------\nItem Level: 82\n--------\n+150 to maximum Life";
        let mock_result = json!({
            "ok": true,
            "itemName": "Virtual Craft",
            "baseName": "Ruby Ring",
            "itemType": "Ring",
            "rarity": "RARE",
            "reqLevel": 60,
            "reqStr": 0,
            "reqDex": 0,
            "reqInt": 0,
            "baseStats": { "CombinedDPS": 99_999.0, "TotalEHP": 88_888.0, "Life": 9999.0 },
            "itemProps": {
                "itemLevel": 82,
                "mods": [{ "line": "+150 to maximum Life", "kind": "explicit" }]
            },
            "comparisons": [{
                "slot": "Ring 1",
                "equippedItemName": "Old Ring",
                "newStats": { "CombinedDPS": 100_000.0, "TotalEHP": 90_000.0, "Life": 10_149.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });

        #[cfg(unix)]
        {
            use std::process::{Command, Stdio};
            let mut child = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn dummy cat process for readonly RPC test");
            let stdin = child.stdin.take();
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(json!({ "id": 1, "result": mock_result }).to_string()))
                .unwrap();
            tx.send(Ok(json!({ "id": 2, "result": mock_result }).to_string()))
                .unwrap();
            eng.child = Some(child);
            eng.stdin_tx = stdin.map(spawn_stdin_writer);
            eng.stdout_rx = Some(rx);

            // 1. Readonly compare of a brand-new synthetic item must NOT populate compare_cache,
            //    must NOT advance cache_tick, and must NOT overwrite last_base_stats!
            let res = eng.compare_item_readonly(synthetic_item);
            assert!(res.ok, "readonly compare failed: {:?}", res.error);
            assert_eq!(res.slots.len(), 1);
            assert_eq!(eng.compare_cache.len(), 1);
            assert!(!eng.compare_cache.contains_key(synthetic_item));
            assert_eq!(eng.cache_tick, tick_before);
            assert_eq!(eng.last_base_stats.get("Life"), Some(&2500.0));
            assert_eq!(eng.last_base_stats.get("CombinedDPS"), Some(&12_000.0));

            // 2. Readonly compare of an already-cached item text must ALSO bypass compare_cache
            //    and leave its LRU tick completely untouched!
            let res2 = eng.compare_item_readonly(cached_item);
            assert!(res2.ok, "second readonly compare failed: {:?}", res2.error);
            assert_eq!(eng.compare_cache.len(), 1);
            assert_eq!(eng.cache_tick, tick_before);
            assert_eq!(eng.compare_cache.get(cached_item).map(|(t, _)| *t), Some(tick_before));
            assert_eq!(eng.last_base_stats.get("Life"), Some(&2500.0));

            eng.kill_bridge();
        }

        // Also verify build_comparison_from_raw_inner(..., false) preserves last_base_stats directly
        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let res_direct = eng
            .build_comparison_from_raw_inner(
                synthetic_item,
                &mock_result,
                None,
                &profile,
                &weights,
                None,
                &xml_path.to_string_lossy(),
                "ReadonlyBuild",
                false,
                1.0,
                false,
            )
            .expect("direct readonly build_comparison_from_raw_inner succeeds");
        assert_eq!(res_direct.base_stats.get("Life"), Some(&9999.0));
        assert_eq!(eng.last_base_stats.get("Life"), Some(&2500.0));

        let _ = fs::remove_dir_all(&builds_dir);
    }

    #[test]
    fn compare_cache_strips_dedups_trims_and_caps_at_128_and_shared_economy_and_inline_notables_work() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.last_base_stats.insert("Life".into(), 2400.0);
        eng.last_base_stats.insert("CombinedDPS".into(), 10_000.0);
        eng.last_base_stats.insert("TotalEHP".into(), 18_000.0);

        // 1. Inline allocatedNotables in get_build_snapshot avoids extra RPC
        let snap = json!({
            "allocatedNotables": ["Beef", "Resolute Technique", "Icebreaker"]
        });
        eng.refresh_allocated_notable_names_from_snapshot(&snap);
        assert!(eng.allocated_notable_names.contains("icebreaker"));
        assert!(eng.allocated_notable_names.contains("resolute technique"));

        // 2. set_shared_economy injects Arc<EconomySnapshot> without disk I/O
        let shared = Arc::new(poe2_price::economy::EconomySnapshot {
            league: "Conquerors of Wraeclast".into(),
            divine_ex_rate: 145.0,
            ..Default::default()
        });
        eng.set_shared_economy("Conquerors of Wraeclast".into(), Arc::clone(&shared));
        let got_econ = eng.breakage_economy_snapshot().expect("shared economy returned");
        assert!(Arc::ptr_eq(&got_econ, &shared));

        // 3. compare_cache strips base_stats / archetype_report / guide_progress, trims new_stats,
        //    and caps at COMPARE_CACHE_CAP = 128
        let xml = PathBuf::from("/tmp/fake-pob-builds/The Wall.xml");
        let mt = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut full_new_stats = HashMap::new();
        full_new_stats.insert("Life".into(), 2600.0);
        full_new_stats.insert("TotalEHP".into(), 20_000.0);
        full_new_stats.insert("CombinedDPS".into(), 11_000.0);
        full_new_stats.insert("ManaOnHitRate".into(), 14.0);
        full_new_stats.insert("EnergyShieldProtectsMana".into(), 1.0);
        full_new_stats.insert("Cooldown".into(), 2.0);
        for i in 0..=COMPARE_CACHE_CAP {
            let mut res = ComparisonResult {
                ok: true,
                base_stats: eng.last_base_stats.clone(),
                slots: vec![SlotEvaluation {
                    slot: "Ring 1".into(),
                    new_stats: full_new_stats.clone(),
                    deltas: StatDeltas {
                        dps_key: "CombinedDPS".into(),
                        old_dps: 10_000.0,
                        new_dps: 11_000.0,
                        old_ehp: 18_000.0,
                        new_ehp: 20_000.0,
                        old_life: 2400.0,
                        new_life: 2600.0,
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                ..Default::default()
            };
            res.candidate_raw = format!("item-{i}");
            eng.cache_insert(&xml, mt, format!("item-{i}"), &res);
        }
        assert_eq!(COMPARE_CACHE_CAP, 128);
        assert_eq!(eng.compare_cache.len(), 128);
        assert!(!eng.compare_cache.contains_key("item-0"));
        let last_key = format!("item-{COMPARE_CACHE_CAP}");
        let stored = eng.compare_cache.get(&last_key).unwrap().1.clone();
        assert!(stored.base_stats.is_empty(), "cached entry must strip base_stats");
        assert!(stored.archetype_report.is_none());
        assert!(stored.guide_progress.is_none());
        let ns = &stored.slots[0].new_stats;
        assert!(!ns.contains_key("Life"), "non-essential new_stats key must be trimmed");
        assert_eq!(ns.get("ManaOnHitRate"), Some(&14.0));
        assert_eq!(ns.get("EnergyShieldProtectsMana"), Some(&1.0));
        assert_eq!(ns.get("Cooldown"), Some(&2.0));

        // 4. mutate_and_reevaluate_cached cleanly rehydrates trimmed entries
        let reeval = eng
            .mutate_and_reevaluate_cached(&last_key, |_| {})
            .expect("trimmed cached entry must re-evaluate cleanly");
        assert_eq!(reeval.base_stats.get("Life"), Some(&2400.0));
        assert!((reeval.slots[0].deltas.new_life - 2600.0).abs() < 1e-6);
        assert!((reeval.slots[0].deltas.new_dps - 11_000.0).abs() < 1e-6);
    }

    #[test]
    fn r07_p1_computed_reqs_not_clobbered_rehydrate_cache_and_clear_stamp() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/Foible.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        eng.character.level = 85;
        eng.character.last_league = " Standard ".into();
        assert_eq!(eng.character_level(), 85);
        assert_eq!(eng.character_last_league(), "Standard");
        assert_eq!(eng.child_pid(), None);
        assert_eq!(eng.craft_pool_export_spec().pob_dir, eng.pob_dir);

        // R07-04: Reduced + Jarngreipr requirements computed by PoB Lua must NOT be clobbered
        // back up by raw clipboard Requirements: in build_comparison_from_raw OR reevaluate!
        let axe_text = r#"Item Class: Two Hand Axes
Rarity: Rare
Grim Cleaver
Vaal Greataxe
--------
Requirements:
Level: 72
Str: 160 (unmet)
Dex: 90 (unmet)
--------
Item Level: 78
--------
120% increased Physical Damage"#;
        let raw = json!({
            "ok": true,
            "itemName": "Grim Cleaver",
            "baseName": "Vaal Greataxe",
            "itemType": "Two Hand Axe",
            "rarity": "RARE",
            "reqLevel": 72,
            "reqStr": 112,
            "reqDex": 0,
            "reqInt": 0,
            "hasComputedReqs": true,
            "baseStats": { "CombinedDPS": 10000.0, "TotalEHP": 20000.0, "Str": 130.0, "Dex": 20.0 },
            "itemProps": { "itemLevel": 78, "mods": [{ "line": "120% increased Physical Damage", "kind": "explicit" }] },
            "comparisons": [{
                "slot": "Weapon 1",
                "equippedItemName": "Old Axe",
                "reqStr": 112,
                "reqDex": 0,
                "reqInt": 0,
                "hasComputedReqs": true,
                "strSatisfiesReqs": true,
                "newStats": { "CombinedDPS": 14000.0, "TotalEHP": 20000.0, "Str": 130.0, "Dex": 20.0 },
                "skills": [],
                "unequipsOffhand": ""
            }]
        });
        let profile = eng.active_profile();
        let weights = profile.effective_weights();
        let res = eng
            .build_comparison_from_raw(
                axe_text,
                &raw,
                None,
                &profile,
                &weights,
                None,
                "/tmp/fake-pob-builds/Foible.xml",
                "Foible",
                false,
                1.0,
            )
            .expect("comparison succeeds");
        assert_eq!(res.item_meta.req_str, 112, "reduced Str req must not be clobbered to 160");
        assert_eq!(res.item_meta.req_dex, 0, "Jarngreipr converted Dex req must stay 0");
        assert_ne!(res.slots[0].decision, SlotDecision::Unusable);
        assert!(res.slots[0].breakage.is_none());

        // R07-07 + R07-04: Trimmed cached slot rehydrates in hydrate_cached_comparison AND
        // reevaluate_comparison_for_stage without clobbering computed requirements!
        let xml = PathBuf::from("/tmp/fake-pob-builds/Foible.xml");
        let mt = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        eng.cache_insert(&xml, mt, axe_text.to_string(), &res);
        let mut from_cache = (*eng.compare_cache.get(axe_text).unwrap().1).clone();
        assert!(!from_cache.slots[0].new_stats.contains_key("TotalEHP"));
        eng.hydrate_cached_comparison(&mut from_cache);
        assert_eq!(from_cache.slots[0].new_stats.get("TotalEHP"), Some(&20000.0));
        assert_eq!(from_cache.slots[0].new_stats.get("Str"), Some(&130.0));

        // Direct reevaluate on a still-trimmed comparison also rehydrates and keeps reqs un-clobbered
        let mut trimmed_direct = (*eng.compare_cache.get(axe_text).unwrap().1).clone();
        trimmed_direct.base_stats = eng.last_base_stats.clone();
        eng.reevaluate_comparison_for_stage(&mut trimmed_direct);
        assert_eq!(trimmed_direct.slots[0].new_stats.get("TotalEHP"), Some(&20000.0));
        assert_ne!(trimmed_direct.slots[0].decision, SlotDecision::Unusable);

        // R07-02: clear_compare_cache wipes cache_stamp and last_active_comparison
        eng.last_active_comparison = Some((axe_text.to_string(), res.clone()));
        assert!(eng.cache_stamp.is_some());
        eng.clear_compare_cache();
        assert!(eng.cache_stamp.is_none());
        assert!(eng.compare_cache.is_empty());
        assert!(eng.last_active_comparison.is_none());

        // R07-16: pob_craft_pool_hash includes Data/Bases/*.lua and latest TreeData/*/tree.lua
        let pob_root = unique_test_dir("pob-craft-hash-bases-tree");
        fs::create_dir_all(pob_root.join("Data/Bases")).unwrap();
        fs::create_dir_all(pob_root.join("TreeData/0_4")).unwrap();
        fs::create_dir_all(pob_root.join("TreeData/1_0")).unwrap();
        fs::write(pob_root.join("Data/Bases/spear.lua"), "-- v1").unwrap();
        fs::write(pob_root.join("TreeData/0_4/tree.lua"), "-- old").unwrap();
        fs::write(pob_root.join("TreeData/1_0/tree.lua"), "-- v1").unwrap();
        let h_a = pob_craft_pool_hash(&pob_root);
        fs::write(pob_root.join("Data/Bases/spear.lua"), "-- v2 longer").unwrap();
        let h_b = pob_craft_pool_hash(&pob_root);
        assert_ne!(h_a, h_b, "modifying Data/Bases/spear.lua must invalidate hash");
        fs::create_dir_all(pob_root.join("TreeData/1_1")).unwrap();
        fs::write(pob_root.join("TreeData/1_1/tree.lua"), "-- newest").unwrap();
        let h_c = pob_craft_pool_hash(&pob_root);
        assert_ne!(h_b, h_c, "adding newer TreeData/1_1/tree.lua must invalidate hash");
        let _ = fs::remove_dir_all(&pob_root);
    }

    #[test]
    fn active_character_name_and_export_craft_pool_rpc_only_bytes() {
        let mut eng = make_stub_engine(
            Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
            PathBuf::from("/nonexistent/builds"),
        );
        assert_eq!(eng.active_character_name(), None);

        // Falls back to sync-resolved character name when profile override is absent/blank
        eng.resolved_char_name = Some("  SyncedExile  ".to_string());
        assert_eq!(eng.active_character_name().as_deref(), Some("SyncedExile"));

        // Explicit profile character_name takes precedence over resolved_char_name
        eng.config.profiles.push(BuildProfile {
            build_match: "The Wall".to_string(),
            character_name: Some("  ProfileExile  ".to_string()),
            ..Default::default()
        });
        assert_eq!(eng.active_character_name().as_deref(), Some("ProfileExile"));

        // Whitespace-only profile character_name falls back cleanly to resolved_char_name
        eng.config.profiles.last_mut().unwrap().character_name = Some("   ".to_string());
        assert_eq!(eng.active_character_name().as_deref(), Some("SyncedExile"));

        #[cfg(unix)]
        {
            let pob_root = unique_test_dir("pob-rpc-only-craft-data");
            let cache_root = unique_test_dir("pob-rpc-only-craft-cache");
            fs::create_dir_all(&pob_root).unwrap();
            eng.pob_dir = pob_root.clone();
            // Nonexistent bridge_lua proves one-shot subprocess is completely skipped!
            eng.bridge_lua = pob_root.join("missing_bridge.lua");

            let mut child = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn dummy cat process for RPC-only craft pool test");
            let stdin = child.stdin.take();
            let (tx, rx) = mpsc::channel();
            // 1. Invalid empty payload must fail without writing disk cache
            tx.send(Ok(json!({ "id": 1, "result": {} }).to_string()))
                .unwrap();
            // 2. Valid payload must return bytes and atomically populate disk cache
            tx.send(Ok(json!({
                "id": 2,
                "result": {
                    "ok": true,
                    "bases": [{ "id": "Metadata/Items/Rings/FourRing1", "name": "Iron Ring" }],
                    "mods": [{ "id": "IncreasedLife8" }]
                }
            })
            .to_string()))
            .unwrap();
            eng.child = Some(child);
            eng.stdin_tx = stdin.map(spawn_stdin_writer);
            eng.stdout_rx = Some(rx);

            assert!(eng.export_craft_pool_rpc_only_bytes_in(&cache_root).is_err());
            let expected_cache = cache_root.join(format!(
                "craft_pool_{}.json",
                pob_craft_pool_hash(&pob_root)
            ));
            assert!(!expected_cache.exists());

            let bytes = eng
                .export_craft_pool_rpc_only_bytes_in(&cache_root)
                .expect("valid RPC-only craft pool export succeeds");
            assert!(is_valid_craft_pool_bytes(&bytes));
            assert_eq!(fs::read(&expected_cache).unwrap(), bytes);

            eng.kill_bridge();
            let _ = fs::remove_dir_all(&pob_root);
            let _ = fs::remove_dir_all(&cache_root);
        }
    }
}
