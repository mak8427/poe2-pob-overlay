use super::ActiveTab;
use super::render::{
    any_drawer_expanded_for, apply_archetype_update_to_history, apply_guide_update_to_history,
    cancel_loading_for_candidate, clear_other_history_loading, reconcile_wallet_update,
    record_price_generation, result_supports_drawer, should_accept_price_event,
    should_use_on_demand_keyboard, summary_price_signature,
};
use super::window::{
    css_cache_key, dock_flip_glyph, estimate_layout_height, flip_anchor_horizontal,
};
use crate::config::UiConfig;
use crate::craft::WalletState;
use crate::runtime::Generation;
use crate::types::{
    ComparisonResult, GuideItemMatch, GuideProgress, PriceEstimate, SlotEvaluation,
};
use crate::ui::craft_tab::{compute_expanded_scroll_max_height, expanded_chrome_headroom};
use crate::ui::format::DEEP_TAB_MAX_H;
use crate::ui::scaling::{self, MonitorMetrics, resolved_window_top_left};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

fn make_hist_item(raw: &str, ok: bool, loading: bool, fair_ex: f64) -> Rc<ComparisonResult> {
    Rc::new(ComparisonResult {
        ok: true,
        candidate_raw: raw.to_string(),
        price: Some(PriceEstimate {
            ok,
            loading,
            fair_ex,
            ..Default::default()
        }),
        ..Default::default()
    })
}

#[test]
fn clear_other_history_loading_clears_superseded_spinners_only() {
    let mut history = VecDeque::new();
    history.push_back(make_hist_item("item_a", false, true, 0.0));
    history.push_back(make_hist_item("item_b", true, true, 42.0));
    history.push_back(make_hist_item("item_c", false, true, 0.0));

    clear_other_history_loading(&mut history, Some("item_c"));

    assert!(!history[0].price.as_ref().unwrap().loading);
    assert!(!history[0].price.as_ref().unwrap().ok);
    // Existing priced item keeps its prior ok=true & fair_ex when loading is cleared
    assert!(!history[1].price.as_ref().unwrap().loading);
    assert!(history[1].price.as_ref().unwrap().ok);
    assert_eq!(history[1].price.as_ref().unwrap().fair_ex, 42.0);
    // Active item_c stays loading
    assert!(history[2].price.as_ref().unwrap().loading);

    // Passing None (e.g., show_result with loading=false for a duplicate item_c) clears ALL
    // stale spinners including older duplicates of item_c.
    clear_other_history_loading(&mut history, None);
    assert!(!history[2].price.as_ref().unwrap().loading);
}

#[test]
fn dock_flip_toggles_horizontal_edges_and_glyphs() {
    assert_eq!(flip_anchor_horizontal("top-right"), "top-left");
    assert_eq!(flip_anchor_horizontal("top-left"), "top-right");
    assert_eq!(flip_anchor_horizontal("bottom-right"), "bottom-left");
    assert_eq!(flip_anchor_horizontal("bottom-left"), "bottom-right");
    assert_eq!(dock_flip_glyph("top-right"), "◧");
    assert_eq!(dock_flip_glyph("bottom-right"), "◧");
    assert_eq!(dock_flip_glyph("top-left"), "◨");
    assert_eq!(dock_flip_glyph("bottom-left"), "◨");
}

#[test]
fn generation_guard_rejects_stale_cancel_after_fresh_retry() {
    let mut gens = HashMap::new();
    let g1 = Generation::from_raw(1);
    let g2 = Generation::from_raw(2);
    record_price_generation(&mut gens, "item_a", g1);
    assert!(should_accept_price_event(&gens, "item_a", g1));

    // User clicks Retry -> UI bumps generation to 2 for item_a.
    record_price_generation(&mut gens, "item_a", g2);
    // Delayed PriceCancelled or PriceUpdate from Job 1 MUST be rejected!
    assert!(!should_accept_price_event(&gens, "item_a", g1));
    // Job 2 events are accepted.
    assert!(should_accept_price_event(&gens, "item_a", g2));
    // Unrelated item_b is unaffected.
    assert!(should_accept_price_event(&gens, "item_b", g1));
}

