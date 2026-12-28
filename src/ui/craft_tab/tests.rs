use super::bench_ops::{
    BenchOrbButton, bench_orb_is_ineligible, format_bench_live_footer, resolve_bench_orb_action,
};
use super::plan_mc::format_mc_distribution_caption;
use super::pool_index::{
    CachedPoolIndex, GroupedPoolEntry, PoolFilterCounts, clean_pool_stat_display,
    group_pool_entries, pool_kind_label, resolve_target_min_ilvl, short_target_label,
    suggest_extra_targets_from_index,
};
use super::pool_view::resolve_essence_crystallisation_side;
use super::risk_format::{
    RankedModRisk, compact_craft_needs_status_bar, compact_hit_column,
    compact_pre_vaal_should_show, extract_shared_move_targets, format_compact_delta,
    format_headline_delta, item_can_be_locked, profit_header_shows_est_pill, rank_mod_risks,
    short_prelock_pill_text,
};
use super::state::{PinnedCraftPlan, VirtualBenchOmens};
use super::wallet::{
    budget_preset_matches, format_wallet_currency_name, format_wallet_policy_prefix,
    sort_wallet_stacks,
};
use super::*;
use crate::craft::{
    AffixSlot, BudgetMode, CraftItemState, CraftPlanAction, CraftPlanReport, CraftProgressOutcome,
    CraftTargetSpec, CraftVsBuyVerdict, FractureOutcome, ItemRarity, McVerificationReport,
    ModPoolKind, NextMoveRecommendation, PoolEntryView, PreLockCheckItem, ProfitCraftReport,
    ProfitCraftVerdict, ResolvedCraftMod, SolveMode,
};
use crate::runtime::Generation;
use crate::types::{BaseCraftHint, ModRemovalDelta};
use std::collections::HashSet;

fn count_unique_pool_groups<'a>(
    entries: impl IntoIterator<Item = &'a PoolEntryView>,
) -> (usize, usize) {
    let mut keys: HashSet<(u8, u8, &'a str)> = HashSet::new();
    let mut desec = 0usize;
    for e in entries {
        let slot_ord = match e.slot {
            AffixSlot::Prefix => 0,
            AffixSlot::Suffix => 1,
            AffixSlot::Corrupted => 2,
            AffixSlot::Unknown => 3,
        };
        let pool_ord = match e.pool {
            ModPoolKind::Item => 0,
            ModPoolKind::Jewel => 1,
            ModPoolKind::Flask => 2,
            ModPoolKind::Charm => 3,
            ModPoolKind::AssassinCoin => 4,
            ModPoolKind::Veiled => 5,
            ModPoolKind::Bloodmarked => 6,
            ModPoolKind::Corrupted => 7,
            ModPoolKind::Unknown => 8,
        };
        let key_group = if e.group.is_empty() {
            e.mod_id.as_str()
        } else {
            e.group.as_str()
        };
        if keys.insert((slot_ord, pool_ord, key_group)) && e.pool == ModPoolKind::Veiled {
            desec += 1;
        }
    }
    (keys.len(), desec)
}

/// Computes grouped counts for every Pool & Essences filter pill (zero String clones).
fn compute_pool_counts(report: &DeterministicCraftReport) -> PoolFilterCounts {
    let (pre_len, pre_desec) = count_unique_pool_groups(report.prefix_pool.iter());
    let (suf_len, suf_desec) = count_unique_pool_groups(report.suffix_pool.iter());
    let (blood_len, _) = count_unique_pool_groups(report.bloodmarked_pool.iter());
    PoolFilterCounts {
        all: pre_len + suf_len + blood_len,
        prefix: pre_len,
        suffix: suf_len,
        bloodmarked: blood_len,
        desecrated: pre_desec + suf_desec,
        essences: report.available_essences.len(),
    }
}

fn filter_grouped_pool(
    report: &DeterministicCraftReport,
    filter: CraftPoolFilter,
    query: &str,
) -> Vec<GroupedPoolEntry> {
    let grouped = match filter {
        CraftPoolFilter::All => group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .chain(report.bloodmarked_pool.iter()),
        ),
        CraftPoolFilter::Prefix => group_pool_entries(report.prefix_pool.iter()),
        CraftPoolFilter::Suffix => group_pool_entries(report.suffix_pool.iter()),
        CraftPoolFilter::Bloodmarked => group_pool_entries(report.bloodmarked_pool.iter()),
        CraftPoolFilter::Desecrated => group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .filter(|e| e.pool == ModPoolKind::Veiled),
        ),
        CraftPoolFilter::Essences => return Vec::new(),
    };

    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return grouped;
    }

    grouped
        .into_iter()
        .filter(|entry| matches_pool_tokens(entry, &tokens))
        .collect()
}

fn matches_pool_tokens(entry: &GroupedPoolEntry, tokens: &[String]) -> bool {
    let stat_low = entry.stat_line.to_ascii_lowercase();
    let group_low = entry.group.to_ascii_lowercase();
    let affix_low = entry.affix_name.to_ascii_lowercase();
    let slot_low = entry.slot.short_label().to_ascii_lowercase();
    let pool_low = pool_kind_label(entry.pool);
    tokens.iter().all(|tok| {
        stat_low.contains(tok)
            || group_low.contains(tok)
            || affix_low.contains(tok)
            || slot_low.contains(tok)
            || pool_low.contains(tok)
            || entry
                .mod_tags
                .iter()
                .any(|tag| tag.to_ascii_lowercase().contains(tok))
    })
}

fn mk_mod(
    index: usize,
    slot: AffixSlot,
    line: &str,
    tier_ilvl: Option<u8>,
    is_fractured: bool,
) -> ResolvedCraftMod {
    ResolvedCraftMod {
        index,
        mod_id: None,
        group: format!("G{index}"),
        slot,
        affix_name: None,
        tier_rank: Some(2),
        tier_ilvl,
        is_fractured,
        is_desecrated: false,
        is_unrevealed_desecrated: false,
        is_bloodmarked: false,
        grants_skill: false,
        mod_tags: Vec::new(),
        added_tags: Vec::new(),
        line: line.to_string(),
    }
}

