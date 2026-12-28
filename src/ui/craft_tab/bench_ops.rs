use super::state::VirtualBenchOmens;
use crate::craft::{
    AbyssalBoneTier, AffixSlot, CraftItemState, CraftPlanAction, CraftPool, CraftSimError,
    ItemRarity, VirtualBenchState, WeightTable, WhittlingAssessment, evaluate_fracturing_orb,
    solver_price_material_ex,
};
use crate::price::economy::EconomySnapshot;

#[derive(Debug, Clone, Copy)]
pub(super) enum BenchOrbButton {
    Exalt,
    GreaterExalt,
    PerfectExalt,
    Chaos,
    GreaterChaos,
    Annul,
    Fracture,
    Alchemy,
    Regal,
    Transmute,
    Augment,
    AbyssalBone,
}

pub(super) fn resolve_bench_orb_action(
    orb: BenchOrbButton,
    omens: VirtualBenchOmens,
    item: &CraftItemState,
) -> (CraftPlanAction, &'static str, &'static str) {
    let side = if omens.sinistral {
        Some(AffixSlot::Prefix)
    } else if omens.dextral {
        Some(AffixSlot::Suffix)
    } else {
        None
    };
    match orb {
        BenchOrbButton::Exalt => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::ExaltSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::ExaltDextral,
                _ => CraftPlanAction::Exalt,
            };
            let det = if omens.greater_ex {
                "Adds 2 random modifiers to a Rare via Omen of Greater Exaltation (combines with Sinistral/Dextral)."
            } else {
                "Adds 1 random modifier to a Rare item (combines with Sinistral/Dextral/2× Exalt omens)."
            };
            (act, "Exalt", det)
        }
        BenchOrbButton::GreaterExalt => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::ExaltGreaterSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::ExaltGreaterDextral,
                _ => CraftPlanAction::GreaterExalt,
            };
            let det = if omens.greater_ex {
                "Adds 2 modifiers with minimum mod iLv 35 floor via Omen of Greater Exaltation (combines with Sinistral/Dextral)."
            } else {
                "Adds 1 modifier with minimum mod iLv 35 floor (combines with Sinistral/Dextral/2× Exalt)."
            };
            (act, "Greater Ex", det)
        }
        BenchOrbButton::PerfectExalt => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::ExaltPerfectSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::ExaltPerfectDextral,
                _ => CraftPlanAction::PerfectExalt,
            };
            let det = if omens.greater_ex {
                "Adds 2 modifiers with minimum mod iLv 50 floor via Omen of Greater Exaltation (combines with Sinistral/Dextral)."
            } else {
                "Adds 1 modifier with minimum mod iLv 50 floor (combines with Sinistral/Dextral/2× Exalt)."
            };
            (act, "Perfect Ex", det)
        }
        BenchOrbButton::Chaos => {
            let act = if omens.whittling {
                match side {
                    Some(AffixSlot::Prefix) => CraftPlanAction::WhittleSinistralErasure,
                    Some(AffixSlot::Suffix) => CraftPlanAction::WhittleDextralErasure,
                    _ => CraftPlanAction::WhittleChaos,
                }
            } else {
                CraftPlanAction::Chaos
            };
            (
                act,
                "Chaos",
                "Replaces 1 non-fractured modifier on a Rare (toggle Whittling + Sinistral/Dextral to target lowest iLv).",
            )
        }
        BenchOrbButton::GreaterChaos => (
            CraftPlanAction::GreaterChaos,
            "Greater Chaos",
            "Replaces 1 random non-fractured modifier with a minimum mod iLv 35 replacement.",
        ),
        BenchOrbButton::Annul => {
            let act = match side {
                Some(AffixSlot::Prefix) => CraftPlanAction::AnnulSinistral,
                Some(AffixSlot::Suffix) => CraftPlanAction::AnnulDextral,
                _ => CraftPlanAction::Annul,
            };
            (
                act,
                "Annul",
                "Removes 1 non-fractured modifier on Magic or Rare (toggle Sinistral or Dextral to target Prefix or Suffix only).",
            )
        }
        BenchOrbButton::Fracture => (
            CraftPlanAction::FractureOrb,
            "Fracture",
            "Locks 1 random eligible explicit modifier permanently (requires 4+ mods; 1/3 odds with unrevealed Desecrated mod).",
        ),
        BenchOrbButton::Alchemy => (
            CraftPlanAction::Alchemy,
            "Alchemy",
            "Upgrades a Normal base into a 4-mod Rare.",
        ),
        BenchOrbButton::Regal => (
            CraftPlanAction::Regal,
            "Regal",
            "Upgrades a Magic item to Rare and adds 1 modifier.",
        ),
        BenchOrbButton::Transmute => (
            CraftPlanAction::Transmute,
            "Transmute",
            "Upgrades a Normal base to a 1-mod Magic item.",
        ),
        BenchOrbButton::Augment => (
            CraftPlanAction::Augment,
            "Augment",
            "Adds a second modifier to a 1-mod Magic item.",
        ),
        BenchOrbButton::AbyssalBone => {
            if item.has_unrevealed_desecrated() {
                (
                    CraftPlanAction::DesecrateUnveil {
                        bone_tier: AbyssalBoneTier::Preserved,
                        echoes: omens.abyssal_echoes,
                    },
                    "Unveil Bone",
                    "Unveils the staged Desecrated modifier at the Well of Souls (uses Abyssal Echoes if toggled).",
                )
            } else {
                (
                    CraftPlanAction::DesecrateBone {
                        bone_tier: AbyssalBoneTier::Preserved,
                        necro: side,
                        echoes: omens.abyssal_echoes,
                    },
                    "Abyssal Bone",
                    "Applies a Preserved Abyssal Bone and unveils at the Well of Souls (toggle Sinistral/Dextral/Echoes).",
                )
            }
        }
    }
}

