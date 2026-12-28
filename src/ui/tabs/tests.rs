use super::guide::{
    GuideUiState, format_preset_pill_label, guide_body_has_editable_entries,
    guide_source_is_expanded,
};
use super::price::{
    PriceDraft, apply_draft_filter_toggle, apply_draft_min_entry_edit, apply_min_entry_edit,
    apply_roll_ratio_to_draft, build_reprice_options, fair_histogram_bucket_index,
    format_item_roll_suffix, format_min_entry_value, price_body_has_editable_entries,
    should_reuse_price_draft, visible_filter_indices,
};
use super::price_queue::{
    DUMP_QUEUE_CAP, DumpQueueSort, PriceQueueUiState, cheapest_breakage_fix,
    dump_queue_verdict_class, format_ange_copy_price, format_breakage_fix_text,
    format_breakage_header_text,
};
use super::{
    format_buyer_affix_tags, format_meta_demand_header, format_meta_share_pct,
    format_price_meta_demand_line, format_weapon_set_role, should_show_meta_demand,
};
use crate::types::{
    AngeSafetyInfo, AutoFixOption, BaseCraftHint, BuildBreakageReport, ComparisonResult,
    PriceEstimate, PriceFilterSpec, PriceQueryOptions, SlotEvaluation,
};

fn spec(label: &str, item_value: f64, min_value: Option<f64>, enabled: bool) -> PriceFilterSpec {
    PriceFilterSpec {
        id: format!("stat.{label}"),
        label: label.to_string(),
        item_value,
        min_value,
        enabled,
        is_anchor: false,
    }
}

#[test]
fn filter_number_and_roll_suffix_formatting() {
    assert_eq!(format_min_entry_value(Some(153.0)), "153");
    assert_eq!(format_min_entry_value(Some(12.5)), "12.5");
    assert_eq!(format_min_entry_value(Some(0.0)), "0");
    assert_eq!(format_min_entry_value(None), "");
    assert_eq!(format_min_entry_value(Some(f64::NAN)), "");

    assert_eq!(
        format_item_roll_suffix(&spec("Armour", 153.0, Some(114.0), true)).as_deref(),
        Some("(153)")
    );
    assert_eq!(
        format_item_roll_suffix(&spec("+#% to Cold Resistance", 12.0, Some(9.0), false)).as_deref(),
        Some("(12%)")
    );
    assert_eq!(
        format_item_roll_suffix(&spec("Attacks per Second", 1.5, Some(1.1), true)).as_deref(),
        Some("(1.5)")
    );
    assert_eq!(
        format_item_roll_suffix(&spec("Hits cannot be Evaded", 0.0, None, false)),
        None
    );
}

#[test]
fn min_entry_edit_parses_clears_rejects_bad_and_auto_enables_disabled_rows() {
    let mut s = spec("+#% to Cold Resistance", 24.0, Some(18.0), false);

    // Typing a valid number into a disabled row auto-enables it and updates min_value.
    assert_eq!(apply_min_entry_edit(&mut s, "20"), Ok(true));
    assert!(s.enabled);
    assert_eq!(s.min_value, Some(20.0));

    // Typing another valid decimal on an already-enabled row keeps enabled without re-flagging.
    assert_eq!(apply_min_entry_edit(&mut s, "18.5"), Ok(false));
    assert!(s.enabled);
    assert_eq!(s.min_value, Some(18.5));

    // Blank clears min_value to None without toggling enabled state.
    assert_eq!(apply_min_entry_edit(&mut s, "   "), Ok(false));
    assert!(s.enabled);
    assert_eq!(s.min_value, None);

    // Invalid / negative / NaN / inf inputs fail and preserve prior min_value.
    s.min_value = Some(15.0);
    for bad in ["-5", "+5", "abc", "NaN", "inf"] {
        assert_eq!(apply_min_entry_edit(&mut s, bad), Err(()), "bad={bad}");
        assert_eq!(s.min_value, Some(15.0));
    }

    // Blank on a disabled row keeps it disabled.
    let mut off = spec("Armour", 153.0, Some(114.0), false);
    assert_eq!(apply_min_entry_edit(&mut off, ""), Ok(false));
    assert!(!off.enabled);
    assert_eq!(off.min_value, None);
}

