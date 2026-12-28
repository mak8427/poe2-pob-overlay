//! Comprehensive unit tests + 100,000-trial concrete simulator cross-check for `advisor`.

use super::moves_essence::{essence_tier_quality_factor, evaluate_essence_outcome};
use super::moves_exalt::effective_tags_without_mod;
use super::pricing::build_recommendation;
use super::scorer::{friendly_group_name, mod_to_sensitivity_keys, short_stat_line};
use super::*;
use crate::data::{
    CraftBase, CraftEssence, CraftMod, CraftPoolExport, EssenceTier, ResolvedEssenceOutcome,
};
use crate::rules::{
    AbyssalBoneTier, ChaosOmens, SideOmen, chaos_add_possible_slots, chaos_removal_distribution,
    evaluate_fracturing_orb,
};
use crate::wallet::{BudgetMode, WalletValuationMode};
use crate::weights::{ALPHA_MID, ProbabilityEstimate, hit_prob_with_range};
use poe2_price::economy::ExchangeItemEntry;

/// Deterministic fast SplitMix64 PRNG for the 100,000-trial concrete simulator cross-check.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn next_f64(&mut self) -> f64 {
        // 53-bit uniform in [0, 1)
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
    fn sample_weighted(&mut self, weights: &[f64]) -> usize {
        let total: f64 = weights.iter().sum();
        let mut r = self.next_f64() * total;
        for (i, &w) in weights.iter().enumerate() {
            r -= w;
            if r <= 0.0 {
                return i;
            }
        }
        weights.len().saturating_sub(1)
    }
}

#[allow(clippy::too_many_arguments)]
fn mk_mod(
    id: &str,
    pool: ModPoolKind,
    affix: &str,
    name: &str,
    group: &str,
    level: u8,
    stat: &str,
    wkeys: &[&str],
    wvals: &[u32],
    added: &[&str],
) -> CraftMod {
    CraftMod {
        id: id.into(),
        pool,
        affix: affix.into(),
        name: name.into(),
        group: group.into(),
        level,
        stats: vec![stat.into()],
        weight_keys: wkeys.iter().map(|s| s.to_string()).collect(),
        weight_vals: wvals.to_vec(),
        mod_tags: vec![],
        added_tags: added.iter().map(|s| s.to_string()).collect(),
        trade_hashes: vec![],
    }
}

