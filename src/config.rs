use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

#[cfg(unix)]
mod config_lock {
    use std::ffi::c_int;
    use std::fs::{self, File, OpenOptions};
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    const LOCK_EX: c_int = 2;
    const LOCK_UN: c_int = 8;

    unsafe extern "C" {
        fn flock(fd: c_int, operation: c_int) -> c_int;
    }

    pub(crate) struct ConfigFileLock {
        file: File,
    }

    impl ConfigFileLock {
        pub(crate) fn acquire(cfg_path: &Path) -> Option<Self> {
            if let Some(parent) = cfg_path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = fs::create_dir_all(parent);
            }
            let mut lock_name = cfg_path
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_else(|| "config.toml".into());
            lock_name.push(".lock");
            let lock_path = cfg_path.with_file_name(lock_name);
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&lock_path)
                .ok()?;
            loop {
                // SAFETY: `file.as_raw_fd()` is a valid open file descriptor for the lock file.
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
                if rc == 0 {
                    return Some(Self { file });
                }
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    return None;
                }
            }
        }
    }

    impl Drop for ConfigFileLock {
        fn drop(&mut self) {
            // SAFETY: `self.file` remains open until after `flock(LOCK_UN)` returns.
            unsafe {
                let _ = flock(self.file.as_raw_fd(), LOCK_UN);
            }
        }
    }
}

#[cfg(not(unix))]
mod config_lock {
    use std::path::Path;

    pub(crate) struct ConfigFileLock;

    impl ConfigFileLock {
        pub(crate) fn acquire(_cfg_path: &Path) -> Option<Self> {
            Some(Self)
        }
    }
}

static CONFIG_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}

fn expand_tilde_with_home(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let trimmed = rest.trim_start_matches('/');
        return if trimmed.is_empty() {
            home.to_path_buf()
        } else {
            home.join(trimmed)
        };
    }
    PathBuf::from(raw)
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if (raw == "~" || raw.starts_with("~/"))
        && let Some(home) = non_empty_env("HOME")
    {
        return expand_tilde_with_home(raw, Path::new(&home));
    }
    PathBuf::from(raw)
}

fn clean_curdir(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        if !matches!(comp, std::path::Component::CurDir) {
            out.push(comp.as_os_str());
        }
    }
    if out.as_os_str().is_empty() {
        p.to_path_buf()
    } else {
        out
    }
}