#[test]
fn roll_ratio_recomputes_min_values_without_changing_enabled_state() {
    let mut draft = PriceDraft {
        filters: vec![
            spec("Armour", 200.0, Some(150.0), true),
            spec("+#% to Cold Resistance", 40.0, Some(30.0), false),
            spec("Attacks per Second", 1.6, Some(1.2), true),
            spec("Cleared Filter", 100.0, None, true),
            spec("Boolean Mod", 0.0, None, false),
        ],
        filters_edited: false,
        filters_expanded: false,
        same_base: false,
        instant_only: false,
        match_corrupted: false,
        min_roll_ratio: 0.75,
    };

    let updates = apply_roll_ratio_to_draft(&mut draft, 0.85);
    assert_eq!(draft.min_roll_ratio, 0.85);
    assert!(
        draft.filters_edited,
        "clicking roll ratio button marks draft dirty"
    );
    assert_eq!(
        updates,
        vec![
            (0, "170".to_string()),
            (1, "34".to_string()),
            (2, "1.3".to_string()),
        ]
    );
    assert_eq!(draft.filters[0].min_value, Some(170.0));
    assert!(draft.filters[0].enabled);
    // Disabled row's min_value is updated proportionally while remaining disabled!
    assert_eq!(draft.filters[1].min_value, Some(34.0));
    assert!(!draft.filters[1].enabled);
    assert_eq!(draft.filters[2].min_value, Some(1.3));
    // Explicitly cleared (None) and boolean (0.0) filters stay None.
    assert_eq!(draft.filters[3].min_value, None);
    assert_eq!(draft.filters[4].min_value, None);
}

#[test]
fn price_draft_filters_edited_controls_custom_filters_on_reprice() {
    let base_draft = PriceDraft {
        filters: vec![
            spec("Armour", 200.0, Some(150.0), true),
            spec("+#% to Fire Resistance", 30.0, Some(22.0), false),
        ],
        filters_edited: false,
        filters_expanded: false,
        same_base: false,
        instant_only: false,
        match_corrupted: false,
        min_roll_ratio: 0.75,
    };

    // Unedited Retry keeps custom_filters = None so auto-relaxation & fresh default filters work.
    let opts_retry = build_reprice_options(&base_draft);
    assert!(
        opts_retry.custom_filters.is_none(),
        "unedited Retry must NOT lock stale active_filters as custom_filters"
    );

    // Toggling search options (same_base / instant_only / match_corrupted) alone leaves
    // filters_edited = false so auto-relaxation stays enabled.
    let mut opt_only = base_draft.clone();
    opt_only.same_base = true;
    opt_only.instant_only = true;
    opt_only.match_corrupted = true;
    assert!(!opt_only.filters_edited);
    assert!(build_reprice_options(&opt_only).custom_filters.is_none());

    // Toggling a filter checkbox marks filters_edited = true and emits custom_filters.
    let mut toggled = base_draft.clone();
    assert_eq!(apply_draft_filter_toggle(&mut toggled, 1), Some(true));
    assert!(toggled.filters_edited);
    let toggled_opts = build_reprice_options(&toggled);
    assert!(toggled_opts.custom_filters.is_some());
    assert!(toggled_opts.custom_filters.unwrap()[1].enabled);

    // Invalid min_entry edit does NOT dirty filters_edited; valid edit DOES.
    let mut edited = base_draft.clone();
    assert_eq!(
        apply_draft_min_entry_edit(&mut edited, 0, "-9"),
        Some(Err(()))
    );
    assert!(!edited.filters_edited);
    assert!(build_reprice_options(&edited).custom_filters.is_none());
    assert_eq!(
        apply_draft_min_entry_edit(&mut edited, 0, "160"),
        Some(Ok(false))
    );
    assert!(edited.filters_edited);
    let edited_opts = build_reprice_options(&edited);
    assert_eq!(
        edited_opts.custom_filters.as_ref().unwrap()[0].min_value,
        Some(160.0)
    );

    // Clicking a ROLL ratio button marks filters_edited = true and sends scaled filters.
    let mut rolled = base_draft;
    apply_roll_ratio_to_draft(&mut rolled, 0.65);
    assert!(rolled.filters_edited);
    let rolled_opts = build_reprice_options(&rolled);
    assert_eq!(
        rolled_opts.custom_filters.as_ref().unwrap()[0].min_value,
        Some(130.0)
    );
}

