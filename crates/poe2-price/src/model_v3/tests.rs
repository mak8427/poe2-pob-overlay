use super::format::{fnv1a_32_parts, validate_standard_trees};
use super::v4_cdf::append_v4_interactions;
use super::*;

#[test]
fn poe2m3_binary_loads_and_crc_valid() {
    let m = model_v3().expect("embedded POE2M4 binary must load and pass CRC32");
    assert!(m.ref_divine_ex > 50.0 && m.ref_divine_ex.is_finite());
    assert!(
        m.base_count >= 1500,
        "baked PoB 2 base DB should have 1500+ bases"
    );
    assert!(
        m.mod_meta_count >= 1000,
        "baked per-slot mod_meta should have 1000+ entries"
    );
    assert!(
        m.tok_count >= 10000,
        "sparse linear vocab should have 10k+ tokens"
    );
    match &m.backend {
        ModelBackend::V6(v6) => {
            assert!(
                !v6.s1_models.is_empty(),
                "POE2M6 must contain >= 1 active Stage-1 model"
            );
            let raw_sum: f32 = v6.raw_w.iter().copied().sum();
            let nat_sum: f32 = v6.nat_w.iter().copied().sum();
            assert!(
                (raw_sum - 1.0).abs() < 1e-3 && (nat_sum - 1.0).abs() < 1e-3,
                "MetaCDF weights must sum to 1.0 (raw_sum={raw_sum}, nat_sum={nat_sum})"
            );
            assert_eq!(v6.grid.len(), 257);
            assert!(v6.mod_vocab_count > 100);
        }
        ModelBackend::V5(v5) => {
            assert!(
                !v5.models.is_empty(),
                "POE2M5 must contain >= 1 active 0..1 CDF model"
            );
            let raw_sum: f32 = v5.raw_w.iter().copied().sum();
            let nat_sum: f32 = v5.nat_w.iter().copied().sum();
            assert!(
                (raw_sum - 1.0).abs() < 1e-3 && (nat_sum - 1.0).abs() < 1e-3,
                "MetaCDF weights must sum to 1.0 (raw_sum={raw_sum}, nat_sum={nat_sum})"
            );
            assert_eq!(v5.grid.len(), 257);
            assert!(v5.mod_vocab_count > 100);
            assert!(m.fx_scale > 0.0 && m.fx_mu_ln.is_finite());
        }
        ModelBackend::V4(v4) => {
            assert!(
                !v4.models.is_empty(),
                "POE2M4 must contain >= 1 active 0..1 CDF model"
            );
            let raw_sum: f32 = v4.raw_w.iter().copied().sum();
            let nat_sum: f32 = v4.nat_w.iter().copied().sum();
            assert!(
                (raw_sum - 1.0).abs() < 1e-3 && (nat_sum - 1.0).abs() < 1e-3,
                "MetaCDF weights must sum to 1.0 (raw_sum={raw_sum}, nat_sum={nat_sum})"
            );
            assert_eq!(v4.grid.len(), 257);
        }
        ModelBackend::V3 { boosters, .. } => assert_eq!(boosters.len(), 8),
    }
}

#[test]
fn magic_and_superior_base_resolution_works() {
    let m = model_v3().unwrap();
    assert_eq!(
        m.normalize_base_name("Cruel Gemini Bow of the Lynx"),
        "gemini bow"
    );
    assert_eq!(m.normalize_base_name("Superior Gemini Bow"), "gemini bow");
    assert_eq!(
        m.normalize_base_name("Exceptional Sleek Jacket"),
        "sleek jacket"
    );
}

#[test]
fn catalyst_forgemarked_and_radius_features_sensible() {
    let ring_plain = "\
Item Class: Rings
Rarity: Rare
Test Band
Gold Ring
--------
Item Level: 81
--------
+65 to maximum Life
+35% to Fire Resistance
+30% to Cold Resistance";
    let ring_cat = "\
Item Class: Rings
Rarity: Rare
Test Band
Gold Ring
--------
Quality (Life Modifiers): +20% (augmented)
--------
Item Level: 81
--------
+65 to maximum Life
+35% to Fire Resistance
+30% to Cold Resistance";
    let p_plain = evaluate_v3_from_clipboard(
        ring_plain,
        "accessory.ring",
        "Rare",
        "Test Band",
        "Gold Ring",
    )
    .expect("plain ring");
    let p_cat =
        evaluate_v3_from_clipboard(ring_cat, "accessory.ring", "Rare", "Test Band", "Gold Ring")
            .expect("catalyst ring");
    assert!(
        p_cat.q50_ln > p_plain.q50_ln,
        "20% Life Catalyst should lift ring price: plain={} cat={}",
        p_plain.q50_ln,
        p_cat.q50_ln
    );
    assert!(p_cat.q10_ln <= p_cat.q25_ln && p_cat.q25_ln <= p_cat.q50_ln);
    assert!(p_cat.q50_ln <= p_cat.q75_ln && p_cat.q75_ln <= p_cat.q90_ln);
}

#[test]
fn malformed_and_unidentified_clipboards_safe() {
    assert!(
        evaluate_v3_from_clipboard(
            "Item Class: Rings\nRarity: Rare\nFoo\nGold Ring\n--------\nUnidentified",
            "accessory.ring",
            "Rare",
            "Foo",
            "Gold Ring"
        )
        .is_none()
    );
    assert!(
        evaluate_v3_from_clipboard(
            "Item Class: Rings\nRarity: Unique\nHeadhunter\nHeavy Belt",
            "accessory.belt",
            "Unique",
            "Headhunter",
            "Heavy Belt"
        )
        .is_none()
    );
    assert!(evaluate_v3_from_clipboard("", "currency", "Normal", "", "").is_none());
}

