pub mod archetypes;
pub mod breakage;
mod bridge;
pub mod build_doctor;
mod cache;
mod compare;
mod compare_batch;
mod craft_export;
pub mod guide;
mod guide_sync;
mod item_parse;
mod scoring;
mod snapshot;
pub mod sync;
pub mod tiering;
pub mod trade_gen;
pub mod waystone;

#[cfg(test)]
mod tests;

pub use bridge::{BridgeError, BridgeKiller};
pub use craft_export::CraftPoolExportSpec;
pub use item_parse::{is_poe_item, normalize_item_potential_for_level, parse_item_header};
pub use scoring::render_markdown;
pub use snapshot::BuildDoctorSnapshot;

use crate::bridge::{StdinWriteReq, spawn_state_writer};
use crate::cache::{COMPARE_CACHE_CAP, MOD_REMOVAL_CACHE_CAP, ModRemovalCacheKey};
use crate::guide::{
    BuildSnapshotLite, HttpClientError, ParsedGuide, ResolvedGemMeta, ResolvedNodeMeta,
};
use crate::sync::{FetchedCharacter, SyncRequest};
use poe2_core::config::{AppConfig, BuildProfile, ScoringWeights, config_path, state_dir};
use poe2_core::types::{
    CharacterInfo, ComparisonResult, EncounterBench, GuideProgress, ModRemovalDelta, SlotLeverage,
    SyncInfo,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Structured error type for `PobEngine` bridge RPCs, build loading, guide application,
/// and craft pool export workflows.
#[derive(Debug)]
pub enum PobError {
    Bridge(BridgeError),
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

type ModRemovalCache = HashMap<ModRemovalCacheKey, (u64, Vec<ModRemovalDelta>)>;

fn scoring_weights_eq(a: &ScoringWeights, b: &ScoringWeights) -> bool {
    a.dps.to_bits() == b.dps.to_bits()
        && a.ehp.to_bits() == b.ehp.to_bits()
        && a.max_hit.to_bits() == b.max_hit.to_bits()
        && a.resist.to_bits() == b.resist.to_bits()
        && a.chaos_resist.to_bits() == b.chaos_resist.to_bits()
        && a.move_speed.to_bits() == b.move_speed.to_bits()
        && a.spirit.to_bits() == b.spirit.to_bits()
        && a.light_radius.to_bits() == b.light_radius.to_bits()
        && a.guide_match.to_bits() == b.guide_match.to_bits()
        && a.resist_cap_penalty.to_bits() == b.resist_cap_penalty.to_bits()
}

fn build_profile_eq(a: &BuildProfile, b: &BuildProfile) -> bool {
    a.build_match == b.build_match
        && a.character_name == b.character_name
        && a.guide_source == b.guide_source
        && a.guide_stage == b.guide_stage
        && a.preset == b.preset
        && a.pinned_stats == b.pinned_stats
        && match (&a.weights, &b.weights) {
            (Some(wa), Some(wb)) => scoring_weights_eq(wa, wb),
            (None, None) => true,
            _ => false,
        }
}

fn non_ui_price_config_changed(prev: &AppConfig, next: &AppConfig) -> bool {
    prev.paths.pob_install_dir != next.paths.pob_install_dir
        || prev.paths.pob_builds_dir != next.paths.pob_builds_dir
        || prev.paths.pob_settings_xml != next.paths.pob_settings_xml
        || prev.paths.bridge_lua != next.paths.bridge_lua
        || prev.paths.luajit != next.paths.luajit
        || prev.paths.zlib_path != next.paths.zlib_path
        || prev.sync.auto_sync != next.sync.auto_sync
        || prev.sync.sync_on_startup != next.sync.sync_on_startup
        || prev.sync.cooldown_secs != next.sync.cooldown_secs
        || prev.sync.zone_settle_ms != next.sync.zone_settle_ms
        || prev.sync.client_log_path != next.sync.client_log_path
        || prev.sync.exit_when_game_closes != next.sync.exit_when_game_closes
        || prev.trade.port != next.trade.port
        || prev.trade.divine_exalt_rate.to_bits() != next.trade.divine_exalt_rate.to_bits()
        || prev.trade.chaos_exalt_rate.to_bits() != next.trade.chaos_exalt_rate.to_bits()
        || prev.price.league != next.price.league
        || prev.waystone.danger_mods != next.waystone.danger_mods
        || !build_profile_eq(&prev.default_profile, &next.default_profile)
        || prev.profiles.len() != next.profiles.len()
        || prev
            .profiles
            .iter()
            .zip(next.profiles.iter())
            .any(|(a, b)| !build_profile_eq(a, b))
}

pub struct PobEngine {
    pub config: AppConfig,
    config_path: PathBuf,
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
    cached_breakage_economy: Option<(String, Instant, Arc<poe2_price::economy::EconomySnapshot>)>,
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
    pub(crate) last_active_comparison: Option<(String, Arc<ComparisonResult>)>,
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
        Self::new_with_killer(BridgeKiller::new())
    }

    pub fn new_with_killer(bridge_killer: BridgeKiller) -> Result<Self, PobError> {
        let (config, _config_mtime) = AppConfig::load_or_create();
        let cfg_path = config_path();
        let config_stamp = config_file_stamp(&cfg_path);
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
            config_path: cfg_path,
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
            bridge_killer,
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
        if !non_ui_price_config_changed(&self.config, &cfg) {
            self.config = cfg;
            self.config_stamp = new_stamp;
            return;
        }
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

    pub fn config_stamp_changed(&self) -> bool {
        #[cfg(test)]
        if self.skip_config_reload {
            return false;
        }
        config_file_stamp(&self.config_path) != self.config_stamp
    }

    pub fn reload_config_if_changed(&mut self) -> bool {
        #[cfg(test)]
        if self.skip_config_reload {
            return false;
        }
        let stamp = config_file_stamp(&self.config_path);
        if stamp != self.config_stamp {
            match AppConfig::try_load() {
                Ok((cfg, _)) => {
                    let post_stamp = config_file_stamp(&self.config_path).or(stamp);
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

    pub fn character_level(&self) -> u32 {
        self.character.level.max(0) as u32
    }

    pub fn character_last_league(&self) -> &str {
        self.character.last_league.trim()
    }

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

    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn stat_sensitivities(&self) -> &[archetypes::StatSensitivity] {
        &self.stat_sensitivities
    }

    pub fn current_guide_stage_index(&self) -> Option<usize> {
        self.cached_guide_progress
            .as_ref()
            .map(|gp| gp.active_stage_index)
            .or_else(|| {
                self.parsed_guide.as_ref().map(|guide| {
                    let profile = self.active_profile();
                    crate::guide::pick_stage_index(
                        guide,
                        self.character.level,
                        self.stage_override.or(profile.guide_stage),
                    )
                })
            })
    }

    pub fn guide_slot_target_affixes(&self, slot: &str) -> Vec<String> {
        let norm = crate::guide::normalize_pob_slot(slot);
        if let Some(ref gp) = self.cached_guide_progress
            && let Some(affixes) = gp.slot_target_affixes.get(&norm)
            && !affixes.is_empty()
        {
            return affixes.clone();
        }
        if let Some(ref guide) = self.parsed_guide {
            let profile = self.active_profile();
            let idx = crate::guide::pick_stage_index(
                guide,
                self.character.level,
                self.stage_override.or(profile.guide_stage),
            );
            if let Some(st) = guide.stages.get(idx).or_else(|| guide.stages.first())
                && let Some(affixes) = st.slot_affixes.get(&norm)
                && !affixes.is_empty()
            {
                return affixes.clone();
            }
        }
        if let Some(ref auto_guide) = self.cached_auto_target_guide
            && let Some(st) = auto_guide.stages.first()
            && let Some(affixes) = st.slot_affixes.get(&norm)
        {
            return affixes.clone();
        }
        Vec::new()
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
            res.get("itemName")
                .and_then(|v| v.as_str())
                .unwrap_or("item"),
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
}

impl Drop for PobEngine {
    fn drop(&mut self) {
        self.kill_bridge();
    }
}
