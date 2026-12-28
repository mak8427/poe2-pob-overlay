//! Pure PoE 2 1.0 crafting mechanics, eligibility validation, level floors + max-tier
//! retention, orthogonal omen stacking, Fracturing Orb 1/3 math, and Abyssal Bone /
//! Omen of Abyssal Echoes optimal-stopping probability math.
//!
//! NOTE: `Orb of Scouring` does NOT exist in PoE 2 and is intentionally absent here.
//! Starting over always uses `CraftAction::RestartFreshBase`.

use crate::data::{
    AffixSlot, CraftEssence, CraftMod, CraftPool, EssenceResolver, EssenceTier, ModPoolKind,
    ResolvedEssenceOutcome,
};
use crate::item_state::{CraftItemState, ItemRarity};
use poe2_core::text::clamp_prob;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[inline]
fn is_flask_or_charm(state: &CraftItemState) -> bool {
    state.item_type.eq_ignore_ascii_case("Flask") || state.item_type.eq_ignore_ascii_case("Charm")
}

#[inline]
fn is_jewel(state: &CraftItemState) -> bool {
    state.item_type.eq_ignore_ascii_case("Jewel")
}

/// Global crafting rule flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesConfig {
    /// `Omen of Homogenising Exaltation` and `Omen of Homogenising Coronation` were disabled
    /// in 0.4.0 / 1.0 leagues. Keep `false` by default; Standard league players may opt in.
    pub allow_legacy_standard_omens: bool,
}

/// Side-targeting omen (`Sinistral` = Prefix, `Dextral` = Suffix).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SideOmen {
    Sinistral,
    Dextral,
}

impl SideOmen {
    pub fn target_slot(self) -> AffixSlot {
        match self {
            Self::Sinistral => AffixSlot::Prefix,
            Self::Dextral => AffixSlot::Suffix,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sinistral => "Sinistral (Prefix)",
            Self::Dextral => "Dextral (Suffix)",
        }
    }
}

/// Mutually exclusive Annulment omens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AnnulOmen {
    SinistralAnnulment,
    DextralAnnulment,
    /// `Omen of Light` guarantees removal of the item's Desecrated modifier.
    Light,
}

/// Abyssal Lord omens restricting Desecration to a specific Abyssal faction pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AbyssalLordOmen {
    /// `Omen of the Liege` -> Amanamu (`amanamu_mod`)
    Liege,
    /// `Omen of the Sovereign` -> Ulaman (`ulaman_mod`)
    Sovereign,
    /// `Omen of the Blackblooded` -> Kurgal (`kurgal_mod`)
    Blackblooded,
}

impl AbyssalLordOmen {
    pub fn required_tag(self) -> &'static str {
        match self {
            Self::Liege => "amanamu_mod",
            Self::Sovereign => "ulaman_mod",
            Self::Blackblooded => "kurgal_mod",
        }
    }
}

/// Abyssal Bone tiers in PoE 2 1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AbyssalBoneTier {
    /// Gnawed Jawbone / Collarbone / Rib: only usable on items with `iLvl <= 64`.
    Gnawed,
    /// Preserved Jawbone / Collarbone / Rib: any iLvl, no minimum mod level floor.
    Preserved,
    /// Ancient Jawbone / Collarbone / Rib: any iLvl, enforces `min_level = 40` (+ max-tier retention).
    Ancient,
}

/// Orthogonal Exalt omen stack (`{None|Sinistral|Dextral} x {None|GreaterExaltation} x {None|Catalysing}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExaltOmens {
    pub side: Option<SideOmen>,
    pub greater_exaltation: bool,
    pub catalysing: bool,
    /// Legacy Standard-only `Omen of Homogenising Exaltation`.
    pub legacy_homogenising: bool,
}

/// Orthogonal Regal omens (`{None|Legacy Homogenising Coronation}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RegalOmens {
    /// Legacy Standard-only `Omen of Homogenising Coronation`.
    pub legacy_homogenising_coronation: bool,
}

/// Orthogonal Chaos omen stack (`{None|Whittling} x {None|SinistralErasure|DextralErasure}`).
///
/// IMPORTANT PoE 2 1.0 RULE:
/// - `SinistralErasure` / `DextralErasure` alone removes a **random** Prefix / Suffix.
/// - Removing the **lowest-iLvl** Prefix / Suffix requires stacking `Whittling` + `Erasure`!
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChaosOmens {
    pub whittling: bool,
    pub erasure: Option<SideOmen>,
}

/// Orthogonal Perfect/Corrupted Essence omen (`{None|SinistralCrystallisation|DextralCrystallisation}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EssenceOmens {
    pub crystallisation: Option<SideOmen>,
}

/// Orthogonal Desecration apply omens (`{None|Sinistral|Dextral Necromancy} x {None|Liege|Sovereign|Blackblooded}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DesecrateApplyOmens {
    pub necromancy: Option<SideOmen>,
    pub lord: Option<AbyssalLordOmen>,
}

/// Desecration unveil omen (`Omen of Abyssal Echoes` = 1-time commit-or-discard reroll).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DesecrateUnveilOmens {
    pub abyssal_echoes: bool,
}

/// PoE 2 1.0 currency orbs. (Intentionally NO `Orb of Scouring`!)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CurrencyOrb {
    Transmutation,
    GreaterTransmutation,
    PerfectTransmutation,
    Augmentation,
    GreaterAugmentation,
    PerfectAugmentation,
    Regal,
    GreaterRegal,
    PerfectRegal,
    Alchemy,
    Exalted,
    GreaterExalted,
    PerfectExalted,
    Chaos,
    GreaterChaos,
    PerfectChaos,
    Annulment,
    Divine,
    Fracturing,
    Vaal,
    Sanctification,
    Essence(EssenceTier),
    AbyssalBone(AbyssalBoneTier),
}

/// A concrete PoE 2 1.0 crafting action (orb + orthogonal omen stack, or restart on fresh base).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CraftAction {
    Transmute(CurrencyOrb),
    Augment(CurrencyOrb),
    Alchemy,
    Regal {
        orb: CurrencyOrb,
        omens: RegalOmens,
    },
    Exalt {
        orb: CurrencyOrb,
        omens: ExaltOmens,
    },
    Chaos {
        orb: CurrencyOrb,
        omens: ChaosOmens,
    },
    Annul {
        omen: Option<AnnulOmen>,
    },
    Essence {
        tier: EssenceTier,
        essence_name: String,
        target_slot: AffixSlot,
        omens: EssenceOmens,
    },
    DesecrateApply {
        bone: AbyssalBoneTier,
        omens: DesecrateApplyOmens,
    },
    DesecrateUnveil {
        omens: DesecrateUnveilOmens,
    },
    Fracture,
    Divine,
    Vaal,
    Sanctify,
    /// Restarting always consumes/buys a fresh base because PoE 2 has no Orb of Scouring.
    RestartFreshBase,
}

/// Validation result for checking whether a `CraftAction` is legal on a `CraftItemState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionLegality {
    pub legal: bool,
    pub reason: Option<String>,
    pub notes: Vec<String>,
}

impl ActionLegality {
    pub fn ok() -> Self {
        Self {
            legal: true,
            reason: None,
            notes: Vec::new(),
        }
    }

    pub fn ok_with_note(note: impl Into<String>) -> Self {
        Self {
            legal: true,
            reason: None,
            notes: vec![note.into()],
        }
    }

    pub fn illegal(reason: impl Into<String>) -> Self {
        Self {
            legal: false,
            reason: Some(reason.into()),
            notes: Vec::new(),
        }
    }
}

/// Returns the exact PoE 2 1.0 minimum modifier level floor enforced by an orb.
///
/// - Greater / Perfect Transmute & Augment: `44` / `70`
/// - Greater / Perfect Regal, Exalt & Chaos: `35` / `50`
/// - Ancient Abyssal Bone: `40`
/// - Standard orbs, Gnawed & Preserved Bones: `None`
pub fn orb_level_floor(orb: CurrencyOrb) -> Option<u8> {
    match orb {
        CurrencyOrb::GreaterTransmutation | CurrencyOrb::GreaterAugmentation => Some(44),
        CurrencyOrb::PerfectTransmutation | CurrencyOrb::PerfectAugmentation => Some(70),
        CurrencyOrb::GreaterRegal | CurrencyOrb::GreaterExalted | CurrencyOrb::GreaterChaos => {
            Some(35)
        }
        CurrencyOrb::PerfectRegal | CurrencyOrb::PerfectExalted | CurrencyOrb::PerfectChaos => {
            Some(50)
        }
        CurrencyOrb::AbyssalBone(AbyssalBoneTier::Ancient) => Some(40),
        _ => None,
    }
}

