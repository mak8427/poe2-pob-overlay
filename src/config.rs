use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
        match preset.to_lowercase().as_str() {
            "tank" | "hc" | "hardcore" => Self {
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
            },
            "dps" | "boss" | "glass" => Self {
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
            },
            "speed" | "mapper" | "rf" => Self {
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
            },
            _ => Self {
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
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// "poe2" (alias "poe-gold"), "noctalia", "obsidian"
    pub theme: String,
    /// "top-right", "top-left", "bottom-right", "bottom-left"
    pub anchor: String,
    pub margin_x: i32,
    pub margin_y: i32,
    pub width: i32,
    pub auto_hide_ms: u32,
    pub compact_default: bool,
    pub opacity: f64,
    /// Optional Wayland output connector name (e.g. "DP-1") to pin overlay to
    #[serde(default)]
    pub monitor: Option<String>,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "noctalia".to_string(),
            anchor: "top-right".to_string(),
            margin_x: 18,
            margin_y: 42,
            width: 510,
            auto_hide_ms: 14_000,
            compact_default: false,
            opacity: 0.96,
            monitor: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    pub auto_sync: bool,
    pub sync_on_startup: bool,
    pub cooldown_secs: u64,
    pub zone_settle_ms: u64,
    pub client_log_path: Option<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            auto_sync: true,
            sync_on_startup: true,
            cooldown_secs: 20,
            zone_settle_ms: 2500,
            client_log_path: None,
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
    /// e.g. ["shield_armour", "block", "ele_armour", "spirit", "light_radius", "es", "crit", "leech", "rarity"]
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
}

impl Default for PriceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_price_rares: true,
            rare_debounce_ms: 900,
            default_min_roll_ratio: 0.75,
            instant_only_default: false,
            same_base_default: false,
            match_corrupted_default: false,
            league: None,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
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

pub fn home_dir() -> PathBuf {
    env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = env::var("POE2_OVERLAY_CONFIG") {
        return PathBuf::from(p);
    }
    let base = env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join(".config"));
    base.join("poe2-pob-overlay/config.toml")
}

pub fn cache_dir() -> PathBuf {
    let base = env::var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join(".cache"));
    base.join("poe2-pob-overlay")
}

pub fn state_dir() -> PathBuf {
    let base = env::var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join(".local/share"));
    base.join("pob-compare")
}

impl AppConfig {
    /// Strict loader that never overwrites an existing config file on read/parse error.
    pub fn try_load() -> Result<(Self, Option<SystemTime>)> {
        let path = config_path();
        let raw = fs::read_to_string(&path)?;
        let cfg = toml::from_str::<AppConfig>(&raw)?;
        let mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
        Ok((cfg, mt))
    }

