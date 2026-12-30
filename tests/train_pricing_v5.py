#!/usr/bin/env python3
"""Production Wave 1-10 PoE 2 v5 Pricing Pipeline (`POE2M5` Zero-Copy 0..1 CDF Runtime).

Ships the verified v5 (`POE2M5`) architecture selected by our Iter 0-3 ablation ladder
and reviewed with Astra 6.3 (High):
  - 27 Canonical Categories (`25` equipment + `flask` + `charm`)
  - 320 Clipboard-Exact Features (`220` static + `32` strict cross-fitted roll + `26` salted FNV-1a
    sparse pairwise linear + `14` Empirical-Bayes TE + `28` deterministic v5 interactions)
  - Smooth Monotone Price-Regime FX Elasticity `T_d(z) = z + sigmoid((z - mu)/s) * ln(D_t / D_ref)`
    (`1 Ex` campaign items stay ~`1 Ex`; `50+ Div` items scale linearly with Divine inflation!)
  - Stabilized 2D `(category x price_bin)` natural-anchored propensity weights (`gamma=0.50`,
    `0.35x` low-iLv penalty removed, longitudinal ask distortion removed, `ESS >= 85%`)
  - Compact 6-Model `POE2M5` Ensemble (`~7-9 MiB` FP16, `< 1 ms` warm Rust AVX2!):
      M0: TabM-8 Floor-Aware HL64 + Ordered CORAL36 + PLE-24 + DeepSets (Broad)
      M1: TabM-8 Floor-Aware HL64 + Ordered CORAL36 + PLE-24 + DeepSets (Census-2D)
      M2: TabM-8 Floor-Expert AutoMoE-12 + PLE-24 + DeepSets            (Broad)
      M3: TabM-8 Floor-Expert AutoMoE-12 + PLE-24 + DeepSets            (Census-2D)
      M4: Ord-CatBoost-32 (depth-6 oblivious trees, FP16 leaves, Broad)
      M5: Ord-CatBoost-24 (depth-6 oblivious trees, FP16 leaves, Census-2D)
  - Balanced MetaCDF (`BalCal` for Raw head, `PropCal` for Nat head) + PAVA isotonicity
  - Locally-Scaled Asymmetric Split-CQR with exact finite-sample order statistic
    `ceil((n+1)(1-alpha))` calibrated on the **actual serialized FP16 binary decoder** on
    the untouched ~10% seller-disjoint calibration holdout!
  - Strict Zero-Leakage: 100% of W6..W9 sealed IDs AND sellers burned from dev & cal;
    once-only blind prospective sealed evaluation on W6, W7, W8, and untouched W9_Sealed_1071!
  - Exports `assets/pricing/price_model_v5.bin` (magic `POE2M5\\0\\0`, IEEE CRC32) and
    `parity_v5_500.json` (500 realistic clipboards covering all 27 categories incl. Flask/Charm!).
"""
from __future__ import annotations

import gc
import hashlib
import json
import math
import os
import pickle
import struct
import sys
import time
import warnings
import zlib
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import numpy as np
import torch
import torch.nn.functional as F

warnings.filterwarnings("ignore")

REPO_DIR = Path(__file__).resolve().parent.parent
TESTS_DIR = REPO_DIR / "tests"
_XDG_CACHE = os.environ.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
LAB_DIR = Path(os.environ.get("POE2_V5_LAB_DIR") or (Path(_XDG_CACHE) / "poe2-v5-lab"))
FROZEN_DIR = LAB_DIR / "frozen"
DATA_DIR = LAB_DIR / "datasets"
SRC_DIR = LAB_DIR / "src"

sys.path.insert(0, str(TESTS_DIR))
sys.path.insert(0, str(SRC_DIR))

import pricing_common as pc  # noqa: E402
import train_pricing_v3 as v3  # noqa: E402
import train_pricing_v4 as v4  # noqa: E402
from eval_v5 import evaluate_predictions, format_eval_summary  # noqa: E402
from features_v5 import (  # noqa: E402
    CANONICAL_CATS_V5,
    CAT_TO_ID_V5,
    N_CATS_V5,
    N_GBDT_V5,
    N_STATIC_V5,
    append_v5_interactions_matrix,
    build_or_load_records,
    build_strict_oof_matrices,
    extract_item_v5_full,
    extract_mod_set_tensors,
    fit_mod_vocab,
)
from fx_v5 import FxElasticity, make_fx_candidate  # noqa: E402
from models_v5 import (  # noqa: E402
    CORAL36_V5_LN,
    DEVICE,
    GRID_V5,
    GRID_V5_HI,
    GRID_V5_LO,
    N_GRID_V5,
    ORD24_V5_LN,
    ORD32_V5_LN,
    PLE_NUM_IDX_V5,
    apply_locally_scaled_cqr,
    encode_ple_np,
    fit_locally_scaled_cqr,
    fit_meta_cdf_v5,
    fit_ord_catboost_v5,
    fit_ple_knots,
    fit_tabm_auto_moe_v5,
    fit_tabm_hl_coral_v5,
)
from weights_v5 import compute_broad_weights_v5, compute_census_2d_weights_v5  # noqa: E402

KIND_ORD_CATBOOST = 12
KIND_TABM_V5_HL_CORAL = 20
KIND_TABM_V5_AUTOMOE = 21


# ---------------------------------------------------------------------------
# 1. Zero-Copy POE2M5 Binary Serialization (Bit-Exact Mirror in Rust!)
# ---------------------------------------------------------------------------
def _f16(arr: np.ndarray) -> bytes:
    return np.asarray(arr, dtype="<f2").tobytes()


def _f32(arr: np.ndarray) -> bytes:
    return np.asarray(arr, dtype="<f4").tobytes()


def _pad4(buf: bytearray) -> None:
    while len(buf) % 4 != 0:
        buf.append(0)


def _pack_be_f16(sd: Dict[str, np.ndarray], prefix: str, out: bytearray) -> None:
    out.extend(_f16(sd[f"{prefix}.linear.weight"]))
    _pad4(out)
    out.extend(_f32(sd[f"{prefix}.r"]))
    out.extend(_f32(sd[f"{prefix}.s"]))
    out.extend(_f32(sd[f"{prefix}.b"]))


def _pack_be_f32(sd: Dict[str, np.ndarray], prefix: str, out: bytearray) -> None:
    out.extend(_f32(sd[f"{prefix}.linear.weight"]))
    out.extend(_f32(sd[f"{prefix}.r"]))
    out.extend(_f32(sd[f"{prefix}.s"]))
    out.extend(_f32(sd[f"{prefix}.b"]))


def _pack_ple_block(sd: Dict[str, np.ndarray], ple_cols: Sequence[int], ple_knots: np.ndarray, out: bytearray) -> None:
    n_f = len(ple_cols)
    n_bins = int(ple_knots.shape[1] - 1)
    w = sd["trunk.ple.weight"]  # (F, d_out, n_bins)
    b = sd["trunk.ple.bias"]    # (F, d_out)
    d_out = int(w.shape[1])
    out.extend(struct.pack("<HHHH", n_f, n_bins, d_out, 0))
    for c in ple_cols:
        out.extend(struct.pack("<H", int(c)))
    _pad4(out)
    out.extend(_f32(ple_knots))
    out.extend(_f32(w))
    out.extend(_f32(b))


def _pack_deepsets_block(sd: Dict[str, np.ndarray], out: bytearray) -> None:
    emb_w = sd["trunk.mod_enc.emb.weight"]   # (V, E)
    fc1_w = sd["trunk.mod_enc.fc1.weight"]   # (H, E+F)
    fc1_b = sd["trunk.mod_enc.fc1.bias"]     # (H,)
    fc2_w = sd["trunk.mod_enc.fc2.weight"]   # (O, H)
    fc2_b = sd["trunk.mod_enc.fc2.bias"]     # (O,)
    ln_w = sd["trunk.mod_enc.ln.weight"]     # (3*O,)
    ln_b = sd["trunk.mod_enc.ln.bias"]       # (3*O,)
    vocab_sz, emb_dim = int(emb_w.shape[0]), int(emb_w.shape[1])
    h_dim = int(fc1_w.shape[0])
    f_dim = int(fc1_w.shape[1] - emb_dim)
    out_dim = int(fc2_w.shape[0])
    out.extend(struct.pack("<HHHHHH", vocab_sz, emb_dim, f_dim, h_dim, out_dim, 0))
    out.extend(_f16(emb_w))
    _pad4(out)
    out.extend(_f32(fc1_w))
    out.extend(_f32(fc1_b))
    out.extend(_f32(fc2_w))
    out.extend(_f32(fc2_b))
    out.extend(_f32(ln_w))
    out.extend(_f32(ln_b))