fn absolutize_path(p: PathBuf) -> PathBuf {
    let abs = if p.is_absolute() {
        p
    } else {
        env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
    };
    fs::canonicalize(&abs).unwrap_or_else(|_| clean_curdir(&abs))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScoringWeights {
    pub dps: f64,
    pub ehp: f64,
    pub max_hit: f64,
    pub resist: f64,
    pub chaos_resist: f64,
    pub move_speed: f64,
    pub spirit: f64,
    pub light_radius: f64,
    pub guide_match: f64,
    pub resist_cap_penalty: f64,
}

impl Default for ScoringWeights {
    fn default() -> Self {
        Self::for_preset("balanced")
    }
}

impl ScoringWeights {
    pub fn for_preset(preset: &str) -> Self {
        if preset.eq_ignore_ascii_case("tank")
            || preset.eq_ignore_ascii_case("hc")
            || preset.eq_ignore_ascii_case("hardcore")
        {
            Self {
                dps: 0.75,
                ehp: 1.5,
                max_hit: 1.2,
                resist: 0.40,
                chaos_resist: 0.35,
                move_speed: 0.6,
                spirit: 0.35,
                light_radius: 0.15,
                guide_match: 0.25,
                resist_cap_penalty: 12.0,
            }
        } else if preset.eq_ignore_ascii_case("dps")
            || preset.eq_ignore_ascii_case("boss")
            || preset.eq_ignore_ascii_case("glass")
        {
            Self {
                dps: 1.8,
                ehp: 0.45,
                max_hit: 0.35,
                resist: 0.18,
                chaos_resist: 0.12,
                move_speed: 0.5,
                spirit: 0.30,
                light_radius: 0.2,
                guide_match: 0.20,
                resist_cap_penalty: 5.0,
            }
        } else if preset.eq_ignore_ascii_case("speed")
            || preset.eq_ignore_ascii_case("mapper")
            || preset.eq_ignore_ascii_case("rf")
        {
            Self {
                dps: 1.1,
                ehp: 0.75,
                max_hit: 0.55,
                resist: 0.25,
                chaos_resist: 0.20,
                move_speed: 1.8,
                spirit: 0.30,
                light_radius: 0.85,
                guide_match: 0.25,
                resist_cap_penalty: 7.0,
            }
        } else {
            Self {
                dps: 1.2,
                ehp: 0.95,
                max_hit: 0.65,
                resist: 0.28,
                chaos_resist: 0.22,
                move_speed: 0.85,
                spirit: 0.35,
                light_radius: 0.25,
                guide_match: 0.25,
                resist_cap_penalty: 8.0,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// "t3" (aliases "t3-code", "mono", "minimal"), "poe2" (alias "poe-gold"), "noctalia", "obsidian"
    pub theme: String,
    /// "top-right", "top-left", "bottom-right", "bottom-left"
    pub anchor: String,
    pub margin_x: i32,
    pub margin_y: i32,
    /// Saved free-drag window position (logical px from active monitor's top-left).
    /// When `Some`, overrides `anchor` + `margin_x`/`margin_y` until Dock Flip or reset.
    #[serde(default)]
    pub pos_x: Option<i32>,
    #[serde(default)]
    pub pos_y: Option<i32>,
    pub width: i32,
    /// User manual UI zoom multiplier (`0.65..=2.25`, default `1.0`).
    /// Multiplies with monitor-resolution `auto_scale` when enabled.
    #[serde(default = "default_ui_scale")]
    pub scale: f64,
    /// Automatically adapt HUD width, scroll height, icons, and font sizes to the active
    /// monitor's logical resolution relative to 1920×1080 (without double-scaling HiDPI).
    #[serde(default = "default_ui_auto_scale")]
    pub auto_scale: bool,
    /// Automatically hide the overlay whenever focus leaves the game/app window or switches
    /// virtual desktops / workspaces (Niri, Hyprland, Sway, X11).
    #[serde(default = "default_hide_on_focus_loss")]
    pub hide_on_focus_loss: bool,
    pub auto_hide_ms: u32,
    pub compact_default: bool,
    pub opacity: f64,
    /// Optional Wayland output connector name (e.g. "DP-1") to pin overlay to
    #[serde(default)]
    pub monitor: Option<String>,
    /// GTK4 GSK renderer: `"auto"` (default, hardware GPU accelerated via GTK4 Vulkan/GL or
    /// ambient `GSK_RENDERER` for 165 Hz smoothness), `"vulkan"`, `"gl"`, `"ngl"`, or `"cairo"`
    /// (opt-in low-RAM CPU software rendering). `POE2_OVERLAY_GSK_RENDERER` env var overrides
    /// everything; explicit `[ui] renderer` overrides ambient `GSK_RENDERER`.
    #[serde(default = "default_ui_renderer")]
    pub renderer: String,
}

fn default_ui_scale() -> f64 {
    1.0
}

fn default_ui_auto_scale() -> bool {
    true
}

fn default_hide_on_focus_loss() -> bool {
    true
}

fn default_ui_renderer() -> String {
    "auto".to_string()
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "t3".to_string(),
            anchor: "top-right".to_string(),
            margin_x: 18,
            margin_y: 42,
            pos_x: None,
            pos_y: None,
            width: 510,
            scale: default_ui_scale(),
            auto_scale: default_ui_auto_scale(),
            hide_on_focus_loss: default_hide_on_focus_loss(),
            auto_hide_ms: 14_000,
            compact_default: false,
            opacity: 0.96,
            monitor: None,
            renderer: default_ui_renderer(),
        }
    }
}

impl UiConfig {
    pub fn clamp_scale(scale: f64) -> f64 {
        if scale.is_finite() {
            scale.clamp(0.65, 2.25)
        } else {
            1.0
        }
    }

    /// Normalizes `[ui] renderer` into one of `"auto"`, `"vulkan"`, `"ngl"`, `"gl"`, or `"cairo"`.
    /// Unknown or empty values safely default to `"auto"`.
    pub fn normalized_renderer(&self) -> &'static str {
        let trimmed = self.renderer.trim();
        if trimmed.eq_ignore_ascii_case("cairo") {
            "cairo"
        } else if trimmed.eq_ignore_ascii_case("vulkan") {
            "vulkan"
        } else if trimmed.eq_ignore_ascii_case("ngl") {
            "ngl"
        } else if trimmed.eq_ignore_ascii_case("gl") || trimmed.eq_ignore_ascii_case("opengl") {
            "gl"
        } else {
            "auto"
        }
    }

    /// Returns the `GSK_RENDERER` value to apply at daemon startup, or `None` when `"auto"`.
    pub fn gsk_renderer_override(&self) -> Option<&'static str> {
        match self.normalized_renderer() {
            "auto" => None,
            other => Some(other),
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    pub auto_sync: bool,
    pub sync_on_startup: bool,
    pub cooldown_secs: u64,
    pub zone_settle_ms: u64,
    pub client_log_path: Option<String>,
    /// Automatically shut down the overlay daemon when Path of Exile 2 closes.
    #[serde(default = "default_true")]
    pub exit_when_game_closes: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            auto_sync: true,
            sync_on_startup: true,
            cooldown_secs: 20,
            zone_settle_ms: 2500,
            client_log_path: None,
            exit_when_game_closes: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildProfile {
    /// Matches PoB build XML filename stem (case-insensitive substring or exact, "*" for fallback)
    pub build_match: String,
    /// Optional explicit PoE 2 character name for GGG OAuth sync (otherwise matched by lastCharacterHash)
    pub character_name: Option<String>,
    /// Guide source: Maxroll build/planner URL, pobb.in URL, poe.ninja PoB URL, poe2db URL,
    /// local .build (Mobalytics/PoE2 BuildPlanner), local .xml, or raw PoB code.
    pub guide_source: Option<String>,
    /// Optional explicit guide stage index (None = auto-select by character level)
    pub guide_stage: Option<usize>,
    /// Scoring preset: "balanced", "tank", "dps", "speed"
    pub preset: String,
    /// Optional custom weight overrides
    pub weights: Option<ScoringWeights>,
    /// Stats pinned prominently for this build:
    /// e.g. ["armour", "block", "ele_armour", "spirit", "light_radius", "es", "crit", "leech", "rarity", "thorns"]
    pub pinned_stats: Vec<String>,
}

impl Default for BuildProfile {
    fn default() -> Self {
        Self {
            build_match: "*".to_string(),
            character_name: None,
            guide_source: None,
            guide_stage: None,
            preset: "balanced".to_string(),
            weights: None,
            pinned_stats: vec![
                "armour".to_string(),
                "block".to_string(),
                "spirit".to_string(),
            ],
        }
    }
}

impl BuildProfile {
    pub fn effective_weights(&self) -> ScoringWeights {
        self.weights
            .clone()
            .unwrap_or_else(|| ScoringWeights::for_preset(&self.preset))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PathsConfig {
    pub pob_install_dir: Option<String>,
    pub pob_builds_dir: Option<String>,
    pub pob_settings_xml: Option<String>,
    pub bridge_lua: Option<String>,
    pub luajit: Option<String>,
    pub zlib_path: Option<String>,
}

fn default_chaos_exalt_rate() -> f64 {
    3.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TradeConfig {
    pub port: u16,
    pub divine_exalt_rate: f64,
    #[serde(default = "default_chaos_exalt_rate")]
    pub chaos_exalt_rate: f64,
}

impl Default for TradeConfig {
    fn default() -> Self {
        Self {
            port: 47621,
            divine_exalt_rate: 100.0,
            chaos_exalt_rate: default_chaos_exalt_rate(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WaystoneConfig {
    pub danger_mods: Vec<String>,
}

fn default_sell_strictness() -> String {
    "balanced".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PriceConfig {
    pub enabled: bool,
    /// Auto-query live Trade comps on Ctrl+C for rare items (debounced & rate-limited).
    /// Currency, Uniques, Runes, Essences, etc. are always priced locally in <1 ms.
    pub auto_price_rares: bool,
    /// Debounce delay in ms before querying GGG Trade API on rare Ctrl+C.
    pub rare_debounce_ms: u64,
    /// Default min-roll ratio for rare mod filters (e.g. 0.75 = 75% of item's roll).
    pub default_min_roll_ratio: f64,
    /// Prefer Instant Buyout only by default (false = Instant Buyout + In-Person).
    pub instant_only_default: bool,
    /// Restrict rare comparables to the exact same base item by default.
    pub same_base_default: bool,
    /// Match item's corrupted state in Trade queries by default.
    pub match_corrupted_default: bool,
    /// Optional explicit league override (None = auto-detect from PoB build / live league).
    pub league: Option<String>,
    /// Dynamic `SELL!` callout strictness preset: `"relaxed"`, `"balanced"`, `"strict"`, `"uber_strict"`, or `"custom"`.
    #[serde(default = "default_sell_strictness")]
    pub sell_strictness: String,
    /// Optional custom strictness multiplier (`0.15..=20.0`) overriding the preset curve multiplier.
    #[serde(default)]
    pub sell_strictness_mult: Option<f64>,
    /// Optional minimum floor (in Exalts) for the dynamic `SELL!` threshold (`None` = no floor).
    #[serde(default)]
    pub min_sell_ex: Option<f64>,
    /// Optional maximum cap (in Exalts) for the dynamic `SELL!` threshold (`None` = uncapped).
    #[serde(default)]
    pub max_sell_ex: Option<f64>,
    /// Optional manual fixed `SELL!` threshold in Exalts (`Some(v)` bypasses wealth scaling).
    #[serde(default)]
    pub fixed_sell_threshold_ex: Option<f64>,
}

impl Default for PriceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_price_rares: true,
            rare_debounce_ms: 900,
            default_min_roll_ratio: 0.85,
            instant_only_default: false,
            same_base_default: false,
            match_corrupted_default: false,
            league: None,
            sell_strictness: default_sell_strictness(),
            sell_strictness_mult: None,
            min_sell_ex: None,
            max_sell_ex: None,
            fixed_sell_threshold_ex: None,
        }
    }
}

impl PriceConfig {
    pub fn clamp_min_roll_ratio(ratio: f64) -> f64 {
        if ratio.is_finite() {
            ratio.clamp(0.50, 0.95)
        } else {
            0.75
        }
    }
}

pub const CURRENT_CONFIG_VERSION: u32 = 1;

fn default_legacy_config_version() -> u32 {
    0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Schema migration marker (`0` = pre-migration legacy file; `1` = current).
    /// Used once to migrate legacy auto-persisted `renderer = "cairo"` defaults to `"auto"`
    /// while permanently honoring any explicit `renderer = "cairo"` opt-in once at version `>= 1`.
    #[serde(default = "default_legacy_config_version")]
    pub config_version: u32,
    pub ui: UiConfig,
    pub sync: SyncConfig,
    pub paths: PathsConfig,
    #[serde(default)]
    pub trade: TradeConfig,
    #[serde(default)]
    pub waystone: WaystoneConfig,
    #[serde(default)]
    pub price: PriceConfig,
    pub default_profile: BuildProfile,
    #[serde(default)]
    pub profiles: Vec<BuildProfile>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            ui: UiConfig::default(),
            sync: SyncConfig::default(),
            paths: PathsConfig::default(),
            trade: TradeConfig::default(),
            waystone: WaystoneConfig::default(),
            price: PriceConfig::default(),
            default_profile: BuildProfile::default(),
            profiles: Vec::new(),
        }
    }
}

pub fn home_dir() -> PathBuf {
    non_empty_env("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    if let Some(p) = non_empty_env("POE2_OVERLAY_CONFIG") {
        return expand_tilde(&p);
    }
    let base = non_empty_env("XDG_CONFIG_HOME")
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(|| home_dir().join(".config"));
    base.join("poe2-pob-overlay/config.toml")
}

pub fn cache_dir() -> PathBuf {
    let base = non_empty_env("XDG_CACHE_HOME")
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(|| home_dir().join(".cache"));
    base.join("poe2-pob-overlay")
}

pub fn state_dir() -> PathBuf {
    let base = non_empty_env("XDG_DATA_HOME")
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(|| home_dir().join(".local/share"));
    base.join("pob-compare")
}

impl AppConfig {
    /// Runs `f` while holding an advisory `flock` on `<config.toml>.lock` so concurrent
    /// read-modify-write updates across daemon threads and CLI invocations never clobber each other.
    pub(crate) fn with_file_lock<T>(f: impl FnOnce() -> T) -> T {
        let _lock = config_lock::ConfigFileLock::acquire(&config_path());
        f()
    }

    /// Applies one-time legacy schema migrations in place and returns `true` when modified.
    /// Legacy (`config_version == 0`) configs previously auto-saved `renderer = "cairo"` as the
    /// default; migrate those once to `"auto"` GPU acceleration while preserving any explicit
    /// `renderer = "cairo"` opt-in once `config_version >= 1`.
    pub fn migrate_legacy(&mut self) -> bool {
        if self.config_version >= CURRENT_CONFIG_VERSION {
            return false;
        }
        if self.ui.renderer.trim().eq_ignore_ascii_case("cairo") {
            self.ui.renderer = default_ui_renderer();
        }
        self.config_version = CURRENT_CONFIG_VERSION;
        true
    }

    fn try_load_raw() -> Result<(Self, Option<SystemTime>)> {
        let path = config_path();
        let mut file = fs::File::open(&path)?;
        let meta = file.metadata().ok();
        let cap = meta.as_ref().map_or(0, |m| m.len().min(1_048_576) as usize);
        let mt = meta.and_then(|m| m.modified().ok());
        let mut raw = String::with_capacity(cap);
        file.read_to_string(&mut raw)?;
        let cfg = toml::from_str::<AppConfig>(&raw)?;
        Ok((cfg, mt))
    }

    /// Strict loader that never overwrites an existing config file on read/parse error.
    pub fn try_load() -> Result<(Self, Option<SystemTime>)> {
        let (mut cfg, mt) = Self::try_load_raw()?;
        cfg.migrate_legacy();
        Ok((cfg, mt))
    }

    pub fn load_or_create() -> (Self, Option<SystemTime>) {
        match Self::try_load_raw() {
            Ok((mut cfg, mt)) => {
                if cfg.migrate_legacy() {
                    let saved_mt = Self::with_file_lock(|| {
                        if let Ok((mut latest, _)) = Self::try_load_raw()
                            && latest.migrate_legacy()
                            && latest.save().is_ok()
                        {
                            cfg = latest;
                            return fs::metadata(config_path()).and_then(|m| m.modified()).ok();
                        }
                        None
                    });
                    return (cfg, saved_mt.or(mt));
                }
                (cfg, mt)
            }
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|ioe| ioe.kind() == std::io::ErrorKind::NotFound) =>
            {
                let cfg = Self::default();
                let _ = cfg.save();
                let path = config_path();
                let mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
                (cfg, mt)
            }
            Err(e) => {
                // Never overwrite an existing user config file on syntax error or mid-edit read!
                let path = config_path();
                eprintln!(
                    "Warning: failed to parse {:?} ({e}); using defaults in memory without overwriting file",
                    path
                );
                let mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
                (Self::default(), mt)
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = config_path();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        let header = "# poe2-pob-overlay configuration (auto-reloaded on save)\n\
# Supported guide_source formats:\n\
#   - Maxroll guide or planner URL (https://maxroll.gg/poe2/build-guides/... or /planner/...)\n\
#   - pobb.in / poe.ninja / poe2db.tw / pob.codes / maxroll pob URL\n\
#   - Mobalytics / PoE 2 exported .build JSON file path\n\
#   - Local Path of Building 2 .xml reference file path\n\
# Presets: \"balanced\", \"tank\", \"dps\", \"speed\"\n\
# Themes:  \"t3\" (T3 Code black/white), \"poe2\" (alias \"poe-gold\"), \"noctalia\", \"obsidian\"\n\
# Renderer: [ui] renderer = \"auto\" (default, GPU-accelerated; or \"vulkan\" / \"gl\" / \"cairo\" for low-RAM CPU)\n\
# Lifecycle: [sync] exit_when_game_closes = true (auto-stops when PoE 2 closes; pass --always-on to stay running)\n\n";
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("config.toml"),
            std::process::id(),
            seq
        );
        let tmp_path = path.with_file_name(tmp_name);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        if let Err(e) = f
            .write_all(header.as_bytes())
            .and_then(|_| f.write_all(body.as_bytes()))
            .and_then(|_| f.sync_all())
        {
            drop(f);
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }
        drop(f);
        if let Err(e) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }
        Ok(())
    }

    /// Safely persist the user's price-check filter preferences into `config.toml`.
    /// Returns `Ok(true)` if the file was written, `Ok(false)` if unchanged, or `Err`
    /// if an existing `config.toml` cannot be parsed (never overwriting malformed config).
    pub fn persist_price_prefs(
        same_base: bool,
        instant_only: bool,
        match_corrupted: bool,
        min_roll_ratio: f64,
    ) -> Result<bool> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = Self::load_for_atomic_persist()?;

            let clamped_ratio = PriceConfig::clamp_min_roll_ratio(min_roll_ratio);
            let unchanged = cfg.price.same_base_default == same_base
                && cfg.price.instant_only_default == instant_only
                && cfg.price.match_corrupted_default == match_corrupted
                && (cfg.price.default_min_roll_ratio - clamped_ratio).abs() < 1e-6;
            if existed && unchanged {
                return Ok(false);
            }

            cfg.price.same_base_default = same_base;
            cfg.price.instant_only_default = instant_only;
            cfg.price.match_corrupted_default = match_corrupted;
            cfg.price.default_min_roll_ratio = clamped_ratio;
            cfg.save()?;
            Ok(true)
        })
    }

    /// Safely persist the user's dynamic `SELL!` threshold strictness and optional bounds
    /// into `config.toml` atomically without clobbering unrelated settings or malformed files.
    pub fn persist_sell_strictness(
        &self,
        preset: &str,
        custom_mult: Option<f64>,
        min_sell_ex: Option<f64>,
        max_sell_ex: Option<f64>,
        fixed_sell_threshold_ex: Option<f64>,
    ) -> Result<()> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = match Self::try_load() {
                Ok((cfg, _)) => (cfg, true),
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|ioe| ioe.kind() == std::io::ErrorKind::NotFound) =>
                {
                    (self.clone(), false)
                }
                Err(e) => return Err(e),
            };

            let trimmed_preset = preset.trim();
            let norm_preset = if trimmed_preset.eq_ignore_ascii_case("relaxed")
                || trimmed_preset.eq_ignore_ascii_case("loose")
                || trimmed_preset.eq_ignore_ascii_case("low")
            {
                "relaxed"
            } else if trimmed_preset.eq_ignore_ascii_case("strict")
                || trimmed_preset.eq_ignore_ascii_case("high")
            {
                "strict"
            } else if trimmed_preset.eq_ignore_ascii_case("uber_strict")
                || trimmed_preset.eq_ignore_ascii_case("uber-strict")
                || trimmed_preset.eq_ignore_ascii_case("uber strict")
                || trimmed_preset.eq_ignore_ascii_case("uberstrict")
                || trimmed_preset.eq_ignore_ascii_case("uber")
            {
                "uber_strict"
            } else if trimmed_preset.eq_ignore_ascii_case("custom") {
                "custom"
            } else {
                "balanced"
            };
            let norm_mult = custom_mult
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.clamp(0.15, 20.0));
            let mut norm_min = min_sell_ex.filter(|v| v.is_finite() && *v > 0.0);
            let mut norm_max = max_sell_ex.filter(|v| v.is_finite() && *v > 0.0);
            if let (Some(lo), Some(hi)) = (norm_min, norm_max)
                && lo > hi
            {
                norm_min = Some(hi);
                norm_max = Some(lo);
            }
            let norm_fixed = fixed_sell_threshold_ex.filter(|v| v.is_finite() && *v > 0.0);

            let opt_eq = |a: Option<f64>, b: Option<f64>| match (a, b) {
                (None, None) => true,
                (Some(x), Some(y)) => (x - y).abs() < 1e-6,
                _ => false,
            };
            let unchanged = cfg.price.sell_strictness == norm_preset
                && opt_eq(cfg.price.sell_strictness_mult, norm_mult)
                && opt_eq(cfg.price.min_sell_ex, norm_min)
                && opt_eq(cfg.price.max_sell_ex, norm_max)
                && opt_eq(cfg.price.fixed_sell_threshold_ex, norm_fixed);
            if existed && unchanged {
                return Ok(());
            }

            cfg.price.sell_strictness = norm_preset.to_string();
            cfg.price.sell_strictness_mult = norm_mult;
            cfg.price.min_sell_ex = norm_min;
            cfg.price.max_sell_ex = norm_max;
            cfg.price.fixed_sell_threshold_ex = norm_fixed;
            cfg.save()
        })
    }

    /// Safely persist a dragged window `(pos_x, pos_y)` into `config.toml` atomically without
    /// clobbering unrelated settings or malformed user files.
    pub fn persist_ui_position(x: i32, y: i32) -> Result<bool> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = Self::load_for_atomic_persist()?;
            let nx = x.max(0);
            let ny = y.max(0);
            if existed && cfg.ui.pos_x == Some(nx) && cfg.ui.pos_y == Some(ny) {
                return Ok(false);
            }
            cfg.ui.pos_x = Some(nx);
            cfg.ui.pos_y = Some(ny);
            cfg.save()?;
            Ok(true)
        })
    }

    /// Safely persist the user's manual UI scale multiplier (`0.65..=2.25`) into `config.toml`.
    pub fn persist_ui_scale(scale: f64) -> Result<bool> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = Self::load_for_atomic_persist()?;
            let clamped = UiConfig::clamp_scale(scale);
            let rounded = (clamped * 100.0).round() / 100.0;
            if existed && (cfg.ui.scale - rounded).abs() < 1e-6 {
                return Ok(false);
            }
            cfg.ui.scale = rounded;
            cfg.save()?;
            Ok(true)
        })
    }

    /// Safely persist a docked corner anchor (`top-right`, `top-left`, `bottom-right`,
    /// `bottom-left`) into `config.toml` and clear any saved free-drag coordinates.
    pub fn persist_ui_anchor(anchor: &str) -> Result<bool> {
        let norm = anchor.trim();
        if !matches!(
            norm,
            "top-right" | "top-left" | "bottom-right" | "bottom-left"
        ) {
            anyhow::bail!("invalid anchor '{anchor}'");
        }
        Self::with_file_lock(|| {
            let (mut cfg, existed) = Self::load_for_atomic_persist()?;
            if existed && cfg.ui.anchor == norm && cfg.ui.pos_x.is_none() && cfg.ui.pos_y.is_none()
            {
                return Ok(false);
            }
            cfg.ui.anchor = norm.to_string();
            cfg.ui.pos_x = None;
            cfg.ui.pos_y = None;
            cfg.save()?;
            Ok(true)
        })
    }

    pub fn normalize_preset_name(preset: &str) -> &'static str {
        let p = preset.trim();
        if p.eq_ignore_ascii_case("tank")
            || p.eq_ignore_ascii_case("hc")
            || p.eq_ignore_ascii_case("hardcore")
        {
            "tank"
        } else if p.eq_ignore_ascii_case("dps")
            || p.eq_ignore_ascii_case("boss")
            || p.eq_ignore_ascii_case("glass")
        {
            "dps"
        } else if p.eq_ignore_ascii_case("speed")
            || p.eq_ignore_ascii_case("mapper")
            || p.eq_ignore_ascii_case("rf")
        {
            "speed"
        } else {
            "balanced"
        }
    }

    pub fn next_preset_name(current: &str) -> &'static str {
        match Self::normalize_preset_name(current) {
            "balanced" => "tank",
            "tank" => "dps",
            "dps" => "speed",
            _ => "balanced",
        }
    }

    fn load_for_atomic_persist() -> Result<(Self, bool)> {
        match Self::try_load() {
            Ok((cfg, _)) => Ok((cfg, true)),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|ioe| ioe.kind() == std::io::ErrorKind::NotFound) =>
            {
                Ok((Self::default(), false))
            }
            Err(e) => Err(e),
        }
    }

    /// Returns the index in `self.profiles` that `profile_for_build(build_name)` selects,
    /// or `None` when `default_profile` is used.
    pub fn matching_profile_index(&self, build_name: &str) -> Option<usize> {
        if self.profiles.is_empty() {
            return None;
        }
        // Zero-allocation single-pass ASCII fast path (covers virtually all PoB build filenames).
        if build_name.is_ascii() && self.profiles.iter().all(|p| p.build_match.is_ascii()) {
            let mut best_sub: Option<(usize, usize)> = None;
            let mut wildcard: Option<usize> = None;
            for (idx, p) in self.profiles.iter().enumerate() {
                let m = p.build_match.as_str();
                if m.is_empty() {
                    continue;
                }
                if m == "*" {
                    if wildcard.is_none() {
                        wildcard = Some(idx);
                    }
                    continue;
                }
                if m.len() == build_name.len() && m.eq_ignore_ascii_case(build_name) {
                    return Some(idx);
                }
                if best_sub.is_none_or(|(len, _)| m.len() > len)
                    && contains_ascii_ci(build_name, m)
                {
                    best_sub = Some((m.len(), idx));
                }
            }
            return best_sub.map(|(_, idx)| idx).or(wildcard);
        }

        // Full Unicode fallback for non-ASCII build or profile names.
        let low = build_name.to_lowercase();
        let mut best_sub: Option<(usize, usize)> = None;
        let mut wildcard: Option<usize> = None;
        for (idx, p) in self.profiles.iter().enumerate() {
            if p.build_match == "*" {
                if wildcard.is_none() {
                    wildcard = Some(idx);
                }
                continue;
            }
            let m = p.build_match.to_lowercase();
            if m.is_empty() {
                continue;
            }
            if m == low {
                return Some(idx);
            }
            if low.contains(&m) && best_sub.is_none_or(|(len, _)| m.len() > len) {
                best_sub = Some((m.len(), idx));
            }
        }
        best_sub.map(|(_, idx)| idx).or(wildcard)
    }

    pub fn profile_for_build(&self, build_name: &str) -> BuildProfile {
        self.matching_profile_index(build_name)
            .and_then(|idx| self.profiles.get(idx))
            .unwrap_or(&self.default_profile)
            .clone()
    }

    /// Resolves which profile should be mutated for `set_guide_source` / `clear_guide_source` / `set_preset`:
    /// - Explicit `Some(match_name)` (not `"*"`) -> updates existing matching profile or creates a new one.
    /// - Omitted `None`: updates the active profile matched by `active_build_name` (preventing silent
    ///   shadowing by `[[profiles]]`!), or the sole `[[profiles]]` entry if exactly one exists; otherwise
    ///   updates `default_profile` (+ any `"*"` wildcard profiles).
    /// - Explicit `Some("*")` -> updates `default_profile` (+ any `"*"` wildcard profiles).
    fn apply_profile_mutation<F>(
        &mut self,
        explicit_match: Option<&str>,
        active_build_name: Option<&str>,
        mut mutate: F,
    ) -> String
    where
        F: FnMut(&mut BuildProfile),
    {
        let explicit = explicit_match.map(str::trim).filter(|s| !s.is_empty());
        if let Some(target) = explicit
            && target != "*"
        {
            if let Some(p) = self
                .profiles
                .iter_mut()
                .find(|p| p.build_match.eq_ignore_ascii_case(target))
            {
                mutate(p);
                return p.build_match.clone();
            }
            let mut new_prof = self.default_profile.clone();
            new_prof.build_match = target.to_string();
            mutate(&mut new_prof);
            self.profiles.push(new_prof);
            return target.to_string();
        }

        if explicit.is_none() {
            let active_idx = match active_build_name.map(str::trim).filter(|s| !s.is_empty()) {
                Some(b) => self.matching_profile_index(b),
                None => (self.profiles.len() == 1).then_some(0),
            };
            if let Some(idx) = active_idx
                && self.profiles[idx].build_match != "*"
            {
                let p = &mut self.profiles[idx];
                mutate(p);
                return p.build_match.clone();
            }
        }

        mutate(&mut self.default_profile);
        for p in &mut self.profiles {
            if p.build_match == "*" {
                mutate(p);
            }
        }
        "*".to_string()
    }

    /// Links `source` to the target profile (active profile when `explicit_match` is `None`,
    /// avoiding silent shadowing by `[[profiles]]`) and resets `guide_stage` to `None` (Auto).
    pub fn set_guide_source(
        &mut self,
        source: &str,
        explicit_match: Option<&str>,
        active_build_name: Option<&str>,
    ) -> String {
        let trimmed = source.trim().to_string();
        self.apply_profile_mutation(explicit_match, active_build_name, |p| {
            p.guide_source = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.clone())
            };
            p.guide_stage = None;
        })
    }

    /// Removes `guide_source` and `guide_stage` from the target profile (active profile when
    /// `explicit_match` is `None`).
    pub fn clear_guide_source(
        &mut self,
        explicit_match: Option<&str>,
        active_build_name: Option<&str>,
    ) -> String {
        self.apply_profile_mutation(explicit_match, active_build_name, |p| {
            p.guide_source = None;
            p.guide_stage = None;
        })
    }

    /// Updates `preset` (and clears custom `weights`) on the target profile (active profile when
    /// `explicit_match` is `None`).
    pub fn set_preset(
        &mut self,
        preset: &str,
        explicit_match: Option<&str>,
        active_build_name: Option<&str>,
    ) -> String {
        let norm = Self::normalize_preset_name(preset).to_string();
        self.apply_profile_mutation(explicit_match, active_build_name, |p| {
            p.preset = norm.clone();
            p.weights = None;
        })
    }

    /// Atomically persists linking or clearing a build guide in `config.toml`.
    pub fn persist_guide_source(
        source: Option<&str>,
        explicit_match: Option<&str>,
        active_build_name: Option<&str>,
    ) -> Result<String> {
        Self::with_file_lock(|| {
            let (mut cfg, _) = Self::load_for_atomic_persist()?;
            let profile_label = match source.map(str::trim).filter(|s| !s.is_empty()) {
                Some(src) => cfg.set_guide_source(src, explicit_match, active_build_name),
                None => cfg.clear_guide_source(explicit_match, active_build_name),
            };
            cfg.save()?;
            Ok(profile_label)
        })
    }

    /// Atomically persists the selected guide stage (`Some(idx)` for pinned stage, `None` for Auto)
    /// onto the active profile matching `build_name` (never overwriting malformed `config.toml`).
    pub fn persist_guide_stage(build_name: &str, stage: Option<usize>) -> Result<bool> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = Self::load_for_atomic_persist()?;
            let build_opt = Some(build_name.trim()).filter(|s| !s.is_empty());
            let mut changed = false;
            cfg.apply_profile_mutation(None, build_opt, |p| {
                if p.guide_stage != stage {
                    p.guide_stage = stage;
                    changed = true;
                }
            });
            if existed && !changed {
                return Ok(false);
            }
            cfg.save()?;
            Ok(true)
        })
    }

    /// Atomically persists the scoring preset (`balanced` / `tank` / `dps` / `speed`) onto the
    /// active profile matching `build_name` (never overwriting malformed `config.toml`).
    pub fn persist_preset(build_name: &str, preset: &str) -> Result<bool> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = Self::load_for_atomic_persist()?;
            let norm = Self::normalize_preset_name(preset);
            let build_opt = Some(build_name.trim()).filter(|s| !s.is_empty());
            let mut changed = false;
            cfg.apply_profile_mutation(None, build_opt, |p| {
                if p.preset != norm || p.weights.is_some() {
                    p.preset = norm.to_string();
                    p.weights = None;
                    changed = true;
                }
            });
            if existed && !changed {
                return Ok(false);
            }
            cfg.save()?;
            Ok(true)
        })
    }

    pub fn resolve_pob_dir(&self) -> PathBuf {
        if let Some(v) = non_empty_env("POB_MCP_INSTALL_DIR") {
            return absolutize_path(expand_tilde(&v));
        }
        if let Some(v) = self.paths.pob_install_dir.as_deref().filter(|s| !s.is_empty()) {
            return absolutize_path(expand_tilde(v));
        }
        let home = home_dir();
        for rel in [
            ".local/share/RustyPathOfBuilding2",
            ".local/share/PathOfBuilding2",
            ".local/share/Path of Building (PoE2)",
            ".var/app/community.pathofbuilding.PathOfBuilding/data/RustyPathOfBuilding2",
            ".var/app/community.pathofbuilding.PathOfBuilding2/data/RustyPathOfBuilding2",
        ] {
            let c = home.join(rel);
            if c.is_dir() {
                return absolutize_path(c);
            }
        }
        absolutize_path(home.join(".local/share/RustyPathOfBuilding2"))
    }

    pub fn resolve_builds_dir(&self) -> PathBuf {
        if let Some(v) = non_empty_env("POB_MCP_BUILDS_DIR") {
            return absolutize_path(expand_tilde(&v));
        }
        if let Some(v) = self.paths.pob_builds_dir.as_deref().filter(|s| !s.is_empty()) {
            return absolutize_path(expand_tilde(v));
        }
        let pob_dir = self.resolve_pob_dir();
        let candidates = [
            pob_dir.join("userdata/Path of Building (PoE2)/Builds"),
            home_dir().join("Documents/Path of Building (PoE2)/Builds"),
        ];
        for c in candidates {
            if c.is_dir() {
                return c;
            }
        }
        pob_dir.join("userdata/Path of Building (PoE2)/Builds")
    }

    pub fn resolve_settings_xml(&self) -> PathBuf {
        if let Some(v) = self.paths.pob_settings_xml.as_deref().filter(|s| !s.is_empty()) {
            return absolutize_path(expand_tilde(v));
        }
        let pob_dir = self.resolve_pob_dir();
        let p = pob_dir.join("userdata/Path of Building (PoE2)/Settings.xml");
        if p.exists() {
            return p;
        }
        if let Some(parent) = self.resolve_builds_dir().parent() {
            let p2 = parent.join("Settings.xml");
            if p2.exists() {
                return p2;
            }
        }
        p
    }

    pub fn resolve_bridge_lua(&self) -> PathBuf {
        let env_override = non_empty_env("POB_BRIDGE_LUA");
        let xdg_data_home = non_empty_env("XDG_DATA_HOME").map(|p| expand_tilde(&p));
        let exe_real = env::current_exe()
            .ok()
            .map(|exe| fs::canonicalize(&exe).unwrap_or(exe));
        let exe_dir = exe_real.as_deref().and_then(Path::parent);
        let home = home_dir();
        let cwd = env::current_dir().ok();
        resolve_bridge_lua_from_candidates(
            env_override.as_deref(),
            self.paths.bridge_lua.as_deref(),
            exe_dir,
            xdg_data_home.as_deref(),
            &home,
            cwd.as_deref(),
        )
    }

    pub fn resolve_luajit(&self) -> String {
        if let Some(v) = non_empty_env("POB_MCP_LUAJIT") {
            return expand_tilde(&v).to_string_lossy().into_owned();
        }
        if let Some(v) = self.paths.luajit.as_deref().filter(|s| !s.is_empty()) {
            return expand_tilde(v).to_string_lossy().into_owned();
        }
        for c in ["/usr/bin/luajit", "/usr/local/bin/luajit", "luajit"] {
            if Path::new(c).exists() || c == "luajit" {
                return c.to_string();
            }
        }
        "luajit".to_string()
    }

    pub fn resolve_zlib(&self) -> String {
        if let Some(v) = non_empty_env("POB_MCP_ZLIB_PATH") {
            return expand_tilde(&v).to_string_lossy().into_owned();
        }
        if let Some(v) = self.paths.zlib_path.as_deref().filter(|s| !s.is_empty()) {
            return expand_tilde(v).to_string_lossy().into_owned();
        }
        for c in [
            "/usr/lib/libz.so.1",
            "/usr/lib64/libz.so.1",
            "/lib/x86_64-linux-gnu/libz.so.1",
        ] {
            if Path::new(c).exists() {
                return c.to_string();
            }
        }
        "libz.so.1".to_string()
    }

    pub fn resolve_client_log(&self) -> Option<PathBuf> {
        if let Some(v) = self
            .sync
            .client_log_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let p = expand_tilde(v);
            return p.is_file().then_some(p);
        }
        let home = home_dir();
        for rel in [
            ".local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt",
            ".steam/steam/steamapps/common/Path of Exile 2/logs/Client.txt",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt",
        ] {
            let c = home.join(rel);
            if c.is_file() {
                return Some(c);
            }
        }
        None
    }
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if hb.len() < nb.len() {
        return false;
    }
    let first_lo = nb[0].to_ascii_lowercase();
    let first_hi = nb[0].to_ascii_uppercase();
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        let b = hb[i];
        if (b == first_lo || b == first_hi) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