fn mk_report(mods: Vec<ResolvedCraftMod>, risks: Vec<ModRemovalDelta>) -> DeterministicCraftReport {
    let item = CraftItemState {
        item_class: "Boots".to_string(),
        item_type: "Boots".to_string(),
        rarity: ItemRarity::Rare,
        item_name: "Storm Stride".to_string(),
        base_name: "Satin Slippers".to_string(),
        ilvl: 82,
        drop_tier: None,
        unidentified: false,
        max_prefixes: 3,
        max_suffixes: 3,
        rare_max_prefixes: 3,
        rare_max_suffixes: 3,
        open_prefixes: 1,
        open_suffixes: 1,
        quality: 20,
        max_quality: 20,
        catalyst_kind: None,
        sockets: 1,
        max_sockets: 1,
        filled_rune_sockets: 1,
        empty_sockets: 0,
        runes: vec!["+12% Fire Res".to_string()],
        anoint: None,
        corrupted: false,
        mirrored: false,
        sanctified: false,
        runeforged: false,
        is_exceptional: false,
        is_advanced_copy: true,
        implicit_lines: Vec::new(),
        enchant_lines: Vec::new(),
        explicit_mods: mods,
        effective_tags: HashSet::new(),
        hybrid_ambiguous: false,
        hybrid_warning: None,
        hybrid_min_possible_ilvl: None,
        hybrid_ambiguous_slot: None,
    };
    let whittling = item.whittling_target();
    DeterministicCraftReport {
        item,
        craftable: true,
        status_label: "Craftable (1/3P · 1/3S open)".to_string(),
        whittling,
        whittling_sinistral: None,
        whittling_dextral: None,
        fracture: FractureOutcome {
            eligible: true,
            ineligible_reason: None,
            total_explicit_mods: 4,
            fracturable_mod_indices: vec![0, 1, 2, 3],
            per_mod_probability: 0.25,
            uses_unrevealed_desecrated_trick: false,
            summary: "1 in 4".to_string(),
        },
        safety_warnings: Vec::new(),
        pre_lock_checklist: Vec::new(),
        base_hint: BaseCraftHint::default(),
        available_essences: Vec::new(),
        prefix_pool: Vec::new(),
        suffix_pool: Vec::new(),
        bloodmarked_pool: Vec::new(),
        mod_removal_risks: risks,
        next_moves: Vec::new(),
        weight_provenance: WeightProvenance::Deterministic,
        profit_report: Default::default(),
    }
}

#[allow(clippy::too_many_arguments)]
fn mk_pool_entry(
    mod_id: &str,
    pool: ModPoolKind,
    slot: AffixSlot,
    group: &str,
    stat: &str,
    ilvl: u8,
    rank: u8,
    total: u8,
    tags: &[&str],
    already_on: bool,
) -> PoolEntryView {
    PoolEntryView {
        mod_id: mod_id.to_string(),
        pool,
        slot,
        affix_name: mod_id.to_string(),
        group: group.to_string(),
        stat_line: stat.to_string(),
        required_ilvl: ilvl,
        tier_rank: rank,
        total_tiers: total,
        mod_tags: tags.iter().map(|s| (*s).to_string()).collect(),
        added_tags: Vec::new(),
        trade_hashes: vec![3299347043],
        already_on_item_group: already_on,
    }
}

#[test]
fn mod_risk_ladder_sorts_safest_to_costliest_and_avoids_warning_glyph_and_uncap_duplication() {
    let mods = vec![
        mk_mod(0, AffixSlot::Prefix, "+120 to maximum Life", Some(75), true),
        mk_mod(
            1,
            AffixSlot::Suffix,
            "+42% to Fire Resistance",
            Some(72),
            false,
        ),
        mk_mod(
            2,
            AffixSlot::Prefix,
            "35% increased Movement Speed",
            Some(82),
            false,
        ),
        mk_mod(3, AffixSlot::Suffix, "+10% Light Radius", Some(12), false),
        mk_mod(
            4,
            AffixSlot::Prefix,
            "+25 to Energy Shield",
            Some(35),
            false,
        ),
    ];
    let risks = vec![
        ModRemovalDelta {
            mod_index: 0,
            mod_line: "+120 to maximum Life".to_string(),
            dps_delta_pct: 0.0,
            ehp_delta_pct: -18.0,
            max_hit_delta: -600.0,
            res_uncapped: Vec::new(),
        },
        ModRemovalDelta {
            mod_index: 1,
            mod_line: "+42% to Fire Resistance".to_string(),
            dps_delta_pct: 0.0,
            ehp_delta_pct: -12.0,
            max_hit_delta: -500.0,
            res_uncapped: vec!["Fire".to_string()],
        },
        ModRemovalDelta {
            mod_index: 2,
            mod_line: "35% increased Movement Speed".to_string(),
            dps_delta_pct: -24.5,
            ehp_delta_pct: 0.0,
            max_hit_delta: 0.0,
            res_uncapped: Vec::new(),
        },
        ModRemovalDelta {
            mod_index: 3,
            mod_line: "+10% Light Radius".to_string(),
            dps_delta_pct: 0.0,
            ehp_delta_pct: 0.0,
            max_hit_delta: 0.0,
            res_uncapped: Vec::new(),
        },
        ModRemovalDelta {
            mod_index: 4,
            mod_line: "+25 to Energy Shield".to_string(),
            dps_delta_pct: 0.0,
            ehp_delta_pct: -3.2,
            max_hit_delta: -80.0,
            res_uncapped: Vec::new(),
        },
    ];

    let report = mk_report(mods, risks);
    let ranked = rank_mod_risks(&report);

    let order: Vec<usize> = ranked.iter().map(|r| r.mod_index).collect();
    assert_eq!(order, vec![3, 4, 2, 1, 0]);
    assert_eq!(ranked[0].role_label, "Whittle");
    assert_eq!(ranked[0].row_risk_css, "risk-whittle");
    assert_eq!(ranked[1].role_label, "Caution");
    assert_eq!(ranked[1].row_risk_css, "risk-caution");
    assert_eq!(ranked[2].role_label, "★ Keep");
    assert_eq!(ranked[2].row_risk_css, "risk-protect");
    // Fire Res delta already prints "Uncaps Fire", so flag must be "★ Keep" (NOT "Uncaps Res"!)
    assert_eq!(ranked[3].role_label, "★ Keep");
    assert!(!ranked[3].role_label.contains("Uncaps"));
    assert_eq!(ranked[4].role_label, "Locked");
    assert_eq!(ranked[4].row_risk_css, "risk-locked");
    assert!(ranked.iter().all(|r| !r.role_label.contains('⚠')));
}

