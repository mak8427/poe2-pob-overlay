//! 500-item `POE2M6`/`POE2M5`/`POE2M4` Python↔Rust parity and warm latency benchmark
//! (`run_v4_parity_500_bench`).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::extract_clipboard::evaluate_v3_from_clipboard;
use super::model_v3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParityTier {
    V4,
    V5,
    V6,
}

#[derive(Default)]
struct ParityStats {
    max_diff: f64,
    max_q10_diff: f64,
    max_q25_diff: f64,
    max_q75_diff: f64,
    max_q90_diff: f64,
    max_nat_diff: f64,
    worst_info: String,
    sum_diff: f64,
    n_gt_1e3: usize,
}

fn resolve_cache_base() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".cache")
        })
}

fn resolve_parity_fixture_path(path_override: Option<&Path>) -> PathBuf {
    if let Some(p) = path_override {
        return p.to_path_buf();
    }
    let cache_base = resolve_cache_base();
    let v5_dir = std::env::var_os("POE2_V5_LAB_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| cache_base.join("poe2-v5-lab"));
    let w7_dir = std::env::var_os("POE2_WAVE7_LAB_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| cache_base.join("poe2-wave7-lab"));
    for cand in [
        v5_dir.join("parity_v6_500.json"),
        v5_dir.join("parity_v5_500.json"),
        w7_dir.join("parity_v5_500.json"),
        w7_dir.join("parity_v4_500.json"),
    ] {
        if cand.exists() {
            return cand;
        }
    }
    w7_dir.join("parity_v4_500.json")
}

fn detect_parity_tier(path: &Path) -> ParityTier {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if name.contains("v6") {
        ParityTier::V6
    } else if name.contains("v5") {
        ParityTier::V5
    } else {
        ParityTier::V4
    }
}

fn check_parity_thresholds(
    tier: ParityTier,
    stats: &ParityStats,
    mean_diff: f64,
    p50_us: f64,
    p99_us: f64,
) -> Result<(), crate::EconomyError> {
    use crate::EconomyError;
    let parity_ok = match tier {
        ParityTier::V5 => {
            stats.max_diff < 1e-3
                && stats.max_q25_diff < 1e-3
                && stats.max_q75_diff < 1e-3
                && stats.max_q10_diff < 1e-3
                && stats.max_q90_diff < 1e-3
                && stats.max_nat_diff < 1e-3
        }
        // V6 feeds continuous f32 Stage-1 neural semantics (`sem_16`) into 6 Stage-2 GBDTs:
        // a 1-ULP matmul accumulation rounding diff can cross a single Stage-2 tree boundary
        // (~0.001-0.003 log-Ex) on <= 0.6% of items while Stage-1 `nat_q50` stays < 1e-3.
        ParityTier::V6 => {
            mean_diff < 1e-4
                && stats.n_gt_1e3 <= 3
                && stats.max_diff < 5e-3
                && stats.max_q25_diff < 5e-3
                && stats.max_q75_diff < 5e-3
                && stats.max_q10_diff < 5e-3
                && stats.max_q90_diff < 5e-3
                && stats.max_nat_diff < 1e-3
        }
        ParityTier::V4 => {
            mean_diff < 1e-4
                && stats.n_gt_1e3 <= 2
                && stats.max_diff < 5e-3
                && stats.max_q25_diff < 5e-3
                && stats.max_q75_diff < 5e-3
                && stats.max_nat_diff < 5e-3
                && stats.max_q10_diff < 1e-2
                && stats.max_q90_diff < 1e-2
        }
    };
    if !parity_ok {
        return Err(EconomyError::InvalidData(format!(
            "Parity mismatch! mean={mean_diff:.6} n>1e-3={} q50={:.6} q10={:.6} q25={:.6} q75={:.6} q90={:.6} nat={:.6} ({})",
            stats.n_gt_1e3,
            stats.max_diff,
            stats.max_q10_diff,
            stats.max_q25_diff,
            stats.max_q75_diff,
            stats.max_q90_diff,
            stats.max_nat_diff,
            stats.worst_info
        )));
    }
    match tier {
        ParityTier::V6 if p50_us > 2500.0 || p99_us > 4500.0 => {
            Err(EconomyError::InvalidData(format!(
                "Warm v6 latency exceeded budget (p50<=2500µs, p99<=4500µs): p50={p50_us:.0}µs p99={p99_us:.0}µs"
            )))
        }
        ParityTier::V5 if p50_us > 2500.0 || p99_us > 4000.0 => {
            Err(EconomyError::InvalidData(format!(
                "Warm v5 latency exceeded budget (p50<=2500µs, p99<=4000µs): p50={p50_us:.0}µs p99={p99_us:.0}µs"
            )))
        }
        ParityTier::V4 if p99_us >= 8000.0 => Err(EconomyError::InvalidData(format!(
            "Warm p99 latency exceeded 8ms: {p99_us:.0}µs"
        ))),
        _ => Ok(()),
    }
}

fn eval_one_parity_item(
    i: usize,
    it: &Value,
    tier: ParityTier,
    stats: &mut ParityStats,
) -> Result<f64, crate::EconomyError> {
    use crate::EconomyError;
    let clip = it["clipboard"]
        .as_str()
        .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing clipboard")))?;
    let cat = it["category"]
        .as_str()
        .or_else(|| it["cat"].as_str())
        .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing category/cat")))?;
    let rar = it["rarity"]
        .as_str()
        .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing rarity")))?;
    let base = it["base_type"].as_str().unwrap_or("");
    let lines: Vec<&str> = clip
        .split("--------")
        .next()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Item Class:") && !l.starts_with("Rarity:"))
        .collect();
    let (hdr_name, hdr_base) = if lines.len() >= 2 {
        (lines[0], lines[1])
    } else if lines.len() == 1 {
        (lines[0], "")
    } else {
        ("", base)
    };

    let t0 = std::time::Instant::now();
    let pred = evaluate_v3_from_clipboard(clip, cat, rar, hdr_name, hdr_base).ok_or_else(|| {
        EconomyError::InvalidData(format!("Item {i} ({cat}/{rar}/{base}) returned None!"))
    })?;
    let dt_us = t0.elapsed().as_secs_f64() * 1e6;

    let req_f64 = |key: &str| {
        it[key]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing {key}")))
    };
    let py_q50 = req_f64("q50")?;
    let py_q25 = req_f64("q25")?;
    let py_q75 = req_f64("q75")?;
    let py_nat = req_f64("nat_q50")?;
    let py_q10 = if tier == ParityTier::V6 {
        Some(req_f64("q10")?)
    } else {
        it["q10"].as_f64()
    };
    let py_q90 = if tier == ParityTier::V6 {
        Some(req_f64("q90")?)
    } else {
        it["q90"].as_f64()
    };
    if let Some(v) = py_q10 {
        stats.max_q10_diff = stats.max_q10_diff.max((pred.q10_ln - v).abs());
    }
    if let Some(v) = py_q90 {
        stats.max_q90_diff = stats.max_q90_diff.max((pred.q90_ln - v).abs());
    }
    let diff = (pred.q50_ln - py_q50).abs();
    stats.max_q25_diff = stats.max_q25_diff.max((pred.q25_ln - py_q25).abs());
    stats.max_q75_diff = stats.max_q75_diff.max((pred.q75_ln - py_q75).abs());
    stats.max_nat_diff = stats.max_nat_diff.max((pred.nat_q50_ln - py_nat).abs());
    stats.sum_diff += diff;
    if diff > 1e-3 {
        stats.n_gt_1e3 += 1;
        if stats.n_gt_1e3 <= 10 {
            eprintln!(
                "  DIFF item {i} ({cat} {rar} '{base}' hdr=('{hdr_name}','{hdr_base}')): py={py_q50:.5} rust={:.5} diff={diff:.5}",
                pred.q50_ln
            );
        }
    }
    if diff > stats.max_diff {
        stats.max_diff = diff;
        stats.worst_info = format!(
            "item {i} ({cat} {rar} '{base}'): py={py_q50:.6} rust={:.6}",
            pred.q50_ln
        );
    }
    Ok(dt_us)
}

/// Runs the 500-item `POE2M6`/`POE2M5`/`POE2M4` Python↔Rust parity and warm latency benchmark.
/// Checks `poe2-v5-lab/parity_v6_500.json`, then `parity_v5_500.json`, then `parity_v4_500.json`.
/// Exposed via `validate-v4-parity` and ignored cargo test.
pub fn run_v4_parity_500_bench(path_override: Option<&Path>) -> Result<(), crate::EconomyError> {
    use crate::EconomyError;
    let path = resolve_parity_fixture_path(path_override);
    let tier = detect_parity_tier(&path);
    let txt = std::fs::read_to_string(&path).map_err(|source| EconomyError::Io { path, source })?;
    let root: Value = serde_json::from_str(&txt)?;
    let items = root
        .as_array()
        .or_else(|| root["items"].as_array())
        .ok_or_else(|| {
            EconomyError::InvalidData(
                "parity JSON must be an array or object with 'items'".to_string(),
            )
        })?;
    if items.is_empty() {
        return Err(EconomyError::InvalidData(
            "parity JSON 'items' array is empty".to_string(),
        ));
    }

    let _ = model_v3().ok_or_else(|| {
        EconomyError::InvalidData("embedded POE2M model failed to load".to_string())
    })?;

    let mut stats = ParityStats::default();
    let mut times_us: Vec<f64> = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        times_us.push(eval_one_parity_item(i, it, tier, &mut stats)?);
    }

    times_us.sort_by(|a, b| a.total_cmp(b));
    let p50_us = times_us[times_us.len() / 2];
    let p95_us = times_us[(times_us.len() * 95) / 100];
    let p99_us = times_us[(times_us.len() * 99) / 100];
    let mean_diff = stats.sum_diff / (items.len() as f64);
    let label = match tier {
        ParityTier::V6 => "V6 POE2M6",
        ParityTier::V5 => "V5 POE2M5",
        ParityTier::V4 => "V4 POE2M4",
    };
    eprintln!(
        "{label} PARITY ({} items): mean_diff={:.6} max_q50={:.6} max_q10={:.6} max_q25={:.6} max_q75={:.6} max_q90={:.6} max_nat={:.6} (n>1e-3: {}) worst=[{}] | warm latency p50={:.0}µs p95={:.0}µs p99={:.0}µs",
        items.len(),
        mean_diff,
        stats.max_diff,
        stats.max_q10_diff,
        stats.max_q25_diff,
        stats.max_q75_diff,
        stats.max_q90_diff,
        stats.max_nat_diff,
        stats.n_gt_1e3,
        stats.worst_info,
        p50_us,
        p95_us,
        p99_us
    );
    check_parity_thresholds(tier, &stats, mean_diff, p50_us, p99_us)
}
