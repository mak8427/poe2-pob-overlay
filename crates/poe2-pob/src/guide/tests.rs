use super::affix_humanize::{
    extract_resist_mask, humanize_pob_mod_lower_stack, infer_stage_level_range, merge_ring_affixes,
    normalize_maxroll_slot,
};
use super::http::{http_get_with, parse_curl_dump, resolve_and_validate_redirect};
use super::maxroll::{
    extract_maxroll_planner_id_from_html, extract_maxroll_variant_passives,
    humanize_maxroll_stat_keys, maxroll_stat_value_non_positive, parse_maxroll_planner_json,
};
use super::pob_xml::{extract_pob_xml_item_sets, extract_pob_xml_slot_scope_affixes};
use super::poe2_build::{
    extract_poe2_build_slot_affixes, load_pob_tree_string_ids_from_dir, normalize_poe2_build_slot,
    parse_poe2_build_dir_with_map, strip_numbered_prefix,
};
use super::progress::{is_gem_equipped, item_has_affix_preparsed};
use super::*;
use poe2_core::types::ItemMeta;
use std::borrow::Cow;

fn resolve_pob_site_raw_url(url: &str) -> Option<(String, String)> {
    let parsed = parse_allowed_url(url.trim())?;
    resolve_pob_site_raw_url_parsed(&parsed)
}

fn humanize_maxroll_stat_key(key: &str) -> Option<&'static str> {
    let (arr, len) = humanize_maxroll_stat_keys(key);
    (len > 0).then(|| arr[0])
}

fn humanize_pob_mod_lines(line: &str) -> Vec<&'static str> {
    let l = line.trim();
    if l.is_empty() || l.starts_with('-') || l.starts_with('{') {
        return Vec::new();
    }
    let m = l.to_lowercase();
    let (arr, len) = humanize_pob_mod_lower_stack(&m);
    arr[..len].to_vec()
}

fn extract_pob_xml_slot_affixes(xml: &str) -> HashMap<String, Vec<String>> {
    let (mut sets, active_idx) = extract_pob_xml_item_sets(xml);
    if active_idx < sets.len() {
        sets.swap_remove(active_idx).slot_affixes
    } else {
        HashMap::new()
    }
}

fn item_has_affix(mods: &str, meta: &ItemMeta, target: &str) -> bool {
    let mut pos_buf = String::new();
    let mut resist_union = 0u8;
    for l in mods.lines() {
        let trimmed = l.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_lowercase();
        if !poe2_core::affix::is_downside_mod(&low) {
            resist_union |= extract_resist_mask(&low);
            if !pos_buf.is_empty() {
                pos_buf.push('\n');
            }
            pos_buf.push_str(&low);
        }
    }
    item_has_affix_preparsed(&pos_buf, resist_union, meta, target)
}

#[test]
fn resolve_urls_handles_raw_www_http_and_queries() {
    assert_eq!(
        resolve_pob_site_raw_url("http://www.pobb.in/abc123/?foo=1#bar"),
        Some(("pobb.in".into(), "https://pobb.in/pob/abc123".into()))
    );
    assert_eq!(
        resolve_pob_site_raw_url("https://poe.ninja/poe2/pob/raw/xyz99?t=1"),
        Some((
            "poe.ninja".into(),
            "https://poe.ninja/poe2/pob/raw/xyz99".into()
        ))
    );
    assert_eq!(
        resolve_pob_site_raw_url("https://poe2db.tw/pob/deadbeef/raw#top"),
        Some((
            "poe2db.tw".into(),
            "https://poe2db.tw/pob/deadbeef/raw".into()
        ))
    );
}

#[test]
fn maxroll_html_skips_generic_create_link() {
    let html = r#"<a href="/poe2/planner/create">Create</a><iframe src="https://maxroll.gg/poe2/planner/abc12345"></iframe>"#;
    assert_eq!(
        extract_maxroll_planner_id_from_html(html),
        Some("abc12345".into())
    );
}

#[test]
fn pob_xml_keeps_skill_with_disabled_gem_and_parses_items_and_specs() {
    let xml = r#"
<PathOfBuilding2>
  <Build className="Warrior" ascendClassName="Titan"/>
  <Tree>
<Spec title="Starter" nodes="1,2"/>
<Spec title="Endgame" nodes="1,2,3,4"/>
  </Tree>
  <Skills>
<Skill enabled="true">
  <Gem nameSpec="Shield Wall" enabled="true"/>
  <Gem nameSpec="Disabled Optional Support" enabled="false"/>
  <Gem nameSpec="Brutality" gemId="SupportGemBrutality" enabled="true"/>
</Skill>
<Skill enabled="false">
  <Gem nameSpec="Disabled Skill" enabled="true"/>
</Skill>
  </Skills>
  <Items activeItemSet="1">
<Item id="1">
Rarity: RARE
Wind Stride
Iron Greaves
25% increased Movement Speed
+50 to maximum Life
+30% to Fire Resistance
</Item>
<ItemSet id="1">
  <Slot name="Boots" itemId="1"/>
</ItemSet>
  </Items>
</PathOfBuilding2>"#;
    let g = parse_pob_xml_guide(xml, "test.xml", "PoB XML").unwrap();
    assert_eq!(g.stages.len(), 2);
    assert_eq!(g.stages[0].min_level, 1);
    assert_eq!(g.stages[0].max_level, 21);
    assert_eq!(g.stages[1].min_level, 65);
    assert_eq!(g.stages[1].max_level, 100);
    assert_eq!(g.stages[0].skill_groups.len(), 1);
    assert_eq!(g.stages[0].skill_groups[0].active_id, "Shield Wall");
    assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Brutality"]);
    let boots = g.stages[0].slot_affixes.get("Boots").unwrap();
    assert!(boots.contains(&"Movement Speed".to_string()));
    assert!(boots.contains(&"Maximum Life".to_string()));
    assert!(boots.contains(&"Fire Resistance".to_string()));
}

#[test]
fn gem_matching_avoids_partial_word_and_empty_false_positives() {
    let mut snap = BuildSnapshotLite::default();
    snap.equipped_gem_names_lower
        .insert("raging spirits".into());
    snap.equipped_gem_names_lower.insert("archmage".into());
    snap.equipped_gem_names_lower.insert("brutality".into());

    assert!(!is_gem_equipped(&snap, "", ""));
    assert!(!is_gem_equipped(&snap, "", "Rage Support"));
    assert!(!is_gem_equipped(&snap, "", "Arc"));
    assert!(is_gem_equipped(&snap, "", "Brutality Support"));
}

#[test]
fn pob_xml_respects_active_skill_set() {
    let xml = r#"
<PathOfBuilding2>
  <Build className="Warrior" ascendClassName="Titan"/>
  <Skills activeSkillSet="2">
<SkillSet id="1">
  <Skill enabled="true">
    <Gem nameSpec="Rolling Slam" enabled="true"/>
  </Skill>
</SkillSet>
<SkillSet id="2">
  <Skill enabled="true">
    <Gem nameSpec="Shield Wall" enabled="true"/>
    <Gem nameSpec="Brutality" gemId="SupportGemBrutality" enabled="true"/>
  </Skill>
</SkillSet>
  </Skills>
</PathOfBuilding2>"#;
    let g = parse_pob_xml_guide(xml, "sets.xml", "PoB XML").unwrap();
    assert_eq!(g.stages[0].skill_groups.len(), 1);
    assert_eq!(g.stages[0].skill_groups[0].active_id, "Shield Wall");
    assert_eq!(g.stages[0].skill_groups[0].support_ids, vec!["Brutality"]);
}

#[test]
fn item_has_affix_ignores_negative_and_reduced_mods() {
    let meta = ItemMeta::default();
    assert!(!item_has_affix(
        "-15% to Fire Resistance",
        &meta,
        "Fire Resistance"
    ));
    assert!(!item_has_affix(
        "-15% to Fire Resistance",
        &meta,
        "Elemental Resistances"
    ));
    assert!(!item_has_affix(
        "5% reduced Movement Speed",
        &meta,
        "Movement Speed"
    ));
    assert!(!item_has_affix("10% less Armour", &meta, "Armour"));

    let mixed = "-15% to Fire Resistance\n+30% to Cold Resistance";
    assert!(!item_has_affix(mixed, &meta, "Fire Resistance"));
    assert!(item_has_affix(mixed, &meta, "Cold Resistance"));
    assert!(item_has_affix(mixed, &meta, "Elemental Resistances"));
}

#[test]
fn mobalytics_html_without_build_data_returns_none() {
    let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"title":"Empty Build"}}}</script></html>"#;
    assert!(try_parse_mobalytics_html(html, "https://mobalytics.gg/poe-2/builds/x").is_none());
}