#[test]
fn pool_grouping_filtering_and_multi_term_search_work() {
    let mut rep = mk_report(Vec::new(), Vec::new());
    rep.prefix_pool = vec![
        mk_pool_entry(
            "Life1",
            ModPoolKind::Item,
            AffixSlot::Prefix,
            "IncreasedLife",
            "+(100-119) to maximum Life",
            75,
            1,
            8,
            &["resource", "life"],
            true,
        ),
        mk_pool_entry(
            "Life2",
            ModPoolKind::Item,
            AffixSlot::Prefix,
            "IncreasedLife",
            "+(80-99) to maximum Life",
            64,
            2,
            8,
            &["resource", "life"],
            true,
        ),
        mk_pool_entry(
            "MoveSpd1",
            ModPoolKind::Item,
            AffixSlot::Prefix,
            "MovementVelocity",
            "35% increased Movement Speed",
            82,
            1,
            7,
            &["speed"],
            false,
        ),
        mk_pool_entry(
            "DesecLife",
            ModPoolKind::Veiled,
            AffixSlot::Prefix,
            "AbyssLife",
            "+(60-75) to maximum Life / +(10-15)% Chaos Resistance",
            78,
            1,
            2,
            &["life", "chaos"],
            false,
        ),
    ];
    rep.suffix_pool = vec![mk_pool_entry(
        "FireRes1",
        ModPoolKind::Item,
        AffixSlot::Suffix,
        "FireResistance",
        "+(41-45)% to Fire Resistance",
        72,
        1,
        8,
        &["elemental", "fire", "resistance"],
        false,
    )];
    rep.bloodmarked_pool = vec![mk_pool_entry(
        "BloodSkill1",
        ModPoolKind::Bloodmarked,
        AffixSlot::Suffix,
        "BloodOffering",
        "Grants Skill: Level 18 Blood Offering",
        78,
        1,
        1,
        &["blood"],
        false,
    )];

    let counts = compute_pool_counts(&rep);
    assert_eq!(counts.prefix, 3);
    assert_eq!(counts.suffix, 1);
    assert_eq!(counts.bloodmarked, 1);
    assert_eq!(counts.desecrated, 1);
    assert_eq!(counts.all, 5);

    let pre = filter_grouped_pool(&rep, CraftPoolFilter::Prefix, "");
    assert_eq!(pre.len(), 3);
    assert_eq!(pre[0].group, "MovementVelocity");
    assert_eq!(pre[1].group, "AbyssLife");
    assert_eq!(pre[2].group, "IncreasedLife");
    assert!(pre[2].already_on_item_group);

    let fire_res = filter_grouped_pool(&rep, CraftPoolFilter::All, "FIRE resistance");
    assert_eq!(fire_res.len(), 1);
    assert_eq!(fire_res[0].group, "FireResistance");

    let blood = filter_grouped_pool(&rep, CraftPoolFilter::Bloodmarked, "offering");
    assert_eq!(blood.len(), 1);
    assert_eq!(blood[0].group, "BloodOffering");

    let desec = filter_grouped_pool(&rep, CraftPoolFilter::Desecrated, "chaos");
    assert_eq!(desec.len(), 1);
    assert_eq!(desec[0].group, "AbyssLife");

    // Auto-seeded targets select Move Speed, Max Life, and Fire Res
    let seeded = seed_default_targets(&rep);
    assert_eq!(seeded.len(), 3);
    assert!(seeded.iter().any(|t| t.group == "MovementVelocity"));
    assert!(seeded.iter().any(|t| t.group == "IncreasedLife"));
    assert!(seeded.iter().any(|t| t.group == "FireResistance"));
}

#[test]
fn expanded_width_clamps_safely_across_monitor_sizes() {
    let w_1080 = compute_expanded_card_width(
        510,
        1.0,
        MonitorMetrics {
            width: 1920,
            height: 1080,
        },
    );
    assert_eq!(w_1080, 842);

    let w_floor = compute_expanded_card_width(
        400,
        1.0,
        MonitorMetrics {
            width: 1920,
            height: 1080,
        },
    );
    assert_eq!(w_floor, 760);

    let w_cap = compute_expanded_card_width(
        650,
        1.0,
        MonitorMetrics {
            width: 3840,
            height: 2160,
        },
    );
    assert_eq!(w_cap, 960);

    let w_1440 = compute_expanded_card_width(
        653,
        1.28,
        MonitorMetrics {
            width: 2560,
            height: 1440,
        },
    );
    assert_eq!(w_1440, 1077);

    let w_small = compute_expanded_card_width(
        510,
        1.0,
        MonitorMetrics {
            width: 800,
            height: 600,
        },
    );
    assert_eq!(w_small, 776);

    let h_1080 = compute_expanded_scroll_max_height(
        380,
        1.0,
        MonitorMetrics {
            width: 1920,
            height: 1080,
        },
    );
    assert_eq!(h_1080, 510);
    assert!(h_1080 + expanded_chrome_headroom(1.0) <= 1080);

    let h_1080_zoom = compute_expanded_scroll_max_height(
        518,
        1.5,
        MonitorMetrics {
            width: 1920,
            height: 1080,
        },
    );
    assert!(h_1080_zoom + expanded_chrome_headroom(1.5) <= 1080);

    let h_deck = compute_expanded_scroll_max_height(
        296,
        0.78,
        MonitorMetrics {
            width: 1280,
            height: 800,
        },
    );
    assert_eq!(h_deck, 384);
    assert!(h_deck + expanded_chrome_headroom(0.78) <= 800);
}

#[test]
fn has_editable_entries_gating_keeps_compact_plan_bench_and_wallet_keyboard_none() {
    assert!(!craft_has_editable_entries(
        false,
        CraftSubTab::PlanAndRisk,
        true
    ));
    assert!(!craft_has_editable_entries(
        false,
        CraftSubTab::VirtualBench,
        true
    ));
    assert!(!craft_has_editable_entries(
        false,
        CraftSubTab::PoolAndEssences,
        true
    ));
    assert!(!craft_has_editable_entries(
        false,
        CraftSubTab::Wallet,
        true
    ));

    assert!(craft_has_editable_entries(
        true,
        CraftSubTab::PoolAndEssences,
        true
    ));
    assert!(!craft_has_editable_entries(
        true,
        CraftSubTab::PoolAndEssences,
        false
    ));
    assert!(!craft_has_editable_entries(
        true,
        CraftSubTab::PlanAndRisk,
        true
    ));
    assert!(!craft_has_editable_entries(
        true,
        CraftSubTab::VirtualBench,
        true
    ));
    assert!(!craft_has_editable_entries(true, CraftSubTab::Wallet, true));
}

