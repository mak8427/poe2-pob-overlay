//! Pure price, duration, and offline/rate-limit formatting helpers shared across
//! pricing, crafting, daemon, and GTK4 UI crates.

use crate::types::{PriceEstimate, PriceSource};

/// Format an Exalt-denominated market value cleanly (e.g. `18 Ex`, `3.5 Ex`, `0.25 Ex`, `2.4 Div`, `120 Div`).
/// Switches to Divines when `divine_ex_rate > 0` and `ex >= divine_ex_rate`.
pub fn format_price_ex(ex: f64, divine_ex_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 {
        return "0 Ex".to_string();
    }
    if divine_ex_rate.is_finite() && divine_ex_rate > 0.0 && ex >= divine_ex_rate {
        let divs = ex / divine_ex_rate;
        return if divs >= 100.0 || (divs - divs.round()).abs() < 0.05 {
            format!("{:.0} Div", divs.round())
        } else {
            format!("{divs:.1} Div")
        };
    }
    if ex < 0.01 {
        "<0.01 Ex".to_string()
    } else if ex < 1.0 {
        if (ex * 10.0 - (ex * 10.0).round()).abs() < 0.05 {
            format!("{ex:.1} Ex")
        } else {
            format!("{ex:.2} Ex")
        }
    } else if ex < 10.0 {
        if (ex - ex.round()).abs() < 0.05 {
            format!("{:.0} Ex", ex.round())
        } else {
            format!("{ex:.1} Ex")
        }
    } else if ex >= 10_000.0 {
        format!("{:.1}k Ex", ex / 1000.0)
    } else {
        format!("{:.0} Ex", ex.round())
    }
}

/// Secondary currency conversion string paired with [`format_price_ex`]
/// (e.g. `0.06 Div` when primary is Exalts, or `715 Ex` when primary is Divines).
pub fn format_price_alt(ex: f64, divine_ex_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 || !divine_ex_rate.is_finite() || divine_ex_rate <= 0.0 {
        return String::new();
    }
    if ex >= divine_ex_rate {
        if ex >= 10_000.0 {
            format!("{:.1}k Ex", ex / 1000.0)
        } else {
            format!("{:.0} Ex", ex.round())
        }
    } else {
        let divs = ex / divine_ex_rate;
        if divs >= 0.01 {
            format!("{divs:.2} Div")
        } else {
            "<0.01 Div".to_string()
        }
    }
}

/// Returns true when quick-sell (Q25) and patient (Q75) prices differ meaningfully enough
/// to display a range alongside the fair value.
pub fn has_price_spread(
    quick_ex: f64,
    fair_ex: f64,
    patient_ex: f64,
    divine_ex_rate: f64,
) -> bool {
    if !quick_ex.is_finite()
        || !fair_ex.is_finite()
        || !patient_ex.is_finite()
        || quick_ex <= 0.0
        || patient_ex <= quick_ex
    {
        return false;
    }
    let rel_spread = (patient_ex - quick_ex) / fair_ex.max(1.0);
    rel_spread >= 0.15
        && format_price_ex(quick_ex, divine_ex_rate) != format_price_ex(patient_ex, divine_ex_rate)
}

/// Format a compact Q25–Q75 price range (e.g. `12–28 Ex`, `1.8–3.2 Div`, or `240 Ex–1.2 Div`).
pub fn format_price_range(quick_ex: f64, patient_ex: f64, divine_ex_rate: f64) -> String {
    let lo = format_price_ex(quick_ex, divine_ex_rate);
    let hi = format_price_ex(patient_ex, divine_ex_rate);
    if lo == hi {
        return lo;
    }
    if let (Some(lo_num), Some(_)) = (lo.strip_suffix(" Ex"), hi.strip_suffix(" Ex")) {
        format!("{lo_num}–{hi}")
    } else if let (Some(lo_num), Some(_)) = (lo.strip_suffix(" Div"), hi.strip_suffix(" Div")) {
        format!("{lo_num}–{hi}")
    } else {
        format!("{lo}–{hi}")
    }
}

pub fn format_age_hours(age_hours: f64) -> String {
    if !age_hours.is_finite() || age_hours < 0.0 {
        return String::new();
    }
    if age_hours < 1.0 {
        let mins = (age_hours * 60.0).round().max(1.0) as u64;
        format!("{mins}m")
    } else if age_hours < 48.0 {
        format!("{}h", age_hours.round().max(1.0) as u64)
    } else {
        format!("{}d", (age_hours / 24.0).round().max(1.0) as u64)
    }
}

/// Human-friendly expected sell-wait duration (`<1h`, `~6h`, `~5d`, `30d+`).
pub fn format_wait_hours(hours: f64) -> String {
    if !hours.is_finite() || hours <= 0.0 {
        return String::new();
    }
    if hours < 1.0 {
        "<1h".to_string()
    } else if hours < 48.0 {
        format!("~{}h", hours.round().max(1.0) as u64)
    } else if hours <= 720.0 {
        format!("~{}d", (hours / 24.0).round().max(1.0) as u64)
    } else {
        "30d+".to_string()
    }
}

/// Human-friendly short countdown formatter (`45s`, `1m 30s`, `10m`).
pub fn format_wait_short(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

/// True when this price estimate comes from the `<1 ms` embedded offline pricing model
/// (either while live Trade2 comps are still loading or as an offline fallback).
pub fn is_offline_estimate(p: &PriceEstimate) -> bool {
    p.ok && p.source == PriceSource::OfflineModel
}

/// True when the live GGG Trade2 query was rate-limited (HTTP 429 or local burst guard),
/// even if an offline fallback estimate is attached.
pub fn is_rate_limited_price(p: &PriceEstimate) -> bool {
    !p.loading
        && p.error.as_deref().is_some_and(|e| {
            let low = e.to_ascii_lowercase();
            low.contains("rate-limit") || low.contains("rate limit") || low.contains("429")
        })
}
