use super::*;
use crate::bridge::spawn_stdin_writer;
use crate::craft_export::{
    atomic_write_craft_cache, is_valid_craft_pool_bytes, parse_mod_removal_deltas,
    pob_craft_pool_hash,
};
use crate::guide::{FetchedGuide, ParsedGuideStage, cache_parsed_guide_in};
use poe2_core::types::{ItemRarity, SlotDecision, SlotEvaluation, StatDeltas, UpgradeTierCode};
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::time::Duration;

pub(crate) fn unique_test_dir(prefix: &str) -> PathBuf {
    let seq = poe2_core::platform::next_unique_id();
    let dir = std::env::temp_dir().join(format!(
        "poe2-overlay-{prefix}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

pub(crate) fn make_stub_engine(loaded_path: Option<PathBuf>, builds_dir: PathBuf) -> PobEngine {
    let (tx, _rx) = mpsc::channel();
    PobEngine {
        config: AppConfig::default(),
        config_path: PathBuf::from("/nonexistent/config.toml"),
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
    let test_src = format!("https://pobb.in/test-stale-fallback-{}", std::process::id());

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
    cache_parsed_guide_in(&sandbox_cache, &test_src, &cached_guide);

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
    let broken_pob_code =
        "eNrtBrokenNotValidZlibPayloadAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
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
    assert!(
        primary
            .matched_keystones
            .iter()
            .any(|k| k == "Giant's Blood")
    );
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
    let pill =
        tiering::format_axis_focus_pill(res.slots[0].tier_report.as_ref().unwrap(), Some(focus));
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
    let err_demand = err_res
        .item_demand
        .as_ref()
        .expect("demand attached on error fallback");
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
    assert_eq!(
        rep.primary.as_ref().unwrap().id,
        "eviscerate_master_at_arms"
    );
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
        sim_eval.decision,
        SlotDecision::Unusable,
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
    assert!(
        res.slots[0]
            .advice
            .iter()
            .any(|t| t.contains("Campaign Life"))
    );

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
        res.slots[0]
            .advice
            .iter()
            .any(|t| t.contains("Endgame CI ES")),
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
    assert_ne!(
        h1, h2,
        "craft pool hash must change when Essence.lua changes"
    );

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
        assert_eq!(
            eng.compare_cache.get(cached_item).map(|(t, _)| *t),
            Some(tick_before)
        );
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
            None,
            &profile,
            &weights,
            None,
            &xml_path.to_string_lossy(),
            "ReadonlyBuild",
            false,
            1.0,
            false,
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
    let got_econ = eng
        .breakage_economy_snapshot()
        .expect("shared economy returned");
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
    assert!(
        stored.base_stats.is_empty(),
        "cached entry must strip base_stats"
    );
    assert!(stored.archetype_report.is_none());
    assert!(stored.guide_progress.is_none());
    let ns = &stored.slots[0].new_stats;
    assert!(
        !ns.contains_key("Life"),
        "non-essential new_stats key must be trimmed"
    );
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
    assert_eq!(
        res.item_meta.req_str, 112,
        "reduced Str req must not be clobbered to 160"
    );
    assert_eq!(
        res.item_meta.req_dex, 0,
        "Jarngreipr converted Dex req must stay 0"
    );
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
    assert_eq!(
        from_cache.slots[0].new_stats.get("TotalEHP"),
        Some(&20000.0)
    );
    assert_eq!(from_cache.slots[0].new_stats.get("Str"), Some(&130.0));

    // Direct reevaluate on a still-trimmed comparison also rehydrates and keeps reqs un-clobbered
    let mut trimmed_direct = (*eng.compare_cache.get(axe_text).unwrap().1).clone();
    trimmed_direct.base_stats = eng.last_base_stats.clone();
    eng.reevaluate_comparison_for_stage(&mut trimmed_direct);
    assert_eq!(
        trimmed_direct.slots[0].new_stats.get("TotalEHP"),
        Some(&20000.0)
    );
    assert_ne!(trimmed_direct.slots[0].decision, SlotDecision::Unusable);

    // R07-02: clear_compare_cache wipes cache_stamp and last_active_comparison
    eng.last_active_comparison = Some((axe_text.to_string(), Arc::new(res.clone())));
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
    assert_ne!(
        h_a, h_b,
        "modifying Data/Bases/spear.lua must invalidate hash"
    );
    fs::create_dir_all(pob_root.join("TreeData/1_1")).unwrap();
    fs::write(pob_root.join("TreeData/1_1/tree.lua"), "-- newest").unwrap();
    let h_c = pob_craft_pool_hash(&pob_root);
    assert_ne!(
        h_b, h_c,
        "adding newer TreeData/1_1/tree.lua must invalidate hash"
    );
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

        assert!(
            eng.export_craft_pool_rpc_only_bytes_in(&cache_root)
                .is_err()
        );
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

#[test]
fn set_shared_economy_clears_compare_cache_only_when_league_or_arc_changes() {
    let mut eng = make_stub_engine(
        Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
        PathBuf::from("/nonexistent/builds"),
    );
    let xml_path = PathBuf::from("/tmp/fake-pob-builds/The Wall.xml");
    let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(12345);
    eng.loaded_mtime = Some(mtime);

    let dummy_res = ComparisonResult {
        ok: true,
        build_name: "The Wall".to_string(),
        ..Default::default()
    };
    eng.cache_insert(&xml_path, mtime, "item-a".to_string(), &dummy_res);
    assert_eq!(eng.compare_cache.len(), 1);

    let snap1 = Arc::new(poe2_price::economy::EconomySnapshot::default());
    eng.set_shared_economy("Dawn".to_string(), Arc::clone(&snap1));
    assert!(
        eng.compare_cache.is_empty(),
        "first set_shared_economy must clear compare_cache"
    );

    // Re-insert and set identical league + same Arc pointer -> cache preserved
    eng.cache_insert(&xml_path, mtime, "item-a".to_string(), &dummy_res);
    eng.set_shared_economy("dawn".to_string(), Arc::clone(&snap1));
    assert_eq!(
        eng.compare_cache.len(),
        1,
        "identical league + Arc pointer must preserve compare_cache"
    );

    // Different Arc pointer (even with same league) -> cache cleared
    let snap2 = Arc::new(poe2_price::economy::EconomySnapshot::default());
    eng.set_shared_economy("Dawn".to_string(), Arc::clone(&snap2));
    assert!(
        eng.compare_cache.is_empty(),
        "new EconomySnapshot Arc must clear compare_cache"
    );

    // Different league with same Arc pointer -> cache cleared
    eng.cache_insert(&xml_path, mtime, "item-a".to_string(), &dummy_res);
    eng.set_shared_economy("Standard".to_string(), Arc::clone(&snap2));
    assert!(
        eng.compare_cache.is_empty(),
        "league change must clear compare_cache"
    );
}

#[test]
fn apply_reloaded_config_preserves_cache_on_ui_or_price_only_changes_and_reeval_updates_profile() {
    let mut eng = make_stub_engine(
        Some(PathBuf::from("/tmp/fake-pob-builds/The Wall.xml")),
        PathBuf::from("/nonexistent/builds"),
    );
    let xml_path = PathBuf::from("/tmp/fake-pob-builds/The Wall.xml");
    let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(20000);
    eng.loaded_mtime = Some(mtime);

    let mut res = ComparisonResult {
        ok: true,
        build_name: "The Wall".to_string(),
        profile_name: "old-profile".to_string(),
        preset_name: "balanced".to_string(),
        pinned_stats: vec!["armour".to_string()],
        ..Default::default()
    };
    eng.cache_insert(&xml_path, mtime, "item-ui".to_string(), &res);
    assert_eq!(eng.compare_cache.len(), 1);

    // UI + non-league Price only change must preserve compare_cache
    let mut ui_price_cfg = eng.config.clone();
    ui_price_cfg.ui.theme = "poe2".to_string();
    ui_price_cfg.ui.scale = 1.25;
    ui_price_cfg.price.sell_strictness = "strict".to_string();
    eng.apply_reloaded_config(ui_price_cfg, None);
    assert_eq!(
        eng.compare_cache.len(),
        1,
        "UI/price-only config reload must NOT clear compare_cache"
    );

    // Changing `[price] league` MUST clear compare_cache (affects breakage economy snapshot)
    let mut league_cfg = eng.config.clone();
    league_cfg.price.league = Some("Standard".to_string());
    eng.apply_reloaded_config(league_cfg, None);
    assert!(
        eng.compare_cache.is_empty(),
        "[price] league change must clear compare_cache"
    );

    // Re-insert so we also test profile preset change invalidation
    eng.cache_insert(&xml_path, mtime, "item-ui".to_string(), &res);
    assert_eq!(eng.compare_cache.len(), 1);

    // Profile preset change MUST clear compare_cache and update reevaluate_comparison_for_stage
    let mut prof_cfg = eng.config.clone();
    prof_cfg.default_profile.preset = "tank".to_string();
    prof_cfg.default_profile.pinned_stats = vec!["block".to_string(), "es".to_string()];
    eng.apply_reloaded_config(prof_cfg, None);
    assert!(
        eng.compare_cache.is_empty(),
        "profile change must clear compare_cache"
    );

    eng.reevaluate_comparison_for_stage(&mut res);
    assert_eq!(res.profile_name, "*");
    assert_eq!(res.preset_name, "tank");
    assert_eq!(res.pinned_stats, vec!["block", "es"]);
}

#[test]
fn weapon_swap_two_hand_unequips_matching_swap_offhand_and_sealed_start_bridge_fails_fast() {
    let mut eng = make_stub_engine(
        Some(PathBuf::from("/tmp/fake-pob-builds/SwapBuild.xml")),
        PathBuf::from("/nonexistent/builds"),
    );
    eng.equipped_items.insert(
        "Weapon 2 Swap".to_string(),
        ("Aegis Aurora".to_string(), "Shield".to_string()),
    );
    let profile = eng.active_profile();
    let weights = profile.effective_weights();
    let raw = json!({
        "itemName": "Doom Sledge",
        "baseName": "Cultist Greathammer",
        "itemType": "Two Handed Mace",
        "rarity": "Rare",
        "comparisons": [{
            "slot": "Weapon 1 Swap",
            "equippedItemName": "Old Mace",
            "newStats": { "TotalDPS": 5000.0, "TotalEHP": 12000.0 }
        }]
    });
    let res = eng
        .build_comparison_from_raw(
            "Item Class: Two Hand Maces\nRarity: Rare\nDoom Sledge\nCultist Greathammer\n",
            &raw,
            None,
            &profile,
            &weights,
            None,
            "/tmp/fake-pob-builds/SwapBuild.xml",
            "SwapBuild",
            false,
            1.0,
        )
        .expect("Weapon 1 Swap comparison succeeds");
    assert_eq!(
        res.slots[0].unequips_offhand.as_deref(),
        Some("Aegis Aurora")
    );

    // R2-1a: sealed BridgeKiller makes start_bridge() fail fast with BridgeError::Shutdown
    eng.bridge_killer.shutdown_and_kill();
    let err = eng
        .start_bridge()
        .expect_err("start_bridge on sealed killer must fail");
    assert!(matches!(err, BridgeError::Shutdown));
}

#[cfg(unix)]
#[test]
fn r9_1_compare_rereads_build_and_profile_after_rpc_recovery() {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = unique_test_dir("r9-1-recovery");
    let builds_dir = tmp_dir.join("builds");
    fs::create_dir_all(&builds_dir).unwrap();
    let build_a = builds_dir.join("BuildA.xml");
    let build_b = builds_dir.join("BuildB.xml");
    fs::write(
        &build_a,
        "<PathOfBuilding2><Build level=\"50\"/></PathOfBuilding2>",
    )
    .unwrap();
    // Make BuildB strictly newer than BuildA so recovery's ensure_build_fresh picks BuildB!
    std::thread::sleep(Duration::from_millis(20));
    fs::write(
        &build_b,
        "<PathOfBuilding2><Build level=\"92\"/></PathOfBuilding2>",
    )
    .unwrap();

    // Fake luajit script: handles load_build_xml, get_build_snapshot, build_profile_metrics, compare_item_raw
    let fake_lua = tmp_dir.join("fake_luajit.sh");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  method=$(printf '%s\n' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  case "$method" in
    load_build_xml)
      printf '{"id":%s,"result":{"ok":true}}\n' "$id"
      ;;
    get_build_snapshot)
      printf '{"id":%s,"result":{"character":{"level":92,"className":"Witch"},"baseStats":{"TotalDPS":10000,"TotalEHP":20000,"Life":3000}}}\n' "$id"
      ;;
    build_profile_metrics)
      printf '{"id":%s,"result":{}}\n' "$id"
      ;;
    compare_item_raw)
      printf '{"id":%s,"result":{"ok":true,"itemName":"Test Ring","baseName":"Iron Ring","itemType":"Ring","rarity":"Rare","comparisons":[{"slot":"Ring 1","equippedItemName":"Old","newStats":{"TotalDPS":12000,"TotalEHP":21000,"Life":3100}}]}}\n' "$id"
      ;;
    *)
      printf '{"id":%s,"result":{"ok":true}}\n' "$id"
      ;;
  esac
done
"#;
    fs::write(&fake_lua, script).unwrap();
    let mut perms = fs::metadata(&fake_lua).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_lua, perms).unwrap();
    let fake_bridge = tmp_dir.join("bridge.lua");
    fs::write(&fake_bridge, "-- stub").unwrap();

    let mut eng = make_stub_engine(Some(build_a.clone()), builds_dir.clone());
    eng.pob_dir = tmp_dir.clone();
    eng.bridge_lua = fake_bridge;
    eng.luajit = fake_lua.to_string_lossy().to_string();
    eng.loaded_mtime = fs::metadata(&build_a).ok().and_then(|m| m.modified().ok());
    // Set watched_build_dirs to stale-bypass initial ensure_build_fresh_in_place, so initial
    // state looks like BuildA, while child=None forces rpc() recovery to call ensure_build_fresh()
    // and load BuildB!
    eng.watched_build_dirs = vec![(
        builds_dir.clone(),
        fs::metadata(&builds_dir)
            .ok()
            .and_then(|m| m.modified().ok()),
    )];
    eng.last_dir_scan = Some(Instant::now());

    // Configure distinct profile for BuildB so we verify profile/preset were re-read AFTER rpc()!
    eng.config.profiles.push(BuildProfile {
        build_match: "BuildB".to_string(),
        preset: "dps".to_string(),
        ..Default::default()
    });

    // Force recovery inside rpc(): child is None -> rpc_raw returns RestartRequired ->
    // rpc() runs start_bridge() + ensure_build_fresh() (which loads BuildB!) + retries compare_item_raw!
    let item =
        "Item Class: Rings\nRarity: Rare\nTest Ring\nIron Ring\n--------\n+50 to maximum Life\n";
    let res = eng.compare(item);
    assert!(
        res.ok,
        "compare must succeed after recovery: {:?}",
        res.error
    );
    assert_eq!(
        res.build_name, "BuildB",
        "R9-1: build_name must reflect BuildB loaded during rpc() recovery"
    );
    assert_eq!(
        res.preset_name, "dps",
        "R9-1: preset_name must reflect BuildB's profile re-read after rpc() recovery"
    );
    assert_eq!(
        eng.loaded_path.as_deref(),
        Some(build_b.as_path()),
        "loaded_path must be BuildB"
    );
    let b_mtime = fs::metadata(&build_b).unwrap().modified().unwrap();
    assert!(
        eng.cache_stamp_matches(&build_b, b_mtime),
        "R9-1: compare_cache stamp must match BuildB's (path, mtime)"
    );

    eng.kill_bridge();
    let _ = fs::remove_dir_all(&tmp_dir);
}