#[test]
fn compact_status_drops_duplicate_3p3s_but_highlights_asymmetric_dusk_base() {
    let mut rep = mk_report(Vec::new(), Vec::new());
    assert_eq!(
        format_compact_craft_status(&rep),
        ("Craftable".to_string(), "ok")
    );
    assert!(!compact_craft_needs_status_bar(&rep));

    rep.item.base_name = "Dusk Ring".to_string();
    rep.item.rare_max_prefixes = 4;
    rep.item.rare_max_suffixes = 2;
    assert_eq!(
        format_compact_craft_status(&rep),
        ("Craftable · 4P/2S Dusk".to_string(), "ok")
    );
    assert!(compact_craft_needs_status_bar(&rep));

    rep.craftable = false;
    rep.status_label = "Corrupted".to_string();
    assert_eq!(
        format_compact_craft_status(&rep),
        ("Corrupted".to_string(), "locked")
    );
    assert!(compact_craft_needs_status_bar(&rep));

    let mut prep = ProfitCraftReport {
        verdict: ProfitCraftVerdict::NegativeEv,
        ..Default::default()
    };
    assert!(!profit_header_shows_est_pill(&prep));
    prep.verdict = ProfitCraftVerdict::Unavailable;
    assert!(!profit_header_shows_est_pill(&prep));
    prep.verdict = ProfitCraftVerdict::Marginal;
    assert!(profit_header_shows_est_pill(&prep));
    prep.probes_completed = 1;
    assert!(!profit_header_shows_est_pill(&prep));
}

#[test]
fn wallet_stack_sorting_title_casing_and_preset_matching() {
    let mut w = WalletState::new("Standard");
    w.add_to_stack("Exalted Orb", 120);
    w.add_to_stack("Omen of Whittling", 2);
    w.add_to_stack("Greater Exalted Orb", 14);
    w.add_to_stack("Divine Orb", 6);
    w.add_to_stack("Orb of Annulment", 9);

    let sorted = sort_wallet_stacks(&w);
    assert_eq!(sorted.len(), 5);
    assert_eq!(sorted[0].1, "Divine Orb");
    assert_eq!(sorted[1].1, "Omen of Whittling");
    assert_eq!(sorted[2].1, "Greater Exalted Orb");
    assert_eq!(sorted[3].1, "Orb of Annulment");
    assert_eq!(sorted[4].1, "Exalted Orb");

    assert_eq!(
        format_wallet_currency_name("omen of sinistral exaltation"),
        "Omen of Sinistral Exaltation"
    );
    assert_eq!(
        format_wallet_currency_name("essence of the abyss"),
        "Essence of the Abyss"
    );

    assert!(budget_preset_matches(None, None));
    assert!(!budget_preset_matches(Some(100.0), None));
    assert!(budget_preset_matches(Some(300.0), Some(300.0)));
    assert!(budget_preset_matches(Some(301.0), Some(300.0)));
    assert!(!budget_preset_matches(Some(500.0), Some(300.0)));
}

#[test]
fn craft_ui_state_rejects_stale_item_and_slot_mismatch() {
    let rep = Rc::new(mk_report(Vec::new(), Vec::new()));
    let mut st = CraftUiState::default();
    st.report = Some(("item_a".to_string(), Rc::clone(&rep)));
    st.report_slot = Some("Ring 1".to_string());
    st.loading_raw = Some("item_b".to_string());
    st.loading_slot = Some("Ring 2".to_string());

    assert!(st.report_for("item_a", "Ring 1").is_some());
    assert!(st.report_for("item_a", "Ring 2").is_none());
    assert!(st.report_for("item_b", "Ring 1").is_none());
    assert!(st.report_for("", "Ring 1").is_none());

    assert!(st.is_loading_for("item_b", "Ring 2"));
    assert!(!st.is_loading_for("item_b", "Ring 1"));
    assert!(!st.is_loading_for("item_a", "Ring 2"));

    st.invalidate_report();
    assert!(st.report_for("item_a", "Ring 1").is_none());
    assert!(!st.is_loading_for("item_b", "Ring 2"));

    let gen1 = st.start_background_refresh("item_c", "Boots");
    assert!(st.is_loading_for("item_c", "Boots"));
    assert!(!st.clear_loading(Generation::from_raw(gen1.get() + 77)));
    assert!(st.is_loading_for("item_c", "Boots"));
    assert!(st.clear_loading(gen1));
    assert!(!st.is_loading_for("item_c", "Boots"));

    let _gen2 = st.start_background_refresh("item_d", "Helmet");
    assert!(st.clear_loading(Generation::ZERO));
    assert!(!st.is_loading_for("item_d", "Helmet"));

    st.search_query = "chaos res".to_string();
    st.pool_filter = CraftPoolFilter::Suffix;
    st.reset_pool_search();
    assert!(st.search_query.is_empty());
    assert_eq!(st.pool_filter, CraftPoolFilter::All);
}

#[test]
fn mod_risk_handles_whittle_uncap_hazard_and_non_finite_deltas() {
    let mods = vec![
        mk_mod(
            0,
            AffixSlot::Suffix,
            "+38% to Cold Resistance",
            Some(15),
            false,
        ),
        mk_mod(1, AffixSlot::Prefix, "+15 Strength", Some(50), false),
    ];
    let risks = vec![
        ModRemovalDelta {
            mod_index: 0,
            mod_line: "+38% to Cold Resistance".to_string(),
            dps_delta_pct: 0.0,
            ehp_delta_pct: -10.0,
            max_hit_delta: -400.0,
            res_uncapped: vec!["Cold".to_string()],
        },
        ModRemovalDelta {
            mod_index: 1,
            mod_line: "+15 Strength".to_string(),
            dps_delta_pct: f64::NAN,
            ehp_delta_pct: f64::NEG_INFINITY,
            max_hit_delta: f64::INFINITY,
            res_uncapped: Vec::new(),
        },
    ];
    let rep = mk_report(mods, risks);
    let ranked = rank_mod_risks(&rep);
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0].mod_index, 1);
    assert_eq!(ranked[0].role_label, "Safe");
    assert!(ranked[0].loss_score.is_finite());
    assert_eq!(ranked[1].mod_index, 0);
    assert!(ranked[1].is_whittle_target);
    assert_eq!(ranked[1].role_label, "⚠ Whittle");
    assert_eq!(ranked[1].row_risk_css, "risk-protect");
}

#[test]
fn prelock_pills_distinguish_sockets_and_runes_socketed_without_warning_glyph() {
    let sock_item = PreLockCheckItem {
        label: "Max Artificer Sockets (2/2)".into(),
        applicable: true,
        passed: true,
        detail: "2/2 sockets".into(),
    };
    let rune_item = PreLockCheckItem {
        label: "Runes / Soul Cores Socketed".into(),
        applicable: true,
        passed: false,
        detail: "1 empty socket".into(),
    };
    assert_eq!(short_prelock_pill_text(&sock_item), "✓ Sockets");
    assert_eq!(short_prelock_pill_text(&rune_item), "! Runes");
}

