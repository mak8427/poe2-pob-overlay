//! Pure PoE 2 1.0 crafting mechanics, eligibility validation, level floors + max-tier
//! retention, orthogonal omen stacking, Fracturing Orb 1/3 math, and Abyssal Bone /
//! Omen of Abyssal Echoes optimal-stopping probability math.
//!
//! NOTE: `Orb of Scouring` does NOT exist in PoE 2 and is intentionally absent here.
//! Starting over always uses `CraftAction::RestartFreshBase`.

use crate::craft::data::{AffixSlot, CraftMod, EssenceTier};
use crate::craft::item_state::{CraftItemState, ItemRarity};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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
    let mut by_group: HashMap<(&str, AffixSlot), Vec<&'a CraftMod>> = HashMap::new();
    for &m in eligible_for_tags {
        if m.level <= ilvl {
            by_group.entry((m.group.as_str(), m.slot())).or_default().push(m);
        }
    }

    let mut out = Vec::new();
    for mut tiers in by_group.into_values() {
        tiers.sort_by_key(|m| (m.level, m.id.as_str()));
        if let Some(min_lvl) = floor {
            let above_floor: Vec<&'a CraftMod> =
                tiers.iter().copied().filter(|m| m.level >= min_lvl).collect();
            if !above_floor.is_empty() {
                out.extend(above_floor);
            } else if let Some(max_lvl) = tiers.iter().map(|m| m.level).max() {
                // Max-Tier Retention: keep the highest rollable tier(s) of this group!
                out.extend(tiers.into_iter().filter(|m| m.level == max_lvl));
            }
        } else {
            out.extend(tiers);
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
        return ActionLegality::illegal(
            state
                .lock_reason()
                .unwrap_or("Item cannot be crafted in its current state"),
        );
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
                return ActionLegality::illegal("Orb of Transmutation only works on Normal items");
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
                return ActionLegality::illegal("Orb of Augmentation only works on Magic items");
            }
            if state.open_prefixes == 0 && state.open_suffixes == 0 {
                return ActionLegality::illegal("Magic item already has both Prefix and Suffix");
            }
            ActionLegality::ok()
        }

        CraftAction::Alchemy => {
            if state.rarity != ItemRarity::Normal {
                return ActionLegality::illegal("Orb of Alchemy only works on Normal items");
            }
            if state.max_prefixes == 0 && state.max_suffixes == 0 {
                return ActionLegality::illegal("Base cannot hold explicit modifiers");
            }
            ActionLegality::ok()
        }

        CraftAction::Regal { orb, omens } => {
            if !matches!(
                orb,
                CurrencyOrb::Regal | CurrencyOrb::GreaterRegal | CurrencyOrb::PerfectRegal
            ) {
                return ActionLegality::illegal("Expected a Regal Orb");
            }
            if state.rarity != ItemRarity::Magic {
                return ActionLegality::illegal("Regal Orb only works on Magic items");
            }
            if omens.legacy_homogenising_coronation && !config.allow_legacy_standard_omens {
                return ActionLegality::illegal(
                    "Omen of Homogenising Coronation is disabled in PoE 2 1.0 league (Standard opt-in only)",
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
                return ActionLegality::illegal("Exalted Orb only works on Rare items");
            }
            if omens.legacy_homogenising && !config.allow_legacy_standard_omens {
                return ActionLegality::illegal(
                    "Omen of Homogenising Exaltation is disabled in PoE 2 1.0 league (Standard opt-in only)",
                );
            }
            let open_on_target = match omens.side {
                Some(SideOmen::Sinistral) => state.open_prefixes,
                Some(SideOmen::Dextral) => state.open_suffixes,
                None => state.open_prefixes.saturating_add(state.open_suffixes),
            };
            if open_on_target == 0 {
                return ActionLegality::illegal(match omens.side {
                    Some(SideOmen::Sinistral) => "No open Prefix slot for Sinistral Exaltation",
                    Some(SideOmen::Dextral) => "No open Suffix slot for Dextral Exaltation",
                    None => "Item has no open affix slots",
                });
            }
            if omens.catalysing {
                let is_jewellery = state.item_type.eq_ignore_ascii_case("Ring")
                    || state.item_type.eq_ignore_ascii_case("Amulet");
                if !is_jewellery {
                    return ActionLegality::illegal(
                        "Omen of Catalysing Exaltation only applies to Rings and Amulets",
                    );
                }
                if state.quality == 0 {
                    return ActionLegality::illegal(
                        "Apply Catalysts to this Ring/Amulet before using Catalysing Exaltation",
                    );
                }
            }
            if omens.greater_exaltation && open_on_target < 2 {
                return ActionLegality::ok_with_note(
                    "Only 1 open slot on the targeted side — Omen of Greater Exaltation needs 2+ open slots for full value.",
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
                return ActionLegality::illegal("Chaos Orb only works on Rare items");
            }
            let removable = match omens.erasure {
                Some(SideOmen::Sinistral) => state.non_fractured_count(Some(AffixSlot::Prefix)),
                Some(SideOmen::Dextral) => state.non_fractured_count(Some(AffixSlot::Suffix)),
                None => state.non_fractured_count(None),
            };
            if removable == 0 {
                return ActionLegality::illegal("No removable non-fractured modifier on the targeted side");
            }
            if omens.whittling && state.has_unrevealed_desecrated() {
                return ActionLegality::ok_with_note(
                    "Warning: Unrevealed Desecrated mod causes Whittling UI desync — reveal it first!",
                );
            }
            ActionLegality::ok()
        }

        CraftAction::Annul { omen } => {
            if !matches!(state.rarity, ItemRarity::Magic | ItemRarity::Rare) {
                return ActionLegality::illegal("Orb of Annulment requires a Magic or Rare item");
            }
            match omen {
                Some(AnnulOmen::Light) => {
                    if !state.has_desecrated() {
                        return ActionLegality::illegal(
                            "Omen of Light requires a Desecrated modifier on the item",
                        );
                    }
                    ActionLegality::ok()
                }
                Some(AnnulOmen::SinistralAnnulment) => {
                    if state.non_fractured_count(Some(AffixSlot::Prefix)) == 0 {
                        return ActionLegality::illegal(
                            "No non-fractured Prefix to remove with Sinistral Annulment",
                        );
                    }
                    ActionLegality::ok()
                }
                Some(AnnulOmen::DextralAnnulment) => {
                    if state.non_fractured_count(Some(AffixSlot::Suffix)) == 0 {
                        return ActionLegality::illegal(
                            "No non-fractured Suffix to remove with Dextral Annulment",
                        );
                    }
                    ActionLegality::ok()
                }
                None => {
                    if state.non_fractured_count(None) == 0 {
                        return ActionLegality::illegal("No non-fractured modifier to annul");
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
            if tier.is_magic_only() {
                if state.rarity != ItemRarity::Magic {
                    return ActionLegality::illegal(
                        "Lesser, Normal, and Greater Essences only apply to Magic items in PoE 2 1.0",
                    );
                }
                if omens.crystallisation.is_some() {
                    return ActionLegality::illegal(
                        "Sinistral/Dextral Crystallisation only works with Perfect or Corrupted Essences on Rare items",
                    );
                }
                return ActionLegality::ok();
            }
            // Perfect / Corrupted Essence = Rare-only!
            if state.rarity != ItemRarity::Rare {
                return ActionLegality::illegal(
                    "Perfect and Corrupted Essences only apply to Rare items in PoE 2 1.0",
                );
            }
            let has_open_target = match target_slot {
                AffixSlot::Prefix => state.open_prefixes > 0,
                AffixSlot::Suffix => state.open_suffixes > 0,
                _ => true,
            };
            let removable = match omens.crystallisation {
                Some(side) => state.non_fractured_count(Some(side.target_slot())),
                None if !has_open_target => state.non_fractured_count(Some(*target_slot)),
                None => state.non_fractured_count(None),
            };
            if removable == 0 {
                return ActionLegality::illegal(if omens.crystallisation.is_some() {
                    "No removable non-fractured modifier on the Crystallisation side"
                } else {
                    "Target side is full and has no removable non-fractured modifier"
                });
            }
            // Check whether removing from the crystallisation side leaves room for target_slot.
            if let Some(side) = omens.crystallisation {
                let frees_target = side.target_slot() == *target_slot;
                if !frees_target && !has_open_target {
                    return ActionLegality::illegal(
                        "Target side is full and Crystallisation removes from the opposite side",
                    );
                }
            }
            ActionLegality::ok()
        }

        CraftAction::DesecrateApply { bone, omens } => {
            if state.rarity != ItemRarity::Rare {
                return ActionLegality::illegal("Abyssal Bones require a Rare item");
            }
            if state.has_desecrated() {
                return ActionLegality::illegal(
                    "Item already has a Desecrated modifier (max 1 — clear it with Omen of Light + Annul first)",
                );
            }
            if *bone == AbyssalBoneTier::Gnawed && state.ilvl > 64 {
                return ActionLegality::illegal(
                    "Gnawed Abyssal Bones cannot be used on items above iLv 64 (use Preserved or Ancient)",
                );
            }
            let is_full = state.open_prefixes == 0 && state.open_suffixes == 0;
            if is_full {
                let removable = match omens.necromancy {
                    Some(side) => state.non_fractured_count(Some(side.target_slot())),
                    None => state.non_fractured_count(None),
                };
                if removable == 0 {
                    return ActionLegality::illegal(
                        "Full Rare has no non-fractured mod to replace on the targeted side",
                    );
                }
            } else if let Some(side) = omens.necromancy {
                let has_open = match side {
                    SideOmen::Sinistral => state.open_prefixes > 0,
                    SideOmen::Dextral => state.open_suffixes > 0,
                };
                if !has_open {
                    return ActionLegality::illegal(
                        "Targeted Necromancy side has no open affix slot",
                    );
                }
            }
            ActionLegality::ok()
        }

        CraftAction::DesecrateUnveil { .. } => {
            if !state.has_unrevealed_desecrated() {
                return ActionLegality::illegal("Item has no unrevealed Desecrated modifier");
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
                    "Pre-lock warning — finish before locking: {}",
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
pub fn chaos_removal_distribution(
    state: &CraftItemState,
    omens: ChaosOmens,
) -> Vec<(usize, f64)> {
    let side_filter = omens.erasure.map(SideOmen::target_slot);
    if omens.whittling {
        let assess = match side_filter {
            Some(side) => state.whittling_with_erasure_target(side),
            None => state.whittling_target(),
        };
        if assess.target_indices.is_empty() {
            return Vec::new();
        }
        let p = 1.0 / (assess.target_indices.len() as f64);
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
            .filter(|m| m.is_desecrated || m.is_unrevealed_desecrated)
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
            ineligible_reason: Some(
                state
                    .lock_reason()
                    .unwrap_or("Item is locked")
                    .to_string(),
            ),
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
        "Fracture ready: 1 in 3 (33.3%) per normal mod (unrevealed Desecrated counts for 4-mod minimum and cannot be fractured!)".to_string()
    } else {
        format!(
            "Fracture ready: 1 in {} ({:.1}%) per eligible mod",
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
pub fn unveil_3_without_replacement_prob(
    group_weights: &[f64],
    target_indices: &[usize],
) -> f64 {
    let n = group_weights.len();
    if n == 0 || target_indices.is_empty() {
        return 0.0;
    }
    let mut is_target = vec![false; n];
    for &idx in target_indices {
        if idx < n && group_weights[idx] > 0.0 {
            is_target[idx] = true;
        }
    }
    let total_w: f64 = group_weights.iter().copied().filter(|&w| w > 0.0).sum();
    if total_w <= 0.0 {
        return 0.0;
    }
    let non_targets: Vec<f64> = group_weights
        .iter()
        .enumerate()
        .filter(|&(i, &w)| !is_target[i] && w > 0.0)
        .map(|(_, &w)| w)
        .collect();
    let draws = 3usize.min(group_weights.iter().filter(|&&w| w > 0.0).count());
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

    (1.0 - miss_prob).clamp(0.0, 1.0)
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
    let p = p3.clamp(0.0, 1.0);
    1.0 - (1.0 - p) * (1.0 - p)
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
        .filter(|&i| group_weights[i] > 0.0)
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
        ev_without_echoes: ev_without,
        ev_with_echoes: ev_with,
        keep_threshold,
        reroll_prob,
    }
}

/// Exact probability that all `draws` (<= 3) sequential draws without replacement land inside `subset_weights`.
fn prob_all_in_subset(subset_weights: &[f64], total_w: f64, draws: usize) -> f64 {
    let k = subset_weights.len();
    if draws == 0 {
        return 1.0;
    }
    if k < draws || total_w <= 0.0 {
        return 0.0;
    }
    let sub_sum: f64 = subset_weights.iter().sum();
    match draws {
        1 => (sub_sum / total_w).clamp(0.0, 1.0),
        2 => {
            let mut acc = 0.0;
            for &wi in subset_weights {
                let rem1 = total_w - wi;
                if rem1 > 0.0 {
                    acc += (wi / total_w) * ((sub_sum - wi) / rem1);
                }
            }
            acc.clamp(0.0, 1.0)
        }
        _ => {
            // O(k^2) exact formula instead of O(k^3) by pre-summing the 3rd draw `(sub_sum - wi - wj)`!
            let mut acc = 0.0;
            for (i, &wi) in subset_weights.iter().enumerate() {
                let p1 = wi / total_w;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                for (j, &wj) in subset_weights.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    let rem2 = rem1 - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    acc += p1 * (wj / rem1) * ((sub_sum - wi - wj) / rem2);
                }
            }
            acc.clamp(0.0, 1.0)
        }
    }
}