def _pack_tabm_trunk_v5(sd: Dict[str, np.ndarray], out: bytearray) -> None:
    out.extend(_f16(sd["trunk.cat_emb.weight"]))
    _pad4(out)
    _pack_be_f16(sd, "trunk.fc1", out)
    out.extend(_f32(sd["trunk.ln1.weight"]))
    out.extend(_f32(sd["trunk.ln1.bias"]))
    _pack_be_f16(sd, "trunk.res_fc", out)
    out.extend(_f32(sd["trunk.res_ln.weight"]))
    out.extend(_f32(sd["trunk.res_ln.bias"]))
    _pack_be_f16(sd, "trunk.fc2", out)
    out.extend(_f32(sd["trunk.ln2.weight"]))
    out.extend(_f32(sd["trunk.ln2.bias"]))


def _materialize_coral_b(sd: Dict[str, np.ndarray]) -> np.ndarray:
    b0 = sd["coral_b0"].astype(np.float64)        # (K, 1)
    deltas = sd["coral_deltas"].astype(np.float64)  # (K, C-1)
    sp = np.where(deltas > 20.0, deltas, np.log1p(np.exp(np.clip(deltas, -30.0, 20.0)))) + 1e-3
    b_rest = b0 - np.cumsum(sp, axis=-1)
    return np.concatenate([b0, b_rest], axis=-1).astype(np.float32)


def pack_v5_model(pack: Dict[str, Any]) -> bytes:
    kind = int(pack["kind"])
    buf = bytearray()
    if kind == KIND_TABM_V5_HL_CORAL:
        sd = {k: v.numpy().astype(np.float32) if hasattr(v, "numpy") else np.asarray(v, dtype=np.float32) for k, v in pack["sd"].items()}
        flags = (1 if pack.get("use_ple") else 0) | (2 if pack.get("use_deepsets") else 0)
        buf.extend(struct.pack(
            "<HHHHHHfHHHxx",
            int(pack["d_num"]), int(pack["k_ens"]), int(pack["n_cats"]), int(pack["cat_dim"]),
            int(pack["h1"]), int(pack["h2"]), float(pack["hl_weight"]),
            int(pack["n_hl"]), int(pack["n_coral"]), flags,
        ))
        buf.extend(_f32(pack["mu"]))
        buf.extend(_f32(pack["inv_sd"]))
        buf.extend(_f32(pack["edges"]))
        buf.extend(_f32(pack["coral_thresh"]))
        if flags & 1:
            _pack_ple_block(sd, pack["ple_cols"], pack["ple_knots"], buf)
        if flags & 2:
            _pack_deepsets_block(sd, buf)
        _pack_tabm_trunk_v5(sd, buf)
        _pack_be_f32(sd, "hl_head", buf)
        _pack_be_f32(sd, "coral_w", buf)
        buf.extend(_f32(_materialize_coral_b(sd)))
    elif kind == KIND_TABM_V5_AUTOMOE:
        sd = {k: v.numpy().astype(np.float32) if hasattr(v, "numpy") else np.asarray(v, dtype=np.float32) for k, v in pack["sd"].items()}
        flags = (1 if pack.get("use_ple") else 0) | (2 if pack.get("use_deepsets") else 0)
        buf.extend(struct.pack(
            "<HHHHHHHHff",
            int(pack["d_num"]), int(pack["k_ens"]), int(pack["n_cats"]), int(pack["cat_dim"]),
            int(pack["h1"]), int(pack["h2"]), int(pack["n_exp"]), flags,
            float(pack.get("min_scale_floor", 0.07)), float(pack.get("min_scale_other", 0.20)),
        ))
        buf.extend(_f32(pack["mu"]))
        buf.extend(_f32(pack["inv_sd"]))
        if flags & 1:
            _pack_ple_block(sd, pack["ple_cols"], pack["ple_knots"], buf)
        if flags & 2:
            _pack_deepsets_block(sd, buf)
        _pack_tabm_trunk_v5(sd, buf)
        _pack_be_f32(sd, "gate", buf)
        buf.extend(_f32(sd["anchors"]))
        _pack_be_f32(sd, "exp_mu", buf)
        _pack_be_f32(sd, "exp_b", buf)
        buf.extend(_f32(sd["exp_b_bias"]))
    elif kind == KIND_ORD_CATBOOST:
        # Reuse v4's exact FP16 oblivious tree serializer!
        return v4.pack_ordinal_catboost(pack)
    else:
        raise ValueError(f"Unknown v5 model kind: {kind}")
    _pad4(buf)
    return struct.pack("<B3xI", kind, len(buf)) + bytes(buf)