/// Applies item-level cap (`mod.level <= ilvl`) and Greater/Perfect/Ancient level floor
/// WITH **PoE 2's Max-Tier Retention Rule**:
///
/// If an eligible mod group's highest rollable tier at `ilvl` has `level < floor`, GGG
/// **retains that group's highest eligible tier** rather than deleting the group from the pool!
pub fn filter_mods_with_floor_and_retention<'a>(
    eligible_for_tags: &[&'a CraftMod],
    ilvl: u8,
    floor: Option<u8>,
) -> Vec<&'a CraftMod> {
    let mut out = Vec::with_capacity(eligible_for_tags.len());
    let Some(min_lvl) = floor else {
        for &m in eligible_for_tags {
            if m.level <= ilvl {
                out.push(m);
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        return out;
    };

    // Pass 1: record the highest rollable level per (pool, group, slot) with zero per-group Vecs.
    let mut max_level_per_group: HashMap<(ModPoolKind, &str, AffixSlot), u8> =
        HashMap::with_capacity(64);
    for &m in eligible_for_tags {
        if m.level <= ilvl {
            let key = (m.pool, m.group.as_str(), m.slot());
            max_level_per_group
                .entry(key)
                .and_modify(|cur| {
                    if m.level > *cur {
                        *cur = m.level;
                    }
                })
                .or_insert(m.level);
        }
    }

    // Pass 2: retain tiers meeting `min_lvl`, or the group's max rollable tier if all are `< min_lvl`.
    for &m in eligible_for_tags {
        if m.level <= ilvl {
            let key = (m.pool, m.group.as_str(), m.slot());
            let group_max = max_level_per_group.get(&key).copied().unwrap_or(0);
            if m.level >= min_lvl || m.level == group_max {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Computes all legal `(prefixes, suffixes)` splits that `Orb of Alchemy` can roll on a Normal base,
/// always producing `min(4, max_p + max_s)` modifiers while respecting `(max_p, max_s)`.
pub fn alchemy_affix_splits(max_p: u8, max_s: u8) -> Vec<(u8, u8)> {
    let total = 4u8.min(max_p.saturating_add(max_s));
    let mut splits = Vec::new();
    for p in 0..=max_p {
        if p <= total {
            let s = total - p;
            if s <= max_s {
                // Alchemy on standard 4-mod rares rolls at least 1P and 1S whenever both caps >= 1.
                if (max_p > 0 && max_s > 0 && total >= 2) && (p == 0 || s == 0) {
                    continue;
                }
                splits.push((p, s));
            }
        }
    }
    splits
}

/// Collects existing explicit `mod_tags` on `state` relevant for legacy Homogenising omens
/// (excluding meta-tags like `unveiled_mod`, `default`, and Abyssal lord faction tags).
pub fn collect_item_homogenising_tags(state: &CraftItemState) -> HashSet<&str> {
    state
        .explicit_mods
        .iter()
        .flat_map(|m| m.mod_tags.iter().map(String::as_str))
        .filter(|t| {
            !t.is_empty()
                && !t.eq_ignore_ascii_case("unveiled_mod")
                && !t.eq_ignore_ascii_case("amanamu_mod")
                && !t.eq_ignore_ascii_case("ulaman_mod")
                && !t.eq_ignore_ascii_case("kurgal_mod")
                && !t.eq_ignore_ascii_case("default")
        })
        .collect()
}

/// Filters `candidates` for legacy `Omen of Homogenising Exaltation` / `Homogenising Coronation`,
/// keeping mods that share at least one tag in `existing_mod_tags`, and falling back to the
/// full `candidates` slice when the intersection is empty.
pub fn filter_homogenising_pool<'a>(
    candidates: &[&'a CraftMod],
    existing_mod_tags: &HashSet<&str>,
) -> Vec<&'a CraftMod> {
    filter_homogenising_pool_with_pool(candidates, existing_mod_tags, None)
}

/// Pool-aware version of `filter_homogenising_pool` that reads interned `mod_tags` from `pool`.
pub fn filter_homogenising_pool_with_pool<'a>(
    candidates: &[&'a CraftMod],
    existing_mod_tags: &HashSet<&str>,
    pool: Option<&CraftPool>,
) -> Vec<&'a CraftMod> {
    if existing_mod_tags.is_empty() {
        return candidates.to_vec();
    }
    let matched: Vec<&'a CraftMod> = candidates
        .iter()
        .copied()
        .filter(|m| {
            let mut has_match = |ts: &str| {
                existing_mod_tags.contains(ts)
                    || existing_mod_tags
                        .iter()
                        .any(|et| et.eq_ignore_ascii_case(ts))
            };
            match pool {
                Some(p) => p.mod_tags_iter(m).any(&mut has_match),
                None => m.mod_tags.iter().any(|t| has_match(t.as_str())),
            }
        })
        .collect();
    if matched.is_empty() {
        candidates.to_vec()
    } else {
        matched
    }
}

/// Returns `true` if veiled/desecrated modifier `m` belongs to `lord`'s Abyssal faction
/// (`Amanamu` / `Ulaman` / `Kurgal`), checking `mod_tags` and falling back to `m.id`
/// (`"Amanamu"` / `"Ulaman"` / `"Kurgal"`). Never uses `is_mod_eligible_ordered` because
/// PoB 2's `weightKey` order places `default = 0` before the lord faction tag!
pub fn mod_matches_abyssal_lord(m: &CraftMod, lord: AbyssalLordOmen) -> bool {
    mod_matches_abyssal_lord_with_pool(m, lord, None)
}

/// Pool-aware version of `mod_matches_abyssal_lord` reading interned `mod_tags` from `pool`.
pub fn mod_matches_abyssal_lord_with_pool(
    m: &CraftMod,
    lord: AbyssalLordOmen,
    pool: Option<&CraftPool>,
) -> bool {
    if m.pool != ModPoolKind::Veiled {
        return false;
    }
    let req_tag = lord.required_tag();
    let has_req = match pool {
        Some(p) => p.mod_tags_iter(m).any(|t| t.eq_ignore_ascii_case(req_tag)),
        None => m.mod_tags.iter().any(|t| t.eq_ignore_ascii_case(req_tag)),
    };
    if has_req {
        return true;
    }
    // If mod_tags explicitly names a DIFFERENT lord, trust mod_tags over id fallback.
    let is_any_lord = |t: &str| {
        t.eq_ignore_ascii_case("amanamu_mod")
            || t.eq_ignore_ascii_case("ulaman_mod")
            || t.eq_ignore_ascii_case("kurgal_mod")
    };
    let has_other_lord_tag = match pool {
        Some(p) => p.mod_tags_iter(m).any(is_any_lord),
        None => m.mod_tags.iter().any(|t| is_any_lord(t.as_str())),
    };
    if has_other_lord_tag {
        return false;
    }
    let id_needle = match lord {
        AbyssalLordOmen::Liege => "amanamu",
        AbyssalLordOmen::Sovereign => "ulaman",
        AbyssalLordOmen::Blackblooded => "kurgal",
    };
    m.id.to_ascii_lowercase().contains(id_needle)
}

/// Returns `true` if every candidate modifier produced by `outcome` collides with an
/// existing explicit mod group on `state`.
pub fn essence_has_group_collision(
    state: &CraftItemState,
    outcome: &ResolvedEssenceOutcome,
    pool: &CraftPool,
) -> bool {
    match outcome {
        ResolvedEssenceOutcome::MarkOfTheAbyssalLord => state.explicit_mods.iter().any(|m| {
            m.group.eq_ignore_ascii_case("AbyssTargetMod")
                || m.line
                    .to_ascii_lowercase()
                    .contains("mark of the abyssal lord")
        }),
        ResolvedEssenceOutcome::GuaranteedMod(mid) => {
            if mid == "EssenceGrantedPassive" {
                return state.explicit_mods.iter().any(|m| {
                    m.group.eq_ignore_ascii_case("EssenceGrantedPassive")
                        || m.line
                            .trim()
                            .get(..10)
                            .is_some_and(|p| p.eq_ignore_ascii_case("allocates "))
                });
            }
            let existing: HashSet<&str> = state
                .explicit_mods
                .iter()
                .filter(|m| !m.group.is_empty())
                .map(|m| m.group.as_str())
                .collect();
            if existing.is_empty() {
                return false;
            }
            pool.find_mod(mid)
                .is_some_and(|cm| !cm.group.is_empty() && existing.contains(cm.group.as_str()))
        }
        ResolvedEssenceOutcome::AttributeChoice(mids) => {
            let existing: HashSet<&str> = state
                .explicit_mods
                .iter()
                .filter(|m| !m.group.is_empty())
                .map(|m| m.group.as_str())
                .collect();
            if existing.is_empty() {
                return false;
            }
            !mids.is_empty()
                && mids.iter().all(|mid| {
                    pool.find_mod(mid).is_some_and(|cm| {
                        !cm.group.is_empty() && existing.contains(cm.group.as_str())
                    })
                })
        }
    }
}

/// Pool-aware Essence legality check combining `validate_action` with `EssenceResolver`
/// mod-group collision detection.
pub fn validate_essence_with_pool(
    state: &CraftItemState,
    essence: &CraftEssence,
    omens: EssenceOmens,
    pool: &CraftPool,
    config: RulesConfig,
) -> ActionLegality {
    let Some(base) = pool.find_base(&state.base_name) else {
        return ActionLegality::illegal("Unknown item base for Essence resolution");
    };
    let Some(outcome) = EssenceResolver::resolve_with_pool(essence, base, pool) else {
        return ActionLegality::illegal("This Essence does not apply to this item base");
    };
    if essence_has_group_collision(state, &outcome, pool) {
        return ActionLegality::illegal(
            "Item already has a modifier from this Essence's mod group",
        );
    }
    let target_slot = match &outcome {
        ResolvedEssenceOutcome::GuaranteedMod(mid) => {
            if mid == "EssenceGrantedPassive" {
                AffixSlot::Suffix
            } else {
                pool.find_mod(mid)
                    .map(CraftMod::slot)
                    .unwrap_or(AffixSlot::Unknown)
            }
        }
        ResolvedEssenceOutcome::AttributeChoice(mids) => mids
            .first()
            .and_then(|mid| pool.find_mod(mid))
            .map(CraftMod::slot)
            .unwrap_or(AffixSlot::Suffix),
        ResolvedEssenceOutcome::MarkOfTheAbyssalLord => AffixSlot::Unknown,
    };
    validate_action(
        state,
        &CraftAction::Essence {
            tier: essence.tier_enum(),
            essence_name: essence.name.clone(),
            target_slot,
            omens,
        },
        config,
    )
}

/// Validates whether `action` is legal on `state` under exact PoE 2 1.0 rules.
pub fn validate_action(
    state: &CraftItemState,
    action: &CraftAction,
    config: RulesConfig,
) -> ActionLegality {
    if matches!(action, CraftAction::RestartFreshBase) {
        return ActionLegality::ok();
    }

    if !state.is_craftable() {
        return ActionLegality::illegal(format!(
            "Blocked: {}",
            state
                .lock_reason()
                .unwrap_or("item cannot be crafted in its current state")
        ));
    }

    match action {
        CraftAction::RestartFreshBase => ActionLegality::ok(),

        CraftAction::Transmute(orb) => {
            if !matches!(
                orb,
                CurrencyOrb::Transmutation
                    | CurrencyOrb::GreaterTransmutation
                    | CurrencyOrb::PerfectTransmutation
            ) {
                return ActionLegality::illegal("Expected an Orb of Transmutation");
            }
            if state.rarity != ItemRarity::Normal {
                return ActionLegality::illegal("Requires a Normal item");
            }
            ActionLegality::ok()
        }

        CraftAction::Augment(orb) => {
            if !matches!(
                orb,
                CurrencyOrb::Augmentation
                    | CurrencyOrb::GreaterAugmentation
                    | CurrencyOrb::PerfectAugmentation
            ) {
                return ActionLegality::illegal("Expected an Orb of Augmentation");
            }
            if state.rarity != ItemRarity::Magic {
                return ActionLegality::illegal("Requires a Magic item");
            }
            if state.open_prefixes == 0 && state.open_suffixes == 0 {
                return ActionLegality::illegal(
                    "Blocked: Magic item already has both Prefix and Suffix",
                );
            }
            ActionLegality::ok()
        }

        CraftAction::Alchemy => {
            if is_flask_or_charm(state) {
                return ActionLegality::illegal(
                    "Blocked: Alchemy cannot be used on Flasks or Charms",
                );
            }
            if state.rarity != ItemRarity::Normal {
                return ActionLegality::illegal("Requires a Normal item");
            }
            if state.max_prefixes == 0 && state.max_suffixes == 0 {
                return ActionLegality::illegal("Blocked: base cannot hold explicit modifiers");
            }
            ActionLegality::ok()
        }

        CraftAction::Regal { orb, omens } => {
            if is_flask_or_charm(state) {
                return ActionLegality::illegal(
                    "Blocked: Regal cannot be used on Flasks or Charms",
                );
            }
            if !matches!(
                orb,
                CurrencyOrb::Regal | CurrencyOrb::GreaterRegal | CurrencyOrb::PerfectRegal
            ) {
                return ActionLegality::illegal("Expected a Regal Orb");
            }
            if state.rarity != ItemRarity::Magic {
                return ActionLegality::illegal("Requires a Magic item");
            }
            if state.rare_open_prefixes() == 0 && state.rare_open_suffixes() == 0 {
                return ActionLegality::illegal("Blocked: no open Rare affix slots after upgrade");
            }
            if omens.legacy_homogenising_coronation && !config.allow_legacy_standard_omens {
                return ActionLegality::illegal(
                    "Blocked: Homogenising Coronation is Standard-only (enable Legacy Omens)",
                );
            }
            ActionLegality::ok()
        }

        CraftAction::Exalt { orb, omens } => {
            if !matches!(
                orb,
                CurrencyOrb::Exalted | CurrencyOrb::GreaterExalted | CurrencyOrb::PerfectExalted
            ) {
                return ActionLegality::illegal("Expected an Exalted Orb");
            }
            if state.rarity != ItemRarity::Rare {
                return ActionLegality::illegal("Requires a Rare item");
            }
            if omens.legacy_homogenising && !config.allow_legacy_standard_omens {
                return ActionLegality::illegal(
                    "Blocked: Homogenising Exaltation is Standard-only (enable Legacy Omens)",
                );
            }
            let open_on_target = match omens.side {
                Some(SideOmen::Sinistral) => state.open_prefixes,
                Some(SideOmen::Dextral) => state.open_suffixes,
                None => state.open_prefixes.saturating_add(state.open_suffixes),
            };
            if open_on_target == 0 {
                return ActionLegality::illegal(match omens.side {
                    Some(SideOmen::Sinistral) => {
                        "Blocked: no open Prefix slot for Sinistral Exaltation"
                    }
                    Some(SideOmen::Dextral) => {
                        "Blocked: no open Suffix slot for Dextral Exaltation"
                    }
                    None => "Blocked: no open affix slots",
                });
            }
            if omens.catalysing {
                let accepts_catalysts = state.item_type.eq_ignore_ascii_case("Ring")
                    || state.item_type.eq_ignore_ascii_case("Amulet")
                    || state.catalyst_kind.is_some()
                    || state
                        .base_name
                        .to_ascii_lowercase()
                        .contains("grasping mail")
                    || state
                        .implicit_lines
                        .iter()
                        .any(|l| l.to_ascii_lowercase().contains("catalysts can be applied"));
                if !accepts_catalysts {
                    return ActionLegality::illegal(
                        "Blocked: Catalysing Exaltation only works on Rings, Amulets, or Grasping Mail",
                    );
                }
                if state.quality == 0 {
                    return ActionLegality::illegal(
                        "Requires Catalyst Quality before using Catalysing Exaltation",
                    );
                }
            }
            if omens.greater_exaltation && open_on_target < 2 {
                return ActionLegality::ok_with_note(
                    "Only 1 open slot on the targeted side. Omen of Greater Exaltation needs 2+ open slots for full value.",
                );
            }
            ActionLegality::ok()
        }

        CraftAction::Chaos { orb, omens } => {
            if !matches!(
                orb,
                CurrencyOrb::Chaos | CurrencyOrb::GreaterChaos | CurrencyOrb::PerfectChaos
            ) {
                return ActionLegality::illegal("Expected a Chaos Orb");
            }
            if state.rarity != ItemRarity::Rare {
                return ActionLegality::illegal("Requires a Rare item");
            }
            let removable = match omens.erasure {
                Some(SideOmen::Sinistral) => state.non_fractured_count(Some(AffixSlot::Prefix)),
                Some(SideOmen::Dextral) => state.non_fractured_count(Some(AffixSlot::Suffix)),
                None => state.non_fractured_count(None),
            };
            if removable == 0 {
                return ActionLegality::illegal(
                    "Blocked: no removable non-fractured mod on that side",
                );
            }
            if omens.whittling && state.has_unrevealed_desecrated() {
                return ActionLegality::illegal(
                    "Blocked: unrevealed Desecrated mod desyncs Whittling. Reveal it at the Well of Souls first.",
                );
            }
            if omens.whittling {
                let assess = match omens.erasure {
                    Some(side) => state.whittling_with_erasure_target(side.target_slot()),
                    None => state.whittling_target(),
                };
                if assess.is_ambiguous {
                    return ActionLegality::ok_with_note(
                        "Ambiguous Whittling target: press Alt+Ctrl+C to verify exact mod levels.",
                    );
                }
            }
            ActionLegality::ok()
        }

        CraftAction::Annul { omen } => {
            if !matches!(state.rarity, ItemRarity::Magic | ItemRarity::Rare) {
                return ActionLegality::illegal("Requires a Magic or Rare item");
            }
            match omen {
                Some(AnnulOmen::Light) => {
                    let has_removable_desecrated = state.explicit_mods.iter().any(|m| {
                        (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured
                    });
                    if !has_removable_desecrated {
                        return ActionLegality::illegal(if state.has_desecrated() {
                            "Blocked: Desecrated mod is Fractured and cannot be removed"
                        } else {
                            "Requires a Desecrated mod on the item"
                        });
                    }
                    ActionLegality::ok()
                }
                Some(AnnulOmen::SinistralAnnulment) => {
                    if state.non_fractured_count(Some(AffixSlot::Prefix)) == 0 {
                        return ActionLegality::illegal(
                            "Blocked: no removable Prefix for Sinistral Annulment",
                        );
                    }
                    ActionLegality::ok()
                }
                Some(AnnulOmen::DextralAnnulment) => {
                    if state.non_fractured_count(Some(AffixSlot::Suffix)) == 0 {
                        return ActionLegality::illegal(
                            "Blocked: no removable Suffix for Dextral Annulment",
                        );
                    }
                    ActionLegality::ok()
                }
                None => {
                    if state.non_fractured_count(None) == 0 {
                        return ActionLegality::illegal("Blocked: no removable non-fractured mod");
                    }
                    ActionLegality::ok()
                }
            }
        }

        CraftAction::Essence {
            tier,
            target_slot,
            omens,
            ..
        } => {
            if is_flask_or_charm(state) || is_jewel(state) {
                return ActionLegality::illegal(
                    "Blocked: Essences do not work on Flasks, Charms, or Jewels",
                );
            }
            if tier.is_magic_only() {
                if state.rarity != ItemRarity::Magic {
                    return ActionLegality::illegal(
                        "Requires a Magic item (Lesser, Normal, and Greater Essences)",
                    );
                }
                if omens.crystallisation.is_some() {
                    return ActionLegality::illegal(
                        "Blocked: Crystallisation requires a Perfect or Corrupted Essence on a Rare item",
                    );
                }
                let has_rare_room = match target_slot {
                    AffixSlot::Prefix => state.rare_open_prefixes() > 0,
                    AffixSlot::Suffix => state.rare_open_suffixes() > 0,
                    _ => state.rare_open_prefixes() > 0 || state.rare_open_suffixes() > 0,
                };
                if !has_rare_room {
                    return ActionLegality::illegal(
                        "Blocked: no open Rare slot on that side for this Essence",
                    );
                }
                return ActionLegality::ok();
            }
            // Perfect / Corrupted Essence = Rare-only!
            if state.rarity != ItemRarity::Rare {
                return ActionLegality::illegal(
                    "Requires a Rare item (Perfect and Corrupted Essences)",
                );
            }
            let has_open_target = match target_slot {
                AffixSlot::Prefix => state.open_prefixes > 0,
                AffixSlot::Suffix => state.open_suffixes > 0,
                _ => state.open_prefixes > 0 || state.open_suffixes > 0,
            };
            let removable = match omens.crystallisation {
                Some(side) => state.non_fractured_count(Some(side.target_slot())),
                None if !has_open_target && *target_slot != AffixSlot::Unknown => {
                    state.non_fractured_count(Some(*target_slot))
                }
                None => state.non_fractured_count(None),
            };
            if removable == 0 {
                return ActionLegality::illegal(if omens.crystallisation.is_some() {
                    "Blocked: no removable mod on the Crystallisation side"
                } else {
                    "Blocked: target side is full with no removable mod"
                });
            }
            // Check whether removing from the crystallisation side leaves room for target_slot.
            if let Some(side) = omens.crystallisation
                && *target_slot != AffixSlot::Unknown
            {
                let frees_target = side.target_slot() == *target_slot;
                if !frees_target && !has_open_target {
                    return ActionLegality::illegal(
                        "Blocked: target side is full; Crystallisation removes from the opposite side",
                    );
                }
            }
            ActionLegality::ok()
        }

        CraftAction::DesecrateApply { bone, omens } => {
            if is_flask_or_charm(state) || is_jewel(state) {
                return ActionLegality::illegal(
                    "Blocked: Abyssal Bones do not work on Flasks, Charms, or Jewels",
                );
            }
            if state.rarity != ItemRarity::Rare {
                return ActionLegality::illegal("Requires a Rare item");
            }
            if state.has_desecrated() {
                return ActionLegality::illegal(
                    "Blocked: item already has a Desecrated mod (max 1; clear it with Omen of Light + Annul first).",
                );
            }
            if *bone == AbyssalBoneTier::Gnawed && state.ilvl > 64 {
                return ActionLegality::illegal(
                    "Blocked: Gnawed Bones cap at iLv 64 (use Preserved or Ancient)",
                );
            }
            if omens.lord.is_some() {
                let lord_allowed = matches!(
                    state.item_type.as_str(),
                    "Ring"
                        | "Amulet"
                        | "Belt"
                        | "Bow"
                        | "Crossbow"
                        | "Wand"
                        | "Staff"
                        | "Quarterstaff"
                        | "Sceptre"
                        | "One Hand Mace"
                        | "Two Hand Mace"
                        | "One Hand Sword"
                        | "Two Hand Sword"
                        | "One Hand Axe"
                        | "Two Hand Axe"
                        | "Spear"
                        | "Dagger"
                        | "Claw"
                        | "Flail"
                        | "Talisman"
                ) || state.effective_tags.contains("weapon")
                    || state.effective_tags.contains("ring")
                    || state.effective_tags.contains("amulet")
                    || state.effective_tags.contains("belt");
                if !lord_allowed {
                    return ActionLegality::illegal(
                        "Blocked: Abyssal Lord Omens only work on Weapons and Jewellery",
                    );
                }
            }
            let is_full = state.open_prefixes == 0 && state.open_suffixes == 0;
            if is_full {
                let removable = match omens.necromancy {
                    Some(side) => state.non_fractured_count(Some(side.target_slot())),
                    None => state.non_fractured_count(None),
                };
                if removable == 0 {
                    return ActionLegality::illegal(
                        "Blocked: full Rare has no removable mod on that side",
                    );
                }
            } else if let Some(side) = omens.necromancy {
                let has_open = match side {
                    SideOmen::Sinistral => state.open_prefixes > 0,
                    SideOmen::Dextral => state.open_suffixes > 0,
                };
                if !has_open {
                    return ActionLegality::illegal(
                        "Blocked: no open slot on the targeted Necromancy side",
                    );
                }
            }
            ActionLegality::ok()
        }

        CraftAction::DesecrateUnveil { .. } => {
            if !state.has_unrevealed_desecrated() {
                return ActionLegality::illegal("Requires an unrevealed Desecrated mod");
            }
            ActionLegality::ok()
        }

        CraftAction::Fracture => {
            let outcome = evaluate_fracturing_orb(state);
            if outcome.eligible {
                ActionLegality::ok()
            } else {
                ActionLegality::illegal(
                    outcome
                        .ineligible_reason
                        .unwrap_or_else(|| "Item cannot be Fractured".to_string()),
                )
            }
        }

        CraftAction::Divine => {
            if !matches!(state.rarity, ItemRarity::Magic | ItemRarity::Rare)
                || state.explicit_mods.is_empty()
            {
                return ActionLegality::illegal("Divine Orb requires modifiers to reroll");
            }
            ActionLegality::ok()
        }

        CraftAction::Vaal | CraftAction::Sanctify => {
            let missing: Vec<String> = state
                .pre_lock_checklist()
                .into_iter()
                .filter(|c| c.applicable && !c.passed)
                .map(|c| c.label)
                .collect();
            if missing.is_empty() {
                ActionLegality::ok()
            } else {
                ActionLegality::ok_with_note(format!(
                    "Pre-lock check: finish before locking ({})",
                    missing.join(", ")
                ))
            }
        }
    }
}

/// Computes exact Chaos Orb removal probabilities `(mod_index, probability)` for any
/// combination of `{None|Whittling} x {None|SinistralErasure|DextralErasure}`.
///
/// - `erasure = Some(Sinistral)` ALONE removes a **random** non-fractured Prefix.
/// - `erasure = Some(Dextral)` ALONE removes a **random** non-fractured Suffix.
/// - `whittling = true` ALONE removes the **lowest-iLvl** non-fractured mod (uniform on ties).
/// - `whittling = true` + `erasure = Some(Sinistral)` removes the **lowest-iLvl** non-fractured Prefix!
/// - `whittling = true` + `erasure = Some(Dextral)` removes the **lowest-iLvl** non-fractured Suffix!
pub fn chaos_removal_distribution(state: &CraftItemState, omens: ChaosOmens) -> Vec<(usize, f64)> {
    let side_filter = omens.erasure.map(SideOmen::target_slot);
    if omens.whittling {
        let assess = match side_filter {
            Some(side) => state.whittling_with_erasure_target(side),
            None => state.whittling_target(),
        };
        if assess.blocked_by_unrevealed_desecrated
            || assess.is_ambiguous
            || assess.target_indices.is_empty()
        {
            return Vec::new();
        }
        let p = clamp_prob(1.0 / (assess.target_indices.len() as f64));
        return assess
            .target_indices
            .into_iter()
            .map(|idx| (idx, p))
            .collect();
    }

    let eligible: Vec<usize> = state
        .explicit_mods
        .iter()
        .filter(|m| !m.is_fractured)
        .filter(|m| side_filter.map(|s| m.slot == s).unwrap_or(true))
        .map(|m| m.index)
        .collect();
    if eligible.is_empty() {
        return Vec::new();
    }
    let p = 1.0 / (eligible.len() as f64);
    eligible.into_iter().map(|idx| (idx, p)).collect()
}

/// Returns which affix sides a Chaos Orb can add after removing one mod of `removed_slot`.
///
/// If a Rare item had open slots (e.g. 2P/2S -> removes P -> 1P/2S on a 3P/3S base),
/// Chaos can add **either** Prefix or Suffix! Only when one side is full is the added
/// mod forced onto the remaining open side.
pub fn chaos_add_possible_slots(state: &CraftItemState, removed_slot: AffixSlot) -> Vec<AffixSlot> {
    let open_p = state.open_prefixes + u8::from(removed_slot == AffixSlot::Prefix);
    let open_s = state.open_suffixes + u8::from(removed_slot == AffixSlot::Suffix);
    let mut sides = Vec::new();
    if open_p > 0 {
        sides.push(AffixSlot::Prefix);
    }
    if open_s > 0 {
        sides.push(AffixSlot::Suffix);
    }
    sides
}

/// Exact Annulment Orb removal probabilities `(mod_index, probability)`.
pub fn annul_removal_distribution(
    state: &CraftItemState,
    omen: Option<AnnulOmen>,
) -> Vec<(usize, f64)> {
    let indices: Vec<usize> = match omen {
        Some(AnnulOmen::Light) => state
            .explicit_mods
            .iter()
            .filter(|m| (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured)
            .map(|m| m.index)
            .collect(),
        Some(AnnulOmen::SinistralAnnulment) => state
            .explicit_mods
            .iter()
            .filter(|m| !m.is_fractured && m.slot == AffixSlot::Prefix)
            .map(|m| m.index)
            .collect(),
        Some(AnnulOmen::DextralAnnulment) => state
            .explicit_mods
            .iter()
            .filter(|m| !m.is_fractured && m.slot == AffixSlot::Suffix)
            .map(|m| m.index)
            .collect(),
        None => state
            .explicit_mods
            .iter()
            .filter(|m| !m.is_fractured)
            .map(|m| m.index)
            .collect(),
    };
    if indices.is_empty() {
        return Vec::new();
    }
    let p = 1.0 / (indices.len() as f64);
    indices.into_iter().map(|idx| (idx, p)).collect()
}

/// Exact Fracturing Orb assessment including PoE 2's **`1/3` Unrevealed Desecrated trick**.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FractureOutcome {
    pub eligible: bool,
    pub ineligible_reason: Option<String>,
    pub total_explicit_mods: usize,
    pub fracturable_mod_indices: Vec<usize>,
    pub per_mod_probability: f64,
    pub uses_unrevealed_desecrated_trick: bool,
    pub summary: String,
}

/// Evaluates `Fracturing Orb` eligibility and exact per-mod fracture probability.
///
/// Exact PoE 2 1.0 Rules:
/// - Requires a craftable Rare item with NO existing Fractured mod.
/// - Requires `>= 4` explicit mods total (**unrevealed Desecrated mods COUNT toward `>= 4`!**).
/// - Unrevealed Desecrated mods **CANNOT be fractured**, so `3 normal + 1 unrevealed Desecrated`
///   yields exact **`1/3 = 33.33%`** fracture odds on each normal mod instead of `25%`!
pub fn evaluate_fracturing_orb(state: &CraftItemState) -> FractureOutcome {
    let total = state.explicit_mods.len();
    if !state.is_craftable() {
        return FractureOutcome {
            eligible: false,
            ineligible_reason: Some(state.lock_reason().unwrap_or("Item is locked").to_string()),
            total_explicit_mods: total,
            fracturable_mod_indices: Vec::new(),
            per_mod_probability: 0.0,
            uses_unrevealed_desecrated_trick: false,
            summary: "Cannot fracture locked item".to_string(),
        };
    }
    if state.rarity != ItemRarity::Rare {
        return FractureOutcome {
            eligible: false,
            ineligible_reason: Some("Fracturing Orb requires a Rare item".to_string()),
            total_explicit_mods: total,
            fracturable_mod_indices: Vec::new(),
            per_mod_probability: 0.0,
            uses_unrevealed_desecrated_trick: false,
            summary: "Requires a Rare item with 4+ mods".to_string(),
        };
    }
    if state.has_fractured() {
        return FractureOutcome {
            eligible: false,
            ineligible_reason: Some("Item already has a Fractured modifier".to_string()),
            total_explicit_mods: total,
            fracturable_mod_indices: Vec::new(),
            per_mod_probability: 0.0,
            uses_unrevealed_desecrated_trick: false,
            summary: "Already Fractured".to_string(),
        };
    }
    if state.hybrid_ambiguous {
        return FractureOutcome {
            eligible: false,
            ineligible_reason: Some(
                "Merged hybrid mod on plain Ctrl+C: press Alt+Ctrl+C to confirm exact mod count and Fracture odds."
                    .to_string(),
            ),
            total_explicit_mods: total,
            fracturable_mod_indices: Vec::new(),
            per_mod_probability: 0.0,
            uses_unrevealed_desecrated_trick: false,
            summary: "Ambiguous mod count (merged hybrid): press Alt+Ctrl+C to confirm Fracture odds."
                .to_string(),
        };
    }
    if total < 4 {
        return FractureOutcome {
            eligible: false,
            ineligible_reason: Some(format!(
                "Fracturing Orb requires at least 4 explicit mods (currently {total})"
            )),
            total_explicit_mods: total,
            fracturable_mod_indices: Vec::new(),
            per_mod_probability: 0.0,
            uses_unrevealed_desecrated_trick: false,
            summary: format!("Needs 4+ mods to fracture (currently {total})"),
        };
    }

    let fracturable: Vec<usize> = state
        .explicit_mods
        .iter()
        .filter(|m| !m.is_unrevealed_desecrated)
        .map(|m| m.index)
        .collect();
    if fracturable.is_empty() {
        return FractureOutcome {
            eligible: false,
            ineligible_reason: Some("No fracturable explicit mods on item".to_string()),
            total_explicit_mods: total,
            fracturable_mod_indices: Vec::new(),
            per_mod_probability: 0.0,
            uses_unrevealed_desecrated_trick: false,
            summary: "No fracturable mods".to_string(),
        };
    }

    let prob = 1.0 / (fracturable.len() as f64);
    let trick = state.has_unrevealed_desecrated() && fracturable.len() == 3 && total == 4;
    let summary = if trick {
        "Fracture ready: 1-in-3 (33.3%) per normal mod (unrevealed Desecrated counts toward 4-mod minimum and cannot fracture)".to_string()
    } else {
        format!(
            "Fracture ready: 1-in-{} ({:.1}%) per eligible mod",
            fracturable.len(),
            prob * 100.0
        )
    };

    FractureOutcome {
        eligible: true,
        ineligible_reason: None,
        total_explicit_mods: total,
        fracturable_mod_indices: fracturable,
        per_mod_probability: prob,
        uses_unrevealed_desecrated_trick: trick,
        summary,
    }
}

/// Exact sequential 3-draw without-replacement probability (Plackett-Luce) of seeing
/// at least one group in `target_indices` among the 3 unveil options of an Abyssal Bone.
pub fn unveil_3_without_replacement_prob(group_weights: &[f64], target_indices: &[usize]) -> f64 {
    let n = group_weights.len();
    if n == 0 || target_indices.is_empty() {
        return 0.0;
    }
    let mut is_target = vec![false; n];
    for &idx in target_indices {
        if idx < n && group_weights[idx].is_finite() && group_weights[idx] > 0.0 {
            is_target[idx] = true;
        }
    }
    let total_w: f64 = group_weights
        .iter()
        .copied()
        .filter(|&w| w.is_finite() && w > 0.0)
        .sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let non_targets: Vec<f64> = group_weights
        .iter()
        .enumerate()
        .filter(|&(i, &w)| !is_target[i] && w.is_finite() && w > 0.0)
        .map(|(_, &w)| w)
        .collect();
    let positive_count = group_weights
        .iter()
        .filter(|&&w| w.is_finite() && w > 0.0)
        .count();
    let draws = 3usize.min(positive_count);
    if non_targets.len() < draws {
        // Pigeonhole principle: impossible to draw `draws` distinct non-targets -> hit prob = 1!
        return 1.0;
    }

    // Probability of drawing 0 targets in `draws` sequential draws without replacement.
    let miss_prob = match draws {
        0 => 1.0,
        1 => non_targets.iter().sum::<f64>() / total_w,
        2 => {
            let mut p = 0.0;
            for (i, &wi) in non_targets.iter().enumerate() {
                let p1 = wi / total_w;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                let mut sum2 = 0.0;
                for (j, &wj) in non_targets.iter().enumerate() {
                    if j != i {
                        sum2 += wj;
                    }
                }
                p += p1 * (sum2 / rem1);
            }
            p
        }
        _ => {
            let mut p = 0.0;
            let non_sum: f64 = non_targets.iter().sum();
            for (i, &wi) in non_targets.iter().enumerate() {
                let p1 = wi / total_w;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                for (j, &wj) in non_targets.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    let p2 = wj / rem1;
                    let rem2 = rem1 - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    let sum3 = non_sum - wi - wj;
                    p += p1 * p2 * (sum3 / rem2);
                }
            }
            p
        }
    };

    clamp_prob(1.0 - miss_prob)
}

/// Exact single-target unveil probability with **`Omen of Abyssal Echoes`**.
///
/// `Omen of Abyssal Echoes` is a **1-time commit-or-discard reroll** (batch 1 is discarded
/// completely and batch 2 draws 3 fresh distinct groups from the full pool, so batch 2 CAN
/// repeat groups from batch 1). Therefore:
///
/// $$P_{\text{echoes}} = 1 - (1 - p_3)^2$$
///
/// (Explicitly NOT 6-without-replacement!)
pub fn abyssal_echoes_single_target_prob(p3: f64) -> f64 {
    let p = clamp_prob(p3);
    clamp_prob(1.0 - (1.0 - p) * (1.0 - p))
}

/// Optimal stopping analysis for multi-tier unveil utilities with `Omen of Abyssal Echoes`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct EchoesOptimalStopping {
    /// Expected best utility of a single 3-choice unveil without Echoes: `E[max(U_1, U_2, U_3)]`.
    pub ev_without_echoes: f64,
    /// Optimal expected utility with Echoes: `E[max(max(U_1..3), E[max(U'_1..3)])]`.
    pub ev_with_echoes: f64,
    /// Optimal stopping threshold: keep batch 1 iff `max(U_1, U_2, U_3) >= keep_threshold`.
    pub keep_threshold: f64,
    /// Probability that batch 1 falls strictly below `keep_threshold` and triggers the Echoes reroll.
    pub reroll_prob: f64,
}

/// Computes exact optimal stopping policy for `Omen of Abyssal Echoes` on a weighted group pool:
/// keep batch 1 iff $\max(U_1, U_2, U_3) \ge \mathbb{E}[\max(U'_1, U'_2, U'_3)]$.
pub fn abyssal_echoes_optimal_stopping(
    group_weights: &[f64],
    group_utilities: &[f64],
) -> EchoesOptimalStopping {
    let n = group_weights.len().min(group_utilities.len());
    let valid: Vec<(f64, f64)> = (0..n)
        .filter(|&i| {
            group_weights[i].is_finite() && group_weights[i] > 0.0 && group_utilities[i].is_finite()
        })
        .map(|i| (group_weights[i], group_utilities[i]))
        .collect();
    let m = valid.len();
    if m == 0 {
        return EchoesOptimalStopping {
            ev_without_echoes: 0.0,
            ev_with_echoes: 0.0,
            keep_threshold: 0.0,
            reroll_prob: 0.0,
        };
    }

    let total_w: f64 = valid.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return EchoesOptimalStopping {
            ev_without_echoes: 0.0,
            ev_with_echoes: 0.0,
            keep_threshold: 0.0,
            reroll_prob: 0.0,
        };
    }
    let draws = 3usize.min(m);

    // Collect exact distribution of M = max(U_1..draws) via exact CDF:
    // P(M <= u) = P(all `draws` drawn groups have utility <= u).
    let mut distinct_u: Vec<f64> = valid.iter().map(|(_, u)| *u).collect();
    distinct_u.sort_by(|a, b| a.total_cmp(b));
    distinct_u.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);

    let mut pmf: Vec<(f64, f64)> = Vec::with_capacity(distinct_u.len());
    let mut prev_cdf = 0.0f64;

    for &u_cut in &distinct_u {
        let le_weights: Vec<f64> = valid
            .iter()
            .filter(|(_, u)| *u <= u_cut + 1e-12)
            .map(|(w, _)| *w)
            .collect();
        let cdf = prob_all_in_subset(&le_weights, total_w, draws);
        let mass = (cdf - prev_cdf).max(0.0);
        pmf.push((u_cut, mass));
        prev_cdf = cdf;
    }

    let ev_without: f64 = pmf.iter().map(|(u, p)| u * p).sum();
    let keep_threshold = ev_without;

    let mut ev_with = 0.0;
    let mut reroll_prob = 0.0;
    for &(u, p) in &pmf {
        if u < keep_threshold - 1e-12 {
            ev_with += p * ev_without;
            reroll_prob += p;
        } else {
            ev_with += p * u;
        }
    }

    EchoesOptimalStopping {
        ev_without_echoes: if ev_without.is_finite() {
            ev_without
        } else {
            0.0
        },
        ev_with_echoes: if ev_with.is_finite() { ev_with } else { 0.0 },
        keep_threshold: if keep_threshold.is_finite() {
            keep_threshold
        } else {
            0.0
        },
        reroll_prob: clamp_prob(reroll_prob),
    }
}

