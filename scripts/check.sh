#!/usr/bin/env bash
# Single-command validation gate for poe2-pob-overlay.
# Usage:
#   ./scripts/check.sh            # Fast dev gate (clippy -D warnings, all unit+golden tests, Lua/bash/Python syntax)
#   ./scripts/check.sh --release  # Full release gate (+ --release build, 500-item POE2M4 parity, validate_pricing.py)
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

# Auto-select a fast parallel linker (mold > lld) when installed and supported by cc.
if [[ "${RUSTFLAGS:-}" != *"-fuse-ld="* ]] && command -v cc >/dev/null 2>&1; then
    for _ld in mold lld; do
        if cc -fuse-ld="$_ld" -Wl,--version >/dev/null 2>&1; then
            export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C link-arg=-fuse-ld=$_ld"
            break
        fi
    done
fi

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

echo "[1/7] Formatting & Clippy (--workspace --all-targets -D warnings)..."
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

echo "[2/7] Unit & Golden Invariant tests (--workspace)..."
cargo test --workspace --quiet

echo "[3/7] Code length gate (Google-style file & function limits)..."
python3 scripts/check_code_length.py

echo "[4/7] LuaJIT bytecode syntax check..."
if command -v luajit >/dev/null 2>&1; then
    luajit -bl lua/pob_bridge.lua >/dev/null
else
    echo "  (skipped: luajit not found in PATH)"
fi

echo "[5/7] Shell script syntax check..."
bash -n install.sh uninstall.sh packaging/poe2-pob-launch scripts/setup-pob2.sh scripts/check.sh

echo "[6/7] Python syntax check..."
python3 -m py_compile tests/*.py scripts/*.py

echo "[7/7] JavaScript syntax check..."
if command -v node >/dev/null 2>&1; then
    node --check assets/trade_ranker.js
else
    echo "  (skipped: node not found in PATH)"
fi

if [[ "$RUN_RELEASE" -eq 1 ]]; then
    echo "[release 1/3] Building release binary..."
    cargo build --release

    echo "[release 2/3] 500-item ML v4 (POE2M4) parity & latency benchmark..."
    target/release/poe2-pob-overlay validate-v4-parity

    echo "[release 3/3] Pricing estimator acceptance gate..."
    python3 tests/validate_pricing.py --rust-bin target/release/poe2-pob-overlay
fi

echo "ALL CHECKS PASSED."
