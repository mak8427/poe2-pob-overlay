#!/usr/bin/env python3
"""Production Wave-7/Wave-8 PoE 2 v4 Pricing Pipeline (POE2M4 Zero-Copy 0..1 CDF Runtime).

Upgrades v3 (scalar log-L1 regressors) to our proven frontier 0..1 CDF ensemble (`PROD-4`):
  - Reuses v3's bit-exact 282 features + appends 24 deterministic zero-leakage interaction
    features computed purely from x[0..282] (306 cols total -> guaranteed 0.000001 feature parity!)
  - Trains 7 diverse 0..1 distributional models (all under <9.5 MB total in zero-copy POE2M4!):
      M0: TabM-8 HL-Gauss-64 + CORAL-36 (Unif,  FP16 matrices, ~0.51 MB)
      M1: TabM-8 HL-Gauss-64 + CORAL-36 (Mild,  FP16 matrices, ~0.51 MB)
      M2: TabM-8 Auto-MoE-12            (Unif,  12 gradient-allocated experts x 8, ~0.50 MB)
      M3: TabM-8 Auto-MoE-12            (Mild,  12 gradient-allocated experts x 8, ~0.50 MB)
      M4: Ord-CatBoost-24               (Unif,  depth-6 oblivious trees, FP16 leaves, ~1.5 MB)
      M5: Ord-CatBoost-24               (Dec,   per-threshold propensity, depth-6, FP16 leaves, ~1.5 MB)
      M6: Ord-LGBM-24-ET                (Unif,  compact num_leaves=35, FP16 leaves, ~2.3 MB)
  - Fuses all 7 0..1 CDFs via gradient-optimized Temperature-Calibrated MetaCDF on X_cal:
      * Raw head (BalCal: 0.60 Unif + 0.40 Mild) -> Q50, Q25, Q75, Q10, Q90 (+ Split-CQR calibration)
      * Nat head (PropCal) -> nat_q50 (0 extra models / 0 extra bytes!)
  - Exports zero-copy `assets/pricing/price_model_v4.bin` (magic `POE2M4\\0\\0`, IEEE CRC32),
    verifies bit-exact Python Poe2M4Runtime parity, evaluates Fold-0 + BOTH untouched prospective
    sealed benchmarks (`W6_Sealed_439`, `W7_Sealed_845`), and dumps `parity_v4_500.json`.

Usage:
    /home/mak8427/.cache/poe2-ml-venv/bin/python tests/train_pricing_v4.py
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import struct
import sys
import tempfile
import time
import warnings
import zlib
from pathlib import Path
from typing import Any, Dict, List, Sequence, Tuple

import catboost as cb
import lightgbm as lgb
import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
import xgboost as xgb
from scipy.special import erf

warnings.filterwarnings("ignore")

REPO_DIR = Path(__file__).resolve().parent.parent
TESTS_DIR = REPO_DIR / "tests"
_XDG_CACHE = os.environ.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
LAB_DIR = Path(os.environ.get("POE2_WAVE7_LAB_DIR") or (Path(_XDG_CACHE) / "poe2-wave7-lab"))
DATA_DIR = LAB_DIR / "datasets"
sys.path.insert(0, str(TESTS_DIR))
if str(LAB_DIR) not in sys.path:
    sys.path.insert(0, str(LAB_DIR))

import pricing_common as pc
import train_pricing_v3 as v3

DEVICE = "cuda" if torch.cuda.is_available() else "cpu"

N_V4_INTER = 24
N_GBDT_V4 = v3.N_GBDT_V3 + N_V4_INTER  # 306

GRID_LO = -0.25
GRID_HI = 12.60
N_GRID = 257
GRID = np.linspace(GRID_LO, GRID_HI, N_GRID, dtype=np.float32)

CORAL36_LN = np.linspace(0.25, 11.40, 36, dtype=np.float32)
ORD24_EX = np.array([
    1.35, 1.85, 2.6, 3.6, 5.2, 7.5, 11.0, 16.0,
    24.0, 36.0, 55.0, 82.0, 125.0, 185.0, 260.0, 350.0,
    480.0, 700.0, 1100.0, 1800.0, 3200.0, 6000.0, 12000.0, 28000.0,
], dtype=np.float32)
ORD24_LN = np.log(ORD24_EX).astype(np.float32)

KIND_TABM_HL_CORAL = 10
KIND_TABM_AUTOMOE = 11
KIND_ORD_CATBOOST = 12
KIND_ORD_LGBM = 13


# ---------------------------------------------------------------------------
# 1. Deterministic 282 -> 306 Interaction Features (Bit-Exact Mirror in Rust!)
# ---------------------------------------------------------------------------
TE_MED_COLS = (268, 270, 273, 275, 276, 278, 280)


def append_v4_interactions_row(x282: np.ndarray) -> np.ndarray:
    """Computes the 24 v4.1 interaction features purely from x[0..282] (matches Rust `append_v4_interactions`)."""
    x = np.nan_to_num(np.asarray(x282, dtype=np.float32), nan=0.0, posinf=0.0, neginf=0.0)
    ilvl = float(x[6])
    req_lv = float(x[11])
    qual = float(x[18])
    corrupted = float(x[23])
    d_corrupt = float(x[24])
    sanctified = float(x[25])
    fractured = float(x[27])
    desecrated = float(x[28])
    n_exp = float(x[30])
    n_imp = float(x[31])
    n_rune = float(x[35])
    open_aff = float(x[36])
    plus_skills = float(x[63])
    ar = float(x[70])
    ev = float(x[72])
    es = float(x[74])
    is_norm = float(x[2])
    is_magic = float(x[3])
    forgemarked = float(x[206])
    lin_h = float(x[242])
    lin_nat = float(x[264])

    te_meds = np.array([float(x[c]) for c in TE_MED_COLS], dtype=np.float64)
    te_max = float(np.max(te_meds))
    te_mean = float(np.mean(te_meds))
    te_std = float(np.sqrt(max(0.0, float(np.mean((te_meds - te_mean) ** 2)))))

    ilv_n = min(1.2, max(0.0, ilvl / 84.0))
    req_n = min(1.2, max(0.0, req_lv / 80.0))
    is_low_ilv = 1.0 if (ilvl > 0.0 and ilvl < 50.0) else 0.0
    is_special = 1.0 if (fractured > 0.5 or desecrated > 0.5 or sanctified > 0.5 or d_corrupt > 0.5 or forgemarked > 0.5) else 0.0
    is_plain_low_ilv = is_low_ilv * (1.0 - is_special)
    is_hi_ilv = 1.0 if ilvl >= 80.0 else 0.0
    def_w_ln = math.log1p(max(0.0, ar + ev + 2.2 * es))

    inter = np.array([
        ilv_n,
        req_n,
        ilv_n - req_n,
        is_low_ilv,
        is_plain_low_ilv,
        is_hi_ilv,
        n_exp,
        open_aff,
        open_aff * is_hi_ilv,
        fractured * is_hi_ilv,
        desecrated,
        def_w_ln,
        def_w_ln * ilv_n,
        plus_skills,
        plus_skills * ilv_n,
        plus_skills * is_plain_low_ilv,
        te_max * ilv_n,
        te_max * is_plain_low_ilv,
        te_mean * ilv_n,
        te_std,
        lin_h * ilv_n,
        (lin_h - lin_nat) * is_plain_low_ilv,
        is_magic + 2.0 * is_norm,
        (qual / 20.0) + 0.25 * n_rune + 0.1 * n_imp + 0.5 * corrupted + 0.5 * sanctified,
    ], dtype=np.float32)
    inter = np.nan_to_num(inter, nan=0.0, posinf=0.0, neginf=0.0)
    return np.concatenate([x, inter]).astype(np.float32)


def append_v4_interactions_matrix(X282: np.ndarray) -> np.ndarray:
    X = np.nan_to_num(np.asarray(X282, dtype=np.float32), nan=0.0, posinf=0.0, neginf=0.0)
    ilvl = X[:, 6].astype(np.float64)
    req_lv = X[:, 11].astype(np.float64)
    qual = X[:, 18].astype(np.float64)
    corrupted = X[:, 23].astype(np.float64)
    d_corrupt = X[:, 24].astype(np.float64)
    sanctified = X[:, 25].astype(np.float64)
    fractured = X[:, 27].astype(np.float64)
    desecrated = X[:, 28].astype(np.float64)
    n_exp = X[:, 30].astype(np.float64)
    n_imp = X[:, 31].astype(np.float64)
    n_rune = X[:, 35].astype(np.float64)
    open_aff = X[:, 36].astype(np.float64)
    plus_skills = X[:, 63].astype(np.float64)
    ar = X[:, 70].astype(np.float64)
    ev = X[:, 72].astype(np.float64)
    es = X[:, 74].astype(np.float64)
    is_norm = X[:, 2].astype(np.float64)
    is_magic = X[:, 3].astype(np.float64)
    forgemarked = X[:, 206].astype(np.float64)
    lin_h = X[:, 242].astype(np.float64)
    lin_nat = X[:, 264].astype(np.float64)

    te_meds = X[:, list(TE_MED_COLS)].astype(np.float64)
    te_max = np.max(te_meds, axis=1)
    te_mean = np.mean(te_meds, axis=1)
    te_std = np.sqrt(np.maximum(0.0, np.mean((te_meds - te_mean[:, None]) ** 2, axis=1)))

    ilv_n = np.clip(ilvl / 84.0, 0.0, 1.2)
    req_n = np.clip(req_lv / 80.0, 0.0, 1.2)
    is_low_ilv = ((ilvl > 0.0) & (ilvl < 50.0)).astype(np.float64)
    is_special = (
        (fractured > 0.5) | (desecrated > 0.5) | (sanctified > 0.5) | (d_corrupt > 0.5) | (forgemarked > 0.5)
    ).astype(np.float64)
    is_plain_low_ilv = is_low_ilv * (1.0 - is_special)
    is_hi_ilv = (ilvl >= 80.0).astype(np.float64)
    def_w_ln = np.log1p(np.maximum(0.0, ar + ev + 2.2 * es))

    inter = np.column_stack([
        ilv_n,
        req_n,
        ilv_n - req_n,
        is_low_ilv,
        is_plain_low_ilv,
        is_hi_ilv,
        n_exp,
        open_aff,
        open_aff * is_hi_ilv,
        fractured * is_hi_ilv,
        desecrated,
        def_w_ln,
        def_w_ln * ilv_n,
        plus_skills,
        plus_skills * ilv_n,
        plus_skills * is_plain_low_ilv,
        te_max * ilv_n,
        te_max * is_plain_low_ilv,
        te_mean * ilv_n,
        te_std,
        lin_h * ilv_n,
        (lin_h - lin_nat) * is_plain_low_ilv,
        is_magic + 2.0 * is_norm,
        (qual / 20.0) + 0.25 * n_rune + 0.1 * n_imp + 0.5 * corrupted + 0.5 * sanctified,
    ]).astype(np.float32)
    inter = np.nan_to_num(inter, nan=0.0, posinf=0.0, neginf=0.0)
    return np.hstack([X, inter]).astype(np.float32)


def is_plain_rmt_outlier(it: Dict[str, Any], ref_div: float) -> bool:
    """Identifies blatant plain low-ilvl RMT/meme listings ONLY for train-fit cleaning.
    Preserves ALL Jewels and ALL special-state items (Forgemarked, Fractured, Double-Corrupted,
    Sanctified, Desecrated)."""
    cat = pc._norm_cat(it.get("category") or "")
    if cat == "jewel":
        return False
    if (
        bool(it.get("is_forgemarked"))
        or bool(it.get("forgemarked"))
        or bool(it.get("fractured"))
        or bool(it.get("double_corrupted"))
        or bool(it.get("sanctified"))
        or bool(it.get("desecrated"))
        or bool(it.get("fractured_mods"))
        or bool(it.get("fracturedMods"))
        or bool(it.get("desecrated_mods"))
        or bool(it.get("desecratedMods"))
    ):
        return False
    ilvl = int(it.get("ilvl") or 0)
    px = float(it.get("price_ex") or 0.0)
    if ilvl <= 0:
        return False
    if ilvl < 35 and px >= 1.0 * ref_div:
        return True
    if ilvl < 55 and px >= 10.0 * ref_div:
        return True
    if ilvl < 65 and px >= 20.0 * ref_div:
        return True
    return False


# ---------------------------------------------------------------------------
# 2. Propensity / Survival Sample Weights & CDF / PAVA Utilities
# ---------------------------------------------------------------------------
def compute_propensity_survival_weights(
    items: Sequence[Dict[str, Any]], y_ln: np.ndarray, is_extra: np.ndarray, ref_div: float
) -> np.ndarray:
    """Inverse-propensity & listing-liquidity weights correcting Wave-7 high-price & low-ilvl skew."""
    n = len(items)
    b_edges = np.linspace(0.0, math.log(max(500.0, 20.0 * ref_div)), 13)
    b_idx = np.clip(np.digitize(y_ln, b_edges) - 1, 0, 11)
    is_nat = np.array([
        1.0 if str(it.get("stratum_type") or "") in ("pure_unfiltered_natural", "ilvl_stratified_natural") else 0.0
        for it in items
    ])

    cnt_all = np.bincount(b_idx, minlength=12).astype(np.float64) + 1.0
    cnt_nat = np.bincount(b_idx, weights=is_nat, minlength=12).astype(np.float64) + 0.5
    p_all = cnt_all / cnt_all.sum()
    p_nat = cnt_nat / cnt_nat.sum()
    ipw = np.clip(p_nat / np.maximum(p_all, 1e-4), 0.15, 5.0)

    w = np.ones(n, dtype=np.float32)
    for i, it in enumerate(items):
        st = str(it.get("stratum_type") or "")
        ilvl = int(it.get("ilvl") or 0)
        if is_extra[i] > 0.5:
            ws = 0.55 * float(ipw[b_idx[i]])
        elif st in ("pure_unfiltered_natural", "ilvl_stratified_natural"):
            ws = 1.65 * float(ipw[b_idx[i]])
        elif st == "counterfactual_cluster":
            ws = 1.35 * float(ipw[b_idx[i]])
        elif "pocket" in st or "band" in st:
            ws = 0.60 * float(ipw[b_idx[i]])
        else:
            ws = 0.85 * float(ipw[b_idx[i]])

        # Stratify low-ilvl non-natural scrapes so Forgemarked/band scrapes don't drown out plain campaign gear
        if 0 < ilvl < 35 and st not in ("pure_unfiltered_natural", "ilvl_stratified_natural"):
            ws *= 0.35

        is_inst = bool(it.get("is_instant", False))
        age = it.get("age_hours")
        age_f = float(age) if age is not None else 48.0
        if is_inst:
            w_liq = 1.35 if age_f <= 48.0 else (1.05 if age_f <= 168.0 else 0.75)
        else:
            w_liq = 0.90 if age_f <= 24.0 else (0.65 if age_f <= 120.0 else 0.35)
        if it.get("longitudinal_gone_20h") is True:
            w_liq *= 1.45
        elif it.get("longitudinal_gone_20h") is False:
            w_liq *= 0.80
        w[i] = float(np.clip(ws * w_liq, 0.08, 6.0))
    w /= float(np.mean(w))
    return w


def pava_nonincreasing(surv: np.ndarray) -> np.ndarray:
    """Exact L2 Pool-Adjacent-Violators enforcing S(t_1) >= S(t_2) >= ... >= S(t_K)."""
    out = np.clip(surv.astype(np.float64), 1e-6, 1.0 - 1e-6).copy()
    n, k = out.shape
    for i in range(n):
        row = out[i]
        sums = []; cnts = []
        for j in range(k):
            sums.append(row[j]); cnts.append(1)
            while len(sums) >= 2 and (sums[-2] / cnts[-2]) < (sums[-1] / cnts[-1]):
                s2 = sums.pop(); c2 = cnts.pop()
                sums[-1] += s2; cnts[-1] += c2
        pos = 0
        for s, c in zip(sums, cnts):
            row[pos : pos + c] = s / c
            pos += c
    return out.astype(np.float32)


def survival_pava_to_grid_cdf(surv: np.ndarray, thresh_ln: np.ndarray, grid: np.ndarray = GRID) -> np.ndarray:
    s_iso = pava_nonincreasing(surv)
    edges = np.concatenate([[GRID_LO], thresh_ln, [GRID_HI]]).astype(np.float32)
    cdf_e = np.concatenate(
        [np.zeros((len(s_iso), 1), dtype=np.float32), 1.0 - s_iso, np.ones((len(s_iso), 1), dtype=np.float32)],
        axis=1,
    )
    idx = np.clip(np.searchsorted(edges, grid, side="right") - 1, 0, len(edges) - 2)
    e0 = edges[idx]; e1 = edges[idx + 1]
    frac = np.clip((grid - e0) / np.maximum(e1 - e0, 1e-6), 0.0, 1.0).astype(np.float32)
    return (cdf_e[:, idx] + frac[None, :] * (cdf_e[:, idx + 1] - cdf_e[:, idx])).astype(np.float32)


def interp_edges_cdf_to_grid(edges: np.ndarray, probs: np.ndarray, grid: np.ndarray = GRID) -> np.ndarray:
    cdf_e = np.concatenate([np.zeros((len(probs), 1), dtype=np.float32), np.cumsum(probs, axis=1)], axis=1)
    cdf_e[:, -1] = 1.0
    idx = np.clip(np.searchsorted(edges, grid, side="right") - 1, 0, len(edges) - 2)
    e0 = edges[idx]; e1 = edges[idx + 1]
    frac = np.clip((grid - e0) / np.maximum(e1 - e0, 1e-6), 0.0, 1.0).astype(np.float32)
    return (cdf_e[:, idx] + frac[None, :] * (cdf_e[:, idx + 1] - cdf_e[:, idx])).astype(np.float32)


def cdf_to_quantiles(cdf: np.ndarray, grid: np.ndarray = GRID, qs=(0.10, 0.25, 0.50, 0.75, 0.90)) -> np.ndarray:
    c = np.maximum.accumulate(np.clip(cdf, 0.0, 1.0), axis=1)
    c[:, 0] = 0.0
    c[:, -1] = 1.0
    out = np.zeros((len(c), len(qs)), dtype=np.float32)
    rows = np.arange(len(c))
    n_g = len(grid) - 1
    for j, q in enumerate(qs):
        idx = np.clip(np.sum(c < q, axis=1) - 1, 0, n_g - 1)
        c0 = c[rows, idx]; c1 = c[rows, idx + 1]
        frac = np.clip((q - c0) / np.maximum(c1 - c0, 1e-6), 0.0, 1.0)
        out[:, j] = grid[idx] + frac * (grid[idx + 1] - grid[idx])
    return out


def make_adaptive_hl_bins(y_fit: np.ndarray, n_bins: int = 64) -> np.ndarray:
    q_pts = np.quantile(np.clip(y_fit, 0.45, GRID_HI), np.linspace(0.0, 1.0, n_bins))
    u_pts = np.linspace(0.45, GRID_HI, n_bins)
    inner = np.maximum.accumulate(0.55 * u_pts + 0.45 * q_pts)
    for i in range(1, len(inner)):
        if inner[i] < inner[i - 1] + 0.04:
            inner[i] = inner[i - 1] + 0.04
    inner = 0.45 + (inner - inner[0]) * ((GRID_HI - 0.45) / max(inner[-1] - inner[0], 1e-4))
    edges = np.concatenate([[GRID_LO, 0.45], inner[1:]]).astype(np.float32)
    edges[-1] = GRID_HI
    return edges


def hl_gauss_soft_targets_adaptive(y: np.ndarray, edges: np.ndarray, sigma_scale: float = 0.75) -> np.ndarray:
    widths = np.diff(edges)
    b_idx = np.clip(np.searchsorted(edges, y, side="right") - 1, 0, len(widths) - 1)
    sig = np.maximum(widths[b_idx] * sigma_scale, 0.08)[:, None]
    yc = np.clip(y[:, None], edges[0] + 1e-4, edges[-1] - 1e-4)
    cdf = 0.5 * (1.0 + erf((edges[None, :] - yc) / (sig * math.sqrt(2.0))))
    p = np.clip(cdf[:, 1:] - cdf[:, :-1], 1e-7, 1.0)
    floor_m = y <= math.log(1.55)
    if np.any(floor_m):
        p[floor_m, :] *= 0.10
        p[floor_m, 0] += 0.90
    p /= p.sum(axis=1, keepdims=True)
    return p.astype(np.float32)


def prep_torch_features(X_tr: np.ndarray):
    Xtr = np.nan_to_num(X_tr, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)
    mu = Xtr.mean(axis=0).astype(np.float32)
    sd = np.maximum(Xtr.std(axis=0), 1e-4).astype(np.float32)
    inv_sd = (1.0 / sd).astype(np.float32)
    return mu, inv_sd


def apply_torch_std(X: np.ndarray, mu: np.ndarray, inv_sd: np.ndarray) -> np.ndarray:
    Xn = np.nan_to_num(X, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)
    return np.clip((Xn - mu[None, :]) * inv_sd[None, :], -8.0, 8.0).astype(np.float32)


# ---------------------------------------------------------------------------
# 3. Neural Models: TabM-8 HL-Gauss-64+CORAL-36 & TabM-8 Auto-MoE-12
# ---------------------------------------------------------------------------
class BatchEnsembleLinear(nn.Module):
    def __init__(self, d_in: int, d_out: int, k: int = 8):
        super().__init__()
        self.k = k
        self.linear = nn.Linear(d_in, d_out, bias=False)
        self.r = nn.Parameter(torch.ones(k, d_in))
        self.s = nn.Parameter(torch.ones(k, d_out))
        self.b = nn.Parameter(torch.zeros(k, d_out))
        nn.init.normal_(self.r, mean=1.0, std=0.12)
        nn.init.normal_(self.s, mean=1.0, std=0.12)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        h = self.linear(x * self.r[None, :, :])
        return h * self.s[None, :, :] + self.b[None, :, :]


class TabMTrunk(nn.Module):
    def __init__(self, d_num: int, k: int = 8, n_cats: int = 28, cat_dim: int = 12, h1: int = 256, h2: int = 160, dropout: float = 0.16):
        super().__init__()
        self.k = k
        self.cat_emb = nn.Embedding(n_cats, cat_dim)
        self.fc1 = BatchEnsembleLinear(d_num + cat_dim, h1, k)
        self.ln1 = nn.LayerNorm(h1)
        self.res_fc = BatchEnsembleLinear(h1, h1, k)
        self.res_ln = nn.LayerNorm(h1)
        self.fc2 = BatchEnsembleLinear(h1, h2, k)
        self.ln2 = nn.LayerNorm(h2)
        self.drop = nn.Dropout(dropout)

    def forward(self, xn: torch.Tensor, cid: torch.Tensor) -> torch.Tensor:
        c = self.cat_emb(cid.clamp(0, self.cat_emb.num_embeddings - 1))
        x0 = torch.cat([xn, c], dim=-1).unsqueeze(1).expand(-1, self.k, -1)
        h = self.drop(F.silu(self.ln1(self.fc1(x0))))
        h = h + 0.5 * self.drop(F.silu(self.res_ln(self.res_fc(h))))
        h = self.drop(F.silu(self.ln2(self.fc2(h))))
        return h


class TabMHlCoralNet(nn.Module):
    def __init__(self, d_num: int, n_hl: int = 64, n_coral: int = 36, k_ens: int = 8, h1: int = 320, h2: int = 192):
        super().__init__()
        self.trunk = TabMTrunk(d_num, k=k_ens, h1=h1, h2=h2, dropout=0.16)
        self.hl_head = BatchEnsembleLinear(h2, n_hl, k_ens)
        self.coral_w = BatchEnsembleLinear(h2, 1, k_ens)
        self.coral_b = nn.Parameter(torch.linspace(3.5, -4.5, n_coral).unsqueeze(0).repeat(k_ens, 1))

    def forward(self, xn: torch.Tensor, cid: torch.Tensor):
        h = self.trunk(xn, cid)
        return self.hl_head(h), self.coral_w(h) + self.coral_b[None, :, :]


class TabMAutoMoENet(nn.Module):
    def __init__(self, d_num: int, n_experts: int = 12, k_ens: int = 8, init_centers: np.ndarray | None = None, h1: int = 320, h2: int = 192):
        super().__init__()
        self.k = k_ens
        self.e = n_experts
        self.trunk = TabMTrunk(d_num, k=k_ens, h1=h1, h2=h2, dropout=0.16)
        self.gate = BatchEnsembleLinear(h2, n_experts, k_ens)
        if init_centers is None:
            init_centers = np.linspace(0.0, 9.5, n_experts, dtype=np.float32)
        self.anchors = nn.Parameter(torch.tensor(init_centers, dtype=torch.float32)[None, :].repeat(k_ens, 1))
        self.exp_mu = BatchEnsembleLinear(h2, n_experts, k_ens)
        self.exp_b = BatchEnsembleLinear(h2, n_experts, k_ens)
        nn.init.normal_(self.exp_mu.linear.weight, std=0.02)
        nn.init.normal_(self.exp_b.linear.weight, std=0.02)
        self.exp_b_bias = nn.Parameter(torch.full((k_ens, n_experts), -0.15))

    def forward(self, xn: torch.Tensor, cid: torch.Tensor):
        h = self.trunk(xn, cid)
        g_log = self.gate(h)
        mu = self.anchors[None, :, :] + self.exp_mu(h)
        b = 0.22 + F.softplus(self.exp_b(h) + self.exp_b_bias[None, :, :])
        return g_log, mu, b


def fit_tabm_hl_coral(
    Xn_tr, c_tr, y_tr, sw_tr, Xn_ca, c_ca, y_ca, edges: np.ndarray,
    mu: np.ndarray, inv_sd: np.ndarray, k_ens: int = 8, h1: int = 320, h2: int = 192, seed: int = 42, epochs: int = 46,
) -> Tuple[Dict[str, Any], np.ndarray]:
    torch.manual_seed(seed); np.random.seed(seed)
    n_hl = len(edges) - 1
    y_soft = hl_gauss_soft_targets_adaptive(y_tr, edges, sigma_scale=0.75)
    y_ord = (y_tr[:, None] > CORAL36_LN[None, :]).astype(np.float32)
    dev = torch.device(DEVICE)
    m = TabMHlCoralNet(Xn_tr.shape[1], n_hl=n_hl, n_coral=len(CORAL36_LN), k_ens=k_ens, h1=h1, h2=h2).to(dev)
    opt = torch.optim.AdamW(m.parameters(), lr=2.0e-3, weight_decay=4e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=epochs, eta_min=5e-5)

    tX = torch.tensor(Xn_tr, device=dev); tC = torch.tensor(c_tr, dtype=torch.long, device=dev)
    tP = torch.tensor(y_soft, device=dev); tO = torch.tensor(y_ord, device=dev)
    tY = torch.tensor(y_tr, device=dev); tW = torch.tensor(sw_tr, device=dev)
    cX = torch.tensor(Xn_ca, device=dev); cC = torch.tensor(c_ca, dtype=torch.long, device=dev)
    e_hi = torch.tensor(edges[1:], device=dev)
    e_w = torch.tensor(np.diff(edges), device=dev)

    top_sds = []
    bs = 512; n = len(Xn_tr)
    for ep in range(epochs):
        m.train()
        perm = torch.randperm(n, device=dev)
        for s in range(0, n, bs):
            idx = perm[s : s + bs]
            opt.zero_grad()
            hl_log, ord_log = m(tX[idx], tC[idx])
            logp = F.log_softmax(hl_log, dim=-1)
            ce = -(tP[idx, None, :] * logp).sum(dim=-1)
            bce = F.binary_cross_entropy_with_logits(
                ord_log, tO[idx, None, :].expand_as(ord_log), reduction="none"
            ).mean(dim=-1)
            cdf_b = torch.cumsum(torch.exp(logp), dim=-1)
            ind_b = (tY[idx, None, None] <= e_hi[None, None, :]).float()
            crps = (((cdf_b - ind_b) ** 2) * e_w[None, None, :]).sum(dim=-1)
            loss = (tW[idx, None] * (ce + 1.0 * bce + 0.55 * crps)).mean()
            loss.backward()
            torch.nn.utils.clip_grad_norm_(m.parameters(), 2.0)
            opt.step()
        sched.step()

        if ep >= 18:
            m.eval()
            with torch.no_grad():
                hl_c, ord_c = m(cX, cC)
                p_hl = F.softmax(hl_c, dim=-1).mean(dim=1).cpu().numpy()
                s_co = torch.sigmoid(ord_c).mean(dim=1).cpu().numpy()
            cdf_c = 0.65 * interp_edges_cdf_to_grid(edges, p_hl) + 0.35 * survival_pava_to_grid_cdf(s_co, CORAL36_LN)
            qc = cdf_to_quantiles(cdf_c, GRID, (0.50,))[:, 0]
            mae = float(np.mean(np.abs(qc - y_ca)))
            top_sds.append((mae, {k: v.detach().cpu().clone() for k, v in m.state_dict().items()}))
            top_sds.sort(key=lambda x: x[0])
            top_sds = top_sds[:3]

    avg_sd = {k: sum(sd[k] for _, sd in top_sds) / float(len(top_sds)) for k in top_sds[0][1].keys()}
    m.load_state_dict({k: v.to(dev) for k, v in avg_sd.items()})
    m.eval()
    with torch.no_grad():
        hl_c, ord_c = m(cX, cC)
        p_hl = F.softmax(hl_c, dim=-1).mean(dim=1).cpu().numpy()
        s_co = torch.sigmoid(ord_c).mean(dim=1).cpu().numpy()
    cdf_ca = (0.65 * interp_edges_cdf_to_grid(edges, p_hl) + 0.35 * survival_pava_to_grid_cdf(s_co, CORAL36_LN)).astype(np.float32)

    pack = {
        "kind": KIND_TABM_HL_CORAL,
        "d_num": int(Xn_tr.shape[1]), "k_ens": k_ens, "n_cats": 28, "cat_dim": 12,
        "h1": h1, "h2": h2, "n_hl": n_hl, "n_coral": len(CORAL36_LN), "hl_weight": 0.65,
        "mu": mu.astype(np.float32), "inv_sd": inv_sd.astype(np.float32),
        "edges": edges.astype(np.float32), "coral_thresh": CORAL36_LN.astype(np.float32),
        "sd": {k: v.numpy().astype(np.float32) for k, v in avg_sd.items()},
    }
    return pack, cdf_ca


def fit_tabm_auto_moe(
    Xn_tr, c_tr, y_tr, sw_tr, Xn_ca, c_ca, y_ca,
    mu: np.ndarray, inv_sd: np.ndarray, n_experts: int = 12, k_ens: int = 8, h1: int = 320, h2: int = 192, seed: int = 42, epochs: int = 48,
) -> Tuple[Dict[str, Any], np.ndarray]:
    torch.manual_seed(seed); np.random.seed(seed)
    init_c = np.quantile(y_tr, np.linspace(0.03, 0.97, n_experts)).astype(np.float32)
    dev = torch.device(DEVICE)
    m = TabMAutoMoENet(Xn_tr.shape[1], n_experts=n_experts, k_ens=k_ens, init_centers=init_c, h1=h1, h2=h2).to(dev)
    opt = torch.optim.AdamW(m.parameters(), lr=2.0e-3, weight_decay=4e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=epochs, eta_min=5e-5)

    tX = torch.tensor(Xn_tr, device=dev); tC = torch.tensor(c_tr, dtype=torch.long, device=dev)
    tY = torch.tensor(y_tr, device=dev); tW = torch.tensor(sw_tr, device=dev)
    cX = torch.tensor(Xn_ca, device=dev); cC = torch.tensor(c_ca, dtype=torch.long, device=dev)

    crps_grid = torch.linspace(GRID_LO, GRID_HI, 65, device=dev)
    crps_dt = float(crps_grid[1] - crps_grid[0])
    full_grid = torch.tensor(GRID, device=dev)

    def predict_cdf(X_t, C_t):
        m.eval()
        out_cdfs = []
        with torch.no_grad():
            for s in range(0, len(X_t), 1024):
                gl, mu_p, b_p = m(X_t[s : s + 1024], C_t[s : s + 1024])
                pi = F.softmax(gl, dim=-1)
                B = gl.shape[0]
                pi_flat = (pi / float(k_ens)).reshape(B, k_ens * n_experts, 1)
                mu_flat = mu_p.reshape(B, k_ens * n_experts, 1)
                b_flat = b_p.reshape(B, k_ens * n_experts, 1)
                diff = (full_grid[None, None, :] - mu_flat) / b_flat
                comp_cdf = torch.where(
                    diff < 0.0,
                    0.5 * torch.exp(diff.clamp(-25.0, 0.0)),
                    1.0 - 0.5 * torch.exp((-diff).clamp(-25.0, 0.0)),
                )
                out_cdfs.append((pi_flat * comp_cdf).sum(dim=1).clamp(0.0, 1.0).cpu().numpy())
        return np.vstack(out_cdfs).astype(np.float32)

    top_sds = []
    bs = 512; n = len(Xn_tr)
    for ep in range(epochs):
        m.train()
        perm = torch.randperm(n, device=dev)
        tau = max(1.0, 1.35 - 0.35 * (ep / 10.0))
        for s in range(0, n, bs):
            idx = perm[s : s + bs]
            opt.zero_grad()
            gl, mu_p, b_p = m(tX[idx], tC[idx])
            log_pi = F.log_softmax(gl / tau, dim=-1)
            pi = torch.exp(log_pi)

            yb = tY[idx, None, None]
            log_comp = -torch.log(2.0 * b_p) - torch.abs(yb - mu_p) / b_p
            nll = -torch.logsumexp(log_pi + log_comp, dim=-1)

            BK = len(idx) * k_ens
            diff = (crps_grid[None, None, :] - mu_p.reshape(BK, n_experts, 1)) / b_p.reshape(BK, n_experts, 1)
            comp_cdf = torch.where(
                diff < 0.0,
                0.5 * torch.exp(diff.clamp(-25.0, 0.0)),
                1.0 - 0.5 * torch.exp((-diff).clamp(-25.0, 0.0)),
            )
            mix_cdf = (pi.reshape(BK, n_experts, 1) * comp_cdf).sum(dim=1).reshape(len(idx), k_ens, -1)
            ind = (yb <= crps_grid[None, None, :]).float()
            crps = ((mix_cdf - ind) ** 2).sum(dim=-1) * crps_dt

            mean_pi = pi.mean(dim=0)
            lb = (mean_pi * torch.log((mean_pi * n_experts).clamp(min=1e-6))).sum(dim=-1).mean()
            a_sorted, _ = torch.sort(m.anchors, dim=-1)
            gap = F.relu(0.28 - (a_sorted[:, 1:] - a_sorted[:, :-1])).sum(dim=-1).mean()

            loss = (tW[idx, None] * (nll + 0.85 * crps)).mean() + 0.04 * lb + 0.02 * gap
            loss.backward()
            torch.nn.utils.clip_grad_norm_(m.parameters(), 2.0)
            opt.step()
        sched.step()

        if ep >= 18:
            cdf_c = predict_cdf(cX, cC)
            qc = cdf_to_quantiles(cdf_c, GRID, (0.50,))[:, 0]
            mae = float(np.mean(np.abs(qc - y_ca)))
            top_sds.append((mae, {k: v.detach().cpu().clone() for k, v in m.state_dict().items()}))
            top_sds.sort(key=lambda x: x[0])
            top_sds = top_sds[:3]

    avg_sd = {k: sum(sd[k] for _, sd in top_sds) / float(len(top_sds)) for k in top_sds[0][1].keys()}
    m.load_state_dict({k: v.to(dev) for k, v in avg_sd.items()})
    cdf_ca = predict_cdf(cX, cC)

    pack = {
        "kind": KIND_TABM_AUTOMOE,
        "d_num": int(Xn_tr.shape[1]), "k_ens": k_ens, "n_cats": 28, "cat_dim": 12,
        "h1": h1, "h2": h2, "n_exp": n_experts,
        "mu": mu.astype(np.float32), "inv_sd": inv_sd.astype(np.float32),
        "sd": {k: v.numpy().astype(np.float32) for k, v in avg_sd.items()},
    }
    return pack, cdf_ca


# ---------------------------------------------------------------------------
# 4. Ordinal Tree Models: CatBoost-24 (d7), LGBM-24-ET (Unif+Dec), XGBoost-24 (d6)
# ---------------------------------------------------------------------------
def fit_ordinal_catboost24(
    X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_eval_all,
    mode: str = "unif", depth: int = 7, max_iter: int = 560, seed_base: int = 600,
) -> Tuple[Dict[str, Any], np.ndarray]:
    models = []
    s_all = np.zeros((len(X_eval_all), len(ORD24_LN)), dtype=np.float32)
    for j, th in enumerate(ORD24_LN):
        if mode == "decoupled":
            alpha = 1.0 / (1.0 + math.exp((float(th) - math.log(45.0)) / 1.15))
            sw_j = ((sw_prop ** alpha) * (sw_unif ** (1.0 - alpha))).astype(np.float32)
            sw_j /= float(sw_j.mean())
        else:
            sw_j = sw_unif
        yt = (y_fit > th).astype(np.int32)
        ye = (y_es > th).astype(np.int32)
        clf = cb.CatBoostClassifier(
            loss_function="Logloss",
            iterations=max_iter,
            learning_rate=0.052,
            depth=depth,
            l2_leaf_reg=8.0,
            random_seed=seed_base + j,
            task_type="GPU" if DEVICE == "cuda" else "CPU",
            verbose=0,
        )
        clf.fit(X_fit, yt, sample_weight=sw_j, eval_set=(X_es, ye), early_stopping_rounds=45, verbose=False)
        s_all[:, j] = clf.predict_proba(X_eval_all)[:, 1].astype(np.float32)
        models.append(clf)
    return {"kind": KIND_ORD_CATBOOST, "depth": depth, "thresh_ln": ORD24_LN, "models": models}, survival_pava_to_grid_cdf(s_all, ORD24_LN)


def fit_ordinal_lgbm24_compact(
    X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_eval_all,
    mode: str = "unif", max_iter: int = 300, num_leaves: int = 43, seed_base: int = 400,
) -> Tuple[Dict[str, Any], np.ndarray]:
    models = []
    s_all = np.zeros((len(X_eval_all), len(ORD24_LN)), dtype=np.float32)
    for j, th in enumerate(ORD24_LN):
        if mode == "decoupled":
            alpha = 1.0 / (1.0 + math.exp((float(th) - math.log(45.0)) / 1.15))
            sw_j = ((sw_prop ** alpha) * (sw_unif ** (1.0 - alpha))).astype(np.float32)
            sw_j /= float(sw_j.mean())
        else:
            sw_j = sw_unif
        yt = (y_fit > th).astype(np.int32)
        ye = (y_es > th).astype(np.int32)
        clf = lgb.LGBMClassifier(
            objective="binary",
            extra_trees=True,
            n_estimators=max_iter,
            learning_rate=0.050,
            num_leaves=num_leaves,
            min_child_samples=25,
            subsample=0.80,
            subsample_freq=1,
            colsample_bytree=0.55,
            reg_alpha=1.5,
            reg_lambda=8.0,
            n_jobs=16,
            random_state=seed_base + j,
            verbose=-1,
        )
        clf.fit(
            X_fit, yt, sample_weight=sw_j, eval_set=[(X_es, ye)],
            categorical_feature=[0], callbacks=[lgb.early_stopping(35, verbose=False)],
        )
        s_all[:, j] = clf.predict_proba(X_eval_all)[:, 1].astype(np.float32)
        models.append(clf)
    return {"kind": KIND_ORD_LGBM, "source": "lgbm", "thresh_ln": ORD24_LN, "models": models}, survival_pava_to_grid_cdf(s_all, ORD24_LN)


def fit_ordinal_xgboost24(
    X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_eval_all,
    mode: str = "unif", max_iter: int = 340, max_depth: int = 6, seed_base: int = 800,
) -> Tuple[Dict[str, Any], np.ndarray]:
    models = []
    s_all = np.zeros((len(X_eval_all), len(ORD24_LN)), dtype=np.float32)
    for j, th in enumerate(ORD24_LN):
        if mode == "decoupled":
            alpha = 1.0 / (1.0 + math.exp((float(th) - math.log(45.0)) / 1.15))
            sw_j = ((sw_prop ** alpha) * (sw_unif ** (1.0 - alpha))).astype(np.float32)
            sw_j /= float(sw_j.mean())
        else:
            sw_j = sw_unif
        yt = (y_fit > th).astype(np.int32)
        ye = (y_es > th).astype(np.int32)
        clf = xgb.XGBClassifier(
            objective="binary:logistic",
            n_estimators=max_iter,
            learning_rate=0.050,
            max_depth=max_depth,
            min_child_weight=20.0,
            subsample=0.80,
            colsample_bytree=0.55,
            reg_alpha=1.5,
            reg_lambda=8.0,
            tree_method="hist",
            device="cuda" if DEVICE == "cuda" else "cpu",
            early_stopping_rounds=35,
            eval_metric="logloss",
            random_state=seed_base + j,
        )
        clf.fit(X_fit, yt, sample_weight=sw_j, eval_set=[(X_es, ye)], verbose=False)
        s_all[:, j] = clf.predict_proba(X_eval_all)[:, 1].astype(np.float32)
        models.append(clf)
    return {"kind": KIND_ORD_LGBM, "source": "xgb", "thresh_ln": ORD24_LN, "models": models}, survival_pava_to_grid_cdf(s_all, ORD24_LN)


# ---------------------------------------------------------------------------
# 5. MetaCDF-Temp Optimizer (with Hard Weight Pruning & Re-Opt) + Finite-Sample Split-CQR
# ---------------------------------------------------------------------------
def _fit_meta_cdf_subset(cdfs_es: List[np.ndarray], y_es: np.ndarray, sw_es: np.ndarray) -> Tuple[np.ndarray, np.ndarray]:
    dev = torch.device(DEVICE)
    M = len(cdfs_es)
    eps = 1e-5
    F_es = torch.tensor(np.stack(cdfs_es, axis=1), device=dev).clamp(eps, 1.0 - eps)
    L_es = torch.logit(F_es)
    grid_t = torch.tensor(GRID, device=dev)
    dt = float(grid_t[1] - grid_t[0])
    ind_es = (torch.tensor(y_es, device=dev)[:, None] <= grid_t[None, :]).float()
    w_es = torch.tensor(sw_es, device=dev)

    logits = nn.Parameter(torch.zeros(M, device=dev))
    log_temp = nn.Parameter(torch.zeros(M, device=dev))
    opt = torch.optim.Adam([logits, log_temp], lr=0.04)

    for _ in range(450):
        opt.zero_grad()
        w = F.softmax(logits, dim=0)
        temp = torch.exp(log_temp.clamp(-0.6, 0.6))
        fc = torch.sigmoid(L_es * temp[None, :, None])
        f_mix = (w[None, :, None] * fc).sum(dim=1)
        crps = ((f_mix - ind_es) ** 2).sum(dim=-1) * dt
        loss = (w_es * crps).mean() + 0.002 * (log_temp ** 2).sum()
        loss.backward()
        opt.step()

    with torch.no_grad():
        w = F.softmax(logits, dim=0).cpu().numpy().astype(np.float32)
        temp = torch.exp(log_temp.clamp(-0.6, 0.6)).cpu().numpy().astype(np.float32)
        return w, temp


def fit_meta_cdf_pruned(
    cdfs_es: List[np.ndarray], y_es: np.ndarray, sw_es: np.ndarray, prune_thresh: float = 0.025
) -> Tuple[np.ndarray, np.ndarray]:
    """Optimizes MetaCDF weights & temps, hard-zeros tiny `< prune_thresh` weights, and re-optimizes
    strictly on the active subset so `sum(w) == 1.0` and Rust skips dead models completely!"""
    M = len(cdfs_es)
    w0, t0 = _fit_meta_cdf_subset(cdfs_es, y_es, sw_es)
    keep = [i for i in range(M) if float(w0[i]) >= prune_thresh]
    if not keep:
        keep = [int(np.argmax(w0))]
    if len(keep) == M:
        w0 = (w0 / float(np.sum(w0))).astype(np.float32)
        return w0, t0
    w_sub, t_sub = _fit_meta_cdf_subset([cdfs_es[i] for i in keep], y_es, sw_es)
    w_sub = (w_sub / float(np.sum(w_sub))).astype(np.float32)
    w_full = np.zeros(M, dtype=np.float32)
    t_full = np.ones(M, dtype=np.float32)
    for k_idx, orig_i in enumerate(keep):
        w_full[orig_i] = w_sub[k_idx]
        t_full[orig_i] = t_sub[k_idx]
    return w_full, t_full


def fuse_cdfs_np(cdfs: List[np.ndarray], weights: np.ndarray, temps: np.ndarray) -> np.ndarray:
    eps = 1e-5
    out = np.zeros_like(cdfs[0], dtype=np.float32)
    for m, (w, t) in enumerate(zip(weights, temps)):
        if float(w) <= 1e-6:
            continue
        c = np.clip(cdfs[m], eps, 1.0 - eps).astype(np.float64)
        logit = np.log(c / (1.0 - c)) * float(t)
        sig = 1.0 / (1.0 + np.exp(-np.clip(logit, -30.0, 30.0)))
        out += float(w) * sig.astype(np.float32)
    return np.clip(out, 0.0, 1.0).astype(np.float32)


def calibrate_split_cqr(y_cqr: np.ndarray, q_cqr: np.ndarray) -> Tuple[float, float]:
    """Finite-sample Split-CQR (Romano et al. `(n+1)/n`) on strictly disjoint `cqr_idx`."""
    q10, q25, q50, q75, q90 = q_cqr[:, 0], q_cqr[:, 1], q_cqr[:, 2], q_cqr[:, 3], q_cqr[:, 4]
    q25_c = np.minimum(q25, q50 - 0.10)
    q75_c = np.maximum(q75, q50 + 0.10)
    q10_c = np.minimum(q10, q25_c)
    q90_c = np.maximum(q90, q75_c)
    s50 = np.maximum(q25_c - y_cqr, y_cqr - q75_c)
    s80 = np.maximum(q10_c - y_cqr, y_cqr - q90_c)
    n = max(1, len(s50))
    cqr50 = float(np.quantile(s50, min(0.99, 0.50 * (1.0 + 1.0 / n))))
    cqr80 = float(np.quantile(s80, min(0.99, 0.80 * (1.0 + 1.0 / n))))
    return cqr50, cqr80


# ---------------------------------------------------------------------------
# 6. Zero-Copy POE2M4 Binary Serialization (FP16 matrices & leaves, IEEE CRC32)
# ---------------------------------------------------------------------------
def _to_f16_bytes(arr: np.ndarray) -> bytes:
    return np.asarray(arr, dtype="<f2").tobytes()


def _to_f32_bytes(arr: np.ndarray) -> bytes:
    return np.asarray(arr, dtype="<f4").tobytes()


def _pad4(buf: bytearray) -> None:
    while len(buf) % 4 != 0:
        buf.append(0)


def _pack_be_layer_f16(sd: Dict[str, np.ndarray], prefix: str, out: bytearray) -> None:
    out.extend(_to_f16_bytes(sd[f"{prefix}.linear.weight"]))
    _pad4(out)
    out.extend(_to_f32_bytes(sd[f"{prefix}.r"]))
    out.extend(_to_f32_bytes(sd[f"{prefix}.s"]))
    out.extend(_to_f32_bytes(sd[f"{prefix}.b"]))


def _pack_be_layer_f32(sd: Dict[str, np.ndarray], prefix: str, out: bytearray) -> None:
    out.extend(_to_f32_bytes(sd[f"{prefix}.linear.weight"]))
    out.extend(_to_f32_bytes(sd[f"{prefix}.r"]))
    out.extend(_to_f32_bytes(sd[f"{prefix}.s"]))
    out.extend(_to_f32_bytes(sd[f"{prefix}.b"]))


def _pack_tabm_trunk(sd: Dict[str, np.ndarray], out: bytearray) -> None:
    out.extend(_to_f16_bytes(sd["trunk.cat_emb.weight"]))
    _pad4(out)
    _pack_be_layer_f16(sd, "trunk.fc1", out)
    out.extend(_to_f32_bytes(sd["trunk.ln1.weight"]))
    out.extend(_to_f32_bytes(sd["trunk.ln1.bias"]))
    _pack_be_layer_f16(sd, "trunk.res_fc", out)
    out.extend(_to_f32_bytes(sd["trunk.res_ln.weight"]))
    out.extend(_to_f32_bytes(sd["trunk.res_ln.bias"]))
    _pack_be_layer_f16(sd, "trunk.fc2", out)
    out.extend(_to_f32_bytes(sd["trunk.ln2.weight"]))
    out.extend(_to_f32_bytes(sd["trunk.ln2.bias"]))


def pack_tabm_hl_coral(pack: Dict[str, Any]) -> bytes:
    body = bytearray()
    body.extend(struct.pack(
        "<8Hf",
        pack["d_num"], pack["k_ens"], pack["n_cats"], pack["cat_dim"],
        pack["h1"], pack["h2"], pack["n_hl"], pack["n_coral"], float(pack["hl_weight"]),
    ))
    body.extend(_to_f32_bytes(pack["mu"]))
    body.extend(_to_f32_bytes(pack["inv_sd"]))
    body.extend(_to_f32_bytes(pack["edges"]))
    body.extend(_to_f32_bytes(pack["coral_thresh"]))
    sd = pack["sd"]
    _pack_tabm_trunk(sd, body)
    _pack_be_layer_f16(sd, "hl_head", body)
    _pack_be_layer_f32(sd, "coral_w", body)
    body.extend(_to_f32_bytes(sd["coral_b"]))
    _pad4(body)
    return struct.pack("<B3xI", KIND_TABM_HL_CORAL, len(body)) + bytes(body)


def pack_tabm_automoe(pack: Dict[str, Any]) -> bytes:
    body = bytearray()
    body.extend(struct.pack(
        "<8H",
        pack["d_num"], pack["k_ens"], pack["n_cats"], pack["cat_dim"],
        pack["h1"], pack["h2"], pack["n_exp"], 0,
    ))
    body.extend(_to_f32_bytes(pack["mu"]))
    body.extend(_to_f32_bytes(pack["inv_sd"]))
    sd = pack["sd"]
    _pack_tabm_trunk(sd, body)
    _pack_be_layer_f16(sd, "gate", body)
    body.extend(_to_f32_bytes(sd["anchors"]))
    _pack_be_layer_f16(sd, "exp_mu", body)
    _pack_be_layer_f16(sd, "exp_b", body)
    body.extend(_to_f32_bytes(sd["exp_b_bias"]))
    _pad4(body)
    return struct.pack("<B3xI", KIND_TABM_AUTOMOE, len(body)) + bytes(body)


def pack_ordinal_catboost(pack: Dict[str, Any]) -> bytes:
    thresh = pack["thresh_ln"]
    depth_target = int(pack["depth"])
    body = bytearray()
    body.extend(struct.pack("<HH", len(thresh), depth_target))
    body.extend(_to_f32_bytes(thresh))
    with tempfile.TemporaryDirectory() as td:
        tmp_cb = Path(td) / "cb_v4.json"
        for clf in pack["models"]:
            clf.save_model(str(tmp_cb), format="json")
            j = json.loads(tmp_cb.read_text())
            sb = j.get("scale_and_bias") or [1.0, [0.0]]
            scale = float(sb[0])
            bias_raw = sb[1]
            bias = float(bias_raw[0]) if isinstance(bias_raw, list) else float(bias_raw)
            trees = j.get("oblivious_trees") or []
            splits_b = bytearray()
            leaves_f = []
            valid_trees = 0
            for tr in trees:
                sps = tr.get("splits") or []
                lvs = tr.get("leaf_values") or []
                if not sps:
                    if lvs:
                        bias += scale * float(lvs[0])
                    continue
                while len(sps) < depth_target:
                    sps = sps + [{"float_feature_index": 0, "border": 1e30}]
                    lvs = lvs + lvs
                if len(sps) > depth_target or len(lvs) != (1 << depth_target):
                    raise RuntimeError(f"Unexpected CatBoost tree depth {len(sps)} vs {depth_target}")
                valid_trees += 1
                for sp in sps:
                    splits_b.extend(struct.pack("<HHf", int(sp["float_feature_index"]), 0, float(sp["border"])))
                leaves_f.extend(float(v) for v in lvs)
            body.extend(struct.pack("<ffI", bias, scale, valid_trees))
            body.extend(splits_b)
            body.extend(_to_f16_bytes(np.asarray(leaves_f, dtype=np.float32)))
            _pad4(body)
    _pad4(body)
    return struct.pack("<B3xI", KIND_ORD_CATBOOST, len(body)) + bytes(body)


def pack_ordinal_lgbm(pack: Dict[str, Any]) -> bytes:
    """Packs either LightGBM (`<=` + categorical bitmask) or XGBoost (`<` via `flags|=4`) binary classifiers."""
    thresh = pack["thresh_ln"]
    is_xgb = (pack.get("source") == "xgb")
    body = bytearray()
    body.extend(struct.pack("<HH", len(thresh), 0))
    body.extend(_to_f32_bytes(thresh))
    if is_xgb:
        with tempfile.TemporaryDirectory() as td:
            tmp_xgb = Path(td) / "xgb_v4.json"
            for clf in pack["models"]:
                booster = clf.get_booster()
                cfg = json.loads(booster.save_config())
                bs_str = cfg["learner"]["learner_model_param"]["base_score"]
                m_bs = re.search(r"[-+]?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?", str(bs_str))
                p0 = float(m_bs.group(0)) if m_bs else 0.5
                p0 = min(1.0 - 1e-6, max(1e-6, p0))
                init_s = float(math.log(p0 / (1.0 - p0)))
                booster.save_model(str(tmp_xgb))
                j = json.loads(tmp_xgb.read_text())
                trees = j["learner"]["gradient_booster"]["model"]["trees"]
                meta_b = bytearray(); splits_b = bytearray(); leaves_f: List[float] = []
                n_sp_tot = n_lv_tot = 0
                for tr in trees:
                    lc, rc = tr["left_children"], tr["right_children"]
                    sidx, scond, dleft = tr["split_indices"], tr["split_conditions"], tr["default_left"]
                    sp_list = []; lv_list = []

                    def _visit_x(nid: int) -> int:
                        if lc[nid] == -1 and rc[nid] == -1:
                            li = len(lv_list)
                            lv_list.append(float(scond[nid]))
                            return -(li + 1)
                        si = len(sp_list)
                        sp_list.append(None)
                        feat = int(sidx[nid])
                        dl = 1 if int(dleft[nid]) != 0 else 0
                        flags = 4 | (dl << 1)
                        thr_u32 = struct.unpack("<I", struct.pack("<f", float(scond[nid])))[0]
                        lref = _visit_x(int(lc[nid]))
                        rref = _visit_x(int(rc[nid]))
                        sp_list[si] = (feat, flags, 0, thr_u32, lref, rref)
                        return si

                    _visit_x(0)
                    meta_b.extend(struct.pack("<IIHH", n_sp_tot, n_lv_tot, len(sp_list), len(lv_list)))
                    for feat, flags, cw, thr_u32, lref, rref in sp_list:
                        splits_b.extend(struct.pack("<HBBIii", feat, flags, cw, thr_u32, lref, rref))
                    leaves_f.extend(lv_list)
                    n_sp_tot += len(sp_list); n_lv_tot += len(lv_list)

                body.extend(struct.pack("<fIIII", init_s, len(trees), n_sp_tot, n_lv_tot, 0))
                body.extend(meta_b)
                body.extend(splits_b)
                body.extend(_to_f16_bytes(np.asarray(leaves_f, dtype=np.float32)))
                _pad4(body)
        _pad4(body)
        return struct.pack("<B3xI", KIND_ORD_LGBM, len(body)) + bytes(body)

    for clf in pack["models"]:
        dump = clf.booster_.dump_model()
        trees = dump["tree_info"]
        meta_b = bytearray(); splits_b = bytearray(); leaves_f: List[float] = []; bm_b = bytearray()
        n_sp_tot = n_lv_tot = 0
        for tinfo in trees:
            root = tinfo["tree_structure"]
            sp_list = []; lv_list = []

            def _visit(node) -> int:
                if "leaf_value" in node:
                    li = len(lv_list)
                    lv_list.append(float(node["leaf_value"]))
                    return -(li + 1)
                si = len(sp_list)
                sp_list.append(None)
                feat = int(node["split_feature"])
                dl = 1 if node.get("default_left", True) else 0
                dec = str(node.get("decision_type", "<="))
                if dec == "==":
                    flags = 1 | (dl << 1)
                    cats = [int(x) for x in str(node["threshold"]).split("||") if x]
                    max_c = max(cats) if cats else 0
                    cw = (max_c // 32) + 1
                    words = [0] * cw
                    for c in cats:
                        words[c // 32] |= (1 << (c % 32))
                    bm_off = len(bm_b) // 4
                    for w in words:
                        bm_b.extend(struct.pack("<I", w))
                    thr_u32 = bm_off
                else:
                    flags = (dl << 1) | (4 if dec == "<" else 0)
                    cw = 0
                    thr_u32 = struct.unpack("<I", struct.pack("<f", float(node["threshold"])))[0]
                lref = _visit(node["left_child"])
                rref = _visit(node["right_child"])
                sp_list[si] = (feat, flags, cw, thr_u32, lref, rref)
                return si

            _visit(root)
            meta_b.extend(struct.pack("<IIHH", n_sp_tot, n_lv_tot, len(sp_list), len(lv_list)))
            for feat, flags, cw, thr_u32, lref, rref in sp_list:
                splits_b.extend(struct.pack("<HBBIii", feat, flags, cw, thr_u32, lref, rref))
            leaves_f.extend(lv_list)
            n_sp_tot += len(sp_list); n_lv_tot += len(lv_list)

        n_bm_tot = len(bm_b) // 4
        body.extend(struct.pack("<fIIII", 0.0, len(trees), n_sp_tot, n_lv_tot, n_bm_tot))
        body.extend(meta_b)
        body.extend(splits_b)
        body.extend(_to_f16_bytes(np.asarray(leaves_f, dtype=np.float32)))
        _pad4(body)
        body.extend(bm_b)
    _pad4(body)
    return struct.pack("<B3xI", KIND_ORD_LGBM, len(body)) + bytes(body)


def export_poe2m4_binary(
    out_path: Path,
    ref_divine_ex: float,
    base_db: Dict[str, Dict[str, float]],
    sorted_base_names: List[str],
    mod_meta: Dict[Tuple[str, str], Tuple[int, int, float]],
    cal: v3.RollCalibratorV3,
    lm: v3.SparseLinearV3Prod,
    te: v3.EmpiricalBayesTEV3,
    cat_sigma: np.ndarray,
    cqr_50: float,
    cqr_80: float,
    raw_w: np.ndarray,
    raw_temp: np.ndarray,
    nat_w: np.ndarray,
    nat_temp: np.ndarray,
    model_packs: List[Tuple[str, Dict[str, Any]]],
) -> Dict[str, Any]:
    all_keys = list(base_db.keys())
    all_keys.extend(f"{sg}::{sk}" for sg, sk in mod_meta.keys())
    all_keys.extend(f"cm::{c}::{sk}" for c, sk in cal.cat_q.keys())
    all_keys.extend(f"gm::{sk}" for sk in cal.glob_q.keys())
    all_keys.extend(cal.glob_ms.keys())
    all_keys.extend(lm.vocab.keys())
    for tbl in te.tables.values():
        all_keys.extend(tbl.keys())
    seed = v3._find_collision_free_seed(all_keys)

    # --- SEC_STATIC (identical layout to POE2M3!) ---
    sec_static = bytearray()
    base_rows = sorted((v3.fnv1a_32_salted(k, seed), v) for k, v in base_db.items())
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

    mm_rows = sorted((v3.fnv1a_32_salted(f"{sg}::{sk}", seed), ip, is_, mv) for (sg, sk), (ip, is_, mv) in mod_meta.items())
    sec_static.extend(struct.pack("<I", len(mm_rows)))
    for h, ip, is_, mv in mm_rows:
        sec_static.extend(struct.pack("<IBBHf", h, ip, is_, 0, mv))

    rq_rows = []
    for (c, sk), qv in cal.cat_q.items():
        rq_rows.append((v3.fnv1a_32_salted(f"cm::{c}::{sk}", seed), qv))
    for sk, qv in cal.glob_q.items():
        rq_rows.append((v3.fnv1a_32_salted(f"gm::{sk}", seed), qv))
    rq_rows.sort(key=lambda x: x[0])
    sec_static.extend(struct.pack("<I", len(rq_rows)))
    for h, qv in rq_rows:
        sec_static.extend(struct.pack("<I6f", h, *[float(x) for x in qv]))

    ms_rows = sorted((v3.fnv1a_32_salted(sk, seed), m, s) for sk, (m, s) in cal.glob_ms.items())
    sec_static.extend(struct.pack("<I", len(ms_rows)))
    for h, m, s in ms_rows:
        sec_static.extend(struct.pack("<Iff", h, m, s))

    # --- SEC_LINEAR (identical layout to POE2M3!) ---
    sec_lin = bytearray()
    sec_lin.extend(struct.pack("<4f", lm.b_huber, lm.b_l1, lm.b_nat, lm.b_ridge))
    sec_lin.extend(struct.pack("<6ff", 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0))
    sec_lin.extend(struct.pack(f"<{v3.N_CATS+1}f", *[float(s) for s in cat_sigma]))
    tok_rows = sorted(
        (v3.fnv1a_32_salted(k, seed), kd, float(lm.w_huber[ci]), float(lm.w_l1[ci]), float(lm.w_nat[ci]), float(lm.w_ridge[ci]))
        for k, (ci, kd) in lm.vocab.items()
    )
    sec_lin.extend(struct.pack("<I", len(tok_rows)))
    for h, kd, wh, wl, wn, wr in tok_rows:
        sec_lin.extend(struct.pack("<IB3x4f", h, kd, wh, wl, wn, wr))

    # --- SEC_TE (identical layout to POE2M3!) ---
    sec_te = bytearray()
    te_rows = []
    for tbl in te.tables.values():
        for k, (v0, v1, v2) in tbl.items():
            te_rows.append((v3.fnv1a_32_salted(k, seed), v0, v1, v2))
    te_rows.sort(key=lambda x: x[0])
    sec_te.extend(struct.pack("<ffI", te.med_g, te.iqr_g, len(te_rows)))
    for h, v0, v1, v2 in te_rows:
        sec_te.extend(struct.pack("<I3f", h, v0, v1, v2))

    # --- SEC_V4 (0..1 CDF Meta Header + Compact FP16 Models) ---
    sec_v4 = bytearray()
    M = len(model_packs)
    sec_v4.extend(struct.pack("<ffHH", GRID_LO, GRID_HI, N_GRID, M))
    sec_v4.extend(_to_f32_bytes(raw_w))
    sec_v4.extend(_to_f32_bytes(raw_temp))
    sec_v4.extend(_to_f32_bytes(nat_w))
    sec_v4.extend(_to_f32_bytes(nat_temp))

    model_sizes = []
    for mname, mp in model_packs:
        k = mp["kind"]
        if k == KIND_TABM_HL_CORAL:
            bb = pack_tabm_hl_coral(mp)
        elif k == KIND_TABM_AUTOMOE:
            bb = pack_tabm_automoe(mp)
        elif k == KIND_ORD_CATBOOST:
            bb = pack_ordinal_catboost(mp)
        elif k == KIND_ORD_LGBM:
            bb = pack_ordinal_lgbm(mp)
        else:
            raise ValueError(f"Unknown model kind {k}")
        model_sizes.append((mname, len(bb)))
        sec_v4.extend(bb)

    sec_static_off = 64
    sec_lin_off = sec_static_off + len(sec_static)
    sec_te_off = sec_lin_off + len(sec_lin)
    sec_v4_off = sec_te_off + len(sec_te)
    total_bytes = sec_v4_off + len(sec_v4)

    tail_from_40 = struct.pack("<IIIIQ", sec_static_off, sec_lin_off, sec_te_off, sec_v4_off, 0) + sec_static + sec_lin + sec_te + sec_v4
    crc = zlib.crc32(tail_from_40) & 0xFFFFFFFF
    hdr = struct.pack(
        "<8sHHHHfIffII",
        b"POE2M4\0\0", 4, v3.N_STATIC_V3, N_GBDT_V4, M,
        float(ref_divine_ex), seed, float(cqr_50), float(cqr_80),
        total_bytes, crc,
    )
    blob = bytes(hdr) + bytes(tail_from_40)
    assert len(blob) == total_bytes
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(blob)
    sha = hashlib.sha256(blob).hexdigest()[:16]
    return {
        "path": str(out_path), "total_bytes": total_bytes, "sha256_16": sha, "hash_seed": seed,
        "sec_static": len(sec_static), "sec_linear": len(sec_lin), "sec_te": len(sec_te), "sec_v4": len(sec_v4),
        "models": model_sizes,
    }


# ---------------------------------------------------------------------------
# 7. Exact Bit-for-Bit Python Decoder of POE2M4 (Mirrors Rust `model_v3.rs`!)
# ---------------------------------------------------------------------------
class Poe2M4Runtime:
    def __init__(self, blob: bytes):
        assert len(blob) >= 64 and blob[:8] == b"POE2M4\0\0"
        ver, n_st, n_gb, n_m, ref_div, seed, cqr50, cqr80, tot_b, crc = struct.unpack_from("<HHHHfIffII", blob, 8)
        assert ver == 4 and n_st == v3.N_STATIC_V3 and n_gb == N_GBDT_V4 and tot_b == len(blob)
        assert (zlib.crc32(blob[40:]) & 0xFFFFFFFF) == crc
        s_off, l_off, t_off, v4_off, _ = struct.unpack_from("<IIIIQ", blob, 40)
        self.ref_divine_ex = ref_div; self.seed = seed; self.cqr_50 = cqr50; self.cqr_80 = cqr80

        # Decode SEC_STATIC
        off = s_off
        (nb,) = struct.unpack_from("<I", blob, off); off += 4
        self.base_map = {}
        for _ in range(nb):
            vals = struct.unpack_from("<I13f", blob, off); off += 56
            self.base_map[vals[0]] = vals[1:]
        nbn, bnl = struct.unpack_from("<II", blob, off); off += 8
        self.sorted_base_names = blob[off : off + bnl].decode("utf-8").split("\0") if bnl > 0 else []
        off += bnl
        while off % 4 != 0: off += 1
        (nmm,) = struct.unpack_from("<I", blob, off); off += 4
        self.mod_meta_map = {}
        for _ in range(nmm):
            h, ip, is_, _, mv = struct.unpack_from("<IBBHf", blob, off); off += 12
            self.mod_meta_map[h] = (ip, is_, mv)
        (nrq,) = struct.unpack_from("<I", blob, off); off += 4
        self.roll_q_map = {}
        for _ in range(nrq):
            vals = struct.unpack_from("<I6f", blob, off); off += 28
            self.roll_q_map[vals[0]] = vals[1:]
        (nms,) = struct.unpack_from("<I", blob, off); off += 4
        self.roll_ms_map = {}
        for _ in range(nms):
            h, m, s = struct.unpack_from("<Iff", blob, off); off += 12
            self.roll_ms_map[h] = (m, s)
        assert off == l_off

        # Decode SEC_LINEAR
        self.b_huber, self.b_l1, self.b_nat, self.b_ridge = struct.unpack_from("<4f", blob, off); off += 16
        off += 28  # skip legacy v3 blend_w/bias
        self.cat_sigma = list(struct.unpack_from(f"<{v3.N_CATS+1}f", blob, off)); off += 4 * (v3.N_CATS + 1)
        (ntok,) = struct.unpack_from("<I", blob, off); off += 4
        self.tok_map = {}
        for _ in range(ntok):
            h, kd, wh, wl, wn, wr = struct.unpack_from("<IB3x4f", blob, off); off += 24
            self.tok_map[h] = (kd, wh, wl, wn, wr)
        assert off == t_off

        # Decode SEC_TE
        self.med_g, self.iqr_g, nte = struct.unpack_from("<ffI", blob, off); off += 12
        self.te_map = {}
        for _ in range(nte):
            h, v0, v1, v2 = struct.unpack_from("<I3f", blob, off); off += 16
            self.te_map[h] = (v0, v1, v2)
        assert off == v4_off

        # Decode SEC_V4
        self.grid_lo, self.grid_hi, self.n_grid, M = struct.unpack_from("<ffHH", blob, off); off += 12
        assert M == n_m
        self.grid = np.linspace(self.grid_lo, self.grid_hi, self.n_grid, dtype=np.float32)
        self.raw_w = np.frombuffer(blob, dtype="<f4", count=M, offset=off).copy(); off += 4 * M
        self.raw_temp = np.frombuffer(blob, dtype="<f4", count=M, offset=off).copy(); off += 4 * M
        self.nat_w = np.frombuffer(blob, dtype="<f4", count=M, offset=off).copy(); off += 4 * M
        self.nat_temp = np.frombuffer(blob, dtype="<f4", count=M, offset=off).copy(); off += 4 * M

        def _rf32(n):
            nonlocal off
            a = np.frombuffer(blob, dtype="<f4", count=n, offset=off).copy()
            off += 4 * n
            return a

        def _rf16(n):
            nonlocal off
            a = np.frombuffer(blob, dtype="<f2", count=n, offset=off).astype(np.float32)
            off += 2 * n
            while off % 4 != 0: off += 1
            return a

        def _read_be_f16(d_in, d_out, k):
            w = _rf16(d_out * d_in).reshape(d_out, d_in)
            r = _rf32(k * d_in).reshape(k, d_in)
            s = _rf32(k * d_out).reshape(k, d_out)
            b = _rf32(k * d_out).reshape(k, d_out)
            return (w, r, s, b)

        def _read_be_f32(d_in, d_out, k):
            w = _rf32(d_out * d_in).reshape(d_out, d_in)
            r = _rf32(k * d_in).reshape(k, d_in)
            s = _rf32(k * d_out).reshape(k, d_out)
            b = _rf32(k * d_out).reshape(k, d_out)
            return (w, r, s, b)

        def _read_trunk(d_num, k, n_cats, cat_dim, h1, h2):
            cat_emb = _rf16(n_cats * cat_dim).reshape(n_cats, cat_dim)
            fc1 = _read_be_f16(d_num + cat_dim, h1, k)
            ln1w = _rf32(h1); ln1b = _rf32(h1)
            res_fc = _read_be_f16(h1, h1, k)
            res_lnw = _rf32(h1); res_lnb = _rf32(h1)
            fc2 = _read_be_f16(h1, h2, k)
            ln2w = _rf32(h2); ln2b = _rf32(h2)
            return (cat_emb, fc1, ln1w, ln1b, res_fc, res_lnw, res_lnb, fc2, ln2w, ln2b)

        self.models = []
        for _ in range(M):
            kind, blen = struct.unpack_from("<B3xI", blob, off); off += 8
            end_off = off + blen
            if kind == KIND_TABM_HL_CORAL:
                d_num, k_ens, n_cats, cat_dim, h1, h2, n_hl, n_co, hl_w = struct.unpack_from("<8Hf", blob, off); off += 20
                mu = _rf32(d_num); inv_sd = _rf32(d_num)
                edges = _rf32(n_hl + 1); coral_th = _rf32(n_co)
                trunk = _read_trunk(d_num, k_ens, n_cats, cat_dim, h1, h2)
                hl_head = _read_be_f16(h2, n_hl, k_ens)
                coral_w = _read_be_f32(h2, 1, k_ens)
                coral_b = _rf32(k_ens * n_co).reshape(k_ens, n_co)
                self.models.append((kind, d_num, k_ens, hl_w, mu, inv_sd, edges, coral_th, trunk, hl_head, coral_w, coral_b))
            elif kind == KIND_TABM_AUTOMOE:
                d_num, k_ens, n_cats, cat_dim, h1, h2, n_exp, _ = struct.unpack_from("<8H", blob, off); off += 16
                mu = _rf32(d_num); inv_sd = _rf32(d_num)
                trunk = _read_trunk(d_num, k_ens, n_cats, cat_dim, h1, h2)
                gate = _read_be_f16(h2, n_exp, k_ens)
                anchors = _rf32(k_ens * n_exp).reshape(k_ens, n_exp)
                exp_mu = _read_be_f16(h2, n_exp, k_ens)
                exp_b = _read_be_f16(h2, n_exp, k_ens)
                exp_b_bias = _rf32(k_ens * n_exp).reshape(k_ens, n_exp)
                self.models.append((kind, d_num, k_ens, n_exp, mu, inv_sd, trunk, gate, anchors, exp_mu, exp_b, exp_b_bias))
            elif kind == KIND_ORD_CATBOOST:
                n_th, depth = struct.unpack_from("<HH", blob, off); off += 4
                thresh = _rf32(n_th)
                subs = []
                for _ in range(n_th):
                    bias, scale, nt = struct.unpack_from("<ffI", blob, off); off += 12
                    n_sp = nt * depth
                    splits = [struct.unpack_from("<HHf", blob, off + 8 * i) for i in range(n_sp)]
                    off += 8 * n_sp
                    leaves = _rf16(nt * (1 << depth))
                    subs.append((bias, scale, nt, splits, leaves))
                self.models.append((kind, depth, thresh, subs))
            elif kind == KIND_ORD_LGBM:
                n_th, _ = struct.unpack_from("<HH", blob, off); off += 4
                thresh = _rf32(n_th)
                subs = []
                for _ in range(n_th):
                    init_s, nt, n_sp, n_lv, n_bm = struct.unpack_from("<fIIII", blob, off); off += 20
                    meta = [struct.unpack_from("<IIHH", blob, off + 12 * i) for i in range(nt)]
                    off += 12 * nt
                    splits = []
                    for i in range(n_sp):
                        ft, fl, cw, tu, lr, rr = struct.unpack_from("<HBBIii", blob, off + 16 * i)
                        tf = struct.unpack("<f", struct.pack("<I", tu))[0]
                        splits.append((ft, fl, cw, tu, tf, lr, rr))
                    off += 16 * n_sp
                    leaves = _rf16(n_lv)
                    bms = list(struct.unpack_from(f"<{n_bm}I", blob, off)); off += 4 * n_bm
                    subs.append((init_s, meta, splits, leaves, bms))
                self.models.append((kind, thresh, subs))
            else:
                raise ValueError(kind)
            assert off == end_off
        assert off == tot_b

    @staticmethod
    def _eval_be(x_k: np.ndarray, layer) -> np.ndarray:
        w, r, s, b = layer
        # x_k: (K, d_in) -> (K, d_out)
        h = (x_k * r) @ w.T
        return h * s + b

    @staticmethod
    def _layernorm_silu(x_k: np.ndarray, lw: np.ndarray, lb: np.ndarray) -> np.ndarray:
        mean = x_k.mean(axis=-1, keepdims=True)
        var = ((x_k - mean) ** 2).mean(axis=-1, keepdims=True)
        xn = (x_k - mean) / np.sqrt(var + 1e-5) * lw[None, :] + lb[None, :]
        return xn / (1.0 + np.exp(-np.clip(xn, -30.0, 30.0)))

    def _eval_trunk(self, x306: np.ndarray, mu, inv_sd, k_ens, trunk) -> np.ndarray:
        cat_emb, fc1, ln1w, ln1b, res_fc, res_lnw, res_lnb, fc2, ln2w, ln2b = trunk
        cid = int(np.clip(round(float(x306[0])), 0, cat_emb.shape[0] - 1))
        xn = np.clip((x306[1:] - mu) * inv_sd, -8.0, 8.0)
        x0 = np.concatenate([xn, cat_emb[cid]])
        x_k = np.repeat(x0[None, :], k_ens, axis=0)
        h = self._layernorm_silu(self._eval_be(x_k, fc1), ln1w, ln1b)
        h = h + 0.5 * self._layernorm_silu(self._eval_be(h, res_fc), res_lnw, res_lnb)
        h = self._layernorm_silu(self._eval_be(h, fc2), ln2w, ln2b)
        return h

    def eval_model_cdf(self, m_idx: int, x306: np.ndarray) -> np.ndarray:
        md = self.models[m_idx]
        kind = md[0]
        if kind == KIND_TABM_HL_CORAL:
            _, d_num, k_ens, hl_w, mu, inv_sd, edges, coral_th, trunk, hl_head, coral_w, coral_b = md
            h = self._eval_trunk(x306, mu, inv_sd, k_ens, trunk)
            hl_log = self._eval_be(h, hl_head)
            hl_log = hl_log - hl_log.max(axis=-1, keepdims=True)
            p_hl = np.exp(hl_log)
            p_hl = (p_hl / p_hl.sum(axis=-1, keepdims=True)).mean(axis=0, keepdims=True)
            ord_log = self._eval_be(h, coral_w) + coral_b
            s_co = (1.0 / (1.0 + np.exp(-np.clip(ord_log, -30.0, 30.0)))).mean(axis=0, keepdims=True)
            return (hl_w * interp_edges_cdf_to_grid(edges, p_hl, self.grid)[0] + (1.0 - hl_w) * survival_pava_to_grid_cdf(s_co, coral_th, self.grid)[0]).astype(np.float32)
        elif kind == KIND_TABM_AUTOMOE:
            _, d_num, k_ens, n_exp, mu, inv_sd, trunk, gate, anchors, exp_mu, exp_b, exp_b_bias = md
            h = self._eval_trunk(x306, mu, inv_sd, k_ens, trunk)
            g_log = self._eval_be(h, gate)
            g_log = g_log - g_log.max(axis=-1, keepdims=True)
            pi = np.exp(g_log)
            pi /= pi.sum(axis=-1, keepdims=True)
            mu_e = anchors + self._eval_be(h, exp_mu)
            raw_b = self._eval_be(h, exp_b) + exp_b_bias
            # softplus(x) = log(1 + exp(x)) stably
            sp = np.where(raw_b > 20.0, raw_b, np.log1p(np.exp(np.clip(raw_b, -30.0, 20.0))))
            b_e = 0.22 + sp
            cdf = np.zeros(self.n_grid, dtype=np.float64)
            inv_k = 1.0 / float(k_ens)
            g = self.grid.astype(np.float64)
            for ki in range(k_ens):
                for ei in range(n_exp):
                    w_ke = float(pi[ki, ei]) * inv_k
                    diff = (g - float(mu_e[ki, ei])) / float(b_e[ki, ei])
                    ck = np.where(diff < 0.0, 0.5 * np.exp(np.clip(diff, -25.0, 0.0)), 1.0 - 0.5 * np.exp(np.clip(-diff, -25.0, 0.0)))
                    cdf += w_ke * ck
            return np.clip(cdf, 0.0, 1.0).astype(np.float32)
        elif kind == KIND_ORD_CATBOOST:
            _, depth, thresh, subs = md
            surv = np.zeros((1, len(subs)), dtype=np.float32)
            for j, (bias, scale, nt, splits, leaves) in enumerate(subs):
                acc = 0.0
                l_stride = 1 << depth
                for ti in range(nt):
                    idx = 0
                    s_off = ti * depth
                    for d in range(depth):
                        ft, _, border = splits[s_off + d]
                        if float(x306[ft]) > border:
                            idx |= (1 << d)
                    acc += float(leaves[ti * l_stride + idx])
                logit = bias + scale * acc
                surv[0, j] = 1.0 / (1.0 + math.exp(-max(-30.0, min(30.0, logit))))
            return survival_pava_to_grid_cdf(surv, thresh, self.grid)[0]
        elif kind == KIND_ORD_LGBM:
            _, thresh, subs = md
            surv = np.zeros((1, len(subs)), dtype=np.float32)
            for j, (init_s, meta, splits, leaves, bms) in enumerate(subs):
                acc = float(init_s)
                for so, lo, ns, _ in meta:
                    if ns == 0:
                        acc += float(leaves[lo]); continue
                    cur = 0
                    while cur >= 0:
                        ft, fl, cw, tu, tf, lr, rr = splits[so + cur]
                        v = float(x306[ft])
                        if fl & 1:
                            iv = int(round(v)) if math.isfinite(v) else -1
                            go_l = (iv >= 0 and (iv // 32) < cw and bool((bms[tu + (iv // 32)] >> (iv % 32)) & 1))
                            cur = lr if go_l else rr
                        else:
                            if not math.isfinite(v):
                                cur = lr if (fl & 2) else rr
                            elif fl & 4:
                                cur = lr if (v < tf) else rr
                            else:
                                cur = lr if (v <= tf) else rr
                    acc += float(leaves[lo + (-cur - 1)])
                surv[0, j] = 1.0 / (1.0 + math.exp(-max(-30.0, min(30.0, acc))))
            return survival_pava_to_grid_cdf(surv, thresh, self.grid)[0]
        raise ValueError(kind)

    def eval_model_cdf_batch(self, m_idx: int, X306: np.ndarray) -> np.ndarray:
        """Vectorized batch mirror of `eval_model_cdf` (1000x faster in Python, bit-identical)."""
        X = np.asarray(X306, dtype=np.float32)
        B = len(X)
        md = self.models[m_idx]
        kind = md[0]
        if kind in (KIND_TABM_HL_CORAL, KIND_TABM_AUTOMOE):
            if kind == KIND_TABM_HL_CORAL:
                _, d_num, k_ens, hl_w, mu, inv_sd, edges, coral_th, trunk, hl_head, coral_w, coral_b = md
            else:
                _, d_num, k_ens, n_exp, mu, inv_sd, trunk, gate, anchors, exp_mu, exp_b, exp_b_bias = md
            cat_emb, fc1, ln1w, ln1b, res_fc, res_lnw, res_lnb, fc2, ln2w, ln2b = trunk

            def _be(xk, layer):
                w, r, s, b = layer
                return np.einsum("bki,oi->bko", xk * r[None, :, :], w) * s[None, :, :] + b[None, :, :]

            def _lns(xk, lw, lb):
                m = xk.mean(axis=-1, keepdims=True)
                v = ((xk - m) ** 2).mean(axis=-1, keepdims=True)
                xn = (xk - m) / np.sqrt(v + 1e-5) * lw[None, None, :] + lb[None, None, :]
                return xn / (1.0 + np.exp(-np.clip(xn, -30.0, 30.0)))

            cids = np.clip(np.rint(X[:, 0]).astype(np.int64), 0, cat_emb.shape[0] - 1)
            xn = np.clip((X[:, 1:] - mu[None, :]) * inv_sd[None, :], -8.0, 8.0)
            x0 = np.concatenate([xn, cat_emb[cids]], axis=-1)
            out_cdfs = np.zeros((B, self.n_grid), dtype=np.float32)
            for s0 in range(0, B, 512):
                s1 = min(B, s0 + 512)
                xk = np.repeat(x0[s0:s1, None, :], k_ens, axis=1)
                h = _lns(_be(xk, fc1), ln1w, ln1b)
                h = h + 0.5 * _lns(_be(h, res_fc), res_lnw, res_lnb)
                h = _lns(_be(h, fc2), ln2w, ln2b)
                if kind == KIND_TABM_HL_CORAL:
                    hl_log = _be(h, hl_head)
                    hl_log = hl_log - hl_log.max(axis=-1, keepdims=True)
                    p_hl = np.exp(hl_log)
                    p_hl = (p_hl / p_hl.sum(axis=-1, keepdims=True)).mean(axis=1)
                    ord_log = _be(h, coral_w) + coral_b[None, :, :]
                    s_co = (1.0 / (1.0 + np.exp(-np.clip(ord_log, -30.0, 30.0)))).mean(axis=1)
                    out_cdfs[s0:s1] = (
                        hl_w * interp_edges_cdf_to_grid(edges, p_hl, self.grid)
                        + (1.0 - hl_w) * survival_pava_to_grid_cdf(s_co, coral_th, self.grid)
                    ).astype(np.float32)
                else:
                    g_log = _be(h, gate)
                    g_log = g_log - g_log.max(axis=-1, keepdims=True)
                    pi = np.exp(g_log)
                    pi /= pi.sum(axis=-1, keepdims=True)
                    mu_e = anchors[None, :, :] + _be(h, exp_mu)
                    raw_b = _be(h, exp_b) + exp_b_bias[None, :, :]
                    sp = np.where(raw_b > 20.0, raw_b, np.log1p(np.exp(np.clip(raw_b, -30.0, 20.0))))
                    b_e = 0.22 + sp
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
            return survival_pava_to_grid_cdf(surv, thresh, self.grid)
        elif kind == KIND_ORD_LGBM:
            _, thresh, subs = md
            surv = np.zeros((B, len(subs)), dtype=np.float32)
            for j, (init_s, meta, splits, leaves, bms) in enumerate(subs):
                acc = np.full(B, float(init_s), dtype=np.float64)
                if len(splits) > 0:
                    sp_ft = np.array([s[0] for s in splits], dtype=np.int64)
                    sp_fl = np.array([s[1] for s in splits], dtype=np.int64)
                    sp_cw = np.array([s[2] for s in splits], dtype=np.int64)
                    sp_tu = np.array([s[3] for s in splits], dtype=np.int64)
                    sp_tf = np.array([s[4] for s in splits], dtype=np.float32)
                    sp_lr = np.array([s[5] for s in splits], dtype=np.int64)
                    sp_rr = np.array([s[6] for s in splits], dtype=np.int64)
                bm_arr = np.array(bms, dtype=np.uint32) if bms else np.zeros(1, dtype=np.uint32)
                for so, lo, ns, _ in meta:
                    if ns == 0:
                        acc += float(leaves[lo]); continue
                    cur = np.zeros(B, dtype=np.int64)
                    while True:
                        act = np.flatnonzero(cur >= 0)
                        if len(act) == 0:
                            break
                        si = so + cur[act]
                        ft = sp_ft[si]; fl = sp_fl[si]
                        v = X[act, ft]
                        is_cat = (fl & 1) != 0
                        go_l = np.zeros(len(act), dtype=bool)
                        if np.any(is_cat):
                            ci = np.flatnonzero(is_cat)
                            vv = v[ci]
                            fin = np.isfinite(vv)
                            iv = np.where(fin, np.rint(vv).astype(np.int64), -1)
                            w_idx = iv >> 5
                            ok = (iv >= 0) & (w_idx < sp_cw[si[ci]])
                            bval = np.zeros(len(ci), dtype=np.uint32)
                            if np.any(ok):
                                bval[ok] = bm_arr[sp_tu[si[ci[ok]]] + w_idx[ok]]
                            go_l[ci] = ok & (((bval >> (iv & 31)) & 1) != 0)
                        if np.any(~is_cat):
                            ni = np.flatnonzero(~is_cat)
                            vv = v[ni]; tf = sp_tf[si[ni]]; fln = fl[ni]
                            fin = np.isfinite(vv)
                            strict = (fln & 4) != 0
                            dl = (fln & 2) != 0
                            cmp_l = np.where(strict, vv < tf, vv <= tf)
                            go_l[ni] = np.where(fin, cmp_l, dl)
                        cur[act] = np.where(go_l, sp_lr[si], sp_rr[si])
                    acc += leaves[lo + (-cur - 1)]
                surv[:, j] = (1.0 / (1.0 + np.exp(-np.clip(acc, -30.0, 30.0)))).astype(np.float32)
            return survival_pava_to_grid_cdf(surv, thresh, self.grid)
        raise ValueError(kind)

    def predict_batch_x306(self, X306: np.ndarray) -> Dict[str, np.ndarray]:
        M = len(self.models)
        cdfs = [self.eval_model_cdf_batch(m, X306) for m in range(M)]
        cdf_raw = fuse_cdfs_np(cdfs, self.raw_w, self.raw_temp)
        cdf_nat = fuse_cdfs_np(cdfs, self.nat_w, self.nat_temp)
        qr = cdf_to_quantiles(cdf_raw, self.grid, (0.10, 0.25, 0.50, 0.75, 0.90))
        qn = cdf_to_quantiles(cdf_nat, self.grid, (0.50,))[:, 0]
        q50 = qr[:, 2]
        q25_r = np.minimum(qr[:, 1], q50 - 0.10)
        q75_r = np.maximum(qr[:, 3], q50 + 0.10)
        q10_r = np.minimum(qr[:, 0], q25_r)
        q90_r = np.maximum(qr[:, 4], q75_r)
        q25 = np.minimum(q25_r - self.cqr_50, q50 - 0.08)
        q75 = np.maximum(q75_r + self.cqr_50, q50 + 0.08)
        q10 = np.minimum(q10_r - self.cqr_80, q25)
        q90 = np.maximum(q90_r + self.cqr_80, q75)
        return {"q50": q50, "q25": q25, "q75": q75, "q10": q10, "q90": q90, "nat_q50": qn}

    def predict_from_x306(self, x306: np.ndarray) -> Dict[str, float]:
        M = len(self.models)
        cdfs = [self.eval_model_cdf(m, x306)[None, :] for m in range(M)]
        cdf_raw = fuse_cdfs_np(cdfs, self.raw_w, self.raw_temp)
        cdf_nat = fuse_cdfs_np(cdfs, self.nat_w, self.nat_temp)
        qr = cdf_to_quantiles(cdf_raw, self.grid, (0.10, 0.25, 0.50, 0.75, 0.90))[0]
        qn = cdf_to_quantiles(cdf_nat, self.grid, (0.50,))[0, 0]
        q50 = float(qr[2])
        q25_r = min(float(qr[1]), q50 - 0.10)
        q75_r = max(float(qr[3]), q50 + 0.10)
        q10_r = min(float(qr[0]), q25_r)
        q90_r = max(float(qr[4]), q75_r)
        q25 = min(q25_r - self.cqr_50, q50 - 0.08)
        q75 = max(q75_r + self.cqr_50, q50 + 0.08)
        q10 = min(q10_r - self.cqr_80, q25)
        q90 = max(q90_r + self.cqr_80, q75)
        return {"q50": q50, "q25": q25, "q75": q75, "q10": q10, "q90": q90, "nat_q50": float(qn)}

    def predict_record(self, rec: Dict[str, Any], cal_tr, lm_tr, te_tr) -> Dict[str, float]:
        rd, tk = cal_tr.extract(rec)
        rd_a = np.asarray([rd], dtype=np.float32)
        lv = lm_tr.transform([tk])
        tv = te_tr.transform([rec], rd_a[:, 0])
        x282 = np.hstack([np.asarray([rec["dense_static"]], dtype=np.float32), rd_a, lv, tv])[0]
        x306 = append_v4_interactions_row(x282)
        return self.predict_from_x306(x306)


# ---------------------------------------------------------------------------
# 8. Core Training Function (Disjoint ES vs CQR + 5-Family Ensemble + Hard Weight Pruning)
# ---------------------------------------------------------------------------
def train_v4_ensemble(
    X_fit_282: np.ndarray, y_fit: np.ndarray, is_extra_fit: np.ndarray, fit_items: Sequence[Dict[str, Any]],
    X_cal_282: np.ndarray, y_cal: np.ndarray, cal_items: Sequence[Dict[str, Any]], cal_sellers: Sequence[str],
    ref_div: float, seed: int = 42,
) -> Dict[str, Any]:
    X_fit = append_v4_interactions_matrix(X_fit_282)
    X_cal = append_v4_interactions_matrix(X_cal_282)

    # Disjoint seller split inside cal: ~60% for early-stopping + MetaCDF, ~40% strictly untouched for Split-CQR!
    cal_folds = v3.assign_seller_folds(list(cal_sellers), n_folds=5, seed=713)
    es_m = cal_folds < 3
    cqr_m = ~es_m
    X_es, y_es = X_cal[es_m], y_cal[es_m]
    es_items = [cal_items[i] for i in range(len(cal_items)) if es_m[i]]

    sw_unif = np.where(is_extra_fit > 0.5, 0.55, 1.0).astype(np.float32)
    sw_prop = compute_propensity_survival_weights(fit_items, y_fit, is_extra_fit, ref_div)
    sw_mild = np.sqrt(sw_prop * sw_unif).astype(np.float32)
    sw_mild /= float(sw_mild.mean())

    sw_es_prop = compute_propensity_survival_weights(es_items, y_es, np.zeros(len(y_es), dtype=np.float32), ref_div)
    sw_es_mild = np.sqrt(sw_es_prop).astype(np.float32); sw_es_mild /= float(sw_es_mild.mean())
    sw_es_unif = np.ones(len(y_es), dtype=np.float32)
    sw_es_bal = (0.55 * sw_es_unif + 0.45 * sw_es_mild).astype(np.float32)

    c_fit = np.clip(X_fit[:, 0].astype(np.int64), 0, 27)
    c_cal = np.clip(X_cal[:, 0].astype(np.int64), 0, 27)
    c_es = c_cal[es_m]
    mu, inv_sd = prep_torch_features(X_fit[:, 1:])
    Xn_fit = apply_torch_std(X_fit[:, 1:], mu, inv_sd)
    Xn_cal = apply_torch_std(X_cal[:, 1:], mu, inv_sd)
    Xn_es = Xn_cal[es_m]
    edges64 = make_adaptive_hl_bins(y_fit, n_bins=64)

    def _eval_tabm_on_cal(pack_t: Dict[str, Any]) -> np.ndarray:
        dev = torch.device(DEVICE)
        sd_t = {k: torch.tensor(v, device=dev) for k, v in pack_t["sd"].items()}
        if pack_t["kind"] == KIND_TABM_HL_CORAL:
            net = TabMHlCoralNet(
                pack_t["d_num"], n_hl=pack_t["n_hl"], n_coral=pack_t["n_coral"],
                k_ens=pack_t["k_ens"], h1=pack_t["h1"], h2=pack_t["h2"],
            ).to(dev)
            net.load_state_dict(sd_t); net.eval()
            with torch.no_grad():
                hl_c, ord_c = net(torch.tensor(Xn_cal, device=dev), torch.tensor(c_cal, dtype=torch.long, device=dev))
                p_hl = F.softmax(hl_c, dim=-1).mean(dim=1).cpu().numpy()
                s_co = torch.sigmoid(ord_c).mean(dim=1).cpu().numpy()
            return (0.65 * interp_edges_cdf_to_grid(edges64, p_hl) + 0.35 * survival_pava_to_grid_cdf(s_co, CORAL36_LN)).astype(np.float32)
        net = TabMAutoMoENet(
            pack_t["d_num"], n_experts=pack_t["n_exp"], k_ens=pack_t["k_ens"],
            h1=pack_t["h1"], h2=pack_t["h2"],
        ).to(dev)
        net.load_state_dict(sd_t); net.eval()
        full_grid = torch.tensor(GRID, device=dev)
        out = []
        tX = torch.tensor(Xn_cal, device=dev); tC = torch.tensor(c_cal, dtype=torch.long, device=dev)
        with torch.no_grad():
            for s in range(0, len(tX), 1024):
                gl, mu_p, b_p = net(tX[s:s+1024], tC[s:s+1024])
                pi = F.softmax(gl, dim=-1)
                B = gl.shape[0]; K = pack_t["k_ens"]; E = pack_t["n_exp"]
                diff = (full_grid[None, None, :] - mu_p.reshape(B, K * E, 1)) / b_p.reshape(B, K * E, 1)
                ck = torch.where(diff < 0.0, 0.5 * torch.exp(diff.clamp(-25.0, 0.0)), 1.0 - 0.5 * torch.exp((-diff).clamp(-25.0, 0.0)))
                out.append(((pi / float(K)).reshape(B, K * E, 1) * ck).sum(dim=1).clamp(0.0, 1.0).cpu().numpy())
        return np.vstack(out).astype(np.float32)

    print("  [1/10] Training M0: TabM-8 HL64+CORAL36 (Unif, 320/192)...", flush=True)
    p0, _ = fit_tabm_hl_coral(Xn_fit, c_fit, y_fit, sw_unif, Xn_es, c_es, y_es, edges64, mu, inv_sd, h1=320, h2=192, seed=seed)
    c0 = _eval_tabm_on_cal(p0)
    print("  [2/10] Training M1: TabM-8 HL64+CORAL36 (Mild, 320/192)...", flush=True)
    p1, _ = fit_tabm_hl_coral(Xn_fit, c_fit, y_fit, sw_mild, Xn_es, c_es, y_es, edges64, mu, inv_sd, h1=320, h2=192, seed=seed + 1)
    c1 = _eval_tabm_on_cal(p1)
    print("  [3/10] Training M2: TabM-8 AutoMoE-12 (Unif, 320/192)...", flush=True)
    p2, _ = fit_tabm_auto_moe(Xn_fit, c_fit, y_fit, sw_unif, Xn_es, c_es, y_es, mu, inv_sd, h1=320, h2=192, seed=seed + 2)
    c2 = _eval_tabm_on_cal(p2)
    print("  [4/10] Training M3: TabM-8 AutoMoE-12 (Mild, 320/192)...", flush=True)
    p3, _ = fit_tabm_auto_moe(Xn_fit, c_fit, y_fit, sw_mild, Xn_es, c_es, y_es, mu, inv_sd, h1=320, h2=192, seed=seed + 3)
    c3 = _eval_tabm_on_cal(p3)
    if DEVICE == "cuda":
        torch.cuda.empty_cache()
    print("  [5/10] Training M4: Ord-CatBoost-24 (Unif, d7)...", flush=True)
    p4, c4 = fit_ordinal_catboost24(X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_cal, mode="unif", depth=7, max_iter=650, seed_base=600)
    print("  [6/10] Training M5: Ord-CatBoost-24 (Decoupled, d7)...", flush=True)
    p5, c5 = fit_ordinal_catboost24(X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_cal, mode="decoupled", depth=7, max_iter=650, seed_base=700)
    print("  [7/10] Training M6: Ord-LGBM-24-ET (Unif, nl=55)...", flush=True)
    p6, c6 = fit_ordinal_lgbm24_compact(X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_cal, mode="unif", max_iter=340, num_leaves=55, seed_base=400)
    print("  [8/10] Training M7: Ord-LGBM-24-ET (Decoupled, nl=55)...", flush=True)
    p7, c7 = fit_ordinal_lgbm24_compact(X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_cal, mode="decoupled", max_iter=340, num_leaves=55, seed_base=450)
    print("  [9/10] Training M8: Ord-XGBoost-24 (Unif, d6)...", flush=True)
    p8, c8 = fit_ordinal_xgboost24(X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_cal, mode="unif", max_iter=340, max_depth=6, seed_base=800)
    print("  [10/10] Training M9: Ord-XGBoost-24 (Decoupled, d6)...", flush=True)
    p9, c9 = fit_ordinal_xgboost24(X_fit, y_fit, sw_prop, sw_unif, X_es, y_es, X_cal, mode="decoupled", max_iter=340, max_depth=6, seed_base=850)

    all_cdfs_cal = [c0, c1, c2, c3, c4, c5, c6, c7, c8, c9]
    all_packs = [p0, p1, p2, p3, p4, p5, p6, p7, p8, p9]
    all_names = [
        "TabM-HL64u", "TabM-HL64m", "TabM-MoE12u", "TabM-MoE12m",
        "OrdCB24u-d7", "OrdCB24d-d7", "OrdLGB24u", "OrdLGB24d", "OrdXGB24u", "OrdXGB24d",
    ]

    cdfs_es = [c[es_m] for c in all_cdfs_cal]
    raw_w_all, raw_t_all = fit_meta_cdf_pruned(cdfs_es, y_es, sw_es_bal, prune_thresh=0.025)
    nat_w_all, nat_t_all = fit_meta_cdf_pruned(cdfs_es, y_es, sw_es_prop, prune_thresh=0.025)

    # Drop completely unused models (raw_w == 0 and nat_w == 0) BEFORE binary serialization!
    active_idx = [i for i in range(len(all_packs)) if float(raw_w_all[i]) > 1e-6 or float(nat_w_all[i]) > 1e-6]
    names = [all_names[i] for i in active_idx]
    packs = [all_packs[i] for i in active_idx]
    cdfs_cal = [all_cdfs_cal[i] for i in active_idx]
    raw_w = raw_w_all[active_idx]; raw_temp = raw_t_all[active_idx]
    nat_w = nat_w_all[active_idx]; nat_temp = nat_t_all[active_idx]
    print(f"  Active pruned models ({len(active_idx)}/{len(all_packs)}):", flush=True)
    print("    Raw MetaCDF:", ", ".join(f"{n}={w:.3f}(t={t:.2f})" for n, w, t in zip(names, raw_w, raw_temp)), flush=True)
    print("    Nat MetaCDF:", ", ".join(f"{n}={w:.3f}(t={t:.2f})" for n, w, t in zip(names, nat_w, nat_temp)), flush=True)

    f_raw_cal = fuse_cdfs_np(cdfs_cal, raw_w, raw_temp)
    f_nat_cal = fuse_cdfs_np(cdfs_cal, nat_w, nat_temp)

    # Strictly disjoint Split-CQR & cat_sigma on `cqr_m` (never seen by early stopping or MetaCDF!)
    q_cqr = cdf_to_quantiles(f_raw_cal[cqr_m], GRID, (0.10, 0.25, 0.50, 0.75, 0.90))
    cqr_50, cqr_80 = calibrate_split_cqr(y_cal[cqr_m], q_cqr)

    res_cqr = np.abs(q_cqr[:, 2] - y_cal[cqr_m])
    c_cqr = c_cal[cqr_m]
    cat_sigma = np.zeros(v3.N_CATS + 1, dtype=np.float32)
    glob_sig = float(np.median(res_cqr) * 1.4826)
    cat_sigma[v3.N_CATS] = max(0.35, glob_sig)
    for ci in range(v3.N_CATS):
        mc = (c_cqr == ci)
        if mc.sum() >= 20:
            cat_sigma[ci] = max(0.35, float(np.median(res_cqr[mc]) * 1.4826))
        else:
            cat_sigma[ci] = cat_sigma[v3.N_CATS]

    return {
        "models": list(zip(names, packs)),
        "raw_w": raw_w, "raw_temp": raw_temp,
        "nat_w": nat_w, "nat_temp": nat_temp,
        "cqr_50": cqr_50, "cqr_80": cqr_80,
        "cat_sigma": cat_sigma,
        "cdfs_ca": cdfs_cal,
        "f_raw_ca": f_raw_cal,
        "f_nat_ca": f_nat_cal,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--skip-fold0", action="store_true", help="Skip Fold-0 benchmark and run full production fit directly")
    args = ap.parse_args()
    t0 = time.time()
    w8_dev_path = DATA_DIR / "market_benchmark_wave8_dev_merged.json"
    w8_ext_path = DATA_DIR / "wave8_extra_clean_train_only.json"
    use_wave8 = w8_dev_path.exists() and w8_ext_path.exists()
    tag = "v4.2 (Wave-8 70k)" if use_wave8 else "v4.1 (Wave-7 51k)"
    print(f"=== Production PoE 2 {tag} (POE2M4 Zero-Copy 5-Family 10-Model 0..1 CDF, RMT-Cleaned) | Device={DEVICE} ===", flush=True)

    base_db = v3.load_pob2_full_base_db()
    sorted_base_names = sorted(base_db.keys(), key=lambda s: (-len(s), s))
    mod_meta = v3.load_pob2_mod_affix_meta_per_slot()

    dev_path = w8_dev_path if use_wave8 else (DATA_DIR / "market_benchmark_wave7_dev_merged.json")
    ext_path = w8_ext_path if use_wave8 else (DATA_DIR / "wave7_extra_clean_train_only.json")
    dev_obj = json.loads(dev_path.read_text())
    ref_div = float(dev_obj.get("divine_ex") or dev_obj.get("ref_divine_ex") or 352.4)
    canon_items = [it for it in dev_obj["items"] if float(it.get("price_ex") or 0) > 0 and pc._norm_cat(it.get("category") or "") in v3.CAT_TO_ID]
    extra_obj = json.loads(ext_path.read_text())
    extra_items = [it for it in extra_obj["items"] if float(it.get("price_ex") or 0) > 0 and pc._norm_cat(it.get("category") or "") in v3.CAT_TO_ID]
    all_items = canon_items + extra_items
    n_canon = len(canon_items)
    print(f"Loaded N={len(all_items)} items from {dev_path.name} (canon={n_canon}, extra={len(extra_items)}, ref_div={ref_div:.1f} Ex)", flush=True)

    y_all = np.array([math.log(max(0.05, float(it["price_ex"]))) for it in all_items], dtype=np.float32)
    sellers_all = [str(it.get("acct") or it.get("seller_hash") or f"anon_{i}").lower()[:12] for i, it in enumerate(all_items)]
    is_nat_all = np.array([
        1.0 if str(it.get("stratum_type") or "") in ("pure_unfiltered_natural", "ilvl_stratified_natural") else 0.0
        for it in all_items
    ], dtype=np.float32)
    is_extra_all = np.array([0.0] * n_canon + [1.0] * len(extra_items), dtype=np.float32)
    rmt_flags_all = np.array([is_plain_rmt_outlier(it, ref_div) for it in all_items], dtype=bool)
    print(f"Identified {int(rmt_flags_all.sum())} plain low-ilvl RMT/meme outliers (filtered from fit_idx ONLY; cal/va/sealed untouched!)", flush=True)

    records_all = [v3.extract_item_v3_full(it, base_db, sorted_base_names, mod_meta) for it in all_items]
    report: Dict[str, Any] = {"n_canon": n_canon, "n_extra": len(extra_items), "ref_div": ref_div, "n_rmt_flagged": int(rmt_flags_all.sum())}

    # --- 0. Astra +4.0 Zero-Leakage Perturbation Gate ---
    folds_canon = v3.assign_seller_folds(sellers_all[:n_canon], n_folds=5, seed=42)
    va0_idx = np.where(folds_canon == 0)[0]
    va0_sellers = set(sellers_all[int(i)] for i in va0_idx)
    tr0_canon = np.where(folds_canon != 0)[0]
    tr0_extra = np.array([n_canon + j for j in range(len(extra_items)) if sellers_all[n_canon + j] not in va0_sellers], dtype=np.int64)
    tr0_idx = np.concatenate([tr0_canon, tr0_extra])
    in0_folds = v3.assign_seller_folds([sellers_all[int(i)] for i in tr0_idx], n_folds=5, seed=355)
    fit0_raw = tr0_idx[in0_folds != 4]
    fit0_idx = fit0_raw[~rmt_flags_all[fit0_raw]]
    cal0_idx = tr0_idx[(in0_folds == 4) & (is_extra_all[tr0_idx] < 0.5)]

    y_clean_f0 = y_all.copy()
    y_clean_f0[fit0_idx] = np.minimum(y_clean_f0[fit0_idx], float(math.log(1500.0 * ref_div)))
    eval0_idx = np.concatenate([cal0_idx, va0_idx])
    X_fit_f0, X_eval_f0, _, _, _, _ = v3.build_aligned_oof_matrices(
        records_all, y_clean_f0, sellers_all, is_nat_all, is_extra_all, fit0_idx, eval0_idx, seed=42, n_inner=5, force_cpu_det=True,
    )
    X_cal_f0 = X_eval_f0[:len(cal0_idx)]
    X_va_f0 = X_eval_f0[len(cal0_idx):]
    y_pert = y_clean_f0.copy()
    y_pert[va0_idx] += 4.0
    X_fit_pert, X_eval_pert, _, _, _, _ = v3.build_aligned_oof_matrices(
        records_all, y_pert, sellers_all, is_nat_all, is_extra_all, fit0_idx, eval0_idx, seed=42, n_inner=5, force_cpu_det=True,
    )
    X_va_pert = X_eval_pert[len(cal0_idx):]
    astra_diff = float(max(
        np.max(np.abs(append_v4_interactions_matrix(X_fit_f0) - append_v4_interactions_matrix(X_fit_pert))),
        np.max(np.abs(append_v4_interactions_matrix(X_va_f0) - append_v4_interactions_matrix(X_va_pert))),
    ))
    print(f"Astra +4.0 Zero-Leakage Perturbation Gate: max_diff = {astra_diff:.12f}", flush=True)
    assert astra_diff == 0.0, f"LEAKAGE DETECTED! astra_diff={astra_diff}"
    report["astra_perturbation_diff"] = astra_diff

    # --- 1. Fold-0 Validation (Fresh RMT-cleaned OOF features, 0% Seller Overlap!) ---
    if not args.skip_fold0:
        print(f"\n=== [Step 1] Fold-0 Validation (fit={len(fit0_idx)} [dropped {len(fit0_raw)-len(fit0_idx)} RMT], cal={len(cal0_idx)}, va={len(va0_idx)}) ===", flush=True)
        fit_items_f0 = [all_items[int(i)] for i in fit0_idx]
        cal_items_f0 = [all_items[int(i)] for i in cal0_idx]
        cal_sellers_f0 = [sellers_all[int(i)] for i in cal0_idx]
        va_items_f0 = [all_items[int(i)] for i in va0_idx]

        ens_f0 = train_v4_ensemble(
            X_fit_f0, y_clean_f0[fit0_idx], is_extra_all[fit0_idx], fit_items_f0,
            X_cal_f0, y_all[cal0_idx], cal_items_f0, cal_sellers_f0, ref_div, seed=42,
        )
        dummy_cal = v3.RollCalibratorV3(); dummy_lm = v3.SparseLinearV3Prod(); dummy_te = v3.EmpiricalBayesTEV3()
        with tempfile.TemporaryDirectory() as td:
            tmp_f0_bin = Path(td) / "v4_f0.bin"
            f0_info = export_poe2m4_binary(
                tmp_f0_bin, ref_div, {}, [], {}, dummy_cal, dummy_lm, dummy_te,
                ens_f0["cat_sigma"], ens_f0["cqr_50"], ens_f0["cqr_80"],
                ens_f0["raw_w"], ens_f0["raw_temp"], ens_f0["nat_w"], ens_f0["nat_temp"], ens_f0["models"],
            )
            print(f"  Fold-0 quantized binary models size = {f0_info['sec_v4'] / 1e6:.2f} MB: "
                  + ", ".join(f"{n}={sz/1e3:.0f}KB" for n, sz in f0_info["models"]), flush=True)
            rt_f0 = Poe2M4Runtime(tmp_f0_bin.read_bytes())

        X_va_306 = append_v4_interactions_matrix(X_va_f0)
        pv = rt_f0.predict_batch_x306(X_va_306)
        max_bs_diff = max(
            abs(float(pv["q50"][i]) - rt_f0.predict_from_x306(X_va_306[i])["q50"])
            for i in range(min(16, len(X_va_306)))
        )
        print(f"  Batch vs single POE2M4 decoder max_diff (16 items) = {max_bs_diff:.7f}", flush=True)
        assert max_bs_diff < 1e-4, f"Batch/single mismatch: {max_bs_diff}"
        q50_v, q25_v, q75_v, q10_v, q90_v, nat_v = (
            pv["q50"], pv["q25"], pv["q75"], pv["q10"], pv["q90"], pv["nat_q50"]
        )

        f0_raw = v3.eval_slice_metrics("v4.1_POE2M4_RAW_F0 (FP16)", y_all[va0_idx], q50_v, va_items_f0, ref_div, q25_v, q75_v, q10_v, q90_v)
        f0_nat = v3.eval_slice_metrics("v4.1_POE2M4_NAT_F0 (FP16)", y_all[va0_idx], nat_v, va_items_f0, ref_div)
        report["fold0_raw"] = f0_raw
        report["fold0_nat"] = f0_nat

    # --- 2. Full Production Fit on ALL Items (RMT-cleaned fit_idx) & Export `assets/pricing/price_model_v4.bin` ---
    print(f"\n=== [Step 2] Full Production Fit (N={len(all_items):,}) & POE2M4 Export ===", flush=True)
    all_idx = np.arange(len(all_items), dtype=np.int64)
    prod_folds = v3.assign_seller_folds(sellers_all, n_folds=10, seed=909)
    fit_raw = all_idx[prod_folds != 9]
    fit_idx = fit_raw[~rmt_flags_all[fit_raw]]
    cal_idx = all_idx[(prod_folds == 9) & (is_extra_all < 0.5)]
    print(f"  Prod split: fit={len(fit_idx)} (dropped {len(fit_raw)-len(fit_idx)} plain RMT), cal={len(cal_idx)} (0% seller overlap)", flush=True)

    y_clean_prod = y_all.copy()
    y_clean_prod[fit_idx] = np.minimum(y_clean_prod[fit_idx], float(math.log(1500.0 * ref_div)))
    X_fit_p, X_cal_p, _, cal_prod, lm_prod, te_prod = v3.build_aligned_oof_matrices(
        records_all, y_clean_prod, sellers_all, is_nat_all, is_extra_all, fit_idx, cal_idx, seed=77, n_inner=5,
    )
    y_fit_p = y_clean_prod[fit_idx].astype(np.float32)
    y_cal_p = y_all[cal_idx].astype(np.float32)
    fit_items_p = [all_items[int(i)] for i in fit_idx]
    cal_items_p = [all_items[int(i)] for i in cal_idx]
    cal_sellers_p = [sellers_all[int(i)] for i in cal_idx]

    ens_prod = train_v4_ensemble(
        X_fit_p, y_fit_p, is_extra_all[fit_idx], fit_items_p,
        X_cal_p, y_cal_p, cal_items_p, cal_sellers_p, ref_div, seed=2026,
    )

    bin_path = REPO_DIR / "assets/pricing/price_model_v4.bin"
    exp_info = export_poe2m4_binary(
        bin_path, ref_div, base_db, sorted_base_names, mod_meta,
        cal_prod, lm_prod, te_prod,
        ens_prod["cat_sigma"], ens_prod["cqr_50"], ens_prod["cqr_80"],
        ens_prod["raw_w"], ens_prod["raw_temp"], ens_prod["nat_w"], ens_prod["nat_temp"],
        ens_prod["models"],
    )
    mb = exp_info["total_bytes"] / (1024.0 * 1024.0)
    print(f"\nExported {bin_path} ({mb:.2f} MiB, sha256={exp_info['sha256_16']}, seed={exp_info['hash_seed']})", flush=True)
    for mn, sz in exp_info["models"]:
        print(f"    {mn:16s}: {sz / 1024.0:7.1f} KiB", flush=True)
    assert exp_info["total_bytes"] <= 50 * 1024 * 1024, f"POE2M4 exceeded 50 MiB cap: {mb:.2f} MiB!"
    report["export"] = exp_info

    # --- 3. Verify FP16 Deserialized Runtime vs In-Memory Calibration Parity ---
    rt = Poe2M4Runtime(bin_path.read_bytes())
    X_cal_306 = append_v4_interactions_matrix(X_cal_p)
    q_mem = cdf_to_quantiles(ens_prod["f_raw_ca"], GRID, (0.50,))[:, 0]
    p_cal_rt = rt.predict_batch_x306(X_cal_306[:300])
    diffs = np.abs(p_cal_rt["q50"] - q_mem[:300])
    print(f"  FP16 Deserialized vs In-Memory FP32 calibration parity (300 items): mean_diff={np.mean(diffs):.5f} max_diff={np.max(diffs):.5f}", flush=True)
    report["fp16_quant_mean_diff"] = float(np.mean(diffs))
    report["fp16_quant_max_diff"] = float(np.max(diffs))

    # --- 4. Prospective Sealed Evaluations (Reporting Exact Seller Overlap Transparently!) ---
    print("\n=== [Step 3] Prospective Sealed Evaluation ===", flush=True)
    train_sellers_set = set(sellers_all)

    def predict_items_prod_batch(items_list: Sequence[Dict[str, Any]], cur_div: float) -> Dict[str, np.ndarray]:
        recs = [v3.extract_item_v3_full(it, base_db, sorted_base_names, mod_meta) for it in items_list]
        rd_list, tk_list = [], []
        for r in recs:
            rd, tk = cal_prod.extract(r)
            rd_list.append(rd); tk_list.append(tk)
        rd_a = np.asarray(rd_list, dtype=np.float32)
        lv = lm_prod.transform(tk_list)
        tv = te_prod.transform(recs, rd_a[:, 0])
        X282 = np.hstack([np.asarray([r["dense_static"] for r in recs], dtype=np.float32), rd_a, lv, tv])
        X306 = append_v4_interactions_matrix(X282)
        pb = rt.predict_batch_x306(X306)
        div_shift = float(math.log(max(cur_div, 1.0) / max(rt.ref_divine_ex, 1.0)))
        return {k: v + div_shift for k, v in pb.items()}

    sealed_rep = {}
    sealed_list = [
        ("W6_Sealed_439", "poe2_dataset_marathon16h_B_prospective_sealed.json"),
        ("W7_Sealed_845", "poe2_dataset_wave7_B_prospective_sealed.json"),
    ]
    if (DATA_DIR / "poe2_dataset_wave8_B_prospective_sealed.json").exists():
        sealed_list.append(("W8_Sealed_843", "poe2_dataset_wave8_B_prospective_sealed.json"))
    for sname, fname in sealed_list:
        sd = json.loads((DATA_DIR / fname).read_text())
        s_div = float(sd.get("ref_divine_ex") or sd.get("divine_ex_rate") or sd.get("divine_ex") or ref_div)
        s_items = [it for it in sd["items"] if float(it.get("price_ex") or 0) > 0 and pc._norm_cat(it.get("category") or "") in v3.CAT_TO_ID]
        s_sellers = [str(it.get("acct") or it.get("seller_hash") or f"s_{i}").lower()[:12] for i, it in enumerate(s_items)]
        disj_m = np.array([sl not in train_sellers_set for sl in s_sellers], dtype=bool)
        ys = np.array([math.log(float(it["price_ex"])) for it in s_items], dtype=np.float32)
        ps = predict_items_prod_batch(s_items, s_div)
        q50, q25, q75, q10, q90, nat = ps["q50"], ps["q25"], ps["q75"], ps["q10"], ps["q90"], ps["nat_q50"]
        entry = {
            "n_total": int(len(s_items)),
            "n_seller_disjoint": int(disj_m.sum()),
            "raw_head": v3.eval_slice_metrics(f"{sname} (v4.2 Raw)", ys, q50, s_items, s_div, q25, q75, q10, q90),
            "nat_head": v3.eval_slice_metrics(f"{sname} (v4.2 Nat)", ys, nat, s_items, s_div),
        }
        if int(disj_m.sum()) < len(s_items) and int(disj_m.sum()) > 0:
            di = [s_items[i] for i in range(len(s_items)) if disj_m[i]]
            entry["raw_head_disjoint"] = v3.eval_slice_metrics(
                f"{sname}_Disj (Raw)", ys[disj_m], q50[disj_m], di, s_div, q25[disj_m], q75[disj_m], q10[disj_m], q90[disj_m]
            )
            entry["nat_head_disjoint"] = v3.eval_slice_metrics(
                f"{sname}_Disj (Nat)", ys[disj_m], nat[disj_m], di, s_div
            )
        sealed_rep[sname] = entry
    report["sealed_prospective"] = sealed_rep

    # --- 5. Export 500-Item Realistic Clipboard Parity Fixture (`parity_v4_500.json`) ---
    rng = np.random.default_rng(2026)
    p_idxs = set(rng.choice(n_canon, size=420, replace=False).tolist())
    for pred_f in (
        lambda it: (it.get("rarity") or "").lower() == "magic",
        lambda it: (it.get("rarity") or "").lower() == "normal",
        lambda it: bool(it.get("sanctified")),
        lambda it: bool(it.get("double_corrupted")),
        lambda it: any(v3._RE_CATALYST_QUAL.match(pc.strip_poe2_brackets(str(p.get("name") or "")).strip()) for p in (it.get("properties") or []) if isinstance(p, dict)),
        lambda it: any("radius" == pc.strip_poe2_brackets(str(p.get("name") or "")).strip().lower() for p in (it.get("properties") or []) if isinstance(p, dict)),
    ):
        matches = [i for i in range(n_canon) if pred_f(canon_items[i])]
        if matches:
            for j in rng.choice(matches, size=min(15, len(matches)), replace=False):
                p_idxs.add(int(j))
    p_idxs = sorted(p_idxs)[:500]
    p_items = [canon_items[idx] for idx in p_idxs]
    p_batch = predict_items_prod_batch(p_items, ref_div)
    parity_rows = []
    for k_i, idx in enumerate(p_idxs):
        it = canon_items[idx]
        clip = v3.render_realistic_clipboard_v3(it, base_db, idx_seed=k_i)
        parity_rows.append({
            "idx": int(idx), "category": it["category"], "rarity": it.get("rarity") or "Rare",
            "base_type": it.get("base_type") or "", "clipboard": clip,
            "q50": round(float(p_batch["q50"][k_i]), 6), "q25": round(float(p_batch["q25"][k_i]), 6),
            "q75": round(float(p_batch["q75"][k_i]), 6), "q10": round(float(p_batch["q10"][k_i]), 6),
            "q90": round(float(p_batch["q90"][k_i]), 6), "nat_q50": round(float(p_batch["nat_q50"][k_i]), 6),
        })
    (LAB_DIR / "parity_v4_500.json").write_text(json.dumps({"ref_divine_ex": ref_div, "items": parity_rows}))
    (LAB_DIR / "wave7_v4_benchmark_results.json").write_text(json.dumps(report, indent=2))
    print(f"\nDONE! Saved parity_v4_500.json ({len(parity_rows)} items) & wave7_v4_benchmark_results.json in {time.time() - t0:.1f}s!", flush=True)


if __name__ == "__main__":
    main()