fn is_exalt_orb_button(orb: BenchOrbButton) -> bool {
    matches!(
        orb,
        BenchOrbButton::Exalt | BenchOrbButton::GreaterExalt | BenchOrbButton::PerfectExalt
    )
}

pub(super) fn bench_orb_display_cost_ex(
    orb: BenchOrbButton,
    omens: VirtualBenchOmens,
    item: &CraftItemState,
    pool_opt: Option<&CraftPool>,
    econ_opt: Option<&EconomySnapshot>,
) -> f64 {
    let (action, _, _) = resolve_bench_orb_action(orb, omens, item);
    let base = crate::craft::action_cost_ex(
        &action,
        &item.item_type,
        pool_opt,
        None,
        econ_opt,
        5.0,
        false,
    );
    if omens.greater_ex && is_exalt_orb_button(orb) {
        let (omen_ex, _) = solver_price_material_ex("Omen of Greater Exaltation", econ_opt);
        base + omen_ex
    } else {
        base
    }
}

/// Executes a Virtual Bench orb click, simulating true 2-mod **Omen of Greater Exaltation**
/// (single undo snapshot, single log entry, 1 orb + 1 Omen cost) when `omens.greater_ex` is active.
pub(super) fn apply_bench_orb_with_omens(
    bench: &mut VirtualBenchState,
    orb: BenchOrbButton,
    omens: VirtualBenchOmens,
    pool: &CraftPool,
    weights: &WeightTable,
    econ: Option<&EconomySnapshot>,
) -> Result<String, CraftSimError> {
    let (action, _, _) = resolve_bench_orb_action(orb, omens, &bench.item);
    if !omens.greater_ex || !is_exalt_orb_button(orb) {
        return bench
            .apply_action(&action, pool, weights, econ)
            .map(|r| r.summary);
    }

    let pre_spent = bench.total_spent_ex;
    let res1 = bench.apply_action(&action, pool, weights, econ)?;
    let (omen_ex, _) = solver_price_material_ex("Omen of Greater Exaltation", econ);
    let step_cost = res1.cost_ex + omen_ex;
    let combined_label = format!("{} + Greater Exaltation", res1.action_label);

    let has_second_slot = if omens.sinistral {
        bench.item.open_prefixes > 0
    } else if omens.dextral {
        bench.item.open_suffixes > 0
    } else {
        bench.item.open_prefixes > 0 || bench.item.open_suffixes > 0
    };

    if has_second_slot && let Ok(res2) = bench.apply_action(&action, pool, weights, econ) {
        // Merge the 2nd undo snapshot & log entry so Undo reverts both mods cleanly in 1 click.
        let _ = bench.undo_stack.pop();
        let _ = bench.step_log.pop();
        bench.next_step_num = bench.next_step_num.saturating_sub(1);
        bench.total_spent_ex = pre_spent + step_cost;

        let mut all_added = res1.added_mods;
        all_added.extend(res2.added_mods);
        let summary = format!(
            "Added 2 mods (Greater Exaltation): {}",
            all_added.join(" & ")
        );
        if let Some(entry) = bench.step_log.last_mut() {
            entry.action_label = combined_label;
            entry.cost_ex = step_cost;
            entry.added_mods = all_added;
            entry.summary = summary.clone();
        }
        return Ok(summary);
    }

    bench.total_spent_ex = pre_spent + step_cost;
    let suffix = if has_second_slot {
        " (no 2nd eligible mod)"
    } else {
        " (only 1 open slot; 2nd mod skipped)"
    };
    let summary = format!("{}{suffix}", res1.summary);
    if let Some(entry) = bench.step_log.last_mut() {
        entry.action_label = combined_label;
        entry.cost_ex = step_cost;
        entry.summary = summary.clone();
    }
    Ok(summary)
}

