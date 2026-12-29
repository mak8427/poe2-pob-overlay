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
    let tmp = env::temp_dir().join(format!("poe2_overlay_test_cfg_{}.toml", std::process::id()));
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

    let seq = crate::platform::next_unique_id();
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
        assert_eq!(
            expand_tilde("~"),
            PathBuf::from("/tmp/poe2_tilde_test_home")
        );
        assert_eq!(
            expand_tilde("~/"),
            PathBuf::from("/tmp/poe2_tilde_test_home")
        );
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
    let seq = crate::platform::next_unique_id();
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
    let seq = crate::platform::next_unique_id();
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
    let seq = crate::platform::next_unique_id();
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
    let seq = crate::platform::next_unique_id();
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
    let label =
        AppConfig::persist_guide_source(Some("https://pobb.in/newguide"), None, Some("The Wall"))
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
    let cleared_label = AppConfig::persist_guide_source(None, None, Some("The Wall")).unwrap();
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
        multi
            .profile_for_build("Spark Stormweaver")
            .guide_source
            .as_deref(),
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
        single_prof.set_guide_source("https://pobb.in/spark", None, Some("Spark Stormweaver")),
        "*"
    );
    assert_eq!(
        single_prof
            .profile_for_build("The Wall")
            .guide_source
            .as_deref(),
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
    let seq = crate::platform::next_unique_id();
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
    let seq = crate::platform::next_unique_id();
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

#[test]
fn config_error_typed_variants_and_sources() {
    use std::error::Error as _;

    let _lock = test_env_lock();
    let missing =
        std::env::temp_dir().join(format!("poe2_cfg_nonexistent_{}.toml", std::process::id()));
    let _ = fs::remove_file(&missing);
    let _g_cfg = EnvVarGuard::set("POE2_OVERLAY_CONFIG", &missing);

    let err = AppConfig::try_load().unwrap_err();
    assert!(matches!(err, ConfigError::NotFound(ref p) if p == &missing));
    assert!(err.source().is_none());
    assert!(err.to_string().contains("not found"));

    let inv = AppConfig::persist_ui_anchor("center").unwrap_err();
    assert!(matches!(inv, ConfigError::Invalid { .. }));
    assert!(inv.to_string().contains("invalid anchor"));
    assert!(inv.source().is_none());

    let parse_err = ConfigError::Parse {
        path: missing,
        source: toml::from_str::<AppConfig>("not valid = [toml").unwrap_err(),
    };
    assert!(parse_err.source().is_some());
}