fn build_rich_test_pool() -> CraftPool {
    let mut export = CraftPoolExport {
        pob_version: "0.27.0-m2-test".into(),
        ..Default::default()
    };
    export.bases = vec![
        CraftBase {
            id: "BodyStr1".into(),
            name: "Adorned Coat".into(),
            item_type: "Body Armour".into(),
            tags: vec![
                "armour".into(),
                "body_armour".into(),
                "str_armour".into(),
                "default".into(),
            ],
            armour: 420.0,
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "Ring1".into(),
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "Wand1".into(),
            name: "Attuned Wand".into(),
            item_type: "Wand".into(),
            tags: vec!["wand".into(), "onehand".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
    ];

    export.mods = vec![
        // Prefixes on Body Armour / Ring
        mk_mod(
            "Life1",
            ModPoolKind::Item,
            "Prefix",
            "Hale",
            "IncreasedLife",
            1,
            "+(10-19) to maximum Life",
            &["body_armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Life4",
            ModPoolKind::Item,
            "Prefix",
            "Stalwart",
            "IncreasedLife",
            28,
            "+(50-65) to maximum Life",
            &["body_armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Life7",
            ModPoolKind::Item,
            "Prefix",
            "Rotund",
            "IncreasedLife",
            46,
            "+(100-119) to maximum Life",
            &["body_armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Life10",
            ModPoolKind::Item,
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            68,
            "+(160-185) to maximum Life",
            &["body_armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Life13",
            ModPoolKind::Item,
            "Prefix",
            "Prime",
            "IncreasedLife",
            80,
            "+(225-250) to maximum Life",
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "ArmourFlat1",
            ModPoolKind::Item,
            "Prefix",
            "Lacquered",
            "LocalPhysicalDamageReductionRating",
            10,
            "+(20-35) to Armour",
            &["str_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "ArmourFlat5",
            ModPoolKind::Item,
            "Prefix",
            "Plated",
            "LocalPhysicalDamageReductionRating",
            45,
            "+(120-150) to Armour",
            &["str_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "ArmourFlat8",
            ModPoolKind::Item,
            "Prefix",
            "Carapace",
            "LocalPhysicalDamageReductionRating",
            75,
            "+(250-300) to Armour",
            &["str_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "ArmourPct2",
            ModPoolKind::Item,
            "Prefix",
            "Reinforced",
            "LocalPhysicalDamageReductionRatingPercent",
            22,
            "(35-45)% increased Armour",
            &["str_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "ArmourPct6",
            ModPoolKind::Item,
            "Prefix",
            "Impregnable",
            "LocalPhysicalDamageReductionRatingPercent",
            65,
            "(90-105)% increased Armour",
            &["str_armour", "default"],
            &[1, 0],
            &[],
        ),
        // Low-cap group whose HIGHEST tier is iLv 24 < floor 35 (tests Max-Tier Retention!)
        mk_mod(
            "LowLight1",
            ModPoolKind::Item,
            "Prefix",
            "Dim",
            "LightRadiusAndAccuracy",
            8,
            "+(5-8)% Light Radius",
            &["body_armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "LowLight2",
            ModPoolKind::Item,
            "Prefix",
            "Bright",
            "LightRadiusAndAccuracy",
            24,
            "+(10-15)% Light Radius",
            &["body_armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Mana2",
            ModPoolKind::Item,
            "Prefix",
            "Cobalt",
            "IncreasedMana",
            12,
            "+(25-35) to maximum Mana",
            &["body_armour", "ring", "wand", "default"],
            &[1, 1, 1, 0],
            &[],
        ),
        mk_mod(
            "Mana8",
            ModPoolKind::Item,
            "Prefix",
            "Mazarine",
            "IncreasedMana",
            65,
            "+(125-149) to maximum Mana",
            &["body_armour", "ring", "wand", "default"],
            &[1, 1, 1, 0],
            &[],
        ),
        mk_mod(
            "Spirit4",
            ModPoolKind::Item,
            "Prefix",
            "Medium",
            "BaseSpirit",
            55,
            "+(40-50) to Spirit",
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ),
        // Suffixes
        mk_mod(
            "FireRes1",
            ModPoolKind::Item,
            "Suffix",
            "of the Whelpling",
            "FireResistance",
            1,
            "+(6-10)% to Fire Resistance",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "FireRes6",
            ModPoolKind::Item,
            "Suffix",
            "of the Volcano",
            "FireResistance",
            60,
            "+(31-35)% to Fire Resistance",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "FireRes8",
            ModPoolKind::Item,
            "Suffix",
            "of Tzteosh",
            "FireResistance",
            82,
            "+(41-45)% to Fire Resistance",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "ColdRes4",
            ModPoolKind::Item,
            "Suffix",
            "of the Yeti",
            "ColdResistance",
            38,
            "+(21-25)% to Cold Resistance",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "ColdRes8",
            ModPoolKind::Item,
            "Suffix",
            "of Haast",
            "ColdResistance",
            82,
            "+(41-45)% to Cold Resistance",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "ChaosRes5",
            ModPoolKind::Item,
            "Suffix",
            "of Bameth",
            "ChaosResistance",
            81,
            "+(24-27)% to Chaos Resistance",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "ArmourEle6",
            ModPoolKind::Item,
            "Suffix",
            "of Tempering",
            "ArmourAppliesToElementalDamage",
            81,
            "+(44-50)% of Armour also applies to Elemental Damage",
            &["str_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "Stun1",
            ModPoolKind::Item,
            "Suffix",
            "of Recovery",
            "StunThreshold",
            14,
            "+(10-20) to Stun Threshold",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Stun5",
            ModPoolKind::Item,
            "Suffix",
            "of Stability",
            "StunThreshold",
            56,
            "+(80-100) to Stun Threshold",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Str2",
            ModPoolKind::Item,
            "Suffix",
            "of the Wrestler",
            "Strength",
            15,
            "+(10-14) to Strength",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "Str7",
            ModPoolKind::Item,
            "Suffix",
            "of the Titan",
            "Strength",
            74,
            "+(30-33) to Strength",
            &["armour", "ring", "default"],
            &[1, 1, 0],
            &[],
        ),
        mk_mod(
            "AttrReq2",
            ModPoolKind::Item,
            "Suffix",
            "of Ease",
            "LocalAttributeRequirements",
            20,
            "20% reduced Attribute Requirements",
            &["armour", "default"],
            &[1, 0],
            &[],
        ),
        // Veiled mods for Abyssal Bone unveil testing
        mk_mod(
            "VeiledBodyLife1",
            ModPoolKind::Veiled,
            "Prefix",
            "Ulaman's",
            "AbyssBodyLife",
            65,
            "+(85-105) to maximum Life",
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "VeiledBodyEleRes1",
            ModPoolKind::Veiled,
            "Suffix",
            "Kurgal's",
            "AbyssBodyRes",
            65,
            "+(18-22)% to all Elemental Resistances",
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "VeiledBodyDur1",
            ModPoolKind::Veiled,
            "Prefix",
            "Amanamu's",
            "AbyssBodyDuration",
            25,
            "(15-20)% increased Skill Effect Duration",
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ),
        mk_mod(
            "VeiledBodyAil1",
            ModPoolKind::Veiled,
            "Suffix",
            "Amanamu's",
            "AbyssBodyAilment",
            52,
            "(20-30)% increased Ailment Threshold",
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ),
        // Essence-exclusive Perfect Essence target mod
        mk_mod(
            "PerfectEssLife",
            ModPoolKind::Item,
            "Prefix",
            "Essence",
            "IncreasedLife",
            75,
            "+(180-200) to maximum Life",
            &["default"],
            &[0],
            &[],
        ),
        mk_mod(
            "PerfectEssArmourEle",
            ModPoolKind::Item,
            "Suffix",
            "Essence",
            "ArmourAppliesToElementalDamage",
            75,
            "+(36-42)% of Armour also applies to Elemental Damage",
            &["default"],
            &[0],
            &[],
        ),
    ];

    export.essences = vec![
        CraftEssence {
            id: "GreaterEssLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "Life10".into())]),
        },
        CraftEssence {
            id: "PerfectEssArmourEle".into(),
            name: "Perfect Essence of Insulation".into(),
            tier: "Perfect".into(),
            tier_level: 75,
            essence_type: "Defence".into(),
            mods: HashMap::from([("Body Armour".into(), "PerfectEssArmourEle".into())]),
        },
    ];

    CraftPool::from_export(export)
}

fn sample_economy() -> EconomySnapshot {
    let mut eco = EconomySnapshot {
        league: "Conquerors of Wraeclast".into(),
        divine_ex_rate: 300.0,
        chaos_ex_rate: 12.0,
        currency_rates_live: true,
        ..Default::default()
    };
    let prices = [
        ("exalted orb", 1.0),
        ("greater exalted orb", 7.0),
        ("perfect exalted orb", 720.0),
        ("orb of augmentation", 0.25),
        ("greater orb of augmentation", 0.5),
        ("perfect orb of augmentation", 60.0),
        ("regal orb", 1.0),
        ("greater regal orb", 2.5),
        ("perfect regal orb", 22.0),
        ("chaos orb", 12.5),
        ("fracturing orb", 780.0),
        ("omen of sinistral exaltation", 15.0),
        ("omen of dextral exaltation", 9.0),
        ("omen of greater exaltation", 5.0),
        ("omen of whittling", 1200.0),
        ("omen of sinistral erasure", 1800.0),
        ("omen of dextral erasure", 1400.0),
        ("omen of sinistral crystallisation", 63.0),
        ("omen of dextral crystallisation", 80.0),
        ("omen of sinistral necromancy", 105.0),
        ("omen of dextral necromancy", 66.0),
        ("omen of abyssal echoes", 710.0),
        ("preserved rib", 8.0),
        ("ancient rib", 650.0),
        ("greater essence of the body", 12.0),
        ("perfect essence of insulation", 75.0),
    ];
    for (k, px) in prices {
        eco.exchange_items.insert(
            k.to_string(),
            ExchangeItemEntry {
                name: k.to_string(),
                price_ex: px,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
    }
    eco
}

/// HARD EXIT GATE: 100,000-Trial Concrete Simulator Cross-Check (< 0.3% tolerance!).
///
/// Cross-checks analytical `advisor.rs` hit probabilities directly against a concrete
/// single-step SplitMix64 Monte Carlo simulator across all required PoE 2 1.0 combos:
/// 1. Exalt / Greater Exalt (with Max-Tier Retention!) / Perfect Exalt + Sinistral / Dextral
/// 2. Greater Exaltation (2 sequential rolls without duplicate group — both single-side & mixed)
/// 3. Whittling + Chaos AND Whittling + Sinistral Erasure
/// 4. Preserved Bone / Ancient Bone + Abyssal Echoes (`1 - (1 - p3)^2`!)
/// 5. Fracturing Orb (`1/4` vs `1/3` unrevealed Desecrated!)
#[test]
fn monte_carlo_100k_cross_check_within_0_3_pct() {
    const TRIALS: usize = 100_000;
    const TOLERANCE: f64 = 0.003; // 0.3%

    let pool = build_rich_test_pool();
    let weights = WeightTable::builtin_clean_room();
    let mut rng = SplitMix64::new(0x00C0_FFEE_2026_1000);

    let raw_rare = "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of the Volcano\" (Tier: 3) }\n+33(31-35)% to Fire Resistance\n";
    let item = CraftItemState::parse(raw_rare, Some(&pool));
    assert_eq!((item.open_prefixes, item.open_suffixes), (2, 1));

    let tag_refs = item.effective_tag_refs();
    let existing_groups: HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let all_item_elig =
        pool.eligible_mods_for_item(&tag_refs, 82, &[ModPoolKind::Item], None, true);

    let is_target_prefix = |em: &EligibleMod<'_>| {
        matches!(
            em.mod_entry.group.as_str(),
            "IncreasedLife" | "LocalPhysicalDamageReductionRatingPercent"
        ) && em.tier_rank <= 2
    };
    let is_target_suffix = |em: &EligibleMod<'_>| {
        matches!(
            em.mod_entry.group.as_str(),
            "ChaosResistance" | "ArmourAppliesToElementalDamage" | "ColdResistance"
        ) && em.tier_rank <= 2
    };

    // --- 1A. Exalt + Sinistral (Prefix) ---
    let p_pool_exalt = filter_eligible_for_roll(
        &all_item_elig,
        &existing_groups,
        &[AffixSlot::Prefix],
        82,
        None,
    );
    let ana_exalt_sin =
        hit_prob_with_range(&p_pool_exalt, is_target_prefix, &weights, "armour").mid;
    let w_exalt_sin: Vec<f64> = p_pool_exalt
        .iter()
        .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
        .collect();
    let mut hits = 0usize;
    for _ in 0..TRIALS {
        let pick = rng.sample_weighted(&w_exalt_sin);
        if is_target_prefix(&p_pool_exalt[pick]) {
            hits += 1;
        }
    }
    let mc_exalt_sin = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] Exalt+Sinistral: analytical={:.4}% mc={:.4}% diff={:.4}%",
        ana_exalt_sin * 100.0,
        mc_exalt_sin * 100.0,
        (ana_exalt_sin - mc_exalt_sin).abs() * 100.0
    );
    assert!(
        (ana_exalt_sin - mc_exalt_sin).abs() < TOLERANCE,
        "Exalt+Sinistral mismatch: analytical={ana_exalt_sin:.5}, mc={mc_exalt_sin:.5}"
    );

    // --- 1B. Greater Exalt (floor 35 + Max-Tier Retention!) + Sinistral ---
    // Remove LightRadius from existing groups so LowLight2 (max tier iLv 24 < floor 35!) IS retained!
    let mut no_light_groups = existing_groups.clone();
    no_light_groups.remove("LightRadiusAndAccuracy");
    let p_pool_gex = filter_eligible_for_roll(
        &all_item_elig,
        &no_light_groups,
        &[AffixSlot::Prefix],
        82,
        orb_level_floor(CurrencyOrb::GreaterExalted),
    );
    assert!(
        p_pool_gex.iter().any(|em| em.mod_entry.id == "LowLight2")
            && !p_pool_gex.iter().any(|em| em.mod_entry.id == "LowLight1"),
        "Greater Exalt must retain highest tier (LowLight2 iLv 24) and drop LowLight1"
    );
    let ana_gex = hit_prob_with_range(&p_pool_gex, is_target_prefix, &weights, "armour").mid;
    let w_gex: Vec<f64> = p_pool_gex
        .iter()
        .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
        .collect();
    hits = 0;
    for _ in 0..TRIALS {
        let pick = rng.sample_weighted(&w_gex);
        if is_target_prefix(&p_pool_gex[pick]) {
            hits += 1;
        }
    }
    let mc_gex = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] GreaterExalt+Sinistral(Retention): analytical={:.4}% mc={:.4}% diff={:.4}%",
        ana_gex * 100.0,
        mc_gex * 100.0,
        (ana_gex - mc_gex).abs() * 100.0
    );
    assert!(
        (ana_gex - mc_gex).abs() < TOLERANCE,
        "GreaterExalt+Sinistral (Max-Tier Retention) mismatch: analytical={ana_gex:.5}, mc={mc_gex:.5}"
    );

    // --- 1C. Perfect Exalt (floor 50) + Dextral (Suffix) ---
    let s_pool_pex = filter_eligible_for_roll(
        &all_item_elig,
        &existing_groups,
        &[AffixSlot::Suffix],
        82,
        orb_level_floor(CurrencyOrb::PerfectExalted),
    );
    let ana_pex_dex = hit_prob_with_range(&s_pool_pex, is_target_suffix, &weights, "armour").mid;
    let w_pex_dex: Vec<f64> = s_pool_pex
        .iter()
        .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
        .collect();
    hits = 0;
    for _ in 0..TRIALS {
        let pick = rng.sample_weighted(&w_pex_dex);
        if is_target_suffix(&s_pool_pex[pick]) {
            hits += 1;
        }
    }
    let mc_pex_dex = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] PerfectExalt+Dextral: analytical={:.4}% mc={:.4}% diff={:.4}%",
        ana_pex_dex * 100.0,
        mc_pex_dex * 100.0,
        (ana_pex_dex - mc_pex_dex).abs() * 100.0
    );
    assert!(
        (ana_pex_dex - mc_pex_dex).abs() < TOLERANCE,
        "PerfectExalt+Dextral mismatch: analytical={ana_pex_dex:.5}, mc={mc_pex_dex:.5}"
    );

    // --- 2A. Greater Exaltation + Sinistral (2 sequential rolls without duplicate group!) ---
    let tflags_ge: Vec<bool> = p_pool_gex.iter().map(is_target_prefix).collect();
    let ana_ge_sin = greater_exaltation_hit_prob_at_alpha(
        &p_pool_gex,
        &tflags_ge,
        &w_gex,
        2,
        1,
        Some(SideOmen::Sinistral),
        &tag_refs,
    );
    hits = 0;
    for _ in 0..TRIALS {
        let i1 = rng.sample_weighted(&w_gex);
        if tflags_ge[i1] {
            hits += 1;
            continue;
        }
        let g1 = p_pool_gex[i1].mod_entry.group.as_str();
        let rem_indices: Vec<usize> = (0..p_pool_gex.len())
            .filter(|&i| p_pool_gex[i].mod_entry.group != g1)
            .collect();
        let rem_w: Vec<f64> = rem_indices.iter().map(|&i| w_gex[i]).collect();
        let i2 = rem_indices[rng.sample_weighted(&rem_w)];
        if tflags_ge[i2] {
            hits += 1;
        }
    }
    let mc_ge_sin = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] GreaterExaltation+Sinistral: analytical={:.4}% mc={:.4}% diff={:.4}%",
        ana_ge_sin * 100.0,
        mc_ge_sin * 100.0,
        (ana_ge_sin - mc_ge_sin).abs() * 100.0
    );
    assert!(
        (ana_ge_sin - mc_ge_sin).abs() < TOLERANCE,
        "GreaterExaltation+Sinistral mismatch: analytical={ana_ge_sin:.5}, mc={mc_ge_sin:.5}"
    );

    // --- 2B. Greater Exaltation Mixed (2P/1S open: 50/50 Prefix/Suffix roll 1; hitting Suffix forces Prefix on roll 2!) ---
    let mixed_pool = filter_eligible_for_roll(
        &all_item_elig,
        &existing_groups,
        &[AffixSlot::Prefix, AffixSlot::Suffix],
        82,
        None,
    );
    let tflags_mix: Vec<bool> = mixed_pool
        .iter()
        .map(|em| is_target_prefix(em) || is_target_suffix(em))
        .collect();
    let w_mix: Vec<f64> = mixed_pool
        .iter()
        .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
        .collect();
    let ana_ge_mix = greater_exaltation_hit_prob_at_alpha(
        &mixed_pool,
        &tflags_mix,
        &w_mix,
        2,
        1,
        None,
        &tag_refs,
    );
    let pre_indices: Vec<usize> = (0..mixed_pool.len())
        .filter(|&i| mixed_pool[i].mod_entry.slot() == AffixSlot::Prefix)
        .collect();
    let pre_weights: Vec<f64> = pre_indices.iter().map(|&i| w_mix[i]).collect();
    let suf_indices: Vec<usize> = (0..mixed_pool.len())
        .filter(|&i| mixed_pool[i].mod_entry.slot() == AffixSlot::Suffix)
        .collect();
    let suf_weights: Vec<f64> = suf_indices.iter().map(|&i| w_mix[i]).collect();
    hits = 0;
    for _ in 0..TRIALS {
        let pick_pre_1 = rng.next_f64() < 0.5;
        let i1 = if pick_pre_1 {
            pre_indices[rng.sample_weighted(&pre_weights)]
        } else {
            suf_indices[rng.sample_weighted(&suf_weights)]
        };
        if tflags_mix[i1] {
            hits += 1;
            continue;
        }
        let g1 = mixed_pool[i1].mod_entry.group.as_str();
        let s1 = mixed_pool[i1].mod_entry.slot();
        let rem_p = 2u8 - u8::from(s1 == AffixSlot::Prefix);
        let rem_s = 1u8 - u8::from(s1 == AffixSlot::Suffix);
        let rem_pre: Vec<usize> = pre_indices
            .iter()
            .copied()
            .filter(|&i| rem_p > 0 && mixed_pool[i].mod_entry.group != g1)
            .collect();
        let rem_suf: Vec<usize> = suf_indices
            .iter()
            .copied()
            .filter(|&i| rem_s > 0 && mixed_pool[i].mod_entry.group != g1)
            .collect();
        let chosen_side = match (!rem_pre.is_empty(), !rem_suf.is_empty()) {
            (true, true) => {
                if rng.next_f64() < 0.5 {
                    &rem_pre
                } else {
                    &rem_suf
                }
            }
            (true, false) => &rem_pre,
            (false, true) => &rem_suf,
            (false, false) => continue,
        };
        let rem_w: Vec<f64> = chosen_side.iter().map(|&i| w_mix[i]).collect();
        let i2 = chosen_side[rng.sample_weighted(&rem_w)];
        if tflags_mix[i2] {
            hits += 1;
        }
    }
    let mc_ge_mix = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] GreaterExaltation(Mixed 2P/1S): analytical={:.4}% mc={:.4}% diff={:.4}%",
        ana_ge_mix * 100.0,
        mc_ge_mix * 100.0,
        (ana_ge_mix - mc_ge_mix).abs() * 100.0
    );
    assert!(
        (ana_ge_mix - mc_ge_mix).abs() < TOLERANCE,
        "GreaterExaltation mixed mismatch: analytical={ana_ge_mix:.5}, mc={mc_ge_mix:.5}"
    );

    // --- 3A & 3B. Whittling + Chaos AND Whittling + Sinistral Erasure ---
    // Suffix `of the Whelpling` is iLv 1 (lowest overall -> plain Whittling removes Suffix!).
    // Prefix `Dim` is iLv 8 (lowest Prefix -> Whittling + Sinistral Erasure removes Prefix!).
    let raw_whittle = "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+240(225-250) to maximum Life\n{ Prefix Modifier \"Carapace\" (Tier: 1) }\n+270(250-300) to Armour\n{ Suffix Modifier \"of the Whelpling\" (Tier: 8) }\n+8(6-10)% to Fire Resistance\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44(41-45)% to Cold Resistance\n";
    let item_w = CraftItemState::parse(raw_whittle, Some(&pool));
    assert_eq!(item_w.whittling_target().target_indices, vec![3]);
    assert_eq!(
        item_w
            .whittling_with_erasure_target(AffixSlot::Prefix)
            .target_indices,
        vec![0]
    );
    let is_any_target = |em: &EligibleMod<'_>| {
        matches!(
            em.mod_entry.group.as_str(),
            "LocalPhysicalDamageReductionRatingPercent"
                | "ChaosResistance"
                | "ArmourAppliesToElementalDamage"
                | "BaseSpirit"
        )
    };

    for (label, chaos_omens) in [
        (
            "Whittling+Chaos",
            ChaosOmens {
                whittling: true,
                erasure: None,
            },
        ),
        (
            "Whittling+SinistralErasure",
            ChaosOmens {
                whittling: true,
                erasure: Some(SideOmen::Sinistral),
            },
        ),
        (
            "Whittling+DextralErasure",
            ChaosOmens {
                whittling: true,
                erasure: Some(SideOmen::Dextral),
            },
        ),
    ] {
        let ana_c = eval_chaos_hit_prob_with_range(
            &pool,
            &item_w,
            CurrencyOrb::Chaos,
            chaos_omens,
            82,
            &[ModPoolKind::Item],
            false,
            is_any_target,
            &weights,
            "armour",
        )
        .mid;
        let rem_dist = chaos_removal_distribution(&item_w, chaos_omens);
        let rem_w: Vec<f64> = rem_dist.iter().map(|(_, p)| *p).collect();
        // Precompute per-removal concrete add pool for fast 100k MC loop
        let per_rem: Vec<(Vec<EligibleMod<'_>>, Vec<f64>)> = rem_dist
            .iter()
            .map(|&(ridx, _)| {
                let add_slots = chaos_add_possible_slots(&item_w, item_w.explicit_mods[ridx].slot);
                let ptags = effective_tags_without_mod(&pool, &item_w, ridx);
                let ptag_refs: HashSet<&str> = ptags.iter().map(String::as_str).collect();
                let pgroups: HashSet<&str> = item_w
                    .explicit_mods
                    .iter()
                    .enumerate()
                    .filter(|&(i, m)| i != ridx && !m.group.is_empty())
                    .map(|(_, m)| m.group.as_str())
                    .collect();
                let elig =
                    pool.eligible_mods_for_item(&ptag_refs, 82, &[ModPoolKind::Item], None, true);
                let filt = filter_eligible_for_roll(&elig, &pgroups, &add_slots, 82, None);
                let ws: Vec<f64> = filt
                    .iter()
                    .map(|em| weights.mod_weight(em, "armour", ALPHA_MID).0)
                    .collect();
                (filt, ws)
            })
            .collect();

        hits = 0;
        for _ in 0..TRIALS {
            let ri = rng.sample_weighted(&rem_w);
            let (ref filt, ref ws) = per_rem[ri];
            let pick = rng.sample_weighted(ws);
            if is_any_target(&filt[pick]) {
                hits += 1;
            }
        }
        let mc_c = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] {label}: analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_c * 100.0,
            mc_c * 100.0,
            (ana_c - mc_c).abs() * 100.0
        );
        assert!(
            (ana_c - mc_c).abs() < TOLERANCE,
            "{label} mismatch: analytical={ana_c:.5}, mc={mc_c:.5}"
        );
    }

    // --- 4A & 4B. Preserved Bone & Ancient Bone + Abyssal Echoes (`1 - (1 - p3)^2`!) ---
    let bone_all = pool.eligible_mods_for_item(
        &tag_refs,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        None,
        true,
    );
    for (label, bone_tier, with_echoes) in [
        ("PreservedBone", AbyssalBoneTier::Preserved, false),
        ("AncientBone+AbyssalEchoes", AbyssalBoneTier::Ancient, true),
    ] {
        let floor = orb_level_floor(CurrencyOrb::AbyssalBone(bone_tier));
        let u_pool =
            filter_eligible_for_roll(&bone_all, &existing_groups, &[AffixSlot::Prefix], 82, floor);
        let is_bone_target = |em: &EligibleMod<'_>| {
            matches!(
                em.mod_entry.group.as_str(),
                "IncreasedLife" | "AbyssBodyLife"
            ) && em.tier_rank <= 2
        };
        let tflags: Vec<bool> = u_pool.iter().map(is_bone_target).collect();
        let ana_bone =
            eval_bone_unveil_prob_with_range(&u_pool, &tflags, with_echoes, &weights, "armour").mid;

        // Concrete Plackett-Luce 3-group unveil + per-group tier draw simulator!
        struct McGroup {
            tiers: Vec<(usize, f64)>,
            total_weight: f64,
        }
        let mut groups: Vec<McGroup> = Vec::new();
        let mut g_idx_map: HashMap<String, usize> = HashMap::new();
        for (i, em) in u_pool.iter().enumerate() {
            let g = em.mod_entry.group.clone();
            let w = weights.mod_weight(em, "armour", ALPHA_MID).0;
            if let Some(&gi) = g_idx_map.get(&g) {
                groups[gi].tiers.push((i, w));
                groups[gi].total_weight += w;
            } else {
                let gi = groups.len();
                g_idx_map.insert(g, gi);
                groups.push(McGroup {
                    tiers: vec![(i, w)],
                    total_weight: w,
                });
            }
        }
        let g_weights: Vec<f64> = groups.iter().map(|g| g.total_weight).collect();

        let draw_batch_hits = |rng: &mut SplitMix64| -> bool {
            let mut avail: Vec<usize> = (0..groups.len()).collect();
            let draws = 3usize.min(avail.len());
            for _ in 0..draws {
                let aw: Vec<f64> = avail.iter().map(|&gi| g_weights[gi]).collect();
                let pos = rng.sample_weighted(&aw);
                let chosen_g = avail.swap_remove(pos);
                let tier_ws: Vec<f64> = groups[chosen_g].tiers.iter().map(|(_, w)| *w).collect();
                let tpos = rng.sample_weighted(&tier_ws);
                let mod_idx = groups[chosen_g].tiers[tpos].0;
                if tflags[mod_idx] {
                    return true;
                }
            }
            false
        };

        hits = 0;
        for _ in 0..TRIALS {
            let batch1 = draw_batch_hits(&mut rng);
            let ok = if with_echoes {
                batch1 || draw_batch_hits(&mut rng)
            } else {
                batch1
            };
            if ok {
                hits += 1;
            }
        }
        let mc_bone = hits as f64 / TRIALS as f64;
        eprintln!(
            "[100k MC] {label}: analytical={:.4}% mc={:.4}% diff={:.4}%",
            ana_bone * 100.0,
            mc_bone * 100.0,
            (ana_bone - mc_bone).abs() * 100.0
        );
        assert!(
            (ana_bone - mc_bone).abs() < TOLERANCE,
            "{label} mismatch: analytical={ana_bone:.5}, mc={mc_bone:.5}"
        );
    }

    // --- 5A & 5B. Fracturing Orb: 1/4 normal vs 1/3 Unrevealed Desecrated! ---
    let raw_frac_4 = "Item Class: Body Armours\nRarity: Rare\nTitan Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+245(225-250) to maximum Life\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of the Wrestler\" (Tier: 5) }\n+11(10-14) to Strength\n";
    let item_f4 = CraftItemState::parse(raw_frac_4, Some(&pool));
    let frac4 = evaluate_fracturing_orb(&item_f4);
    assert!(frac4.eligible && !frac4.uses_unrevealed_desecrated_trick);
    hits = 0;
    for _ in 0..TRIALS {
        let pick = (rng.next_u64() as usize) % frac4.fracturable_mod_indices.len();
        if frac4.fracturable_mod_indices[pick] == 0 {
            hits += 1;
        }
    }
    let mc_f4 = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] Fracture(1/4): analytical={:.4}% mc={:.4}% diff={:.4}%",
        frac4.per_mod_probability * 100.0,
        mc_f4 * 100.0,
        (frac4.per_mod_probability - mc_f4).abs() * 100.0
    );
    assert!(
        (frac4.per_mod_probability - mc_f4).abs() < TOLERANCE,
        "Fracture 1/4 mismatch: analytical={:.5}, mc={mc_f4:.5}",
        frac4.per_mod_probability
    );

    let raw_frac_3 = "Item Class: Body Armours\nRarity: Rare\nTitan Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+245(225-250) to maximum Life\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Desecrated Suffix Modifier }\nDesecrated Suffix\n";
    let item_f3 = CraftItemState::parse(raw_frac_3, Some(&pool));
    let frac3 = evaluate_fracturing_orb(&item_f3);
    assert!(frac3.eligible && frac3.uses_unrevealed_desecrated_trick);
    assert!((frac3.per_mod_probability - (1.0 / 3.0)).abs() < 1e-12);
    hits = 0;
    for _ in 0..TRIALS {
        let pick = (rng.next_u64() as usize) % frac3.fracturable_mod_indices.len();
        if frac3.fracturable_mod_indices[pick] == 0 {
            hits += 1;
        }
    }
    let mc_f3 = hits as f64 / TRIALS as f64;
    eprintln!(
        "[100k MC] Fracture(1/3 UnrevealedDesec): analytical={:.4}% mc={:.4}% diff={:.4}%",
        frac3.per_mod_probability * 100.0,
        mc_f3 * 100.0,
        (frac3.per_mod_probability - mc_f3).abs() * 100.0
    );
    assert!(
        (frac3.per_mod_probability - mc_f3).abs() < TOLERANCE,
        "Fracture 1/3 mismatch: analytical={:.5}, mc={mc_f3:.5}",
        frac3.per_mod_probability
    );
}

