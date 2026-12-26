#!/usr/bin/env bash
# Single-command validation gate for poe2-pob-overlay.
# Usage:
#   ./scripts/check.sh            # Fast dev gate (clippy -D warnings, all unit+golden tests, Lua/bash/Python syntax)
#   ./scripts/check.sh --release  # Full release gate (+ --release build, 500-item POE2M4 parity, validate_pricing.py)
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

RUN_RELEASE=0
for arg in "$@"; do
    case "$arg" in
        --release) RUN_RELEASE=1 ;;
        -h|--help)
            echo "Usage: $0 [--release]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 2
            ;;
    esac
done

echo "[1/6] Clippy (--all-targets -D warnings)..."
cargo clippy --all-targets -- -D warnings

echo "[2/6] Unit & Golden Invariant tests..."
cargo test --quiet

echo "[3/6] LuaJIT bytecode syntax check..."
if command -v luajit >/dev/null 2>&1; then
    luajit -bl lua/pob_bridge.lua >/dev/null
else
    echo "  (skipped: luajit not found in PATH)"
fi

echo "[4/6] Shell script syntax check..."
bash -n install.sh uninstall.sh packaging/poe2-pob-launch scripts/setup-pob2.sh scripts/check.sh

echo "[5/6] Python syntax check..."
python3 -m py_compile tests/*.py

echo "[6/6] JavaScript syntax check..."
if command -v node >/dev/null 2>&1; then
    node --check assets/trade_ranker.js
else
    echo "  (skipped: node not found in PATH)"
fi

if [[ "$RUN_RELEASE" -eq 1 ]]; then
    echo "[release 1/3] Building release binary..."
    cargo build --release

    echo "[release 2/3] 500-item ML v4 (POE2M4) parity & latency benchmark..."
    cargo test --release -- --ignored --nocapture v3_parity_500_items_and_latency_bench

    echo "[release 3/3] Pricing estimator acceptance gate..."
    python3 tests/validate_pricing.py --rust-bin target/release/poe2-pob-overlay
fi

echo "ALL CHECKS PASSED."