#[test]
fn shared_move_targets_deduplicates_common_gain_notes() {
    let mk_mv = |action: &str, gain: &str| NextMoveRecommendation {
        action_label: action.into(),
        hit_prob_mid: 0.32,
        hit_prob_low: 0.27,
        hit_prob_high: 0.37,
        hit_label: "27-37%".into(),
        provenance: WeightProvenance::CalibratedEst,
        cost_ex: 5.0,
        cost_label: "5 Ex".into(),
        owned_all: true,
        missing_mats: Vec::new(),
        gain_note: gain.into(),
        risk_note: "Safe — adds 2 mods".into(),
        ev_score: 10.0,
    };
    let a = mk_mv("Exalt + Greater Omen", "Targets: Armour->Ele, Light Res");
    let b = mk_mv("Greater Exalt", "Targets: Armour->Ele, Light Res");
    let c = mk_mv("Fracturing Orb", "Locks 1 of 4 mods");
    assert_eq!(
        extract_shared_move_targets(&[&a, &b, &c]).as_deref(),
        Some("Targets: Armour->Ele, Light Res")
    );
    assert_eq!(extract_shared_move_targets(&[&a, &c]), None);
    assert_eq!(compact_hit_column(&a), "27–37%");
}

fn mk_dummy_plan(budget_ex: f64) -> CraftPlanReport {
    CraftPlanReport {
        mode: SolveMode::MinExpectedCost,
        targets: Vec::new(),
        steps: Vec::new(),
        compact_tracker_line: "Exalt -> done".to_string(),
        expected_cost_ex: 42.0,
        budget_ex,
        dp_budget_success_prob: 0.75,
        mc_summary: None,
        craft_vs_buy_verdict: CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex: 42.0,
            reason: "test".to_string(),
        },
        solve_ms: 3.0,
        reachable_states: 12,
        provenance: WeightProvenance::Deterministic,
        feasible: true,
        warning: None,
    }
}

#[test]
fn plan_report_keyed_by_candidate_raw_never_bleeds_across_items() {
    let mut st = CraftUiState::default();
    let gen_a = st.begin_plan_solve();
    assert!(st.apply_plan_ready("item_a".to_string(), gen_a, mk_dummy_plan(200.0)));
    assert!(st.plan_report_for("item_a").is_some());
    assert!(st.plan_report_for("item_b").is_none());
    assert!(st.plan_report_for("").is_none());

    // Switching items via reset_pool_search clears plan AND bumps generation so late
    // in-flight solves for item_a cannot land on item_b.
    let gen_inflight = st.begin_plan_solve();
    st.reset_pool_search();
    assert!(st.plan_report_for("item_a").is_none());
    assert!(!st.apply_plan_ready("item_a".to_string(), gen_inflight, mk_dummy_plan(200.0)));
}

#[test]
fn update_pinned_plan_diff_ignores_unique_and_unrelated_corrupted_drops() {
    let mut pinned_rep = mk_report(
        vec![
            mk_mod(0, AffixSlot::Prefix, "+95 to maximum Life", Some(73), false),
            mk_mod(
                1,
                AffixSlot::Suffix,
                "+42% to Fire Resistance",
                Some(72),
                false,
            ),
        ],
        Vec::new(),
    );
    pinned_rep.item.explicit_mods[0].group = "IncreasedLife".to_string();
    pinned_rep.item.explicit_mods[1].group = "FireResistance".to_string();

    let mut st = CraftUiState::default();
    st.last_pinned_plan = Some(PinnedCraftPlan {
        base_name: pinned_rep.item.base_name.clone(),
        item_type: pinned_rep.item.item_type.clone(),
        item_raw: "orig_craft".to_string(),
        item_state: pinned_rep.item.clone(),
        targets: Vec::new(),
        plan: Rc::new(mk_dummy_plan(0.0)),
        last_diff: None,
    });

    // 1. Unique item on the exact same base must be ignored completely.
    let mut unique_rep = mk_report(
        vec![mk_mod(
            0,
            AffixSlot::Prefix,
            "+50 to Spirit",
            Some(50),
            false,
        )],
        Vec::new(),
    );
    unique_rep.item.rarity = ItemRarity::Unique;
    unique_rep.item.corrupted = true;
    st.update_pinned_plan_diff("unique_drop", &unique_rep);
    assert!(st.last_pinned_plan.as_ref().unwrap().last_diff.is_none());
    assert_eq!(st.last_pinned_plan.as_ref().unwrap().item_raw, "orig_craft");

    // 2. Unrelated corrupted Rare on the same base sharing zero explicit mods/groups
    // must be ignored rather than marking the active craft Bricked.
    let mut unrelated_corrupted = mk_report(
        vec![mk_mod(
            0,
            AffixSlot::Suffix,
            "+18% to Light Radius",
            Some(12),
            false,
        )],
        Vec::new(),
    );
    unrelated_corrupted.item.explicit_mods[0].group = "LightRadius".to_string();
    unrelated_corrupted.item.corrupted = true;
    st.update_pinned_plan_diff("unrelated_corrupted_drop", &unrelated_corrupted);
    assert!(st.last_pinned_plan.as_ref().unwrap().last_diff.is_none());
    assert_eq!(st.last_pinned_plan.as_ref().unwrap().item_raw, "orig_craft");

    // 3. Actually Vaal-corrupting the pinned item (shares at least one mod/group) DOES update
    // the diff to Bricked.
    let mut vaaled_self = pinned_rep.clone();
    vaaled_self.item.corrupted = true;
    st.update_pinned_plan_diff("vaaled_self_raw", &vaaled_self);
    let pinned_after = st.last_pinned_plan.as_ref().unwrap();
    assert_eq!(pinned_after.item_raw, "vaaled_self_raw");
    assert_eq!(
        pinned_after.last_diff.as_ref().unwrap().outcome,
        CraftProgressOutcome::Bricked
    );
}

#[test]
fn clean_pool_stat_display_sanitizes_lua_placeholders_and_preserves_ranges() {
    assert_eq!(
        clean_pool_stat_display("You take {0:+}% of damage from Blocked Hits while Blocking"),
        "You take +#% of damage from Blocked Hits while Blocking"
    );
    assert_eq!(
        clean_pool_stat_display("Adds {0} to {1} Physical Damage"),
        "Adds # to # Physical Damage"
    );
    assert_eq!(
        clean_pool_stat_display("{0:+.1f}% to Critical Hit Chance"),
        "+#% to Critical Hit Chance"
    );
    assert_eq!(
        clean_pool_stat_display("+(80-100) to maximum Life"),
        "+(80-100) to maximum Life"
    );
}

