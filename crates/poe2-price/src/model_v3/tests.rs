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
    if let ModelBackend::V4(ref v4) = m.backend {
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