#[test]
fn editable_entries_gating_matches_widget_construction() {
    let ok_price = PriceEstimate {
        ok: true,
        loading: false,
        ..Default::default()
    };
    let loading_price = PriceEstimate {
        ok: false,
        loading: true,
        ..Default::default()
    };

    // Zero-input Currency / Unique / Loading / Compact cards NEVER request OnDemand keyboard.
    assert!(!price_body_has_editable_entries(None, false, false, 3));
    assert!(!price_body_has_editable_entries(
        Some(&loading_price),
        false,
        false,
        3
    ));
    assert!(!price_body_has_editable_entries(
        Some(&ok_price),
        true,
        false,
        0
    ));
    assert!(!price_body_has_editable_entries(
        Some(&ok_price),
        false,
        false,
        0
    ));
    assert!(!price_body_has_editable_entries(
        Some(&ok_price),
        true,
        true,
        3
    ));

    // Both Equipment Price tab and price_only Rare Jewels/Tablets with filters DO build entries.
    assert!(price_body_has_editable_entries(
        Some(&ok_price),
        false,
        false,
        2
    ));
    assert!(price_body_has_editable_entries(
        Some(&ok_price),
        true,
        false,
        2
    ));
}

#[test]
fn price_draft_rehydration_preserves_custom_filters_across_retry_and_toggles() {
    let custom = vec![
        spec("Armour", 200.0, Some(165.0), true),
        spec("+#% to Fire Resistance", 35.0, Some(30.0), true),
    ];

    // 1. After a 429/error (or completed custom search), `show_price_update` clears PriceDraft
    //    and `build_price_body` re-hydrates via `PriceDraft::from_estimate`.
    //    `filters_edited` MUST stay `true` so clicking Retry or toggling Instant Only / Same Base
    //    does NOT silently drop the user's custom filters.
    let est_custom_err = PriceEstimate {
        ok: false,
        loading: false,
        error: Some("GGG Trade rate-limited — retry in 10s".to_string()),
        active_filters: custom.clone(),
        options: PriceQueryOptions {
            same_base: true,
            instant_only: false,
            match_corrupted: false,
            min_roll_ratio: 0.85,
            custom_filters: Some(custom.clone()),
        },
        ..Default::default()
    };
    let mut rehydrated = PriceDraft::from_estimate(&est_custom_err);
    assert!(
        rehydrated.filters_edited,
        "re-hydration must preserve filters_edited=true when custom_filters is Some"
    );
    let retry_opts = build_reprice_options(&rehydrated);
    assert_eq!(retry_opts.custom_filters.as_ref().map(Vec::len), Some(2));
    assert_eq!(
        retry_opts.custom_filters.as_ref().unwrap()[0].min_value,
        Some(165.0)
    );

    // Toggling search options (Instant Only / Corrupted) keeps custom_filters intact!
    rehydrated.instant_only = true;
    rehydrated.match_corrupted = true;
    let toggled_opts = build_reprice_options(&rehydrated);
    assert!(toggled_opts.instant_only);
    assert!(toggled_opts.match_corrupted);
    assert_eq!(toggled_opts.custom_filters.as_ref().map(Vec::len), Some(2));

    // 2. When `custom_filters` is None (default auto-filters), re-hydration keeps
    //    `filters_edited == false` so unedited Retry preserves auto-relaxation.
    let est_default_err = PriceEstimate {
        ok: false,
        loading: false,
        error: Some("GGG Trade rate-limited — retry in 10s".to_string()),
        active_filters: custom,
        options: PriceQueryOptions {
            custom_filters: None,
            ..Default::default()
        },
        ..Default::default()
    };
    let rehydrated_default = PriceDraft::from_estimate(&est_default_err);
    assert!(!rehydrated_default.filters_edited);
    assert!(
        build_reprice_options(&rehydrated_default)
            .custom_filters
            .is_none()
    );
}

#[test]
fn meta_demand_and_weapon_set_ui_helpers_format_compactly() {
    let atlas = crate::pob::archetypes::BuildArchetypeAtlas::embedded();
    let boots = r#"Item Class: Boots
Rarity: Rare
Gale Stride
Sekhema Sandals
--------
Evasion Rating: 310 (augmented)
Energy Shield: 195 (augmented)
--------
Item Level: 82
--------
35% increased Movement Speed
+38% to Fire Resistance
+40% to Cold Resistance
+24% to Chaos Resistance"#;
    let rep = atlas.match_clipboard_item(boots);
    assert!(should_show_meta_demand(&rep));
    let hdr = format_meta_demand_header(&rep);
    assert!(hdr.contains("Ladder"), "header={hdr}");
    assert!(hdr.contains("Builds"), "header={hdr}");
    let price_line = format_price_meta_demand_line(&rep).expect("price line");
    assert!(price_line.contains("Top Buyer:"), "price_line={price_line}");

    assert_eq!(format_meta_share_pct(31.4), "31%");
    assert_eq!(format_meta_share_pct(2.4), "2.4%");
    assert_eq!(format_meta_share_pct(0.05), "<0.1%");
    assert_eq!(format_weapon_set_role("clear_boss"), "Clear Boss");
    assert_eq!(format_weapon_set_role("frenzy_gen"), "Frenzy Gen");
    assert_eq!(
        format_buyer_affix_tags(&["Unique: Radiant Grief".to_string()]),
        "Radiant Grief"
    );
    assert_eq!(
        format_buyer_affix_tags(&[
            "pdps".to_string(),
            "melee_lvls".to_string(),
            "atk_spd".to_string()
        ]),
        "Phys DPS, +Melee"
    );
    assert_eq!(
        format_buyer_affix_tags(&["es".to_string(), "life".to_string()]),
        "ES, Life"
    );

    let junk = r#"Item Class: Boots
Rarity: Rare
Rusted Greaves
Iron Greaves
--------
Armour: 40
--------
+10 to maximum Life"#;
    let junk_rep = atlas.match_clipboard_item(junk);
    assert!(!should_show_meta_demand(&junk_rep));
}