#[test]
fn mc_caption_hides_budget_probability_when_uncapped_and_crystallisation_resolves_side() {
    let mc = McVerificationReport {
        trials: 10_000,
        p10_ex: 10.0,
        p25_ex: 20.0,
        p50_ex: 35.0,
        p75_ex: 55.0,
        p90_ex: 80.0,
        mean_ex: 40.0,
        success_rate: 1.0,
        prob_within_budget: 0.82,
        abstract_ev_ex: 39.0,
        abstract_vs_concrete_gap_pct: 2.5,
        gap_warning: None,
        avg_currency_used: Vec::new(),
        elapsed_ms: 2.1,
    };
    let uncapped = format_mc_distribution_caption(&mc, 0.0, 100.0);
    assert!(uncapped.contains("Uncapped budget"));
    assert!(!uncapped.contains("P(≤Budget)"));

    let capped = format_mc_distribution_caption(&mc, 100.0, 100.0);
    assert!(capped.contains("P(≤Budget) 82%"));
    assert!(!capped.contains("Uncapped budget"));

    let mut omens = VirtualBenchOmens::default();
    assert_eq!(
        resolve_essence_crystallisation_side(omens, AffixSlot::Prefix),
        None
    );
    omens.crystallisation = true;
    assert_eq!(
        resolve_essence_crystallisation_side(omens, AffixSlot::Prefix),
        Some(AffixSlot::Prefix)
    );
    assert_eq!(
        resolve_essence_crystallisation_side(omens, AffixSlot::Suffix),
        Some(AffixSlot::Suffix)
    );
    omens.dextral = true;
    assert_eq!(
        resolve_essence_crystallisation_side(omens, AffixSlot::Prefix),
        Some(AffixSlot::Suffix)
    );
    omens.dextral = false;
    omens.sinistral = true;
    assert_eq!(
        resolve_essence_crystallisation_side(omens, AffixSlot::Suffix),
        Some(AffixSlot::Prefix)
    );
}

#[test]
fn hybrid_target_labels_and_compact_delta_suppression_and_placeholder_percent() {
    // Hybrid armour/stun must not collide with pure Armour %
    assert_eq!(
        short_target_label(
            "(39-42)% increased Armour / +(95-136) to Stun Threshold",
            "G1"
        ),
        "Armour % / Stun"
    );
    assert_eq!(
        short_target_label("(92-110)% increased Armour", "G2"),
        "Armour %"
    );
    // `{0:+%}` without trailing `%` must preserve `%`
    assert_eq!(
        clean_pool_stat_display("You take {0:+%} of damage"),
        "You take +#% of damage"
    );
    assert_eq!(
        clean_pool_stat_display("You take {0:+%}% of damage"),
        "You take +#% of damage"
    );

    // Compact delta drops `< 1.0%` secondary EHP noise when primary DPS >= 5.0%
    let r = RankedModRisk {
        mod_index: 0,
        slot: AffixSlot::Prefix,
        line: "+115% increased Armour".to_string(),
        tier_rank: Some(1),
        tier_ilvl: Some(72),
        is_fractured: false,
        is_whittle_target: false,
        is_desecrated: false,
        is_unrevealed_desecrated: false,
        is_bloodmarked: false,
        has_pob_delta: true,
        dps_delta_pct: -31.4,
        ehp_delta_pct: -0.3,
        max_hit_delta: 0.0,
        res_uncapped: Vec::new(),
        loss_score: 31.4,
        role_label: "★ Keep",
        role_css: "keep",
        row_risk_css: "risk-protect",
    };
    let (compact_txt, _) = format_compact_delta(&r);
    assert_eq!(compact_txt, "-31.4% DPS");

    // Headline delta picks single dominant metric
    let (head_txt, _) = format_headline_delta(&r);
    assert_eq!(head_txt, "-31.4% DPS");

    // Caption includes symbol legend
    let mc = McVerificationReport {
        trials: 10_000,
        p10_ex: 10.0,
        p25_ex: 20.0,
        p50_ex: 35.0,
        p75_ex: 55.0,
        p90_ex: 80.0,
        mean_ex: 40.0,
        success_rate: 1.0,
        prob_within_budget: 0.75,
        abstract_ev_ex: 39.0,
        abstract_vs_concrete_gap_pct: 2.5,
        gap_warning: None,
        avg_currency_used: Vec::new(),
        elapsed_ms: 1.8,
    };
    let cap = format_mc_distribution_caption(&mc, 50.0, 100.0);
    assert!(cap.contains("◆ p50"));
    assert!(cap.contains("○ mean"));

    // CachedPoolIndex matches filter_grouped_pool results & counts exactly
    let mut rep = mk_report(Vec::new(), Vec::new());
    rep.prefix_pool.push(PoolEntryView {
        mod_id: "Life1".to_string(),
        slot: AffixSlot::Prefix,
        pool: ModPoolKind::Item,
        group: "IncreasedLife".to_string(),
        affix_name: "Hale".to_string(),
        stat_line: "+(40-50) to maximum Life".to_string(),
        tier_rank: 1,
        total_tiers: 3,
        required_ilvl: 50,
        mod_tags: vec!["life".to_string()],
        added_tags: Vec::new(),
        trade_hashes: Vec::new(),
        already_on_item_group: false,
    });
    rep.suffix_pool.push(PoolEntryView {
        mod_id: "Desec1".to_string(),
        slot: AffixSlot::Suffix,
        pool: ModPoolKind::Veiled,
        group: "DesecChaos".to_string(),
        affix_name: "of the Abyss".to_string(),
        stat_line: "+(15-20)% to Chaos Resistance".to_string(),
        tier_rank: 1,
        total_tiers: 1,
        required_ilvl: 65,
        mod_tags: vec!["chaos".to_string(), "resistance".to_string()],
        added_tags: Vec::new(),
        trade_hashes: Vec::new(),
        already_on_item_group: false,
    });
    let rep_rc = Rc::new(rep);
    let idx = CachedPoolIndex::build(&rep_rc);
    assert_eq!(idx.counts, compute_pool_counts(&rep_rc));
    assert_eq!(idx.counts.all, 2);
    assert_eq!(idx.counts.prefix, 1);
    assert_eq!(idx.counts.suffix, 1);
    assert_eq!(idx.counts.desecrated, 1);
    assert_eq!(idx.filter_indices(CraftPoolFilter::All, "life").len(), 1);
    assert_eq!(
        idx.filter_indices(CraftPoolFilter::Desecrated, "chaos")
            .len(),
        1
    );
    assert_eq!(
        idx.filter_indices(CraftPoolFilter::Prefix, "chaos").len(),
        0
    );
    // P03-06: CachedPoolIndex pre-sorts Item pool entries for suggest_extra_targets_from_index
    assert_eq!(idx.item_priority_indices.len(), 1);
    let extras = suggest_extra_targets_from_index(&idx, &[], 3);
    assert_eq!(extras.len(), 1);
    assert_eq!(extras[0].group, "IncreasedLife");
}