/// Exact probability that all `draws` (<= 3) sequential draws without replacement land inside `subset_weights`.
fn prob_all_in_subset(subset_weights: &[f64], total_w: f64, draws: usize) -> f64 {
    let k = subset_weights.len();
    if draws == 0 {
        return 1.0;
    }
    if k < draws || !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let sub_sum: f64 = subset_weights.iter().sum();
    match draws {
        1 => clamp_prob(sub_sum / total_w),
        2 => {
            let mut acc = 0.0;
            for &wi in subset_weights {
                let rem1 = total_w - wi;
                if rem1 > 0.0 {
                    acc += (wi / total_w) * ((sub_sum - wi) / rem1);
                }
            }
            clamp_prob(acc)
        }
        _ => {
            // Upper-triangle O(k*(k-1)/2) exact Plackett-Luce formula combining (i,j) and (j,i).
            let inv_total = 1.0 / total_w;
            let mut acc = 0.0;
            for i in 0..k {
                let wi = subset_weights[i];
                let rem1_i = total_w - wi;
                let inv_rem1_i = if rem1_i > 0.0 { 1.0 / rem1_i } else { 0.0 };
                for &wj in &subset_weights[(i + 1)..k] {
                    let rem2 = rem1_i - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    let rem1_j = total_w - wj;
                    let inv_rem1_j = if rem1_j > 0.0 { 1.0 / rem1_j } else { 0.0 };
                    acc += (wi * wj) * (inv_rem1_i + inv_rem1_j) * ((sub_sum - wi - wj) / rem2);
                }
            }
            clamp_prob(acc * inv_total)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{CraftBase, CraftPoolExport};

    fn mk_veiled_mod(id: &str, mod_tags: &[&str], wkeys: &[&str], wvals: &[u32]) -> CraftMod {
        CraftMod {
            id: id.into(),
            pool: ModPoolKind::Veiled,
            affix: "Prefix".into(),
            name: "Abyss".into(),
            group: id.into(),
            level: 65,
            stats: vec![format!("Stat {id}")],
            weight_keys: wkeys.iter().map(|s| s.to_string()).collect(),
            weight_vals: wvals.to_vec(),
            mod_tags: mod_tags.iter().map(|s| s.to_string()).collect(),
            added_tags: vec![],
            trade_hashes: vec![],
        }
    }

    #[test]
    fn fracture_guard_requires_alt_ctrl_c_on_hybrid_ambiguous_item() {
        let plain = "\
Item Class: Two Hand Maces
Rarity: Rare
Skull Crusher
Cultist Greathammer
--------
Item Level: 82
--------
208% increased Physical Damage
+55 to Accuracy Rating
+26 to Strength
+44% to Fire Resistance
";
        let st = CraftItemState::parse(plain, None);
        assert!(st.hybrid_ambiguous);
        let frac = evaluate_fracturing_orb(&st);
        assert!(!frac.eligible);
        assert!(
            frac.ineligible_reason
                .as_deref()
                .unwrap()
                .contains("Alt+Ctrl+C")
        );
        assert!(!validate_action(&st, &CraftAction::Fracture, RulesConfig::default()).legal);
    }

    #[test]
    fn whittling_unrevealed_illegal_and_ambiguous_returns_empty_distribution() {
        let unrev = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nBand\nRuby Ring\n--------\nItem Level: 82\n--------\n+90 to maximum Life\nDesecrated Suffix\n",
            None,
        );
        let act = CraftAction::Chaos {
            orb: CurrencyOrb::Chaos,
            omens: ChaosOmens {
                whittling: true,
                erasure: None,
            },
        };
        assert!(!validate_action(&unrev, &act, RulesConfig::default()).legal);
        assert!(
            chaos_removal_distribution(
                &unrev,
                ChaosOmens {
                    whittling: true,
                    erasure: None
                }
            )
            .is_empty()
        );

        // Partial-iLvl item (one mod known iLv 40, one mod unknown iLv None) MUST NOT claim p=1.0!
        let mut partial = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nBand\nRuby Ring\n--------\nItem Level: 82\n--------\n+90 to maximum Life\n+42% to Fire Resistance\n",
            None,
        );
        partial.explicit_mods[0].tier_ilvl = Some(40);
        partial.explicit_mods[1].tier_ilvl = None;
        let assess = partial.whittling_target();
        assert!(assess.is_ambiguous);
        assert!(assess.summary.contains("Ambiguous"));
        assert!(
            chaos_removal_distribution(
                &partial,
                ChaosOmens {
                    whittling: true,
                    erasure: None
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn flask_charm_jewel_guards_and_rare_caps_for_regal_and_essence() {
        let flask = CraftItemState::parse(
            "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 80\n",
            None,
        );
        let magic_charm = CraftItemState::parse(
            "Item Class: Charms\nRarity: Magic\nThawing Charm\n--------\nItem Level: 80\n--------\n20% increased Duration\n",
            None,
        );
        let rare_jewel = CraftItemState::parse(
            "Item Class: Jewels\nRarity: Rare\nEye\nRuby\n--------\nItem Level: 80\n--------\n+10% increased Armour\n",
            None,
        );
        let cfg = RulesConfig::default();
        assert!(!validate_action(&flask, &CraftAction::Alchemy, cfg).legal);
        assert!(
            !validate_action(
                &magic_charm,
                &CraftAction::Regal {
                    orb: CurrencyOrb::Regal,
                    omens: RegalOmens::default()
                },
                cfg
            )
            .legal
        );
        assert!(
            !validate_action(
                &magic_charm,
                &CraftAction::Essence {
                    tier: EssenceTier::Greater,
                    essence_name: "Greater Essence of the Body".into(),
                    target_slot: AffixSlot::Prefix,
                    omens: EssenceOmens::default(),
                },
                cfg
            )
            .legal
        );
        assert!(
            !validate_action(
                &rare_jewel,
                &CraftAction::DesecrateApply {
                    bone: AbyssalBoneTier::Preserved,
                    omens: DesecrateApplyOmens::default(),
                },
                cfg
            )
            .legal
        );

        // Magic Tenebrous Ring (rare_max = 1P/5S) with 1 Prefix -> Prefix Essence MUST be illegal, Suffix Essence legal!
        let magic_tenebrous = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nTenebrous Ring\n--------\nItem Level: 82\n--------\n-2 Prefix Modifiers allowed (implicit)\n+2 Suffix Modifiers allowed (implicit)\n--------\n+90 to maximum Life\n",
            None,
        );
        assert_eq!(
            (
                magic_tenebrous.rare_max_prefixes,
                magic_tenebrous.rare_max_suffixes
            ),
            (1, 5)
        );
        assert!(
            !validate_action(
                &magic_tenebrous,
                &CraftAction::Essence {
                    tier: EssenceTier::Greater,
                    essence_name: "Greater Essence of the Body".into(),
                    target_slot: AffixSlot::Prefix,
                    omens: EssenceOmens::default(),
                },
                cfg
            )
            .legal
        );
        assert!(
            validate_action(
                &magic_tenebrous,
                &CraftAction::Essence {
                    tier: EssenceTier::Greater,
                    essence_name: "Greater Essence of the Infinite".into(),
                    target_slot: AffixSlot::Suffix,
                    omens: EssenceOmens::default(),
                },
                cfg
            )
            .legal
        );

        // Group collision check via validate_essence_with_pool
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.mods.push(CraftMod {
            id: "IncreasedLife7".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Rotund".into(),
            group: "IncreasedLife".into(),
            level: 46,
            stats: vec!["+(100-119) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec!["life".into()],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        let pool = CraftPool::from_export(export);
        let magic_with_life = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRotund Ruby Ring\n--------\nItem Level: 82\n--------\n+110 to maximum Life\n",
            Some(&pool),
        );
        let ess = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            mods: HashMap::new(),
            ..Default::default()
        };
        assert!(
            !validate_essence_with_pool(
                &magic_with_life,
                &ess,
                EssenceOmens::default(),
                &pool,
                cfg
            )
            .legal
        );
    }

    #[test]
    fn homogenising_and_abyssal_lord_helpers_and_nan_inf_safety() {
        let m_life = CraftMod {
            id: "Life1".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Hale".into(),
            group: "IncreasedLife".into(),
            level: 1,
            stats: vec!["+10 to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec!["life".into()],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let m_fire = CraftMod {
            id: "Fire1".into(),
            pool: ModPoolKind::Item,
            affix: "Suffix".into(),
            name: "of Whelpling".into(),
            group: "FireResistance".into(),
            level: 1,
            stats: vec!["+10% to Fire Resistance".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec!["elemental".into(), "fire".into()],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let cands = vec![&m_life, &m_fire];
        let life_tags: HashSet<&str> = ["life"].into_iter().collect();
        let filtered = filter_homogenising_pool(&cands, &life_tags);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "Life1");

        // Zero-match fallback returns full pool!
        let chaos_tags: HashSet<&str> = ["chaos"].into_iter().collect();
        assert_eq!(filter_homogenising_pool(&cands, &chaos_tags).len(), 2);

        // AbyssalLordOmen checks mod_tags & id fallback (ignoring weightKey default=0 order!)
        let v_tag = mk_veiled_mod(
            "AbyssModX",
            &["unveiled_mod", "ulaman_mod"],
            &["default"],
            &[0],
        );
        let v_id = mk_veiled_mod(
            "AbyssMod1HSwordAmanamuPrefix",
            &["damage"],
            &["sword", "default", "amanamu_mod"],
            &[1, 0, 1],
        );
        let v_override = mk_veiled_mod(
            "AbyssModTalismanUlamanSuffix",
            &["unveiled_mod", "kurgal_mod"],
            &["talisman", "default", "amanamu_mod"],
            &[1, 0, 1],
        );
        assert!(mod_matches_abyssal_lord(&v_tag, AbyssalLordOmen::Sovereign));
        assert!(!mod_matches_abyssal_lord(&v_tag, AbyssalLordOmen::Liege));
        assert!(mod_matches_abyssal_lord(&v_id, AbyssalLordOmen::Liege));
        assert!(mod_matches_abyssal_lord(
            &v_override,
            AbyssalLordOmen::Blackblooded
        ));
        assert!(!mod_matches_abyssal_lord(
            &v_override,
            AbyssalLordOmen::Sovereign
        ));

        // NaN / Inf safety
        assert_eq!(
            unveil_3_without_replacement_prob(&[f64::NAN, f64::INFINITY, 1.0], &[2]),
            1.0
        );
        assert_eq!(
            unveil_3_without_replacement_prob(&[f64::NAN, f64::INFINITY], &[0]),
            0.0
        );
        assert_eq!(abyssal_echoes_single_target_prob(f64::NAN), 0.0);
        let opt = abyssal_echoes_optimal_stopping(
            &[f64::NAN, 1.0, f64::INFINITY],
            &[10.0, 5.0, f64::NAN],
        );
        assert!((opt.ev_without_echoes - 5.0).abs() < 1e-9);
    }

    #[test]
    fn omen_of_light_rejects_fractured_desecrated_mod() {
        let mut st = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nLocked Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+150 to maximum Life (desecrated) (fractured)\n+40% to Fire Resistance\n",
            None,
        );
        assert!(st.explicit_mods[0].is_desecrated && st.explicit_mods[0].is_fractured);
        let action = CraftAction::Annul {
            omen: Some(AnnulOmen::Light),
        };
        let leg = validate_action(&st, &action, RulesConfig::default());
        assert!(
            !leg.legal,
            "Omen of Light must reject an item whose only Desecrated mod is fractured"
        );
        let dist = annul_removal_distribution(&st, Some(AnnulOmen::Light));
        assert!(
            dist.is_empty(),
            "annul_removal_distribution must return empty for fractured Desecrated mod"
        );

        // Sanity: unfracturing the Desecrated mod makes Omen of Light legal again!
        st.explicit_mods[0].is_fractured = false;
        assert!(validate_action(&st, &action, RulesConfig::default()).legal);
        assert_eq!(
            annul_removal_distribution(&st, Some(AnnulOmen::Light)),
            vec![(0, 1.0)]
        );
    }

    #[test]
    fn r02_09_and_p2_rules_fracture_6mod_abyss_delirium_grasping_jewel_and_pool_floor() {
        let cfg = RulesConfig::default();

        // 1. R02-09: hybrid_ambiguous blocks Fracturing Orb even on 6-mod items!
        let mut six_mod = CraftItemState::parse(
            "Item Class: Two Hand Maces\nRarity: Rare\nMaul\nCultist Greathammer\n--------\nItem Level: 82\n--------\n208% increased Physical Damage\n+55 to Accuracy Rating\nAdds 10 to 20 Fire Damage\n+42% to Fire Resistance\n+40% to Cold Resistance\n+30 to Strength\n",
            None,
        );
        assert_eq!(six_mod.explicit_mods.len(), 6);
        assert!(six_mod.hybrid_ambiguous);
        assert!(!evaluate_fracturing_orb(&six_mod).eligible);
        six_mod.hybrid_ambiguous = false;
        assert!(evaluate_fracturing_orb(&six_mod).eligible);

        // 2. Reject Jewels in CraftAction::Essence
        let magic_jewel = CraftItemState::parse(
            "Item Class: Jewels\nRarity: Magic\nRuby\n--------\nItem Level: 80\n--------\n10% increased Armour\n",
            None,
        );
        assert!(
            !validate_action(
                &magic_jewel,
                &CraftAction::Essence {
                    tier: EssenceTier::Greater,
                    essence_name: "Greater Essence of the Body".into(),
                    target_slot: AffixSlot::Prefix,
                    omens: EssenceOmens::default(),
                },
                cfg
            )
            .legal
        );

        // 3. Grasping Mail accepts Catalysing Exaltation when Quality > 0
        let grasping = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nBreach Coat\nGrasping Mail\n--------\nQuality (Life Modifiers): +20%\n--------\nItem Level: 82\n--------\nCan roll Ring Modifiers (implicit)\nCatalysts can be applied to this item (implicit)\n--------\n+90 to maximum Life\n",
            None,
        );
        assert!(
            validate_action(
                &grasping,
                &CraftAction::Exalt {
                    orb: CurrencyOrb::Exalted,
                    omens: ExaltOmens {
                        catalysing: true,
                        ..Default::default()
                    },
                },
                cfg
            )
            .legal
        );

        // 4. Essence of the Abyss (AbyssTargetMod collision) & Essence of Delirium (Suffix + Allocates collision)
        let mut export = CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Adorned Coat".into(),
            item_type: "Body Armour".into(),
            tags: vec!["armour".into(), "body_armour".into(), "default".into()],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.mods.push(CraftMod {
            id: "EssenceAbyssPrefix".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Abyssal".into(),
            group: "AbyssTargetMod".into(),
            level: 1,
            stats: vec!["Bears the Mark of the Abyssal Lord".into()],
            weight_keys: vec!["default".into()],
            weight_vals: vec![0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        let pool = CraftPool::from_export(export);

        let abyss_ess = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyCorruptedEssenceAbyss".into(),
            name: "Essence of the Abyss".into(),
            tier: "Corrupted".into(),
            mods: HashMap::new(),
            ..Default::default()
        };
        let marked_coat = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nCoat\nAdorned Coat\n--------\nItem Level: 82\n--------\nBears the Mark of the Abyssal Lord\n+40% to Fire Resistance\n",
            Some(&pool),
        );
        assert!(
            !validate_essence_with_pool(
                &marked_coat,
                &abyss_ess,
                EssenceOmens::default(),
                &pool,
                cfg
            )
            .legal
        );

        let del_ess = CraftEssence {
            id: "Metadata/Items/Currency/CurrencyCorruptedEssenceDelirium".into(),
            name: "Essence of Delirium".into(),
            tier: "Corrupted".into(),
            mods: HashMap::from([("Body Armour".into(), "EssenceGrantedPassive".into())]),
            ..Default::default()
        };
        let full_suf_coat = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nCoat\nAdorned Coat\n--------\nItem Level: 82\n--------\n+90 to maximum Life\n+40% to Fire Resistance\n+40% to Cold Resistance\n+40% to Lightning Resistance\n",
            Some(&pool),
        );
        // Sinistral Crystallisation removes Prefix while all 3 Suffixes are full -> Delirium (Suffix) MUST be illegal!
        assert!(
            !validate_essence_with_pool(
                &full_suf_coat,
                &del_ess,
                EssenceOmens {
                    crystallisation: Some(SideOmen::Sinistral)
                },
                &pool,
                cfg
            )
            .legal
        );
        // Dextral Crystallisation frees a Suffix -> legal!
        assert!(
            validate_essence_with_pool(
                &full_suf_coat,
                &del_ess,
                EssenceOmens {
                    crystallisation: Some(SideOmen::Dextral)
                },
                &pool,
                cfg
            )
            .legal
        );
        // Coat that already has explicit Allocates collides with Essence of Delirium!
        let alloc_coat = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Rare\nCoat\nAdorned Coat\n--------\nItem Level: 82\n--------\nAllocates Inspiring Ally\n+90 to maximum Life\n",
            Some(&pool),
        );
        assert!(
            !validate_essence_with_pool(&alloc_coat, &del_ess, EssenceOmens::default(), &pool, cfg)
                .legal
        );

        // 5. filter_mods_with_floor_and_retention partitions by (pool, group, slot)
        let item_hi = CraftMod {
            id: "ItemLifeHi".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Vigorous".into(),
            group: "SharedLife".into(),
            level: 70,
            stats: vec!["+(100-119) to maximum Life".into()],
            weight_keys: vec!["default".into()],
            weight_vals: vec![1],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let veiled_lo = CraftMod {
            id: "VeiledLifeLo".into(),
            pool: ModPoolKind::Veiled,
            affix: "Prefix".into(),
            name: "Abyss".into(),
            group: "SharedLife".into(),
            level: 25,
            stats: vec!["+(60-79) to maximum Life".into()],
            weight_keys: vec!["default".into()],
            weight_vals: vec![1],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let kept = filter_mods_with_floor_and_retention(&[&item_hi, &veiled_lo], 82, Some(50));
        assert_eq!(
            kept.len(),
            2,
            "Veiled group must retain its max tier independently of Item group"
        );
    }
}
