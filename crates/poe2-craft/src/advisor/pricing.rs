//! Currency pricing, wallet budget checks, cost formatting, and recommendation assembly.

use super::NextMoveRecommendation;
use super::prepared::{PreparedMod, format_targets_note_prepared, single_roll_stats_mixed_slots};
use crate::data::AffixSlot;
use crate::wallet::{WalletState, WalletValuationMode};
use crate::weights::ProbabilityEstimate;
use poe2_core::text::clamp_prob;
use poe2_price::economy::EconomySnapshot;

#[allow(clippy::too_many_arguments)]
pub(super) fn score_single_roll_mixed_slots_str(
    action_label: &str,
    mats: &[(&str, u32)],
    filtered: &[&PreparedMod<'_>],
    allowed_slots: &[AffixSlot],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    risk_note: String,
) -> Option<NextMoveRecommendation> {
    if filtered.is_empty() {
        return None;
    }
    let (prob, exp_val, _) = single_roll_stats_mixed_slots(filtered, allowed_slots);
    if !prob.mid.is_finite() || prob.mid <= 0.0 {
        return None;
    }
    let gain_note = format_targets_note_prepared(filtered);

    build_recommendation_str(
        action_label.to_string(),
        prob,
        mats,
        exp_val,
        gain_note,
        risk_note,
        wallet,
        economy,
        div_rate,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_recommendation(
    action_label: String,
    prob: ProbabilityEstimate,
    mats: &[(String, u32)],
    net_build_value: f64,
    gain_note: String,
    risk_note: String,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
) -> Option<NextMoveRecommendation> {
    let mut borrowed: [(&str, u32); 8] = [("", 0); 8];
    if mats.len() <= borrowed.len() {
        for (i, (n, q)) in mats.iter().enumerate() {
            borrowed[i] = (n.as_str(), *q);
        }
        return build_recommendation_str(
            action_label,
            prob,
            &borrowed[..mats.len()],
            net_build_value,
            gain_note,
            risk_note,
            wallet,
            economy,
            div_rate,
        );
    }
    let refs: Vec<(&str, u32)> = mats.iter().map(|(n, q)| (n.as_str(), *q)).collect();
    build_recommendation_str(
        action_label,
        prob,
        &refs,
        net_build_value,
        gain_note,
        risk_note,
        wallet,
        economy,
        div_rate,
    )
}

/// Zero-alloc stack canonicalizer matching `wallet::canonicalize_currency_name`.
#[inline]
fn with_canon_currency_name<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    let trimmed = name.trim();
    if trimmed.is_ascii() && trimmed.len() <= 128 {
        let mut buf = [0u8; 128];
        let mut len = 0usize;
        let mut prev_space = false;
        for &b in trimmed.as_bytes() {
            if b.is_ascii_whitespace() {
                if !prev_space && len > 0 {
                    buf[len] = b' ';
                    len += 1;
                    prev_space = true;
                }
            } else {
                prev_space = false;
                buf[len] = b.to_ascii_lowercase();
                len += 1;
            }
        }
        if len > 0 && buf[len - 1] == b' ' {
            len -= 1;
        }
        let s = std::str::from_utf8(&buf[..len]).unwrap_or(trimmed);
        return f(s);
    }
    let owned = crate::wallet::canonicalize_currency_name(name);
    f(&owned)
}

pub(super) fn mats_permitted_by_wallet(
    mats: &[(&str, u32)],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
) -> bool {
    let mut owned_all = true;
    let mut effective_cost = 0.0f64;
    for &(name, qty) in mats {
        if qty == 0 {
            continue;
        }
        let (unit_ex, have) = with_canon_currency_name(name, |canon| {
            let (px, _) = price_canon_material_ex(canon, economy);
            let stock = wallet.owned.get(canon).copied().unwrap_or(0);
            (px, stock)
        });
        if have < qty {
            owned_all = false;
        }
        if unit_ex.is_finite() && unit_ex > 0.0 {
            let paid_units = match wallet.valuation {
                WalletValuationMode::OpportunityCost => qty,
                WalletValuationMode::OwnedFree => qty.saturating_sub(have.min(qty)),
            };
            effective_cost += (paid_units as f64) * unit_ex;
        }
    }
    effective_cost.is_finite() && wallet.permits_action(owned_all, effective_cost)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_recommendation_str(
    action_label: String,
    prob: ProbabilityEstimate,
    mats: &[(&str, u32)],
    net_build_value: f64,
    gain_note: String,
    risk_note: String,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
) -> Option<NextMoveRecommendation> {
    let mid = clamp_prob(prob.mid);
    if mid <= 0.0 || !net_build_value.is_finite() || net_build_value <= 0.0 {
        return None;
    }

    let mut owned_all = true;
    let mut all_live = economy.is_some();
    let mut effective_cost = 0.0f64;

    for &(name, qty) in mats {
        if qty == 0 {
            continue;
        }
        let (unit_ex, is_live, have) = with_canon_currency_name(name, |canon| {
            let (px, live) = price_canon_material_ex(canon, economy);
            let stock = wallet.owned.get(canon).copied().unwrap_or(0);
            (px, live, stock)
        });
        all_live &= is_live;
        if have < qty {
            owned_all = false;
        }
        if unit_ex.is_finite() && unit_ex > 0.0 {
            let paid_units = match wallet.valuation {
                WalletValuationMode::OpportunityCost => qty,
                WalletValuationMode::OwnedFree => qty.saturating_sub(have.min(qty)),
            };
            effective_cost += (paid_units as f64) * unit_ex;
        }
    }

    if !effective_cost.is_finite() || !wallet.permits_action(owned_all, effective_cost) {
        return None;
    }

    let cost_denom = effective_cost.max(0.25);
    let ev_score = (net_build_value / cost_denom) * 100.0;
    if !ev_score.is_finite() || ev_score <= 0.0 {
        return None;
    }

    let mut missing_mats = Vec::new();
    if !owned_all {
        for &(name, qty) in mats {
            if qty == 0 {
                continue;
            }
            let have = with_canon_currency_name(name, |canon| {
                wallet.owned.get(canon).copied().unwrap_or(0)
            });
            if have < qty {
                let short = qty - have;
                if short > 1 {
                    missing_mats.push(format!("{short}x {name}"));
                } else {
                    missing_mats.push(name.to_string());
                }
            }
        }
        missing_mats.sort();
    }

    let clean_prob = ProbabilityEstimate {
        mid,
        low: clamp_prob(prob.low).min(mid),
        high: clamp_prob(prob.high).max(mid),
        provenance: prob.provenance,
    };
    let cost_label = format_cost_label(effective_cost, div_rate, owned_all, all_live);

    Some(NextMoveRecommendation {
        action_label,
        hit_prob_mid: clean_prob.mid,
        hit_prob_low: clean_prob.low,
        hit_prob_high: clean_prob.high,
        hit_label: clean_prob.format_label(),
        provenance: clean_prob.provenance,
        cost_ex: effective_cost,
        cost_label,
        owned_all,
        missing_mats,
        gain_note,
        risk_note,
        ev_score,
    })
}

#[inline]
pub(crate) fn price_canon_material_ex(
    canon: &str,
    economy: Option<&EconomySnapshot>,
) -> (f64, bool) {
    if let Some(eco) = economy {
        if let Some(entry) = eco.exchange_items.get(canon)
            && entry.price_ex.is_finite()
            && entry.price_ex > 0.0
        {
            return (entry.price_ex, true);
        }
        if let Some(rate_key) = currency_rate_alias(canon)
            && let Some(&px) = eco.rates_in_ex.get(rate_key)
            && px.is_finite()
            && px > 0.0
        {
            return (px, true);
        }
    }
    (offline_default_price_ex(canon), false)
}

/// Looks up a currency/omen/essence/bone price in Exalts from live `EconomySnapshot`,
/// falling back cleanly to realistic PoE 2 1.0 priors when offline.
pub fn price_material_ex(display_name: &str, economy: Option<&EconomySnapshot>) -> (f64, bool) {
    with_canon_currency_name(display_name, |canon| {
        price_canon_material_ex(canon, economy)
    })
}

fn currency_rate_alias(canon: &str) -> Option<&'static str> {
    match canon {
        "exalted orb" => Some("exalted"),
        "greater exalted orb" => Some("greater-exalted-orb"),
        "perfect exalted orb" => Some("perfect-exalted-orb"),
        "divine orb" => Some("divine"),
        "chaos orb" => Some("chaos"),
        "greater chaos orb" => Some("greater-chaos-orb"),
        "perfect chaos orb" => Some("perfect-chaos-orb"),
        "orb of alchemy" => Some("alch"),
        "orb of augmentation" => Some("aug"),
        "greater orb of augmentation" => Some("greater-orb-of-augmentation"),
        "perfect orb of augmentation" => Some("perfect-orb-of-augmentation"),
        "orb of transmutation" => Some("transmute"),
        "greater orb of transmutation" => Some("greater-orb-of-transmutation"),
        "perfect orb of transmutation" => Some("perfect-orb-of-transmutation"),
        "regal orb" => Some("regal"),
        "greater regal orb" => Some("greater-regal-orb"),
        "perfect regal orb" => Some("perfect-regal-orb"),
        "orb of annulment" => Some("annul"),
        "fracturing orb" => Some("fracturing-orb"),
        _ => None,
    }
}

fn offline_default_price_ex(canon: &str) -> f64 {
    match canon {
        "exalted orb" => 1.0,
        "greater exalted orb" => 7.0,
        "perfect exalted orb" => 650.0,
        "orb of augmentation" => 0.25,
        "greater orb of augmentation" => 0.5,
        "perfect orb of augmentation" => 55.0,
        "orb of transmutation" => 0.25,
        "greater orb of transmutation" => 0.5,
        "perfect orb of transmutation" => 20.0,
        "regal orb" => 1.0,
        "greater regal orb" => 2.5,
        "perfect regal orb" => 22.0,
        "orb of alchemy" => 1.25,
        "chaos orb" => 12.0,
        "greater chaos orb" => 36.0,
        "perfect chaos orb" => 750.0,
        "orb of annulment" => 125.0,
        "fracturing orb" => 750.0,
        "divine orb" => 100.0,
        "omen of sinistral exaltation" => 15.0,
        "omen of dextral exaltation" => 10.0,
        "omen of greater exaltation" => 5.0,
        "omen of catalysing exaltation" => 22.0,
        "omen of light" => 120.0,
        "omen of sinistral annulment" => 45.0,
        "omen of dextral annulment" => 45.0,
        "omen of whittling" => 1200.0,
        "omen of sinistral erasure" => 1800.0,
        "omen of dextral erasure" => 1400.0,
        "omen of sinistral crystallisation" => 65.0,
        "omen of dextral crystallisation" => 80.0,
        "omen of sinistral necromancy" => 100.0,
        "omen of dextral necromancy" => 65.0,
        "omen of abyssal echoes" => 700.0,
        "omen of the liege" => 120.0,
        "omen of the sovereign" => 120.0,
        "omen of the blackblooded" => 120.0,
        "omen of homogenising exaltation" => 250.0,
        "omen of homogenising coronation" => 250.0,
        "preserved jawbone" => 3.0,
        "preserved rib" => 8.0,
        "preserved collarbone" => 55.0,
        "preserved cranium" => 18.0,
        "ancient jawbone" => 1800.0,
        "ancient rib" => 650.0,
        "ancient collarbone" => 740.0,
        "gnawed jawbone" => 6.0,
        "gnawed rib" => 5.5,
        "gnawed collarbone" => 11.0,
        "armourer's scrap" => 0.08,
        "blacksmith's whetstone" => 0.08,
        "arcanist's etcher" => 0.15,
        "artificer's orb" => 0.20,
        "essence of horror"
        | "essence of hysteria"
        | "essence of insanity"
        | "essence of delirium"
        | "essence of the abyss"
        | "essence of breach" => 220.0,
        other if other.starts_with("perfect essence of ") => 60.0,
        other if other.starts_with("greater essence of ") => 10.0,
        other if other.starts_with("lesser essence of ") => 1.0,
        other if other.contains("essence of ") => 4.0,
        _ => 10.0,
    }
}

pub(crate) fn format_cost_label(
    cost_ex: f64,
    div_rate: f64,
    owned_all: bool,
    is_live: bool,
) -> String {
    if cost_ex <= 0.005 {
        return if owned_all {
            "0 Ex (Owned)".to_string()
        } else {
            "0 Ex".to_string()
        };
    }
    let prefix = if is_live { "" } else { "~" };
    if cost_ex >= div_rate * 0.95 {
        format!("{prefix}{:.1} Div", cost_ex / div_rate)
    } else if cost_ex >= 10.0 {
        format!("{prefix}{:.0} Ex", cost_ex.round())
    } else if cost_ex >= 0.95 {
        if (cost_ex - cost_ex.round()).abs() <= 0.050_001 {
            format!("{prefix}{:.0} Ex", cost_ex.round())
        } else {
            format!("{prefix}{cost_ex:.1} Ex")
        }
    } else {
        let s = format!("{cost_ex:.2}");
        let trimmed = s.strip_suffix('0').unwrap_or(&s);
        format!("{prefix}{trimmed} Ex")
    }
}