#[test]
fn r14_state_cancellation_pinned_matching_eligibility_bloodmarked_and_wallet_fixes() {
    // R14-02 & R14-14: cancel_bench_pob_eval bumps generation, clears loading/delta/slot,
    // and sync_bench_slot clears stale diff on slot switch.
    let mut st = CraftUiState::default();
    st.bench_omens.whittling = true;
    st.bench_pob_slot = Some("Ring 1".to_string());
    let g1 = st.begin_bench_pob_eval();
    assert!(st.bench_pob_loading);
    st.cancel_bench_pob_eval();
    assert!(!st.bench_pob_loading);
    assert!(st.bench_pob_slot.is_none());
    assert!(!st.apply_bench_pob_delta(g1, 10.0, 5.0, 100.0, "stale".into()));

    st.bench_pob_slot = Some("Ring 1".to_string());
    let g2 = st.begin_bench_pob_eval();
    assert!(st.apply_bench_pob_delta(g2, 8.0, 2.0, 50.0, "ok".into()));
    assert!(st.bench_pob_delta.is_some());
    st.sync_bench_slot("Ring 1");
    assert!(st.bench_pob_delta.is_some());
    st.sync_bench_slot("Ring 2");
    assert!(st.bench_pob_delta.is_none());
    assert!(st.bench_pob_slot.is_none());

    // R14-14: reset_pool_search resets bench_omens
    st.bench_omens.whittling = true;
    st.bench_omens.greater_ex = true;
    st.reset_pool_search();
    assert_eq!(st.bench_omens, VirtualBenchOmens::default());

    // R14-03: plan target mutations bump plan_generation and clear plan_loading
    let mut rep = mk_report(
        vec![mk_mod(
            0,
            AffixSlot::Prefix,
            "+90 to maximum Life",
            Some(44),
            false,
        )],
        Vec::new(),
    );
    rep.bloodmarked_pool.push(mk_pool_entry(
        "BloodSkill1",
        ModPoolKind::Bloodmarked,
        AffixSlot::Suffix,
        "BloodOffering",
        "Grants Skill: Level 18 Blood Offering",
        78,
        1,
        1,
        &["blood"],
        false,
    ));
    // R14-19: resolve_target_min_ilvl chains report.bloodmarked_pool
    assert_eq!(
        resolve_target_min_ilvl(&rep, "BloodOffering", AffixSlot::Suffix, 1),
        78
    );

    let pg1 = st.begin_plan_solve();
    assert!(st.plan_loading);
    let spec = CraftTargetSpec {
        group: "IncreasedLife".into(),
        label: "Max Life".into(),
        affix_type: AffixSlot::Prefix,
        min_tier: 2,
        min_ilvl: 50,
        essence_mod_id: None,
        trade_hashes: Vec::new(),
        min_roll_floor: None,
    };
    assert_eq!(st.add_plan_target(spec), Ok(true));
    assert!(!st.plan_loading);
    assert_ne!(st.plan_generation, pg1);
    assert!(!st.apply_plan_ready("item_a".into(), pg1, mk_dummy_plan(100.0)));

    let pg2 = st.begin_plan_solve();
    st.cycle_plan_target_tier(0, &rep);
    assert!(!st.plan_loading);
    assert_ne!(st.plan_generation, pg2);

    let pg3 = st.begin_plan_solve();
    st.remove_plan_target(0);
    assert!(!st.plan_loading);
    assert_ne!(st.plan_generation, pg3);

    // R14-10: Corrupted Rare is NOT tagged as Whittling target & hides Pre-Vaal guard
    let mut corr_rep = rep.clone();
    corr_rep.craftable = false;
    corr_rep.item.corrupted = true;
    let corr_ranked = rank_mod_risks(&corr_rep);
    assert!(!corr_ranked[0].is_whittle_target);
    assert!(!item_can_be_locked(&corr_rep.item));
    assert!(!compact_pre_vaal_should_show(&corr_rep.item));

    // Magic 2-mod item with 0 open slots must NOT trigger Compact Pre-Vaal guard
    let mut magic_item = rep.item.clone();
    magic_item.rarity = ItemRarity::Magic;
    magic_item.open_prefixes = 0;
    magic_item.open_suffixes = 0;
    assert!(!compact_pre_vaal_should_show(&magic_item));

    // R14-11: bench_orb_is_ineligible & format_bench_live_footer
    assert!(bench_orb_is_ineligible(
        BenchOrbButton::Exalt,
        &corr_rep.item
    ));
    assert!(bench_orb_is_ineligible(
        BenchOrbButton::Annul,
        &corr_rep.item
    ));
    assert!(!bench_orb_is_ineligible(BenchOrbButton::Annul, &magic_item));
    assert!(bench_orb_is_ineligible(BenchOrbButton::Chaos, &magic_item));

    let mut jewel = rep.item.clone();
    jewel.item_type = "Jewel".to_string();
    assert!(bench_orb_is_ineligible(BenchOrbButton::AbyssalBone, &jewel));
    let mut desec_boots = rep.item.clone();
    desec_boots.explicit_mods[0].is_desecrated = true;
    assert!(bench_orb_is_ineligible(
        BenchOrbButton::AbyssalBone,
        &desec_boots
    ));
    assert!(!bench_orb_is_ineligible(
        BenchOrbButton::AbyssalBone,
        &rep.item
    ));

    let mut frac_boots = rep.item.clone();
    frac_boots.explicit_mods[0].is_fractured = true;
    let frac_foot = format_bench_live_footer(&frac_boots, &frac_boots.whittling_target());
    assert!(frac_foot.contains("Already fractured"), "{frac_foot}");
    let magic_foot = format_bench_live_footer(&magic_item, &magic_item.whittling_target());
    assert!(
        magic_foot.contains("Live Whittle: Needs Rare"),
        "{magic_foot}"
    );
    assert!(magic_foot.contains("Fracture: Needs Rare"), "{magic_foot}");

    // R14-12: 2× Exalt omen toggle never hijacks plain Exalt into GreaterExalt
    let mut omens = VirtualBenchOmens {
        greater_ex: true,
        ..Default::default()
    };
    let (act, lbl, det) = resolve_bench_orb_action(BenchOrbButton::Exalt, omens, &rep.item);
    assert_eq!(act, CraftPlanAction::Exalt);
    assert_eq!(lbl, "Exalt");
    assert!(det.contains("Omen of Greater Exaltation"));
    omens.sinistral = true;
    let (act_s, _, _) = resolve_bench_orb_action(BenchOrbButton::Exalt, omens, &rep.item);
    assert_eq!(act_s, CraftPlanAction::ExaltSinistral);

    // R14-13: PinnedCraftPlan::matches_item shared across target seeding & compact tracker
    let pinned = PinnedCraftPlan {
        base_name: rep.item.base_name.clone(),
        item_type: rep.item.item_type.clone(),
        item_raw: "rare_orig".into(),
        item_state: rep.item.clone(),
        targets: vec![CraftTargetSpec {
            group: "MovementVelocity".into(),
            label: "Move Speed".into(),
            affix_type: AffixSlot::Prefix,
            min_tier: 1,
            min_ilvl: 82,
            essence_mod_id: None,
            trade_hashes: Vec::new(),
            min_roll_floor: None,
        }],
        plan: Rc::new(mk_dummy_plan(50.0)),
        last_diff: None,
    };
    let mut uniq_same_base = rep.clone();
    uniq_same_base.item.rarity = ItemRarity::Unique;
    assert!(!pinned.matches_item(&uniq_same_base.item));
    assert!(pinned.matches_item(&rep.item));
    st.last_pinned_plan = Some(pinned);
    st.targets_seeded_for_raw = None;
    st.ensure_targets_seeded("uniq_raw", &uniq_same_base);
    assert!(st.selected_targets.is_empty());

    // R14-21: SSF cap_sub wording, budget_preset_matches <= 0/non-finite, and qty > 0 count
    let mut w = WalletState::new("Standard");
    w.mode = BudgetMode::SsfOwnedOnly;
    w.budget_ex = Some(200.0);
    assert_eq!(
        format_wallet_policy_prefix(&w, 100.0),
        "Mode: SSF Owned Only"
    );
    w.mode = BudgetMode::TradeLiquid;
    assert!(format_wallet_policy_prefix(&w, 100.0).starts_with("Cap: "));
    assert!(budget_preset_matches(Some(0.0), None));
    assert!(budget_preset_matches(Some(-5.0), None));
    assert!(budget_preset_matches(Some(f64::NAN), None));
    assert!(budget_preset_matches(None, Some(0.0)));
}

