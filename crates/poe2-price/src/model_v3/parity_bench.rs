//! 500-item `POE2M4` Python↔Rust parity and warm latency benchmark (`run_v4_parity_500_bench`).

use serde_json::Value;

use super::extract_clipboard::evaluate_v3_from_clipboard;
use super::model_v3;

/// Runs the 500-item `POE2M4` Python↔Rust parity and warm latency benchmark against
/// `parity_v4_500.json`. Exposed both via the `validate-v4-parity` CLI subcommand (so
/// `./scripts/check.sh --release` tests the already-compiled release binary with zero extra
/// compilation) and via `cargo test --release -- --ignored v3_parity_500_items_and_latency_bench`.
pub fn run_v4_parity_500_bench(
    path_override: Option<&std::path::Path>,
) -> Result<(), crate::EconomyError> {
    use crate::EconomyError;
    let path = if let Some(p) = path_override {
        p.to_path_buf()
    } else {
        let lab_dir = std::env::var_os("POE2_WAVE7_LAB_DIR")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let cache_base = std::env::var_os("XDG_CACHE_HOME")
                    .filter(|v| !v.is_empty())
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        let home = std::env::var_os("HOME")
                            .map(std::path::PathBuf::from)
                            .unwrap_or_else(|| std::path::PathBuf::from("."));
                        home.join(".cache")
                    });
                cache_base.join("poe2-wave7-lab")
            });
        lab_dir.join("parity_v4_500.json")
    };
    let txt = std::fs::read_to_string(&path).map_err(|source| EconomyError::Io { path, source })?;
    let root: Value = serde_json::from_str(&txt)?;
    let items = root["items"].as_array().ok_or_else(|| {
        EconomyError::InvalidData("parity JSON missing 'items' array".to_string())
    })?;
    if items.is_empty() {
        return Err(EconomyError::InvalidData(
            "parity JSON 'items' array is empty".to_string(),
        ));
    }

    let mut max_diff = 0.0f64;
    let mut max_q10_diff = 0.0f64;
    let mut max_q25_diff = 0.0f64;
    let mut max_q75_diff = 0.0f64;
    let mut max_q90_diff = 0.0f64;
    let mut max_nat_diff = 0.0f64;
    let mut worst_info = String::new();
    let mut sum_diff = 0.0f64;
    let mut n_gt_1e3 = 0usize;
    let mut times_us: Vec<f64> = Vec::with_capacity(items.len());

    // Warm up model OnceLock
    let _ = model_v3().ok_or_else(|| {
        EconomyError::InvalidData("embedded POE2M4 model failed to load".to_string())
    })?;

    for (i, it) in items.iter().enumerate() {
        let clip = it["clipboard"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing clipboard")))?;
        let cat = it["category"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing category")))?;
        let rar = it["rarity"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing rarity")))?;
        let base = it["base_type"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing base_type")))?;
        let lines: Vec<&str> = clip
            .split("--------")
            .next()
            .unwrap_or("")
            .lines()
            .map(str::trim)
            .filter(|l| {
                !l.is_empty() && !l.starts_with("Item Class:") && !l.starts_with("Rarity:")
            })
            .collect();
        let (hdr_name, hdr_base) = if lines.len() >= 2 {
            (lines[0], lines[1])
        } else if lines.len() == 1 {
            (lines[0], "")
        } else {
            ("", base)
        };

        let t0 = std::time::Instant::now();
        let pred = evaluate_v3_from_clipboard(clip, cat, rar, hdr_name, hdr_base).ok_or_else(
            || EconomyError::InvalidData(format!("Item {i} ({cat}/{rar}/{base}) returned None!")),
        )?;
        let dt_us = t0.elapsed().as_secs_f64() * 1e6;
        times_us.push(dt_us);

        let py_q50 = it["q50"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing q50")))?;
        let py_q25 = it["q25"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing q25")))?;
        let py_q75 = it["q75"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing q75")))?;
        let py_nat = it["nat_q50"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing nat_q50")))?;
        if let Some(py_q10) = it["q10"].as_f64() {
            max_q10_diff = max_q10_diff.max((pred.q10_ln - py_q10).abs());
        }
        if let Some(py_q90) = it["q90"].as_f64() {
            max_q90_diff = max_q90_diff.max((pred.q90_ln - py_q90).abs());
        }
        let diff = (pred.q50_ln - py_q50).abs();
        max_q25_diff = max_q25_diff.max((pred.q25_ln - py_q25).abs());
        max_q75_diff = max_q75_diff.max((pred.q75_ln - py_q75).abs());
        max_nat_diff = max_nat_diff.max((pred.nat_q50_ln - py_nat).abs());
        sum_diff += diff;
        if diff > 1e-3 {
            n_gt_1e3 += 1;
            if n_gt_1e3 <= 10 {
                eprintln!(
                    "  DIFF item {i} ({cat} {rar} '{base}' hdr=('{hdr_name}','{hdr_base}')): py={py_q50:.5} rust={:.5} diff={diff:.5}",
                    pred.q50_ln
                );
            }
        }
        if diff > max_diff {
            max_diff = diff;
            worst_info = format!(
                "item {i} ({cat} {rar} '{base}'): py={py_q50:.6} rust={:.6}",
                pred.q50_ln
            );
        }
    }
    times_us.sort_by(|a, b| a.total_cmp(b));
    let p50_us = times_us[times_us.len() / 2];
    let p95_us = times_us[(times_us.len() * 95) / 100];
    let p99_us = times_us[(times_us.len() * 99) / 100];
    let mean_diff = sum_diff / (items.len() as f64);
    eprintln!(
        "V4 POE2M4 PARITY ({} items): mean_diff={:.6} max_q50={:.6} max_q10={:.6} max_q25={:.6} max_q75={:.6} max_q90={:.6} max_nat={:.6} (n>1e-3: {}) worst=[{}] | warm latency p50={:.0}µs p95={:.0}µs p99={:.0}µs",
        items.len(),
        mean_diff,
        max_diff,
        max_q10_diff,
        max_q25_diff,
        max_q75_diff,
        max_q90_diff,
        max_nat_diff,
        n_gt_1e3,
        worst_info,
        p50_us,
        p95_us,
        p99_us
    );
    if !(mean_diff < 1e-4
        && n_gt_1e3 <= 2
        && max_diff < 5e-3
        && max_q25_diff < 5e-3
        && max_q75_diff < 5e-3
        && max_nat_diff < 5e-3
        && max_q10_diff < 1e-2
        && max_q90_diff < 1e-2)
    {
        return Err(EconomyError::InvalidData(format!(
            "Parity mismatch! mean={mean_diff:.6} n>1e-3={n_gt_1e3} q50={max_diff:.6} q10={max_q10_diff:.6} q25={max_q25_diff:.6} q75={max_q75_diff:.6} q90={max_q90_diff:.6} nat={max_nat_diff:.6} ({worst_info})"
        )));
    }
    if p99_us >= 8000.0 {
        return Err(EconomyError::InvalidData(format!(
            "Warm p99 latency exceeded 8ms: {p99_us:.0}µs"
        )));
    }
    Ok(())
}