#[test]
fn advisor_ranking_sanity_and_wallet_modes() {
    let pool = build_rich_test_pool();
    let weights = WeightTable::builtin_clean_room();
    let eco = sample_economy();
    let mut wallet = WalletState::new("Conquerors of Wraeclast");
    wallet.budget_ex = Some(1500.0);

    let sensitivities = vec![
        StatSensitivity {
            key: "life".into(),
            label: "+100 Max Life".into(),
            unit: "+100 max Life".into(),
            dps_pct: 0.0,
            ehp_pct: 8.5,
            max_hit_pct: 6.0,
        },
        StatSensitivity {
            key: "armour".into(),
            label: "+500 Armour".into(),
            unit: "+500 Armour".into(),
            dps_pct: 0.0,
            ehp_pct: 7.0,
            max_hit_pct: 5.0,
        },
        StatSensitivity {
            key: "armour_ele".into(),
            label: "+20% Armour to Ele".into(),
            unit: "+20% Armour to Ele".into(),
            dps_pct: 0.0,
            ehp_pct: 9.0,
            max_hit_pct: 8.0,
        },
    ];

    // 1. Rare chest with open Prefix & Suffix + junk low-iLv Stun Threshold
    let raw_rare = "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of the Volcano\" (Tier: 3) }\n+33(31-35)% to Fire Resistance\n";
    let item = CraftItemState::parse(raw_rare, Some(&pool));

    let out = recommend_next_moves(
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &sensitivities,
        &["Maximum Life".to_string()],
        &RulesConfig::default(),
    );
    assert!(!out.next_moves.is_empty());
    assert!(out.next_moves.len() <= 5);
    // Sorted strictly descending by ev_score
    for pair in out.next_moves.windows(2) {
        assert!(pair[0].ev_score >= pair[1].ev_score);
    }
    // Top recommendations should target Life / Armour / Armour to Ele
    assert!(
        out.next_moves
            .iter()
            .any(|m| m.gain_note.contains("Max Life") || m.gain_note.contains("Armour")),
        "expected build-aware Life/Armour target in gain_note: {:?}",
        out.next_moves
    );

    // 2. Strict SSF mode with ONLY Exalted Orb owned -> returns only Exalted Orb!
    wallet.mode = BudgetMode::SsfOwnedOnly;
    wallet.add_to_stack("Exalted Orb", 5);
    let ssf_out = recommend_next_moves(
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &sensitivities,
        &[],
        &RulesConfig::default(),
    );
    assert!(!ssf_out.next_moves.is_empty());
    assert!(
        ssf_out
            .next_moves
            .iter()
            .all(|m| m.owned_all && m.missing_mats.is_empty())
    );

    // 3. OwnedFree valuation marks owned Exalted Orb as 0 Ex (Owned)!
    wallet.mode = BudgetMode::TradeLiquid;
    wallet.valuation = WalletValuationMode::OwnedFree;
    let free_out = recommend_next_moves(
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &sensitivities,
        &[],
        &RulesConfig::default(),
    );
    let owned_exalt = free_out
        .next_moves
        .iter()
        .find(|m| m.action_label == "Exalted Orb")
        .expect("Exalted Orb should be top recommendation when owned & free");
    assert!((owned_exalt.cost_ex - 0.0).abs() < 1e-9);
    assert_eq!(owned_exalt.cost_label, "0 Ex (Owned)");
    assert!(owned_exalt.owned_all);

    // 4. Magic item recommends Greater Essence of the Body (100% Deterministic!) + Augment/Regal
    let raw_magic = "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of the Volcano\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Volcano\" (Tier: 3) }\n+33(31-35)% to Fire Resistance\n";
    let magic_item = CraftItemState::parse(raw_magic, Some(&pool));
    wallet.valuation = WalletValuationMode::OpportunityCost;
    let magic_out = recommend_next_moves(
        &pool,
        &magic_item,
        &weights,
        &wallet,
        Some(&eco),
        &sensitivities,
        &["Maximum Life".to_string()],
        &RulesConfig::default(),
    );
    assert!(
        magic_out.next_moves.iter().any(|m| {
            m.action_label == "Greater Essence of the Body"
                && m.provenance == WeightProvenance::Deterministic
                && m.hit_label == "100%"
        }),
        "expected Greater Essence of the Body (100% Deterministic) on Magic item: {:?}",
        magic_out.next_moves
    );

    // 5. Fracture 1/3 unrevealed Desecrated trick surfaced when budget allows
    let raw_frac3 = "Item Class: Body Armours\nRarity: Rare\nTitan Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+245(225-250) to maximum Life\n{ Prefix Modifier \"Carapace\" (Tier: 1) }\n+280(250-300) to Armour\n{ Prefix Modifier \"Impregnable\" (Tier: 1) }\n98(90-105)% increased Armour\n{ Desecrated Suffix Modifier }\nDesecrated Suffix\n";
    let frac3_item = CraftItemState::parse(raw_frac3, Some(&pool));
    // Close prefixes (3/3), open suffixes (2/3)
    let frac_out = recommend_next_moves(
        &pool,
        &frac3_item,
        &weights,
        &wallet,
        Some(&eco),
        &sensitivities,
        &[],
        &RulesConfig::default(),
    );
    let frac_rec = frac_out
        .next_moves
        .iter()
        .find(|m| m.action_label == "Fracturing Orb");
    // Verify Fracture is legal and deterministic when evaluated directly
    let mut frac_only = Vec::new();
    let scorer = BuildModScorer::new(&frac3_item.item_type, &sensitivities, &[]);
    let evs: Vec<f64> = frac3_item
        .explicit_mods
        .iter()
        .map(|m| scorer.existing_mod_value(m, &pool))
        .collect();
    evaluate_fracture_move(
        &frac3_item,
        &evs,
        &wallet,
        Some(&eco),
        300.0,
        &RulesConfig::default(),
        &mut frac_only,
    );
    assert_eq!(frac_only.len(), 1);
    assert_eq!(frac_only[0].provenance, WeightProvenance::Deterministic);
    assert!(frac_only[0].gain_note.contains("33.3%"));
    let _ = frac_rec;
}