fn resolve_bridge_lua_from_candidates(
    env_override: Option<&str>,
    config_override: Option<&str>,
    exe_dir: Option<&Path>,
    xdg_data_home: Option<&Path>,
    home: &Path,
    cwd: Option<&Path>,
) -> PathBuf {
    if let Some(v) = env_override.filter(|s| !s.is_empty()) {
        return absolutize_path(expand_tilde_with_home(v, home));
    }
    if let Some(v) = config_override.filter(|s| !s.is_empty()) {
        return absolutize_path(expand_tilde_with_home(v, home));
    }

    let check_file = |c: PathBuf| -> Option<PathBuf> {
        c.is_file()
            .then(|| fs::canonicalize(&c).unwrap_or_else(|_| absolutize_path(c)))
    };

    // Prefer the binary's own bundled sibling bridge (AUR, Nix, cargo run, portable)
    // before falling back to potentially stale user-local copies in $XDG_DATA_HOME.
    if let Some(dir) = exe_dir {
        for rel in [
            "../share/poe2-pob-overlay/lua/pob_bridge.lua",
            "../../lua/pob_bridge.lua",
            "lua/pob_bridge.lua",
        ] {
            if let Some(found) = check_file(dir.join(rel)) {
                return found;
            }
        }
    }

    let data_base = xdg_data_home
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".local/share"));
    let xdg_default = data_base.join("poe2-pob-overlay/lua/pob_bridge.lua");
    if let Some(found) = check_file(xdg_default.clone()) {
        return found;
    }

    let home_default = home.join(".local/share/poe2-pob-overlay/lua/pob_bridge.lua");
    if home_default != xdg_default
        && let Some(found) = check_file(home_default)
    {
        return found;
    }
    if let Some(found) = check_file(PathBuf::from("/usr/share/poe2-pob-overlay/lua/pob_bridge.lua"))
    {
        return found;
    }
    if let Some(c) = cwd
        && let Some(found) = check_file(c.join("lua/pob_bridge.lua"))
    {
        return found;
    }
    if let Some(found) = check_file(home.join(".local/share/pob-mcp/lua/pob_bridge.lua")) {
        return found;
    }

    absolutize_path(xdg_default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{OsStr, OsString};

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<OsString>,
    }

    impl EnvVarGuard {
        fn set<V: AsRef<OsStr>>(key: &'static str, val: V) -> Self {
            let prev = env::var_os(key);
            // SAFETY: callers hold `test_env_lock()`.
            unsafe {
                env::set_var(key, val);
            }
            Self { key, prev }
        }

        fn remove(key: &'static str) -> Self {
            let prev = env::var_os(key);
            // SAFETY: callers hold `test_env_lock()`.
            unsafe {
                env::remove_var(key);
            }
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            // SAFETY: callers hold `test_env_lock()`.
            unsafe {
                match &self.prev {
                    Some(v) => env::set_var(self.key, v),
                    None => env::remove_var(self.key),
                }
            }
        }
    }

    struct ConfigEnvGuard {
        path: PathBuf,
        prev: Option<OsString>,
    }

    impl ConfigEnvGuard {
        fn new(path: PathBuf) -> Self {
            let prev = env::var_os("POE2_OVERLAY_CONFIG");
            // SAFETY: serialized by `test_env_lock()` across all env-mutating tests in the crate.
            unsafe {
                env::set_var("POE2_OVERLAY_CONFIG", &path);
            }
            Self { path, prev }
        }
    }

    impl Drop for ConfigEnvGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
            let mut lock_os = self.path.as_os_str().to_os_string();
            lock_os.push(".lock");
            let _ = fs::remove_file(PathBuf::from(lock_os));
            // SAFETY: serialized by `test_env_lock()` across all env-mutating tests in the crate.
            unsafe {
                match &self.prev {
                    Some(v) => env::set_var("POE2_OVERLAY_CONFIG", v),
                    None => env::remove_var("POE2_OVERLAY_CONFIG"),
                }
            }
        }
    }

    #[test]
    fn profile_prefers_exact_then_longest_substring() {
        let mut cfg = AppConfig::default();
        cfg.profiles.push(BuildProfile {
            build_match: "war".into(),
            preset: "dps".into(),
            ..Default::default()
        });
        cfg.profiles.push(BuildProfile {
            build_match: "warrior_shield".into(),
            preset: "tank".into(),
            ..Default::default()
        });
        cfg.profiles.push(BuildProfile {
            build_match: "warrior_shield_wall".into(),
            preset: "speed".into(),
            ..Default::default()
        });

        assert_eq!(cfg.profile_for_build("warrior_shield_wall").preset, "speed");
        assert_eq!(cfg.profile_for_build("warrior_shield_alt").preset, "tank");
        assert_eq!(cfg.profile_for_build("warbringer").preset, "dps");
        assert_eq!(cfg.profile_for_build("ranger").preset, "balanced");
    }

    #[test]
    fn corrupt_config_is_not_overwritten() {
        let _lock = test_env_lock();
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_test_cfg_{}.toml",
            std::process::id()
        ));
        let bad = "this is [not valid toml ===\n";
        fs::write(&tmp, bad).unwrap();
        let _env = ConfigEnvGuard::new(tmp.clone());
        let (cfg, _) = AppConfig::load_or_create();
        assert_eq!(cfg.ui.theme, "t3");
        let after = fs::read_to_string(&tmp).unwrap();
        assert_eq!(after, bad, "corrupt config.toml must not be overwritten");
    }

    #[test]
    fn price_config_defaults_backcompat_and_persist_round_trip() {
        let def = PriceConfig::default();
        assert!(def.enabled);
        assert!(def.auto_price_rares);
        assert_eq!(def.rare_debounce_ms, 900);
        assert!((def.default_min_roll_ratio - 0.85).abs() < 1e-9);
        assert!(!def.instant_only_default);
        assert!(!def.same_base_default);
        assert!(!def.match_corrupted_default);
        assert!(def.league.is_none());

        // Legacy config.toml without same_base_default / match_corrupted_default
        let legacy_toml = r#"
[ui]
theme = "poe2"

[price]
enabled = true
auto_price_rares = false
rare_debounce_ms = 1200
default_min_roll_ratio = 0.85
instant_only_default = true
league = "Dawn of the Hunt"
"#;
        let parsed: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert!(parsed.price.enabled);
        assert!(!parsed.price.auto_price_rares);
        assert_eq!(parsed.price.rare_debounce_ms, 1200);
        assert!((parsed.price.default_min_roll_ratio - 0.85).abs() < 1e-9);
        assert!(parsed.price.instant_only_default);
        assert!(!parsed.price.same_base_default);
        assert!(!parsed.price.match_corrupted_default);
        assert_eq!(parsed.price.league.as_deref(), Some("Dawn of the Hunt"));

        // persist_price_prefs round-trip, clamping, no-op skip, and corrupt-file protection
        let _lock = test_env_lock();
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_test_price_prefs_{}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);
        let _env = ConfigEnvGuard::new(tmp.clone());

        assert!(AppConfig::persist_price_prefs(true, true, true, 0.85).unwrap());
        let (reloaded, _) = AppConfig::try_load().unwrap();
        assert!(reloaded.price.same_base_default);
        assert!(reloaded.price.instant_only_default);
        assert!(reloaded.price.match_corrupted_default);
        assert!((reloaded.price.default_min_roll_ratio - 0.85).abs() < 1e-9);

        // No-op when unchanged -> avoids pointless disk writes
        assert!(!AppConfig::persist_price_prefs(true, true, true, 0.85).unwrap());

        // Preserves unrelated fields and clamps min_roll_ratio to 0.50..=0.95
        let mut custom = reloaded;
        custom.ui.theme = "poe2".to_string();
        custom.price.league = Some("Dawn of the Hunt".to_string());
        custom.save().unwrap();

        assert!(AppConfig::persist_price_prefs(false, true, false, 1.40).unwrap());
        let (reloaded2, _) = AppConfig::try_load().unwrap();
        assert_eq!(reloaded2.ui.theme, "poe2");
        assert_eq!(reloaded2.price.league.as_deref(), Some("Dawn of the Hunt"));
        assert!(!reloaded2.price.same_base_default);
        assert!(reloaded2.price.instant_only_default);
        assert!(!reloaded2.price.match_corrupted_default);
        assert!((reloaded2.price.default_min_roll_ratio - 0.95).abs() < 1e-9);

        assert!(AppConfig::persist_price_prefs(false, false, true, 0.10).unwrap());
        let (reloaded3, _) = AppConfig::try_load().unwrap();
        assert!(!reloaded3.price.same_base_default);
        assert!(!reloaded3.price.instant_only_default);
        assert!(reloaded3.price.match_corrupted_default);
        assert!((reloaded3.price.default_min_roll_ratio - 0.50).abs() < 1e-9);

        // Malformed config.toml must never be overwritten
        let bad = "this is [not valid toml ===\n";
        fs::write(&tmp, bad).unwrap();
        assert!(AppConfig::persist_price_prefs(true, true, true, 0.75).is_err());
        let after = fs::read_to_string(&tmp).unwrap();
        assert_eq!(after, bad, "corrupt config.toml must not be overwritten");
    }

    #[test]
    fn trade_and_waystone_config_defaults_and_backcompat() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.trade.port, 47621);
        assert_eq!(cfg.trade.divine_exalt_rate, 100.0);
        assert_eq!(cfg.trade.chaos_exalt_rate, 3.0);
        assert!(cfg.waystone.danger_mods.is_empty());

        // Older config.toml without [trade] or [waystone] must deserialize with defaults
        let old_toml = r#"
