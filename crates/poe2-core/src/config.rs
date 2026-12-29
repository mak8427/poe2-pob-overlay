use crate::platform::{FileLock, atomic_write_file};
use crate::text::contains_ascii_ci;
use serde::{Deserialize, Serialize};
use std::env;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Structured error type for `config.toml` loading, parsing, validation, and atomic persistence.
#[derive(Debug)]
pub enum ConfigError {
    NotFound(PathBuf),
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    Serialize(toml::ser::Error),
    Invalid {
        detail: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "config file not found: {}", path.display()),
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to access config file {}: {source}",
                    path.display()
                )
            }
            Self::Parse { path, source } => {
                write!(
                    f,
                    "failed to parse config file {}: {source}",
                    path.display()
                )
            }
            Self::Serialize(source) => write!(f, "failed to serialize config: {source}"),
            Self::Invalid { detail } => f.write_str(detail),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            Self::Serialize(source) => Some(source),
            Self::NotFound(_) | Self::Invalid { .. } => None,
        }
    }
}

impl From<toml::ser::Error> for ConfigError {
    fn from(source: toml::ser::Error) -> Self {
        Self::Serialize(source)
    }
}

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
    pub fn with_file_lock<T>(f: impl FnOnce() -> T) -> T {
        let _lock = FileLock::acquire(&config_path()).ok();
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

    fn try_load_raw() -> Result<(Self, Option<SystemTime>), ConfigError> {
        let path = config_path();
        let mut file = fs::File::open(&path).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                ConfigError::NotFound(path.clone())
            } else {
                ConfigError::Io {
                    path: path.clone(),
                    source,
                }
            }
        })?;
        let meta = file.metadata().ok();
        let cap = meta.as_ref().map_or(0, |m| m.len().min(1_048_576) as usize);
        let mt = meta.and_then(|m| m.modified().ok());
        let mut raw = String::with_capacity(cap);
        file.read_to_string(&mut raw)
            .map_err(|source| ConfigError::Io {
                path: path.clone(),
                source,
            })?;
        let cfg = toml::from_str::<AppConfig>(&raw)
            .map_err(|source| ConfigError::Parse { path, source })?;
        Ok((cfg, mt))
    }

    /// Strict loader that never overwrites an existing config file on read/parse error.
    pub fn try_load() -> Result<(Self, Option<SystemTime>), ConfigError> {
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
            Err(ConfigError::NotFound(_)) => {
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

    pub fn save(&self) -> Result<(), ConfigError> {
        let path = config_path();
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
        let mut full = String::with_capacity(header.len() + body.len());
        full.push_str(header);
        full.push_str(&body);
        atomic_write_file(&path, full.as_bytes())
            .map_err(|source| ConfigError::Io { path, source })?;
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
    ) -> Result<bool, ConfigError> {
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
    ) -> Result<(), ConfigError> {
        Self::with_file_lock(|| {
            let (mut cfg, existed) = match Self::try_load() {
                Ok((cfg, _)) => (cfg, true),
                Err(ConfigError::NotFound(_)) => (self.clone(), false),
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
    pub fn persist_ui_position(x: i32, y: i32) -> Result<bool, ConfigError> {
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
    pub fn persist_ui_scale(scale: f64) -> Result<bool, ConfigError> {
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
    pub fn persist_ui_anchor(anchor: &str) -> Result<bool, ConfigError> {
        let norm = anchor.trim();
        if !matches!(
            norm,
            "top-right" | "top-left" | "bottom-right" | "bottom-left"
        ) {
            return Err(ConfigError::Invalid {
                detail: format!("invalid anchor '{anchor}'"),
            });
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

    fn load_for_atomic_persist() -> Result<(Self, bool), ConfigError> {
        match Self::try_load() {
            Ok((cfg, _)) => Ok((cfg, true)),
            Err(ConfigError::NotFound(_)) => Ok((Self::default(), false)),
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
                if best_sub.is_none_or(|(len, _)| m.len() > len) && contains_ascii_ci(build_name, m)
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
    ) -> Result<String, ConfigError> {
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
    pub fn persist_guide_stage(
        build_name: &str,
        stage: Option<usize>,
    ) -> Result<bool, ConfigError> {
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
    pub fn persist_preset(build_name: &str, preset: &str) -> Result<bool, ConfigError> {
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
        if let Some(v) = self
            .paths
            .pob_install_dir
            .as_deref()
            .filter(|s| !s.is_empty())
        {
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
        if let Some(v) = self
            .paths
            .pob_builds_dir
            .as_deref()
            .filter(|s| !s.is_empty())
        {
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
        if let Some(v) = self
            .paths
            .pob_settings_xml
            .as_deref()
            .filter(|s| !s.is_empty())
        {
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
    if let Some(found) = check_file(PathBuf::from(
        "/usr/share/poe2-pob-overlay/lua/pob_bridge.lua",
    )) {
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
mod tests;