pub(super) fn bench_orb_family_class(orb: BenchOrbButton) -> Option<&'static str> {
    match orb {
        BenchOrbButton::Annul | BenchOrbButton::Chaos | BenchOrbButton::GreaterChaos => {
            Some("orb-danger")
        }
        BenchOrbButton::Fracture | BenchOrbButton::PerfectExalt => Some("orb-premium"),
        BenchOrbButton::AbyssalBone => Some("orb-abyssal"),
        _ => None,
    }
}

pub(super) fn bench_orb_is_ineligible(orb: BenchOrbButton, item: &CraftItemState) -> bool {
    if !item.is_craftable() {
        return true;
    }
    let magic_only_base = item.item_type.eq_ignore_ascii_case("Flask")
        || item.item_type.eq_ignore_ascii_case("Charm");
    match orb {
        BenchOrbButton::Transmute => item.rarity != ItemRarity::Normal,
        BenchOrbButton::Alchemy => magic_only_base || item.rarity != ItemRarity::Normal,
        BenchOrbButton::Augment => {
            item.rarity != ItemRarity::Magic || (item.open_prefixes == 0 && item.open_suffixes == 0)
        }
        BenchOrbButton::Regal => magic_only_base || item.rarity != ItemRarity::Magic,
        BenchOrbButton::Exalt | BenchOrbButton::GreaterExalt | BenchOrbButton::PerfectExalt => {
            item.rarity != ItemRarity::Rare || (item.open_prefixes == 0 && item.open_suffixes == 0)
        }
        BenchOrbButton::Chaos | BenchOrbButton::GreaterChaos => {
            item.rarity != ItemRarity::Rare || !item.explicit_mods.iter().any(|m| !m.is_fractured)
        }
        BenchOrbButton::Annul => {
            !matches!(item.rarity, ItemRarity::Magic | ItemRarity::Rare)
                || !item.explicit_mods.iter().any(|m| !m.is_fractured)
        }
        BenchOrbButton::Fracture => !evaluate_fracturing_orb(item).eligible,
        BenchOrbButton::AbyssalBone => {
            if item.has_unrevealed_desecrated() {
                false
            } else {
                item.rarity != ItemRarity::Rare
                    || item.has_desecrated()
                    || CraftPlanAction::bone_noun_for_type(&item.item_type).is_none()
            }
        }
    }
}

pub(super) fn format_bench_live_footer(
    item: &CraftItemState,
    sim_whittle: &WhittlingAssessment,
) -> String {
    let wh_short = if !item.is_craftable() {
        item.lock_reason().unwrap_or("Locked").to_string()
    } else if item.rarity != ItemRarity::Rare {
        "Needs Rare".to_string()
    } else if sim_whittle.blocked_by_unrevealed_desecrated {
        "Desynced".to_string()
    } else {
        sim_whittle
            .target_ilvl
            .map(|l| format!("iLv {l}"))
            .unwrap_or_else(|| "–".to_string())
    };
    let sim_frac = evaluate_fracturing_orb(item);
    let fr_short = if sim_frac.eligible && !sim_frac.fracturable_mod_indices.is_empty() {
        format!(
            "1/{} ({:.0}%)",
            sim_frac.fracturable_mod_indices.len(),
            sim_frac.per_mod_probability * 100.0
        )
    } else {
        let reason = sim_frac
            .ineligible_reason
            .as_deref()
            .unwrap_or(&sim_frac.summary);
        let low = reason.to_ascii_lowercase();
        if low.contains("already has a fractured") {
            "Already fractured".to_string()
        } else if low.contains("requires a rare") {
            "Needs Rare".to_string()
        } else if low.contains("at least 4") {
            format!("Need 4+ mods ({}/4)", sim_frac.total_explicit_mods)
        } else if low.contains("hybrid") {
            "Alt+Ctrl+C needed".to_string()
        } else {
            reason
                .split('(')
                .next()
                .unwrap_or("Not eligible")
                .trim()
                .to_string()
        }
    };
    format!("Live Whittle: {wh_short}  ·  Fracture: {fr_short}")
}