#[test]
fn visible_filter_indices_prefers_enabled_when_collapsed_and_shows_all_when_expanded() {
    let filters = vec![
        spec("A", 10.0, Some(7.0), false),
        spec("B", 20.0, Some(15.0), true),
        spec("C", 30.0, Some(22.0), false),
        spec("D", 40.0, Some(30.0), true),
        spec("E", 50.0, Some(37.0), true),
    ];
    // Collapsed picks top 2 enabled filters (indices 1 and 3).
    assert_eq!(visible_filter_indices(&filters, false), vec![1, 3]);
    // Expanded returns every filter in original order.
    assert_eq!(visible_filter_indices(&filters, true), vec![0, 1, 2, 3, 4]);

    // Only 1 enabled filter -> picks that enabled filter first, then fills to 2 with first disabled.
    let one_on = vec![
        spec("A", 10.0, Some(7.0), false),
        spec("B", 20.0, Some(15.0), false),
        spec("C", 30.0, Some(22.0), true),
    ];
    assert_eq!(visible_filter_indices(&one_on, false), vec![2, 0]);

    // <= 2 filters always show all even when collapsed.
    let two = vec![
        spec("A", 10.0, Some(7.0), false),
        spec("B", 20.0, Some(15.0), false),
    ];
    assert_eq!(visible_filter_indices(&two, false), vec![0, 1]);
}

#[test]
fn price_draft_reuse_matches_options_custom_filters_when_active_filters_empty() {
    let custom = vec![
        spec("Armour", 200.0, Some(160.0), true),
        spec("+#% to Fire Resistance", 35.0, Some(28.0), true),
        spec("+# to maximum Life", 80.0, Some(60.0), false),
    ];
    let est_custom_only = PriceEstimate {
        ok: false,
        loading: false,
        active_filters: Vec::new(),
        options: PriceQueryOptions {
            custom_filters: Some(custom.clone()),
            ..Default::default()
        },
        ..Default::default()
    };

    let mut draft = PriceDraft::from_estimate(&est_custom_only);
    draft.filters_expanded = true;
    assert_eq!(draft.filters.len(), 3);

    let stored = ("raw-item-1".to_string(), draft);
    // Same item + empty active_filters + 3 custom_filters -> MUST reuse draft!
    assert!(should_reuse_price_draft(
        Some(&stored),
        "raw-item-1",
        &est_custom_only
    ));
    // Different item -> MUST NOT reuse.
    assert!(!should_reuse_price_draft(
        Some(&stored),
        "raw-item-2",
        &est_custom_only
    ));
    // Estimate with active_filters of different length -> MUST NOT reuse.
    let est_diff_len = PriceEstimate {
        active_filters: custom[..2].to_vec(),
        ..est_custom_only
    };
    assert!(!should_reuse_price_draft(
        Some(&stored),
        "raw-item-1",
        &est_diff_len
    ));
}

#[test]
fn guide_source_expansion_and_editable_entries_gating_and_preset_labels() {
    let mut st = GuideUiState::default();
    // Auto-expanded (with editable Entry) when no guide is linked
    assert!(guide_source_is_expanded(false, &st));
    assert!(guide_body_has_editable_entries(false, &st));

    // Auto-collapsed (zero editable Entry, never steals PoE 2 keyboard) when guide is linked cleanly
    assert!(!guide_source_is_expanded(true, &st));
    assert!(!guide_body_has_editable_entries(true, &st));

    // Auto-expanded when a fetch error is active even if a previous guide exists
    st.error = Some("Mobalytics blocked direct fetch".to_string());
    assert!(guide_source_is_expanded(true, &st));
    assert!(guide_body_has_editable_entries(true, &st));

    // Explicit manual collapse/expand overrides auto rules cleanly
    st.source_expanded = Some(false);
    assert!(!guide_source_is_expanded(false, &st));
    assert!(!guide_body_has_editable_entries(false, &st));

    st.error = None;
    st.source_expanded = Some(true);
    assert!(guide_source_is_expanded(true, &st));
    assert!(guide_body_has_editable_entries(true, &st));

    // Preset display labels normalize aliases cleanly
    assert_eq!(format_preset_pill_label("balanced"), "Preset: Balanced");
    assert_eq!(format_preset_pill_label("hc"), "Preset: Tank");
    assert_eq!(format_preset_pill_label("boss"), "Preset: DPS");
    assert_eq!(format_preset_pill_label("mapper"), "Preset: Speed");
}