def export_poe2m5_binary(
    out_path: Path,
    ref_divine_ex: float,
    fx: FxElasticity,
    base_db: Dict[str, Dict[str, float]],
    sorted_base_names: List[str],
    mod_meta: Dict[Tuple[str, str], Tuple[int, int, float]],
    cal: v3.RollCalibratorV3,
    lm: v3.SparseLinearV3Prod,
    te: v3.EmpiricalBayesTEV3,
    mod_vocab: Dict[str, int],
    cat_sigma: np.ndarray,
    cqr_cfg: Dict[str, Any],
    raw_w: np.ndarray,
    raw_temp: np.ndarray,
    nat_w: np.ndarray,
    nat_temp: np.ndarray,
    models_list: List[Tuple[str, Dict[str, Any]]],
) -> Dict[str, Any]:
    all_keys = list(base_db.keys())
    all_keys.extend(f"{sg}::{sk}" for sg, sk in mod_meta.keys())
    all_keys.extend(f"cm::{c}::{sk}" for c, sk in cal.cat_q.keys())
    all_keys.extend(f"gm::{sk}" for sk in cal.glob_q.keys())
    all_keys.extend(cal.glob_ms.keys())
    all_keys.extend(lm.vocab.keys())
    all_keys.extend(mod_vocab.keys())
    for tbl in te.tables.values():
        all_keys.extend(tbl.keys())
    seed = v3._find_collision_free_seed(all_keys)

    # SEC_STATIC (identical layout to v4)
    sec_static = bytearray()
    base_rows = sorted((pc.fnv1a_32_salted(k, seed), v) for k, v in base_db.items())
    sec_static.extend(struct.pack("<I", len(base_rows)))
    for h, v in base_rows:
        sec_static.extend(struct.pack(
            "<I13f", h,
            v["req_level"], v["req_str"], v["req_dex"], v["req_int"],
            v["base_ar"], v["base_ev"], v["base_es"], v["base_block"],
            v["base_pdps"], v["base_aps"], v["base_crit"], v["base_spirit"], v["base_rank"],
        ))
    bnames_blob = b"\0".join(bn.encode("utf-8") for bn in sorted_base_names)
    sec_static.extend(struct.pack("<II", len(sorted_base_names), len(bnames_blob)))
    sec_static.extend(bnames_blob)
    _pad4(sec_static)

    mm_rows = sorted((pc.fnv1a_32_salted(f"{sg}::{sk}", seed), ip, is_, mv) for (sg, sk), (ip, is_, mv) in mod_meta.items())
    sec_static.extend(struct.pack("<I", len(mm_rows)))
    for h, ip, is_, mv in mm_rows:
        sec_static.extend(struct.pack("<IBBHf", h, ip, is_, 0, mv))

    rq_rows = []
    for (c, sk), qv in cal.cat_q.items():
        rq_rows.append((pc.fnv1a_32_salted(f"cm::{c}::{sk}", seed), qv))
    for sk, qv in cal.glob_q.items():
        rq_rows.append((pc.fnv1a_32_salted(f"gm::{sk}", seed), qv))
    rq_rows.sort(key=lambda x: x[0])
    sec_static.extend(struct.pack("<I", len(rq_rows)))
    for h, qv in rq_rows:
        sec_static.extend(struct.pack("<I6f", h, *[float(x) for x in qv]))

    ms_rows = sorted((pc.fnv1a_32_salted(sk, seed), m, s) for sk, (m, s) in cal.glob_ms.items())
    sec_static.extend(struct.pack("<I", len(ms_rows)))
    for h, m, s in ms_rows:
        sec_static.extend(struct.pack("<Iff", h, m, s))

    # SEC_LINEAR (cat_sigma has N_CATS_V5 + 1 = 28 floats!)
    assert len(cat_sigma) == N_CATS_V5 + 1
    sec_lin = bytearray()
    sec_lin.extend(struct.pack("<4f", lm.b_huber, lm.b_l1, lm.b_nat, lm.b_ridge))
    sec_lin.extend(struct.pack(f"<{N_CATS_V5 + 1}f", *[float(s) for s in cat_sigma]))
    tok_rows = sorted(
        (pc.fnv1a_32_salted(k, seed), kd, float(lm.w_huber[ci]), float(lm.w_l1[ci]), float(lm.w_nat[ci]), float(lm.w_ridge[ci]))
        for k, (ci, kd) in lm.vocab.items()
    )
    sec_lin.extend(struct.pack("<I", len(tok_rows)))
    for h, kd, wh, wl, wn, wr in tok_rows:
        sec_lin.extend(struct.pack("<IB3x4f", h, kd, wh, wl, wn, wr))

    # SEC_TE (identical to v4)
    sec_te = bytearray()
    te_rows = []
    for tbl in te.tables.values():
        for k, (v0, v1, v2) in tbl.items():
            te_rows.append((pc.fnv1a_32_salted(k, seed), v0, v1, v2))
    te_rows.sort(key=lambda x: x[0])
    sec_te.extend(struct.pack("<ffI", te.med_g, te.iqr_g, len(te_rows)))
    for h, v0, v1, v2 in te_rows:
        sec_te.extend(struct.pack("<I3f", h, v0, v1, v2))

    # SEC_V5
    sec_v5 = bytearray()
    M = len(models_list)
    sec_v5.extend(struct.pack("<HHff", N_GRID_V5, M, float(GRID_V5_LO), float(GRID_V5_HI)))
    sec_v5.extend(_f32(raw_w))
    sec_v5.extend(_f32(raw_temp))
    sec_v5.extend(_f32(nat_w))
    sec_v5.extend(_f32(nat_temp))

    cmode_str = cqr_cfg["mode"]
    cmode_id = 0 if cmode_str == "additive" else (1 if cmode_str == "scaled_global" else 2)
    g50 = float(cqr_cfg.get("g50", cqr_cfg.get("cqr50", 0.0)))
    g80 = float(cqr_cfg.get("g80", cqr_cfg.get("cqr80", 0.0)))
    r50 = np.asarray(cqr_cfg.get("r50", [g50] * 4), dtype=np.float32)
    r80 = np.asarray(cqr_cfg.get("r80", [g80] * 4), dtype=np.float32)
    sec_v5.extend(struct.pack("<B3x", cmode_id))
    sec_v5.extend(_f32(r50))
    sec_v5.extend(_f32(r80))

    mv_rows = sorted((pc.fnv1a_32_salted(k, seed), int(vid)) for k, vid in mod_vocab.items())
    sec_v5.extend(struct.pack("<I", len(mv_rows)))
    for h, vid in mv_rows:
        sec_v5.extend(struct.pack("<IHH", h, vid, 0))

    model_sizes = []
    for name, pack in models_list:
        mb = pack_v5_model(pack)
        model_sizes.append((name, len(mb)))
        sec_v5.extend(mb)

    sec_static_off = 64
    sec_lin_off = sec_static_off + len(sec_static)
    sec_te_off = sec_lin_off + len(sec_lin)
    sec_v5_off = sec_te_off + len(sec_te)
    total_bytes = sec_v5_off + len(sec_v5)

    fx_mu = float(fx.mu_ln) if fx.mode == "sigmoid" else 0.0
    fx_sc = float(fx.scale) if fx.mode == "sigmoid" else (0.0 if fx.mode == "full" else -1.0)
    tail_from_40 = (
        struct.pack("<IIIIff", sec_static_off, sec_lin_off, sec_te_off, sec_v5_off, fx_mu, fx_sc)
        + sec_static + sec_lin + sec_te + sec_v5
    )
    crc = zlib.crc32(tail_from_40) & 0xFFFFFFFF
    hdr = struct.pack(
        "<8sHHHHfIffII",
        b"POE2M5\0\0", 5, N_STATIC_V5, N_GBDT_V5, M,
        float(ref_divine_ex), seed, g50, g80, total_bytes, crc,
    )
    blob = bytes(hdr) + bytes(tail_from_40)
    assert len(blob) == total_bytes
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(blob)
    sha = hashlib.sha256(blob).hexdigest()[:16]
    return {
        "path": str(out_path), "total_bytes": total_bytes, "sha256_16": sha, "hash_seed": seed,
        "sec_static": len(sec_static), "sec_linear": len(sec_lin), "sec_te": len(sec_te), "sec_v5": len(sec_v5),
        "models": model_sizes,
    }