/// Run explicitly via: `cargo test --release -- --ignored --nocapture v3_parity_500_items_and_latency_bench`
/// or directly on the compiled release binary via `target/release/poe2-pob-overlay validate-v4-parity`.
#[test]
#[ignore]
fn v3_parity_500_items_and_latency_bench() {
    run_v4_parity_500_bench(None).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn r06_01_02_13_alt_ctrl_c_requires_multiline_reminder_and_bonded() {
    let plain = "\
Item Class: Body Armours
Rarity: Rare
Grim Shell
Silk Robe
--------
Energy Shield: 310 (augmented)
--------
Requires: Level 60, 121 Int
--------
Item Level: 81
--------
112% increased Energy Shield
+72 to maximum Life
+38% to Fire Resistance
+30 to Spirit (rune)
Bonded: +20% to Cold Resistance
+15% to Lightning Resistance (rune)";

    let alt_ctrl_c = "\
Item Class: Body Armours
Rarity: Rare
Grim Shell
Silk Robe
--------
Energy Shield: 310 (augmented)
--------
Requires: Level 60, 121 Int
--------
Item Level: 81
--------
{ Prefix Modifier \"Resplendent\" (Tier: 3) — Defences }
72(68-79)% increased Energy Shield
{ Prefix Modifier \"Seraphim's\" (Tier: 2) — Defences }
40(35-42)% increased Energy Shield
+14(12-16) to Stun Threshold
(Stun Threshold determines how much damage is needed to Stun you
and also increases your resistance against Heavy Stun)
{ Prefix Modifier \"Vigorous\" (Tier: 3) — Life }
+72(70-79) to maximum Life
{ Suffix Modifier \"of the Furnace\" (Tier: 2) — Elemental, Fire, Resistance }
+38(36-41)% to Fire Resistance (unscalable)
{ Rune Modifier }
+30(30) to Spirit (rune)
Bonded: +20% to Cold Resistance
+15% to Lightning Resistance (rune)";

    let ext_plain =
        extract_v3_from_clipboard(plain, "armour.chest", "Rare", "Grim Shell", "Silk Robe")
            .expect("plain extract");
    let ext_alt = extract_v3_from_clipboard(
        alt_ctrl_c,
        "armour.chest",
        "Rare",
        "Grim Shell",
        "Silk Robe",
    )
    .expect("alt extract");

    // R06-02: Single-line `Requires: Level 60, 121 Int` and inline `Requirements:`
    assert_eq!(ext_plain.req_level, 60);
    assert_eq!(ext_plain.req_int, 121);
    assert_eq!(ext_alt.req_level, 60);
    assert_eq!(ext_alt.req_int, 121);
    let inline_req = "Item Class: Wands\nRarity: Rare\nTest\nAttuned Wand\n--------\nRequirements: Level 52, 88 Int, 30 Dex\n--------\nItem Level: 75\n--------\n+2 to Level of all Spell Skills";
    let ext_req =
        extract_v3_from_clipboard(inline_req, "weapon.wand", "Rare", "Test", "Attuned Wand")
            .expect("inline req extract");
    assert_eq!(ext_req.req_level, 52);
    assert_eq!(ext_req.req_int, 88);
    assert_eq!(ext_req.req_dex, 30);

    // R06-01: Split hybrid+pure `% increased Energy Shield` (72 + 40 = 112) merged on Alt+Ctrl+C,
    // inline `(a-b)` / `(N)` and `(unscalable)` stripped.
    assert!(
        ext_alt
            .pure_exp_mods
            .iter()
            .any(|m| m == "112% increased Energy Shield"),
        "expected merged 112% increased Energy Shield, got: {:?}",
        ext_alt.pure_exp_mods
    );
    assert!(
        ext_alt
            .pure_exp_mods
            .iter()
            .any(|m| m == "+38% to Fire Resistance"),
        "expected stripped Fire Res without (a-b)/(unscalable), got: {:?}",
        ext_alt.pure_exp_mods
    );

    // R06-13: Wrapped multi-line `(reminder ...)` discarded, complete `Bonded:` + `(rune)` kept separate.
    assert!(
        !ext_alt
            .pure_exp_mods
            .iter()
            .any(|m| m.contains("Heavy Stun")),
        "multi-line reminder leaked into mods: {:?}",
        ext_alt.pure_exp_mods
    );
    assert!(
        ext_alt
            .rune_mods
            .iter()
            .any(|m| m == "+15% to Lightning Resistance (rune)"),
        "following (rune) line was mangled onto Bonded: line! rune_mods={:?}",
        ext_alt.rune_mods
    );

    // Verify dangling wrapped `Bonded:` still merges properly
    let dangling = "\
Item Class: Gloves
Rarity: Rare
Test
Linen Wraps
--------
Item Level: 75
--------
Bonded: Gain 10% of Damage as
Extra Fire Damage
+60 to maximum Life";
    let ext_dang =
        extract_v3_from_clipboard(dangling, "armour.gloves", "Rare", "Test", "Linen Wraps")
            .expect("dangling extract");
    assert!(
        ext_dang
            .pure_exp_mods
            .iter()
            .any(|m| m == "Bonded: Gain 10% of Damage as Extra Fire Damage"),
        "dangling Bonded wrap should merge: {:?}",
        ext_dang.pure_exp_mods
    );
}

#[test]
fn p04_01_06_v3_eval_modes_dto_and_streaming_fnv1a() {
    // Streaming zero-alloc fnv1a_32_parts must be bit-identical to fnv1a_32_salted
    for seed in [0u32, 1337, 0x9E37_79B9] {
        assert_eq!(
            fnv1a_32_parts(&[b"armour.boots", b"|", b"+# to maximum life"], seed),
            fnv1a_32_salted("armour.boots|+# to maximum life", seed)
        );
        assert_eq!(
            fnv1a_32_parts(&[b"m:", b"armour.boots", b":", b"e:+# to spirit"], seed),
            fnv1a_32_salted("m:armour.boots:e:+# to spirit", seed)
        );
    }

    // V3EvalMode::PointOnly & NatOnly match Full on their active outputs
    let clip = "\
Item Class: Boots
Rarity: Rare
Dusk Stride
Silk Slippers
--------
Energy Shield: 145
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+42% to Fire Resistance";
    let raw =
        extract_v3_from_clipboard(clip, "armour.boots", "Rare", "Dusk Stride", "Silk Slippers")
            .expect("boots extract");
    let full = evaluate_v3_raw_mode(&raw, V3EvalMode::Full).unwrap();
    let point = evaluate_v3_raw_mode(&raw, V3EvalMode::PointOnly).unwrap();
    let raw_pt = evaluate_v3_raw_mode(&raw, V3EvalMode::RawPointOnly).unwrap();
    let nat = evaluate_v3_raw_mode(&raw, V3EvalMode::NatOnly).unwrap();
    assert_eq!(point.q50_ln.to_bits(), full.q50_ln.to_bits());
    assert_eq!(point.nat_q50_ln.to_bits(), full.nat_q50_ln.to_bits());
    assert_eq!(raw_pt.q50_ln.to_bits(), full.q50_ln.to_bits());
    assert_eq!(nat.nat_q50_ln.to_bits(), full.nat_q50_ln.to_bits());

    // Typed TradeFetchItemDto matches untyped serde_json::Value bit-for-bit
    let item_val = serde_json::json!({
        "name": "Dusk Stride",
        "baseType": "Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "properties": [
            { "name": "Energy Shield", "values": [["145", 1]] }
        ],
        "explicitMods": [
            "30% increased Movement Speed",
            "+92 to maximum Life",
            "+42% to Fire Resistance"
        ],
        "extended": { "category": "armour", "subcategories": ["boots"] }
    });
    let dto: TradeFetchItemDto = serde_json::from_value(item_val.clone()).unwrap();
    let p_val = evaluate_v3_from_trade_json(&item_val, "armour.boots").unwrap();
    let p_dto = evaluate_v3_from_trade_item_dto(&dto, "armour.boots", V3EvalMode::Full).unwrap();
    assert_eq!(p_dto.q50_ln.to_bits(), p_val.q50_ln.to_bits());
    assert_eq!(p_dto.nat_q50_ln.to_bits(), p_val.nat_q50_ln.to_bits());
}

#[test]
fn p05_07_colonless_requires_matches_colon_requires_and_dto_php_shapes() {
    let with_colon = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Requires: Level 60, 121 Int
--------
Item Level: 81
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
+140 to maximum Mana";
    let without_colon = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Requires Level 60, 121 Int
--------
Item Level: 81
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
+140 to maximum Mana";

    let raw_c = extract_v3_from_clipboard(
        with_colon,
        "weapon.wand",
        "Rare",
        "Storm Rod",
        "Attuned Wand",
    )
    .expect("with colon");
    let raw_nc = extract_v3_from_clipboard(
        without_colon,
        "weapon.wand",
        "Rare",
        "Storm Rod",
        "Attuned Wand",
    )
    .expect("without colon");

    assert_eq!(raw_c.req_level, 60);
    assert_eq!(raw_c.req_int, 121);
    assert_eq!(raw_nc.req_level, 60);
    assert_eq!(raw_nc.req_int, 121);
    assert_eq!(raw_nc.pure_exp_mods, raw_c.pure_exp_mods);

    let pred_c = evaluate_v3_raw_mode(&raw_c, V3EvalMode::Full).expect("pred colon");
    let pred_nc = evaluate_v3_raw_mode(&raw_nc, V3EvalMode::Full).expect("pred colonless");
    assert_eq!(pred_nc.q50_ln.to_bits(), pred_c.q50_ln.to_bits());
    assert_eq!(pred_nc.nat_q50_ln.to_bits(), pred_c.nat_q50_ln.to_bits());

    // Multi-attribute colon-less line
    let all_reqs = "\
Item Class: Body Armours
Rarity: Rare
Titan Coat
Expert Waxed Jacket
--------
Requires Level 72, 65 Str, 44 Dex, 108 Int
--------
Item Level: 82
--------
+110 to maximum Life";
    let raw_all = extract_v3_from_clipboard(
        all_reqs,
        "armour.chest",
        "Rare",
        "Titan Coat",
        "Expert Waxed Jacket",
    )
    .expect("all reqs");
    assert_eq!(
        (
            raw_all.req_level,
            raw_all.req_str,
            raw_all.req_dex,
            raw_all.req_int
        ),
        (72, 65, 44, 108)
    );
    assert_eq!(raw_all.pure_exp_mods.len(), 1);

    // TradeFetchItemDto tolerates object category, PHP [], null fields, and numeric property values
    let exotic_item = serde_json::json!({
        "baseType": "Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "corrupted": null,
        "fractured": null,
        "category": { "armour": ["boots"] },
        "extended": [],
        "sockets": [null, { "type": "S", "attr": false }],
        "properties": [
            { "name": "Energy Shield", "values": [[145, 1]] },
            { "name": null, "values": [99, null] }
        ],
        "explicitMods": [null, "30% increased Movement Speed", "+92 to maximum Life"]
    });
    let dto: TradeFetchItemDto =
        serde_json::from_value(exotic_item).expect("exotic item dto must deserialize");
    assert_eq!(dto.category.as_deref(), Some("armour.boots"));
    assert!(dto.extended.is_none());
    assert!(!dto.corrupted);
    assert_eq!(dto.sockets.len(), 1);
    assert_eq!(dto.properties[0].values[0].0, "145");
    assert_eq!(dto.properties[1].values[0].0, "99");
    assert_eq!(dto.explicit_mods.len(), 2);
}

#[test]
fn v4_runs_cleanly_on_256kib_worker_stack() {
    // Warm OnceLock first on main test thread, then verify inference fits cleanly inside
    // a tight 256 KiB stack (regression guard against stack-overflow SIGSEGV on workers).
    let _ = model_v3().expect("model loads");
    let handle = std::thread::Builder::new()
        .name("v4-stack-test".to_string())
        .stack_size(256 * 1024)
        .spawn(|| {
            let clip = "\
Item Class: Wands
Rarity: Rare
Storm Spire
Attuned Wand
--------
Item Level: 82
--------
+4 to Level of all Lightning Spell Skills
88% increased Spell Damage
24% increased Cast Speed
Gain 22% of Damage as Extra Lightning Damage
+110 to maximum Mana";
            let raw = extract_v3_from_clipboard(
                clip,
                "weapon.wand",
                "Rare",
                "Storm Spire",
                "Attuned Wand",
            )
            .expect("wand extract");
            let full = evaluate_v3_raw_mode(&raw, V3EvalMode::Full).expect("full");
            let raw_pt = evaluate_v3_raw_mode(&raw, V3EvalMode::RawPointOnly).expect("raw_pt");
            let nat = evaluate_v3_raw_mode(&raw, V3EvalMode::NatOnly).expect("nat");
            assert!(
                full.q50_ln.is_finite() && full.q25_ln <= full.q50_ln && full.q50_ln <= full.q75_ln
            );
            assert_eq!(raw_pt.q50_ln.to_bits(), full.q50_ln.to_bits());
            assert_eq!(nat.nat_q50_ln.to_bits(), full.nat_q50_ln.to_bits());
        })
        .expect("spawn 256 KiB stack thread");
    handle
        .join()
        .expect("256 KiB worker stack evaluation must not overflow");
}

#[test]
fn v4_handles_extreme_overflow_and_nan_inputs_without_nan() {
    let mut x282 = [0.0f32; N_GBDT_V3];
    x282[0] = f32::NAN;
    x282[6] = 100.0; // ilv_n = 1.2
    x282[63] = 3.0e38; // plus_skills * 1.2 overflows f32 -> Inf before sanitization
    x282[242] = 3.0e38; // lin_h * 1.2 overflows f32
    x282[268] = f32::INFINITY;
    x282[270] = f32::NAN;
    let x306 = append_v4_interactions(&x282);
    assert!(
        x306.iter().all(|v| v.is_finite()),
        "append_v4_interactions must sanitize all 306 outputs to finite f32"
    );
    let m = model_v3().expect("model loads");
    if let ModelBackend::V5(ref v5) = m.backend {
        let mut x292 = [0.0f32; N_GBDT_V5_BASE];
        x292[0] = f32::NAN;
        x292[6] = 100.0;
        x292[63] = 3.0e38;
        x292[252] = 3.0e38;
        x292[278] = f32::INFINITY;
        x292[280] = f32::NAN;
        let x320 = v5_blocks::append_v5_interactions(&x292);
        assert!(
            x320.iter().all(|v| v.is_finite()),
            "append_v5_interactions must sanitize all 320 outputs to finite f32"
        );
        let extra10 = [
            f32::NAN,
            f32::INFINITY,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        let (q50, q25, q75, q10, q90, nat, fam_sig) = m.predict_v5(
            v5,
            &x282,
            &extra10,
            "armour.boots",
            &[],
            1.0,
            V3EvalMode::Full,
        );
        for (name, val) in [
            ("q50", q50),
            ("q25", q25),
            ("q75", q75),
            ("q10", q10),
            ("q90", q90),
            ("fam_sig", fam_sig),
            ("nat", nat),
        ] {
            assert!(
                val.is_finite(),
                "v5 {name} became non-finite on NaN/Inf input: {val}"
            );
        }
    } else if let ModelBackend::V4(ref v4) = m.backend {
        let mut x_bad = x306;
        x_bad[1] = f32::NAN;
        x_bad[2] = f32::INFINITY;
        let (q50, q25, q75, q10, q90, nat, fam_sig) =
            m.predict_v4(v4, &x_bad, 1.0, V3EvalMode::Full);
        for (name, val) in [
            ("q50", q50),
            ("q25", q25),
            ("q75", q75),
            ("q10", q10),
            ("q90", q90),
            ("fam_sig", fam_sig),
            ("nat", nat),
        ] {
            assert!(
                val.is_finite(),
                "{name} became non-finite on NaN/Inf input: {val}"
            );
        }
    }
}

#[test]
fn v4_parser_rejects_malformed_tree_bounds_and_cycles() {
    // Construct a minimal synthetic tree split buffer with (a) OOB feature, (b) cycle 0->0,
    // and (c) i32::MIN leaf ref; verify validate_standard_trees rejects every single one.
    let mut meta = [0u8; 12];
    meta[8..10].copy_from_slice(&1u16.to_le_bytes()); // n_sp = 1
    meta[10..12].copy_from_slice(&1u16.to_le_bytes()); // n_lv = 1
    let mk_split = |feat: u16, flags: u8, cw: u8, thr: u32, lref: i32, rref: i32| -> [u8; 16] {
        let mut s = [0u8; 16];
        s[0..2].copy_from_slice(&feat.to_le_bytes());
        s[2] = flags;
        s[3] = cw;
        s[4..8].copy_from_slice(&thr.to_le_bytes());
        s[8..12].copy_from_slice(&lref.to_le_bytes());
        s[12..16].copy_from_slice(&rref.to_le_bytes());
        s
    };
    let check = |sp: [u8; 16], n_bm: usize| -> bool {
        let mut buf = Vec::new();
        buf.extend_from_slice(&meta);
        buf.extend_from_slice(&sp);
        validate_standard_trees(&buf, 1, 1, 1, n_bm, 0, 12, N_GBDT_V4).is_some()
    };
    // Valid leaf-leaf split
    assert!(check(mk_split(0, 0, 0, 0, -1, -1), 0));
    // OOB feature index
    assert!(!check(mk_split(N_GBDT_V4 as u16, 0, 0, 0, -1, -1), 0));
    // Self-cycle 0 -> 0
    assert!(!check(mk_split(0, 0, 0, 0, 0, -1), 0));
    // i32::MIN leaf reference overflow
    assert!(!check(mk_split(0, 0, 0, 0, i32::MIN, -1), 0));
    // OOB leaf index (-2 -> leaf 1 >= n_lv=1)
    assert!(!check(mk_split(0, 0, 0, 0, -2, -1), 0));
    // OOB categorical bitmask
    assert!(!check(mk_split(0, 1, 2, 0, -1, -1), 1));
    assert!(check(mk_split(0, 1, 2, 0, -1, -1), 2));
}

#[test]
fn r5_3_explicit_trenchant_enchanter_headers_route_to_pure_exp_not_ench() {
    let clip = "\
Item Class: Bows
Rarity: Rare
Storm Horn
Gemini Bow
--------
Item Level: 82
--------
{ Enchant Modifier — Attack }
10% increased Attack Speed (enchant)
--------
{ Implicit Modifier — Attack }
Bow Attacks fire an additional Arrow (implicit)
--------
{ Prefix Modifier \"Trenchant\" (Tier: 2) — Damage, Physical }
145(135-154)% increased Physical Damage
{ Prefix Modifier \"Enchanter's\" (Tier: 1) — Mana }
+85(80-95) to maximum Mana
{ Suffix Modifier \"of Enchanting\" (Tier: 3) — Speed }
18(16-19)% increased Attack Speed
{ Fractured Prefix Modifier \"Trenchant\" (Tier: 1) — Damage, Physical }
Adds 20(18-22) to 38(35-40) Physical Damage
{ Desecrated Suffix Modifier \"of Enchanting\" (Tier: 2) — Critical }
+25(22-28)% to Critical Damage Bonus
{ Forgemarked Prefix Modifier \"Enchanter's\" (Tier: 1) — Elemental }
Adds 15(12-18) to 30(28-34) Fire Damage
{ Rune Modifier }
20% increased Physical Damage (rune)";

    let ext = extract_v3_from_clipboard(clip, "weapon.bow", "Rare", "Storm Horn", "Gemini Bow")
        .expect("bow extract");
    assert_eq!(
        ext.pure_exp_mods,
        vec![
            "145% increased Physical Damage",
            "+85 to maximum Mana",
            "18% increased Attack Speed",
        ],
        "Trenchant / Enchanter's / of Enchanting explicit headers must route to pure_exp_mods"
    );
    assert_eq!(ext.ench_mods, vec!["10% increased Attack Speed (enchant)"]);
    assert_eq!(
        ext.imp_mods,
        vec!["Bow Attacks fire an additional Arrow (implicit)"]
    );
    assert_eq!(
        ext.frac_mods,
        vec!["Adds 20 to 38 Physical Damage", "Adds 15 to 30 Fire Damage",]
    );
    assert_eq!(ext.desec_mods, vec!["+25% to Critical Damage Bonus"]);
    assert_eq!(ext.rune_mods, vec!["20% increased Physical Damage (rune)"]);
    assert!(ext.is_forgemarked);
}

#[test]
fn r5_7b_9b_and_p10_2_trade_forgemarked_jewel_sockets_and_fast_ref_divine() {
    let ref_fast = model_ref_divine_ex().expect("fast header ref_divine_ex");
    let m = model_v3().expect("model loads");
    assert_eq!(ref_fast.to_bits(), m.ref_divine_ex.to_bits());

    // Forgemarked domain/flag + all 4 jewel socket markers must match bit-for-bit between JSON & DTO
    let item_val = serde_json::json!({
        "name": "Ember Guard",
        "baseType": "Silk Robe",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "sockets": [
            { "type": "S" },
            { "type": "jewel" },
            { "type": "J" },
            { "attr": "J" },
            { "sColour": "J" }
        ],
        "explicitMods": [
            { "description": "+110 to maximum Life", "flags": { "forgemarked": true } },
            { "description": "+40% to Fire Resistance", "domain": "forgemarked" },
            "30% increased Energy Shield"
        ]
    });
    let dto: TradeFetchItemDto = serde_json::from_value(item_val.clone()).unwrap();
    let p_val = evaluate_v3_from_trade_json(&item_val, "armour.chest").unwrap();
    let p_dto = evaluate_v3_from_trade_item_dto(&dto, "armour.chest", V3EvalMode::Full).unwrap();
    assert_eq!(p_dto.q50_ln.to_bits(), p_val.q50_ln.to_bits());
    assert_eq!(p_dto.nat_q50_ln.to_bits(), p_val.nat_q50_ln.to_bits());
}

#[test]
fn v5_flask_charm_exceptional_clipboard_and_trade_dto_parity() {
    let flask_clip = "\
Item Class: Life Flasks
Rarity: Magic
Exceptional Ultimate Life Flask
--------
Quality: +21%
Recovers 1250 Life over 3.50 Seconds
Consumes 10 of 75 Charges on use
Currently has 75 Charges
--------
Requirements:
Level: 60
--------
Item Level: 82
--------
72% increased Amount Recovered
15% reduced Charges per use";
    let ext = extract_v3_from_clipboard(
        flask_clip,
        "flask.life",
        "Magic",
        "Exceptional Ultimate Life Flask",
        "",
    )
    .expect("flask.life extracts cleanly");
    assert!(ext.is_exceptional);
    assert!((ext.flask_rec_life - 1250.0).abs() < 1e-6);
    assert!((ext.flask_duration - 3.5).abs() < 1e-6);
    assert!((ext.flask_charges_used - 10.0).abs() < 1e-6);
    assert!((ext.flask_charges_max - 75.0).abs() < 1e-6);
    let p_clip = evaluate_v3_raw(&ext).expect("flask evaluates in POE2M5");
    assert!(p_clip.q10_ln <= p_clip.q25_ln && p_clip.q25_ln <= p_clip.q50_ln);
    assert!(p_clip.q50_ln <= p_clip.q75_ln && p_clip.q75_ln <= p_clip.q90_ln);

    let flask_json = serde_json::json!({
        "baseType": "Ultimate Life Flask",
        "ilvl": 82,
        "frameType": 1,
        "identified": true,
        "is_exceptional": true,
        "properties": [
            { "name": "Quality", "values": [["+21%", 1]] },
            { "name": "Recovers {0} Life over {1} Seconds", "values": [["1250", 1], ["3.50", 0]] },
            { "name": "Consumes {0} of {1} Charges on use", "values": [["10", 0], ["75", 0]] }
        ],
        "requirements": [{ "name": "Level", "values": [["60", 0]] }],
        "explicitMods": ["72% increased Amount Recovered", "15% reduced Charges per use"]
    });
    let dto: TradeFetchItemDto = serde_json::from_value(flask_json.clone()).unwrap();
    let p_json = evaluate_v3_from_trade_json(&flask_json, "flask").unwrap();
    let p_dto = evaluate_v3_from_trade_item_dto(&dto, "flask.life", V3EvalMode::Full).unwrap();
    assert_eq!(p_clip.q50_ln.to_bits(), p_json.q50_ln.to_bits());
    assert_eq!(p_dto.q50_ln.to_bits(), p_json.q50_ln.to_bits());

    let charm_clip = "\
Item Class: Charms
Rarity: Magic
Thawing Charm
--------
Lasts 3.30 Seconds
Consumes 40 of 40 Charges on use
--------
Requirements:
Level: 38
--------
Item Level: 75
--------
Used when you become Frozen (implicit)
--------
52% increased Charges gained";
    let p_charm =
        evaluate_v3_from_clipboard(charm_clip, "flask.charm", "Magic", "Thawing Charm", "")
            .expect("flask.charm evaluates in POE2M5");
    assert!(
        p_charm.q50_ln.is_finite()
            && p_charm.q25_ln <= p_charm.q50_ln
            && p_charm.q50_ln <= p_charm.q75_ln
    );
}

#[test]
fn v5_cqr_regimes_and_fx_elasticity_invariants() {
    use super::v5_blocks::{V5CqrConfig, apply_cqr_v5, assign_cqr_regime, fx_shift_v5};

    let ref_div = 368.8;
    assert_eq!(assign_cqr_regime(1.5_f64.ln(), 82.0, ref_div), 0); // Floor
    assert_eq!(assign_cqr_regime(10.0_f64.ln(), 40.0, ref_div), 1); // Leveling
    assert_eq!(assign_cqr_regime((10.0 * ref_div).ln(), 40.0, ref_div), 2); // High-Div overrides leveling
    assert_eq!(assign_cqr_regime(30.0_f64.ln(), 82.0, ref_div), 3); // Ordinary endgame

    let cfg = V5CqrConfig {
        mode: 2,
        g50: 0.0,
        g80: 0.0,
        r50: [-0.10, 0.05, -0.04, 0.02],
        r80: [0.02, 0.08, 0.01, 0.04],
    };
    let (p10, p25, p50, p75, p90) = apply_cqr_v5([1.0, 2.0, 3.0, 4.0, 5.0], 82.0, ref_div, &cfg);
    assert!(p10 <= p25 && p25 <= p50 - 0.06 && p50 + 0.06 <= p75 && p75 <= p90);

    // Sigmoid FX elasticity: 1 Ex floor barely moves, 50 Div item tracks Divine FX closely, strictly monotone
    let mu = (0.5 * ref_div).ln();
    let sc = 1.2;
    let live_div = ref_div * 2.0;
    let z_floor = 0.0; // 1 Ex
    let z_hi = (50.0 * ref_div).ln();
    let y_floor = fx_shift_v5(z_floor, live_div, ref_div, mu, sc);
    let y_hi = fx_shift_v5(z_hi, live_div, ref_div, mu, sc);
    assert!(
        (y_floor - z_floor) < 0.05,
        "1 Ex floor must stay anchored: {y_floor}"
    );
    assert!(
        ((y_hi - z_hi) - 2.0_f64.ln()).abs() < 0.03,
        "50 Div tail must scale ~2x: {y_hi}"
    );
    // Legacy v4 (`fx_scale == 0.0`) must apply exact uniform shift
    assert!((fx_shift_v5(z_floor, live_div, ref_div, 0.0, 0.0) - 2.0_f64.ln()).abs() < 1e-12);
}

fn push_align4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn push_f32s(buf: &mut Vec<u8>, vals: &[f32]) {
    for &v in vals {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_f16_const(buf: &mut Vec<u8>, count: usize, bits: u16) {
    for _ in 0..count {
        buf.extend_from_slice(&bits.to_le_bytes());
    }
    push_align4(buf);
}

fn test_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        let mut c = (crc ^ (byte as u32)) & 0xFF;
        for _ in 0..8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        crc = c ^ (crc >> 8);
    }
    !crc
}

fn synth_ple_block(buf: &mut Vec<u8>, n_f: u16, n_bins: u16, d_out: u16) {
    buf.extend_from_slice(&n_f.to_le_bytes());
    buf.extend_from_slice(&n_bins.to_le_bytes());
    buf.extend_from_slice(&d_out.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    for j in 0..n_f {
        buf.extend_from_slice(&j.to_le_bytes());
    }
    push_align4(buf);
    for _ in 0..n_f {
        for b in 0..=(n_bins as usize) {
            push_f32s(buf, &[b as f32]);
        }
    }
    push_f32s(
        buf,
        &vec![0.05f32; (n_f as usize) * (d_out as usize) * (n_bins as usize)],
    );
    push_f32s(buf, &vec![0.0f32; (n_f as usize) * (d_out as usize)]);
}

fn synth_be_layer(
    buf: &mut Vec<u8>,
    d_in: usize,
    d_out: usize,
    k_ens: usize,
    is_f16: bool,
    b_val: f32,
) {
    if is_f16 {
        push_f16_const(buf, d_out * d_in, 0x2E66); // ~0.025 in f16
    } else {
        push_f32s(buf, &vec![0.025f32; d_out * d_in]);
    }
    push_f32s(buf, &vec![1.0f32; k_ens * d_in]);
    push_f32s(buf, &vec![1.0f32; k_ens * d_out]);
    push_f32s(buf, &vec![b_val; k_ens * d_out]);
}

fn synth_v6_transformer(l1_bias: f32) -> Vec<u8> {
    let mut b = Vec::new();
    let (d_num, n_cats, cat_dim, mod_vocab, mod_emb_dim) = (319usize, 28, 16, 4, 8);
    let (d_model, n_heads, n_layers, d_ff, n_hl, n_reg, n_tail) = (16usize, 4, 2, 32, 8, 6, 4);
    for v in [
        d_num,
        n_cats,
        cat_dim,
        mod_vocab,
        mod_emb_dim,
        d_model,
        n_heads,
        n_layers,
        d_ff,
        n_hl,
        n_reg,
        n_tail,
    ] {
        b.extend_from_slice(&(v as u16).to_le_bytes());
    }
    push_f32s(&mut b, &vec![0.0f32; d_num]);
    push_f32s(&mut b, &vec![1.0f32; d_num]);
    let edges: Vec<f32> = (0..=n_hl).map(|i| -0.75 + (i as f32) * 1.5).collect();
    push_f32s(&mut b, &edges);
    synth_ple_block(&mut b, 2, 4, 2); // ple_out = 4
    let d_tab = d_num + cat_dim + 4;
    push_f16_const(&mut b, n_cats * cat_dim, 0x3000); // ~0.125
    // tab_enc
    push_f16_const(&mut b, 256 * d_tab, 0x2400);
    push_f32s(&mut b, &vec![0.0f32; 256]);
    push_f32s(&mut b, &vec![1.0f32; 256]);
    push_f32s(&mut b, &vec![0.0f32; 256]);
    push_f16_const(&mut b, 256 * 256, 0x2400);
    push_f32s(&mut b, &vec![0.0f32; 256]);
    push_f32s(&mut b, &vec![1.0f32; 256]);
    push_f32s(&mut b, &vec![0.0f32; 256]);
    // cls_proj
    push_f16_const(&mut b, d_model * 256, 0x2400);
    push_f32s(&mut b, &vec![0.0f32; d_model]);
    // mod_emb + mod_proj
    push_f16_const(&mut b, mod_vocab * mod_emb_dim, 0x3400);
    let d_mod_in = mod_emb_dim + 6 + cat_dim;
    push_f16_const(&mut b, d_model * d_mod_in, 0x2800);
    push_f32s(&mut b, &vec![0.0f32; d_model]);
    push_f32s(&mut b, &vec![1.0f32; d_model]);
    push_f32s(&mut b, &vec![0.0f32; d_model]);
    // blocks
    for _ in 0..n_layers {
        push_f32s(&mut b, &vec![1.0f32; d_model]);
        push_f32s(&mut b, &vec![0.0f32; d_model]);
        push_f16_const(&mut b, 3 * d_model * d_model, 0x2800);
        push_f32s(&mut b, &vec![0.0f32; 3 * d_model]);
        push_f16_const(&mut b, d_model * d_model, 0x2800);
        push_f32s(&mut b, &vec![0.0f32; d_model]);
        push_f32s(&mut b, &vec![1.0f32; d_model]);
        push_f32s(&mut b, &vec![0.0f32; d_model]);
        push_f16_const(&mut b, d_ff * d_model, 0x2800);
        push_f32s(&mut b, &vec![0.0f32; d_ff]);
        push_f16_const(&mut b, d_model * d_ff, 0x2800);
        push_f32s(&mut b, &vec![0.0f32; d_model]);
    }
    // tr_ln
    push_f32s(&mut b, &vec![1.0f32; d_model]);
    push_f32s(&mut b, &vec![0.0f32; d_model]);
    // fuse
    let d_fuse = 256 + 3 * d_model;
    push_f16_const(&mut b, 256 * d_fuse, 0x2400);
    push_f32s(&mut b, &vec![0.0f32; 256]);
    push_f32s(&mut b, &vec![1.0f32; 256]);
    push_f32s(&mut b, &vec![0.0f32; 256]);
    push_f16_const(&mut b, 192 * 256, 0x2400);
    push_f32s(&mut b, &vec![0.0f32; 192]);
    push_f32s(&mut b, &vec![1.0f32; 192]);
    push_f32s(&mut b, &vec![0.0f32; 192]);
    // heads
    push_f32s(&mut b, &vec![0.01f32; n_hl * 192]);
    push_f32s(&mut b, &vec![0.0f32; n_hl]);
    push_f32s(&mut b, &vec![0.01f32; 192]);
    push_f32s(&mut b, &[l1_bias]);
    push_f32s(&mut b, &vec![0.01f32; n_reg * 192]);
    push_f32s(&mut b, &[0.5, 0.2, 0.1, 0.0, -0.2, -0.4]);
    push_f32s(&mut b, &vec![0.01f32; n_tail * 192]);
    push_f32s(&mut b, &[0.0, -0.5, -1.0, -2.0]);
    push_align4(&mut b);
    b
}

fn synth_v5_tabm_automoe() -> Vec<u8> {
    let mut b = Vec::new();
    let (d_num, k_ens, n_cats, cat_dim, h1, h2, n_exp, flags) = (319usize, 2, 28, 8, 8, 8, 2, 3u16);
    for v in [d_num, k_ens, n_cats, cat_dim, h1, h2, n_exp, flags as usize] {
        b.extend_from_slice(&(v as u16).to_le_bytes());
    }
    push_f32s(&mut b, &[0.07f32, 0.20f32]);
    push_f32s(&mut b, &vec![0.0f32; d_num]);
    push_f32s(&mut b, &vec![1.0f32; d_num]);
    synth_ple_block(&mut b, 2, 4, 2); // +4
    // DeepSets block: vocab=4, emb=4, f=6, h=4, out=4 -> +12
    for v in [4u16, 4, 6, 4, 4, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    push_f16_const(&mut b, 16, 0x3000);
    push_f32s(&mut b, &[0.05f32; 4 * 10]);
    push_f32s(&mut b, &[0.0f32; 4]);
    push_f32s(&mut b, &[0.05f32; 4 * 4]);
    push_f32s(&mut b, &[0.0f32; 4]);
    push_f32s(&mut b, &[1.0f32; 12]);
    push_f32s(&mut b, &[0.0f32; 12]);
    // Trunk
    push_f16_const(&mut b, n_cats * cat_dim, 0x3000);
    synth_be_layer(&mut b, d_num + 16 + cat_dim, h1, k_ens, true, 0.0);
    push_f32s(&mut b, &vec![1.0f32; h1]);
    push_f32s(&mut b, &vec![0.0f32; h1]);
    synth_be_layer(&mut b, h1, h1, k_ens, true, 0.0);
    push_f32s(&mut b, &vec![1.0f32; h1]);
    push_f32s(&mut b, &vec![0.0f32; h1]);
    synth_be_layer(&mut b, h1, h2, k_ens, true, 0.0);
    push_f32s(&mut b, &vec![1.0f32; h2]);
    push_f32s(&mut b, &vec![0.0f32; h2]);
    // Heads
    synth_be_layer(&mut b, h2, n_exp, k_ens, false, 0.0);
    push_f32s(&mut b, &[1.5, 4.5, 1.5, 4.5]);
    synth_be_layer(&mut b, h2, n_exp, k_ens, false, 0.0);
    synth_be_layer(&mut b, h2, n_exp, k_ens, false, 0.0);
    push_f32s(&mut b, &vec![0.0f32; k_ens * n_exp]);
    push_align4(&mut b);
    b
}

fn synth_v5_tabm_hl_coral() -> Vec<u8> {
    let mut b = Vec::new();
    let (d_num, k_ens, n_cats, cat_dim, h1, h2, n_hl, n_coral, flags) =
        (319usize, 2, 28, 8, 8, 8, 4, 4, 1u16);
    for v in [d_num, k_ens, n_cats, cat_dim, h1, h2] {
        b.extend_from_slice(&(v as u16).to_le_bytes());
    }
    push_f32s(&mut b, &[0.65f32]);
    b.extend_from_slice(&(n_hl as u16).to_le_bytes());
    b.extend_from_slice(&(n_coral as u16).to_le_bytes());
    b.extend_from_slice(&flags.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    push_f32s(&mut b, &vec![0.0f32; d_num]);
    push_f32s(&mut b, &vec![1.0f32; d_num]);
    push_f32s(&mut b, &[-0.75, 2.0, 5.0, 8.0, 13.6]);
    push_f32s(&mut b, &[1.0, 3.0, 5.0, 7.0]);
    synth_ple_block(&mut b, 2, 4, 2); // +4
    push_f16_const(&mut b, n_cats * cat_dim, 0x3000);
    synth_be_layer(&mut b, d_num + 4 + cat_dim, h1, k_ens, true, 0.0);
    push_f32s(&mut b, &vec![1.0f32; h1]);
    push_f32s(&mut b, &vec![0.0f32; h1]);
    synth_be_layer(&mut b, h1, h1, k_ens, true, 0.0);
    push_f32s(&mut b, &vec![1.0f32; h1]);
    push_f32s(&mut b, &vec![0.0f32; h1]);
    synth_be_layer(&mut b, h1, h2, k_ens, true, 0.0);
    push_f32s(&mut b, &vec![1.0f32; h2]);
    push_f32s(&mut b, &vec![0.0f32; h2]);
    synth_be_layer(&mut b, h2, n_hl, k_ens, false, 0.0);
    synth_be_layer(&mut b, h2, 1, k_ens, false, 0.0);
    push_f32s(&mut b, &[1.0, 0.3, -0.3, -1.0, 1.0, 0.3, -0.3, -1.0]);
    push_align4(&mut b);
    b
}

fn synth_ord_cb() -> Vec<u8> {
    let mut b = Vec::new();
    let (n_th, depth) = (4u16, 2u16);
    b.extend_from_slice(&n_th.to_le_bytes());
    b.extend_from_slice(&depth.to_le_bytes());
    push_f32s(&mut b, &[1.0, 3.0, 5.0, 7.0]);
    for j in 0..n_th {
        push_f32s(&mut b, &[1.2 - (j as f32) * 0.7, 1.0]);
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 tree
        // 2 splits
        b.extend_from_slice(&6u16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        push_f32s(&mut b, &[50.0]);
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        push_f32s(&mut b, &[5.0]);
        push_f16_const(&mut b, 4, 0x3000);
    }
    push_align4(&mut b);
    b
}

fn synth_s2_standard_booster(split_feat: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&[0u8, 0, 0, 0]);
    push_f32s(&mut b, &[2.5]);
    for v in [1u32, 1, 2, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    // meta: sp_base=0, lv_base=0, n_sp=1, n_lv=2
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    // split: feat, flags=2 (default_left, <=), cw=0, thr=3.0, lref=-1, rref=-2
    b.extend_from_slice(&split_feat.to_le_bytes());
    b.extend_from_slice(&[2u8, 0]);
    b.extend_from_slice(&3.0f32.to_bits().to_le_bytes());
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.extend_from_slice(&(-2i32).to_le_bytes());
    push_f32s(&mut b, &[0.4, 1.1]);
    b
}

fn synth_s2_oblivious_booster(f0: u16, f1: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&[1u8, 0, 0, 0]);
    push_f32s(&mut b, &[0.15]); // bias
    b.extend_from_slice(&1u32.to_le_bytes()); // n_trees
    b.extend_from_slice(&2u32.to_le_bytes()); // depth
    b.extend_from_slice(&1.0f32.to_bits().to_le_bytes()); // scale
    b.extend_from_slice(&4u32.to_le_bytes()); // total_leaves
    b.extend_from_slice(&f0.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    push_f32s(&mut b, &[2.0]);
    b.extend_from_slice(&f1.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    push_f32s(&mut b, &[0.5]);
    push_f32s(&mut b, &[-0.1, 0.05, 0.12, 0.25]);
    b
}

fn build_synthetic_poe2m6_blob(tr_b: u16, s2_feat_count: u16, bad_s2_feat: u16) -> Vec<u8> {
    let seed = 42u32;
    let mut sec_static = Vec::new();
    sec_static.extend_from_slice(&0u32.to_le_bytes()); // bases
    sec_static.extend_from_slice(&0u32.to_le_bytes()); // n_base_names
    sec_static.extend_from_slice(&0u32.to_le_bytes()); // bnames_len
    sec_static.extend_from_slice(&0u32.to_le_bytes()); // mod_meta
    sec_static.extend_from_slice(&0u32.to_le_bytes()); // roll_q
    sec_static.extend_from_slice(&0u32.to_le_bytes()); // roll_ms

    let mut sec_lin = Vec::new();
    push_f32s(&mut sec_lin, &[2.0, 2.0, 2.0, 2.0]);
    push_f32s(&mut sec_lin, &[0.8f32; N_CATS + 1]);
    sec_lin.extend_from_slice(&0u32.to_le_bytes()); // tok_count

    let mut sec_te = Vec::new();
    push_f32s(&mut sec_te, &[2.5, 1.0]);
    sec_te.extend_from_slice(&0u32.to_le_bytes()); // te_count

    let mut sec_v6 = Vec::new();
    let n_s1 = 5u16;
    sec_v6.extend_from_slice(&17u16.to_le_bytes()); // n_grid
    sec_v6.extend_from_slice(&n_s1.to_le_bytes());
    push_f32s(&mut sec_v6, &[-0.75, 13.60]);
    push_f32s(&mut sec_v6, &[0.25, 0.25, 0.25, 0.15, 0.10]); // raw_w
    push_f32s(&mut sec_v6, &[1.0; 5]); // raw_temp
    push_f32s(&mut sec_v6, &[0.0, 0.0, 0.0, 0.0, 1.0]); // nat_w (NatOnly skips Tr + TabM + S2!)
    push_f32s(&mut sec_v6, &[1.0; 5]); // nat_temp
    sec_v6.extend_from_slice(&[2u8, 0, 0, 0]); // scaled_regime CQR
    push_f32s(&mut sec_v6, &[0.02, 0.04, 0.01, 0.03]);
    push_f32s(&mut sec_v6, &[0.05, 0.08, 0.04, 0.06]);

    let mut mv = vec![
        (fnv1a_32_salted("+# to maximum life", seed), 1u16),
        (fnv1a_32_salted("+#% to fire resistance", seed), 2u16),
    ];
    mv.sort_by_key(|e| e.0);
    sec_v6.extend_from_slice(&(mv.len() as u32).to_le_bytes());
    for (h, vid) in mv {
        sec_v6.extend_from_slice(&h.to_le_bytes());
        sec_v6.extend_from_slice(&vid.to_le_bytes());
        sec_v6.extend_from_slice(&0u16.to_le_bytes());
    }

    let push_s1 = |dst: &mut Vec<u8>, kind: u8, payload: &[u8]| {
        dst.extend_from_slice(&[kind, 0, 0, 0]);
        dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        dst.extend_from_slice(payload);
    };
    push_s1(
        &mut sec_v6,
        KIND_MOD_TRANSFORMER_V6,
        &synth_v6_transformer(2.8),
    );
    push_s1(
        &mut sec_v6,
        KIND_MOD_TRANSFORMER_V6,
        &synth_v6_transformer(3.2),
    );
    push_s1(&mut sec_v6, KIND_TABM_V5_AUTOMOE, &synth_v5_tabm_automoe());
    push_s1(
        &mut sec_v6,
        KIND_TABM_V5_HL_CORAL,
        &synth_v5_tabm_hl_coral(),
    );
    push_s1(&mut sec_v6, KIND_ORD_CATBOOST, &synth_ord_cb());
    push_align4(&mut sec_v6);

    // Stage-2 + Regime-Gated suffix
    for v in [0u16, tr_b, 2, 3, 6, 6] {
        sec_v6.extend_from_slice(&v.to_le_bytes());
    }
    push_f32s(&mut sec_v6, &[1.0 / 6.0; 6 * 6]);
    push_f32s(&mut sec_v6, &[0.05, 0.0, -0.02, 0.01, 0.03, -0.04]);
    sec_v6.extend_from_slice(&2u16.to_le_bytes()); // n_s2
    sec_v6.extend_from_slice(&s2_feat_count.to_le_bytes());
    sec_v6.extend_from_slice(&0u32.to_le_bytes());
    let s2_0 = synth_s2_standard_booster(bad_s2_feat);
    let s2_1 = synth_s2_oblivious_booster(323, 335);
    for (flags, blob) in [(0u8, s2_0), (1u8, s2_1)] {
        sec_v6.extend_from_slice(&[flags, 0, 0, 0]);
        sec_v6.extend_from_slice(&(blob.len() as u32).to_le_bytes());
        sec_v6.extend_from_slice(&blob);
        push_align4(&mut sec_v6);
    }

    let sec_static_off = 64u32;
    let sec_lin_off = sec_static_off + sec_static.len() as u32;
    let sec_te_off = sec_lin_off + sec_lin.len() as u32;
    let sec_v6_off = sec_te_off + sec_te.len() as u32;
    let total_bytes = sec_v6_off + sec_v6.len() as u32;

    let mut tail = Vec::new();
    for off in [sec_static_off, sec_lin_off, sec_te_off, sec_v6_off] {
        tail.extend_from_slice(&off.to_le_bytes());
    }
    push_f32s(&mut tail, &[0.0, -1.0]); // fx_mode = "none" (fx_sc < 0)
    tail.extend_from_slice(&sec_static);
    tail.extend_from_slice(&sec_lin);
    tail.extend_from_slice(&sec_te);
    tail.extend_from_slice(&sec_v6);
    let crc = test_crc32(&tail);

    let mut out = Vec::with_capacity(total_bytes as usize);
    out.extend_from_slice(b"POE2M6\0\0");
    out.extend_from_slice(&6u16.to_le_bytes());
    out.extend_from_slice(&(N_STATIC_V5 as u16).to_le_bytes());
    out.extend_from_slice(&(N_GBDT_V5 as u16).to_le_bytes());
    out.extend_from_slice(&n_s1.to_le_bytes());
    push_f32s(&mut out, &[368.5]);
    out.extend_from_slice(&seed.to_le_bytes());
    push_f32s(&mut out, &[0.03, 0.06]);
    out.extend_from_slice(&total_bytes.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&tail);
    assert_eq!(out.len(), total_bytes as usize);
    out
}

#[test]
fn poe2m6_synthetic_load_full_natonly_zero_mod_and_validation() {
    use super::features_pass1::ParsedMod;

    let blob: &'static [u8] =
        Box::leak(build_synthetic_poe2m6_blob(1, N_GBDT_V6 as u16, 320).into_boxed_slice());
    let model = Poe2M3Model::parse(blob).expect("synthetic POE2M6 binary must parse cleanly");
    assert!(matches!(model.backend, ModelBackend::V6(_)));
    assert_eq!(model.fx_scale, -1.0);

    let mut dense_static = [0.0f32; N_STATIC_V3];
    dense_static[0] = 2.0; // accessory.ring
    dense_static[6] = 82.0; // ilvl
    let extra10 = [0.0f32; 10];
    let roll_dense = [0.5f32; N_ROLL_V3];
    let te_hashes = [None; 7];

    // 1. 0-mod Normal item (`n_valid == 0` path in ModSetTransformer + DeepSets)
    let p_norm_full = model.predict(
        &dense_static,
        &extra10,
        &roll_dense,
        &[],
        &te_hashes,
        "accessory.ring",
        &[],
        V3EvalMode::Full,
    );
    let p_norm_pt = model.predict(
        &dense_static,
        &extra10,
        &roll_dense,
        &[],
        &te_hashes,
        "accessory.ring",
        &[],
        V3EvalMode::PointOnly,
    );
    let p_norm_raw = model.predict(
        &dense_static,
        &extra10,
        &roll_dense,
        &[],
        &te_hashes,
        "accessory.ring",
        &[],
        V3EvalMode::RawPointOnly,
    );
    let p_norm_nat = model.predict(
        &dense_static,
        &extra10,
        &roll_dense,
        &[],
        &te_hashes,
        "accessory.ring",
        &[],
        V3EvalMode::NatOnly,
    );
    for v in [
        p_norm_full.q10_ln,
        p_norm_full.q25_ln,
        p_norm_full.q50_ln,
        p_norm_full.q75_ln,
        p_norm_full.q90_ln,
        p_norm_full.nat_q50_ln,
        p_norm_full.family_sigma,
    ] {
        assert!(v.is_finite(), "non-finite POE2M6 Normal output: {v}");
    }
    assert!(
        p_norm_full.q10_ln <= p_norm_full.q25_ln
            && p_norm_full.q25_ln <= p_norm_full.q50_ln
            && p_norm_full.q50_ln <= p_norm_full.q75_ln
            && p_norm_full.q75_ln <= p_norm_full.q90_ln
    );
    assert_eq!(p_norm_pt.q50_ln.to_bits(), p_norm_full.q50_ln.to_bits());
    assert_eq!(
        p_norm_pt.nat_q50_ln.to_bits(),
        p_norm_full.nat_q50_ln.to_bits()
    );
    assert_eq!(p_norm_raw.q50_ln.to_bits(), p_norm_full.q50_ln.to_bits());
    assert_eq!(
        p_norm_nat.nat_q50_ln.to_bits(),
        p_norm_full.nat_q50_ln.to_bits()
    );
    // fx_mode = "none" (`fx_scale < 0`) must be a no-op across Divine FX changes
    assert_eq!(
        p_norm_full.fx_to_live(p_norm_full.q50_ln, 900.0).to_bits(),
        p_norm_full.q50_ln.to_bits()
    );

    // 2. Multi-mod Rare item + permutation invariance
    let mk_mod = |skel: &str, num_v: f64, pob_ratio: f64| ParsedMod {
        gid: 0,
        skel: skel.to_string(),
        num_v,
        pob_ratio,
        downside: false,
    };
    let mods_ab = vec![
        mk_mod("+# to maximum life", 85.0, 0.9),
        mk_mod("+#% to fire resistance", 40.0, 0.85),
    ];
    let mods_ba = vec![
        mk_mod("+#% to fire resistance", 40.0, 0.85),
        mk_mod("+# to maximum life", 85.0, 0.9),
    ];
    let p_ab = model.predict(
        &dense_static,
        &extra10,
        &roll_dense,
        &[],
        &te_hashes,
        "accessory.ring",
        &mods_ab,
        V3EvalMode::Full,
    );
    let p_ba = model.predict(
        &dense_static,
        &extra10,
        &roll_dense,
        &[],
        &te_hashes,
        "accessory.ring",
        &mods_ba,
        V3EvalMode::Full,
    );
    assert_eq!(p_ab.q50_ln.to_bits(), p_ba.q50_ln.to_bits());
    assert!(p_ab.family_sigma >= 0.0 && p_ab.family_sigma.is_finite());

    // 3. Single-Transformer (`tr_b == 0xFFFF`) + NaN/Inf resilience + 256 KiB stack check
    let blob_single: &'static [u8] =
        Box::leak(build_synthetic_poe2m6_blob(0xFFFF, N_GBDT_V6 as u16, 320).into_boxed_slice());
    let model_single = Poe2M3Model::parse(blob_single).expect("single-transformer POE2M6 loads");
    let handle = std::thread::Builder::new()
        .name("v6-stack-test".to_string())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut bad_static = [0.0f32; N_STATIC_V3];
            bad_static[0] = f32::NAN;
            bad_static[6] = f32::INFINITY;
            let p = model_single.predict(
                &bad_static,
                &[f32::NAN; 10],
                &[0.5; N_ROLL_V3],
                &[],
                &[None; 7],
                "accessory.ring",
                &mods_ab,
                V3EvalMode::Full,
            );
            assert!(p.q50_ln.is_finite() && p.nat_q50_ln.is_finite());
        })
        .expect("spawn v6 256 KiB stack thread");
    handle.join().expect("POE2M6 must fit in 256 KiB stack");

    // 4. Reject malformed `POE2M6` (wrong n_s2_feats or OOB Stage-2 split feature >= 336)
    let bad_nfeats: &'static [u8] =
        Box::leak(build_synthetic_poe2m6_blob(1, 320, 320).into_boxed_slice());
    assert!(Poe2M3Model::parse(bad_nfeats).is_none());
    let bad_split: &'static [u8] =
        Box::leak(build_synthetic_poe2m6_blob(1, N_GBDT_V6 as u16, 336).into_boxed_slice());
    assert!(Poe2M3Model::parse(bad_split).is_none());
}