#[test]
fn apply_guide_update_clears_and_syncs_across_history_and_removes_stale_matches() {
    let make_gp = |src: &str, stage_idx: usize, stage_name: &str| GuideProgress {
        guide_title: format!("Guide {src}"),
        source_url: src.to_string(),
        active_stage_index: stage_idx,
        active_stage_name: stage_name.to_string(),
        ..Default::default()
    };
    let make_item = |raw: &str, gp: Option<GuideProgress>, match_pct: i64| {
        Rc::new(ComparisonResult {
            ok: true,
            candidate_raw: raw.to_string(),
            guide_progress: gp,
            slots: vec![SlotEvaluation {
                slot: "Helmet".to_string(),
                guide_match: Some(GuideItemMatch {
                    match_pct,
                    summary: format!("{match_pct}%"),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        })
    };

    let gp1 = make_gp("https://pobb.in/guide1", 0, "Act 1");
    let mut history = VecDeque::new();
    history.push_back(make_item("item_a", Some(gp1.clone()), 80));
    history.push_back(make_item("item_b", Some(gp1.clone()), 60));
    let mut current = Some(Rc::clone(&history[1]));

    // Switching stage on item_b updates item_b's guide_match AND clears stale match on item_a.
    let gp1_s2 = make_gp("https://pobb.in/guide1", 1, "Endgame");
    let new_match = GuideItemMatch {
        match_pct: 95,
        summary: "95%".to_string(),
        ..Default::default()
    };
    assert!(apply_guide_update_to_history(
        &mut history,
        1,
        &mut current,
        Some(gp1_s2.clone()),
        &[("Helmet".to_string(), Some(new_match))],
        "item_b",
    ));
    assert_eq!(
        history[1].slots[0].guide_match.as_ref().unwrap().match_pct,
        95
    );
    assert_eq!(
        current.as_ref().unwrap().slots[0]
            .guide_match
            .as_ref()
            .unwrap()
            .match_pct,
        95
    );
    assert_eq!(
        history[0]
            .guide_progress
            .as_ref()
            .unwrap()
            .active_stage_index,
        1
    );
    assert!(
        history[0].slots[0].guide_match.is_none(),
        "stale guide_match on non-target history entry must be cleared on stage switch"
    );

    // Clearing the guide (None) wipes guide_progress AND slot.guide_match across ALL entries.
    assert!(apply_guide_update_to_history(
        &mut history,
        1,
        &mut current,
        None,
        &[],
        "",
    ));
    assert!(history[0].guide_progress.is_none());
    assert!(history[1].guide_progress.is_none());
    assert!(current.as_ref().unwrap().guide_progress.is_none());
    assert!(history[1].slots[0].guide_match.is_none());
    assert!(current.as_ref().unwrap().slots[0].guide_match.is_none());
}

#[test]
fn cancel_loading_for_candidate_updates_matching_history_and_current() {
    let mut history = VecDeque::new();
    history.push_back(make_hist_item("item_a", false, true, 0.0));
    history.push_back(make_hist_item("item_b", false, true, 0.0));
    let mut current = Some(Rc::clone(&history[0]));

    assert!(cancel_loading_for_candidate(
        &mut history,
        0,
        &mut current,
        "item_a"
    ));
    assert!(!history[0].price.as_ref().unwrap().loading);
    assert!(!current.as_ref().unwrap().price.as_ref().unwrap().loading);
    // Unrelated item_b remains untouched
    assert!(history[1].price.as_ref().unwrap().loading);

    // Cancelling a non-current item clears history without marking current changed
    assert!(!cancel_loading_for_candidate(
        &mut history,
        0,
        &mut current,
        "item_b"
    ));
    assert!(!history[1].price.as_ref().unwrap().loading);
}

#[test]
fn on_demand_keyboard_requires_visible_hovered_and_editable_entries() {
    assert!(should_use_on_demand_keyboard(true, true, true));
    assert!(!should_use_on_demand_keyboard(false, true, true));
    assert!(!should_use_on_demand_keyboard(true, false, true));
    assert!(!should_use_on_demand_keyboard(true, true, false));
    assert!(!should_use_on_demand_keyboard(false, false, false));
}

#[test]
fn apply_guide_update_detects_gem_equipped_flips_and_passive_node_swaps() {
    use crate::types::{GuidePassiveNode, GuideSkillCheck, GuideSkillGroupCheck};

    let base_gp = GuideProgress {
        guide_title: "Titan Guide".to_string(),
        source_url: "https://pobb.in/titan".to_string(),
        active_stage_index: 0,
        active_stage_name: "Endgame".to_string(),
        allocated_in_stage: 50,
        total_in_stage: 60,
        next_nodes: vec![GuidePassiveNode {
            id: 1001,
            name: "Titanic Might".to_string(),
            node_type: "Notable".to_string(),
            stats: vec!["+10% Armour".to_string()],
        }],
        skill_groups: vec![GuideSkillGroupCheck {
            active_name: "Shield Wall".to_string(),
            active_equipped: true,
            supports: vec![GuideSkillCheck {
                name: "Brutality".to_string(),
                is_support: true,
                equipped: false,
            }],
        }],
        ..Default::default()
    };

    let mut history = VecDeque::new();
    history.push_back(Rc::new(ComparisonResult {
        ok: true,
        candidate_raw: "item_a".to_string(),
        guide_progress: Some(base_gp.clone()),
        slots: vec![SlotEvaluation {
            slot: "Helmet".to_string(),
            guide_match: Some(GuideItemMatch {
                match_pct: 75,
                summary: "75%".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }));
    let mut current = Some(Rc::clone(&history[0]));

    // Identical GuideProgress is a clean no-op.
    assert!(!apply_guide_update_to_history(
        &mut history,
        0,
        &mut current,
        Some(base_gp.clone()),
        &[],
        "",
    ));

    // 1. Equipping a support gem (same lengths, same counts, only `equipped` flips false->true)
    //    MUST trigger an immediate Guide tab refresh while preserving slot.guide_match!
    let mut gp_gem_equipped = base_gp.clone();
    gp_gem_equipped.skill_groups[0].supports[0].equipped = true;
    assert!(apply_guide_update_to_history(
        &mut history,
        0,
        &mut current,
        Some(gp_gem_equipped.clone()),
        &[],
        "",
    ));
    assert!(
        current
            .as_ref()
            .unwrap()
            .guide_progress
            .as_ref()
            .unwrap()
            .skill_groups[0]
            .supports[0]
            .equipped
    );
    assert_eq!(
        current.as_ref().unwrap().slots[0]
            .guide_match
            .as_ref()
            .unwrap()
            .match_pct,
        75,
        "same-stage gem update must preserve existing slot guide_match"
    );

    // 2. Swapping a passive node (same allocated_in_stage, same next_nodes.len(), different node)
    //    MUST also trigger an immediate Guide tab refresh!
    let mut gp_node_swapped = gp_gem_equipped;
    gp_node_swapped.next_nodes[0].id = 2002;
    gp_node_swapped.next_nodes[0].name = "Juggernaut".to_string();
    assert!(apply_guide_update_to_history(
        &mut history,
        0,
        &mut current,
        Some(gp_node_swapped),
        &[],
        "",
    ));
    assert_eq!(
        current
            .as_ref()
            .unwrap()
            .guide_progress
            .as_ref()
            .unwrap()
            .next_nodes[0]
            .id,
        2002
    );
}

#[test]
fn apply_archetype_update_shares_rc_skips_unchanged_and_tracks_primary_toggle() {
    use crate::pob::archetypes::{ArchetypeMatch, BuildArchetypeReport, ComboState, ComboStatus};

    let mut history = VecDeque::new();
    history.push_back(Rc::new(ComparisonResult {
        ok: true,
        candidate_raw: "raw-item-1".to_string(),
        ..Default::default()
    }));
    let mut current = Some(Rc::clone(&history[0]));

    // 1. None update (e.g. failed sync) is a clean no-op
    assert_eq!(
        apply_archetype_update_to_history(&mut history, 0, &mut current, None),
        (false, false)
    );
    assert!(Rc::ptr_eq(&history[0], current.as_ref().unwrap()));

    // 2. None -> Some(primary) reports (changed=true, primary_toggled=true) and re-shares Rc
    let rep1 = BuildArchetypeReport {
        primary: Some(ArchetypeMatch {
            id: "eviscerate_master_at_arms".to_string(),
            name: "Eviscerate Master at Arms".to_string(),
            ascendancy: "Master at Arms".to_string(),
            meta_share_pct: 15.6,
            confidence: 88.0,
            ..Default::default()
        }),
        combos: vec![ComboStatus {
            name: "Engage -> Eviscerate".to_string(),
            role: "boss".to_string(),
            state: ComboState::Partial,
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(
        apply_archetype_update_to_history(&mut history, 0, &mut current, Some(rep1.clone())),
        (true, true)
    );
    assert!(
        Rc::ptr_eq(&history[0], current.as_ref().unwrap()),
        "current_result must re-share Rc with active history entry"
    );

    // 3. Identical report on subsequent background sync is a clean no-op (no HUD teardown!)
    assert_eq!(
        apply_archetype_update_to_history(&mut history, 0, &mut current, Some(rep1.clone())),
        (false, false)
    );
    assert!(Rc::ptr_eq(&history[0], current.as_ref().unwrap()));

    // 4. Combo state change with same primary presence reports (changed=true, primary_toggled=false)
    let mut rep2 = rep1;
    rep2.combos[0].state = ComboState::Active;
    assert_eq!(
        apply_archetype_update_to_history(&mut history, 0, &mut current, Some(rep2.clone())),
        (true, false)
    );
    assert!(Rc::ptr_eq(&history[0], current.as_ref().unwrap()));
    assert_eq!(
        current.as_ref().unwrap().archetype_report.as_ref(),
        Some(&rep2)
    );
}

#[test]
fn unified_drawer_expansion_requires_matching_active_tab() {
    assert!(!any_drawer_expanded_for(
        ActiveTab::Summary,
        true,
        true,
        true,
        false
    ));
    assert!(!any_drawer_expanded_for(
        ActiveTab::Breakdown,
        true,
        true,
        true,
        false
    ));
    assert!(!any_drawer_expanded_for(
        ActiveTab::FullPob,
        true,
        true,
        true,
        false
    ));

    assert!(any_drawer_expanded_for(
        ActiveTab::Craft,
        true,
        false,
        false,
        false
    ));
    assert!(!any_drawer_expanded_for(
        ActiveTab::Craft,
        false,
        true,
        true,
        false
    ));

    assert!(any_drawer_expanded_for(
        ActiveTab::Guide,
        false,
        true,
        false,
        false
    ));
    assert!(!any_drawer_expanded_for(
        ActiveTab::Guide,
        true,
        false,
        true,
        false
    ));

    assert!(any_drawer_expanded_for(
        ActiveTab::Price,
        false,
        false,
        true,
        false
    ));
    assert!(!any_drawer_expanded_for(
        ActiveTab::Price,
        true,
        true,
        false,
        false
    ));

    // Maps header drawer expands regardless of which item tab was last active
    assert!(any_drawer_expanded_for(
        ActiveTab::Summary,
        false,
        false,
        false,
        true
    ));
    assert!(any_drawer_expanded_for(
        ActiveTab::Breakdown,
        false,
        false,
        false,
        true
    ));
}

#[test]
fn estimate_layout_height_reserves_expanded_chrome_and_preserves_dragged_y_on_collapse() {
    let mon = MonitorMetrics {
        width: 1920,
        height: 1080,
    };
    // Expanded reserves exact expanded_chrome_headroom + expanded scroll height
    let exp_h = estimate_layout_height(420, 0, 1.0, mon, true);
    let expected_exp = compute_expanded_scroll_max_height(
        scaling::scaled_scroll_max_height(DEEP_TAB_MAX_H, 1.0, mon),
        1.0,
        mon,
    ) + expanded_chrome_headroom(1.0);
    assert_eq!(exp_h, expected_exp);
    assert!(exp_h <= mon.height);

    // Collapsing from a stale 1000px expanded window MUST ignore stale live_win_h=1000
    // and use the freshly measured compact card height (e.g. 380px) so a lower-half
    // user-dragged HUD stays at pos_y=640 instead of jumping to the top of the screen!
    let collapsed_h = estimate_layout_height(1000, 380, 1.0, mon, false);
    assert_eq!(collapsed_h, 380);
    let cfg = UiConfig {
        pos_x: Some(1350),
        pos_y: Some(640),
        ..Default::default()
    };
    let (_, resolved_y) = resolved_window_top_left(&cfg, 510, collapsed_h, mon);
    assert_eq!(resolved_y, 640);

    // Even when measured_card_h is unavailable (0), fallback stays conservative (320px), not 1000px
    let fallback_collapsed = estimate_layout_height(1000, 0, 1.0, mon, false);
    assert_eq!(fallback_collapsed, 320);
    let (_, resolved_y_fb) = resolved_window_top_left(&cfg, 510, fallback_collapsed, mon);
    assert_eq!(resolved_y_fb, 640);
}

#[test]
fn reconcile_wallet_update_prevents_flicker_and_skips_unchanged_rebuilds() {
    let pending = Cell::new(0);
    let mut local = WalletState::new("Standard");
    local.add_to_stack("Exalted Orb", 10);

    // 1. User clicks +1 twice rapidly (optimistic local = 12, pending = 2)
    local.add_to_stack("Exalted Orb", 1);
    pending.set(pending.get() + 1);
    local.add_to_stack("Exalted Orb", 1);
    pending.set(pending.get() + 1);
    assert_eq!(local.owned.get("exalted orb"), Some(&12));

    // Intermediate worker reply (count = 11) must NOT overwrite local or trigger rebuild
    let mut reply1 = WalletState::new("Standard");
    reply1.add_to_stack("Exalted Orb", 11);
    reply1.updated_epoch = 1;
    assert_eq!(
        reconcile_wallet_update(&mut local, reply1, &pending),
        (false, false)
    );
    assert_eq!(pending.get(), 1);
    assert_eq!(local.owned.get("exalted orb"), Some(&12));

    // Final worker reply (count = 12, newer updated_epoch) settles pending=0 without UI rebuild
    let mut reply2 = WalletState::new("Standard");
    reply2.add_to_stack("Exalted Orb", 12);
    reply2.updated_epoch = 2;
    assert_eq!(
        reconcile_wallet_update(&mut local, reply2, &pending),
        (true, false)
    );
    assert_eq!(pending.get(), 0);
    assert_eq!(local.updated_epoch, 2);

    // Passive stash Ctrl+C capture (pending = 0, new stack) applies AND triggers UI rebuild
    let mut passive = local.clone();
    passive.add_to_stack("Divine Orb", 3);
    passive.updated_epoch = 3;
    assert_eq!(
        reconcile_wallet_update(&mut local, passive, &pending),
        (true, true)
    );
    assert_eq!(local.owned.get("divine orb"), Some(&3));
}

#[test]
fn cancel_loading_and_superseded_history_populate_ange_safety_and_sleepers() {
    let sleeper_boots = "\
Item Class: Boots
Rarity: Rare
Gale Stride
Satin Slippers
--------
Item Level: 82
--------
35% increased Movement Speed
+92 to maximum Life
+40% to Cold Resistance
";
    let mut history = VecDeque::new();
    history.push_back(Rc::new(ComparisonResult {
        ok: true,
        candidate_raw: sleeper_boots.to_string(),
        price: Some(PriceEstimate {
            ok: true,
            loading: true,
            fair_ex: 120.0,
            quick_sell_ex: 100.0,
            divine_ex_rate: 100.0,
            ange_safety: None,
            ..Default::default()
        }),
        ..Default::default()
    }));
    let mut current = Some(Rc::clone(&history[0]));

    // Cancelling the in-flight lookup must populate ange_safety (Safe Ange floor & Meta Sleeper)
    assert!(cancel_loading_for_candidate(
        &mut history,
        0,
        &mut current,
        sleeper_boots
    ));
    let p = current.as_ref().unwrap().price.as_ref().unwrap();
    assert!(!p.loading);
    let ange = p
        .ange_safety
        .as_ref()
        .expect("cancelled offline-valued gear must retain Safe Ange safety");
    assert!(ange.safe_floor_ex >= 120.0);
    assert!(ange.is_meta_sleeper);

    // Superseded item cleared via clear_other_history_loading also populates ange_safety
    // and returns the finalized estimate for Dump Queue sync
    let mut hist2 = VecDeque::new();
    hist2.push_back(Rc::new(ComparisonResult {
        ok: true,
        candidate_raw: sleeper_boots.to_string(),
        price: Some(PriceEstimate {
            ok: true,
            loading: true,
            fair_ex: 150.0,
            quick_sell_ex: 125.0,
            divine_ex_rate: 100.0,
            ange_safety: None,
            ..Default::default()
        }),
        ..Default::default()
    }));
    let finalized = clear_other_history_loading(&mut hist2, Some("other_item"));
    assert_eq!(finalized.len(), 1);
    assert!(finalized[0].1.ange_safety.is_some());
    assert!(finalized[0].1.ange_safety.as_ref().unwrap().is_meta_sleeper);
}

#[test]
fn result_supports_drawer_gates_waystone_price_only_and_tablet_items() {
    let gear = ComparisonResult {
        ok: true,
        slots: vec![crate::types::SlotEvaluation::default()],
        ..Default::default()
    };
    assert!(result_supports_drawer(&gear, false, "craft"));
    assert!(result_supports_drawer(&gear, false, "doctor"));
    assert!(result_supports_drawer(&gear, false, "queue"));

    let price_only = ComparisonResult {
        ok: true,
        price_only: true,
        price: Some(PriceEstimate::default()),
        ..Default::default()
    };
    assert!(!result_supports_drawer(&price_only, false, "craft"));
    assert!(!result_supports_drawer(&price_only, false, "doctor"));
    assert!(result_supports_drawer(&price_only, false, "queue"));

    let waystone = ComparisonResult {
        ok: true,
        waystone: Some(crate::types::WaystoneReport::default()),
        ..Default::default()
    };
    assert!(!result_supports_drawer(&waystone, false, "craft"));
    assert!(!result_supports_drawer(&waystone, false, "doctor"));
    assert!(!result_supports_drawer(&waystone, false, "queue"));

    let tablet_unpriced = ComparisonResult {
        ok: true,
        ..Default::default()
    };
    assert!(!result_supports_drawer(&tablet_unpriced, true, "craft"));
    assert!(!result_supports_drawer(&tablet_unpriced, true, "doctor"));
    assert!(!result_supports_drawer(&tablet_unpriced, true, "queue"));
}

#[test]
fn css_cache_key_ignores_layout_only_fields_and_tracks_theme_opacity_scale() {
    let mut cfg_a = UiConfig {
        theme: "PoE2".to_string(),
        opacity: 0.94,
        anchor: "top-right".to_string(),
        margin_x: 16,
        ..UiConfig::default()
    };
    let mut cfg_b = cfg_a.clone();
    cfg_b.anchor = "top-left".to_string();
    cfg_b.margin_x = 40;
    cfg_b.pos_x = Some(100);
    cfg_b.auto_hide_ms = 20000;
    assert_eq!(css_cache_key(&cfg_a, 1.0), css_cache_key(&cfg_b, 1.0));

    cfg_a.theme = "obsidian".to_string();
    assert_ne!(css_cache_key(&cfg_a, 1.0), css_cache_key(&cfg_b, 1.0));

    let mut cfg_c = cfg_b.clone();
    cfg_c.opacity = 0.80;
    assert_ne!(css_cache_key(&cfg_b, 1.0), css_cache_key(&cfg_c, 1.0));
    assert_ne!(css_cache_key(&cfg_b, 1.0), css_cache_key(&cfg_b, 1.25));
}

#[test]
fn summary_price_signature_stable_for_non_sell_updates_and_changes_on_sell_flip() {
    let mut res = ComparisonResult {
        ok: true,
        sell_threshold_ex: Some(30.0),
        slots: vec![crate::types::SlotEvaluation {
            decision: crate::types::SlotDecision::Bad,
            ..Default::default()
        }],
        price: Some(PriceEstimate {
            ok: false,
            loading: true,
            fair_ex: 0.0,
            divine_ex_rate: 100.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let sig_loading = summary_price_signature(&res, 0);

    // Ordinary low-value price update (no SELL! banner, no breakage) keeps Summary identical!
    res.price = Some(PriceEstimate {
        ok: true,
        loading: false,
        fair_ex: 5.0,
        quick_sell_ex: 4.0,
        divine_ex_rate: 100.0,
        ..Default::default()
    });
    assert_eq!(sig_loading, summary_price_signature(&res, 0));

    // High-value SELL! update flips signature so Summary rebuilds with the SELL! callout.
    res.price = Some(PriceEstimate {
        ok: true,
        loading: false,
        fair_ex: 120.0,
        quick_sell_ex: 100.0,
        divine_ex_rate: 100.0,
        ..Default::default()
    });
    assert_ne!(sig_loading, summary_price_signature(&res, 0));
}

// Called from the single GTK test so all GTK objects live on the same thread.
pub(super) fn check_drag_and_focus(app: &gtk4::Application, settle: impl Fn()) {
    use super::{FocusContext, OverlayUi, UiAction};
    use crate::focus_watch::FocusSnapshot;
    use gtk4::{GestureDrag, glib, prelude::*};
    use gtk4_layer_shell::{Edge, LayerShell};

    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = UiConfig {
        hide_on_focus_loss: true,
        pos_x: Some(200),
        pos_y: Some(150),
        ..Default::default()
    };
    let ui = OverlayUi::build(
        app,
        &cfg,
        tx,
        crate::runtime::DaemonGenerations::default(),
        crate::focus_watch::FocusTracker::new(),
        crate::ui::CdnWarmState::new(),
    );
    let (win, grip) = {
        let st = ui.state.borrow();
        (st.win.clone(), st.drag_grip.clone())
    };
    let focus = |app: &str| FocusSnapshot {
        window: Some(FocusContext {
            window_id: app.into(),
            app_id: app.into(),
            title: app.into(),
            workspace_id: "1".into(),
        }),
        active_workspace_id: "1".into(),
    };
    let game = focus("steam_app_2694490");
    ui.show_result(ComparisonResult::default(), None);
    ui.state.borrow_mut().owner_focus = game.window.clone();
    settle();
    assert!(!ui.state.borrow().pinned);
    assert!(grip.width() > 0);
    if scaling::detect_layer_drag_coord_model()
        == scaling::LayerDragCoordModel::CumulativeFromGrabStart
    {
        let drag = grip
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(|obj| obj.ok()?.downcast::<GestureDrag>().ok())
            .next()
            .unwrap();
        let start = (win.margin(Edge::Left), win.margin(Edge::Top));
        drag.emit_by_name::<()>("drag-begin", &[&0f64, &0f64]);
        for dx in [5.0_f64, 8., 11., 0., -7.] {
            drag.emit_by_name::<()>("drag-update", &[&dx, &0f64]);
            assert_eq!(win.margin(Edge::Left), start.0 + dx as i32);
        }
        drag.emit_by_name::<()>("drag-end", &[&-7f64, &0f64]);
        assert!(
            rx.try_iter().any(
                |a| matches!(a, UiAction::SetPosition { x, y } if (x,y) == (start.0-7, start.1))
            )
        );
    }
    for other in [focus("discord"), FocusSnapshot::default()] {
        ui.handle_focus_change(other);
        assert!(!win.is_visible());
        ui.handle_focus_change(focus("firefox"));
        assert!(!win.is_visible());
        ui.handle_focus_change(game.clone());
        settle();
        assert!(win.is_visible());
        assert!(ui.state.borrow().current_result.is_some());
    }
    ui.hide();
    ui.handle_focus_change(focus("discord"));
    ui.handle_focus_change(game);
    assert!(!win.is_visible());
    win.close();
}

/// Live GTK4 performance benchmark measuring frame time, sustained FPS, tab-switch latency,
/// corner-resize drag FPS, and real RSS/Private_Dirty under the active `GSK_RENDERER`.
///
/// Run with:
/// `GSK_RENDERER=ngl cargo test --release -- --ignored gui_perf_benchmark --nocapture`
#[test]
#[ignore = "requires a GTK display"]
fn gui_perf_benchmark() {
    use super::OverlayUi;
    use crate::types::{
        AngeSafetyInfo, ItemHeader, ItemMeta, ItemRarity, PriceBucket, PriceConfidence,
        PriceFilterSpec, PriceSource, SlotDecision, SlotVerdict, StatDeltas,
    };
    use gtk4::{GestureDrag, glib, prelude::*};
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    gtk4::init().unwrap();
    let app = gtk4::Application::builder()
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gtk4::gio::Cancellable>).unwrap();

    let (tx, _rx) = std::sync::mpsc::channel();
    let cfg = UiConfig {
        theme: "poe2".into(),
        width: 470,
        scale: 1.52,
        auto_scale: true,
        pos_x: Some(171),
        pos_y: Some(96),
        opacity: 0.96,
        ..Default::default()
    };

    let t_build = Instant::now();
    let ui = OverlayUi::build(
        &app,
        &cfg,
        tx,
        crate::runtime::DaemonGenerations::default(),
        crate::focus_watch::FocusTracker::new(),
        crate::ui::CdnWarmState::new(),
    );
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

    let res = ComparisonResult {
        ok: true,
        build_file: "The_Wall.xml".into(),
        candidate_raw: "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Armour: 280 (augmented)
Evasion Rating: 245 (augmented)
Quality: +20% (augmented)
--------
Requires: Level 72, 85 Str, 85 Dex
--------
Item Level: 82
--------
+112 to maximum Life
+42% to Fire Resistance
+39% to Cold Resistance
+36% to Lightning Resistance
88% increased Armour and Evasion
+24 to Spirit"
            .into(),
        item_header: ItemHeader {
            item_class: "Body Armours".into(),
            rarity: ItemRarity::Rare,
            name: "Armageddon Salvation".into(),
            base: "Vagabond Armour".into(),
        },
        item_meta: ItemMeta {
            item_name: "Armageddon Salvation".into(),
            base_name: "Vagabond Armour".into(),
            rarity: ItemRarity::Rare,
            req_level: 72,
            ..Default::default()
        },
        slots: vec![SlotEvaluation {
            slot: "Body Armour".into(),
            equipped_name: "Grim Shell, Vagabond Armour".into(),
            decision: SlotDecision::Good,
            verdict: SlotVerdict::Upgrade,
            badge: "▲ UPGRADE".into(),
            score: 84.5,
            deltas: StatDeltas {
                old_ehp: 42_000.0,
                new_ehp: 47_208.0,
                ehp: 5_208.0,
                ehp_pct: 12.4,
                old_life: 2_800.0,
                new_life: 3_012.0,
                life: 212.0,
                old_fire_res: 65.0,
                new_fire_res: 75.0,
                fire_res: 10.0,
                ..Default::default()
            },
            ..Default::default()
        }],
        price: Some(PriceEstimate {
            ok: true,
            fair_ex: 185.0,
            quick_sell_ex: 140.0,
            patient_ex: 240.0,
            divine_ex_rate: 342.0,
            confidence: PriceConfidence::High,
            confidence_pct: 88,
            source: PriceSource::Trade2Comps,
            comp_count: 18,
            instant_count: 14,
            in_person_count: 4,
            total_matches: 142,
            ange_safety: Some(AngeSafetyInfo {
                safe_floor_ex: 155.0,
                patient_list_ex: 240.0,
                ..Default::default()
            }),
            histogram: vec![
                PriceBucket {
                    label: "120–160 Ex".into(),
                    min_ex: 120.0,
                    max_ex: 160.0,
                    count: 5,
                    instant_count: 4,
                },
                PriceBucket {
                    label: "160–200 Ex".into(),
                    min_ex: 160.0,
                    max_ex: 200.0,
                    count: 8,
                    instant_count: 6,
                },
                PriceBucket {
                    label: "200–260 Ex".into(),
                    min_ex: 200.0,
                    max_ex: 260.0,
                    count: 5,
                    instant_count: 4,
                },
            ],
            active_filters: vec![
                PriceFilterSpec {
                    id: "pseudo.life".into(),
                    label: "Total Maximum Life".into(),
                    item_value: 112.0,
                    min_value: Some(90.0),
                    enabled: true,
                    is_anchor: true,
                },
                PriceFilterSpec {
                    id: "pseudo.ele_res".into(),
                    label: "Total Elemental Resistance".into(),
                    item_value: 117.0,
                    min_value: Some(95.0),
                    enabled: true,
                    is_anchor: false,
                },
            ],
            ..Default::default()
        }),
        ..Default::default()
    };

    let t_show = Instant::now();
    ui.show_result(res, None);
    let show_ms = t_show.elapsed().as_secs_f64() * 1000.0;

    let settle = |ms: u64| {
        let lp = glib::MainLoop::new(None, false);
        let stop = lp.clone();
        glib::timeout_add_local_once(Duration::from_millis(ms), move || stop.quit());
        lp.run();
    };
    settle(180);

    let (win, renderer_name, nav_btns) = {
        let st = ui.state.borrow();
        let rname = st
            .win
            .renderer()
            .map(|r| r.type_().name().to_string())
            .unwrap_or_else(|| "none".into());
        (st.win.clone(), rname, st.nav_tab_btns.clone())
    };
    let (win_w, win_h, sf) = (win.width(), win.height(), win.scale_factor());

    // 1. Sustained 60-frame repaint loop (exact compositor-paced FPS & frame interval)
    let measure_frames = |n_frames: usize, per_frame: Box<dyn Fn(usize)>| -> Vec<f64> {
        let lp = glib::MainLoop::new(None, false);
        let stop = lp.clone();
        let dts = Rc::new(RefCell::new(Vec::<f64>::with_capacity(n_frames)));
        let dts_c = Rc::clone(&dts);
        let prev = Rc::new(RefCell::new(None::<Instant>));
        let idx = Rc::new(Cell::new(0usize));
        win.queue_draw();
        win.add_tick_callback(move |w, _| {
            let now = Instant::now();
            let i = idx.get();
            if let Some(p) = prev.borrow_mut().replace(now) {
                dts_c
                    .borrow_mut()
                    .push(now.duration_since(p).as_secs_f64() * 1000.0);
            }
            if i >= n_frames {
                stop.quit();
                return glib::ControlFlow::Break;
            }
            per_frame(i);
            idx.set(i + 1);
            w.queue_draw();
            glib::ControlFlow::Continue
        });
        lp.run();
        let mut v = dts.borrow().clone();
        v.sort_by(|a, b| a.total_cmp(b));
        v
    };

    let repaint_dts = measure_frames(60, Box::new(|_| {}));
    let sum_dt: f64 = repaint_dts.iter().sum();
    let repaint_fps = (repaint_dts.len() as f64) / (sum_dt / 1000.0).max(1e-6);
    let p50 = repaint_dts[repaint_dts.len() / 2];
    let p95 = repaint_dts[(repaint_dts.len() * 95) / 100];
    let p99 = repaint_dts[(repaint_dts.len() * 99) / 100];

    // 2. Tab switching latency across Summary -> Breakdown -> PoB -> Price -> Craft -> Summary
    let tab_order = [1usize, 2, 4, 5, 0];
    let mut tab_ms = Vec::new();
    for _ in 0..3 {
        for &ti in &tab_order {
            let t0 = Instant::now();
            nav_btns[ti].emit_clicked();
            // Drain pending main-context events so GTK actually lays out the tab
            while glib::MainContext::default().iteration(false) {}
            tab_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    tab_ms.sort_by(|a, b| a.total_cmp(b));
    let tab_p50 = tab_ms[tab_ms.len() / 2];
    let tab_max = *tab_ms.last().unwrap_or(&0.0);

    // 3. PR #3 Corner Resize Texture Preview Drag (40 frames)
    settle(80);
    let br_x = (win.width() - 4).max(1) as f64;
    let br_y = (win.height() - 4).max(1) as f64;
    let mut resize_fps = 0.0;
    let mut resize_p50 = 0.0;
    let mut resize_p95 = 0.0;
    if let Some(handle) = win.pick(br_x, br_y, gtk4::PickFlags::DEFAULT)
        && let Some(gesture) = handle
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(|o| o.ok()?.downcast::<GestureDrag>().ok())
            .next()
    {
        gesture.emit_by_name::<()>("drag-begin", &[&0f64, &0f64]);
        let g_c = gesture.clone();
        let r_dts = measure_frames(
            40,
            Box::new(move |i| {
                let d = if i < 20 {
                    (i as f64 + 1.0) * 6.0
                } else {
                    (40.0 - i as f64) * 6.0
                };
                g_c.emit_by_name::<()>("drag-update", &[&d, &(d * 0.7)]);
            }),
        );
        gesture.emit_by_name::<()>("drag-end", &[&0f64, &0f64]);
        settle(120);
        if !r_dts.is_empty() {
            let r_sum: f64 = r_dts.iter().sum();
            resize_fps = (r_dts.len() as f64) / (r_sum / 1000.0).max(1e-6);
            resize_p50 = r_dts[r_dts.len() / 2];
            resize_p95 = r_dts[(r_dts.len() * 95) / 100];
        }
    }

    // 4. Read exact RSS and Private_Dirty from /proc/self/smaps_rollup
    let smaps = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let parse_kb = |key: &str| -> f64 {
        smaps
            .lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
            / 1024.0
    };
    let rss_mb = parse_kb("Rss:");
    let pss_mb = parse_kb("Pss:");
    let priv_dirty_mb = parse_kb("Private_Dirty:");

    eprintln!(
        "GUI_BENCH | env_GSK={:?} | actual_renderer={} | win={}x{}@sf={} | build={:.1}ms show={:.1}ms | repaint_fps={:.1} (p50={:.2}ms p95={:.2}ms p99={:.2}ms) | tab_switch p50={:.2}ms max={:.2}ms | resize_fps={:.1} (p50={:.2}ms p95={:.2}ms) | RSS={:.1}MB PSS={:.1}MB PrivDirty={:.1}MB",
        std::env::var("GSK_RENDERER")
            .ok()
            .as_deref()
            .unwrap_or("<unset>"),
        renderer_name,
        win_w,
        win_h,
        sf,
        build_ms,
        show_ms,
        repaint_fps,
        p50,
        p95,
        p99,
        tab_p50,
        tab_max,
        resize_fps,
        resize_p50,
        resize_p95,
        rss_mb,
        pss_mb,
        priv_dirty_mb,
    );

    ui.hide();
    win.close();
}