#[test]
fn eval07_wallet_dirty_solve_mode_cancel_and_jewel_flask_charm_pools() {
    // #1: wallet_dirty clears on start_background_refresh and invalidate_report
    let mut st = CraftUiState::default();
    st.wallet_dirty = true;
    let _ = st.start_background_refresh("item_raw", "Ring 1");
    assert!(!st.wallet_dirty);
    st.wallet_dirty = true;
    st.invalidate_report();
    assert!(!st.wallet_dirty);

    // #5: set_solve_mode while plan_loading cancels in-flight solve and bumps generation
    st.solve_mode = SolveMode::MinExpectedCost;
    let g1 = st.begin_plan_solve();
    assert!(st.plan_loading);
    assert_eq!(
        st.set_solve_mode(SolveMode::MinExpectedCost),
        (false, false)
    );
    assert!(st.plan_loading);
    assert_eq!(st.set_solve_mode(SolveMode::SsfOwnedOnly), (true, true));
    assert!(!st.plan_loading);
    assert_ne!(st.plan_generation, g1);
    assert!(!st.apply_plan_ready("item_a".into(), g1, mk_dummy_plan(50.0)));
    assert_eq!(
        st.set_solve_mode(SolveMode::MaxBudgetSurvival),
        (true, false)
    );

    // #6: Jewel / Flask / Charm pools populate CachedPoolIndex & seed_default_targets
    for (kind, item_type, stat_pre, stat_suf) in [
        (
            ModPoolKind::Jewel,
            "Jewel",
            "10% increased Maximum Energy Shield",
            "+12% to Critical Damage Bonus",
        ),
        (
            ModPoolKind::Flask,
            "Flask",
            "30% increased Amount Recovered",
            "Removes Bleeding on use",
        ),
        (
            ModPoolKind::Charm,
            "Charm",
            "20% increased Duration",
            "15% reduced Charges per use",
        ),
    ] {
        let mut rep = mk_report(Vec::new(), Vec::new());
        rep.item.item_type = item_type.to_string();
        rep.prefix_pool.push(mk_pool_entry(
            "P1",
            kind,
            AffixSlot::Prefix,
            "PreGrp",
            stat_pre,
            50,
            1,
            2,
            &["tag"],
            false,
        ));
        rep.suffix_pool.push(mk_pool_entry(
            "S1",
            kind,
            AffixSlot::Suffix,
            "SufGrp",
            stat_suf,
            50,
            1,
            2,
            &["tag"],
            false,
        ));
        let rep_rc = Rc::new(rep);
        let idx = CachedPoolIndex::build(&rep_rc);
        assert_eq!(idx.item_priority_indices.len(), 2, "{item_type}");
        let extras = suggest_extra_targets_from_index(&idx, &[], 3);
        assert_eq!(extras.len(), 2, "{item_type}");
        let seeded = seed_default_targets(&rep_rc);
        assert_eq!(seeded.len(), 2, "{item_type}");
    }

    // #6: Flask and Charm dim Alchemy (Normal) and Regal (Magic) while keeping Transmute/Augment
    let base_rep = mk_report(Vec::new(), Vec::new());
    for kind in ["Flask", "Charm"] {
        let mut norm = base_rep.item.clone();
        norm.item_type = kind.to_string();
        norm.rarity = ItemRarity::Normal;
        assert!(!bench_orb_is_ineligible(BenchOrbButton::Transmute, &norm));
        assert!(bench_orb_is_ineligible(BenchOrbButton::Alchemy, &norm));

        let mut magic = norm.clone();
        magic.rarity = ItemRarity::Magic;
        magic.open_prefixes = 1;
        assert!(!bench_orb_is_ineligible(BenchOrbButton::Augment, &magic));
        assert!(bench_orb_is_ineligible(BenchOrbButton::Regal, &magic));
    }
}