    pub fn load_or_create() -> (Self, Option<SystemTime>) {
        let path = config_path();
        if path.exists() {
            match Self::try_load() {
                Ok(res) => return res,
                Err(e) => {
                    // Never overwrite an existing user config file on syntax error or mid-edit read!
                    eprintln!(
                        "Warning: failed to parse {:?} ({e}); using defaults in memory without overwriting file",
                        path
                    );
                    let mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
                    return (Self::default(), mt);
                }
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        let mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
        (cfg, mt)
    }

    pub fn save(&self) -> Result<()> {
        let path = config_path();
        if let Some(parent) = path.parent() {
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
# Themes:  \"poe2\" (alias \"poe-gold\"), \"noctalia\", \"obsidian\"\n\n";
        let tmp_name = format!(
            ".{}.tmp.{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("config.toml"),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, format!("{header}{body}"))?;
        fs::rename(&tmp_path, &path)?;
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
        let (mut cfg, existed) = match Self::try_load() {
            Ok((cfg, _)) => (cfg, true),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|ioe| ioe.kind() == std::io::ErrorKind::NotFound) =>
            {
                (Self::default(), false)
            }
            Err(e) => return Err(e),
        };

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
    }

    pub fn profile_for_build(&self, build_name: &str) -> BuildProfile {
        let low = build_name.to_lowercase();
        // 1. Exact case-insensitive match (excluding "*")
        for p in &self.profiles {
            let m = p.build_match.to_lowercase();
            if !m.is_empty() && m != "*" && m == low {
                return p.clone();
            }
        }
        // 2. Longest substring match (so "warrior_shield_wall" beats "warrior")
        let mut best_sub: Option<(usize, &BuildProfile)> = None;
        for p in &self.profiles {
            let m = p.build_match.to_lowercase();
            if !m.is_empty()
                && m != "*"
                && low.contains(&m)
                && best_sub.is_none_or(|(len, _)| m.len() > len)
            {
                best_sub = Some((m.len(), p));
            }
        }
        if let Some((_, p)) = best_sub {
            return p.clone();
        }
        // 3. Explicit "*" profile
        for p in &self.profiles {
            if p.build_match == "*" {
                return p.clone();
            }
        }
        self.default_profile.clone()
    }

    pub fn resolve_pob_dir(&self) -> PathBuf {
        if let Ok(v) = env::var("POB_MCP_INSTALL_DIR") {
            return PathBuf::from(v);
        }
        if let Some(v) = &self.paths.pob_install_dir {
            return PathBuf::from(v);
        }
        let home = home_dir();
        let candidates = [
            home.join(".local/share/RustyPathOfBuilding2"),
            home.join(".local/share/PathOfBuilding2"),
            home.join(".local/share/Path of Building (PoE2)"),
            home.join(".var/app/community.pathofbuilding.PathOfBuilding2/data/RustyPathOfBuilding2"),
        ];
        for c in candidates {
            if c.is_dir() {
                return c;
            }
        }
        home.join(".local/share/RustyPathOfBuilding2")
    }

    pub fn resolve_builds_dir(&self) -> PathBuf {
        if let Ok(v) = env::var("POB_MCP_BUILDS_DIR") {
            return PathBuf::from(v);
        }
        if let Some(v) = &self.paths.pob_builds_dir {
            return PathBuf::from(v);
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
        if let Some(v) = &self.paths.pob_settings_xml {
            return PathBuf::from(v);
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
        if let Ok(v) = env::var("POB_BRIDGE_LUA") {
            return PathBuf::from(v);
        }
        if let Some(v) = &self.paths.bridge_lua {
            return PathBuf::from(v);
        }
        let data_base = env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home_dir().join(".local/share"));
        let candidates = [
            data_base.join("poe2-pob-overlay/lua/pob_bridge.lua"),
            home_dir().join(".local/share/poe2-pob-overlay/lua/pob_bridge.lua"),
            PathBuf::from("lua/pob_bridge.lua"),
            home_dir().join(".local/share/pob-mcp/lua/pob_bridge.lua"),
        ];
        for c in &candidates {
            if c.exists() {
                return c.clone();
            }
        }
        candidates[0].clone()
    }

    pub fn resolve_luajit(&self) -> String {
        if let Ok(v) = env::var("POB_MCP_LUAJIT") {
            return v;
        }
        if let Some(v) = &self.paths.luajit {
            return v.clone();
        }
        for c in ["/usr/bin/luajit", "/usr/local/bin/luajit", "luajit"] {
            if Path::new(c).exists() || c == "luajit" {
                return c.to_string();
            }
        }
        "luajit".to_string()
    }

    pub fn resolve_zlib(&self) -> String {
        if let Ok(v) = env::var("POB_MCP_ZLIB_PATH") {
            return v;
        }
        if let Some(v) = &self.paths.zlib_path {
            return v.clone();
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
        if let Some(v) = &self.sync.client_log_path {
            let p = PathBuf::from(v);
            if p.exists() {
                return Some(p);
            }
        }
        let home = home_dir();
        let candidates = [
            home.join(".local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"),
            home.join(".steam/steam/steamapps/common/Path of Exile 2/logs/Client.txt"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"),
        ];
        candidates.into_iter().find(|c| c.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct ConfigEnvGuard {
        path: PathBuf,
    }

    impl ConfigEnvGuard {
        fn new(path: PathBuf) -> Self {
            // SAFETY: serialized by ENV_LOCK across all tests in this module.
            unsafe {
                env::set_var("POE2_OVERLAY_CONFIG", &path);
            }
            Self { path }
        }
    }

    impl Drop for ConfigEnvGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
            // SAFETY: serialized by ENV_LOCK across all tests in this module.
            unsafe {
                env::remove_var("POE2_OVERLAY_CONFIG");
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
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = env::temp_dir().join(format!(
            "poe2_overlay_test_cfg_{}.toml",
            std::process::id()
        ));
        let bad = "this is [not valid toml ===\n";
        fs::write(&tmp, bad).unwrap();
        let _env = ConfigEnvGuard::new(tmp.clone());
        let (cfg, _) = AppConfig::load_or_create();
        assert_eq!(cfg.ui.theme, "noctalia");
        let after = fs::read_to_string(&tmp).unwrap();
        assert_eq!(after, bad, "corrupt config.toml must not be overwritten");
    }

    #[test]
    fn price_config_defaults_backcompat_and_persist_round_trip() {
        let def = PriceConfig::default();
        assert!(def.enabled);
        assert!(def.auto_price_rares);
        assert_eq!(def.rare_debounce_ms, 900);
        assert!((def.default_min_roll_ratio - 0.75).abs() < 1e-9);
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
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
}