#[test]
fn advisor_under_5ms_benchmark() {
    // Build a realistic ~320-mod pool to benchmark full single-step recommendation latency.
    let mut export = CraftPoolExport {
        pob_version: "0.27.0-bench".into(),
        ..Default::default()
    };
    export.bases.push(CraftBase {
        id: "BodyBench".into(),
        name: "Adorned Coat".into(),
        item_type: "Body Armour".into(),
        tags: vec![
            "armour".into(),
            "body_armour".into(),
            "str_armour".into(),
            "default".into(),
        ],
        armour: 450.0,
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    for g in 0..32u8 {
        let is_pref = g < 16;
        let slot = if is_pref { "Prefix" } else { "Suffix" };
        let group = match g {
            0 => "IncreasedLife".to_string(),
            1 => "LocalPhysicalDamageReductionRating".to_string(),
            2 => "LocalPhysicalDamageReductionRatingPercent".to_string(),
            16 => "FireResistance".to_string(),
            17 => "ColdResistance".to_string(),
            18 => "ChaosResistance".to_string(),
            19 => "ArmourAppliesToElementalDamage".to_string(),
            20 => "StunThreshold".to_string(),
            _ => format!("BenchGroup{g}"),
        };
        for t in 1..=10u8 {
            export.mods.push(mk_mod(
                &format!("M_{g}_{t}"),
                if g == 15 || g == 31 {
                    ModPoolKind::Veiled
                } else {
                    ModPoolKind::Item
                },
                slot,
                &format!("Aff_{g}_{t}"),
                &group,
                t * 8,
                &format!("+{t} Bench Stat {g}"),
                &["body_armour", "default"],
                &[1, 0],
                &[],
            ));
        }
    }
    let pool = CraftPool::from_export(export);
    let weights = WeightTable::builtin_clean_room();
    let eco = sample_economy();
    let wallet = WalletState {
        budget_ex: None,
        ..WalletState::new("Conquerors")
    };
    let raw = "Item Class: Body Armours\nRarity: Rare\nBench Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Aff_0_3\" (Tier: 8) }\n+3 Bench Stat 0\n{ Suffix Modifier \"Aff_20_1\" (Tier: 10) }\n+1 Bench Stat 20\n";
    let item = CraftItemState::parse(raw, Some(&pool));

    // Warm-up call
    let _ = recommend_next_moves(
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );

    let start = std::time::Instant::now();
    let iters = 20;
    for _ in 0..iters {
        let out = recommend_next_moves(
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &[],
            &[],
            &RulesConfig::default(),
        );
        assert!(!out.next_moves.is_empty());
    }
    let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / (iters as f64);
    eprintln!("[Bench] Advisor 320-mod pool avg: {avg_ms:.3} ms");
    // Release enforces strict < 5.0 ms; debug allows headroom under 450+ parallel test threads.
    let budget_ms = if cfg!(debug_assertions) { 25.0 } else { 5.0 };
    assert!(
        avg_ms < budget_ms,
        "Advisor took {avg_ms:.3} ms avg (must be < {budget_ms:.1} ms!)"
    );
}

#[test]
fn advisor_audit_fixes_unveil_provenance_alchemy_whittle_unveil_lord_and_legacy_homog() {
    let pool = build_rich_test_pool();
    let weights = WeightTable::builtin_clean_room();
    let eco = sample_economy();
    let wallet = WalletState {
        budget_ex: None,
        ..WalletState::new("Conquerors of Wraeclast")
    };

    // 1. Honest UnweightedRange on Abyssal Bone unveil whenever ANY uncalibrated Veiled mod exists
    let tags: HashSet<&str> = ["body_armour", "str_armour", "armour", "default"]
        .into_iter()
        .collect();
    let bone_pool = pool.eligible_mods_for_item(
        &tags,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        Some(AffixSlot::Prefix),
        true,
    );
    // Even if ONLY a calibrated Item mod (`IncreasedLife`) is target and Veiled is < 25% weight,
    // provenance MUST still be UnweightedRange!
    let tflags: Vec<bool> = bone_pool
        .iter()
        .map(|em| em.mod_entry.group == "IncreasedLife")
        .collect();
    let est = eval_bone_unveil_prob_with_range(&bone_pool, &tflags, false, &weights, "armour");
    assert_eq!(est.provenance, WeightProvenance::UnweightedRange);

    // 2. Alchemy evaluates 4-mod sequential without-replacement splits (strictly > 1-roll prob!)
    let normal_chest = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Normal\nAdorned Coat\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let norm_out = recommend_next_moves(
        &pool,
        &normal_chest,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    let alch = norm_out
        .next_moves
        .iter()
        .find(|m| m.action_label == "Orb of Alchemy")
        .expect("Alchemy must be recommended on Normal base");
    assert!(
        alch.hit_prob_mid > 0.5,
        "4-mod Alchemy hit prob should exceed 50%, got {}",
        alch.hit_prob_mid
    );

    // 3. Whittling ambiguity abstains (no bogus deterministic p=1.0 whittling move!)
    let mut partial_rare = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n+7% Light Radius\n+230 to maximum Life\n+42% to Fire Resistance\n",
        Some(&pool),
    );
    partial_rare.explicit_mods[0].tier_ilvl = Some(8);
    partial_rare.explicit_mods[1].tier_ilvl = None;
    let ambig_out = recommend_next_moves(
        &pool,
        &partial_rare,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        !ambig_out
            .next_moves
            .iter()
            .any(|m| m.action_label.contains("Whittling")),
        "must abstain from Whittling when target is ambiguous"
    );

    // 4. DesecrateUnveil + Abyssal Echoes wired when an item has an unrevealed Desecrated mod!
    let unrev_chest = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Dim\" (Tier: 2) }\n+7(5-8)% Light Radius\n{ Desecrated Prefix Modifier }\nDesecrated Prefix\n",
        Some(&pool),
    );
    let unrev_out = recommend_next_moves(
        &pool,
        &unrev_chest,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        unrev_out
            .next_moves
            .iter()
            .any(|m| m.action_label.contains("Well of Souls Unveil")),
        "expected Well of Souls Unveil move on unrevealed Desecrated item: {:?}",
        unrev_out.next_moves
    );

    // 5. AdditionalAmmo friendly name & universal score
    assert_eq!(
        friendly_group_name("AdditionalAmmo", "Loads 2 additional bolts"),
        "+Projectiles"
    );
    assert!(
        (universal_mod_score(
            "additionalammo",
            "loads 2 additional bolts",
            "Crossbow",
            "weapon"
        ) - 0.92)
            .abs()
            < 1e-9
    );
    assert_eq!(
        friendly_group_name(
            "EssenceAttackSkillLevel",
            "+2 to Level of all Attack Skills"
        ),
        "+Skill Levels"
    );

    // 6. OwnedFree continuity: cost_denom = effective_cost.max(0.25) has no jump at 0.01 vs 0.02!
    let mut free_wallet = WalletState::new("Conquerors of Wraeclast");
    free_wallet.valuation = WalletValuationMode::OwnedFree;
    free_wallet.add_to_stack("Exalted Orb", 10);
    let rec_free = build_recommendation(
        "Test".into(),
        ProbabilityEstimate::deterministic(1.0),
        &[("Exalted Orb".into(), 1)],
        0.5,
        "gain".into(),
        "risk".into(),
        &free_wallet,
        Some(&eco),
        300.0,
    )
    .unwrap();
    assert!((rec_free.ev_score - 200.0).abs() < 1e-6);

    // 7. AttributeChoice excludes existing attribute groups
    let mut attr_export = CraftPoolExport::default();
    attr_export.bases.push(CraftBase {
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    attr_export.mods.push(mk_mod(
        "Strength6",
        ModPoolKind::Item,
        "Suffix",
        "of Goliath",
        "Strength",
        55,
        "+(25-27) to Strength",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));
    attr_export.mods.push(mk_mod(
        "Dexterity6",
        ModPoolKind::Item,
        "Suffix",
        "of Leopard",
        "Dexterity",
        55,
        "+(25-27) to Dexterity",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));
    attr_export.mods.push(mk_mod(
        "Intelligence6",
        ModPoolKind::Item,
        "Suffix",
        "of Sage",
        "Intelligence",
        55,
        "+(25-27) to Intelligence",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));
    let attr_pool = CraftPool::from_export(attr_export);
    let scorer_int = BuildModScorer::new("Ring", &[], &["Intelligence".to_string()]);
    let existing_str_dex: HashSet<&str> = ["Strength", "Dexterity"].into_iter().collect();
    let empty_ranks: HashMap<&str, (u8, u8)> = HashMap::new();
    let res = evaluate_essence_outcome(
        &attr_pool,
        &ResolvedEssenceOutcome::AttributeChoice(vec![
            "Strength6".into(),
            "Dexterity6".into(),
            "Intelligence6".into(),
        ]),
        EssenceTier::Greater,
        &existing_str_dex,
        &empty_ranks,
        82,
        &scorer_int,
    )
    .expect("Intelligence6 remains eligible");
    assert!(
        (res.4 - 1.0).abs() < 1e-9,
        "with Str & Dex already on item, Int is 100%, got {}",
        res.4
    );
}

#[test]
fn gui_copy_polish_cost_labels_friendly_names_short_stat_and_compact_exalt() {
    // 1. format_cost_label never formats "1.00 Ex"
    assert_eq!(format_cost_label(0.996, 300.0, false, true), "1 Ex");
    assert_eq!(format_cost_label(0.95, 300.0, false, true), "1 Ex");
    assert_eq!(format_cost_label(0.50, 300.0, false, true), "0.5 Ex");
    assert_eq!(format_cost_label(0.25, 300.0, false, true), "0.25 Ex");

    // 2. Added friendly_group_name mappings
    assert_eq!(
        friendly_group_name(
            "AdditionalPhysicalDamageReduction",
            "5% additional Physical Damage Reduction"
        ),
        "Phys DR"
    );
    assert_eq!(
        friendly_group_name("BlockPercent", "+8% to Block chance"),
        "Block %"
    );
    assert_eq!(
        friendly_group_name("StunThreshold", "+120 to Stun Threshold"),
        "Stun Thresh"
    );
    assert_eq!(
        friendly_group_name("LifeRegeneration", "Regenerate 15 Life per second"),
        "Life Regen"
    );
    assert_eq!(
        friendly_group_name(
            "ItemFoundRarityIncrease",
            "20% increased Rarity of Items found"
        ),
        "Rarity"
    );
    assert_eq!(friendly_group_name("Strength", "+30 to Strength"), "Str");

    // 3. Word-boundary short_stat_line strips leading numeric ranges and never mid-word clips
    let clipped = short_stat_line("+(20-30)% increased Elemental Damage with Attack Skills");
    assert!(clipped.chars().count() <= 24, "clipped={clipped}");
    assert!(
        !clipped.starts_with('('),
        "leading range stripped: {clipped}"
    );
    assert!(
        !clipped.ends_with(" R…"),
        "no awkward mid-word single-letter clip: {clipped}"
    );

    // 4. Real recommend_next_moves produces condensed "Exalt + ..." for omen combos,
    //    keeps bare "Exalted Orb" intact, and prefixes gain notes with "Targets: ".
    let pool = crate::solver::tests::build_m3_test_pool();
    let eco = sample_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n",
        Some(&pool),
    );
    let out = recommend_next_moves(
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &["Life".to_string(), "FireRes".to_string()],
        &RulesConfig::default(),
    );
    assert!(
        out.next_moves
            .iter()
            .any(|m| m.action_label == "Exalted Orb")
    );
    assert!(
        out.next_moves
            .iter()
            .any(|m| m.action_label.starts_with("Exalt + ") && !m.action_label.contains("Omen of")),
        "Exalt+Omen moves must condense 'Exalted Orb + Omen of ' -> 'Exalt + ', got {:?}",
        out.next_moves
            .iter()
            .map(|m| &m.action_label)
            .collect::<Vec<_>>()
    );
    assert!(
        out.next_moves
            .iter()
            .find(|m| m.action_label == "Exalted Orb")
            .is_some_and(|m| m.gain_note.starts_with("Targets: ")),
        "Exalt gain note must use 'Targets: ' prefix"
    );
}

#[test]
fn r03_01_r03_07_r03_10_r03_12_r03_17_advisor_p1_regressions() {
    // 1. R03-01: Lesser Essence (T5 Life, 1 Ex) must NOT outrank Greater Essence (T2 Life, 12 Ex) on iLv 82!
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Adorned Coat".into(),
        item_type: "Body Armour".into(),
        tags: vec![
            "armour".into(),
            "body_armour".into(),
            "str_armour".into(),
            "default".into(),
        ],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Absent Amulet".into(),
        item_type: "Amulet".into(),
        tags: vec!["amulet".into(), "default".into()],
        implicit: "-1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
        max_prefixes: 2,
        max_suffixes: 2,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Ultimate Life Flask".into(),
        item_type: "Flask".into(),
        tags: vec!["flask".into(), "life_flask".into(), "default".into()],
        max_prefixes: 1,
        max_suffixes: 1,
        ..Default::default()
    });
    export.mods.push(mk_mod(
        "Life1",
        ModPoolKind::Item,
        "Prefix",
        "Hale",
        "IncreasedLife",
        1,
        "+(10-19) to maximum Life",
        &["body_armour", "amulet", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "Life4",
        ModPoolKind::Item,
        "Prefix",
        "Stalwart",
        "IncreasedLife",
        28,
        "+(50-65) to maximum Life",
        &["body_armour", "amulet", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "Life7",
        ModPoolKind::Item,
        "Prefix",
        "Rotund",
        "IncreasedLife",
        46,
        "+(100-119) to maximum Life",
        &["body_armour", "amulet", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "Life10",
        ModPoolKind::Item,
        "Prefix",
        "Vigorous",
        "IncreasedLife",
        68,
        "+(160-185) to maximum Life",
        &["body_armour", "amulet", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "Life13",
        ModPoolKind::Item,
        "Prefix",
        "Prime",
        "IncreasedLife",
        80,
        "+(225-250) to maximum Life",
        &["body_armour", "amulet", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "FireRes8",
        ModPoolKind::Item,
        "Suffix",
        "of Tzteosh",
        "FireResistance",
        82,
        "+(41-45)% to Fire Resistance",
        &["armour", "amulet", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "FlaskRec1",
        ModPoolKind::Flask,
        "Prefix",
        "Saturated",
        "FlaskRecovery",
        10,
        "(40-50)% more Recovery",
        &["life_flask", "default"],
        &[1, 0],
        &[],
    ));
    export.essences.push(CraftEssence {
        id: "LesserEssLife".into(),
        name: "Lesser Essence of the Body".into(),
        tier: "Lesser".into(),
        tier_level: 10,
        essence_type: "Life".into(),
        mods: HashMap::from([("Body Armour".into(), "Life1".into())]),
    });
    export.essences.push(CraftEssence {
        id: "GreaterEssLife".into(),
        name: "Greater Essence of the Body".into(),
        tier: "Greater".into(),
        tier_level: 60,
        essence_type: "Life".into(),
        mods: HashMap::from([("Body Armour".into(), "Life10".into())]),
    });
    let pool = CraftPool::from_export(export);
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let eco = sample_economy();

    let magic_chest = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of Tzteosh\n--------\nItem Level: 82\n--------\n+42% to Fire Resistance\n",
        Some(&pool),
    );
    let out_magic = recommend_next_moves(
        &pool,
        &magic_chest,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        out_magic
            .next_moves
            .iter()
            .any(|m| m.action_label == "Greater Essence of the Body"),
        "Greater Essence of the Body must be recommended: {:?}",
        out_magic
            .next_moves
            .iter()
            .map(|m| &m.action_label)
            .collect::<Vec<_>>()
    );
    assert!(
        !out_magic
            .next_moves
            .iter()
            .any(|m| m.action_label == "Lesser Essence of the Body"),
        "Low-tier Lesser Essence must NOT outrank/displace Greater Essence on iLv 82!"
    );

    // 2. R03-07: Normal Absent Amulet (`0P/0S` Magic cap) must skip Transmute!
    let absent = CraftItemState::parse(
        "Item Class: Amulets\nRarity: Normal\nAbsent Amulet\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n",
        Some(&pool),
    );
    let out_absent = recommend_next_moves(
        &pool,
        &absent,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        out_absent
            .next_moves
            .iter()
            .all(|m| !m.action_label.contains("Transmute")),
        "Absent Amulet (0P/0S Magic cap) must skip Transmute: {:?}",
        out_absent
            .next_moves
            .iter()
            .map(|m| &m.action_label)
            .collect::<Vec<_>>()
    );

    // 3. R03-10: Flask queries ModPoolKind::Flask (so Transmute is found!)
    let flask = CraftItemState::parse(
        "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 80\n",
        Some(&pool),
    );
    let out_flask = recommend_next_moves(
        &pool,
        &flask,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        out_flask
            .next_moves
            .iter()
            .any(|m| m.action_label.contains("Transmute")),
        "Normal Flask must roll from ModPoolKind::Flask: {:?}",
        out_flask.next_moves
    );

    // 4. R03-12: mod_to_sensitivity_keys false-positive guards!
    let check_keys = |g: &str, s: &str| -> Vec<&'static str> {
        let (ks, len) = mod_to_sensitivity_keys(g, s);
        ks[..len].to_vec()
    };
    assert!(!check_keys("thorns", "20 to 30 physical thorns damage").contains(&"phys_dmg"));
    assert!(
        !check_keys(
            "additionalphysicaldamagereduction",
            "6% additional physical damage reduction"
        )
        .contains(&"phys_dmg")
    );
    assert!(
        !check_keys(
            "physicaldamagetakenasfire",
            "10% of physical damage taken as fire"
        )
        .contains(&"phys_dmg")
    );
    assert!(!check_keys("lifeleech", "leech 5% of physical damage as life").contains(&"phys_dmg"));
    assert!(
        !check_keys(
            "armourappliestoelementaldamage",
            "45% of armour also applies to elemental damage"
        )
        .contains(&"ele_dmg")
    );
    assert!(
        check_keys(
            "armourappliestoelementaldamage",
            "45% of armour also applies to elemental damage"
        )
        .contains(&"armour_ele")
    );
    assert!(!check_keys("ailmentthreshold", "+100 to ailment threshold").contains(&"dot_dmg"));
    assert!(!check_keys("chaosdamageresistance", "+25% to chaos resistance").contains(&"dot_dmg"));
    assert!(
        !check_keys("igniteduration", "30% reduced ignite duration on you").contains(&"dot_dmg")
    );

    // 5. R03-17: Unambiguous Dextral Erasure must NOT be skipped when plain Whittling is ambiguous!
    let rich = build_rich_test_pool();
    let mut ambig_rare = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Rare\nIron Shell\nAdorned Coat\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Prime\" (Tier: 1) }\n+240(225-250) to maximum Life\n{ Suffix Modifier \"of Recovery\" (Tier: 5) }\n+15(10-20) to Stun Threshold\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44(41-45)% to Fire Resistance\n",
        Some(&rich),
    );
    // Simulate plain Ctrl+C Prefix hybrid ambiguity whose min_possible_ilvl could undercut the iLv 14 Suffix!
    ambig_rare.hybrid_ambiguous = true;
    ambig_rare.hybrid_ambiguous_slot = Some(AffixSlot::Prefix);
    ambig_rare.hybrid_min_possible_ilvl = Some(1);
    let plain_w = ambig_rare.whittling_target();
    let dex_w = ambig_rare.whittling_with_erasure_target(AffixSlot::Suffix);
    assert!(plain_w.is_ambiguous);
    assert!(!dex_w.is_ambiguous);
    assert_eq!(plain_w.target_indices, dex_w.target_indices);

    let mut recs = Vec::new();
    let scorer = BuildModScorer::new("Body Armour", &[], &[]);
    let tag_refs = ambig_rare.effective_tag_refs();
    let elig = rich.eligible_mods_for_item(&tag_refs, 82, &[ModPoolKind::Item], None, true);
    let ex_groups: HashSet<&str> = ambig_rare
        .explicit_mods
        .iter()
        .map(|m| m.group.as_str())
        .collect();
    let (prep, thresh) =
        prepare_mods_with_threshold(&elig, &ex_groups, &scorer, &weights, "armour", false);
    let prep_refs: Vec<&PreparedMod<'_>> = prep.iter().collect();
    let ex_vals: Vec<f64> = ambig_rare
        .explicit_mods
        .iter()
        .map(|m| scorer.existing_mod_value(m, &rich))
        .collect();
    let uncapped_wallet = WalletState {
        budget_ex: None,
        ..WalletState::default()
    };
    let mut post_removal_cache: [Option<Vec<PreparedMod<'_>>>; 8] = Default::default();
    evaluate_whittling_chaos(
        &rich,
        &ambig_rare,
        &prep_refs,
        &mut post_removal_cache,
        &ex_vals,
        82,
        false,
        &[ModPoolKind::Item],
        &scorer,
        thresh,
        &weights,
        "armour",
        &uncapped_wallet,
        Some(&eco),
        300.0,
        &RulesConfig::default(),
        &mut recs,
    );
    assert!(
        recs.iter()
            .any(|r| r.action_label.contains("Dextral Erasure")),
        "Unambiguous Dextral Erasure must NOT be skipped when plain Whittling is ambiguous: {:?}",
        recs.iter().map(|r| &r.action_label).collect::<Vec<_>>()
    );
}

#[test]
fn re_eval_03_magic_essence_deep_tier_floor_and_3tier_rarity_ordering() {
    // 1. Deep 13-tier Life group (T6/13 Greater Essence of the Body on iLv 82 Body Armour)
    //    must NOT be dropped by tier scaling and must strictly outrank Lesser/Normal tiers.
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Adorned Coat".into(),
        item_type: "Body Armour".into(),
        tags: vec![
            "armour".into(),
            "body_armour".into(),
            "str_armour".into(),
            "default".into(),
        ],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    for i in 1u8..=13u8 {
        let lvl = i * 6;
        let lo = u32::from(i) * 15;
        let hi = lo + 14;
        export.mods.push(mk_mod(
            &format!("IncreasedLife{i}"),
            ModPoolKind::Item,
            "Prefix",
            "Hale",
            "IncreasedLife",
            lvl,
            &format!("+({lo}-{hi}) to maximum Life"),
            &["body_armour", "default"],
            &[1, 0],
            &[],
        ));
    }
    // 3-tier Rarity group on Ring (`L=T3/3`, `N=T2/3`, `G=T1/3`)
    export.mods.push(mk_mod(
        "ItemFoundRarityIncrease1",
        ModPoolKind::Item,
        "Suffix",
        "of Plunder",
        "ItemFoundRarityIncrease",
        3,
        "(6-10)% increased Rarity of Items found",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "ItemFoundRarityIncrease2",
        ModPoolKind::Item,
        "Suffix",
        "of Raiding",
        "ItemFoundRarityIncrease",
        24,
        "(11-18)% increased Rarity of Items found",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "ItemFoundRarityIncrease3",
        ModPoolKind::Item,
        "Suffix",
        "of Archaeology",
        "ItemFoundRarityIncrease",
        40,
        "(19-25)% increased Rarity of Items found",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "FireRes8",
        ModPoolKind::Item,
        "Suffix",
        "of Tzteosh",
        "FireResistance",
        82,
        "+(41-45)% to Fire Resistance",
        &["armour", "ring", "default"],
        &[1, 1, 0],
        &[],
    ));
    export.mods.push(mk_mod(
        "RingLife1",
        ModPoolKind::Item,
        "Prefix",
        "Hale",
        "IncreasedLife",
        1,
        "+(10-19) to maximum Life",
        &["ring", "default"],
        &[1, 0],
        &[],
    ));

    export.essences.push(CraftEssence {
        id: "LesserBody".into(),
        name: "Lesser Essence of the Body".into(),
        tier: "Lesser".into(),
        tier_level: 10,
        essence_type: "Life".into(),
        mods: HashMap::from([("Body Armour".into(), "IncreasedLife3".into())]),
    });
    export.essences.push(CraftEssence {
        id: "NormalBody".into(),
        name: "Essence of the Body".into(),
        tier: "Normal".into(),
        tier_level: 35,
        essence_type: "Life".into(),
        mods: HashMap::from([("Body Armour".into(), "IncreasedLife7".into())]),
    });
    export.essences.push(CraftEssence {
        id: "GreaterBody".into(),
        name: "Greater Essence of the Body".into(),
        tier: "Greater".into(),
        tier_level: 60,
        essence_type: "Life".into(),
        mods: HashMap::from([("Body Armour".into(), "IncreasedLife8".into())]),
    });
    export.essences.push(CraftEssence {
        id: "LesserOpulence".into(),
        name: "Lesser Essence of Opulence".into(),
        tier: "Lesser".into(),
        tier_level: 10,
        essence_type: "Rarity".into(),
        mods: HashMap::from([("Ring".into(), "ItemFoundRarityIncrease1".into())]),
    });
    export.essences.push(CraftEssence {
        id: "NormalOpulence".into(),
        name: "Essence of Opulence".into(),
        tier: "Normal".into(),
        tier_level: 35,
        essence_type: "Rarity".into(),
        mods: HashMap::from([("Ring".into(), "ItemFoundRarityIncrease2".into())]),
    });
    export.essences.push(CraftEssence {
        id: "GreaterOpulence".into(),
        name: "Greater Essence of Opulence".into(),
        tier: "Greater".into(),
        tier_level: 60,
        essence_type: "Rarity".into(),
        mods: HashMap::from([("Ring".into(), "ItemFoundRarityIncrease3".into())]),
    });
    let pool = CraftPool::from_export(export);

    // Verify tier quality factor bounds directly
    let life8 = pool.find_mod("IncreasedLife8").unwrap();
    let life3 = pool.find_mod("IncreasedLife3").unwrap();
    let rarity1 = pool.find_mod("ItemFoundRarityIncrease1").unwrap();
    let rarity3 = pool.find_mod("ItemFoundRarityIncrease3").unwrap();
    let ranks_13: HashMap<&str, (u8, u8)> = HashMap::from([
        ("IncreasedLife8", (6, 13)),
        ("IncreasedLife3", (11, 13)),
        ("ItemFoundRarityIncrease1", (3, 3)),
        ("ItemFoundRarityIncrease3", (1, 3)),
    ]);
    let g_life_tq = essence_tier_quality_factor(life8, EssenceTier::Greater, &ranks_13, 82);
    let l_life_tq = essence_tier_quality_factor(life3, EssenceTier::Lesser, &ranks_13, 82);
    let g_rar_tq = essence_tier_quality_factor(rarity3, EssenceTier::Greater, &ranks_13, 82);
    let l_rar_tq = essence_tier_quality_factor(rarity1, EssenceTier::Lesser, &ranks_13, 82);
    assert!(
        g_life_tq >= 0.72,
        "Greater T6/13 must be >= 0.72, got {g_life_tq}"
    );
    assert!(
        l_life_tq <= 0.25,
        "Lesser T11/13 must be <= 0.25, got {l_life_tq}"
    );
    assert!(
        (g_rar_tq - 1.0).abs() < 1e-9,
        "Greater T1/3 must be 1.0, got {g_rar_tq}"
    );
    assert!(
        l_rar_tq <= 0.25,
        "Lesser T3/3 must be <= 0.25, got {l_rar_tq}"
    );

    // Verify evaluate_essence_outcome returns (slot, base_score, scaled_val, summary, prob)
    let scorer_body = BuildModScorer::new("Body Armour", &[], &[]);
    let empty_existing: HashSet<&str> = HashSet::new();
    let (slot, base_s, scaled_s, _, det_p) = evaluate_essence_outcome(
        &pool,
        &ResolvedEssenceOutcome::GuaranteedMod("IncreasedLife8".into()),
        EssenceTier::Greater,
        &empty_existing,
        &ranks_13,
        82,
        &scorer_body,
    )
    .expect("Greater Essence of the Body T6/13 must evaluate");
    assert_eq!(slot, AffixSlot::Prefix);
    assert!(base_s >= 0.45, "base_score={base_s}");
    assert!((scaled_s - base_s * g_life_tq).abs() < 1e-9);
    assert!((det_p - 1.0).abs() < 1e-9);

    // Verify evaluate_magic_essences keeps Greater Essence of the Body (T6/13) and drops Lesser/Normal
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let eco = sample_economy();
    let magic_chest = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of Tzteosh\n--------\nItem Level: 82\n--------\n+42% to Fire Resistance\n",
        Some(&pool),
    );
    let out_body = recommend_next_moves(
        &pool,
        &magic_chest,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        out_body
            .next_moves
            .iter()
            .any(|m| m.action_label == "Greater Essence of the Body"),
        "Greater Essence of the Body (T6/13) must NOT be dropped on iLv 82: {:?}",
        out_body
            .next_moves
            .iter()
            .map(|m| &m.action_label)
            .collect::<Vec<_>>()
    );
    assert!(
        !out_body
            .next_moves
            .iter()
            .any(|m| m.action_label == "Lesser Essence of the Body"),
        "Lesser Essence of the Body must not displace Greater Essence of the Body"
    );

    // Verify 3-tier Rarity group on Magic Ring (1P only -> Suffix open):
    // Greater Essence of Opulence must beat Lesser Essence of Opulence!
    let magic_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nHale Ruby Ring\n--------\nItem Level: 82\n--------\n+15 to maximum Life\n",
        Some(&pool),
    );
    let mut ring_recs = Vec::new();
    let ring_scorer = BuildModScorer::new("Ring", &[], &["Rarity".to_string()]);
    let ring_ex: HashSet<&str> = ["IncreasedLife"].into_iter().collect();
    evaluate_magic_essences(
        &pool,
        &magic_ring,
        &ring_ex,
        &ranks_13,
        82,
        &ring_scorer,
        &wallet,
        Some(&eco),
        300.0,
        &RulesConfig::default(),
        &mut ring_recs,
    );
    assert!(
        ring_recs
            .iter()
            .any(|m| m.action_label == "Greater Essence of Opulence"),
        "Greater Essence of Opulence must be recommended: {:?}",
        ring_recs
            .iter()
            .map(|m| (&m.action_label, m.ev_score))
            .collect::<Vec<_>>()
    );
    assert!(
        !ring_recs
            .iter()
            .any(|m| m.action_label == "Lesser Essence of Opulence"),
        "Lesser Essence of Opulence must NOT beat Greater Essence of Opulence on 3-tier group: {:?}",
        ring_recs
            .iter()
            .map(|m| (&m.action_label, m.ev_score))
            .collect::<Vec<_>>()
    );
}

#[test]
fn r7_7_catalyst_matching_tags_covers_life_and_mana_necrotic_elemental_resistance_critical() {
    assert_eq!(
        catalyst_matching_tags("Life and Mana Modifiers"),
        &["life", "mana"]
    );
    assert_eq!(catalyst_matching_tags("Life Modifiers"), &["life"]);
    assert_eq!(catalyst_matching_tags("Mana Modifiers"), &["mana"]);
    assert_eq!(catalyst_matching_tags("Necrotic Modifiers"), &["minion"]);
    assert_eq!(catalyst_matching_tags("Minion Modifiers"), &["minion"]);
    assert_eq!(
        catalyst_matching_tags("Elemental Modifiers"),
        &["elemental", "fire", "cold", "lightning"]
    );
    assert_eq!(
        catalyst_matching_tags("Resistance Modifiers"),
        &[
            "resistance",
            "elemental_resistance",
            "fire_resistance",
            "cold_resistance",
            "lightning_resistance",
            "chaos_resistance",
        ]
    );
    assert_eq!(
        catalyst_matching_tags("Critical Modifiers"),
        &["critical", "caster_critical"]
    );
}

#[test]
fn r7_9_bone_advisor_handles_more_than_8_explicit_mods_without_panic() {
    let pool = build_rich_test_pool();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let eco = EconomySnapshot {
        divine_ex_rate: 300.0,
        ..Default::default()
    };
    let raw = "\
Item Class: Body Armours
Rarity: Rare
Noisy Plate
Adorned Coat
--------
Armour: 420
--------
Item Level: 82
--------
+15 to Armour
+15% increased Armour
+15% to Fire Resistance
+15% to Cold Resistance
+15% to Lightning Resistance
+15% to Chaos Resistance
+10 to Strength
+10 to Dexterity
+10 to Intelligence
+10% increased Stun Threshold
";
    let mut item = CraftItemState::parse(raw, Some(&pool));
    // Ensure a full-item state with > 8 explicit mods (10 mods -> indices 0..=9)
    assert!(
        item.explicit_mods.len() >= 9,
        "expected >= 9 explicit mods, got {}",
        item.explicit_mods.len()
    );
    item.open_prefixes = 0;
    item.open_suffixes = 0;
    for (idx, m) in item.explicit_mods.iter_mut().enumerate() {
        m.index = idx;
        m.slot = if idx < 5 {
            AffixSlot::Prefix
        } else {
            AffixSlot::Suffix
        };
    }

    let out = recommend_next_moves(
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &["Life".to_string(), "Elemental Resistances".to_string()],
        &RulesConfig::default(),
    );
    assert!(
        out.next_moves
            .iter()
            .any(|mv| mv.action_label.contains("Rib")),
        "expected full-item Bone evaluator to emit a Rib move across 10 mods: {:?}",
        out.next_moves
            .iter()
            .map(|m| &m.action_label)
            .collect::<Vec<_>>()
    );
    for mv in &out.next_moves {
        assert!(mv.hit_prob_mid.is_finite() && (0.0..=1.0).contains(&mv.hit_prob_mid));
        assert!(mv.ev_score.is_finite());
    }
}