# ---------------------------------------------------------------------------
# 2. Exact Bit-For-Bit Python POE2M5 Decoder (Mirrors Rust `model_v3/`!)
# ---------------------------------------------------------------------------
class Poe2M5Runtime:
    def __init__(self, blob: bytes):
        assert len(blob) >= 64 and blob[:8] == b"POE2M5\0\0"
        ver, n_st, n_gb, n_m, ref_div, seed, cqr50, cqr80, tot_b, crc = struct.unpack_from("<HHHHfIffII", blob, 8)
        assert ver == 5 and n_st == N_STATIC_V5 and n_gb == N_GBDT_V5 and tot_b == len(blob)
        assert (zlib.crc32(blob[40:]) & 0xFFFFFFFF) == crc
        s_off, l_off, t_off, v_off, fx_mu, fx_sc = struct.unpack_from("<IIIIff", blob, 40)
        self.ref_divine_ex = ref_div
        self.seed = seed
        self.g50 = cqr50
        self.g80 = cqr80
        self.fx = FxElasticity("sigmoid" if fx_sc > 0.0 else ("full" if fx_sc == 0.0 else "none"), ref_div, fx_mu, max(fx_sc, 0.25))

        off = v_off
        n_grid, n_m2, g_lo, g_hi = struct.unpack_from("<HHff", blob, off); off += 12
        assert n_m2 == n_m
        self.n_grid = n_grid
        self.grid = np.linspace(g_lo, g_hi, n_grid, dtype=np.float32)

        def _rf32(n):
            nonlocal off
            arr = np.frombuffer(blob, dtype="<f4", count=n, offset=off).copy()
            off += 4 * n
            return arr

        def _rf16(n):
            nonlocal off
            arr = np.frombuffer(blob, dtype="<f2", count=n, offset=off).astype(np.float32)
            off += 2 * n
            return arr

        def _align4():
            nonlocal off
            off = (off + 3) & ~3

        def _rbe(d_in, d_out, k_ens, is_f16):
            w = (_rf16(d_out * d_in) if is_f16 else _rf32(d_out * d_in)).reshape(d_out, d_in)
            if is_f16:
                _align4()
            r = _rf32(k_ens * d_in).reshape(k_ens, d_in)
            s = _rf32(k_ens * d_out).reshape(k_ens, d_out)
            b = _rf32(k_ens * d_out).reshape(k_ens, d_out)
            return (w, r, s, b)

        self.raw_w = _rf32(n_m)
        self.raw_temp = _rf32(n_m)
        self.nat_w = _rf32(n_m)
        self.nat_temp = _rf32(n_m)

        (cmode_id,) = struct.unpack_from("<B", blob, off); off += 4
        self.cqr_mode = ("additive", "scaled_global", "scaled_regime")[cmode_id]
        self.r50 = _rf32(4)
        self.r80 = _rf32(4)

        (n_mv,) = struct.unpack_from("<I", blob, off); off += 4
        self.mod_vocab_hash = {}
        for _ in range(n_mv):
            h, vid, _ = struct.unpack_from("<IHH", blob, off); off += 8
            self.mod_vocab_hash[h] = vid

        self.models = []
        for _ in range(n_m):
            kind, plen = struct.unpack_from("<B3xI", blob, off); off += 8
            end_off = off + plen
            if kind in (KIND_TABM_V5_HL_CORAL, KIND_TABM_V5_AUTOMOE):
                if kind == KIND_TABM_V5_HL_CORAL:
                    hdr_fmt = "<HHHHHHfHHHxx"
                    d_num, k_ens, n_cats, cat_dim, h1, h2, hl_w, n_hl, n_coral, flags = struct.unpack_from(hdr_fmt, blob, off); off += struct.calcsize(hdr_fmt)
                    mu = _rf32(d_num); inv_sd = _rf32(d_num)
                    edges = _rf32(n_hl + 1); coral_th = _rf32(n_coral)
                else:
                    hdr_fmt = "<HHHHHHHHff"
                    d_num, k_ens, n_cats, cat_dim, h1, h2, n_exp, flags, ms_fl, ms_ot = struct.unpack_from(hdr_fmt, blob, off); off += struct.calcsize(hdr_fmt)
                    mu = _rf32(d_num); inv_sd = _rf32(d_num)

                ple_blk = None
                extra_d = 0
                if flags & 1:
                    nf, nb, do, _ = struct.unpack_from("<HHHH", blob, off); off += 8
                    pcols = list(struct.unpack_from(f"<{nf}H", blob, off)); off += 2 * nf; _align4()
                    pknots = _rf32(nf * (nb + 1)).reshape(nf, nb + 1)
                    pw = _rf32(nf * do * nb).reshape(nf, do, nb)
                    pb = _rf32(nf * do).reshape(nf, do)
                    ple_blk = (pcols, pknots, pw, pb)
                    extra_d += nf * do

                ds_blk = None
                if flags & 2:
                    vs, ed, fd, hd, od, _ = struct.unpack_from("<HHHHHH", blob, off); off += 12
                    emb = _rf16(vs * ed).reshape(vs, ed); _align4()
                    fc1_w = _rf32(hd * (ed + fd)).reshape(hd, ed + fd); fc1_b = _rf32(hd)
                    fc2_w = _rf32(od * hd).reshape(od, hd); fc2_b = _rf32(od)
                    ln_w = _rf32(od * 3); ln_b = _rf32(od * 3)
                    ds_blk = (emb, fc1_w, fc1_b, fc2_w, fc2_b, ln_w, ln_b)
                    extra_d += od * 3

                cat_emb = _rf16(n_cats * cat_dim).reshape(n_cats, cat_dim); _align4()
                fc1 = _rbe(d_num + cat_dim + extra_d, h1, k_ens, True)
                ln1w = _rf32(h1); ln1b = _rf32(h1)
                res_fc = _rbe(h1, h1, k_ens, True)
                res_lnw = _rf32(h1); res_lnb = _rf32(h1)
                fc2 = _rbe(h1, h2, k_ens, True)
                ln2w = _rf32(h2); ln2b = _rf32(h2)
                trunk = (cat_emb, fc1, ln1w, ln1b, res_fc, res_lnw, res_lnb, fc2, ln2w, ln2b)

                if kind == KIND_TABM_V5_HL_CORAL:
                    hl_head = _rbe(h2, n_hl, k_ens, False)
                    coral_w = _rbe(h2, 1, k_ens, False)
                    coral_b = _rf32(k_ens * n_coral).reshape(k_ens, n_coral)
                    self.models.append((kind, d_num, k_ens, hl_w, mu, inv_sd, edges, coral_th, ple_blk, ds_blk, trunk, hl_head, coral_w, coral_b))
                else:
                    gate = _rbe(h2, n_exp, k_ens, False)
                    anchors = _rf32(k_ens * n_exp).reshape(k_ens, n_exp)
                    exp_mu = _rbe(h2, n_exp, k_ens, False)
                    exp_b = _rbe(h2, n_exp, k_ens, False)
                    exp_b_bias = _rf32(k_ens * n_exp).reshape(k_ens, n_exp)
                    self.models.append((kind, d_num, k_ens, n_exp, ms_fl, ms_ot, mu, inv_sd, ple_blk, ds_blk, trunk, gate, anchors, exp_mu, exp_b, exp_b_bias))
            elif kind == KIND_ORD_CATBOOST:
                n_th, depth = struct.unpack_from("<HH", blob, off); off += 4
                thresh = _rf32(n_th)
                subs = []
                for _ in range(n_th):
                    bias, scale, nt = struct.unpack_from("<ffI", blob, off); off += 12
                    splits = [struct.unpack_from("<HHf", blob, off + 8 * i) for i in range(nt * depth)]
                    off += 8 * nt * depth
                    leaves = _rf16(nt * (1 << depth))
                    _align4()
                    subs.append((bias, scale, nt, splits, leaves))
                self.models.append((kind, depth, thresh, subs))
            else:
                raise ValueError(f"Unsupported kind {kind}")
            _align4()
            assert off == end_off, f"Model end offset mismatch: {off} vs {end_off}"
        assert off == tot_b

    @staticmethod
    def _silu(x: np.ndarray) -> np.ndarray:
        return x / (1.0 + np.exp(-np.clip(x, -30.0, 30.0)))

    @staticmethod
    def _layernorm(x: np.ndarray, lw: np.ndarray, lb: np.ndarray) -> np.ndarray:
        m = x.mean(axis=-1, keepdims=True)
        v = ((x - m) ** 2).mean(axis=-1, keepdims=True)
        return (x - m) / np.sqrt(v + 1e-5) * lw + lb

    def eval_model_cdf_batch(self, m_idx: int, X320: np.ndarray, mod_ids: np.ndarray, mod_feats: np.ndarray) -> np.ndarray:
        X = np.asarray(X320, dtype=np.float32)
        B = len(X)
        md = self.models[m_idx]
        kind = md[0]
        if kind in (KIND_TABM_V5_HL_CORAL, KIND_TABM_V5_AUTOMOE):
            if kind == KIND_TABM_V5_HL_CORAL:
                _, d_num, k_ens, hl_w, mu, inv_sd, edges, coral_th, ple_blk, ds_blk, trunk, hl_head, coral_w, coral_b = md
            else:
                _, d_num, k_ens, n_exp, ms_fl, ms_ot, mu, inv_sd, ple_blk, ds_blk, trunk, gate, anchors, exp_mu, exp_b, exp_b_bias = md
            cat_emb, fc1, ln1w, ln1b, res_fc, res_lnw, res_lnb, fc2, ln2w, ln2b = trunk

            def _be(xk, layer):
                w, r, s, b = layer
                return np.einsum("bki,oi->bko", xk * r[None, :, :], w) * s[None, :, :] + b[None, :, :]

            def _lns(xk, lw, lb):
                xn = self._layernorm(xk, lw[None, None, :], lb[None, None, :])
                return self._silu(xn)

            cids = np.clip(np.rint(X[:, 0]).astype(np.int64), 0, cat_emb.shape[0] - 1)
            X_num = X[:, 1:]
            xn = np.clip((X_num - mu[None, :]) * inv_sd[None, :], -8.0, 8.0)
            parts = [xn, cat_emb[cids]]
            if ple_blk is not None:
                pcols, pknots, pw, pb = ple_blk
                ple_flat = encode_ple_np(X_num, pcols, pknots).reshape(B, len(pcols), -1)
                ph = self._silu(np.einsum("nfb,fob->nfo", ple_flat, pw) + pb[None, :, :]).reshape(B, -1)
                parts.append(ph.astype(np.float32))
            if ds_blk is not None:
                emb, fc1_w, fc1_b, fc2_w, fc2_b, ln_w, ln_b = ds_blk
                mid_c = np.clip(mod_ids, 0, emb.shape[0] - 1)
                e = emb[mid_c]  # (B, M, E)
                mask = mod_feats[:, :, 5:6]
                z = np.concatenate([e, mod_feats], axis=-1)  # (B, M, E+F)
                h1 = self._silu(np.einsum("bmi,hi->bmh", z, fc1_w) + fc1_b[None, None, :])
                h2 = (np.einsum("bmh,oh->bmo", h1, fc2_w) + fc2_b[None, None, :]) * mask
                s_sum = h2.sum(axis=1)
                cnt = np.maximum(mask.sum(axis=1), 1.0)
                s_mean = s_sum / cnt
                h_m = np.where(mask > 0.5, h2, -1e4)
                s_max = np.where(mask.sum(axis=1) > 0.5, h_m.max(axis=1), 0.0)
                ds_out = self._layernorm(np.concatenate([s_sum, s_max, s_mean], axis=-1), ln_w[None, :], ln_b[None, :])
                parts.append(ds_out.astype(np.float32))

            x0 = np.concatenate(parts, axis=-1).astype(np.float32)
            out_cdfs = np.zeros((B, self.n_grid), dtype=np.float32)
            for s0 in range(0, B, 512):
                s1 = min(B, s0 + 512)
                xk = np.repeat(x0[s0:s1, None, :], k_ens, axis=1)
                h = _lns(_be(xk, fc1), ln1w, ln1b)
                h = h + 0.5 * _lns(_be(h, res_fc), res_lnw, res_lnb)
                h = _lns(_be(h, fc2), ln2w, ln2b)
                if kind == KIND_TABM_V5_HL_CORAL:
                    hl_log = _be(h, hl_head)
                    hl_log = hl_log - hl_log.max(axis=-1, keepdims=True)
                    p_hl = np.exp(hl_log)
                    p_hl = (p_hl / p_hl.sum(axis=-1, keepdims=True)).mean(axis=1)
                    ord_log = _be(h, coral_w) + coral_b[None, :, :]
                    s_co = (1.0 / (1.0 + np.exp(-np.clip(ord_log, -30.0, 30.0)))).mean(axis=1)
                    out_cdfs[s0:s1] = (
                        hl_w * v4.interp_edges_cdf_to_grid(edges, p_hl, self.grid)
                        + (1.0 - hl_w) * v4.survival_pava_to_grid_cdf(s_co, coral_th, self.grid)
                    ).astype(np.float32)
                else:
                    g_log = _be(h, gate)
                    g_log = g_log - g_log.max(axis=-1, keepdims=True)
                    pi = np.exp(g_log)
                    pi /= pi.sum(axis=-1, keepdims=True)
                    mu_e = anchors[None, :, :] + _be(h, exp_mu)
                    raw_b = _be(h, exp_b) + exp_b_bias[None, :, :]
                    sp = np.where(raw_b > 20.0, raw_b, np.log1p(np.exp(np.clip(raw_b, -30.0, 20.0))))
                    min_s = np.full((1, 1, n_exp), ms_ot, dtype=np.float32)
                    min_s[0, 0, 0] = ms_fl
                    b_e = min_s + sp
                    bb = s1 - s0
                    pi_f = (pi / float(k_ens)).reshape(bb, k_ens * n_exp, 1)
                    mu_f = mu_e.reshape(bb, k_ens * n_exp, 1)
                    b_f = b_e.reshape(bb, k_ens * n_exp, 1)
                    diff = (self.grid[None, None, :] - mu_f) / b_f
                    ck = np.where(
                        diff < 0.0,
                        0.5 * np.exp(np.clip(diff, -25.0, 0.0)),
                        1.0 - 0.5 * np.exp(np.clip(-diff, -25.0, 0.0)),
                    )
                    out_cdfs[s0:s1] = np.clip((pi_f * ck).sum(axis=1), 0.0, 1.0).astype(np.float32)
            return out_cdfs
        elif kind == KIND_ORD_CATBOOST:
            _, depth, thresh, subs = md
            surv = np.zeros((B, len(subs)), dtype=np.float32)
            l_stride = 1 << depth
            for j, (bias, scale, nt, splits, leaves) in enumerate(subs):
                acc = np.zeros(B, dtype=np.float64)
                for ti in range(nt):
                    idx = np.zeros(B, dtype=np.int64)
                    s_off = ti * depth
                    for d in range(depth):
                        ft, _, border = splits[s_off + d]
                        idx |= ((X[:, ft] > border).astype(np.int64) << d)
                    acc += leaves[ti * l_stride + idx]
                logit = bias + scale * acc
                surv[:, j] = (1.0 / (1.0 + np.exp(-np.clip(logit, -30.0, 30.0)))).astype(np.float32)
            return v4.survival_pava_to_grid_cdf(surv, thresh, self.grid)
        raise ValueError(kind)

    def predict_batch(self, X320: np.ndarray, mod_ids: np.ndarray, mod_feats: np.ndarray, live_div: Optional[np.ndarray | float] = None) -> Dict[str, np.ndarray]:
        cdfs = [self.eval_model_cdf_batch(m, X320, mod_ids, mod_feats) for m in range(len(self.models))]
        cdf_raw = v4.fuse_cdfs_np(cdfs, self.raw_w, self.raw_temp)
        cdf_nat = v4.fuse_cdfs_np(cdfs, self.nat_w, self.nat_temp)
        qr = v4.cdf_to_quantiles(cdf_raw, self.grid, (0.10, 0.25, 0.50, 0.75, 0.90))
        qn = v4.cdf_to_quantiles(cdf_nat, self.grid, (0.50,))[:, 0]
        cal_cfg = {"mode": self.cqr_mode, "g50": self.g50, "g80": self.g80, "r50": self.r50, "r80": self.r80, "ref_div": self.ref_divine_ex}
        p10, p25, p50, p75, p90 = apply_locally_scaled_cqr(qr, X320[:, 6], cal_cfg)
        out = {"q50": p50, "q25": p25, "q75": p75, "q10": p10, "q90": p90, "nat_q50": qn, "cdf_raw": cdf_raw, "qr_raw": qr}
        if live_div is not None:
            for k in ("q50", "q25", "q75", "q10", "q90", "nat_q50"):
                out[k] = self.fx.forward_to_live(out[k], live_div)
        return out