#[allow(clippy::too_many_arguments)]
fn mk_queue_result(
    raw: &str,
    name: &str,
    base: &str,
    slot: &str,
    score: f64,
    fair_ex: f64,
    safe_floor_ex: f64,
    sleeper: bool,
    craft_base: bool,
) -> ComparisonResult {
    let mut ev = SlotEvaluation {
        slot: slot.to_string(),
        score,
        badge: if score >= 5.0 {
            "UPGRADE".into()
        } else {
            "VENDOR".into()
        },
        ..Default::default()
    };
    ev.tier_report = Some(crate::types::UpgradeTierReport {
        net_score: score,
        label: ev.badge.clone(),
        ..Default::default()
    });
    ComparisonResult {
        ok: true,
        candidate_raw: raw.to_string(),
        item_header: crate::types::ItemHeader {
            name: name.to_string(),
            base: base.to_string(),
            item_class: slot.to_string(),
            rarity: crate::types::ItemRarity::Rare,
        },
        best_slot_index: 0,
        slots: vec![ev],
        base_craft_hint: craft_base.then(|| BaseCraftHint {
            badge: "CRAFT BASE!".to_string(),
            ilvl: 82,
            worth_crafting: true,
            ..Default::default()
        }),
        price: Some(PriceEstimate {
            ok: fair_ex > 0.0,
            fair_ex,
            quick_sell_ex: fair_ex * 0.85,
            divine_ex_rate: 100.0,
            ange_safety: (safe_floor_ex > 0.0 || sleeper).then(|| AngeSafetyInfo {
                safe_floor_ex,
                patient_list_ex: safe_floor_ex * 1.25,
                is_meta_sleeper: sleeper,
                sleeper_reasons: if sleeper {
                    vec!["+5 Spell Skills".to_string()]
                } else {
                    Vec::new()
                },
                fixer_callout: None,
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn dump_queue_dedup_sorting_update_price_and_40_item_cap() {
    let mut q = PriceQueueUiState::default();

    // 1. Insert 3 distinct items
    q.upsert_from_result(&mk_queue_result(
        "raw_cheap",
        "Bramble Band",
        "Ruby Ring",
        "Ring 1",
        12.0,
        20.0,
        18.0,
        false,
        false,
    ));
    q.upsert_from_result(&mk_queue_result(
        "raw_sleeper",
        "Storm Wand",
        "Siphoning Wand",
        "Weapon 1",
        -4.0,
        160.0,
        145.0,
        true,
        false,
    ));
    q.upsert_from_result(&mk_queue_result(
        "raw_base",
        "Gale Stride",
        "Satin Slippers",
        "Boots",
        4.0,
        60.0,
        55.0,
        false,
        true,
    ));
    assert_eq!(q.len(), 3);

    // 2. Deduplication by candidate_raw updates in-place (count stays 3!)
    q.upsert_from_result(&mk_queue_result(
        "raw_cheap",
        "Bramble Band",
        "Ruby Ring",
        "Ring 1",
        15.0,
        30.0,
        28.0,
        false,
        false,
    ));
    assert_eq!(q.len(), 3);

    // 3. Async update_price refreshes Safe Ange floor & sleeper state
    let updated = q.update_price(
        "raw_base",
        &PriceEstimate {
            ok: true,
            fair_ex: 85.0,
            divine_ex_rate: 100.0,
            ange_safety: Some(AngeSafetyInfo {
                safe_floor_ex: 78.0,
                patient_list_ex: 95.0,
                is_meta_sleeper: false,
                sleeper_reasons: Vec::new(),
                fixer_callout: None,
            }),
            ..Default::default()
        },
    );
    assert!(updated);

    // 4. Sort by SafePrice: Storm Wand (145) > Gale Stride (78) > Bramble Band (28)
    q.sort = DumpQueueSort::SafePrice;
    let by_price: Vec<&str> = q
        .sorted_entries()
        .iter()
        .map(|e| e.item_name.as_str())
        .collect();
    assert_eq!(by_price, vec!["Storm Wand", "Gale Stride", "Bramble Band"]);

    // 5. Sort by Upgrade: Bramble Band (15) > Gale Stride (4) > Storm Wand (-4)
    q.sort = DumpQueueSort::Upgrade;
    let by_upg: Vec<&str> = q
        .sorted_entries()
        .iter()
        .map(|e| e.item_name.as_str())
        .collect();
    assert_eq!(by_upg, vec!["Bramble Band", "Gale Stride", "Storm Wand"]);

    // 6. Sort by CraftBase: Gale Stride (craft base) > Storm Wand (sleeper) > Bramble Band
    q.sort = DumpQueueSort::CraftBase;
    let by_base: Vec<&str> = q
        .sorted_entries()
        .iter()
        .map(|e| e.item_name.as_str())
        .collect();
    assert_eq!(by_base, vec!["Gale Stride", "Storm Wand", "Bramble Band"]);

    // 7. 40-item cap evicts oldest entries cleanly
    for i in 0..50 {
        q.upsert_from_result(&mk_queue_result(
            &format!("raw_bulk_{i}"),
            &format!("Bulk Item {i}"),
            "Ruby Ring",
            "Ring 1",
            1.0,
            10.0 + i as f64,
            9.0 + i as f64,
            false,
            false,
        ));
    }
    assert_eq!(q.len(), DUMP_QUEUE_CAP);
    assert!(q.entries.iter().any(|e| e.candidate_raw == "raw_bulk_49"));
    assert!(!q.entries.iter().any(|e| e.candidate_raw == "raw_bulk_0"));
}

#[test]
fn ange_copy_price_formats_clean_numeric_strings_and_never_undercuts() {
    assert_eq!(
        format_ange_copy_price(140.0, 100.0),
        ("1.4".to_string(), "1.4 Div".to_string())
    );
    assert_eq!(
        format_ange_copy_price(141.0, 100.0),
        ("1.5".to_string(), "1.5 Div".to_string())
    );
    assert_eq!(
        format_ange_copy_price(200.0, 100.0),
        ("2".to_string(), "2 Div".to_string())
    );
    assert_eq!(
        format_ange_copy_price(204.0, 100.0),
        ("2.1".to_string(), "2.1 Div".to_string())
    );
    assert_eq!(
        format_ange_copy_price(45.0, 100.0),
        ("45".to_string(), "45 Ex".to_string())
    );
    assert_eq!(
        format_ange_copy_price(45.2, 100.0),
        ("46".to_string(), "46 Ex".to_string())
    );
    assert_eq!(
        format_ange_copy_price(3.5, 100.0),
        ("3.5".to_string(), "3.5 Ex".to_string())
    );
    assert_eq!(
        format_ange_copy_price(3.51, 100.0),
        ("3.6".to_string(), "3.6 Ex".to_string())
    );
    assert_eq!(
        format_ange_copy_price(0.5, 100.0),
        ("0.5".to_string(), "0.5 Ex".to_string())
    );
    assert_eq!(
        format_ange_copy_price(0.511, 100.0),
        ("0.52".to_string(), "0.52 Ex".to_string())
    );
    assert_eq!(
        format_ange_copy_price(f64::NAN, 100.0),
        ("0".to_string(), "0 Ex".to_string())
    );
}

#[test]
fn dump_queue_keeps_loading_price_only_items_and_upserts_late_updates() {
    let mut q = PriceQueueUiState::default();

    // Loading price_only item (ok=false, loading=true) MUST NOT be dropped
    let loading_only = ComparisonResult {
        ok: false,
        price_only: true,
        candidate_raw: "raw_price_only_loading".to_string(),
        price: Some(PriceEstimate {
            ok: false,
            loading: true,
            item_name: "Astramentis".to_string(),
            base_name: "Stellar Amulet".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };
    q.upsert_from_result(&loading_only);
    assert_eq!(q.len(), 1);
    assert_eq!(q.entries[0].item_name, "Astramentis");
    assert_eq!(q.entries[0].effective_safe_ex(), 0.0);

    // Async PriceUpdate fills in Safe Ange floor
    assert!(q.update_price(
        "raw_price_only_loading",
        &PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 500.0,
            divine_ex_rate: 100.0,
            ange_safety: Some(AngeSafetyInfo {
                safe_floor_ex: 460.0,
                patient_list_ex: 550.0,
                is_meta_sleeper: false,
                sleeper_reasons: Vec::new(),
                fixer_callout: None,
            }),
            ..Default::default()
        },
    ));
    assert_eq!(q.entries[0].effective_safe_ex(), 460.0);

    // update_price ignores unknown loading placeholder, but upserts a final ok valuation
    assert!(!q.update_price(
        "raw_unknown_loading",
        &PriceEstimate {
            ok: true,
            loading: true,
            fair_ex: 50.0,
            ..Default::default()
        },
    ));
    assert_eq!(q.len(), 1);

    assert!(q.update_price(
        "raw_late_arrival",
        &PriceEstimate {
            ok: true,
            loading: false,
            item_name: "Headhunter".to_string(),
            base_name: "Heavy Belt".to_string(),
            fair_ex: 1200.0,
            divine_ex_rate: 100.0,
            ange_safety: Some(AngeSafetyInfo {
                safe_floor_ex: 1150.0,
                patient_list_ex: 1300.0,
                is_meta_sleeper: true,
                sleeper_reasons: vec!["Chase Unique".to_string()],
                fixer_callout: None,
            }),
            ..Default::default()
        },
    ));
    assert_eq!(q.len(), 2);
    assert_eq!(q.entries[1].item_name, "Headhunter");
    assert_eq!(q.entries[1].effective_safe_ex(), 1150.0);
    assert!(q.entries[1].is_sleeper);
}

#[test]
fn cheapest_breakage_fix_prefers_solves_all_then_lowest_cost() {
    let fixes = vec![
        AutoFixOption {
            label: "Partial cheap rune".into(),
            estimated_ex: 2.0,
            solves_all: false,
            detail: String::new(),
        },
        AutoFixOption {
            label: "Full expensive fix".into(),
            estimated_ex: 30.0,
            solves_all: true,
            detail: String::new(),
        },
        AutoFixOption {
            label: "Full cheap fix".into(),
            estimated_ex: 6.0,
            solves_all: true,
            detail: String::new(),
        },
    ];
    assert_eq!(
        cheapest_breakage_fix(&fixes).map(|f| f.label.as_str()),
        Some("Full cheap fix")
    );
}

#[test]
fn breakage_header_deduplicates_summary_and_omits_redundant_free() {
    let brk = BuildBreakageReport {
        has_hard_break: true,
        summary: "-93 Int · Fix: Respec 2 nodes (gold only)".to_string(),
        issues: vec![crate::types::BreakageIssue {
            kind: crate::types::BreakageKind::Attr,
            severity: crate::types::BreakageSeverity::Hard,
            label: "-93 Int".into(),
            detail: "Below gem requirement".into(),
        }],
        fixes: vec![AutoFixOption {
            label: "Swap 2 travel nodes to INT (gold only)".into(),
            estimated_ex: 0.0,
            solves_all: true,
            detail: String::new(),
        }],
    };
    assert_eq!(format_breakage_header_text(&brk), "✕ BREAKS: -93 Int");
    assert_eq!(
        format_breakage_fix_text(&brk.fixes[0], 100.0),
        "↳ Fix: Swap 2 travel nodes to INT (gold only)"
    );

    let soft_brk = BuildBreakageReport {
        has_hard_break: false,
        summary: "Cold Res 68%".into(),
        issues: vec![crate::types::BreakageIssue {
            kind: crate::types::BreakageKind::Resist,
            severity: crate::types::BreakageSeverity::Soft,
            label: "Cold Res 68%".into(),
            detail: String::new(),
        }],
        fixes: vec![AutoFixOption {
            label: "Socket Glacial Rune".into(),
            estimated_ex: 3.0,
            solves_all: true,
            detail: String::new(),
        }],
    };
    assert_eq!(
        format_breakage_header_text(&soft_brk),
        "! BREAKS: Cold Res 68%"
    );
    assert_eq!(
        format_breakage_fix_text(&soft_brk.fixes[0], 100.0),
        "↳ Fix: Socket Glacial Rune (~3 Ex)"
    );

    // Non-finite or negative estimated_ex must NOT append "(Free)"
    let unknown_cost = AutoFixOption {
        label: "Buy +30 Int ring".into(),
        estimated_ex: f64::NAN,
        solves_all: true,
        detail: String::new(),
    };
    assert_eq!(
        format_breakage_fix_text(&unknown_cost, 100.0),
        "↳ Fix: Buy +30 Int ring"
    );
    let inf_cost = AutoFixOption {
        estimated_ex: f64::INFINITY,
        ..unknown_cost
    };
    assert_eq!(
        format_breakage_fix_text(&inf_cost, 100.0),
        "↳ Fix: Buy +30 Int ring"
    );
}

#[test]
fn dump_queue_verdict_class_checks_negative_before_major_upgrade() {
    // R13-01: "▼▼ MAJOR DOWNGRADE" must NEVER render green ("safe" / "diff-pos")!
    assert_eq!(
        dump_queue_verdict_class("▼▼ MAJOR DOWNGRADE", false),
        Some("protect")
    );
    assert_eq!(
        dump_queue_verdict_class("▼▼ MAJOR DOWNGRADE", true),
        Some("diff-neg")
    );
    assert_eq!(
        dump_queue_verdict_class("✕ UNUSABLE", false),
        Some("protect")
    );
    assert_eq!(dump_queue_verdict_class("✕ BRICK", true), Some("diff-neg"));
    assert_eq!(dump_queue_verdict_class("VENDOR", false), Some("protect"));

    // Positive & locked upgrades still classify cleanly
    assert_eq!(
        dump_queue_verdict_class("▲▲ MAJOR UPGRADE", false),
        Some("safe")
    );
    assert_eq!(
        dump_queue_verdict_class("▲▲ MAJOR UPGRADE", true),
        Some("diff-pos")
    );
    assert_eq!(
        dump_queue_verdict_class("★ MASSIVE UPGRADE", false),
        Some("locked")
    );
    assert_eq!(
        dump_queue_verdict_class("🔒 MAJOR · Req Lv 78", false),
        Some("locked")
    );
    assert_eq!(dump_queue_verdict_class("◆ SIDEGRADE", false), Some("warn"));
}

#[test]
fn dump_queue_upsert_preserves_confirmed_live_safe_ange_during_loading_recheck() {
    // R13-02: re-copying an already live-valued item with a Stage 0 loading offline estimate
    // must preserve the confirmed live Safe Ange floor and sleeper state.
    let mut q = PriceQueueUiState::default();
    let live = mk_queue_result(
        "raw_wand",
        "Storm Wand",
        "Siphoning Wand",
        "Weapon 1",
        -4.0,
        160.0,
        145.0,
        true,
        false,
    );
    q.upsert_from_result(&live);
    assert_eq!(q.entries[0].effective_safe_ex(), 145.0);
    assert!(q.entries[0].is_sleeper);

    // Incoming Stage 0 offline estimate has loading=true & lower provisional value (40 Ex)
    let mut loading_recheck = mk_queue_result(
        "raw_wand",
        "Storm Wand",
        "Siphoning Wand",
        "Weapon 1",
        -4.0,
        40.0,
        35.0,
        false,
        false,
    );
    loading_recheck.price.as_mut().unwrap().loading = true;
    q.upsert_from_result(&loading_recheck);
    assert_eq!(q.len(), 1);
    assert_eq!(
        q.entries[0].effective_safe_ex(),
        145.0,
        "confirmed live Safe Ange floor must survive incoming loading=true placeholder"
    );
    assert!(q.entries[0].is_sleeper);
    assert_eq!(q.entries[0].sleeper_tag.as_deref(), Some("+5 Spell Skills"));
}

#[test]
fn fair_histogram_bucket_index_uses_half_open_boundaries_for_single_match() {
    use crate::types::PriceBucket;
    let buckets = vec![
        PriceBucket {
            label: "10–20 Ex".into(),
            min_ex: 10.0,
            max_ex: 20.0,
            count: 3,
            instant_count: 2,
        },
        PriceBucket {
            label: "20–30 Ex".into(),
            min_ex: 20.0,
            max_ex: 30.0,
            count: 5,
            instant_count: 4,
        },
        PriceBucket {
            label: "30–40 Ex".into(),
            min_ex: 30.0,
            max_ex: 40.0,
            count: 2,
            instant_count: 1,
        },
    ];
    // R13-04: boundary 20.0 belongs ONLY to bucket 1 [20, 30), never both 0 and 1
    assert_eq!(fair_histogram_bucket_index(&buckets, 10.0), Some(0));
    assert_eq!(fair_histogram_bucket_index(&buckets, 19.99), Some(0));
    assert_eq!(fair_histogram_bucket_index(&buckets, 20.0), Some(1));
    assert_eq!(fair_histogram_bucket_index(&buckets, 30.0), Some(2));
    // Final bucket is closed [30, 40] so exact upper bound still matches
    assert_eq!(fair_histogram_bucket_index(&buckets, 40.0), Some(2));
    assert_eq!(fair_histogram_bucket_index(&buckets, 9.9), None);
    assert_eq!(fair_histogram_bucket_index(&buckets, 40.1), None);
    assert_eq!(fair_histogram_bucket_index(&buckets, f64::NAN), None);
}