[ui]
theme = "poe2"
"#;
        let parsed: AppConfig = toml::from_str(old_toml).unwrap();
        assert_eq!(parsed.ui.theme, "poe2");
        assert_eq!(parsed.trade.port, 47621);
        assert_eq!(parsed.trade.divine_exalt_rate, 100.0);
        assert_eq!(parsed.trade.chaos_exalt_rate, 3.0);
        assert!(parsed.waystone.danger_mods.is_empty());

        let custom_toml = r#"
[trade]
port = 48000
divine_exalt_rate = 145.5
chaos_exalt_rate = 4.5

[waystone]
danger_mods = ["temporal chains", "burning ground"]
"#;
        let parsed2: AppConfig = toml::from_str(custom_toml).unwrap();
        assert_eq!(parsed2.trade.port, 48000);
        assert_eq!(parsed2.trade.divine_exalt_rate, 145.5);
        assert_eq!(parsed2.trade.chaos_exalt_rate, 4.5);
        assert_eq!(
            parsed2.waystone.danger_mods,
            vec!["temporal chains", "burning ground"]
        );
    }

    #[test]
    fn sell_strictness_backcompat_and_persist_round_trip() {
        // Old v0.5.0 config.toml without any sell_strictness / bound fields must load defaults
        let v050_toml = r#"
[ui]
theme = "poe2"

[price]
enabled = true
auto_price_rares = true
rare_debounce_ms = 900
default_min_roll_ratio = 0.75
instant_only_default = false
same_base_default = true
match_corrupted_default = false
"#;
        let parsed: AppConfig = toml::from_str(v050_toml).unwrap();
        assert_eq!(parsed.price.sell_strictness, "balanced");
        assert!(parsed.price.sell_strictness_mult.is_none());
        assert!(parsed.price.min_sell_ex.is_none());
        assert!(parsed.price.max_sell_ex.is_none());
        assert!(parsed.price.fixed_sell_threshold_ex.is_none());

        let _lock = test_env_lock();
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_test_sell_strictness_{}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);
        let _env = ConfigEnvGuard::new(tmp.clone());

        // Persist when config doesn't exist yet -> preserves caller fields & writes strictness
        let mut base_cfg = AppConfig::default();
        base_cfg.ui.theme = "poe2".to_string();
        base_cfg
            .persist_sell_strictness("strict", None, Some(10.0), None, None)
            .unwrap();
        let (reloaded, _) = AppConfig::try_load().unwrap();
        assert_eq!(reloaded.ui.theme, "poe2");
        assert_eq!(reloaded.price.sell_strictness, "strict");
        assert!(reloaded.price.sell_strictness_mult.is_none());
        assert_eq!(reloaded.price.min_sell_ex, Some(10.0));
        assert!(reloaded.price.max_sell_ex.is_none());
        assert!(reloaded.price.fixed_sell_threshold_ex.is_none());

        // Inverted bounds are swapped cleanly; custom mult is clamped; unrelated settings preserved
        reloaded
            .persist_sell_strictness("custom", Some(50.0), Some(200.0), Some(25.0), Some(80.0))
            .unwrap();
        let (reloaded2, _) = AppConfig::try_load().unwrap();
        assert_eq!(reloaded2.ui.theme, "poe2");
        assert_eq!(reloaded2.price.sell_strictness, "custom");
        assert_eq!(reloaded2.price.sell_strictness_mult, Some(20.0));
        assert_eq!(reloaded2.price.min_sell_ex, Some(25.0));
        assert_eq!(reloaded2.price.max_sell_ex, Some(200.0));
        assert_eq!(reloaded2.price.fixed_sell_threshold_ex, Some(80.0));

        // Malformed config.toml must never be overwritten
        let bad = "this is [not valid toml ===\n";
        fs::write(&tmp, bad).unwrap();
        assert!(
            reloaded2
                .persist_sell_strictness("uber_strict", None, None, None, None)
                .is_err()
        );
        let after = fs::read_to_string(&tmp).unwrap();
        assert_eq!(after, bad, "corrupt config.toml must not be overwritten");
    }

    #[test]
    fn empty_xdg_env_vars_fall_back_to_home_and_bridge_is_absolute() {
        let _lock = test_env_lock();
        let _g_cfg = EnvVarGuard::set("XDG_CONFIG_HOME", "");
        let _g_cache = EnvVarGuard::set("XDG_CACHE_HOME", "");
        let _g_data = EnvVarGuard::set("XDG_DATA_HOME", "");
        let _g_ov = EnvVarGuard::set("POE2_OVERLAY_CONFIG", "");
        let _g_bridge = EnvVarGuard::set("POB_BRIDGE_LUA", "");

        let home = home_dir();
        assert_eq!(
            config_path(),
            home.join(".config/poe2-pob-overlay/config.toml")
        );
        assert_eq!(cache_dir(), home.join(".cache/poe2-pob-overlay"));
        assert_eq!(state_dir(), home.join(".local/share/pob-compare"));

        let cfg = AppConfig::default();
        let bridge = cfg.resolve_bridge_lua();
        assert!(
            bridge.is_absolute(),
            "resolve_bridge_lua must never return a raw relative path, got {:?}",
            bridge
        );
    }

    #[test]
    fn resolve_bridge_lua_prefers_sibling_bundled_over_xdg_and_honors_overrides() {
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "poe2_overlay_bridge_res_{}_{}",
            std::process::id(),
            seq
        ));
        let _guard = TempDirGuard(root.clone());

        let mk_bridge = |rel: &str| -> PathBuf {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "-- test bridge\n").unwrap();
            fs::canonicalize(&p).unwrap()
        };

        // Stale user-local copies in both $XDG_DATA_HOME and $HOME/.local/share
        let xdg_data = root.join("xdg_data");
        let home = root.join("home");
        let xdg_bridge = mk_bridge("xdg_data/poe2-pob-overlay/lua/pob_bridge.lua");
        let _home_bridge = mk_bridge("home/.local/share/poe2-pob-overlay/lua/pob_bridge.lua");

        // 1. Packaged prefix sibling (<exe_dir>/../share/poe2-pob-overlay/lua/pob_bridge.lua)
        //    must beat stale $XDG_DATA_HOME copy (AUR / Nix).
        let pkg_exe_dir = root.join("pkg/bin");
        fs::create_dir_all(&pkg_exe_dir).unwrap();
        let pkg_bridge = mk_bridge("pkg/share/poe2-pob-overlay/lua/pob_bridge.lua");
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                None,
                None,
                Some(&pkg_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            pkg_bridge,
            "AUR/Nix sibling ../share bridge must win over stale XDG_DATA_HOME"
        );

        // 2. Cargo build sibling (<exe_dir>/../../lua/pob_bridge.lua) must beat stale $XDG_DATA_HOME.
        let cargo_exe_dir = root.join("repo/target/release");
        fs::create_dir_all(&cargo_exe_dir).unwrap();
        let cargo_bridge = mk_bridge("repo/lua/pob_bridge.lua");
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                None,
                None,
                Some(&cargo_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            cargo_bridge,
            "cargo run sibling ../../lua bridge must win over stale XDG_DATA_HOME"
        );

        // 3. Portable sibling (<exe_dir>/lua/pob_bridge.lua) must beat stale $XDG_DATA_HOME.
        let portable_exe_dir = root.join("portable");
        fs::create_dir_all(&portable_exe_dir).unwrap();
        let portable_bridge = mk_bridge("portable/lua/pob_bridge.lua");
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                None,
                None,
                Some(&portable_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            portable_bridge,
            "portable sibling ./lua bridge must win over stale XDG_DATA_HOME"
        );

        // 4. When binary has no sibling bridge, fall back to $XDG_DATA_HOME (over $HOME/.local/share).
        let isolated_exe_dir = root.join("isolated/bin");
        fs::create_dir_all(&isolated_exe_dir).unwrap();
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                None,
                None,
                Some(&isolated_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            xdg_bridge,
            "XDG_DATA_HOME bridge must be used as fallback when no sibling exists"
        );

        // 5. Explicit config override beats sibling bundled paths and XDG_DATA_HOME.
        let cfg_bridge = mk_bridge("custom_cfg/pob_bridge.lua");
        let cfg_str = cfg_bridge.to_string_lossy().to_string();
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                None,
                Some(&cfg_str),
                Some(&pkg_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            cfg_bridge,
            "config.paths.bridge_lua override must beat sibling bundled bridge"
        );

        // 6. Explicit POB_BRIDGE_LUA env override beats config override, sibling bundled, and XDG.
        let env_bridge = mk_bridge("custom_env/pob_bridge.lua");
        let env_str = env_bridge.to_string_lossy().to_string();
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                Some(&env_str),
                Some(&cfg_str),
                Some(&pkg_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            env_bridge,
            "POB_BRIDGE_LUA env override must beat config and sibling bundled bridge"
        );

        // 7. Empty string overrides are ignored and fall through to sibling bundled bridge.
        assert_eq!(
            resolve_bridge_lua_from_candidates(
                Some(""),
                Some(""),
                Some(&pkg_exe_dir),
                Some(&xdg_data),
                &home,
                None,
            ),
            pkg_bridge,
            "empty env/config overrides must fall through to sibling bundled bridge"
        );
    }

    #[test]
    fn expand_tilde_handles_home_nested_non_tilde_and_unset_home() {
        let _lock = test_env_lock();
        {
            let _home = EnvVarGuard::set("HOME", "/tmp/poe2_tilde_test_home");
            assert_eq!(expand_tilde("~"), PathBuf::from("/tmp/poe2_tilde_test_home"));
            assert_eq!(expand_tilde("~/"), PathBuf::from("/tmp/poe2_tilde_test_home"));
            assert_eq!(
                expand_tilde("~/pob2"),
                PathBuf::from("/tmp/poe2_tilde_test_home/pob2")
            );
            assert_eq!(
                expand_tilde("~//nested/dir"),
                PathBuf::from("/tmp/poe2_tilde_test_home/nested/dir")
            );
            assert_eq!(
                expand_tilde("~otheruser/pob2"),
                PathBuf::from("~otheruser/pob2")
            );
            assert_eq!(expand_tilde("/abs/path"), PathBuf::from("/abs/path"));
            assert_eq!(expand_tilde("./rel/path"), PathBuf::from("./rel/path"));
        }
        {
            let _no_home = EnvVarGuard::remove("HOME");
            assert_eq!(expand_tilde("~/pob2"), PathBuf::from("~/pob2"));
            assert_eq!(expand_tilde("~"), PathBuf::from("~"));
        }
    }

    #[test]
    fn resolve_paths_expand_tilde_and_absolutize_relative_pob_dir() {
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let _lock = test_env_lock();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "poe2_overlay_path_res_{}_{}",
            std::process::id(),
            seq
        ));
        let _dir_guard = TempDirGuard(root.clone());

        let fake_home = root.join("home");
        let pob_dir = fake_home.join("pob2");
        let builds_dir = fake_home.join("builds");
        let settings_xml = fake_home.join("Settings.xml");
        let bridge_lua = fake_home.join("lua/pob_bridge.lua");
        let client_log = fake_home.join("logs/Client.txt");

        fs::create_dir_all(&pob_dir).unwrap();
        fs::create_dir_all(&builds_dir).unwrap();
        fs::create_dir_all(bridge_lua.parent().unwrap()).unwrap();
        fs::create_dir_all(client_log.parent().unwrap()).unwrap();
        fs::write(&settings_xml, "<PathOfBuilding/>").unwrap();
        fs::write(&bridge_lua, "-- bridge\n").unwrap();
        fs::write(&client_log, "log line\n").unwrap();

        let _g_home = EnvVarGuard::set("HOME", &fake_home);
        let _g_pob = EnvVarGuard::remove("POB_MCP_INSTALL_DIR");
        let _g_builds = EnvVarGuard::remove("POB_MCP_BUILDS_DIR");
        let _g_bridge = EnvVarGuard::remove("POB_BRIDGE_LUA");

        let mut cfg = AppConfig::default();
        cfg.paths.pob_install_dir = Some("~/pob2".to_string());
        cfg.paths.pob_builds_dir = Some("~/builds".to_string());
        cfg.paths.pob_settings_xml = Some("~/Settings.xml".to_string());
        cfg.paths.bridge_lua = Some("~/lua/pob_bridge.lua".to_string());
        cfg.sync.client_log_path = Some("~/logs/Client.txt".to_string());

        assert_eq!(cfg.resolve_pob_dir(), fs::canonicalize(&pob_dir).unwrap());
        assert_eq!(
            cfg.resolve_builds_dir(),
            fs::canonicalize(&builds_dir).unwrap()
        );
        assert_eq!(
            cfg.resolve_settings_xml(),
            fs::canonicalize(&settings_xml).unwrap()
        );
        assert_eq!(
            cfg.resolve_bridge_lua(),
            fs::canonicalize(&bridge_lua).unwrap()
        );
        assert_eq!(cfg.resolve_client_log(), Some(client_log.clone()));

        // Relative pob_install_dir in config must be absolutized (and free of `.` components)
        cfg.paths.pob_install_dir = Some("./relative_pob2_cfg_nonexistent".to_string());
        let rel_cfg_pob = cfg.resolve_pob_dir();
        assert!(
            rel_cfg_pob.is_absolute(),
            "relative config pob_install_dir must resolve to an absolute path, got {:?}",
            rel_cfg_pob
        );
        assert_eq!(
            rel_cfg_pob.file_name().and_then(|s| s.to_str()),
            Some("relative_pob2_cfg_nonexistent")
        );
        assert!(
            !rel_cfg_pob
                .components()
                .any(|c| matches!(c, std::path::Component::CurDir)),
            "absolutized relative pob_dir should not contain `.` components: {:?}",
            rel_cfg_pob
        );

        // Relative and tilde POB_MCP_INSTALL_DIR env overrides must also absolutize / expand
        {
            let _g_rel_env = EnvVarGuard::set("POB_MCP_INSTALL_DIR", "./relative_pob2_env");
            let rel_env_pob = cfg.resolve_pob_dir();
            assert!(
                rel_env_pob.is_absolute(),
                "relative env POB_MCP_INSTALL_DIR must resolve to an absolute path, got {:?}",
                rel_env_pob
            );
            assert_eq!(
                rel_env_pob.file_name().and_then(|s| s.to_str()),
                Some("relative_pob2_env")
            );
        }
        {
            let _g_tilde_env = EnvVarGuard::set("POB_MCP_INSTALL_DIR", "~/pob2");
            assert_eq!(cfg.resolve_pob_dir(), fs::canonicalize(&pob_dir).unwrap());
        }
    }

    #[test]
    fn config_env_guard_restores_prior_value_and_unset_state() {
        let _lock = test_env_lock();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let sentinel = OsString::from("/tmp/poe2_overlay_outer_sentinel.toml");

        // 1. When POE2_OVERLAY_CONFIG was previously set, dropping ConfigEnvGuard restores it
        {
            let _outer = EnvVarGuard::set("POE2_OVERLAY_CONFIG", &sentinel);
            let tmp = env::temp_dir().join(format!(
                "poe2_overlay_guard_restore_set_{}_{}.toml",
                std::process::id(),
                seq
            ));
            fs::write(&tmp, "# temp\n").unwrap();
            {
                let _guard = ConfigEnvGuard::new(tmp.clone());
                assert_eq!(
                    env::var_os("POE2_OVERLAY_CONFIG"),
                    Some(tmp.as_os_str().to_os_string())
                );
            }
            assert_eq!(
                env::var_os("POE2_OVERLAY_CONFIG"),
                Some(sentinel.clone()),
                "ConfigEnvGuard::drop must restore prior POE2_OVERLAY_CONFIG value"
            );
            assert!(!tmp.exists(), "ConfigEnvGuard::drop must remove temp file");
        }

        // 2. When POE2_OVERLAY_CONFIG was previously unset, dropping ConfigEnvGuard unsets it
        {
            let _outer = EnvVarGuard::remove("POE2_OVERLAY_CONFIG");
            let tmp = env::temp_dir().join(format!(
                "poe2_overlay_guard_restore_unset_{}_{}.toml",
                std::process::id(),
                seq
            ));
            fs::write(&tmp, "# temp\n").unwrap();
            {
                let _guard = ConfigEnvGuard::new(tmp.clone());
                assert_eq!(
                    env::var_os("POE2_OVERLAY_CONFIG"),
                    Some(tmp.as_os_str().to_os_string())
                );
            }
            assert_eq!(
                env::var_os("POE2_OVERLAY_CONFIG"),
                None,
                "ConfigEnvGuard::drop must restore unset POE2_OVERLAY_CONFIG state"
            );
            assert!(!tmp.exists(), "ConfigEnvGuard::drop must remove temp file");
        }
    }

    #[test]
    fn ui_config_legacy_backcompat_defaults() {
        let legacy_toml = r#"
[ui]
theme = "poe2"
anchor = "bottom-right"
margin_x = 24
margin_y = 30
width = 540
auto_hide_ms = 12000
compact_default = true
opacity = 0.92
"#;
        let parsed: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert_eq!(parsed.ui.theme, "poe2");
        assert_eq!(parsed.ui.anchor, "bottom-right");
        assert_eq!(parsed.ui.width, 540);
        assert_eq!(parsed.ui.pos_x, None);
        assert_eq!(parsed.ui.pos_y, None);
        assert!((parsed.ui.scale - 1.0).abs() < 1e-9);
        assert!(parsed.ui.auto_scale);
        assert!(parsed.ui.hide_on_focus_loss);
    }

    #[test]
    fn sync_config_exit_when_game_closes_defaults_true_for_legacy_configs() {
        assert!(SyncConfig::default().exit_when_game_closes);

        let legacy_toml = r#"
[sync]
auto_sync = true
sync_on_startup = false
cooldown_secs = 30
zone_settle_ms = 2000
"#;
        let parsed: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert!(parsed.sync.auto_sync);
        assert!(!parsed.sync.sync_on_startup);
        assert!(
            parsed.sync.exit_when_game_closes,
            "legacy config.toml without exit_when_game_closes must default to true"
        );

        let explicit_false_toml = r#"
[sync]
exit_when_game_closes = false
"#;
        let parsed_false: AppConfig = toml::from_str(explicit_false_toml).unwrap();
        assert!(!parsed_false.sync.exit_when_game_closes);
    }

    #[test]
    fn ui_config_clamp_scale_bounds_and_non_finite() {
        assert!((UiConfig::clamp_scale(0.10) - 0.65).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(-2.0) - 0.65).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(0.65) - 0.65).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(1.0) - 1.0).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(1.35) - 1.35).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(2.25) - 2.25).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(5.0) - 2.25).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(f64::NAN) - 1.0).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(f64::INFINITY) - 1.0).abs() < 1e-9);
        assert!((UiConfig::clamp_scale(f64::NEG_INFINITY) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn ui_persist_position_scale_and_anchor_round_trip_preserves_unrelated_settings() {
        let _lock = test_env_lock();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_test_ui_persist_{}_{}.toml",
            std::process::id(),
            seq
        ));
        let _ = fs::remove_file(&tmp);
        let _env = ConfigEnvGuard::new(tmp.clone());

        // Seed unrelated settings to verify persistence never clobbers them.
        let mut seed = AppConfig::default();
        seed.ui.theme = "poe2".to_string();
        seed.ui.width = 560;
        seed.price.league = Some("Dawn of the Hunt".to_string());
        seed.trade.port = 48123;
        seed.save().unwrap();

        // 1. persist_ui_position round-trip + no-op skip + negative clamp
        assert!(AppConfig::persist_ui_position(240, 120).unwrap());
        let (r1, _) = AppConfig::try_load().unwrap();
        assert_eq!(r1.ui.pos_x, Some(240));
        assert_eq!(r1.ui.pos_y, Some(120));
        assert_eq!(r1.ui.theme, "poe2");
        assert_eq!(r1.ui.width, 560);
        assert_eq!(r1.price.league.as_deref(), Some("Dawn of the Hunt"));
        assert_eq!(r1.trade.port, 48123);
        assert!(!AppConfig::persist_ui_position(240, 120).unwrap());

        assert!(AppConfig::persist_ui_position(-50, -10).unwrap());
        let (r1b, _) = AppConfig::try_load().unwrap();
        assert_eq!(r1b.ui.pos_x, Some(0));
        assert_eq!(r1b.ui.pos_y, Some(0));

        // 2. persist_ui_scale round-trip + rounding + clamping + no-op skip
        assert!(AppConfig::persist_ui_scale(1.356).unwrap());
        let (r2, _) = AppConfig::try_load().unwrap();
        assert!((r2.ui.scale - 1.36).abs() < 1e-6);
        assert_eq!(r2.ui.pos_x, Some(0));
        assert_eq!(r2.ui.pos_y, Some(0));
        assert_eq!(r2.ui.theme, "poe2");
        assert_eq!(r2.trade.port, 48123);
        assert!(!AppConfig::persist_ui_scale(1.36).unwrap());

        assert!(AppConfig::persist_ui_scale(9.0).unwrap());
        let (r2b, _) = AppConfig::try_load().unwrap();
        assert!((r2b.ui.scale - 2.25).abs() < 1e-6);

        assert!(AppConfig::persist_ui_scale(f64::NAN).unwrap());
        let (r2c, _) = AppConfig::try_load().unwrap();
        assert!((r2c.ui.scale - 1.0).abs() < 1e-6);

        // 3. persist_ui_anchor round-trip clears pos_x/pos_y & preserves unrelated settings
        assert!(AppConfig::persist_ui_position(310, 88).unwrap());
        assert!(AppConfig::persist_ui_anchor("bottom-left").unwrap());
        let (r3, _) = AppConfig::try_load().unwrap();
        assert_eq!(r3.ui.anchor, "bottom-left");
        assert_eq!(r3.ui.pos_x, None);
        assert_eq!(r3.ui.pos_y, None);
        assert_eq!(r3.ui.theme, "poe2");
        assert_eq!(r3.ui.width, 560);
        assert_eq!(r3.price.league.as_deref(), Some("Dawn of the Hunt"));
        assert_eq!(r3.trade.port, 48123);
        assert!(!AppConfig::persist_ui_anchor("bottom-left").unwrap());
        assert!(AppConfig::persist_ui_anchor("center").is_err());

        // 4. Corrupt config.toml must never be overwritten by any UI persistence helper
        let bad = "this is [not valid toml ===\n";
        fs::write(&tmp, bad).unwrap();
        assert!(AppConfig::persist_ui_position(10, 20).is_err());
        assert!(AppConfig::persist_ui_scale(1.2).is_err());
        assert!(AppConfig::persist_ui_anchor("top-right").is_err());
        assert_eq!(fs::read_to_string(&tmp).unwrap(), bad);
    }

    #[test]
    fn ui_renderer_defaults_to_auto_backcompat_and_normalizes_cleanly() {
        let def = UiConfig::default();
        assert_eq!(def.renderer, "auto");
        assert_eq!(def.normalized_renderer(), "auto");
        assert_eq!(def.gsk_renderer_override(), None);

        // Older config.toml without `renderer` must deserialize cleanly to `"auto"`.
        let legacy: AppConfig = toml::from_str("[ui]\ntheme = \"poe2\"\n").unwrap();
        assert_eq!(legacy.ui.renderer, "auto");
        assert_eq!(legacy.ui.gsk_renderer_override(), None);

        for (raw, norm, ov) in [
            ("auto", "auto", None),
            (" AUTO ", "auto", None),
            ("cairo", "cairo", Some("cairo")),
            ("  CAIRO  ", "cairo", Some("cairo")),
            ("vulkan", "vulkan", Some("vulkan")),
            ("Vulkan", "vulkan", Some("vulkan")),
            ("ngl", "ngl", Some("ngl")),
            ("gl", "gl", Some("gl")),
            ("", "auto", None),
            ("bogus", "auto", None),
        ] {
            let cfg = UiConfig {
                renderer: raw.to_string(),
                ..UiConfig::default()
            };
            assert_eq!(cfg.normalized_renderer(), norm, "raw={raw:?}");
            assert_eq!(cfg.gsk_renderer_override(), ov, "raw={raw:?}");
        }
    }

    #[test]
    fn guide_source_stage_and_preset_update_active_profile_without_shadowing() {
        let _lock = test_env_lock();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_test_guide_profile_{}_{}.toml",
            std::process::id(),
            seq
        ));
        let _ = fs::remove_file(&tmp);
        let _env = ConfigEnvGuard::new(tmp.clone());

        // Seed config with a specific [[profiles]] entry ("The Wall") that shadows default_profile.
        let mut seed = AppConfig::default();
        seed.profiles.push(BuildProfile {
            build_match: "The Wall".to_string(),
            guide_source: Some("https://old.example/guide".to_string()),
            guide_stage: Some(2),
            preset: "balanced".to_string(),
            ..Default::default()
        });
        seed.save().unwrap();

        // 1. Omitting explicit_match updates the active matched profile ("The Wall"), NOT shadowed default_profile!
        let label = AppConfig::persist_guide_source(
            Some("https://pobb.in/newguide"),
            None,
            Some("The Wall"),
        )
        .unwrap();
        assert_eq!(label, "The Wall");
        let (r1, _) = AppConfig::try_load().unwrap();
        assert_eq!(
            r1.profile_for_build("The Wall").guide_source.as_deref(),
            Some("https://pobb.in/newguide")
        );
        assert_eq!(
            r1.profile_for_build("The Wall").guide_stage,
            None,
            "switching guide_source must reset pinned guide_stage back to Auto (None)"
        );
        assert!(r1.default_profile.guide_source.is_none());

        // 2. Single-profile fallback also updates "The Wall" even when active_build_name is None (offline CLI).
        let label2 =
            AppConfig::persist_guide_source(Some("https://pobb.in/offline"), None, None).unwrap();
        assert_eq!(label2, "The Wall");
        let (r2, _) = AppConfig::try_load().unwrap();
        assert_eq!(
            r2.profile_for_build("The Wall").guide_source.as_deref(),
            Some("https://pobb.in/offline")
        );

        // 3. persist_guide_stage round-trips Some(idx) and None (Auto) on the active profile + skips no-ops.
        assert!(AppConfig::persist_guide_stage("The Wall", Some(1)).unwrap());
        assert!(!AppConfig::persist_guide_stage("The Wall", Some(1)).unwrap());
        let (r3, _) = AppConfig::try_load().unwrap();
        assert_eq!(r3.profile_for_build("The Wall").guide_stage, Some(1));

        assert!(AppConfig::persist_guide_stage("The Wall", None).unwrap());
        let (r4, _) = AppConfig::try_load().unwrap();
        assert_eq!(r4.profile_for_build("The Wall").guide_stage, None);

        // 4. persist_preset updates the active profile and normalizes aliases + cycle order.
        assert_eq!(AppConfig::next_preset_name("balanced"), "tank");
        assert_eq!(AppConfig::next_preset_name("tank"), "dps");
        assert_eq!(AppConfig::next_preset_name("dps"), "speed");
        assert_eq!(AppConfig::next_preset_name("speed"), "balanced");

        assert!(AppConfig::persist_preset("The Wall", "hc").unwrap());
        let (r5, _) = AppConfig::try_load().unwrap();
        assert_eq!(r5.profile_for_build("The Wall").preset, "tank");
        assert_eq!(r5.default_profile.preset, "balanced");

        // 5. clear_guide_source clears the active profile cleanly.
        let cleared_label =
            AppConfig::persist_guide_source(None, None, Some("The Wall")).unwrap();
        assert_eq!(cleared_label, "The Wall");
        let (r6, _) = AppConfig::try_load().unwrap();
        assert!(r6.profile_for_build("The Wall").guide_source.is_none());
        assert!(r6.profile_for_build("The Wall").guide_stage.is_none());

        // 6. Explicit "*" targets default_profile explicitly even when [[profiles]] exists.
        let mut multi = r6;
        multi.profiles.push(BuildProfile {
            build_match: "Spark Stormweaver".to_string(),
            preset: "dps".to_string(),
            ..Default::default()
        });
        assert_eq!(
            multi.set_guide_source("https://pobb.in/spark", None, Some("Spark Stormweaver")),
            "Spark Stormweaver"
        );
        assert_eq!(
            multi.profile_for_build("Spark Stormweaver").guide_source.as_deref(),
            Some("https://pobb.in/spark")
        );
        assert!(multi.profile_for_build("The Wall").guide_source.is_none());

        // 6b. Active unrelated build with 1 named [[profiles]] entry MUST update default_profile, NOT clobber the unrelated profile!
        let mut single_prof = AppConfig::default();
        single_prof.profiles.push(BuildProfile {
            build_match: "The Wall".to_string(),
            preset: "tank".to_string(),
            guide_source: Some("https://maxroll.gg/wall".to_string()),
            ..Default::default()
        });
        assert_eq!(
            single_prof.set_guide_source(
                "https://pobb.in/spark",
                None,
                Some("Spark Stormweaver")
            ),
            "*"
        );
        assert_eq!(
            single_prof.profile_for_build("The Wall").guide_source.as_deref(),
            Some("https://maxroll.gg/wall")
        );
        assert_eq!(
            single_prof
                .profile_for_build("Spark Stormweaver")
                .guide_source
                .as_deref(),
            Some("https://pobb.in/spark")
        );

        // 7. Corrupt config.toml is never overwritten by guide/stage/preset persistence helpers.
        let bad = "this is [not valid toml ===\n";
        fs::write(&tmp, bad).unwrap();
        assert!(AppConfig::persist_guide_source(Some("https://pobb.in/x"), None, None).is_err());
        assert!(AppConfig::persist_guide_stage("The Wall", Some(0)).is_err());
        assert!(AppConfig::persist_preset("The Wall", "dps").is_err());
        assert_eq!(fs::read_to_string(&tmp).unwrap(), bad);

        // 8. persist_guide_stage & persist_preset keep `default_profile` and `"*"` wildcard in sync!
        let mut wildcard_cfg = AppConfig::default();
        wildcard_cfg.profiles.push(BuildProfile {
            build_match: "*".to_string(),
            preset: "balanced".to_string(),
            guide_stage: None,
            ..Default::default()
        });
        wildcard_cfg.save().unwrap();
        assert!(AppConfig::persist_guide_stage("AnyBuild", Some(3)).unwrap());
        assert!(AppConfig::persist_preset("AnyBuild", "tank").unwrap());
        let (rw, _) = AppConfig::try_load().unwrap();
        assert_eq!(rw.default_profile.guide_stage, Some(3));
        assert_eq!(rw.profiles[0].guide_stage, Some(3));
        assert_eq!(rw.default_profile.preset, "tank");
        assert_eq!(rw.profiles[0].preset, "tank");
    }

    #[test]
    fn resolve_client_log_does_not_hijack_to_steam_when_explicit_path_missing() {
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let _lock = test_env_lock();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "poe2_overlay_client_log_no_hijack_{}_{}",
            std::process::id(),
            seq
        ));
        let _guard = TempDirGuard(root.clone());
        let steam_log =
            root.join(".local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt");
        fs::create_dir_all(steam_log.parent().unwrap()).unwrap();
        fs::write(&steam_log, "steam\n").unwrap();
        let _g_home = EnvVarGuard::set("HOME", &root);

        let mut cfg = AppConfig::default();
        // Without explicit path, Steam auto-discovery finds steam_log.
        assert_eq!(cfg.resolve_client_log(), Some(steam_log.clone()));

        // With explicit non-existent path, MUST return None (no Steam hijack!).
        cfg.sync.client_log_path = Some(root.join("missing/Client.txt").to_string_lossy().into());
        assert_eq!(cfg.resolve_client_log(), None);

        // With explicit directory (not a file), MUST return None.
        cfg.sync.client_log_path = Some(root.to_string_lossy().into());
        assert_eq!(cfg.resolve_client_log(), None);
    }

    #[test]
    fn legacy_cairo_renderer_migrates_once_while_v1_opt_in_persists() {
        let _lock = test_env_lock();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_renderer_mig_{}_{}.toml",
            std::process::id(),
            seq
        ));
        struct RemoveFileGuard(PathBuf);
        impl Drop for RemoveFileGuard {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
                let mut lock_name = self.0.file_name().unwrap_or_default().to_os_string();
                lock_name.push(".lock");
                let _ = fs::remove_file(self.0.with_file_name(lock_name));
            }
        }
        let _rm = RemoveFileGuard(tmp.clone());
        let _g_cfg = EnvVarGuard::set("POE2_OVERLAY_CONFIG", &tmp);

        // 1. Pre-migration file (no `config_version`, auto-saved `renderer = "cairo"`) migrates to `"auto"`
        fs::write(&tmp, "[ui]\ntheme = \"poe2\"\nrenderer = \"cairo\"\n").unwrap();
        let (cfg, _) = AppConfig::load_or_create();
        assert_eq!(cfg.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(cfg.ui.renderer, "auto");
        assert_eq!(cfg.ui.gsk_renderer_override(), None);
        // Verify migrated version was persisted to disk.
        let disk = fs::read_to_string(&tmp).unwrap();
        assert!(disk.contains("config_version = 1"));
        assert!(disk.contains("renderer = \"auto\""));

        // 2. Explicit user opt-in to `renderer = "cairo"` with `config_version = 1` is preserved forever!
        fs::write(
            &tmp,
            "config_version = 1\n[ui]\ntheme = \"poe2\"\nrenderer = \"cairo\"\n",
        )
        .unwrap();
        let (cfg_opt_in, _) = AppConfig::load_or_create();
        assert_eq!(cfg_opt_in.config_version, 1);
        assert_eq!(cfg_opt_in.ui.renderer, "cairo");
        assert_eq!(cfg_opt_in.ui.gsk_renderer_override(), Some("cairo"));

        // 3. `opengl` alias normalizes to `gl`.
        let ui_gl = UiConfig {
            renderer: "OpenGL".to_string(),
            ..Default::default()
        };
        assert_eq!(ui_gl.normalized_renderer(), "gl");
        assert_eq!(ui_gl.gsk_renderer_override(), Some("gl"));
    }
}