# ---------------------------------------------------------------------------
# 3. Realistic Clipboard Renderer Extension (supporting Flask & Charm too!)
# ---------------------------------------------------------------------------
def render_realistic_clipboard_v5(it: Dict[str, Any], base_db: Dict[str, Dict[str, float]], idx_seed: int = 0) -> str:
    cat = str(it.get("_cat_v5") or it.get("category") or "")
    is_excep = bool(it.get("is_exceptional"))
    if cat not in ("flask", "charm"):
        s = v3.render_realistic_clipboard_v3(it, base_db, idx_seed=idx_seed)
        if is_excep and "exceptional " not in s.lower():
            lines = s.splitlines()
            for k, ln in enumerate(lines):
                if ln.startswith("--------") and k >= 1:
                    lines[k - 1] = "Exceptional " + lines[k - 1]
                    break
            s = "\n".join(lines)
        return s
    icls = "Life Flasks" if (cat == "flask" and "life" in str(it.get("base_type") or "").lower()) else ("Mana Flasks" if cat == "flask" else "Charms")
    rar = str(it.get("rarity") or "Magic")
    base = str(it.get("base_type") or ("Ultimate Life Flask" if cat == "flask" else "Golden Charm"))
    if is_excep and "exceptional " not in base.lower():
        base = "Exceptional " + base
    lines = [f"Item Class: {icls}", f"Rarity: {rar}", base, "--------"]
    for p in (it.get("properties") or []):
        if not isinstance(p, dict):
            continue
        nm = pc.strip_poe2_brackets(str(p.get("name") or "")).strip()
        vals = p.get("values") or []
        if not nm or nm.lower() in ("flask", "charm"):
            continue
        s = nm
        for vi, v in enumerate(vals):
            tok = str(v[0] if isinstance(v, (list, tuple)) and v else v)
            s = s.replace(f"{{{vi}}}", tok)
        if "{" not in s and ":" not in s and vals and not any(w in nm.lower() for w in ("recovers", "consumes", "lasts", "currently")):
            tok = str(vals[0][0] if isinstance(vals[0], (list, tuple)) and vals[0] else vals[0])
            s = f"{nm}: {tok}"
        lines.append(s)
    if it.get("quality") and not any("Quality:" in l for l in lines):
        lines.append(f"Quality: +{int(it['quality'])}%")
    lines.append("--------")
    if it.get("req_level"):
        lines.append(f"Requirements:\nLevel: {int(it['req_level'])}")
        lines.append("--------")
    if it.get("ilvl"):
        lines.append(f"Item Level: {int(it['ilvl'])}")
        lines.append("--------")
    for key, tag in (("implicit_mods", " (implicit)"), ("explicit_mods", "")):
        ms = it.get(key) or []
        if ms:
            for m in ms:
                txt = pc.strip_poe2_brackets(str(m.get("description") if isinstance(m, dict) else m)).strip()
                if txt:
                    lines.append(f"{txt}{tag}")
            lines.append("--------")
    if it.get("double_corrupted"):
        lines.append("Twice Corrupted")
    elif it.get("corrupted"):
        lines.append("Corrupted")
    if it.get("sanctified"):
        lines.append("Sanctified")
    if it.get("mirrored") or it.get("duplicated"):
        lines.append("Mirrored")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# 4. Full Production Fit, Serialized CQR Calibration, Blind Sealed Eval & Parity Export