#[test]
fn url_allowlist_blocks_ssrf_userinfo_ips_and_traversal() {
    assert!(parse_allowed_url("https://evil.com/?maxroll.gg/poe2/planner/abc12345").is_none());
    assert!(parse_allowed_url("https://maxroll.gg@evil.com/poe2/planner/abc12345").is_none());
    assert!(parse_allowed_url("https://maxroll.gg.evil.com/poe2/planner/abc12345").is_none());
    assert!(parse_allowed_url("https://127.0.0.1/poe2/planner/abc12345").is_none());
    assert!(parse_allowed_url("https://[::1]/poe2/planner/abc12345").is_none());
    assert!(parse_allowed_url("file:///etc/passwd").is_none());
    assert!(parse_allowed_url("https://maxroll.gg/poe2/planner/../../etc").is_none());
    assert!(parse_allowed_url("https://pobb.in/%2e%2e/secret").is_none());
    assert!(parse_allowed_url("https://pobb.in/abc 123").is_none());
    assert!(resolve_pob_site_raw_url("https://pobb.in/bad.id").is_none());

    assert!(parse_allowed_url("https://www.maxroll.gg/poe2/planner/abc12345").is_some());
    assert!(parse_allowed_url("https://mobalytics.gg/poe-2/builds/test-build").is_some());
}

#[test]
fn local_guide_loader_rejects_special_files() {
    let err = read_local_guide_file(Path::new("/dev/null")).unwrap_err();
    assert!(err.to_string().contains("not a regular file"));
}

#[test]
fn stage_level_range_ignores_patches_acts_and_map_tiers() {
    assert_eq!(infer_stage_level_range("0.2 Endgame", 1, 2), (65, 100));
    assert_eq!(
        infer_stage_level_range("0.3.1 Pinnacle Boss", 1, 2),
        (91, 100)
    );
    assert_eq!(infer_stage_level_range("Act 1", 0, 6), (1, 15));
    assert_eq!(infer_stage_level_range("Act 2", 1, 6), (16, 28));
    assert_eq!(infer_stage_level_range("PoE 2 Act 3", 2, 6), (29, 42));
    assert_eq!(infer_stage_level_range("Act 4", 3, 6), (43, 52));
    assert_eq!(infer_stage_level_range("Act 5", 4, 6), (53, 58));
    assert_eq!(infer_stage_level_range("Act 6 Cruel", 5, 6), (59, 64));
    assert_eq!(infer_stage_level_range("Act 1-3 Campaign", 0, 2), (1, 42));
    assert_eq!(infer_stage_level_range("Early Endgame", 0, 3), (65, 74));
    assert_eq!(infer_stage_level_range("Mid Endgame", 1, 3), (83, 90));
    assert_eq!(infer_stage_level_range("Endgame T1-T15", 1, 2), (65, 100));
    assert_eq!(infer_stage_level_range("Lv 22-35", 0, 3), (22, 35));
    assert_eq!(infer_stage_level_range("Lv. 1 - 20", 0, 3), (1, 20));
    assert_eq!(infer_stage_level_range("Level 1-20", 0, 3), (1, 20));
    assert_eq!(infer_stage_level_range("Level 22 to 65", 1, 3), (22, 65));
    assert_eq!(infer_stage_level_range("0.2 Midgame 20-40", 1, 3), (20, 40));
}

#[test]
fn pob_xml_handles_self_closing_tags_attr_boundaries_entities_and_downsides() {
    let xml = r#"
<PathOfBuilding2>
  <Build className="Witch" ascendClassName="Blood Mage"/>
  <Tree>
<Spec title="Act 1-3 &amp; Bosses" nodes="10,20"/>
  </Tree>
  <Skills activeSkillSet="2">
<SkillSet guid="2" id="1"/>
<SkillSet guid="99" id="2">
  <Skill enabled="true"/>
  <Skill enabled="true">
    <Gem nameSpec="Atziri&apos;s Nova" enabled="true"/>
    <Gem nameSpec="Arcane &amp; Surge" gemId="SupportGemArcaneSurge" enabled="true"/>
  </Skill>
</SkillSet>
  </Skills>
  <Items activeItemSet="2">
<Item guid="99" id="1">
Rarity: RARE
Spirit Crest
Iron Greaves
Armour: 120
Item Level: 75
-15% to Fire Resistance
10% reduced Movement Speed
+65 to maximum Life
+30% to Cold Resistance
</Item>
<ItemSet guid="2" id="1"/>
<ItemSet guid="10" id="2">
  <Slot name="Boots" itemId="1"/>
</ItemSet>
  </Items>
</PathOfBuilding2>"#;
    let g = parse_pob_xml_guide(xml, "hardened.xml", "PoB XML").unwrap();
    assert_eq!(g.stages[0].name, "Act 1-3 & Bosses");
    assert_eq!(g.stages[0].skill_groups.len(), 1);
    assert_eq!(g.stages[0].skill_groups[0].active_id, "Atziri's Nova");
    assert_eq!(
        g.stages[0].skill_groups[0].support_ids,
        vec!["Arcane & Surge"]
    );

    let boots = g.stages[0].slot_affixes.get("Boots").unwrap();
    assert!(
        boots.contains(&"Armour".to_string()),
        "positive base defense property 'Armour: 120' should become an Armour target"
    );
    assert!(boots.contains(&"Maximum Life".to_string()));
    assert!(boots.contains(&"Cold Resistance".to_string()));
    assert!(
        !boots.contains(&"Spirit".to_string()),
        "item name 'Spirit Crest' must not become an affix"
    );
    assert!(
        !boots.contains(&"Fire Resistance".to_string()),
        "downside '-15% Fire Res' must be skipped"
    );
    assert!(
        !boots.contains(&"Movement Speed".to_string()),
        "downside '10% reduced MS' must be skipped"
    );
}

