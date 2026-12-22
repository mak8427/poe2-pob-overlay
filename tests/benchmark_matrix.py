#!/usr/bin/env python3
"""Generate multi-dimensional benchmark matrices (Category x Price Tier x Meta Build x Estimator)
from an anonymized PoE 2 market snapshot using the compiled Rust pricing engine.
"""
import argparse
import json
import math
import os
import sys
from collections import defaultdict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import validate_pricing as vp


def price_tier(price_ex: float) -> str:
    if price_ex < 5.0:
        return "<5 Ex (Budget)"
    if price_ex < 25.0:
        return "5–25 Ex (Mid)"
    if price_ex < 150.0:
        return "25–150 Ex (High)"
    return "150+ Ex (Div+)"


TIER_ORDER = ["<5 Ex (Budget)", "5–25 Ex (Mid)", "25–150 Ex (High)", "150+ Ex (Div+)"]

# Match Rust's real production EstimatorParams::default() (src/price/estimator.rs)
# so benchmark runs never override Rust with stale Python defaults.
PROD_ESTIMATOR_PARAMS = vp.PricingParams(
    sim_sigma=0.55,
    instant_age_decay=0.12,
    in_person_weight=0.65,
    mad_z_low=2.5,
    theil_sen_max_slope=2.5,
)


def _extract_meta_by_id(raw_snap: dict) -> dict:
    """Handle both list and dict `items` snapshot formats without crashing."""
    raw_items = raw_snap.get("items", [])
    meta_by_id = {}
    if isinstance(raw_items, dict):
        idx = 0
        for cat_key, cat_list in raw_items.items():
            if not isinstance(cat_list, list):
                continue
            for entry in cat_list:
                if isinstance(entry, dict):
                    item_id = str(entry.get("id") or f"snap_{idx:05d}")
                    meta_by_id[item_id] = entry.get("meta_tag", f"base_{entry.get('category', cat_key)}")
                    idx += 1
    elif isinstance(raw_items, list):
        for idx, entry in enumerate(raw_items):
            if isinstance(entry, dict):
                item_id = str(entry.get("id") or f"snap_{idx:05d}")
                meta_by_id[item_id] = entry.get("meta_tag", f"base_{entry.get('category', '')}")
    return meta_by_id


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--snapshot", required=True)
    ap.add_argument("--rust-bin", required=True)
    ap.add_argument("--seed", type=int, default=42)
    ap.add_argument("--tune-frac", type=float, default=0.70)
    ap.add_argument("--out-json", default="")
    args = ap.parse_args()

    items, div_ex, chaos_ex = vp.load_snapshot(args.snapshot)
    with open(args.snapshot, "r", encoding="utf-8") as f:
        raw_snap = json.load(f)
    meta_by_id = _extract_meta_by_id(raw_snap)

    # Strictly evaluate on the untouched account-grouped held-out test split (ZERO seller overlap!)
    tune_items, test_items = vp.split_by_account(items, tune_frac=args.tune_frac, seed=args.seed)
    assert {x.acct for x in tune_items}.isdisjoint({x.acct for x in test_items}), "Account split leaked sellers!"

    by_cat = defaultdict(list)
    for it in items:
        by_cat[it.features.category].append(it)

    cases = []
    valid_targets = []
    plain_medians = []
    for it in test_items:
        if it.is_organic_outlier:
            continue
        pool = vp.build_comparable_pool(it, by_cat[it.features.category], max_comps=20)
        if len(pool) < 4:
            continue
        valid_targets.append(it)
        plain_medians.append(vp.plain_median([c.price_ex for c in pool]))
        cases.append((it, pool))

    rust_preds = vp.run_rust_validate_batch(
        args.rust_bin, PROD_ESTIMATOR_PARAMS, cases, div_ex, chaos_ex
    )
    assert len(rust_preds) == len(valid_targets)

    cat_tier = defaultdict(lambda: defaultdict(list))
    meta_stats = defaultdict(list)
    cat_summary = defaultdict(list)

    for it, med_p, ro in zip(valid_targets, plain_medians, rust_preds):
        y = it.true_price_ex
        if y <= 0 or ro.q50_ex <= 0:
            continue
        le_rust = abs(math.log(ro.q50_ex) - math.log(y))
        le_med = abs(math.log(max(med_p, 1e-6)) - math.log(y))
        in50 = 1.0 if (ro.q25_ex <= y <= ro.q75_ex) else 0.0
        rec = (le_rust, le_med, in50, y, ro.q50_ex)
        t = price_tier(y)
        cat_tier[it.features.category][t].append(rec)
        cat_summary[it.features.category].append(rec)
        meta_stats[meta_by_id.get(it.item_id, it.features.category)].append(rec)

    print(
        f"=== REAL MARKET HELD-OUT BENCHMARK MATRICES "
        f"(N={len(valid_targets)} held-out test items / {len(items)} total, seed={args.seed}, "
        f"Div={div_ex:.1f} Ex, Chaos={chaos_ex:.2f} Ex) ==="
    )
    print("\n1. CATEGORY x PRICE-TIER MATRIX (Rust SOTA Log-MAE | Cov50 | N)")
    hdr = f"{'Category':<18} | " + " | ".join(f"{t:<19}" for t in TIER_ORDER) + " | Rust vs Med (Cov50)"
    print(hdr)
    print("-" * len(hdr))
    matrix_out = {"n": len(valid_targets), "div_ex": div_ex, "chaos_ex": chaos_ex, "cat_tier": {}, "overall": {}, "by_meta": {}}
    for cat in sorted(cat_summary.keys()):
        row_cells = []
        matrix_out["cat_tier"][cat] = {}
        for t in TIER_ORDER:
            recs = cat_tier[cat].get(t, [])
            if not recs:
                row_cells.append(f"{'—':<19}")
                matrix_out["cat_tier"][cat][t] = None
            else:
                lmae = sum(r[0] for r in recs) / len(recs)
                cov = 100.0 * sum(r[2] for r in recs) / len(recs)
                cell = f"{lmae:.2f} ({cov:3.0f}%, n={len(recs)})"
                row_cells.append(f"{cell:<19}")
                matrix_out["cat_tier"][cat][t] = {"log_mae": round(lmae, 3), "cov50": round(cov, 1), "n": len(recs)}
        all_r = cat_summary[cat]
        r_mae = sum(r[0] for r in all_r) / len(all_r)
        m_mae = sum(r[1] for r in all_r) / len(all_r)
        r_cov = 100.0 * sum(r[2] for r in all_r) / len(all_r)
        matrix_out["overall"][cat] = {"rust_log_mae": round(r_mae, 3), "med_log_mae": round(m_mae, 3), "cov50": round(r_cov, 1), "n": len(all_r)}
        print(f"{cat:<18} | " + " | ".join(row_cells) + f" | {r_mae:.2f} vs {m_mae:.2f} ({r_cov:.0f}%)")

    for tag, recs in sorted(meta_stats.items()):
        r_mae = sum(r[0] for r in recs) / len(recs)
        m_mae = sum(r[1] for r in recs) / len(recs)
        r_cov = 100.0 * sum(r[2] for r in recs) / len(recs)
        matrix_out["by_meta"][tag] = {"rust_log_mae": round(r_mae, 3), "med_log_mae": round(m_mae, 3), "cov50": round(r_cov, 1), "n": len(recs)}

    if args.out_json:
        with open(args.out_json, "w", encoding="utf-8") as f:
            json.dump(matrix_out, f, indent=2)


if __name__ == "__main__":
    main()