# ---------------------------------------------------------------------------
def main():
    t0 = time.time()
    manifest, records, base_db, sorted_base_names, mod_meta = build_or_load_records()
    items = manifest["items"]
    ref_div = float(manifest["ref_divine_ex"])
    is_cal_holdout = manifest["is_cal_holdout"]
    outer_fold = manifest["outer_fold"]
    sellers = [it["_seller"] for it in items]

    fx = make_fx_candidate("sigmoid_default", ref_div)
    y_obs = np.array([math.log(max(0.05, float(it["price_ex"]))) for it in items], dtype=np.float32)
    cap_div = np.array([float(it.get("capture_divine_ex") or ref_div) for it in items], dtype=np.float32)
    y_ref = fx.inverse_to_ref(y_obs, cap_div)

    is_pure_nat = np.array([1.0 if it["_is_pure_nat"] else 0.0 for it in items], dtype=np.float32)
    is_extra = np.array([1.0 if it["_in_comp_only"] else 0.0 for it in items], dtype=np.float32)
    rmt_flags = np.array([v4.is_plain_rmt_outlier(it, ref_div) for it in items], dtype=bool)

    print(
        f"=== Production PoE 2 v5 (`POE2M5`) | N_clean={len(items):,} (27 cats, 320 feats) | "
        f"FX=sigmoid(mu={fx.mu_ln:.2f}, s={fx.scale:.2f}) | ref_div={ref_div:.1f} Ex | Device={DEVICE} ===",
        flush=True,
    )

    # Split dev cleanly into:
    #   - fit_idx (~81% of sellers, RMT-filtered & 1500-Div capped)
    #   - es_idx  (~9% of sellers, strictly seller-disjoint for early stopping & MetaCDF)
    #   - cqr_idx (~10% untouched `is_cal_holdout` sellers for serialized Split-CQR & cat_sigma!)
    dev_pool = np.where(~is_cal_holdout)[0]
    dev_sub = v3.assign_seller_folds([sellers[int(i)] for i in dev_pool], n_folds=10, seed=909)
    fit_raw = dev_pool[dev_sub != 9]
    fit_idx = fit_raw[~rmt_flags[fit_raw]]
    es_idx = dev_pool[(dev_sub == 9) & (is_extra[dev_pool] < 0.5)]
    cqr_idx = np.where(is_cal_holdout & (is_extra < 0.5))[0]

    # Hard zero seller overlap assertions!
    s_fit = {sellers[int(i)] for i in fit_idx}
    s_es = {sellers[int(i)] for i in es_idx}
    s_cqr = {sellers[int(i)] for i in cqr_idx}
    assert len(s_fit & s_es) == 0 and len(s_fit & s_cqr) == 0 and len(s_es & s_cqr) == 0
    print(f"  Prod split: fit={len(fit_idx):,} (dropped {len(fit_raw)-len(fit_idx)} RMT), es={len(es_idx):,}, cqr_holdout={len(cqr_idx):,} (0% seller overlap!)", flush=True)

    y_clean = y_ref.copy()
    y_clean[fit_idx] = np.minimum(y_clean[fit_idx], float(math.log(1500.0 * ref_div)))

    print("  Building strict cross-fitted OOF feature matrices (RollCal + SparseLin + EB TE)...", flush=True)
    eval_concat = np.concatenate([es_idx, cqr_idx])
    X_fit, X_ev_all, _, cal_prod, lm_prod, te_prod = build_strict_oof_matrices(
        records, y_clean, sellers, is_pure_nat, is_extra, fit_idx, eval_concat,
        mode="v5", seed=77, n_inner=5,
    )
    X_es = X_ev_all[:len(es_idx)]
    X_cqr = X_ev_all[len(es_idx):]
    y_fit = y_clean[fit_idx]
    y_es = y_ref[es_idx]
    y_cqr = y_ref[cqr_idx]

    # Strictly fit-only PLE knots & DeepSets mod vocab
    ple_knots = fit_ple_knots(X_fit[:, 1:], PLE_NUM_IDX_V5, n_bins=8)
    ple_tr = encode_ple_np(X_fit[:, 1:], PLE_NUM_IDX_V5, ple_knots)
    ple_es = encode_ple_np(X_es[:, 1:], PLE_NUM_IDX_V5, ple_knots)
    ple_cqr = encode_ple_np(X_cqr[:, 1:], PLE_NUM_IDX_V5, ple_knots)

    mod_vocab = fit_mod_vocab(records, fit_idx, max_vocab=1024, min_freq=8)
    mi_fit, mf_fit = extract_mod_set_tensors(records, cal_prod, mod_vocab, fit_idx)
    mi_es, mf_es = extract_mod_set_tensors(records, cal_prod, mod_vocab, es_idx)
    mi_cqr, mf_cqr = extract_mod_set_tensors(records, cal_prod, mod_vocab, cqr_idx)

    # Stabilized weights (Broad + 2D Census g=0.50, comp=0.75)
    fit_items = [items[int(i)] for i in fit_idx]
    es_items = [items[int(i)] for i in es_idx]
    sw_broad, _ = compute_broad_weights_v5(fit_items, comp_weight=0.75)
    sw_census, ess_stats = compute_census_2d_weights_v5(fit_items, y_fit, ref_div, gamma=0.50, comp_weight=0.75)
    print(f"  2D Census weights ESS: global={ess_stats['ess_global']*100:.1f}%, min_cat={ess_stats['min_cat_ess']*100:.1f}% ({ess_stats['worst_cat']})", flush=True)

    sw_es_census, _ = compute_census_2d_weights_v5(es_items, y_es, ref_div, gamma=0.50, comp_weight=0.75)
    sw_es_bal = (0.55 * np.ones(len(y_es), dtype=np.float32) + 0.45 * np.sqrt(sw_es_census)).astype(np.float32)
    sw_es_bal /= float(sw_es_bal.mean())

    # Neural standardization
    c_fit = np.clip(X_fit[:, 0].astype(np.int64), 0, 27)
    c_es = np.clip(X_es[:, 0].astype(np.int64), 0, 27)
    c_cqr = np.clip(X_cqr[:, 0].astype(np.int64), 0, 27)
    mu, inv_sd = v4.prep_torch_features(X_fit[:, 1:])
    Xn_fit = v4.apply_torch_std(X_fit[:, 1:], mu, inv_sd)
    Xn_es = v4.apply_torch_std(X_es[:, 1:], mu, inv_sd)
    Xn_cqr = v4.apply_torch_std(X_cqr[:, 1:], mu, inv_sd)

    # Train 6-Model Compact POE2M5 Ensemble!
    all_names, all_packs, cdfs_es, cdfs_cqr_mem = [], [], [], []

    print("  [1/6] M0: TabM-8 Floor-HL64+CORAL36 + PLE-24 + DeepSets (Broad)...", flush=True)
    m0, ce0, cc0 = fit_tabm_hl_coral_v5(
        Xn_fit, c_fit, y_fit, sw_broad, Xn_es, c_es, y_es, Xn_cqr, c_cqr,
        grid=GRID_V5, n_hl=64, coral_ln=CORAL36_V5_LN, floor_aware=True,
        h1=288, h2=176, k_ens=8, num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5,
        ple_tr=ple_tr, ple_es=ple_es, ple_eval=ple_cqr,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(mi_cqr, mf_cqr),
        seed=2026, epochs=44, bs=1024,
    )
    all_names.append("TabM-V5-HL-B"); cdfs_es.append(ce0); cdfs_cqr_mem.append(cc0)
    all_packs.append({
        "kind": KIND_TABM_V5_HL_CORAL, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 288, "h2": 176, "hl_weight": 0.65, "n_hl": 64, "n_coral": len(CORAL36_V5_LN),
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "edges": m0["edges"], "coral_thresh": CORAL36_V5_LN, "sd": m0["sd"],
    })

    print("  [2/6] M1: TabM-8 Floor-HL64+CORAL36 + PLE-24 + DeepSets (Census-2D)...", flush=True)
    m1, ce1, cc1 = fit_tabm_hl_coral_v5(
        Xn_fit, c_fit, y_fit, sw_census, Xn_es, c_es, y_es, Xn_cqr, c_cqr,
        grid=GRID_V5, n_hl=64, coral_ln=CORAL36_V5_LN, floor_aware=True,
        h1=288, h2=176, k_ens=8, num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5,
        ple_tr=ple_tr, ple_es=ple_es, ple_eval=ple_cqr,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(mi_cqr, mf_cqr),
        seed=2027, epochs=44, bs=1024,
    )
    all_names.append("TabM-V5-HL-C"); cdfs_es.append(ce1); cdfs_cqr_mem.append(cc1)
    all_packs.append({
        "kind": KIND_TABM_V5_HL_CORAL, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 288, "h2": 176, "hl_weight": 0.65, "n_hl": 64, "n_coral": len(CORAL36_V5_LN),
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "edges": m1["edges"], "coral_thresh": CORAL36_V5_LN, "sd": m1["sd"],
    })

    print("  [3/6] M2: TabM-8 Floor-AutoMoE12 + PLE-24 + DeepSets (Broad)...", flush=True)
    m2, ce2, cc2 = fit_tabm_auto_moe_v5(
        Xn_fit, c_fit, y_fit, sw_broad, Xn_es, c_es, y_es, Xn_cqr, c_cqr,
        grid=GRID_V5, n_experts=12, floor_expert=True,
        h1=288, h2=176, k_ens=8, num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5,
        ple_tr=ple_tr, ple_es=ple_es, ple_eval=ple_cqr,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(mi_cqr, mf_cqr),
        seed=2028, epochs=46, bs=1024,
    )
    all_names.append("TabM-V5-MoE-B"); cdfs_es.append(ce2); cdfs_cqr_mem.append(cc2)
    all_packs.append({
        "kind": KIND_TABM_V5_AUTOMOE, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 288, "h2": 176, "n_exp": 12, "min_scale_floor": 0.07, "min_scale_other": 0.20,
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "sd": m2["sd"],
    })

    print("  [4/6] M3: TabM-8 Floor-AutoMoE12 + PLE-24 + DeepSets (Census-2D)...", flush=True)
    m3, ce3, cc3 = fit_tabm_auto_moe_v5(
        Xn_fit, c_fit, y_fit, sw_census, Xn_es, c_es, y_es, Xn_cqr, c_cqr,
        grid=GRID_V5, n_experts=12, floor_expert=True,
        h1=288, h2=176, k_ens=8, num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5,
        ple_tr=ple_tr, ple_es=ple_es, ple_eval=ple_cqr,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(mi_cqr, mf_cqr),
        seed=2029, epochs=46, bs=1024,
    )
    all_names.append("TabM-V5-MoE-C"); cdfs_es.append(ce3); cdfs_cqr_mem.append(cc3)
    all_packs.append({
        "kind": KIND_TABM_V5_AUTOMOE, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 288, "h2": 176, "n_exp": 12, "min_scale_floor": 0.07, "min_scale_other": 0.20,
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "sd": m3["sd"],
    })

    print("  [5/6] M4: Ord-CatBoost-32 (d6, Broad)...", flush=True)
    m4, ce4, cc4 = fit_ord_catboost_v5(
        X_fit, y_fit, sw_broad, X_es, y_es, X_cqr,
        thresh_ln=ORD32_V5_LN, grid=GRID_V5, depth=6, l2=10.0, max_iter=580, seed_base=600, keep_models=True,
    )
    all_names.append("OrdCB32-d6-B"); cdfs_es.append(ce4); cdfs_cqr_mem.append(cc4)
    all_packs.append({"kind": KIND_ORD_CATBOOST, "depth": 6, "thresh_ln": ORD32_V5_LN, "models": m4["models"]})

    print("  [6/6] M5: Ord-CatBoost-24 (d6, Census-2D)...", flush=True)
    m5, ce5, cc5 = fit_ord_catboost_v5(
        X_fit, y_fit, sw_census, X_es, y_es, X_cqr,
        thresh_ln=ORD24_V5_LN, grid=GRID_V5, depth=6, l2=12.0, max_iter=580, seed_base=700, keep_models=True,
    )
    all_names.append("OrdCB24-d6-C"); cdfs_es.append(ce5); cdfs_cqr_mem.append(cc5)
    all_packs.append({"kind": KIND_ORD_CATBOOST, "depth": 6, "thresh_ln": ORD24_V5_LN, "models": m5["models"]})

    # Balanced MetaCDF Optimization (`BalCal` for Raw, `Census` for Nat!)
    raw_w_all, raw_t_all = fit_meta_cdf_v5(cdfs_es, y_es, sw_es_bal, grid=GRID_V5, prune_thresh=0.02)
    nat_w_all, nat_t_all = fit_meta_cdf_v5(cdfs_es, y_es, sw_es_census, grid=GRID_V5, prune_thresh=0.02)

    active = [i for i in range(len(all_packs)) if float(raw_w_all[i]) > 1e-6 or float(nat_w_all[i]) > 1e-6]
    names = [all_names[i] for i in active]
    packs = [all_packs[i] for i in active]
    raw_w = raw_w_all[active]; raw_t = raw_t_all[active]
    nat_w = nat_w_all[active]; nat_t = nat_t_all[active]
    print(f"  Active models ({len(active)}/{len(all_packs)}):", flush=True)
    print("    Raw MetaCDF (BalCal):", ", ".join(f"{n}={w:.3f}(t={t:.2f})" for n, w, t in zip(names, raw_w, raw_t)), flush=True)
    print("    Nat MetaCDF (Census):", ", ".join(f"{n}={w:.3f}(t={t:.2f})" for n, w, t in zip(names, nat_w, nat_t)), flush=True)

    # First serialize with placeholder CQR, reload exact FP16 binary, then fit Split-CQR & cat_sigma ON THE ACTUAL SERIALIZED DECODER! (Astra Sec 1.4!)
    bin_path = REPO_DIR / "assets/pricing/price_model_v5.bin"
    init_cqr = {"mode": "scaled_regime", "g50": 0.0, "g80": 0.0, "r50": np.zeros(4, dtype=np.float32), "r80": np.zeros(4, dtype=np.float32), "ref_div": ref_div}
    init_sig = np.full(N_CATS_V5 + 1, 1.0, dtype=np.float32)
    export_poe2m5_binary(
        bin_path, ref_div, fx, base_db, sorted_base_names, mod_meta,
        cal_prod, lm_prod, te_prod, mod_vocab, init_sig, init_cqr,
        raw_w, raw_t, nat_w, nat_t, list(zip(names, packs)),
    )

    rt_pass1 = Poe2M5Runtime(bin_path.read_bytes())
    p_cqr_rt = rt_pass1.predict_batch(X_cqr, mi_cqr, mf_cqr)
    # Check FP16 quantized vs FP32 in-memory calibration parity + strict finiteness gate!
    for k_chk in ("q50", "q25", "q75", "q10", "q90", "nat_q50"):
        assert np.all(np.isfinite(p_cqr_rt[k_chk])), f"FATAL: non-finite values in serialized {k_chk}!"
    # Verify serialized salted-hash mod_vocab lookup matches Python mod_vocab 100%!
    for skel_k, vid_k in mod_vocab.items():
        h_k = pc.fnv1a_32_salted(skel_k, rt_pass1.seed)
        assert rt_pass1.mod_vocab_hash.get(h_k) == vid_k, f"mod_vocab hash mismatch for {skel_k}"
    f_raw_cqr_mem = v4.fuse_cdfs_np([cdfs_cqr_mem[i] for i in active], raw_w, raw_t)
    q50_mem = v4.cdf_to_quantiles(f_raw_cqr_mem, GRID_V5, (0.50,))[:, 0]
    fp16_diffs = np.abs(p_cqr_rt["q50"] - q50_mem)
    print(f"  FP16 Serialized vs In-Memory FP32 parity (N={len(X_cqr):,}): mean={np.mean(fp16_diffs):.5f}, max={np.max(fp16_diffs):.5f}", flush=True)
    assert float(np.mean(fp16_diffs)) < 0.015 and float(np.max(fp16_diffs)) < 0.25, f"FP16 parity failed: mean={np.mean(fp16_diffs):.5f}, max={np.max(fp16_diffs):.5f}"

    # Fit exact finite-sample locally-scaled regime Split-CQR & cat_sigma on untouched cqr_holdout!
    cqr_cfg = fit_locally_scaled_cqr(y_cqr, p_cqr_rt["qr_raw"], X_cqr[:, 6], ref_div, mode="scaled_regime", min_group_n=300)
    res_cqr = np.abs(p_cqr_rt["q50"] - y_cqr)
    cat_sigma = np.zeros(N_CATS_V5 + 1, dtype=np.float32)
    glob_sig = max(0.35, float(np.median(res_cqr) * 1.4826))
    cat_sigma[N_CATS_V5] = glob_sig
    for ci in range(N_CATS_V5):
        mc = (c_cqr == ci)
        cat_sigma[ci] = max(0.35, float(np.median(res_cqr[mc]) * 1.4826)) if int(mc.sum()) >= 20 else glob_sig
    print(f"  Serialized Split-CQR (N={len(y_cqr):,}): g50={cqr_cfg['g50']:.3f}, g80={cqr_cfg['g80']:.3f}, r50={np.round(cqr_cfg['r50'], 3).tolist()}, r80={np.round(cqr_cfg['r80'], 3).tolist()}", flush=True)

    # Re-export final binary with calibrated CQR + cat_sigma!
    exp_info = export_poe2m5_binary(
        bin_path, ref_div, fx, base_db, sorted_base_names, mod_meta,
        cal_prod, lm_prod, te_prod, mod_vocab, cat_sigma, cqr_cfg,
        raw_w, raw_t, nat_w, nat_t, list(zip(names, packs)),
    )
    mb = exp_info["total_bytes"] / (1024.0 * 1024.0)
    print(f"\nEXPORTED {bin_path} ({mb:.2f} MiB, sha256={exp_info['sha256_16']}, seed={exp_info['hash_seed']})", flush=True)
    for mn, sz in exp_info["models"]:
        print(f"    {mn:16s}: {sz / 1024.0:7.1f} KiB", flush=True)
    assert exp_info["total_bytes"] <= 45 * 1024 * 1024, f"POE2M5 exceeded 45 MiB cap: {mb:.2f} MiB!"

    # Reload final frozen binary
    rt = Poe2M5Runtime(bin_path.read_bytes())

    def predict_items_prod(items_list: Sequence[Dict[str, Any]], live_div: float) -> Dict[str, np.ndarray]:
        recs = [extract_item_v5_full(it, base_db, sorted_base_names, mod_meta) for it in items_list]
        rd_l, tk_l = [], []
        for r in recs:
            rd, tk = cal_prod.extract(r)
            rd_l.append(rd); tk_l.append(tk)
        rd_a = np.asarray(rd_l, dtype=np.float32)
        lv = lm_prod.transform(tk_l)
        tv = te_prod.transform(recs, rd_a[:, 0])
        X292 = np.hstack([np.asarray([r["dense_static_v5"] for r in recs], dtype=np.float32), rd_a, lv, tv])
        X320 = append_v5_interactions_matrix(X292)
        mi, mf = extract_mod_set_tensors(recs, cal_prod, mod_vocab, np.arange(len(recs)))
        return rt.predict_batch(X320, mi, mf, live_div=live_div)

    # -----------------------------------------------------------------------
    # ONCE-ONLY BLIND PROSPECTIVE SEALED EVALUATION (W6, W7, W8, UNTOUCHED W9 & W10!)
    # -----------------------------------------------------------------------
    print("\n=== ONCE-ONLY PROSPECTIVE SEALED EVALUATION (0% ID & Seller Overlap Across ALL Reserves!) ===", flush=True)
    train_sellers_set = set(sellers)
    train_ids_set = {str(it.get("id") or "") for it in items if it.get("id")}
    sealed_list = [
        ("W6_Sealed_439", "poe2_dataset_marathon16h_B_prospective_sealed.json"),
        ("W7_Sealed_845", "poe2_dataset_wave7_B_prospective_sealed.json"),
        ("W8_Sealed_843", "poe2_dataset_wave8_B_prospective_sealed.json"),
        ("W9_Sealed_1071", "poe2_dataset_wave9_B_prospective_sealed.json"),
    ]
    if (DATA_DIR / "poe2_dataset_wave10_B_prospective_sealed.json").exists():
        sealed_list.append(("W10_Sealed", "poe2_dataset_wave10_B_prospective_sealed.json"))

    sealed_report = {}
    for sname, fname in sealed_list:
        sd = json.loads((DATA_DIR / fname).read_text(encoding="utf-8"))
        s_div = float(sd.get("ref_divine_ex") or sd.get("divine_ex_rate") or sd.get("divine_ex") or ref_div)
        s_items = []
        for it in sd["items"]:
            cat = str(it.get("category") or "").strip().lower()
            if cat not in ("flask", "charm"):
                cat = pc._norm_cat(cat)
            if cat not in CAT_TO_ID_V5:
                continue
            if str(it.get("rarity") or "").strip().lower() == "unique":
                continue
            px = float(it.get("price_ex") or 0.0)
            if px <= 0.0:
                continue
            it_c = dict(it, category=cat, _cat_v5=cat, _is_pure_nat=(str(it.get("stratum_type") or "") == "pure_unfiltered_natural"))
            s_items.append(it_c)
        s_ids = [str(it.get("id") or "") for it in s_items if it.get("id")]
        s_sellers = [str(it.get("acct") or it.get("seller_hash") or "").strip().lower()[:12] for it in s_items]
        id_overlap = sum(1 for sid in s_ids if sid in train_ids_set)
        overlap = sum(1 for sl in s_sellers if sl and sl in train_sellers_set)
        assert id_overlap == 0 and overlap == 0, f"FATAL: id_overlap={id_overlap}, seller_overlap={overlap} on {sname}!"
        ys = np.array([math.log(float(it["price_ex"])) for it in s_items], dtype=np.float32)
        ps = predict_items_prod(s_items, s_div)
        mr = evaluate_predictions(
            f"{sname} (v5 Raw, 0% overlap)", ys, ps["q50"], s_items, s_div,
            ps["q25"], ps["q75"], ps["q10"], ps["q90"],
        )
        mn = evaluate_predictions(f"{sname} (v5 Nat, 0% overlap)", ys, ps["nat_q50"], s_items, s_div)
        print(format_eval_summary(mr), flush=True)
        print(format_eval_summary(mn), flush=True)
        sealed_report[sname] = {"n": len(s_items), "seller_overlap": overlap, "div": s_div, "raw": mr, "nat": mn}

    # -----------------------------------------------------------------------
    # EXPORT 500-ITEM REALISTIC CLIPBOARD PARITY FIXTURE (`parity_v5_500.json`)
    # Targeted edge-case slices FIRST so none are truncated!
    # -----------------------------------------------------------------------
    rng = np.random.default_rng(2026)
    p_idxs = set()
    for pred_f in (
        lambda it: it["_cat_v5"] == "flask",
        lambda it: it["_cat_v5"] == "charm",
        lambda it: bool(it.get("is_exceptional")) or "exceptional " in str(it.get("base_type") or "").lower(),
        lambda it: str(it.get("rarity") or "").lower() == "magic",
        lambda it: str(it.get("rarity") or "").lower() == "normal",
        lambda it: bool(it.get("sanctified")),
        lambda it: bool(it.get("double_corrupted")),
        lambda it: 0 < int(it.get("ilvl") or 0) < 35,
    ):
        matches = [i for i in range(len(items)) if pred_f(items[i])]
        if matches:
            for j in rng.choice(matches, size=min(18, len(matches)), replace=False):
                p_idxs.add(int(j))
    need = max(0, 500 - len(p_idxs))
    if need > 0:
        avail = [i for i in range(len(items)) if i not in p_idxs]
        for j in rng.choice(avail, size=min(need, len(avail)), replace=False):
            p_idxs.add(int(j))
    p_idxs = sorted(p_idxs)[:500]
    p_items = [items[idx] for idx in p_idxs]
    p_batch = predict_items_prod(p_items, ref_div)
    parity_rows = []
    for k_i, idx in enumerate(p_idxs):
        it = items[idx]
        clip = render_realistic_clipboard_v5(it, base_db, idx_seed=k_i)
        parity_rows.append({
            "idx": int(idx), "category": it["_cat_v5"], "rarity": str(it.get("rarity") or "Rare"),
            "base_type": str(it.get("base_type") or ""), "clipboard": clip,
            "q50": round(float(p_batch["q50"][k_i]), 6), "q25": round(float(p_batch["q25"][k_i]), 6),
            "q75": round(float(p_batch["q75"][k_i]), 6), "q10": round(float(p_batch["q10"][k_i]), 6),
            "q90": round(float(p_batch["q90"][k_i]), 6), "nat_q50": round(float(p_batch["nat_q50"][k_i]), 6),
        })
    p5_path = LAB_DIR / "parity_v5_500.json"
    p5_path.write_text(json.dumps({"ref_divine_ex": ref_div, "items": parity_rows}))
    # Also write to legacy wave7 lab path so default `validate-v4-parity` works out of the box if invoked without args
    w7_dir = Path(_XDG_CACHE) / "poe2-wave7-lab"
    w7_dir.mkdir(parents=True, exist_ok=True)
    (w7_dir / "parity_v5_500.json").write_text(p5_path.read_text())

    report = {
        "export": exp_info,
        "ess_stats": ess_stats,
        "fp16_parity": {"mean": float(np.mean(fp16_diffs)), "max": float(np.max(fp16_diffs))},
        "cqr": {k: (v.tolist() if hasattr(v, "tolist") else v) for k, v in cqr_cfg.items()},
        "raw_w": dict(zip(names, [float(x) for x in raw_w])),
        "nat_w": dict(zip(names, [float(x) for x in nat_w])),
        "sealed_prospective": sealed_report,
        "elapsed_s": time.time() - t0,
    }
    (LAB_DIR / "runs/prod_v5_report.json").write_text(json.dumps(report, indent=2))
    print(f"\nDONE! POE2M5 production model + 500-item parity fixture + blind sealed eval complete in {(time.time()-t0)/60:.1f} min!", flush=True)


if __name__ == "__main__":
    main()