#[test]
fn try_load_cached_or_local_guide_never_fetches_remote_and_handles_local_and_pob_code() {
    let tmp_cache = std::env::temp_dir().join(format!(
        "poe2_wave3_guide_cache_{}_{}",
        std::process::id(),
        poe2_core::platform::next_unique_id()
    ));
    let _ = fs::create_dir_all(&tmp_cache);

    // Uncached remote URLs must immediately return None without hitting the network.
    assert!(
        try_load_cached_or_local_guide_in(&tmp_cache, "https://pobb.in/uncached_wave2_test_id")
            .is_none()
    );
    assert!(
        try_load_cached_or_local_guide_in(
            &tmp_cache,
            "https://maxroll.gg/poe2/planner/uncachedwave2test"
        )
        .is_none()
    );
    assert!(try_load_cached_or_local_guide_in(&tmp_cache, "   ").is_none());

    // Raw PoB share codes (>60 chars) return FetchedGuide::PobCode without any network I/O.
    let fake_code = format!(
        "eNrtW21v2zYQ_wave2_test_{}_fake_poe2_pob_share_code_longer_than_sixty_chars",
        std::process::id()
    );

    match try_load_cached_or_local_guide_in(&tmp_cache, &fake_code) {
        Some(FetchedGuide::PobCode { source_url, code }) => {
            assert_eq!(source_url, "pob-code");
            assert_eq!(code, fake_code);
        }
        other => panic!("expected FetchedGuide::PobCode, got {other:?}"),
    }

    // Local XML file loads directly as FetchedGuide::Parsed via both helpers.
    let tmp = tmp_cache.join("local_guide.xml");
    let xml = r#"<PathOfBuilding2><Build className="Monk" ascendClassName="Invoker"/><Tree><Spec title="Endgame" nodes="1,2,3"/></Tree></PathOfBuilding2>"#;
    fs::write(&tmp, xml).unwrap();
    let path_str = tmp.to_string_lossy().to_string();

    match try_load_cached_or_local_guide_in(&tmp_cache, &path_str) {
        Some(FetchedGuide::Parsed(g)) => {
            assert_eq!(g.title, "Monk (Invoker)");
            assert_eq!(g.stages[0].passive_order, vec![1, 2, 3]);
        }
        other => panic!("expected FetchedGuide::Parsed from local file, got {other:?}"),
    }
    match fetch_guide_unlocked_with(&tmp_cache, &path_str, true, |_| {
        panic!("local file must not invoke http_fetch")
    })
    .unwrap()
    {
        FetchedGuide::Parsed(g) => assert_eq!(g.title, "Monk (Invoker)"),
        other => panic!("expected FetchedGuide::Parsed from fetch_guide_unlocked, got {other:?}"),
    }

    // Thin load_guide wrapper decodes raw PoB codes via callback and caches the result
    // in the isolated temp cache dir (safe in read-only HOME Nix sandboxes).
    let decoded = load_guide_in(&tmp_cache, &fake_code, true, |c| {
        assert_eq!(c, fake_code);
        Ok(xml.to_string())
    })
    .unwrap();
    assert_eq!(decoded.title, "Monk (Invoker)");
    assert_eq!(decoded.source_url, "pob-code");
    assert_eq!(decoded.provider, "PoB Code");

    // Fresh disk cache hit returns FetchedGuide::Parsed immediately without curl or decode.
    match try_load_cached_or_local_guide_in(&tmp_cache, &fake_code) {
        Some(FetchedGuide::Parsed(g)) => assert_eq!(g.title, "Monk (Invoker)"),
        other => panic!("expected fresh cached FetchedGuide::Parsed, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&tmp_cache);
}

#[test]
fn pob_site_interstitial_html_rejected_and_falls_back_to_stale_cache() {
    let cf_html = "<!DOCTYPE html><html><head><title>Just a moment...</title></head><body>Checking your browser before accessing pobb.in...</body></html>";
    assert!(!is_raw_pob_share_code(cf_html));
    assert!(!is_raw_pob_share_code(
        r#"{"error":"rate limit exceeded, please retry later in a few minutes"}"#
    ));
    let valid_code =
        "eNrtW21v2zYQ_valid_base64_url_safe_code_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-_==";
    assert!(is_raw_pob_share_code(valid_code));

    let url = "https://pobb.in/abc123XYZ";
    // Direct interstitial response fails validation instead of returning PobCode.
    assert!(parse_pob_site_response(url, "pobb.in", 200, cf_html).is_err());
    match parse_pob_site_response(url, "pobb.in", 200, valid_code).unwrap() {
        FetchedGuide::PobCode { source_url, code } => {
            assert_eq!(source_url, url);
            assert_eq!(code, valid_code);
        }
        other => panic!("expected PobCode, got {other:?}"),
    }

    // With a stale disk cache entry, an HTTP 200 Cloudflare interstitial falls back cleanly
    // to the stale cached guide!
    let tmp_cache = std::env::temp_dir().join(format!(
        "poe2_wave3_stale_cf_{}_{}",
        std::process::id(),
        poe2_core::platform::next_unique_id()
    ));
    let _ = fs::create_dir_all(&tmp_cache);
    let stale_guide = ParsedGuide {
        title: "Cached Stale Titan".to_string(),
        provider: "pobb.in".to_string(),
        source_url: url.to_string(),
        stages: vec![ParsedGuideStage {
            name: "Endgame".to_string(),
            min_level: 65,
            max_level: 100,
            passive_order: vec![101, 202],
            skill_groups: Vec::new(),
            slot_affixes: HashMap::new(),
            notes: Vec::new(),
        }],
    };
    cache_parsed_guide_in(&tmp_cache, url, &stale_guide);
    // Backdate cache file by 48 hours so it is stale (> 24h TTL).
    let cfile = tmp_cache.join("guides").join(cache_key(url));
    let old_time = SystemTime::now() - Duration::from_secs(48 * 3600);
    File::options()
        .write(true)
        .open(&cfile)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    let fetched = fetch_guide_unlocked_with(&tmp_cache, url, false, |_raw_url| {
        Ok((200, cf_html.to_string()))
    })
    .unwrap();
    match fetched {
        FetchedGuide::Parsed(g) => assert_eq!(g.title, "Cached Stale Titan"),
        other => panic!("expected stale fallback ParsedGuide, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&tmp_cache);
}

#[test]
fn normalize_maxroll_slot_maps_ring3_to_ring() {
    assert_eq!(normalize_maxroll_slot("Ring1"), "Ring");
    assert_eq!(normalize_maxroll_slot("Ring2"), "Ring");
    assert_eq!(normalize_maxroll_slot("Ring3"), "Ring");
    assert_eq!(normalize_maxroll_slot("Ring 1"), "Ring");
    assert_eq!(normalize_maxroll_slot("Ring 2"), "Ring");
    assert_eq!(normalize_maxroll_slot("Ring 3"), "Ring");
}

#[test]
fn http_redirect_validation_blocks_ssrf_ips_downgrades_and_disallowed_hosts() {
    let base = "https://pobb.in/pob/abc123";
    for evil in [
        "https://127.0.0.1/admin",
        "http://127.0.0.1/admin",
        "https://10.0.0.1/internal",
        "https://192.168.1.1/router",
        "https://169.254.169.254/latest/meta-data/",
        "https://[::1]/secret",
        "https://evil.example.com/pob",
        "https://pobb.in.evil.com/pob/abc",
        "https://pobb.in@127.0.0.1/pob/abc",
        "https://pobb.in:8443/pob/abc",
        "http://pobb.in/pob/abc123",
        "file:///etc/passwd",
        "//127.0.0.1/secret",
        "//evil.example.com/pob",
        "/../../etc/passwd",
    ] {
        assert!(
            resolve_and_validate_redirect(base, evil).is_err(),
            "redirect target must be blocked: {evil}"
        );
    }

    // Valid relative & allowlisted HTTPS redirects succeed.
    assert_eq!(
        resolve_and_validate_redirect(base, "/pob/xyz999").unwrap(),
        "https://pobb.in/pob/xyz999"
    );
    assert_eq!(
        resolve_and_validate_redirect(
            "https://maxroll.gg/poe2/build-guides/old-slug",
            "new-slug?v=2#top"
        )
        .unwrap(),
        "https://maxroll.gg/poe2/build-guides/new-slug?v=2"
    );
    assert_eq!(
        resolve_and_validate_redirect(base, "//www.maxroll.gg/poe2/planner/abc12345").unwrap(),
        "https://www.maxroll.gg/poe2/planner/abc12345"
    );

    // End-to-end http_get_with MUST refuse before requesting a blocked redirect hop.
    let mut requested = Vec::new();
    let err = http_get_with(base, &[], |u, _| {
        requested.push(u.to_string());
        Ok((
            302,
            Some("https://127.0.0.1/steal".to_string()),
            String::new(),
        ))
    })
    .unwrap_err();
    assert!(err.to_string().contains("blocked redirect"));
    assert_eq!(requested, vec![base.to_string()]);

    // Valid multi-hop relative + allowlisted redirect chain succeeds.
    let mut hops = Vec::new();
    let (code, body) = http_get_with(
        "https://maxroll.gg/poe2/build-guides/start",
        &[("X-Test", "1")],
        |u, hdrs| {
            hops.push((u.to_string(), hdrs.len()));
            if hops.len() == 1 {
                Ok((
                    301,
                    Some("/poe2/planner/abc12345".to_string()),
                    String::new(),
                ))
            } else if hops.len() == 2 {
                Ok((
                    302,
                    Some("https://planners.maxroll.gg/profiles/poe2/abc12345".to_string()),
                    String::new(),
                ))
            } else {
                Ok((200, None, "ok-payload".to_string()))
            }
        },
    )
    .unwrap();
    assert_eq!(code, 200);
    assert_eq!(body, "ok-payload");
    assert_eq!(
        hops,
        vec![
            ("https://maxroll.gg/poe2/build-guides/start".to_string(), 1),
            ("https://maxroll.gg/poe2/planner/abc12345".to_string(), 1),
            (
                "https://planners.maxroll.gg/profiles/poe2/abc12345".to_string(),
                0
            ),
        ]
    );

    // Exceeding 5 redirects fails cleanly.
    let loop_err = http_get_with(base, &[], |_, _| {
        Ok((302, Some("/pob/abc123".to_string()), String::new()))
    })
    .unwrap_err();
    assert!(loop_err.to_string().contains("too many redirects"));

    // parse_curl_dump handles 100 Continue, proxy CONNECT tunnel, HTTP/2, and HTTP/-prefixed body.
    let dump_100 = "HTTP/1.1 100 Continue\r\n\r\nHTTP/2 302 \r\nLocation: /pob/next\r\n\r\n\n302";
    assert_eq!(
        parse_curl_dump(dump_100).unwrap(),
        (302, Some("/pob/next".to_string()), String::new())
    );
    let dump_proxy = "HTTP/1.1 200 Connection established\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nHTTP/not-a-header-body\n200";
    assert_eq!(
        parse_curl_dump(dump_proxy).unwrap(),
        (200, None, "HTTP/not-a-header-body".to_string())
    );
}

#[test]
fn dual_resist_and_false_positive_hardening() {
    // Dual-resist humanization returns BOTH elements.
    assert_eq!(
        humanize_pob_mod_lines("+20% to Fire and Cold Resistances"),
        vec!["Fire Resistance", "Cold Resistance"]
    );
    assert_eq!(
        humanize_pob_mod_lines("+18% to Fire and Chaos Resistances"),
        vec!["Fire Resistance", "Chaos Resistance"]
    );
    assert_eq!(
        humanize_pob_mod_lines("+15% to Cold and Lightning Resistances"),
        vec!["Cold Resistance", "Lightning Resistance"]
    );

    // False-positive rejection in humanize_pob_mod_lines.
    for fp in [
        "25% increased Armour Break",
        "Hits Break 30% more Armour",
        "20% increased Stun and Block Recovery",
        "Damage Penetrates 15% Fire Resistance",
        "Enemies have -15% to Fire Resistance",
        "Nearby Enemies have -10% to Cold and Lightning Resistances",
        "20% reduced Extra Damage from Critical Hits",
    ] {
        assert!(
            humanize_pob_mod_lines(fp).is_empty(),
            "false positive mod must not produce guide affix tags: {fp}"
        );
    }
    assert_eq!(
        humanize_pob_mod_lines("+25% to Critical Damage Bonus"),
        vec!["Critical Damage"]
    );
    assert_eq!(
        humanize_pob_mod_lines("30% increased Critical Hit Chance"),
        vec!["Critical Chance"]
    );
    assert_eq!(
        humanize_pob_mod_lines("25% increased Critical Spell Chance"),
        vec!["Critical Chance"]
    );

    // item_has_affix: dual-resist matches both elements + Elemental Resistances.
    let meta = ItemMeta::default();
    let fc = "+20% to Fire and Cold Resistances";
    assert!(item_has_affix(fc, &meta, "Fire Resistance"));
    assert!(item_has_affix(fc, &meta, "Cold Resistance"));
    assert!(!item_has_affix(fc, &meta, "Lightning Resistance"));
    assert!(item_has_affix(fc, &meta, "Elemental Resistances"));

    let fch = "+18% to Fire and Chaos Resistances";
    assert!(item_has_affix(fch, &meta, "Fire Resistance"));
    assert!(item_has_affix(fch, &meta, "Chaos Resistance"));
    assert!(item_has_affix(fch, &meta, "Elemental Resistances"));

    // item_has_affix: reject enemy/penetration/break/recovery and Crit Damage -> Crit Chance.
    assert!(!item_has_affix(
        "25% increased Armour Break",
        &meta,
        "Armour"
    ));
    assert!(!item_has_affix(
        "20% increased Stun and Block Recovery",
        &meta,
        "Block Chance"
    ));
    assert!(!item_has_affix(
        "20% increased Stun and Block Recovery",
        &meta,
        "Stun"
    ));
    assert!(!item_has_affix(
        "Damage Penetrates 15% Fire Resistance",
        &meta,
        "Fire Resistance"
    ));
    assert!(!item_has_affix(
        "Damage Penetrates 15% Fire Resistance",
        &meta,
        "Elemental Resistances"
    ));
    assert!(!item_has_affix(
        "Enemies have -15% to Fire Resistance",
        &meta,
        "Fire Resistance"
    ));
    assert!(!item_has_affix(
        "Nearby Enemies have -12% to Cold and Lightning Resistances",
        &meta,
        "Cold Resistance"
    ));
    assert!(!item_has_affix(
        "+25% to Critical Damage Bonus",
        &meta,
        "Critical Chance"
    ));
    assert!(item_has_affix(
        "+25% to Critical Damage Bonus",
        &meta,
        "Critical Damage"
    ));
    assert!(item_has_affix(
        "+3.5% to Critical Hit Chance",
        &meta,
        "Critical Chance"
    ));
    assert!(item_has_affix(
        "25% increased Critical Strike Chance",
        &meta,
        "Critical Chance"
    ));
    assert!(item_has_affix(
        "25% increased Critical Spell Chance",
        &meta,
        "Critical Chance"
    ));
}

#[test]
fn pob_xml_slot_affixes_respects_active_weapon_set() {
    let mk_xml = |items_attr: &str, set_attr: &str| {
        format!(
            r#"
<PathOfBuilding2>
  <Build className="Mercenary" ascendClassName="Witchhunter"/>
  <Items activeItemSet="1"{items_attr}>
<Item id="1">
Rarity: RARE
Set One Mace
Warpick
80% increased Physical Damage
15% increased Attack Speed
</Item>
<Item id="2">
Rarity: RARE
Set Two Staff
Quarterstaff
20% increased Cast Speed
+20% to Fire and Cold Resistances
</Item>
<Item id="3">
Rarity: RARE
Set Three Crossbow
Crossbow
30% increased Critical Hit Chance
</Item>
<ItemSet id="1"{set_attr}>
  <Slot name="Weapon 1" itemId="1"/>
  <Slot name="Weapon 1 Swap" itemId="2"/>
  <Slot name="Weapon 1 Set 3" itemId="3"/>
</ItemSet>
  </Items>
</PathOfBuilding2>"#
        )
    };

    // Default (Set 1): picks Weapon 1, skips Swap & Set 3.
    let aff1 = extract_pob_xml_slot_affixes(&mk_xml("", ""));
    let w1 = aff1.get("Weapon 1").unwrap();
    assert!(w1.contains(&"Physical Damage".to_string()));
    assert!(w1.contains(&"Attack Speed".to_string()));
    assert!(!w1.contains(&"Cast Speed".to_string()));
    assert!(!w1.contains(&"Critical Chance".to_string()));

    // <ItemSet useSecondWeaponSet="true">: picks Weapon 1 Swap (normalized to Weapon 1), skips Set 1.
    let aff2 = extract_pob_xml_slot_affixes(&mk_xml("", r#" useSecondWeaponSet="true""#));
    let w2 = aff2.get("Weapon 1").unwrap();
    assert!(w2.contains(&"Cast Speed".to_string()));
    assert!(w2.contains(&"Fire Resistance".to_string()));
    assert!(w2.contains(&"Cold Resistance".to_string()));
    assert!(!w2.contains(&"Physical Damage".to_string()));
    assert!(!w2.contains(&"Attack Speed".to_string()));

    // Explicit <ItemSet useSecondWeaponSet="false"> overrides <Items useSecondWeaponSet="true">.
    let aff_override = extract_pob_xml_slot_affixes(&mk_xml(
        r#" useSecondWeaponSet="true""#,
        r#" useSecondWeaponSet="false""#,
    ));
    let w_ov = aff_override.get("Weapon 1").unwrap();
    assert!(w_ov.contains(&"Physical Damage".to_string()));
    assert!(!w_ov.contains(&"Cast Speed".to_string()));

    // <ItemSet weaponSet="3">: picks Weapon 1 Set 3, skips Set 1 & Swap.
    let aff3 = extract_pob_xml_slot_affixes(&mk_xml("", r#" weaponSet="3""#));
    let w3 = aff3.get("Weapon 1").unwrap();
    assert!(w3.contains(&"Critical Chance".to_string()));
    assert!(!w3.contains(&"Physical Damage".to_string()));
    assert!(!w3.contains(&"Cast Speed".to_string()));
}

#[test]
fn url_validation_and_redirect_handle_multibyte_utf8_without_panicking() {
    // Multi-byte UTF-8 inputs where byte offset 7 or 8 lands mid-character (previously panicked!).
    let utf8_urls = [
        "äöüäöü://evil.example/foo",
        "ht€tps://maxroll.gg/poe2/planner/abc",
        "ht€tp://maxroll.gg/poe2/planner/abc",
        "ErhöhteRüstung",
        "日本語テストURL",
        "éééé://pobb.in/abc",
    ];

    for bad in utf8_urls {
        assert!(
            parse_allowed_url(bad).is_none(),
            "parse_allowed_url must reject multi-byte URL cleanly: {bad}"
        );
        assert!(
            http_get_with(bad, &[], |_, _| panic!("must not fetch disallowed URL")).is_err(),
            "http_get_with must reject multi-byte URL cleanly: {bad}"
        );
        assert!(
            resolve_and_validate_redirect(bad, "/poe2/planner/abc").is_err(),
            "resolve_and_validate_redirect must reject multi-byte base URL cleanly: {bad}"
        );
        assert!(
            resolve_and_validate_redirect("https://pobb.in/abc", bad).is_err(),
            "resolve_and_validate_redirect must reject multi-byte Location cleanly: {bad}"
        );
    }

    // Case-insensitive valid HTTPS/HTTP URLs still resolve cleanly.
    let parsed = parse_allowed_url("HTTPS://maxroll.gg/poe2/planner/abc123").expect("valid");
    assert_eq!(parsed.host, "maxroll.gg");
    assert_eq!(parsed.path, "/poe2/planner/abc123");
    assert_eq!(
        resolve_and_validate_redirect("HTTPS://pobb.in/abc123", "HTTPS://pobb.in/abc123/raw")
            .expect("valid redirect"),
        "HTTPS://pobb.in/abc123/raw"
    );
}

#[test]
fn poe2_build_dir_string_ids_affixes_and_roman_gem_tiers() {
    // Roman numeral gem tiers
    assert_eq!(
        humanize_gem_id("SupportGemMagnifiedAreaTwo"),
        "Magnified Area II"
    );
    assert_eq!(humanize_gem_id("SupportGemBrutalityThree"), "Brutality III");
    assert_eq!(
        humanize_gem_id("SupportGemRapidAttacksFour"),
        "Rapid Attacks IV"
    );
    assert_eq!(humanize_gem_id("SupportGemHeavySwingFive"), "Heavy Swing V");

    // Slot normalization including Ritualist Ring 3
    assert_eq!(normalize_poe2_build_slot("Ring3"), Some("Ring"));
    assert_eq!(normalize_poe2_build_slot("Offhand1"), Some("Weapon 2"));
    assert_eq!(normalize_poe2_build_slot("Helm"), Some("Helmet"));

    // TreeData stringId loading picks newest version dir via typed DTO
    let tmp_root =
        std::env::temp_dir().join(format!("poe2_guide_build_dir_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    let tree_old = tmp_root.join("TreeData/0_5");
    let tree_new = tmp_root.join("TreeData/1_0");
    fs::create_dir_all(&tree_old).unwrap();
    fs::create_dir_all(&tree_new).unwrap();
    fs::write(
        tree_old.join("tree.json"),
        r#"{"nodes":{"100":{"skill":100,"stringId":"ResoluteTechnique"}}}"#,
    )
    .unwrap();
    fs::write(
        tree_new.join("tree.json"),
        r#"{"nodes":{"901":{"skill":901,"stringId":"ResoluteTechnique"},"902":{"stringId":"IronReflexes"}}}"#,
    )
    .unwrap();
    let string_ids = load_pob_tree_string_ids_from_dir(&tmp_root.join("TreeData"));
    assert_eq!(string_ids.get("resolutetechnique"), Some(&901));
    assert_eq!(string_ids.get("ironreflexes"), Some(&902));

    // Multi-stage .build directory sorting, passive stringId dedup, support_skills, & affixes
    let bdir = tmp_root.join("stages");
    fs::create_dir_all(&bdir).unwrap();
    fs::write(
        bdir.join("endgame.build"),
        r#"{
            "name": "High Budget - Shield Wall Warbringer",
            "passives": [{"id": "ResoluteTechnique"}, {"id": "ResoluteTechnique"}, {"id": "IronReflexes"}],
            "skills": [{"id": "SkillGemShieldWall", "support_skills": ["SupportGemMagnifiedAreaTwo"]}],
            "inventory_slots": [
                {"inventory_id": "Boots1", "additional_text": "1. +30% Movement Speed\n2. +100 to maximum Life"},
                {"inventory_id": "Ring3", "additional_text": "- +40% to Fire Resistance"}
            ]
        }"#,
    )
    .unwrap();
    fs::write(
        bdir.join("act1.build"),
        r#"{
            "name": "Act 1 - Shield Wall Warbringer",
            "passives": [{"hash": 42}],
            "skills": [{"id": "SkillGemShieldWall", "supports": ["SupportGemBrutalityThree"]}]
        }"#,
    )
    .unwrap();

    let parsed =
        parse_poe2_build_dir_with_map(&bdir, &bdir.to_string_lossy(), &string_ids).unwrap();
    assert_eq!(parsed.title, "Shield Wall Warbringer");
    assert_eq!(parsed.stages.len(), 2);
    assert_eq!(parsed.stages[0].name, "Act 1");
    assert_eq!(parsed.stages[0].min_level, 1);
    assert_eq!(parsed.stages[0].max_level, 15);
    assert_eq!(parsed.stages[1].name, "High Budget");
    assert_eq!(parsed.stages[1].min_level, 91);
    assert_eq!(parsed.stages[1].passive_order, vec![901, 902]);
    assert_eq!(
        parsed.stages[1].skill_groups[0].support_ids,
        vec!["SupportGemMagnifiedAreaTwo".to_string()]
    );
    assert!(parsed.stages[1].slot_affixes.get("Boots").is_some_and(|v| {
        v.iter().any(|s| s == "Movement Speed") && v.iter().any(|s| s == "Maximum Life")
    }));
    assert!(
        parsed.stages[1]
            .slot_affixes
            .get("Ring")
            .is_some_and(|v| !v.is_empty())
    );

    let _ = fs::remove_dir_all(&tmp_root);
}

#[test]
fn maxroll_nodes_plus_history_ordering_stat_precedence_skills_and_ring_cap() {
    // 1. Stat key precedence: Armour-applies-to-Ele MUST beat generic Armour / physical_damage_reduction_rating,
    //    broken_armour must be ignored, leech must not tag Physical Damage, and PoE 2 stats map cleanly.
    assert_eq!(
        humanize_maxroll_stat_key("physical_damage_reduction_rating_applies_to_elemental_damage"),
        Some("Armour applies to Ele")
    );
    assert_eq!(
        humanize_maxroll_stat_key("armour_%_applies_to_fire_cold_lightning_damage"),
        Some("Armour applies to Ele")
    );
    assert_eq!(
        humanize_maxroll_stat_key("local_physical_damage_reduction_rating_+%"),
        Some("Armour")
    );
    assert_eq!(
        humanize_maxroll_stat_key("damage_+%_against_enemies_with_fully_broken_armour"),
        None
    );
    assert_eq!(
        humanize_maxroll_stat_key("melee_skill_gem_level_+"),
        Some("+Melee Skill Levels")
    );
    assert_eq!(
        humanize_maxroll_stat_key("spell_skill_gem_level_+"),
        Some("+Spell Skill Levels")
    );
    assert_eq!(
        humanize_maxroll_stat_key("minion_skill_gem_level_+"),
        Some("+Minion Skill Levels")
    );
    assert_eq!(
        humanize_maxroll_stat_key("projectile_skill_gem_level_+"),
        Some("+Projectile Skill Levels")
    );
    assert_eq!(
        humanize_maxroll_stat_key("base_spell_damage_+%"),
        Some("Spell Damage")
    );
    assert_eq!(
        humanize_maxroll_stat_key("minion_damage_+%"),
        Some("Minion Damage")
    );
    assert_eq!(
        humanize_maxroll_stat_key("bleed_damage_+%"),
        Some("Damage over Time")
    );
    assert_eq!(
        humanize_maxroll_stat_key("base_maximum_mana"),
        Some("Maximum Mana")
    );
    assert_eq!(
        humanize_maxroll_stat_key("base_mana_leech_from_physical_attack_damage_permyriad"),
        Some("Mana Leech")
    );
    assert_eq!(
        humanize_maxroll_stat_key("damage_taken_recouped_as_life_%"),
        Some("Recoup")
    );
    assert_eq!(
        humanize_maxroll_stat_key("base_deflection_rating"),
        Some("Deflection")
    );
    assert_eq!(
        humanize_maxroll_stat_key("base_spirit_from_equipment"),
        Some("Spirit")
    );
    assert_eq!(
        humanize_maxroll_stat_key("local_charm_slots"),
        Some("Charm Slots")
    );
    assert_eq!(
        humanize_maxroll_stat_key("cooldown_recovery_rate_+%"),
        Some("Cooldown Recovery")
    );
    assert_eq!(
        humanize_maxroll_stat_key("projectile_speed_+%"),
        Some("Projectile Speed")
    );

    // 2. Maxroll planner with `nodes` array (full allocated tree) + shorter `history` + stray removed node in history
    let outer = serde_json::json!({
        "name": "Test Warbringer",
        "data": serde_json::json!({
            "items": {
                "1": { "rarity": "RARE", "properties": { "armour": 420 }, "stats": { "explicit": { "base_maximum_life": 1 } } },
                "2": { "rarity": "RARE", "properties": { "armour": 220 }, "stats": { "explicit": { "base_maximum_life": 1 } } },
                "3": { "rarity": "UNIQUE", "name": "Astramentis", "properties": { "spirit": 35 }, "stats": { "explicit": { "all_attributes": 1 } } },
                "4": {
                    "rarity": "rare",
                    "stats": {
                        "explicit": {
                            "base_maximum_life": 1,
                            "base_fire_damage_resistance_%": 1,
                            "base_cold_damage_resistance_%": 1,
                            "base_evasion_rating": 1,
                            "base_maximum_mana": 1,
                            "base_item_found_rarity_+%": 1
                        }
                    }
                },
                "5": {
                    "rarity": "rare",
                    "stats": {
                        "explicit": {
                            "base_maximum_life": 1,
                            "base_fire_damage_resistance_%": 1,
                            "base_chaos_damage_resistance_%": 1,
                            "base_resist_all_elements_%": 1,
                            "base_life_leech_from_physical_attack_damage_permyriad": 1,
                            "attack_speed_+%": 1
                        }
                    }
                },
                "6": {
                    "rarity": "rare",
                    "properties": { "evasion": 180, "energy_shield": 90 },
                    "stats": { "explicit": {} }
                }
            },
            "profiles": [
                {
                    "name": "Endgame",
                    "passives": {
                        "active": 0,
                        "variants": [{
                            "nodes": [10, 20, 30, 40, 50],
                            "history": [30, 10, 999, {"id": 50, "set": 1}]
                        }]
                    },
                    "skills": {
                        "step": 0,
                        "steps": [{
                            "skills": [
                                { "gems": [{ "id": "Metadata/Items/Gem/SkillGemPlayerDefault1HMace" }] },
                                { "gems": [{ "id": "Metadata/Items/Gem/SkillGemShieldBlock" }] },
                                { "gems": [{ "id": "Metadata/Items/Gem/SkillGemShieldWall" }, { "id": "Metadata/Items/Gems/SupportGemHeft" }] },
                                { "gems": [{ "id": "Metadata/Items/Gem/SkillGemShieldWall" }] }
                            ]
                        }]
                    },
                    "equipment": {
                        "active": 0,
                        "variants": [{
                            "items": {
                                "BodyArmour": "1",
                                "Helm": "2",
                                "Amulet": "3",
                                "Ring": "4",
                                "Ring2": "5",
                                "Gloves": "6"
                            }
                        }]
                    }
                }
            ]
        }).to_string()
    });

    let guide = parse_maxroll_planner_json(&outer, "https://maxroll.gg/poe2/planner/test").unwrap();
    let st = &guide.stages[0];
    // Ordered by history for nodes actually in `nodes` (30, 10, 50; skips 999), then appends remaining `nodes` (20, 40)!
    assert_eq!(st.passive_order, vec![30, 10, 50, 20, 40]);
    // Drops SkillGemPlayerDefault*, SkillGemShieldBlock, and duplicate SkillGemShieldWall!
    assert_eq!(st.skill_groups.len(), 1);
    assert_eq!(
        st.skill_groups[0].active_id,
        "Metadata/Items/Gem/SkillGemShieldWall"
    );
    // Case-insensitive UNIQUE + Spirit property extracted on Amulet!
    let amu = st.slot_affixes.get("Amulet").unwrap();
    assert!(amu.contains(&"Unique: Astramentis".to_string()));
    assert!(amu.contains(&"Spirit".to_string()));
    // Evasion & Energy Shield properties extracted on Gloves!
    let gloves = st.slot_affixes.get("Gloves").unwrap();
    assert!(gloves.contains(&"Evasion".to_string()));
    assert!(gloves.contains(&"Energy Shield".to_string()));
    // Rings capped cleanly to <= 6, prioritizing shared affixes (Maximum Life, Fire Resistance)
    let ring = st.slot_affixes.get("Ring").unwrap();
    assert!(
        ring.len() <= 6,
        "ring affixes should be capped <= 6, got {ring:?}"
    );
    assert!(ring.contains(&"Maximum Life".to_string()));
    assert!(ring.contains(&"Fire Resistance".to_string()));

    // Pure Armour build (0 non-ring Evasion slots) drops stray single-ring Evasion noise!
    let mut armour_only = HashMap::new();
    armour_only.insert("Body Armour".to_string(), vec!["Armour".to_string()]);
    armour_only.insert("Helmet".to_string(), vec!["Armour".to_string()]);
    let merged = merge_ring_affixes(
        &[
            vec![
                "Maximum Life".into(),
                "Evasion".into(),
                "Fire Resistance".into(),
            ],
            vec!["Maximum Life".into(), "Chaos Resistance".into()],
        ],
        &armour_only,
    );
    assert!(
        !merged.contains(&"Evasion".to_string()),
        "stray single-ring Evasion must not pollute pure Armour build: {merged:?}"
    );

    // `extract_maxroll_variant_passives` also handles `nodes` as a JSON object map + `history` remove entries.
    let map_var = serde_json::json!({
        "nodes": { "100": true, "200": 1, "300": false, "400": {} },
        "history": [400, {"add": [100, 300]}, {"remove": [300]}]
    });
    assert_eq!(
        extract_maxroll_variant_passives(&map_var),
        (vec![400, 100, 200], true)
    );

    // Maxroll HTML extraction skips `community-builds` nav link and finds the real planner ID.
    let html_nav = r#"<a href="/poe2/planner/community-builds">Community</a><a href="https://maxroll.gg/poe2/planner/m0ghn10i">Plan</a>"#;
    assert_eq!(
        extract_maxroll_planner_id_from_html(html_nav),
        Some("m0ghn10i".to_string())
    );
}

#[test]
fn pob_xml_pairs_multi_stage_item_and_skill_sets_parses_notes_and_poe2_mods() {
    let xml = r#"
<PathOfBuilding2>
  <Build className="Witch" ascendClassName="Infernalist"/>
  <Notes>
^xFFAA00=== Campaign Tips ===
^7Cap Fire Resistance before Act 2 boss!
---
Swap to Minion Sceptre at Lv 30.
  </Notes>
  <Tree>
<Spec title="Act 1" nodes="1,2"/>
<Spec title="Act 2" nodes="1,2,3,4"/>
<Spec title="Endgame" nodes="1,2,3,4,5,6"/>
  </Tree>
  <Skills activeSkillSet="3">
<SkillSet id="1" title="Act 1">
  <Skill enabled="true"><Gem nameSpec="Unearth" enabled="true"/></Skill>
</SkillSet>
<SkillSet id="2" title="Act 2">
  <Skill enabled="true"><Gem nameSpec="Skeletal Arsonist" enabled="true"/></Skill>
</SkillSet>
<SkillSet id="3" title="Endgame">
  <Skill enabled="true"><Gem nameSpec="Skeletal Frost Mage" enabled="true"/></Skill>
</SkillSet>
  </Skills>
  <Items activeItemSet="3">
<Item id="1">
Rarity: RARE
Starter Wand
Bone Wand
+1 to Level of Minion Skills
40% increased Spell Damage
</Item>
<Item id="2">
Rarity: RARE
Mid Sceptre
Rattling Sceptre
Spirit: 165
+2 to Level of Minion Skills
Minions have +25% to all Elemental Resistances
Minions deal 35% increased Damage
Gain 15% of Damage as Extra Lightning Damage
</Item>
<Item id="3">
Rarity: RARE
Endgame Shield
Tower Shield
Armour: 410
Chance to Block: 26%
+80 to maximum Mana
12% of Damage Taken Recouped as Life
18% increased Cooldown Recovery Rate
20% increased Projectile Speed
+200 to Deflection Rating
</Item>
<ItemSet id="1" title="Act 1">
  <Slot name="Weapon 1" itemId="1"/>
</ItemSet>
<ItemSet id="2" title="Act 2">
  <Slot name="Weapon 1" itemId="2"/>
</ItemSet>
<ItemSet id="3" title="Endgame">
  <Slot name="Weapon 2" itemId="3"/>
</ItemSet>
  </Items>
</PathOfBuilding2>"#;

    let g = parse_pob_xml_guide(xml, "minion.xml", "PoB XML").unwrap();
    assert_eq!(g.stages.len(), 3);
    // Distinct non-overlapping Act 1 / Act 2 / Endgame level ranges -> auto-select works!
    assert_eq!(pick_stage_index(&g, 10, None), 0);
    assert_eq!(pick_stage_index(&g, 20, None), 1);
    assert_eq!(pick_stage_index(&g, 80, None), 2);

    // Multi-stage SkillSet pairing
    assert_eq!(g.stages[0].skill_groups[0].active_id, "Unearth");
    assert_eq!(g.stages[1].skill_groups[0].active_id, "Skeletal Arsonist");
    assert_eq!(g.stages[2].skill_groups[0].active_id, "Skeletal Frost Mage");

    // Multi-stage ItemSet pairing + Minion resist exclusion + PoE 2 stats + base properties
    let act1_w1 = g.stages[0].slot_affixes.get("Weapon 1").unwrap();
    assert!(act1_w1.contains(&"+Minion Skill Levels".to_string()));
    assert!(act1_w1.contains(&"Spell Damage".to_string()));

    let act2_w1 = g.stages[1].slot_affixes.get("Weapon 1").unwrap();
    assert!(act2_w1.contains(&"Spirit".to_string()));
    assert!(act2_w1.contains(&"+Minion Skill Levels".to_string()));
    assert!(act2_w1.contains(&"Minion Damage".to_string()));
    assert!(act2_w1.contains(&"Gain Extra Damage".to_string()));
    assert!(
        !act2_w1.contains(&"Elemental Resistances".to_string()),
        "Minions have +25% Elemental Res must NOT pollute player resistances: {act2_w1:?}"
    );

    let end_w2 = g.stages[2].slot_affixes.get("Weapon 2").unwrap();
    assert!(end_w2.contains(&"Armour".to_string()));
    assert!(end_w2.contains(&"Block Chance".to_string()));
    assert!(end_w2.contains(&"Maximum Mana".to_string()));
    assert!(end_w2.contains(&"Recoup".to_string()));
    assert!(end_w2.contains(&"Cooldown Recovery".to_string()));
    assert!(end_w2.contains(&"Projectile Speed".to_string()));
    assert!(end_w2.contains(&"Deflection".to_string()));

    // <Notes> parsed with PoB color codes stripped and divider lines skipped
    assert_eq!(g.stages[0].notes.len(), 3);
    assert_eq!(g.stages[0].notes[0], "=== Campaign Tips ===");
    assert_eq!(
        g.stages[0].notes[1],
        "Cap Fire Resistance before Act 2 boss!"
    );
    assert_eq!(g.stages[0].notes[2], "Swap to Minion Sceptre at Lv 30.");
}

#[test]
fn poe_ninja_character_url_and_mobalytics_error_and_build_shorthand() {
    // 1. poe.ninja regular character URL resolution & fetch via mock HTTP
    let url = "https://poe.ninja/poe2/builds/conquerorsofwraeclast/character/Player-1234/MyTitan";
    let parsed_u = parse_allowed_url(url).expect("poe.ninja char URL allowed");
    let char_ref = parse_poe_ninja_character_url(&parsed_u).expect("parsed char ref");
    assert_eq!(char_ref.league, "conquerorsofwraeclast");
    assert_eq!(char_ref.account, "Player-1234");
    assert_eq!(char_ref.character, "MyTitan");

    let tmp_cache = std::env::temp_dir().join(format!(
        "poe2_ninja_char_test_{}_{}",
        std::process::id(),
        poe2_core::platform::next_unique_id()
    ));
    let _ = fs::create_dir_all(&tmp_cache);
    let valid_code =
        "eNrtW21v2zYQ_valid_base64_url_safe_code_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-_==";
    let fetched = fetch_guide_unlocked_with(&tmp_cache, url, true, |req_url| {
        if req_url.contains("/builds/conquerorsofwraeclast/character/") {
            Ok((
                200,
                r#"<html>"snapshotName":[0,"conquerors-of-wraeclast"]</html>"#.to_string(),
            ))
        } else if req_url.contains("/poe2/pob/raw/overview/code?")
            && req_url.contains("overview=conquerors-of-wraeclast")
        {
            Ok((200, valid_code.to_string()))
        } else {
            Ok((404, String::new()))
        }
    })
    .unwrap();
    match fetched {
        FetchedGuide::PobCode { code, .. } => assert_eq!(code, valid_code),
        other => panic!("expected PobCode from poe.ninja character URL, got {other:?}"),
    }

    // Actionable error when remote API fails
    let ninja_err = fetch_guide_unlocked_with(&tmp_cache, url, true, |_| Ok((404, String::new())))
        .unwrap_err()
        .to_string();
    assert!(ninja_err.contains("Copy PoB code"), "err={ninja_err}");

    // 2. Mobalytics Cloudflare 403 returns crisp gamer-friendly error
    let moba_err = fetch_guide_unlocked_with(
        &tmp_cache,
        "https://mobalytics.gg/poe-2/builds/titan-slam",
        true,
        |_| Ok((403, "Forbidden".to_string())),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(moba_err, MOBALYTICS_BLOCKED_ERR);

    // 3. .build slot extraction reads structured item mods/properties + shorthand synonyms
    let build_json = serde_json::json!({
        "inventory_slots": [
            {
                "inventory_id": "Boots1",
                "additional_text": "1. HP\n2. MS\n3. Res",
                "item": {
                    "properties": { "evasion": 240, "energy_shield": 110 },
                    "explicit_mods": ["12% increased Cooldown Recovery Rate"]
                }
            },
            {
                "inventory_id": "Gloves1",
                "additional_text": "- Atk Spd\n- Chaos Res"
            }
        ]
    });
    let aff = extract_poe2_build_slot_affixes(&build_json);
    let boots = aff.get("Boots").unwrap();
    assert!(boots.contains(&"Maximum Life".to_string()));
    assert!(boots.contains(&"Movement Speed".to_string()));
    assert!(boots.contains(&"Elemental Resistances".to_string()));
    assert!(boots.contains(&"Evasion".to_string()));
    assert!(boots.contains(&"Energy Shield".to_string()));
    assert!(boots.contains(&"Cooldown Recovery".to_string()));
    let gloves = aff.get("Gloves").unwrap();
    assert!(gloves.contains(&"Attack Speed".to_string()));
    assert!(gloves.contains(&"Chaos Resistance".to_string()));

    let _ = fs::remove_dir_all(&tmp_cache);
}

#[test]
fn pob_xml_slot_extraction_ignores_midline_rarity_substring_when_no_rarity_header() {
    let mut items_by_id = HashMap::new();
    items_by_id.insert(
        Cow::Borrowed("1"),
        "Item Rarity: +40%\n+85 to maximum Life\n+35% to Fire Resistance\n",
    );
    let map =
        extract_pob_xml_slot_scope_affixes(r#"<Slot name="Ring 1" itemId="1"/>"#, &items_by_id, 1);
    let ring = map
        .get("Ring")
        .expect("Ring affixes must not be drained by mid-line Rarity:");
    assert!(ring.contains(&"Maximum Life".to_string()), "got: {ring:?}");
    assert!(
        ring.contains(&"Fire Resistance".to_string()),
        "got: {ring:?}"
    );
}

#[test]
fn guide_p1_fixes_gem_names_stage_specificity_cruel_variants_slots_urls_hybrids_and_sceptre() {
    // 1. humanize_gem_id preserves spaced names & Roman numerals cleanly
    assert_eq!(humanize_gem_id("Shield Wall"), "Shield Wall");
    assert_eq!(humanize_gem_id("Brutality II"), "Brutality II");
    assert_eq!(humanize_gem_id("SupportGemBrutalityII"), "Brutality II");
    assert_eq!(humanize_gem_id("SkillGemShieldWall"), "Shield Wall");

    // 2. pick_stage_index selects narrowest/most-specific range over broad catch-alls
    let g = ParsedGuide {
        title: "Test".into(),
        provider: "PoB XML".into(),
        source_url: "test".into(),
        stages: vec![
            ParsedGuideStage {
                name: "Overview".into(),
                min_level: 1,
                max_level: 100,
                passive_order: Vec::new(),
                skill_groups: Vec::new(),
                slot_affixes: HashMap::new(),
                notes: Vec::new(),
            },
            ParsedGuideStage {
                name: "Endgame".into(),
                min_level: 65,
                max_level: 100,
                passive_order: Vec::new(),
                skill_groups: Vec::new(),
                slot_affixes: HashMap::new(),
                notes: Vec::new(),
            },
            ParsedGuideStage {
                name: "Pinnacle".into(),
                min_level: 91,
                max_level: 100,
                passive_order: Vec::new(),
                skill_groups: Vec::new(),
                slot_affixes: HashMap::new(),
                notes: Vec::new(),
            },
        ],
    };
    assert_eq!(pick_stage_index(&g, 95, None), 2);
    assert_eq!(pick_stage_index(&g, 80, None), 1);

    // 3. "Cruel" checked before "Act 1-3" + currency ranges excluded from level ranges
    assert_eq!(infer_stage_level_range("Act 1-3 Cruel", 0, 2), (43, 64));
    assert_eq!(infer_stage_level_range("Act 1 Cruel", 0, 3), (43, 52));
    assert_eq!(infer_stage_level_range("Act 2 Cruel", 1, 3), (53, 58));
    assert_eq!(infer_stage_level_range("Act 3 Cruel", 2, 3), (59, 64));
    assert_eq!(
        infer_stage_level_range("Mid Budget (10-20 Div)", 1, 2),
        (83, 90)
    );
    assert_eq!(
        infer_stage_level_range("10-20 Div Endgame", 1, 2),
        (65, 100)
    );
    assert_eq!(
        infer_stage_level_range("50-100 Exalt Endgame", 1, 2),
        (65, 100)
    );

    // 4. pobb.in/u/ and poe2db.tw/<lang>/pob/ URL resolution
    assert_eq!(
        resolve_pob_site_raw_url("https://pobb.in/u/Fubgun/abc123XYZ"),
        Some((
            "pobb.in".into(),
            "https://pobb.in/u/Fubgun/abc123XYZ/raw".into()
        ))
    );
    assert_eq!(
        resolve_pob_site_raw_url("https://poe2db.tw/us/pob/deadbeef"),
        Some((
            "poe2db.tw".into(),
            "https://poe2db.tw/pob/deadbeef/raw".into()
        ))
    );
    assert_eq!(
        resolve_pob_site_raw_url("https://poe2db.tw/tw/pob/deadbeef"),
        Some((
            "poe2db.tw".into(),
            "https://poe2db.tw/pob/deadbeef/raw".into()
        ))
    );

    // 5. Slot normalization for Weapon2 / Offhand2 / Jewel*
    assert_eq!(normalize_maxroll_slot("Weapon2"), "Weapon 1");
    assert_eq!(normalize_maxroll_slot("Offhand2"), "Weapon 2");
    assert_eq!(normalize_maxroll_slot("Jewel1"), "Jewel");
    assert_eq!(normalize_pob_slot("Jewel 26725"), "Jewel");
    assert_eq!(normalize_pob_slot("Jewel Socket (Preview)"), "Jewel");
    assert_eq!(normalize_poe2_build_slot("Weapon2"), Some("Weapon 1"));
    assert_eq!(normalize_poe2_build_slot("Offhand2"), Some("Weapon 2"));
    assert_eq!(normalize_poe2_build_slot("Jewel1"), Some("Jewel"));

    // 6. strip_numbered_prefix preserves negative mod minus sign
    assert_eq!(
        strip_numbered_prefix("-15% to Fire Resistance"),
        "-15% to Fire Resistance"
    );
    assert_eq!(
        strip_numbered_prefix("- +40% to Fire Resistance"),
        "+40% to Fire Resistance"
    );

    // 7. Hybrid mod lines collect ALL tags without false positives
    let hyb1 = humanize_pob_mod_lines("60% increased Armour and Energy Shield");
    assert!(
        hyb1.contains(&"Armour") && hyb1.contains(&"Energy Shield"),
        "got {hyb1:?}"
    );
    let hyb2 = humanize_pob_mod_lines("+25 to Strength and Dexterity");
    assert!(
        hyb2.contains(&"Strength") && hyb2.contains(&"Dexterity"),
        "got {hyb2:?}"
    );
    let hyb3 = humanize_pob_mod_lines("12% increased Attack and Cast Speed");
    assert!(
        hyb3.contains(&"Attack Speed") && hyb3.contains(&"Cast Speed"),
        "got {hyb3:?}"
    );
    let hyb4 = humanize_pob_mod_lines("50% of Armour applies to Elemental Damage");
    assert_eq!(hyb4, vec!["Armour applies to Ele"]);

    // 8. Maxroll dual-res, minion exclusion, and <=0 filtering
    let (dual, dlen) = humanize_maxroll_stat_keys("fire_and_cold_damage_resistance_%");
    assert_eq!(&dual[..dlen], &["Fire Resistance", "Cold Resistance"]);
    assert_eq!(humanize_maxroll_stat_key("minion_maximum_life_+%"), None);
    assert_eq!(
        humanize_maxroll_stat_key("minion_fire_damage_resistance_%"),
        None
    );
    assert!(maxroll_stat_value_non_positive(&serde_json::json!(-15)));
    assert!(maxroll_stat_value_non_positive(&serde_json::json!(0)));
    assert!(!maxroll_stat_value_non_positive(&serde_json::json!(25)));

    // 9. PoB XML {variant:...} filtering + Rarity: RELIC + Sceptre base Spirit
    let var_xml = r#"
<PathOfBuilding2>
  <Build className="Witch" ascendClassName="Infernalist"/>
  <Items activeItemSet="1">
<Item id="1">
Rarity: RELIC
Ventor's Gamble
Gold Ring
Variant: Old
Variant: Current
Selected Variant: 2
{variant:1}+50 to maximum Life
{variant:2}+40% to Fire Resistance
</Item>
<Item id="2">
Rarity: RARE
Omen Sceptre
Rattling Sceptre
+2 to Level of Minion Skills
</Item>
<ItemSet id="1">
  <Slot name="Ring 1" itemId="1"/>
  <Slot name="Weapon 1" itemId="2"/>
</ItemSet>
  </Items>
</PathOfBuilding2>"#;
    let aff = extract_pob_xml_slot_affixes(var_xml);
    let ring = aff.get("Ring").unwrap();
    assert!(ring.contains(&"Unique: Ventor's Gamble".to_string()));
    assert!(ring.contains(&"Fire Resistance".to_string()));
    assert!(
        !ring.contains(&"Maximum Life".to_string()),
        "unselected variant:1 must be filtered out: {ring:?}"
    );
    let w1 = aff.get("Weapon 1").unwrap();
    assert!(
        w1.contains(&"Spirit".to_string()),
        "Sceptre base must grant Spirit target: {w1:?}"
    );

    // Sceptre base item matches "Spirit" target even with no explicit Spirit mod
    let sceptre_meta = ItemMeta {
        item_name: "Fate Call".into(),
        base_name: "Rattling Sceptre".into(),
        item_type: "Sceptres".into(),
        ..Default::default()
    };
    assert!(item_has_affix(
        "+2 to Level of Minion Skills",
        &sceptre_meta,
        "Spirit"
    ));

    // 10. 3-part TreeData version sort
    let tmp_root =
        std::env::temp_dir().join(format!("poe2_guide_tree3_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    fs::create_dir_all(tmp_root.join("0_4_0")).unwrap();
    fs::create_dir_all(tmp_root.join("0_4_2")).unwrap();
    fs::create_dir_all(tmp_root.join("0_4_1")).unwrap();
    fs::write(
        tmp_root.join("0_4_0/tree.json"),
        r#"{"nodes":{"1":{"skill":1,"stringId":"TestNode"}}}"#,
    )
    .unwrap();
    fs::write(
        tmp_root.join("0_4_2/tree.json"),
        r#"{"nodes":{"3":{"skill":3,"stringId":"TestNode"}}}"#,
    )
    .unwrap();
    fs::write(
        tmp_root.join("0_4_1/tree.json"),
        r#"{"nodes":{"2":{"skill":2,"stringId":"TestNode"}}}"#,
    )
    .unwrap();
    let ids = load_pob_tree_string_ids_from_dir(&tmp_root);
    let _ = fs::remove_dir_all(&tmp_root);
    assert_eq!(ids.get("testnode"), Some(&3));
}

#[test]
fn r9_10_maxroll_null_primary_weapon_falls_back_to_weapon2_and_rejects_bad_headers() {
    let payload = serde_json::json!({
        "name": "Weapon Swap Test",
        "data": {
            "items": {
                "200": {
                    "rarity": "Rare",
                    "name": "Swap Crossbow",
                    "properties": { "physical_dps": 450.0 },
                    "explicit": []
                },
                "201": {
                    "rarity": "Rare",
                    "name": "Swap Focus",
                    "properties": { "energy_shield": 280.0 },
                    "explicit": []
                }
            },
            "profiles": [{
                "name": "Endgame",
                "equipment": {
                    "active": 0,
                    "variants": [{
                        "items": {
                            "Weapon1": null,
                            "Weapon2": "200",
                            "Offhand1": "999_missing",
                            "Offhand2": 201
                        }
                    }]
                }
            }]
        }
    });
    let guide = parse_maxroll_planner_json(&payload, "https://maxroll.gg/poe2/planner/test")
        .expect("parse maxroll planner with null Weapon1");
    let slot_affixes = &guide.stages[0].slot_affixes;
    assert!(
        slot_affixes
            .get("Weapon 1")
            .is_some_and(|v| v.iter().any(|a| a == "Physical Damage")),
        "Weapon2 must populate Weapon 1 when Weapon1 is null: {slot_affixes:?}"
    );
    assert!(
        slot_affixes
            .get("Weapon 2")
            .is_some_and(|v| v.iter().any(|a| a == "Energy Shield")),
        "Offhand2 must populate Weapon 2 when Offhand1 is missing from items: {slot_affixes:?}"
    );

    // R3-8b: reject malformed HTTP header names before running curl
    for bad_name in [
        "",
        "@file",
        "Bad:Name",
        "Bad Name",
        "Bad\rName",
        "Bad\x00Name",
    ] {
        let err = http_get("https://pobb.in/pob/abc123", &[(bad_name, "ok")])
            .expect_err("invalid header name must be rejected");
        assert!(
            err.to_string().contains("invalid HTTP header name"),
            "unexpected error for {bad_name:?}: {err}"
        );
    }
}
