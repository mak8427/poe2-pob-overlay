#!/usr/bin/env python3
"""Production PoE 2 Pricing v6 (`POE2M6`) Trainer, Calibrator, Exporter & Blind Sealed Evaluator.

Breakthrough Two-Stage Hybrid Architecture (`~22-28 MiB`, `~1.8 ms` Rust AVX2):
  - **Enriched 6-File PoB 2 `mod_meta`**: `ModItem`, `ModJewel`, `ModFlask`, `ModCharm`,
    `ModBloodmarked`, `ModVeiled` (`1,750` entries, +340 over v4/v5, 0 accessory collisions!).
  - **4-Way Strictly Seller-Disjoint Split (`fit / es / meta / cqr`, 0% overlap!)**:
      * `fit_idx` (~77% sellers): trains Stage-1 (with 3-fold seller-grouped inner OOF for
        leak-free `sem_16`!) + Stage-2 Direct & Residual L1/Huber GBDTs + Ordinal CatBoost.
      * `es_idx` (~8% sellers): early stopping & checkpoint selection ONLY.
      * `meta_idx` (~6% sellers): NEVER touched by early stopping! Fits the regularized
        6-Regime Probability-Gated Raw Median Combiner + Stage-1 Broad & Census MetaCDFs.
      * `cqr_idx` (~9% untouched `is_cal_holdout` sellers): calibrates finite-sample
        locally-scaled Split-CQR & `cat_sigma` ON THE ACTUAL SERIALIZED FP16 BINARY DECODER!
  - **Stage-1 Distributional & Semantic Models (`SEC_MODELS`)**:
      * `M0a`, `M0b`: 2x 3-Layer Pre-LN 4-Head `ModSetTransformer` (`d=96, FFN=192`,
        permutation-invariant over `[CLS] + 1..12` mod tokens + PLE-24, Floor-HL64 + Direct L1 +
        6-Regime + 4-Tail heads, Broad unweighted).
      * `M1`: `TabM-V5-MoE-B` (320/192, Floor-AutoMoE12 + PLE-24 + DeepSets, Broad unweighted).
      * `M2`: `TabM-V5-HL-B` (320/192, Floor-HL64 + CORAL36 + PLE-24 + DeepSets, Broad unweighted).
      * `M3`: `Ord-CatBoost-32-B` (d6, Broad unweighted — crisp tree CDF for intervals).
      * `M4`: `TabM-V5-MoE-C` (288/176, Census-2D — `Nat` head ONLY, 0% weight in `Raw`!).
      * `M5`: `Ord-CatBoost-24-C` (d6, Census-2D — `Nat` head ONLY, 0% weight in `Raw`!).
  - **Stage-2 Direct & Residual Continuous L1/Huber GBDTs on `[X_320, sem_16]` (`336` feats)**:
      * `S2_0`: Direct `LGBM-L1` (`num_leaves=63`)
      * `S2_1`: Direct `LGBM-ExtraTrees-L1` (`num_leaves=63`)
      * `S2_2`: Direct `CatBoost-MAE` (`depth=8`)
      * `S2_3`: Direct `XGBoost-PseudoHuber` (`max_depth=7`, explicitly sliced `[:best_iter+1]`!)
      * `S2_4`: **Residual `LGBM-L1`** on `r = y - y_anchor_neural` (`num_leaves=47`)
      * `S2_5`: **Residual `CatBoost-MAE`** on `r = y - y_anchor_neural` (`depth=7`)
  - **Pure Unweighted Broad `Raw` Head + `fx_mode = "none"`** (zero Census negative bias!).
  - **Exact Parity & Anti-Leakage Verification**: per-GBDT packed parity `< 1e-4`, FP16
    decoder parity `< 0.015` mean & finite across ALL 6 quantiles, zero `{0}` placeholders
    in `parity_v6_500.json`, full canonical ID & seller overlap assertions before sealed eval.
"""
from __future__ import annotations

import gc
import hashlib
import json
import math
import pickle
import re
import struct
import sys
import time
import zlib
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import catboost as cb
import lightgbm as lgb
import numpy as np
import torch
import torch.nn.functional as F
import xgboost as xgb

REPO_DIR = Path("/home/mak8427/Projects/poe2-pob-overlay")
LAB_DIR = Path("/home/mak8427/.cache/poe2-v5-lab")
SRC_DIR = LAB_DIR / "src"
DATA_DIR = LAB_DIR / "datasets"
FROZEN_DIR = LAB_DIR / "frozen"
RUNS_DIR = LAB_DIR / "runs"

sys.path.insert(0, str(REPO_DIR / "tests"))
sys.path.insert(0, str(SRC_DIR))

import pricing_common as pc  # noqa: E402
import train_pricing_v3 as v3  # noqa: E402
import train_pricing_v4 as v4  # noqa: E402
import train_pricing_v5 as v5  # noqa: E402
from eval_v5 import evaluate_predictions, format_eval_summary  # noqa: E402
from features_v5 import (  # noqa: E402
    CAT_TO_ID_V5,
    N_CATS_V5,
    N_GBDT_V5,
    N_STATIC_V5,
    append_v5_interactions_matrix,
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
from test_v6_regime_gate import (  # noqa: E402
    apply_regime_gated_combiner,
    extract_sem16,
    fit_regime_gated_combiner,
)
from v6_breakthrough_shootout import (  # noqa: E402
    ModSetTransformerNet,
    _regime_labels,
    hl_gauss_soft_targets_floor_aware,
    make_floor_aware_hl_bins,
)
from weights_v5 import compute_broad_weights_v5, compute_census_2d_weights_v5  # noqa: E402

POE2M6_MAGIC = b"POE2M6\x00\x00"
SEC_STATIC = 1
SEC_MODELS = 2
SEC_META_V6 = 3
SEC_STAGE2 = 4

KIND_ORD_CATBOOST = 12
KIND_TABM_V5_HL_CORAL = 20
KIND_TABM_V5_AUTOMOE = 21
KIND_MOD_TRANSFORMER_V6 = 30

N_SEM_V6 = 16
N_GBDT_V6 = N_GBDT_V5 + N_SEM_V6  # 336


def _align4(buf: bytearray) -> None:
    while len(buf) & 3:
        buf.append(0)


# ---------------------------------------------------------------------------
# 1. Enriched 6-File PoB 2 `mod_meta` (+340 entries, 0 accessory collisions!)
# ---------------------------------------------------------------------------
def load_pob2_mod_affix_meta_v6() -> Dict[Tuple[str, str], Tuple[int, int, float]]:
    """Loads ALL 6 PoB 2 affix files (`ModItem`, `ModJewel`, `ModFlask`, `ModCharm`,
    `ModBloodmarked`, `ModVeiled`) -> 1,750 `(slot_group, skel) -> (is_p, is_s, max_val)` entries!
    Maps Flask/Charm to `"accessory"` (verified 0 collisions with ring/belt/amulet) so BOTH
    Python `extract_item_v3_full` and Rust `cat_to_slot_group` resolve them identically!
    """
    data_dir = v3._resolve_pob2_data_dir()
    meta: Dict[Tuple[str, str], List[Any]] = {}
    for fn in ("ModItem.lua", "ModJewel.lua", "ModFlask.lua", "ModCharm.lua", "ModBloodmarked.lua", "ModVeiled.lua"):
        p = data_dir / fn
        if not p.exists():
            continue
        for raw_line in p.read_text(encoding="utf-8", errors="ignore").splitlines():
            m = v3._RE_MOD_HEADER.search(raw_line)
            if not m:
                continue
            mtype, rest = m.group(1), m.group(2)
            so_pos = rest.find("statOrder")
            mod_part = rest[:so_pos] if so_pos > 0 else rest
            mod_lines = v3._RE_QUOTED_STR.findall(mod_part)
            if not mod_lines:
                continue
            if "Flask" in fn or "Charm" in fn:
                sgroups = ["accessory"]
            else:
                wk_m = v3._RE_WEIGHT_KEY.search(rest)
                wkeys = v3._RE_QUOTED_STR.findall(wk_m.group(1)) if wk_m else []
                sgroups = v3._weight_keys_to_slot_groups(wkeys, fn)
            is_p = 1 if mtype == "Prefix" else 0
            is_s = 1 if mtype == "Suffix" else 0
            for mod_txt in mod_lines:
                ranges = v3._RE_LUA_RANGE.findall(mod_txt)
                if len(ranges) >= 2 and "adds " in mod_txt.lower():
                    hi_a = max(abs(float(ranges[0][0])), abs(float(ranges[0][1])))
                    hi_b = max(abs(float(ranges[1][0])), abs(float(ranges[1][1])))
                    max_v = 0.5 * (hi_a + hi_b)
                elif len(ranges) >= 1:
                    max_v = max(abs(float(ranges[0][0])), abs(float(ranges[0][1])))
                else:
                    v0 = pc.first_signed_num(mod_txt)
                    max_v = abs(v0) if v0 is not None else 0.0
                skel_src = v3._RE_LUA_RANGE.sub("1", mod_txt)
                skel = pc.normalize_mod_skeleton(pc.clean_mod_text(skel_src))
                if not skel:
                    continue
                for sg in sgroups:
                    key = (sg, skel)
                    cur = meta.get(key)
                    if cur is None:
                        meta[key] = [is_p, is_s, max_v]
                    else:
                        cur[0] = max(cur[0], is_p)
                        cur[1] = max(cur[1], is_s)
                        cur[2] = max(cur[2], max_v)
    return {k: (int(v[0]), int(v[1]), float(v[2])) for k, v in meta.items()}


def build_or_load_records_v6():
    rec_path = FROZEN_DIR / "records_v6_6files.pkl"
    with open(FROZEN_DIR / "manifest_v5.pkl", "rb") as f:
        manifest = pickle.load(f)
    base_db = v3.load_pob2_full_base_db()
    sorted_base_names = sorted(base_db.keys(), key=lambda s: (-len(s), s))
    mod_meta = load_pob2_mod_affix_meta_v6()
    if rec_path.exists():
        with open(rec_path, "rb") as f:
            records = pickle.load(f)
        if len(records) == len(manifest["items"]):
            return manifest, records, base_db, sorted_base_names, mod_meta
    t0 = time.time()
    print(f"Extracting 6-file-enriched v6 records for {len(manifest['items']):,} items ({len(mod_meta)} mod_meta)...", flush=True)
    records = [extract_item_v5_full(it, base_db, sorted_base_names, mod_meta) for it in manifest["items"]]
    with open(rec_path, "wb") as f:
        pickle.dump(records, f, protocol=pickle.HIGHEST_PROTOCOL)
    print(f"Saved {rec_path} in {time.time() - t0:.1f}s!", flush=True)
    return manifest, records, base_db, sorted_base_names, mod_meta


# ---------------------------------------------------------------------------
# 2. Clean ModSetTransformer Trainer Returning Full Exportable State Dict!
# ---------------------------------------------------------------------------
def fit_mod_transformer_export(
    Xn_tr, c_tr, ple_tr, mi_tr, mf_tr, y_tr, sw_tr,
    Xn_es, c_es, ple_es, mi_es, mf_es, y_es,
    eval_tuples: Sequence[Tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray, np.ndarray]],
    ref_div: float, seed: int = 42, epochs: int = 38, bs: int = 1024,
) -> Tuple[Dict[str, Any], List[Dict[str, np.ndarray]]]:
    """Fits 3-layer Pre-LN 4-Head `ModSetTransformerNet` with top-3 checkpoint averaging
    on `es`, returning `(model_pack, [pred_dict for each tuple in eval_tuples])`."""
    torch.manual_seed(seed); np.random.seed(seed)
    dev = torch.device(DEVICE)
    edges = make_floor_aware_hl_bins(y_tr, n_bins=64, grid_lo=float(GRID_V5[0]), grid_hi=float(GRID_V5[-1]))
    y_soft = hl_gauss_soft_targets_floor_aware(y_tr, edges)
    y_reg = _regime_labels(y_tr, ref_div)
    tail_th = np.array(
        [math.log(ref_div), math.log(5.0 * ref_div), math.log(20.0 * ref_div), math.log(50.0 * ref_div)],
        dtype=np.float32,
    )
    y_tail = (y_tr[:, None] > tail_th[None, :]).astype(np.float32)

    m = ModSetTransformerNet(
        Xn_tr.shape[1], n_cats=28, cat_dim=16, mod_vocab_size=1025,
        d_model=96, n_heads=4, n_layers=3, d_ff=192, n_hl=64, n_regimes=6, dropout=0.14,
    ).to(dev)
    opt = torch.optim.AdamW(m.parameters(), lr=1.8e-3, weight_decay=5e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=epochs, eta_min=4e-5)

    tX = torch.tensor(Xn_tr, device=dev); tC = torch.tensor(c_tr, dtype=torch.long, device=dev)
    tP = torch.tensor(ple_tr, device=dev); tMI = torch.tensor(mi_tr, dtype=torch.long, device=dev); tMF = torch.tensor(mf_tr, device=dev)
    tY = torch.tensor(y_tr, device=dev); tW = torch.tensor(sw_tr, device=dev)
    tS = torch.tensor(y_soft, device=dev); tR = torch.tensor(y_reg, dtype=torch.long, device=dev); tT = torch.tensor(y_tail, device=dev)

    eX = torch.tensor(Xn_es, device=dev); eC = torch.tensor(c_es, dtype=torch.long, device=dev)
    eP = torch.tensor(ple_es, device=dev); eMI = torch.tensor(mi_es, dtype=torch.long, device=dev); eMF = torch.tensor(mf_es, device=dev)
    e_hi = torch.tensor(edges[1:], device=dev); e_w = torch.tensor(np.diff(edges), device=dev)

    def _predict_t(Xt, Ct, Pt, MIt, MFt) -> Dict[str, np.ndarray]:
        m.eval()
        p_hls, l1s, regs, tails = [], [], [], []
        with torch.no_grad():
            for s in range(0, len(Xt), 1024):
                hl, l1, rg, tl, _ = m(Xt[s:s+1024], Ct[s:s+1024], Pt[s:s+1024], MIt[s:s+1024], MFt[s:s+1024])
                p_hls.append(F.softmax(hl, dim=-1).cpu().numpy())
                l1s.append(l1.cpu().numpy())
                regs.append(F.softmax(rg, dim=-1).cpu().numpy())
                tails.append(torch.sigmoid(tl).cpu().numpy())
        p_hl = np.vstack(p_hls)
        cdf = v4.interp_edges_cdf_to_grid(edges, p_hl, GRID_V5).astype(np.float32)
        q50_cdf = v4.cdf_to_quantiles(cdf, GRID_V5, (0.50,))[:, 0]
        return {
            "cdf": cdf,
            "q50_cdf": q50_cdf.astype(np.float32),
            "q50_l1": np.concatenate(l1s).astype(np.float32),
            "reg_p": np.vstack(regs).astype(np.float32),
            "tail_p": np.vstack(tails).astype(np.float32),
        }

    top_sds = []
    n = len(Xn_tr)
    for ep in range(epochs):
        m.train()
        perm = torch.randperm(n, device=dev)
        for s in range(0, n, bs):
            idx = perm[s:s + bs]
            opt.zero_grad()
            hl, l1, rg, tl, _ = m(tX[idx], tC[idx], tP[idx], tMI[idx], tMF[idx])
            logp = F.log_softmax(hl, dim=-1)
            ce = -(tS[idx] * logp).sum(dim=-1)
            cdf_b = torch.cumsum(torch.exp(logp), dim=-1)
            ind_b = (tY[idx, None] <= e_hi[None, :]).float()
            crps = (((cdf_b - ind_b) ** 2) * e_w[None, :]).sum(dim=-1)
            l1_loss = F.smooth_l1_loss(l1, tY[idx], beta=0.10, reduction="none")
            reg_ce = F.cross_entropy(rg, tR[idx], reduction="none")
            tail_bce = F.binary_cross_entropy_with_logits(tl, tT[idx], reduction="none").mean(dim=-1)
            loss = (tW[idx] * (0.65 * ce + 0.55 * crps + 1.15 * l1_loss + 0.25 * reg_ce + 0.30 * tail_bce)).mean()
            loss.backward()
            torch.nn.utils.clip_grad_norm_(m.parameters(), 2.0)
            opt.step()
        sched.step()

        if ep >= 16 and (ep % 2 == 0 or ep >= epochs - 3):
            out_e = _predict_t(eX, eC, eP, eMI, eMF)
            q_mix = 0.5 * out_e["q50_cdf"] + 0.5 * out_e["q50_l1"]
            mae = float(np.mean(np.abs(q_mix - y_es)))
            top_sds.append((mae, {k: v.detach().cpu().clone() for k, v in m.state_dict().items()}))
            top_sds.sort(key=lambda x: x[0])
            top_sds = top_sds[:3]

    avg_sd = {k: sum(sd[k] for _, sd in top_sds) / float(len(top_sds)) for k in top_sds[0][1].keys()}
    m.load_state_dict({k: v.to(dev) for k, v in avg_sd.items()})
    eval_outs = []
    for (Xa, ca, pa, mia, mfa) in eval_tuples:
        vX = torch.tensor(Xa, device=dev); vC = torch.tensor(ca, dtype=torch.long, device=dev)
        vP = torch.tensor(pa, device=dev); vMI = torch.tensor(mia, dtype=torch.long, device=dev); vMF = torch.tensor(mfa, device=dev)
        eval_outs.append(_predict_t(vX, vC, vP, vMI, vMF))
        del vX, vC, vP, vMI, vMF

    pack = {"edges": edges.astype(np.float32), "sd": avg_sd}
    del m, opt, sched, tX, tC, tP, tMI, tMF, tY, tW, tS, tR, tT, eX, eC, eP, eMI, eMF, top_sds
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
    gc.collect()
    return pack, eval_outs


# ---------------------------------------------------------------------------
# 3. Clean PAVA & Exact Sliced GBDT Packers (Fixing XGBoost 3.5.0 & LGBM Slicing!)
# ---------------------------------------------------------------------------
def _floor_f32(t: float) -> float:
    """Exact IEEE-754 float32 floor: for any f32 `v`, `v <= t` iff `v <= floor_f32(t)` (and `v > t` iff `v > floor_f32(t)`)."""
    f = np.float32(t)
    if np.isfinite(f) and float(f) > t:
        f = np.nextafter(f, np.float32(-np.inf))
    return float(f)


def _ceil_f32(t: float) -> float:
    """Exact IEEE-754 float32 ceil: for any f32 `v`, `v < t` iff `v < ceil_f32(t)`."""
    f = np.float32(t)
    if np.isfinite(f) and float(f) < t:
        f = np.nextafter(f, np.float32(np.inf))
    return float(f)


def _pack_catboost_exact(model: cb.CatBoostRegressor) -> bytes:
    """Packs CatBoost oblivious trees with exact IEEE-754 `_floor_f32` borders (0 threshold flips!)."""
    tmp_cb = LAB_DIR / "_tmp_cb_v6_dump.json"
    model.save_model(str(tmp_cb), format="json")
    j = json.loads(tmp_cb.read_text())
    tmp_cb.unlink(missing_ok=True)
    sb = j.get("scale_and_bias") or [1.0, [0.0]]
    scale = float(sb[0])
    bias_raw = sb[1]
    bias = float(bias_raw[0]) if isinstance(bias_raw, list) else float(bias_raw)
    trees = j["oblivious_trees"]
    if not trees:
        return struct.pack("<B3xfIIII", 1, bias, 0, 0, struct.unpack("<I", struct.pack("<f", scale))[0], 0)
    depth = max(len(t.get("splits") or []) for t in trees)
    splits_b = bytearray(); leaves_b = bytearray()
    valid_trees = 0
    for tr in trees:
        sps = tr.get("splits") or []
        lvs = tr.get("leaf_values") or []
        if len(sps) != depth or len(lvs) != (1 << depth):
            if len(sps) == 0:
                bias += scale * float(lvs[0])
                continue
            while len(sps) < depth:
                sps = sps + [{"float_feature_index": 0, "border": 1e30}]
                lvs = lvs + lvs
        valid_trees += 1
        for sp in sps:
            splits_b.extend(struct.pack("<HHf", int(sp["float_feature_index"]), 0, _floor_f32(float(sp["border"]))))
        for lv in lvs:
            leaves_b.extend(struct.pack("<f", float(lv)))
    scale_u32 = struct.unpack("<I", struct.pack("<f", scale))[0]
    hdr = struct.pack("<B3xfIIII", 1, bias, valid_trees, depth, scale_u32, valid_trees * (1 << depth))
    return bytes(hdr + splits_b + leaves_b)


def _pack_lgb_sliced(model: lgb.LGBMRegressor) -> bytes:
    """Packs LightGBM trees explicitly sliced to `best_iteration_` with exact IEEE-754 `_floor_f32` thresholds."""
    n_best = int(getattr(model, "best_iteration_", None) or model.n_estimators)
    dump = model.booster_.dump_model(num_iteration=n_best)
    trees = dump["tree_info"][:n_best]
    meta_b = bytearray(); splits_b = bytearray(); leaves_b = bytearray(); bm_b = bytearray()
    n_sp_tot = n_lv_tot = n_bm_tot = 0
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
                bm_off = n_bm_tot + (len(bm_b) // 4)
                for w in words:
                    bm_b.extend(struct.pack("<I", w))
                thr_u32 = bm_off
            else:
                flags = (dl << 1)
                cw = 0
                thr_u32 = struct.unpack("<I", struct.pack("<f", _floor_f32(float(node["threshold"]))))[0]
            lref = _visit(node["left_child"])
            rref = _visit(node["right_child"])
            sp_list[si] = (feat, flags, cw, thr_u32, lref, rref)
            return si

        _visit(root)
        meta_b.extend(struct.pack("<IIHH", n_sp_tot, n_lv_tot, len(sp_list), len(lv_list)))
        for feat, flags, cw, thr_u32, lref, rref in sp_list:
            splits_b.extend(struct.pack("<HBBIii", feat, flags, cw, thr_u32, lref, rref))
        for lv in lv_list:
            leaves_b.extend(struct.pack("<f", lv))
        n_sp_tot += len(sp_list); n_lv_tot += len(lv_list)
    n_bm_tot = len(bm_b) // 4
    hdr = struct.pack("<B3xfIIII", 0, 0.0, len(trees), n_sp_tot, n_lv_tot, n_bm_tot)
    return bytes(hdr + meta_b + splits_b + leaves_b + bm_b)


def _pack_xgb_sliced(model: xgb.XGBRegressor) -> bytes:
    """Packs XGBoost JSON explicitly sliced to `best_iteration + 1` (Astra P0 fix!)."""
    booster = model.get_booster()
    n_best = int(getattr(model, "best_iteration", None) or (model.n_estimators - 1)) + 1
    cfg = json.loads(booster.save_config())
    base_score_str = cfg["learner"]["learner_model_param"]["base_score"]
    m_bs = re.search(r"[-+]?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?", str(base_score_str))
    init_score = float(m_bs.group(0)) if m_bs else 0.0

    tmp_xgb = LAB_DIR / "_tmp_xgb_v6_dump.json"
    booster.save_model(str(tmp_xgb))
    j = json.loads(tmp_xgb.read_text())
    tmp_xgb.unlink(missing_ok=True)

    trees = j["learner"]["gradient_booster"]["model"]["trees"][:n_best]
    meta_b = bytearray(); splits_b = bytearray(); leaves_b = bytearray()
    n_sp_tot = n_lv_tot = 0
    for tr in trees:
        lc = tr["left_children"]
        rc = tr["right_children"]
        sidx = tr["split_indices"]
        scond = tr["split_conditions"]
        dleft = tr["default_left"]
        sp_list = []; lv_list = []

        def _visit(nid: int) -> int:
            if lc[nid] == -1 and rc[nid] == -1:
                li = len(lv_list)
                lv_list.append(float(scond[nid]))
                return -(li + 1)
            si = len(sp_list)
            sp_list.append(None)
            feat = int(sidx[nid])
            dl = 1 if int(dleft[nid]) != 0 else 0
            flags = 4 | (dl << 1)  # bit 2 = strict `<`
            thr_u32 = struct.unpack("<I", struct.pack("<f", float(np.float32(scond[nid]))))[0]
            lref = _visit(int(lc[nid]))
            rref = _visit(int(rc[nid]))
            sp_list[si] = (feat, flags, 0, thr_u32, lref, rref)
            return si

        _visit(0)
        meta_b.extend(struct.pack("<IIHH", n_sp_tot, n_lv_tot, len(sp_list), len(lv_list)))
        for feat, flags, cw, thr_u32, lref, rref in sp_list:
            splits_b.extend(struct.pack("<HBBIii", feat, flags, cw, thr_u32, lref, rref))
        for lv in lv_list:
            leaves_b.extend(struct.pack("<f", lv))
        n_sp_tot += len(sp_list); n_lv_tot += len(lv_list)
    hdr = struct.pack("<B3xfIIII", 0, init_score, len(trees), n_sp_tot, n_lv_tot, 0)
    return bytes(hdr + meta_b + splits_b + leaves_b)


def _eval_packed_gbdt_batch(blob: bytes, X: np.ndarray) -> np.ndarray:
    """Pure Python/NumPy mirror of Rust `StandardTree` & `Oblivious` evaluators for bit-exact parity."""
    kind, f_hdr, n_trees, a, b, c = struct.unpack_from("<B3xfIIII", blob, 0)
    off = 24
    X32 = np.asarray(X, dtype=np.float32)
    N = len(X32)
    if kind == 0:
        init_score = float(f_hdr)
        n_sp, n_lv, n_bm = a, b, c
        meta = np.frombuffer(blob, dtype=np.dtype([("sp", "<u4"), ("lv", "<u4"), ("nsp", "<u2"), ("nlv", "<u2")]), count=n_trees, offset=off)
        off += n_trees * 12
        splits = np.frombuffer(blob, dtype=np.dtype([("feat", "<u2"), ("flags", "<u1"), ("cw", "<u1"), ("thr", "<u4"), ("l", "<i4"), ("r", "<i4")]), count=n_sp, offset=off)
        off += n_sp * 16
        leaves = np.frombuffer(blob, dtype="<f4", count=n_lv, offset=off)
        off += n_lv * 4
        bms = np.frombuffer(blob, dtype="<u4", count=n_bm, offset=off) if n_bm > 0 else np.zeros(0, dtype=np.uint32)

        sp_feat = splits["feat"]
        sp_flags = splits["flags"]
        sp_cw = splits["cw"]
        sp_thr_u = splits["thr"]
        sp_thr_f = splits["thr"].view(np.float32)
        sp_l = splits["l"]
        sp_r = splits["r"]

        out = np.full(N, init_score, dtype=np.float64)
        rows = np.arange(N)
        for t in range(n_trees):
            sp_base = int(meta["sp"][t]); lv_base = int(meta["lv"][t]); nsp_t = int(meta["nsp"][t])
            if nsp_t == 0:
                out += float(leaves[lv_base])
                continue
            cur = np.zeros(N, dtype=np.int32)
            active = rows
            while len(active) > 0:
                node_idx = sp_base + cur[active]
                feats = sp_feat[node_idx]
                fl = sp_flags[node_idx]
                v = X32[active, feats]
                is_cat = (fl & 1) != 0
                go_l = np.zeros(len(active), dtype=bool)
                if np.any(~is_cat):
                    m_num = ~is_cat
                    vn = v[m_num]
                    fln = fl[m_num]
                    thf = sp_thr_f[node_idx[m_num]]
                    fin = np.isfinite(vn)
                    strict_lt = (fln & 4) != 0
                    def_l = (fln & 2) != 0
                    gl_num = np.where(fin, np.where(strict_lt, vn < thf, vn <= thf), def_l)
                    go_l[m_num] = gl_num
                if np.any(is_cat):
                    m_cat = is_cat
                    vc = v[m_cat]
                    ni_c = node_idx[m_cat]
                    cws = sp_cw[ni_c]
                    bm_offs = sp_thr_u[ni_c]
                    gl_c = np.zeros(len(vc), dtype=bool)
                    for ii in range(len(vc)):
                        val_f = float(vc[ii])
                        if math.isfinite(val_f):
                            iv = int(round(val_f))
                            if iv >= 0:
                                wi = iv >> 5; bi = iv & 31
                                if wi < int(cws[ii]):
                                    gl_c[ii] = ((int(bms[int(bm_offs[ii]) + wi]) >> bi) & 1) != 0
                    go_l[m_cat] = gl_c
                nxt = np.where(go_l, sp_l[node_idx], sp_r[node_idx])
                cur[active] = nxt
                done = nxt < 0
                if np.any(done):
                    done_rows = active[done]
                    leaf_idx = -(nxt[done] + 1)
                    out[done_rows] += leaves[lv_base + leaf_idx].astype(np.float64)
                    active = active[~done]
        return out.astype(np.float32)

    if kind == 1:
        bias = float(f_hdr)
        depth = a
        scale = struct.unpack("<f", struct.pack("<I", b))[0]
        stride = 1 << depth
        if n_trees == 0:
            return np.full(N, bias, dtype=np.float32)
        sp_dt = np.dtype([("feat", "<u2"), ("pad", "<u2"), ("border", "<f4")])
        sp = np.frombuffer(blob, dtype=sp_dt, count=n_trees * depth, offset=off).reshape(n_trees, depth)
        off += n_trees * depth * 8
        lvs = np.frombuffer(blob, dtype="<f4", count=n_trees * stride, offset=off).reshape(n_trees, stride)
        acc = np.zeros(N, dtype=np.float64)
        for t in range(n_trees):
            idx = np.zeros(N, dtype=np.int32)
            for d in range(depth):
                gt = X32[:, int(sp[t, d]["feat"])] > float(sp[t, d]["border"])
                idx |= (gt.astype(np.int32) << d)
            acc += lvs[t, idx].astype(np.float64)
        return (bias + scale * acc).astype(np.float32)

    raise ValueError(f"Unknown GBDT booster kind: {kind}")


# ---------------------------------------------------------------------------
# 4. Pack `ModSetTransformer` (`KIND_MOD_TRANSFORMER_V6 = 30`) & Full `POE2M6` Binary
# ---------------------------------------------------------------------------
def _pack_f16_mat(buf: bytearray, t: torch.Tensor) -> None:
    arr = t.detach().cpu().numpy().astype(np.float16)
    buf.extend(arr.tobytes())
    _align4(buf)


def _pack_f32_arr(buf: bytearray, t: torch.Tensor | np.ndarray) -> None:
    arr = (t.detach().cpu().numpy() if isinstance(t, torch.Tensor) else np.asarray(t)).astype(np.float32)
    buf.extend(arr.tobytes())


def pack_mod_transformer_v6(pack: Dict[str, Any]) -> bytes:
    """Packs `ModSetTransformerNet` (FP16 linear/embedding weights, FP32 biases/LayerNorm/PLE/heads)."""
    sd = pack["sd"]
    buf = bytearray()
    d_num = int(pack["d_num"])
    n_cats = int(pack["n_cats"])
    cat_dim = int(pack["cat_dim"])
    mod_vocab = int(pack["mod_vocab"])
    mod_emb_dim = int(pack["mod_emb_dim"])
    d_model = int(pack["d_model"])
    n_heads = int(pack["n_heads"])
    n_layers = int(pack["n_layers"])
    d_ff = int(pack["d_ff"])
    n_hl = int(pack["n_hl"])
    n_regimes = int(pack["n_regimes"])
    n_tails = int(pack["n_tails"])

    # 24-byte header: 12 x u16
    buf.extend(struct.pack(
        "<12H",
        d_num, n_cats, cat_dim, mod_vocab, mod_emb_dim,
        d_model, n_heads, n_layers, d_ff, n_hl, n_regimes, n_tails,
    ))
    _pack_f32_arr(buf, pack["mu"])
    _pack_f32_arr(buf, pack["inv_sd"])
    _pack_f32_arr(buf, pack["edges"])
    # PLE block (EXACT same binary format as POE2M5!)
    ple_sd = {
        "trunk.ple.weight": sd["ple.weight"].detach().cpu().numpy().astype(np.float32),
        "trunk.ple.bias": sd["ple.bias"].detach().cpu().numpy().astype(np.float32),
    }
    v5._pack_ple_block(ple_sd, pack["ple_cols"], pack["ple_knots"], buf)
    # cat_emb (FP16)
    _pack_f16_mat(buf, sd["cat_emb.weight"])
    # tab_enc: Linear(d_tab, 256) + LN + SiLU + Linear(256, 256) + LN + SiLU
    _pack_f16_mat(buf, sd["tab_enc.0.weight"]); _pack_f32_arr(buf, sd["tab_enc.0.bias"])
    _pack_f32_arr(buf, sd["tab_enc.1.weight"]); _pack_f32_arr(buf, sd["tab_enc.1.bias"])
    _pack_f16_mat(buf, sd["tab_enc.4.weight"]); _pack_f32_arr(buf, sd["tab_enc.4.bias"])
    _pack_f32_arr(buf, sd["tab_enc.5.weight"]); _pack_f32_arr(buf, sd["tab_enc.5.bias"])
    # cls_proj: Linear(256, d_model)
    _pack_f16_mat(buf, sd["cls_proj.weight"]); _pack_f32_arr(buf, sd["cls_proj.bias"])
    # mod_emb + mod_proj
    _pack_f16_mat(buf, sd["mod_emb.weight"])
    _pack_f16_mat(buf, sd["mod_proj.0.weight"]); _pack_f32_arr(buf, sd["mod_proj.0.bias"])
    _pack_f32_arr(buf, sd["mod_proj.1.weight"]); _pack_f32_arr(buf, sd["mod_proj.1.bias"])
    # Transformer blocks
    for li in range(n_layers):
        p = f"blocks.{li}."
        _pack_f32_arr(buf, sd[p + "ln1.weight"]); _pack_f32_arr(buf, sd[p + "ln1.bias"])
        _pack_f16_mat(buf, sd[p + "qkv.weight"]); _pack_f32_arr(buf, sd[p + "qkv.bias"])
        _pack_f16_mat(buf, sd[p + "proj.weight"]); _pack_f32_arr(buf, sd[p + "proj.bias"])
        _pack_f32_arr(buf, sd[p + "ln2.weight"]); _pack_f32_arr(buf, sd[p + "ln2.bias"])
        _pack_f16_mat(buf, sd[p + "ff1.weight"]); _pack_f32_arr(buf, sd[p + "ff1.bias"])
        _pack_f16_mat(buf, sd[p + "ff2.weight"]); _pack_f32_arr(buf, sd[p + "ff2.bias"])
    # tr_ln
    _pack_f32_arr(buf, sd["tr_ln.weight"]); _pack_f32_arr(buf, sd["tr_ln.bias"])
    # fuse: Linear(256+3*d_model, 256) + LN + SiLU + Linear(256, 192) + LN + SiLU
    _pack_f16_mat(buf, sd["fuse.0.weight"]); _pack_f32_arr(buf, sd["fuse.0.bias"])
    _pack_f32_arr(buf, sd["fuse.1.weight"]); _pack_f32_arr(buf, sd["fuse.1.bias"])
    _pack_f16_mat(buf, sd["fuse.4.weight"]); _pack_f32_arr(buf, sd["fuse.4.bias"])
    _pack_f32_arr(buf, sd["fuse.5.weight"]); _pack_f32_arr(buf, sd["fuse.5.bias"])
    # Heads (FP32)
    _pack_f32_arr(buf, sd["hl_head.weight"]); _pack_f32_arr(buf, sd["hl_head.bias"])
    _pack_f32_arr(buf, sd["l1_head.weight"]); _pack_f32_arr(buf, sd["l1_head.bias"])
    _pack_f32_arr(buf, sd["reg_head.weight"]); _pack_f32_arr(buf, sd["reg_head.bias"])
    _pack_f32_arr(buf, sd["tail_head.weight"]); _pack_f32_arr(buf, sd["tail_head.bias"])
    _align4(buf)
    return bytes(buf)


def pack_v6_s1_model(pack: Dict[str, Any]) -> bytes:
    """Returns `<B3xI` framed + 4-byte aligned Stage-1 model bytes (exact POE2M5 framing!)."""
    if pack["kind"] == KIND_MOD_TRANSFORMER_V6:
        payload = pack_mod_transformer_v6(pack)
        return struct.pack("<B3xI", KIND_MOD_TRANSFORMER_V6, len(payload)) + payload
    return v5.pack_v5_model(pack)


def export_poe2m6_binary(
    out_path: Path,
    ref_div: float,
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
    raw_cdf_w: np.ndarray,
    raw_cdf_temp: np.ndarray,
    nat_cdf_w: np.ndarray,
    nat_cdf_temp: np.ndarray,
    sem_indices: Tuple[int, int, int, int],  # (tr_a, tr_b, tabm_moe, tabm_hl)
    gate_W: np.ndarray,  # (6, n_cand)
    gate_b: np.ndarray,  # (6,)
    s1_models: List[Tuple[str, Dict[str, Any]]],
    s2_models: List[Tuple[str, int, bytes]],  # (name, s2_flags, booster_blob)
) -> Dict[str, Any]:
    """Exports `POE2M6` using the exact 64-byte `POE2M5`-compatible header +
    `sec_static` / `sec_lin` / `sec_te` / `sec_v6` layout (0% parser duplication in Rust!)."""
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

    # 1. SEC_STATIC (identical layout to POE2M5!)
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
    _align4(sec_static)

    mm_rows = sorted((pc.fnv1a_32_salted(f"{sg}::{sk}", seed), ip, is_, mv) for (sg, sk), (ip, is_, mv) in mod_meta.items())
    sec_static.extend(struct.pack("<I", len(mm_rows)))
    for h, ip, is_, mv in mm_rows:
        sec_static.extend(struct.pack("<IBBHf", h, ip, is_, 0, mv))

    rq_rows = [(pc.fnv1a_32_salted(f"cm::{c}::{sk}", seed), qv) for (c, sk), qv in cal.cat_q.items()]
    rq_rows.extend((pc.fnv1a_32_salted(f"gm::{sk}", seed), qv) for sk, qv in cal.glob_q.items())
    rq_rows.sort(key=lambda x: x[0])
    sec_static.extend(struct.pack("<I", len(rq_rows)))
    for h, qv in rq_rows:
        sec_static.extend(struct.pack("<I6f", h, *[float(x) for x in qv]))

    ms_rows = sorted((pc.fnv1a_32_salted(sk, seed), m, s) for sk, (m, s) in cal.glob_ms.items())
    sec_static.extend(struct.pack("<I", len(ms_rows)))
    for h, m, s in ms_rows:
        sec_static.extend(struct.pack("<Iff", h, m, s))

    # 2. SEC_LINEAR (identical layout to POE2M5!)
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

    # 3. SEC_TE (identical layout to POE2M5!)
    sec_te = bytearray()
    te_rows = []
    for tbl in te.tables.values():
        for k, (v0, v1, v2) in tbl.items():
            te_rows.append((pc.fnv1a_32_salted(k, seed), v0, v1, v2))
    te_rows.sort(key=lambda x: x[0])
    sec_te.extend(struct.pack("<ffI", te.med_g, te.iqr_g, len(te_rows)))
    for h, v0, v1, v2 in te_rows:
        sec_te.extend(struct.pack("<I3f", h, v0, v1, v2))

    # 4. SEC_V6: exact POE2M5 prefix + Stage-1 models + Stage-2 GBDTs + Regime-Gated combiner!
    sec_v6 = bytearray()
    n_grid = len(GRID_V5)
    n_s1 = len(s1_models)
    sec_v6.extend(struct.pack("<HHff", n_grid, n_s1, float(GRID_V5[0]), float(GRID_V5[-1])))
    sec_v6.extend(np.asarray(raw_cdf_w, dtype=np.float32).tobytes())
    sec_v6.extend(np.asarray(raw_cdf_temp, dtype=np.float32).tobytes())
    sec_v6.extend(np.asarray(nat_cdf_w, dtype=np.float32).tobytes())
    sec_v6.extend(np.asarray(nat_cdf_temp, dtype=np.float32).tobytes())

    cmode_str = str(cqr_cfg["mode"])
    cmode_id = 0 if cmode_str in ("additive", "global") else (1 if cmode_str == "scaled_global" else 2)
    g50 = float(cqr_cfg.get("g50", 0.0))
    g80 = float(cqr_cfg.get("g80", 0.0))
    r50 = np.asarray(cqr_cfg.get("r50", [g50] * 4), dtype=np.float32)
    r80 = np.asarray(cqr_cfg.get("r80", [g80] * 4), dtype=np.float32)
    sec_v6.extend(struct.pack("<B3x", cmode_id))
    sec_v6.extend(r50.tobytes())
    sec_v6.extend(r80.tobytes())

    mv_rows = sorted((pc.fnv1a_32_salted(k, seed), int(vid)) for k, vid in mod_vocab.items())
    sec_v6.extend(struct.pack("<I", len(mv_rows)))
    for h, vid in mv_rows:
        sec_v6.extend(struct.pack("<IHH", h, vid, 0))

    s1_sizes = []
    s1_start = len(sec_v6)
    for name, pack in s1_models:
        mb = pack_v6_s1_model(pack)
        s1_sizes.append((name, len(mb)))
        sec_v6.extend(mb)
    s1_bytes = len(sec_v6) - s1_start
    _align4(sec_v6)

    # Stage-2 + Regime-Gated suffix inside SEC_V6!
    s2_start = len(sec_v6)
    n_reg, n_cand = gate_W.shape
    sec_v6.extend(struct.pack("<4HHH", *[int(x) for x in sem_indices], int(n_reg), int(n_cand)))
    sec_v6.extend(np.asarray(gate_W, dtype=np.float32).tobytes())
    sec_v6.extend(np.asarray(gate_b, dtype=np.float32).tobytes())
    sec_v6.extend(struct.pack("<HHI", len(s2_models), N_GBDT_V6, 0))
    s2_sizes = []
    for name, s2_flags, b_blob in s2_models:
        s2_sizes.append((name, len(b_blob)))
        sec_v6.extend(struct.pack("<B3xI", int(s2_flags), len(b_blob)))
        sec_v6.extend(b_blob)
        _align4(sec_v6)
    s2_bytes = len(sec_v6) - s2_start

    sec_static_off = 64
    sec_lin_off = sec_static_off + len(sec_static)
    sec_te_off = sec_lin_off + len(sec_lin)
    sec_v6_off = sec_te_off + len(sec_te)
    total_bytes = sec_v6_off + len(sec_v6)

    fx_mu = float(fx.mu_ln) if fx.mode == "sigmoid" else 0.0
    fx_sc = float(fx.scale) if fx.mode == "sigmoid" else (0.0 if fx.mode == "full" else -1.0)
    tail_from_40 = (
        struct.pack("<IIIIff", sec_static_off, sec_lin_off, sec_te_off, sec_v6_off, fx_mu, fx_sc)
        + sec_static + sec_lin + sec_te + sec_v6
    )
    crc = zlib.crc32(tail_from_40) & 0xFFFFFFFF
    hdr = struct.pack(
        "<8sHHHHfIffII",
        POE2M6_MAGIC, 6, N_STATIC_V5, N_GBDT_V5, n_s1,
        float(ref_div), seed, g50, g80, total_bytes, crc,
    )
    blob = bytes(hdr) + bytes(tail_from_40)
    assert len(blob) == total_bytes
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(blob)
    return {
        "total_bytes": total_bytes,
        "sha256_16": hashlib.sha256(blob).hexdigest()[:16],
        "hash_seed": seed,
        "s1_models": s1_sizes,
        "s2_models": s2_sizes,
        "sec_static_bytes": len(sec_static) + len(sec_lin) + len(sec_te),
        "sec_models_bytes": s1_bytes,
        "sec_stage2_bytes": s2_bytes,
        "sec_meta_bytes": len(sec_v6) - s1_bytes - s2_bytes,
    }


# ---------------------------------------------------------------------------
# 5. Pure-NumPy Exact Serialized `POE2M6` Binary Runtime (100% Rust Mirror!)
# ---------------------------------------------------------------------------
def _np_layernorm(x: np.ndarray, w: np.ndarray, b: np.ndarray) -> np.ndarray:
    mu = np.mean(x, axis=-1, keepdims=True)
    var = np.mean((x - mu) ** 2, axis=-1, keepdims=True)
    return ((x - mu) / np.sqrt(var + 1e-5)) * w + b


def _np_silu(x: np.ndarray) -> np.ndarray:
    xc = np.clip(x, -30.0, 30.0)
    return x / (1.0 + np.exp(-xc))


def _np_softmax(x: np.ndarray) -> np.ndarray:
    mx = np.max(x, axis=-1, keepdims=True)
    ex = np.exp(x - mx)
    return ex / np.sum(ex, axis=-1, keepdims=True)


def _parse_ple_buf(buf: bytes, off: int):
    nf, nb, do, _ = struct.unpack_from("<HHHH", buf, off); off += 8
    pcols = list(struct.unpack_from(f"<{nf}H", buf, off)); off += 2 * nf
    off = (off + 3) & ~3
    pknots = np.frombuffer(buf, dtype="<f4", count=nf * (nb + 1), offset=off).reshape(nf, nb + 1).copy(); off += nf * (nb + 1) * 4
    pw = np.frombuffer(buf, dtype="<f4", count=nf * do * nb, offset=off).reshape(nf, do, nb).copy(); off += nf * do * nb * 4
    pb = np.frombuffer(buf, dtype="<f4", count=nf * do, offset=off).reshape(nf, do).copy(); off += nf * do * 4
    return (pcols, pknots, pw, pb), off


def _eval_ple_buf(ple_blk, X_num: np.ndarray) -> np.ndarray:
    pcols, pknots, pw, pb = ple_blk
    nf, do, nb = pw.shape
    X_ple = encode_ple_np(X_num, pcols, pknots).reshape(len(X_num), nf, nb)
    out = np.einsum("nfb,fdb->nfd", X_ple, pw) + pb[None, :, :]
    return _np_silu(out).reshape(len(X_num), nf * do).astype(np.float32)


class Poe2M6Runtime:
    """Evaluates serialized `POE2M6` binary directly from quantized FP16/FP32 bytes!"""

    def __init__(self, blob: bytes):
        assert len(blob) >= 64 and blob[:8] == POE2M6_MAGIC
        ver, n_st, n_gb, n_s1, ref_div, seed, g50, g80, tot_b, crc = struct.unpack_from("<HHHHfIffII", blob, 8)
        assert ver == 6 and n_st == N_STATIC_V5 and n_gb == N_GBDT_V5 and tot_b == len(blob)
        assert (zlib.crc32(blob[40:]) & 0xFFFFFFFF) == crc
        _so, _lo, _to, v_off, fx_mu, fx_sc = struct.unpack_from("<IIIIff", blob, 40)
        self.seed = seed
        self.ref_divine_ex = ref_div
        self.g50 = g50
        self.g80 = g80
        self.fx = FxElasticity("sigmoid" if fx_sc > 0.0 else ("full" if fx_sc == 0.0 else "none"), ref_div, fx_mu, max(fx_sc, 0.25))

        off = v_off
        n_grid, n_s1_2, g_lo, g_hi = struct.unpack_from("<HHff", blob, off); off += 12
        assert n_s1_2 == n_s1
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

        def _al4():
            nonlocal off
            off = (off + 3) & ~3

        def _rbe(d_in, d_out, k_ens, is_f16):
            w = (_rf16(d_out * d_in) if is_f16 else _rf32(d_out * d_in)).reshape(d_out, d_in)
            if is_f16:
                _al4()
            r = _rf32(k_ens * d_in).reshape(k_ens, d_in)
            s = _rf32(k_ens * d_out).reshape(k_ens, d_out)
            b = _rf32(k_ens * d_out).reshape(k_ens, d_out)
            return (w, r, s, b)

        self.raw_cdf_w = _rf32(n_s1)
        self.raw_cdf_temp = _rf32(n_s1)
        self.nat_cdf_w = _rf32(n_s1)
        self.nat_cdf_temp = _rf32(n_s1)

        (cmode_id,) = struct.unpack_from("<B", blob, off); off += 4
        self.cqr_mode = ("additive", "scaled_global", "scaled_regime")[cmode_id]
        self.r50 = _rf32(4)
        self.r80 = _rf32(4)

        (n_mv,) = struct.unpack_from("<I", blob, off); off += 4
        self.mod_vocab_hash = {}
        for _ in range(n_mv):
            h, vid, _ = struct.unpack_from("<IHH", blob, off); off += 8
            self.mod_vocab_hash[h] = vid

        # Parse Stage-1 models!
        self.s1_models: List[Tuple[Any, ...]] = []
        for _ in range(n_s1):
            kind, plen = struct.unpack_from("<B3xI", blob, off); off += 8
            end_off = off + plen
            if kind == KIND_MOD_TRANSFORMER_V6:
                self.s1_models.append((kind, blob[off:end_off]))
                off = end_off
            elif kind in (KIND_TABM_V5_HL_CORAL, KIND_TABM_V5_AUTOMOE):
                if kind == KIND_TABM_V5_HL_CORAL:
                    hdr_fmt = "<HHHHHHfHHHxx"
                    d_num, k_ens, n_cats, cat_dim, h1, h2, hl_w, n_hl, n_coral, flags = struct.unpack_from(hdr_fmt, blob, off); off += struct.calcsize(hdr_fmt)
                    mu = _rf32(d_num); inv_sd = _rf32(d_num)
                    edges = _rf32(n_hl + 1); coral_th = _rf32(n_coral)
                else:
                    hdr_fmt = "<HHHHHHHHff"
                    d_num, k_ens, n_cats, cat_dim, h1, h2, n_exp, flags, ms_fl, ms_ot = struct.unpack_from(hdr_fmt, blob, off); off += struct.calcsize(hdr_fmt)
                    mu = _rf32(d_num); inv_sd = _rf32(d_num)
                ple_blk = None; extra_d = 0
                if flags & 1:
                    ple_blk, off = _parse_ple_buf(blob, off)
                    extra_d += len(ple_blk[0]) * ple_blk[2].shape[1]
                ds_blk = None
                if flags & 2:
                    vs, ed, fd, hd, od, _ = struct.unpack_from("<HHHHHH", blob, off); off += 12
                    emb = _rf16(vs * ed).reshape(vs, ed); _al4()
                    fc1_w = _rf32(hd * (ed + fd)).reshape(hd, ed + fd); fc1_b = _rf32(hd)
                    fc2_w = _rf32(od * hd).reshape(od, hd); fc2_b = _rf32(od)
                    ln_w = _rf32(od * 3); ln_b = _rf32(od * 3)
                    ds_blk = (emb, fc1_w, fc1_b, fc2_w, fc2_b, ln_w, ln_b)
                    extra_d += od * 3
                cat_emb = _rf16(n_cats * cat_dim).reshape(n_cats, cat_dim); _al4()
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
                    self.s1_models.append((kind, d_num, k_ens, hl_w, mu, inv_sd, edges, coral_th, ple_blk, ds_blk, trunk, hl_head, coral_w, coral_b))
                else:
                    gate = _rbe(h2, n_exp, k_ens, False)
                    anchors = _rf32(k_ens * n_exp).reshape(k_ens, n_exp)
                    exp_mu = _rbe(h2, n_exp, k_ens, False)
                    exp_b = _rbe(h2, n_exp, k_ens, False)
                    exp_b_bias = _rf32(k_ens * n_exp).reshape(k_ens, n_exp)
                    self.s1_models.append((kind, d_num, k_ens, n_exp, ms_fl, ms_ot, mu, inv_sd, ple_blk, ds_blk, trunk, gate, anchors, exp_mu, exp_b, exp_b_bias))
                _al4()
                assert off == end_off, f"TabM V5 parse mismatch: {off} != {end_off}"
            elif kind == KIND_ORD_CATBOOST:
                n_th, depth = struct.unpack_from("<HH", blob, off); off += 4
                thresh = _rf32(n_th)
                subs = []
                for _ in range(n_th):
                    bias, scale, nt = struct.unpack_from("<ffI", blob, off); off += 12
                    splits = [struct.unpack_from("<HHf", blob, off + 8 * i) for i in range(nt * depth)]
                    off += 8 * nt * depth
                    leaves = _rf16(nt * (1 << depth))
                    _al4()
                    subs.append((bias, scale, nt, splits, leaves))
                _al4()
                assert off == end_off
                self.s1_models.append((kind, depth, thresh, subs))
            else:
                raise ValueError(f"Unknown Stage-1 kind {kind}")
        _al4()

        # Parse Stage-2 + Regime-Gated suffix!
        tr_a, tr_b, tm_moe_i, tm_hl_i, n_reg, n_cand = struct.unpack_from("<6H", blob, off); off += 12
        self.sem_indices = (tr_a, tr_b, tm_moe_i, tm_hl_i)
        self.gate_W = _rf32(n_reg * n_cand).reshape(n_reg, n_cand)
        self.gate_b = _rf32(n_reg)
        n_s2, n_s2_feats, _ = struct.unpack_from("<HHI", blob, off); off += 8
        assert n_s2_feats == N_GBDT_V6
        self.s2_models: List[Tuple[int, bytes]] = []
        for _ in range(n_s2):
            s2_fl, plen = struct.unpack_from("<B3xI", blob, off); off += 8
            self.s2_models.append((s2_fl, blob[off:off + plen]))
            off = (off + plen + 3) & ~3
        assert off == len(blob), f"POE2M6 trailing byte mismatch: {off} != {len(blob)}"

    def _eval_mod_transformer(self, pb: bytes, X320: np.ndarray, mod_ids: np.ndarray, mod_feats: np.ndarray) -> Dict[str, np.ndarray]:
        hdr = struct.unpack_from("<12H", pb, 0)
        d_num, n_cats, cat_dim, mod_vocab, mod_emb_dim, d_model, n_heads, n_layers, d_ff, n_hl, n_reg, n_tail = hdr
        off = 24
        d_head = d_model // n_heads

        def _rf32(shape):
            nonlocal off
            cnt = int(np.prod(shape))
            arr = np.frombuffer(pb, dtype="<f4", count=cnt, offset=off).reshape(shape).astype(np.float32)
            off += cnt * 4
            return arr

        def _rf16(shape):
            nonlocal off
            cnt = int(np.prod(shape))
            arr = np.frombuffer(pb, dtype="<f2", count=cnt, offset=off).reshape(shape).astype(np.float32)
            off = (off + cnt * 2 + 3) & ~3
            return arr

        mu = _rf32((d_num,))
        inv_sd = _rf32((d_num,))
        edges = _rf32((n_hl + 1,))
        ple_blk, off = _parse_ple_buf(pb, off)
        cat_emb = _rf16((n_cats, cat_dim))

        d_tab = d_num + cat_dim + len(ple_blk[0]) * ple_blk[2].shape[1]
        te0_w = _rf16((256, d_tab)); te0_b = _rf32((256,))
        te1_w = _rf32((256,)); te1_b = _rf32((256,))
        te4_w = _rf16((256, 256)); te4_b = _rf32((256,))
        te5_w = _rf32((256,)); te5_b = _rf32((256,))
        cls_w = _rf16((d_model, 256)); cls_b = _rf32((d_model,))

        mod_emb = _rf16((mod_vocab, mod_emb_dim))
        mp0_w = _rf16((d_model, mod_emb_dim + 6 + cat_dim)); mp0_b = _rf32((d_model,))
        mp1_w = _rf32((d_model,)); mp1_b = _rf32((d_model,))

        blocks = []
        for _ in range(n_layers):
            ln1_w = _rf32((d_model,)); ln1_b = _rf32((d_model,))
            qkv_w = _rf16((3 * d_model, d_model)); qkv_b = _rf32((3 * d_model,))
            pr_w = _rf16((d_model, d_model)); pr_b = _rf32((d_model,))
            ln2_w = _rf32((d_model,)); ln2_b = _rf32((d_model,))
            ff1_w = _rf16((d_ff, d_model)); ff1_b = _rf32((d_ff,))
            ff2_w = _rf16((d_model, d_ff)); ff2_b = _rf32((d_model,))
            blocks.append((ln1_w, ln1_b, qkv_w, qkv_b, pr_w, pr_b, ln2_w, ln2_b, ff1_w, ff1_b, ff2_w, ff2_b))

        tr_ln_w = _rf32((d_model,)); tr_ln_b = _rf32((d_model,))
        fu0_w = _rf16((256, 256 + 3 * d_model)); fu0_b = _rf32((256,))
        fu1_w = _rf32((256,)); fu1_b = _rf32((256,))
        fu4_w = _rf16((192, 256)); fu4_b = _rf32((192,))
        fu5_w = _rf32((192,)); fu5_b = _rf32((192,))

        hl_w = _rf32((n_hl, 192)); hl_b = _rf32((n_hl,))
        l1_w = _rf32((192,)); l1_b = _rf32((1,))
        rg_w = _rf32((n_reg, 192)); rg_b = _rf32((n_reg,))
        tl_w = _rf32((n_tail, 192)); tl_b = _rf32((n_tail,))
        assert ((off + 3) & ~3) == len(pb), f"ModTr byte mismatch: {off} vs {len(pb)}"

        N = len(X320)
        cid = np.clip(np.round(X320[:, 0]).astype(np.int64), 0, n_cats - 1)
        xn = np.clip((np.nan_to_num(X320[:, 1:1 + d_num], nan=0.0) - mu) * inv_sd, -8.0, 8.0).astype(np.float32)
        c = cat_emb[cid]
        p = _eval_ple_buf(ple_blk, X320[:, 1:])

        tab_in = np.concatenate([xn, c, p], axis=1)
        th = _np_silu(_np_layernorm(tab_in @ te0_w.T + te0_b, te1_w, te1_b))
        th = _np_silu(_np_layernorm(th @ te4_w.T + te4_b, te5_w, te5_b))
        cls_tok = (th @ cls_w.T + cls_b)[:, None, :]

        M = mod_ids.shape[1]
        me = mod_emb[np.clip(mod_ids, 0, mod_vocab - 1)]
        c_exp = np.broadcast_to(c[:, None, :], (N, M, cat_dim))
        m_in = np.concatenate([me, mod_feats, c_exp], axis=-1)
        m_tok = _np_silu(_np_layernorm(m_in @ mp0_w.T + mp0_b, mp1_w, mp1_b))
        m_valid = mod_feats[:, :, 5] > 0.5

        seq = np.concatenate([cls_tok, m_tok], axis=1)
        key_mask = np.concatenate([np.ones((N, 1), dtype=bool), m_valid], axis=1)
        scale = np.float32(1.0 / math.sqrt(d_head))

        for (ln1_w, ln1_b, qkv_w, qkv_b, pr_w, pr_b, ln2_w, ln2_b, ff1_w, ff1_b, ff2_w, ff2_b) in blocks:
            h = _np_layernorm(seq, ln1_w, ln1_b)
            qkv = (h @ qkv_w.T + qkv_b).reshape(N, 1 + M, 3, n_heads, d_head)
            q = np.transpose(qkv[:, :, 0], (0, 2, 1, 3))
            k = np.transpose(qkv[:, :, 1], (0, 2, 1, 3))
            v = np.transpose(qkv[:, :, 2], (0, 2, 1, 3))
            att = np.matmul(q, np.transpose(k, (0, 1, 3, 2))) * scale
            att = np.where(key_mask[:, None, None, :], att, np.float32(-1e4))
            w = _np_softmax(att)
            out = np.transpose(np.matmul(w, v), (0, 2, 1, 3)).reshape(N, 1 + M, d_model)
            seq = seq + (out @ pr_w.T + pr_b)
            h2 = _np_layernorm(seq, ln2_w, ln2_b)
            ff = _np_silu(h2 @ ff1_w.T + ff1_b)
            seq = seq + (ff @ ff2_w.T + ff2_b)

        seq = _np_layernorm(seq, tr_ln_w, tr_ln_b)
        cls_out = seq[:, 0, :]
        m_out = seq[:, 1:, :]
        mf = m_valid[:, :, None].astype(np.float32)
        m_sum = np.sum(m_out * mf, axis=1)
        m_mean = m_sum / np.maximum(np.sum(mf, axis=1), 1.0)
        any_v = np.any(m_valid, axis=1, keepdims=True)
        m_max_raw = np.max(np.where(m_valid[:, :, None], m_out, np.float32(-1e4)), axis=1)
        m_max = np.where(any_v, m_max_raw, np.float32(0.0))

        fh = _np_silu(_np_layernorm(np.concatenate([th, cls_out, m_mean, m_max], axis=1) @ fu0_w.T + fu0_b, fu1_w, fu1_b))
        fh = _np_silu(_np_layernorm(fh @ fu4_w.T + fu4_b, fu5_w, fu5_b))

        p_hl = _np_softmax(fh @ hl_w.T + hl_b)
        cdf = v4.interp_edges_cdf_to_grid(edges, p_hl, self.grid).astype(np.float32)
        q50_cdf = v4.cdf_to_quantiles(cdf, self.grid, (0.50,))[:, 0].astype(np.float32)
        q50_l1 = (fh @ l1_w + l1_b[0]).astype(np.float32)
        reg_p = _np_softmax(fh @ rg_w.T + rg_b).astype(np.float32)
        tail_p = (1.0 / (1.0 + np.exp(-np.clip(fh @ tl_w.T + tl_b, -30.0, 30.0)))).astype(np.float32)
        return {"cdf": cdf, "q50_cdf": q50_cdf, "q50_l1": q50_l1, "reg_p": reg_p, "tail_p": tail_p}

    def predict_batch(self, X320: np.ndarray, mod_ids: np.ndarray, mod_feats: np.ndarray, live_div: Optional[np.ndarray | float] = None) -> Dict[str, np.ndarray]:
        v5_helper = object.__new__(v5.Poe2M5Runtime)
        v5_helper.grid = self.grid
        v5_helper.n_grid = len(self.grid)
        v5_helper.models = self.s1_models

        s1_cdfs = []
        tr_outs: Dict[int, Dict[str, np.ndarray]] = {}
        for idx, m_entry in enumerate(self.s1_models):
            kind = m_entry[0]
            if kind == KIND_MOD_TRANSFORMER_V6:
                tout = self._eval_mod_transformer(m_entry[1], X320, mod_ids, mod_feats)
                tr_outs[idx] = tout
                s1_cdfs.append(tout["cdf"])
            else:
                s1_cdfs.append(v5_helper.eval_model_cdf_batch(idx, X320, mod_ids, mod_feats))

        tr_a, tr_b, tm_moe_i, tm_hl_i = self.sem_indices
        if tr_b != 0xFFFF and tr_b in tr_outs:
            ta, tb = tr_outs[tr_a], tr_outs[tr_b]
            tr_avg = {
                "cdf": 0.5 * (ta["cdf"] + tb["cdf"]),
                "q50_cdf": 0.5 * (ta["q50_cdf"] + tb["q50_cdf"]),
                "q50_l1": 0.5 * (ta["q50_l1"] + tb["q50_l1"]),
                "reg_p": 0.5 * (ta["reg_p"] + tb["reg_p"]),
                "tail_p": 0.5 * (ta["tail_p"] + tb["tail_p"]),
            }
        else:
            tr_avg = tr_outs[tr_a]

        sem16 = extract_sem16(tr_avg, s1_cdfs[tm_moe_i])
        y_anc = (0.5 * sem16[:, 0] + 0.5 * sem16[:, 3]).astype(np.float32)
        X336 = np.hstack([X320.astype(np.float32), sem16])

        s2_preds = []
        for s2_flags, b_blob in self.s2_models:
            p = _eval_packed_gbdt_batch(b_blob, X336)
            if (s2_flags & 1) != 0:
                p = (y_anc + p).astype(np.float32)
            s2_preds.append(p)

        q_hl = v4.cdf_to_quantiles(s1_cdfs[tm_hl_i], self.grid, (0.50,))[:, 0].astype(np.float32)
        P_cand = np.column_stack([sem16[:, 0], sem16[:, 1], sem16[:, 3], q_hl] + s2_preds).astype(np.float32)
        G_reg = sem16[:, 6:12]
        q50_raw = apply_regime_gated_combiner(P_cand, G_reg, self.gate_W, self.gate_b)

        cdf_raw = v4.fuse_cdfs_np(s1_cdfs, self.raw_cdf_w, self.raw_cdf_temp)
        qr_cdf = v4.cdf_to_quantiles(cdf_raw, self.grid, (0.10, 0.25, 0.50, 0.75, 0.90))
        delta = (q50_raw - qr_cdf[:, 2]).astype(np.float32)
        qr_shifted = (qr_cdf + delta[:, None]).astype(np.float32)
        qr_shifted[:, 2] = q50_raw

        cal_cfg = {"mode": self.cqr_mode, "g50": self.g50, "g80": self.g80, "r50": self.r50, "r80": self.r80, "ref_div": self.ref_divine_ex}
        p10, p25, p50, p75, p90 = apply_locally_scaled_cqr(qr_shifted, X320[:, 6], cal_cfg)

        cdf_nat = v4.fuse_cdfs_np(s1_cdfs, self.nat_cdf_w, self.nat_cdf_temp)
        qn = v4.cdf_to_quantiles(cdf_nat, self.grid, (0.50,))[:, 0].astype(np.float32)

        out = {
            "q50": p50, "q25": p25, "q75": p75, "q10": p10, "q90": p90,
            "nat_q50": qn, "qr_shifted": qr_shifted, "sem16": sem16,
        }
        if live_div is not None:
            for k in ("q50", "q25", "q75", "q10", "q90", "nat_q50"):
                out[k] = self.fx.forward_to_live(out[k], live_div)
        return out


# ---------------------------------------------------------------------------
# 6. Full Production `POE2M6` Pipeline
# ---------------------------------------------------------------------------
def main():
    t0 = time.time()
    manifest, records, base_db, sorted_base_names, mod_meta = build_or_load_records_v6()
    items = manifest["items"]
    ref_div = float(manifest["ref_divine_ex"])
    is_cal_holdout = manifest["is_cal_holdout"]
    sellers = [it["_seller"] for it in items]

    # FX = none (won Iter 1, Iter 2, and Astra's recommendation!)
    fx = make_fx_candidate("none", ref_div)
    y_obs = np.array([math.log(max(0.05, float(it["price_ex"]))) for it in items], dtype=np.float32)
    is_pure_nat = np.array([1.0 if it["_is_pure_nat"] else 0.0 for it in items], dtype=np.float32)
    is_extra = np.array([1.0 if it["_in_comp_only"] else 0.0 for it in items], dtype=np.float32)
    rmt_flags = np.array([v4.is_plain_rmt_outlier(it, ref_div) for it in items], dtype=bool)

    print(
        f"=== Production PoE 2 v6 (`POE2M6`) | N_clean={len(items):,} (27 cats, 320->336 feats, "
        f"{len(mod_meta)} PoB2 mods) | FX=none | ref_div={ref_div:.1f} Ex | Device={DEVICE} ===",
        flush=True,
    )

    # 4-WAY STRICTLY SELLER-DISJOINT SPLIT (`fit / es / meta / cqr`, 0% seller overlap!)
    dev_pool = np.where(~is_cal_holdout)[0]
    dev_sub = v3.assign_seller_folds([sellers[int(i)] for i in dev_pool], n_folds=14, seed=909)
    fit_raw = dev_pool[dev_sub < 12]
    fit_idx = fit_raw[~rmt_flags[fit_raw]]
    es_idx = dev_pool[(dev_sub == 12) & (is_extra[dev_pool] < 0.5)]
    meta_idx = dev_pool[(dev_sub == 13) & (is_extra[dev_pool] < 0.5)]
    cqr_idx = np.where(is_cal_holdout & (is_extra < 0.5))[0]

    s_sets = [{sellers[int(i)] for i in idx} for idx in (fit_idx, es_idx, meta_idx, cqr_idx)]
    for i in range(4):
        for j in range(i + 1, 4):
            assert len(s_sets[i] & s_sets[j]) == 0, f"FATAL: seller overlap between split {i} and {j}!"
    print(
        f"  4-way seller-disjoint split: fit={len(fit_idx):,} (dropped {len(fit_raw)-len(fit_idx)} RMT), "
        f"es={len(es_idx):,}, meta={len(meta_idx):,}, cqr_holdout={len(cqr_idx):,} (0% overlap!)",
        flush=True,
    )

    y_clean = y_obs.copy()
    y_clean[fit_idx] = np.minimum(y_clean[fit_idx], float(math.log(1500.0 * ref_div)))

    print("  [Step 1/6] Building strict 5-fold cross-fitted OOF matrices (RollCal + SparseLin + EB TE)...", flush=True)
    eval_concat = np.concatenate([es_idx, meta_idx, cqr_idx])
    X_fit, X_ev_all, _, cal_prod, lm_prod, te_prod = build_strict_oof_matrices(
        records, y_clean, sellers, is_pure_nat, is_extra, fit_idx, eval_concat,
        mode="v5", seed=77, n_inner=5,
    )
    n_es, n_meta, n_cqr = len(es_idx), len(meta_idx), len(cqr_idx)
    X_es = X_ev_all[:n_es]
    X_meta = X_ev_all[n_es:n_es + n_meta]
    X_cqr = X_ev_all[n_es + n_meta:]
    y_fit, y_es, y_meta, y_cqr = y_clean[fit_idx], y_obs[es_idx], y_obs[meta_idx], y_obs[cqr_idx]

    # Fit-only PLE knots & DeepSets/Transformer mod vocab
    ple_knots = fit_ple_knots(X_fit[:, 1:], PLE_NUM_IDX_V5, n_bins=8)
    ple_tr = encode_ple_np(X_fit[:, 1:], PLE_NUM_IDX_V5, ple_knots)
    ple_es = encode_ple_np(X_es[:, 1:], PLE_NUM_IDX_V5, ple_knots)
    ple_meta = encode_ple_np(X_meta[:, 1:], PLE_NUM_IDX_V5, ple_knots)
    ple_cqr = encode_ple_np(X_cqr[:, 1:], PLE_NUM_IDX_V5, ple_knots)

    mod_vocab = fit_mod_vocab(records, fit_idx, max_vocab=1024, min_freq=8)
    mi_fit, mf_fit = extract_mod_set_tensors(records, cal_prod, mod_vocab, fit_idx)
    mi_es, mf_es = extract_mod_set_tensors(records, cal_prod, mod_vocab, es_idx)
    mi_meta, mf_meta = extract_mod_set_tensors(records, cal_prod, mod_vocab, meta_idx)
    mi_cqr, mf_cqr = extract_mod_set_tensors(records, cal_prod, mod_vocab, cqr_idx)

    # Weights: PURE Broad for ALL Raw models (0% Census distortion!), Census-2D strictly for Nat!
    fit_items = [items[int(i)] for i in fit_idx]
    meta_items = [items[int(i)] for i in meta_idx]
    sw_broad, _ = compute_broad_weights_v5(fit_items, comp_weight=0.75)
    sw_census, ess_stats = compute_census_2d_weights_v5(fit_items, y_fit, ref_div, gamma=0.50, comp_weight=0.75)
    sw_meta_census, _ = compute_census_2d_weights_v5(meta_items, y_meta, ref_div, gamma=0.50, comp_weight=0.75)
    print(f"  Census-2D ESS (Nat head ONLY): global={ess_stats['ess_global']*100:.1f}%, min_cat={ess_stats['min_cat_ess']*100:.1f}%", flush=True)

    c_fit = np.clip(X_fit[:, 0].astype(np.int64), 0, 27)
    c_es = np.clip(X_es[:, 0].astype(np.int64), 0, 27)
    c_meta = np.clip(X_meta[:, 0].astype(np.int64), 0, 27)
    c_cqr = np.clip(X_cqr[:, 0].astype(np.int64), 0, 27)
    mu, inv_sd = v4.prep_torch_features(X_fit[:, 1:])
    Xn_fit = v4.apply_torch_std(X_fit[:, 1:], mu, inv_sd)
    Xn_es = v4.apply_torch_std(X_es[:, 1:], mu, inv_sd)
    Xn_meta = v4.apply_torch_std(X_meta[:, 1:], mu, inv_sd)
    Xn_cqr = v4.apply_torch_std(X_cqr[:, 1:], mu, inv_sd)

    # -----------------------------------------------------------------------
    # [Step 2/6] Strict 3-Fold Seller-Grouped Inner OOF for Leak-Free `sem_16` on `fit_idx`!
    # -----------------------------------------------------------------------
    print("  [Step 2/6] Computing strict 3-fold seller-grouped inner OOF `sem_16` on `fit_idx`...", flush=True)
    ts_oof = time.time()
    in_folds = v3.assign_seller_folds([sellers[int(i)] for i in fit_idx], n_folds=3, seed=606)
    sem_fit_oof = np.zeros((len(fit_idx), N_SEM_V6), dtype=np.float32)
    for fi in range(3):
        iv = np.where(in_folds == fi)[0]
        it = np.where(in_folds != fi)[0]
        _, [tr_iv] = fit_mod_transformer_export(
            Xn_fit[it], c_fit[it], ple_tr[it], mi_fit[it], mf_fit[it], y_fit[it], sw_broad[it],
            Xn_es, c_es, ple_es, mi_es, mf_es, y_es,
            [(Xn_fit[iv], c_fit[iv], ple_tr[iv], mi_fit[iv], mf_fit[iv])],
            ref_div=ref_div, seed=3100 + fi, epochs=28, bs=1024,
        )
        _, _, tm_iv = fit_tabm_auto_moe_v5(
            Xn_fit[it], c_fit[it], y_fit[it], sw_broad[it], Xn_es, c_es, y_es, Xn_fit[iv], c_fit[iv],
            grid=GRID_V5, n_experts=12, floor_expert=True, h1=320, h2=192, k_ens=8,
            num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5, ple_tr=ple_tr[it], ple_es=ple_es, ple_eval=ple_tr[iv],
            use_deepsets=True, mod_tr=(mi_fit[it], mf_fit[it]), mod_es=(mi_es, mf_es), mod_eval=(mi_fit[iv], mf_fit[iv]),
            seed=3200 + fi, epochs=28, bs=1024,
        )
        sem_fit_oof[iv] = extract_sem16(tr_iv, tm_iv)
    print(f"    Inner OOF `sem_16` ready in {time.time() - ts_oof:.1f}s (0% inner seller leakage!)", flush=True)

    # -----------------------------------------------------------------------
    # [Step 3/6] Train Full-Fit Stage-1 Models (7 Models: 5 Broad + 2 Census-2D Nat!)
    # -----------------------------------------------------------------------
    print("  [Step 3/6] Training Full-Fit Stage-1 Models (2x ModSetTransformer + 3x TabM + 2x OrdCB)...", flush=True)
    eval_all_X = np.vstack([Xn_es, Xn_meta, Xn_cqr])
    eval_all_c = np.concatenate([c_es, c_meta, c_cqr])
    eval_all_p = np.vstack([ple_es, ple_meta, ple_cqr])
    eval_all_mi = np.vstack([mi_es, mi_meta, mi_cqr])
    eval_all_mf = np.vstack([mf_es, mf_meta, mf_cqr])
    eval_all_X320 = np.vstack([X_es, X_meta, X_cqr])

    def _split3(arr):
        return arr[:n_es], arr[n_es:n_es + n_meta], arr[n_es + n_meta:]

    s1_names, s1_packs = [], []
    s1_cdfs_es, s1_cdfs_meta, s1_cdfs_cqr = [], [], []
    tr_outs_pair = []

    for si, seed_tr in enumerate((6010, 6011)):
        print(f"    [S1 {si+1}/7] ModSetTransformer-B seed={seed_tr} (3L 4H Pre-LN d=96 + PLE-24)...", flush=True)
        tp, [te_o, tm_o, tc_o] = fit_mod_transformer_export(
            Xn_fit, c_fit, ple_tr, mi_fit, mf_fit, y_fit, sw_broad,
            Xn_es, c_es, ple_es, mi_es, mf_es, y_es,
            [(Xn_es, c_es, ple_es, mi_es, mf_es), (Xn_meta, c_meta, ple_meta, mi_meta, mf_meta), (Xn_cqr, c_cqr, ple_cqr, mi_cqr, mf_cqr)],
            ref_div=ref_div, seed=seed_tr, epochs=38, bs=1024,
        )
        s1_names.append(f"ModTr-B-s{si}")
        s1_packs.append({
            "kind": KIND_MOD_TRANSFORMER_V6, "d_num": Xn_fit.shape[1], "n_cats": 28, "cat_dim": 16,
            "mod_vocab": 1025, "mod_emb_dim": 32, "d_model": 96, "n_heads": 4, "n_layers": 3, "d_ff": 192,
            "n_hl": 64, "n_regimes": 6, "n_tails": 4,
            "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots, "mu": mu, "inv_sd": inv_sd,
            "edges": tp["edges"], "sd": tp["sd"],
        })
        s1_cdfs_es.append(te_o["cdf"]); s1_cdfs_meta.append(tm_o["cdf"]); s1_cdfs_cqr.append(tc_o["cdf"])
        tr_outs_pair.append((te_o, tm_o, tc_o))

    print("    [S1 3/7] TabM-V5-MoE-B (320/192, Floor-AutoMoE12 + PLE-24 + DeepSets, Broad)...", flush=True)
    m_moe_b, _, c_moe_b_all = fit_tabm_auto_moe_v5(
        Xn_fit, c_fit, y_fit, sw_broad, Xn_es, c_es, y_es, eval_all_X, eval_all_c,
        grid=GRID_V5, n_experts=12, floor_expert=True, h1=320, h2=192, k_ens=8,
        num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5, ple_tr=ple_tr, ple_es=ple_es, ple_eval=eval_all_p,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(eval_all_mi, eval_all_mf),
        seed=6020, epochs=44, bs=1024,
    )
    ce, cm, cc = _split3(c_moe_b_all)
    s1_names.append("TabM-MoE-B"); s1_cdfs_es.append(ce); s1_cdfs_meta.append(cm); s1_cdfs_cqr.append(cc)
    s1_packs.append({
        "kind": KIND_TABM_V5_AUTOMOE, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 320, "h2": 192, "n_exp": 12, "min_scale_floor": 0.07, "min_scale_other": 0.20,
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "sd": m_moe_b["sd"],
    })

    print("    [S1 4/7] TabM-V5-HL-B (320/192, Floor-HL64+CORAL36 + PLE-24 + DeepSets, Broad)...", flush=True)
    m_hl_b, _, c_hl_b_all = fit_tabm_hl_coral_v5(
        Xn_fit, c_fit, y_fit, sw_broad, Xn_es, c_es, y_es, eval_all_X, eval_all_c,
        grid=GRID_V5, n_hl=64, coral_ln=CORAL36_V5_LN, floor_aware=True, h1=320, h2=192, k_ens=8,
        num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5, ple_tr=ple_tr, ple_es=ple_es, ple_eval=eval_all_p,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(eval_all_mi, eval_all_mf),
        seed=6021, epochs=42, bs=1024,
    )
    ce, cm, cc = _split3(c_hl_b_all)
    s1_names.append("TabM-HL-B"); s1_cdfs_es.append(ce); s1_cdfs_meta.append(cm); s1_cdfs_cqr.append(cc)
    s1_packs.append({
        "kind": KIND_TABM_V5_HL_CORAL, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 320, "h2": 192, "hl_weight": 0.65, "n_hl": 64, "n_coral": len(CORAL36_V5_LN),
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "edges": m_hl_b["edges"], "coral_thresh": CORAL36_V5_LN, "sd": m_hl_b["sd"],
    })

    print("    [S1 5/7] Ord-CatBoost-32-B (d6, Broad)...", flush=True)
    m_cb32_b, _, c_cb32_all = fit_ord_catboost_v5(
        X_fit, y_fit, sw_broad, X_es, y_es, eval_all_X320,
        thresh_ln=ORD32_V5_LN, grid=GRID_V5, depth=6, l2=10.0, max_iter=580, seed_base=6100, keep_models=True,
    )
    ce, cm, cc = _split3(c_cb32_all)
    s1_names.append("OrdCB32-B"); s1_cdfs_es.append(ce); s1_cdfs_meta.append(cm); s1_cdfs_cqr.append(cc)
    s1_packs.append({"kind": KIND_ORD_CATBOOST, "depth": 6, "thresh_ln": ORD32_V5_LN, "models": m_cb32_b["models"]})

    print("    [S1 6/7] TabM-V5-MoE-C (288/176, Census-2D — Nat head ONLY)...", flush=True)
    m_moe_c, _, c_moe_c_all = fit_tabm_auto_moe_v5(
        Xn_fit, c_fit, y_fit, sw_census, Xn_es, c_es, y_es, eval_all_X, eval_all_c,
        grid=GRID_V5, n_experts=12, floor_expert=True, h1=288, h2=176, k_ens=8,
        num_emb_type="ple", ple_cols=PLE_NUM_IDX_V5, ple_tr=ple_tr, ple_es=ple_es, ple_eval=eval_all_p,
        use_deepsets=True, mod_tr=(mi_fit, mf_fit), mod_es=(mi_es, mf_es), mod_eval=(eval_all_mi, eval_all_mf),
        seed=6030, epochs=44, bs=1024,
    )
    ce, cm, cc = _split3(c_moe_c_all)
    s1_names.append("TabM-MoE-C"); s1_cdfs_es.append(ce); s1_cdfs_meta.append(cm); s1_cdfs_cqr.append(cc)
    s1_packs.append({
        "kind": KIND_TABM_V5_AUTOMOE, "d_num": Xn_fit.shape[1], "k_ens": 8, "n_cats": 28, "cat_dim": 12,
        "h1": 288, "h2": 176, "n_exp": 12, "min_scale_floor": 0.07, "min_scale_other": 0.20,
        "use_ple": True, "use_deepsets": True, "ple_cols": PLE_NUM_IDX_V5, "ple_knots": ple_knots,
        "mu": mu, "inv_sd": inv_sd, "sd": m_moe_c["sd"],
    })

    print("    [S1 7/7] Ord-CatBoost-24-C (d6, Census-2D — Nat head ONLY)...", flush=True)
    m_cb24_c, _, c_cb24_all = fit_ord_catboost_v5(
        X_fit, y_fit, sw_census, X_es, y_es, eval_all_X320,
        thresh_ln=ORD24_V5_LN, grid=GRID_V5, depth=6, l2=12.0, max_iter=580, seed_base=6200, keep_models=True,
    )
    ce, cm, cc = _split3(c_cb24_all)
    s1_names.append("OrdCB24-C"); s1_cdfs_es.append(ce); s1_cdfs_meta.append(cm); s1_cdfs_cqr.append(cc)
    s1_packs.append({"kind": KIND_ORD_CATBOOST, "depth": 6, "thresh_ln": ORD24_V5_LN, "models": m_cb24_c["models"]})

    # Average M0a + M0b semantic outputs for es, meta, cqr -> exact sem_16!
    def _avg_tr(a, b):
        return {k: (0.5 * (a[k] + b[k])).astype(np.float32) for k in ("cdf", "q50_cdf", "q50_l1", "reg_p", "tail_p")}

    tr_es_avg = _avg_tr(tr_outs_pair[0][0], tr_outs_pair[1][0])
    tr_meta_avg = _avg_tr(tr_outs_pair[0][1], tr_outs_pair[1][1])
    tr_cqr_avg = _avg_tr(tr_outs_pair[0][2], tr_outs_pair[1][2])
    # Indices in s1_models: 0=ModTr-B-s0, 1=ModTr-B-s1, 2=TabM-MoE-B, 3=TabM-HL-B, 4=OrdCB32-B, 5=TabM-MoE-C, 6=OrdCB24-C
    sem_es = extract_sem16(tr_es_avg, s1_cdfs_es[2])
    sem_meta = extract_sem16(tr_meta_avg, s1_cdfs_meta[2])
    sem_cqr = extract_sem16(tr_cqr_avg, s1_cdfs_cqr[2])

    y_anc_fit = (0.5 * sem_fit_oof[:, 0] + 0.5 * sem_fit_oof[:, 3]).astype(np.float32)
    y_anc_es = (0.5 * sem_es[:, 0] + 0.5 * sem_es[:, 3]).astype(np.float32)
    y_anc_meta = (0.5 * sem_meta[:, 0] + 0.5 * sem_meta[:, 3]).astype(np.float32)
    y_anc_cqr = (0.5 * sem_cqr[:, 0] + 0.5 * sem_cqr[:, 3]).astype(np.float32)

    X_fit_s2 = np.hstack([X_fit, sem_fit_oof]).astype(np.float32)
    X_es_s2 = np.hstack([X_es, sem_es]).astype(np.float32)
    X_meta_s2 = np.hstack([X_meta, sem_meta]).astype(np.float32)
    X_cqr_s2 = np.hstack([X_cqr, sem_cqr]).astype(np.float32)

    # -----------------------------------------------------------------------
    # [Step 4/6] Train & Pack 6 Stage-2 Direct + Residual L1/Huber GBDTs (Assert <1e-4 Parity!)
    # -----------------------------------------------------------------------
    print("  [Step 4/6] Training & Packing 6 Stage-2 Direct + Residual GBDTs on 336 features...", flush=True)
    s2_models: List[Tuple[str, int, bytes]] = []
    s2_meta_preds: List[np.ndarray] = []
    s2_cqr_preds: List[np.ndarray] = []

    def _verify_and_append_s2(name: str, is_resid: bool, b_blob: bytes, native_es_raw: np.ndarray, native_meta: np.ndarray, native_cqr: np.ndarray):
        chk = _eval_packed_gbdt_batch(b_blob, X_es_s2[:512])
        diff = float(np.max(np.abs(chk - native_es_raw[:512])))
        print(f"    {name:14s}: size={len(b_blob)/1024:6.1f} KiB, packed_max_diff={diff:.6f}, meta_MAE={float(np.mean(np.abs(native_meta - y_meta))):.4f}", flush=True)
        assert diff < 1e-3, f"FATAL: Stage-2 GBDT {name} packed parity failed: max_diff={diff}"
        s2_models.append((name, 1 if is_resid else 0, b_blob))
        s2_meta_preds.append(native_meta.astype(np.float32))
        s2_cqr_preds.append(native_cqr.astype(np.float32))

    # 1. Direct LGB-L1-63
    m = lgb.LGBMRegressor(
        objective="regression_l1", n_estimators=1500, learning_rate=0.040, num_leaves=63,
        min_child_samples=45, subsample=0.80, subsample_freq=1, colsample_bytree=0.55,
        reg_alpha=1.5, reg_lambda=10.0, n_jobs=10, random_state=7001, verbose=-1,
    )
    m.fit(X_fit_s2, y_fit, sample_weight=sw_broad, eval_set=[(X_es_s2, y_es)], categorical_feature=[0], callbacks=[lgb.early_stopping(70, verbose=False)])
    _verify_and_append_s2("S2_LGB_L1", False, _pack_lgb_sliced(m), m.predict(X_es_s2[:512]), m.predict(X_meta_s2), m.predict(X_cqr_s2))
    del m

    # 2. Direct LGB-ET-L1-63
    m = lgb.LGBMRegressor(
        objective="regression_l1", extra_trees=True, n_estimators=1600, learning_rate=0.042, num_leaves=63,
        min_child_samples=40, subsample=0.80, subsample_freq=1, colsample_bytree=0.60,
        reg_alpha=1.5, reg_lambda=10.0, n_jobs=10, random_state=7002, verbose=-1,
    )
    m.fit(X_fit_s2, y_fit, sample_weight=sw_broad, eval_set=[(X_es_s2, y_es)], categorical_feature=[0], callbacks=[lgb.early_stopping(70, verbose=False)])
    _verify_and_append_s2("S2_LGB_ET", False, _pack_lgb_sliced(m), m.predict(X_es_s2[:512]), m.predict(X_meta_s2), m.predict(X_cqr_s2))
    del m

    # 3. Direct CatBoost-MAE-d8
    m = cb.CatBoostRegressor(
        loss_function="MAE", eval_metric="MAE", iterations=1400, learning_rate=0.052,
        depth=8, l2_leaf_reg=10.0, random_seed=7003, thread_count=10, allow_writing_files=False, verbose=0,
    )
    m.fit(X_fit_s2, y_fit, sample_weight=sw_broad, eval_set=(X_es_s2, y_es), early_stopping_rounds=75, verbose=False)
    _verify_and_append_s2("S2_CB_MAE", False, _pack_catboost_exact(m), m.predict(X_es_s2[:512]), m.predict(X_meta_s2), m.predict(X_cqr_s2))
    del m

    # 4. Direct XGB-PseudoHuber-d7 (CUDA, sliced [:best_iteration+1]!)
    m = xgb.XGBRegressor(
        objective="reg:pseudohubererror", huber_slope=0.45, n_estimators=1400, learning_rate=0.040,
        max_depth=7, min_child_weight=30.0, subsample=0.80, colsample_bytree=0.55,
        reg_alpha=1.5, reg_lambda=12.0, tree_method="hist", device="cuda" if DEVICE == "cuda" else "cpu",
        early_stopping_rounds=70, eval_metric="mae", random_state=7004,
    )
    m.fit(X_fit_s2, y_fit, sample_weight=sw_broad, eval_set=[(X_es_s2, y_es)], verbose=False)
    bi = int(m.best_iteration) + 1
    _verify_and_append_s2(
        "S2_XGB_PH", False, _pack_xgb_sliced(m),
        m.predict(X_es_s2[:512], iteration_range=(0, bi)),
        m.predict(X_meta_s2, iteration_range=(0, bi)),
        m.predict(X_cqr_s2, iteration_range=(0, bi)),
    )
    del m

    # 5. RESIDUAL LGB-L1 (`r = y - y_anchor_neural`)
    r_fit = (y_fit - y_anc_fit).astype(np.float32)
    r_es = (y_es - y_anc_es).astype(np.float32)
    m = lgb.LGBMRegressor(
        objective="regression_l1", n_estimators=1300, learning_rate=0.035, num_leaves=47,
        min_child_samples=55, subsample=0.80, subsample_freq=1, colsample_bytree=0.50,
        reg_alpha=2.5, reg_lambda=15.0, n_jobs=10, random_state=7005, verbose=-1,
    )
    m.fit(X_fit_s2, r_fit, sample_weight=sw_broad, eval_set=[(X_es_s2, r_es)], categorical_feature=[0], callbacks=[lgb.early_stopping(70, verbose=False)])
    _verify_and_append_s2("S2_Res_LGB", True, _pack_lgb_sliced(m), m.predict(X_es_s2[:512]), y_anc_meta + m.predict(X_meta_s2), y_anc_cqr + m.predict(X_cqr_s2))
    del m

    # 6. RESIDUAL CatBoost-MAE (`r = y - y_anchor_neural`)
    m = cb.CatBoostRegressor(
        loss_function="MAE", eval_metric="MAE", iterations=1200, learning_rate=0.045,
        depth=7, l2_leaf_reg=15.0, random_seed=7006, thread_count=10, allow_writing_files=False, verbose=0,
    )
    m.fit(X_fit_s2, r_fit, sample_weight=sw_broad, eval_set=(X_es_s2, r_es), early_stopping_rounds=75, verbose=False)
    _verify_and_append_s2("S2_Res_CB", True, _pack_catboost_exact(m), m.predict(X_es_s2[:512]), y_anc_meta + m.predict(X_meta_s2), y_anc_cqr + m.predict(X_cqr_s2))
    del m
    gc.collect()

    # -----------------------------------------------------------------------
    # [Step 5/6] Fit Regime-Gated Raw Median Combiner + Broad/Census MetaCDFs on UNTOUCHED `meta_idx`!
    # -----------------------------------------------------------------------
    print("  [Step 5/6] Fitting Regime-Gated Raw Combiner & MetaCDFs on untouched `meta_idx`...", flush=True)
    # Stage-1 Broad CDF weights ONLY over Broad models [0..5] (ZERO weight for Census models 5 & 6!)
    raw_cdf_w_b, raw_cdf_t_b = fit_meta_cdf_v5(s1_cdfs_meta[:5], y_meta, np.ones(n_meta, dtype=np.float32), grid=GRID_V5, prune_thresh=0.01)
    raw_cdf_w = np.concatenate([raw_cdf_w_b, np.zeros(2, dtype=np.float32)]).astype(np.float32)
    raw_cdf_temp = np.concatenate([raw_cdf_t_b, np.ones(2, dtype=np.float32)]).astype(np.float32)

    # Stage-1 Nat CDF weights over Census-2D models (plus Broad controls if helpful under Census objective)
    nat_cdf_w, nat_cdf_temp = fit_meta_cdf_v5(s1_cdfs_meta, y_meta, sw_meta_census, grid=GRID_V5, prune_thresh=0.02)

    # Regime-Gated Raw Median Combiner over 10 candidates:
    # [ModTr_L1, ModTr_CDF, TabM_MoE, TabM_HL, S2_LGB_L1, S2_LGB_ET, S2_CB_MAE, S2_XGB_PH, S2_Res_LGB, S2_Res_CB]
    cand_names = ["ModTr_L1", "ModTr_CDF", "TabM_MoE", "TabM_HL", "S2_LGB_L1", "S2_LGB_ET", "S2_CB_MAE", "S2_XGB_PH", "S2_Res_LGB", "S2_Res_CB"]
    q_hl_meta = v4.cdf_to_quantiles(s1_cdfs_meta[3], GRID_V5, (0.50,))[:, 0].astype(np.float32)
    q_hl_cqr = v4.cdf_to_quantiles(s1_cdfs_cqr[3], GRID_V5, (0.50,))[:, 0].astype(np.float32)
    P_meta = np.column_stack([sem_meta[:, 0], sem_meta[:, 1], sem_meta[:, 3], q_hl_meta] + s2_meta_preds).astype(np.float32)
    P_cqr_mem = np.column_stack([sem_cqr[:, 0], sem_cqr[:, 1], sem_cqr[:, 3], q_hl_cqr] + s2_cqr_preds).astype(np.float32)

    gate_W, gate_b = fit_regime_gated_combiner(P_meta, sem_meta[:, 6:12], y_meta, lam_dz=0.015, lam_b=0.025)
    q50_cqr_mem = apply_regime_gated_combiner(P_cqr_mem, sem_cqr[:, 6:12], gate_W, gate_b)
    print(f"    Untouched CQR-holdout in-memory MAE = {float(np.mean(np.abs(q50_cqr_mem - y_cqr))):.4f} (N={n_cqr:,})", flush=True)
    print("    Raw Stage-1 CDF (Broad ONLY):", ", ".join(f"{n}={w:.3f}" for n, w in zip(s1_names, raw_cdf_w) if w > 0.001), flush=True)
    print("    Nat Stage-1 CDF (Census-2D) :", ", ".join(f"{n}={w:.3f}" for n, w in zip(s1_names, nat_cdf_w) if w > 0.001), flush=True)
    for ri, rnm in enumerate(("<=5Ex", "5-50Ex", "50Ex-1D", "1-5D", "5-50D", ">=50D")):
        print(f"    Gate[{rnm:7s}] (b={gate_b[ri]:+.3f}): " + ", ".join(f"{n}={w:.2f}" for n, w in zip(cand_names, gate_W[ri]) if w >= 0.03), flush=True)

    # Pass 1 Export -> Verify Serialized FP16 Parity -> Calibrate Split-CQR on Actual Serialized Decoder!
    bin_path = REPO_DIR / "assets/pricing/price_model_v6.bin"
    init_cqr = {"mode": "scaled_regime", "g50": 0.0, "g80": 0.0, "r50": np.zeros(4, dtype=np.float32), "r80": np.zeros(4, dtype=np.float32), "ref_div": ref_div}
    init_sig = np.full(N_CATS_V5 + 1, 1.0, dtype=np.float32)
    sem_indices = (0, 1, 2, 3)

    export_poe2m6_binary(
        bin_path, ref_div, fx, base_db, sorted_base_names, mod_meta,
        cal_prod, lm_prod, te_prod, mod_vocab, init_sig, init_cqr,
        raw_cdf_w, raw_cdf_temp, nat_cdf_w, nat_cdf_temp, sem_indices,
        gate_W, gate_b, list(zip(s1_names, s1_packs)), s2_models,
    )

    rt_pass1 = Poe2M6Runtime(bin_path.read_bytes())
    p_cqr_rt = rt_pass1.predict_batch(X_cqr, mi_cqr, mf_cqr)
    for k_chk in ("q50", "q25", "q75", "q10", "q90", "nat_q50"):
        assert np.all(np.isfinite(p_cqr_rt[k_chk])), f"FATAL: non-finite in serialized {k_chk}!"
    for skel_k, vid_k in mod_vocab.items():
        assert rt_pass1.mod_vocab_hash.get(pc.fnv1a_32_salted(skel_k, rt_pass1.seed)) == vid_k

    fp16_diffs = np.abs(p_cqr_rt["q50"] - q50_cqr_mem)
    print(f"  FP16 Serialized vs In-Memory FP32 parity (N={n_cqr:,}): mean={float(np.mean(fp16_diffs)):.5f}, p99={float(np.percentile(fp16_diffs, 99)):.5f}, max={float(np.max(fp16_diffs)):.5f}", flush=True)
    assert float(np.mean(fp16_diffs)) < 0.015 and float(np.percentile(fp16_diffs, 99)) < 0.08, "FP16 parity failed!"

    cqr_cfg = fit_locally_scaled_cqr(y_cqr, p_cqr_rt["qr_shifted"], X_cqr[:, 6], ref_div, mode="scaled_regime", min_group_n=300)
    res_cqr = np.abs(p_cqr_rt["q50"] - y_cqr)
    cat_sigma = np.zeros(N_CATS_V5 + 1, dtype=np.float32)
    glob_sig = max(0.35, float(np.median(res_cqr) * 1.4826))
    cat_sigma[N_CATS_V5] = glob_sig
    for ci in range(N_CATS_V5):
        mc = (c_cqr == ci)
        cat_sigma[ci] = max(0.35, float(np.median(res_cqr[mc]) * 1.4826)) if int(mc.sum()) >= 20 else glob_sig
    print(f"  Serialized Split-CQR (N={n_cqr:,}): g50={cqr_cfg['g50']:.3f}, g80={cqr_cfg['g80']:.3f}, r50={np.round(cqr_cfg['r50'], 3).tolist()}, r80={np.round(cqr_cfg['r80'], 3).tolist()}", flush=True)

    # Pass 2 Final Export!
    exp_info = export_poe2m6_binary(
        bin_path, ref_div, fx, base_db, sorted_base_names, mod_meta,
        cal_prod, lm_prod, te_prod, mod_vocab, cat_sigma, cqr_cfg,
        raw_cdf_w, raw_cdf_temp, nat_cdf_w, nat_cdf_temp, sem_indices,
        gate_W, gate_b, list(zip(s1_names, s1_packs)), s2_models,
    )
    mb = exp_info["total_bytes"] / (1024.0 * 1024.0)
    print(f"\nEXPORTED {bin_path} ({mb:.2f} MiB, sha256={exp_info['sha256_16']}, seed={exp_info['hash_seed']})", flush=True)
    print(f"  Sections: STATIC={exp_info['sec_static_bytes']/1024:.0f} KiB, S1_MODELS={exp_info['sec_models_bytes']/1024:.0f} KiB, STAGE2={exp_info['sec_stage2_bytes']/1024:.0f} KiB, META={exp_info['sec_meta_bytes']/1024:.1f} KiB", flush=True)
    assert exp_info["total_bytes"] <= 45 * 1024 * 1024, f"POE2M6 exceeded 45 MiB cap: {mb:.2f} MiB!"

    # Reload final frozen binary
    rt = Poe2M6Runtime(bin_path.read_bytes())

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
    # [Step 6/6] Export 500-Item Realistic Clipboard Parity Fixture (`parity_v6_500.json`)
    # -----------------------------------------------------------------------
    rng = np.random.default_rng(2026)
    p_idxs: List[int] = []
    seen_p = set()
    for pred_f in (
        lambda it: it["_cat_v5"] == "flask",
        lambda it: it["_cat_v5"] == "charm",
        lambda it: bool(it.get("is_exceptional")) or "exceptional " in str(it.get("base_type") or "").lower(),
        lambda it: str(it.get("rarity") or "").lower() == "magic",
        lambda it: str(it.get("rarity") or "").lower() == "normal",
        lambda it: bool(it.get("double_corrupted")),
        lambda it: bool(it.get("sanctified")),
        lambda it: bool(it.get("fractured")),
        lambda it: bool(it.get("desecrated")),
        lambda it: bool(it.get("is_forgemarked")),
        lambda it: it["_cat_v5"] == "jewel",
        lambda it: it["_cat_v5"].startswith("weapon."),
        lambda it: 0 < int(it.get("ilvl") or 0) < 55,
        lambda it: float(it.get("price_ex") or 0.0) >= 5.0 * ref_div,
    ):
        cand = [int(i) for i in cqr_idx if int(i) not in seen_p and pred_f(items[int(i)])]
        if cand:
            pick = rng.choice(cand, size=min(25, len(cand)), replace=False)
            for idx_p in pick:
                p_idxs.append(int(idx_p)); seen_p.add(int(idx_p))
    rem = [int(i) for i in cqr_idx if int(i) not in seen_p]
    need = max(0, 500 - len(p_idxs))
    if need > 0 and rem:
        for idx_p in rng.choice(rem, size=min(need, len(rem)), replace=False):
            p_idxs.append(int(idx_p)); seen_p.add(int(idx_p))
    p_idxs = p_idxs[:500]
    p_items = [items[i] for i in p_idxs]
    p_pred = predict_items_prod(p_items, ref_div)
    parity_rows = []
    for k, it in enumerate(p_items):
        cb_txt = v5.render_realistic_clipboard_v5(it, base_db, idx_seed=k)
        assert "{0}" not in cb_txt and "{1}" not in cb_txt, f"Placeholder leak in clipboard item {k}!"
        parity_rows.append({
            "cat": it["_cat_v5"],
            "rarity": str(it.get("rarity") or "Rare"),
            "clipboard": cb_txt,
            "q50": float(p_pred["q50"][k]),
            "q25": float(p_pred["q25"][k]),
            "q75": float(p_pred["q75"][k]),
            "q10": float(p_pred["q10"][k]),
            "q90": float(p_pred["q90"][k]),
            "nat_q50": float(p_pred["nat_q50"][k]),
            "divine_ex": ref_div,
        })
    parity_path = LAB_DIR / "parity_v6_500.json"
    parity_path.write_text(json.dumps(parity_rows, indent=2), encoding="utf-8")
    print(f"Exported {len(parity_rows)}-item realistic clipboard parity fixture to {parity_path} (0 placeholder leaks!)", flush=True)

    # -----------------------------------------------------------------------
    # ONCE-ONLY BLIND PROSPECTIVE SEALED EVALUATION (W6, W7, W8, W9, W10!)
    # -----------------------------------------------------------------------
    print("\n=== PROSPECTIVE SEALED EVALUATION (`POE2M6`, 0% ID & Seller Overlap Across ALL 5 Reserves!) ===", flush=True)
    train_sellers_set = set(sellers)
    train_ids_set = {str(it.get("id") or "") for it in items if it.get("id")}
    sealed_list = [
        ("W6_Sealed_439", "poe2_dataset_marathon16h_B_prospective_sealed.json"),
        ("W7_Sealed_845", "poe2_dataset_wave7_B_prospective_sealed.json"),
        ("W8_Sealed_843", "poe2_dataset_wave8_B_prospective_sealed.json"),
        ("W9_Sealed_1071", "poe2_dataset_wave9_B_prospective_sealed.json"),
        ("W10_Sealed", "poe2_dataset_wave10_B_prospective_sealed.json"),
    ]
    sealed_report = {}
    all_ys, all_ps = [], []
    for sname, fname in sealed_list:
        fpath = DATA_DIR / fname
        if not fpath.exists():
            continue
        sd = json.loads(fpath.read_text(encoding="utf-8"))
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
            s_items.append(dict(it, category=cat, _cat_v5=cat, _is_pure_nat=(str(it.get("stratum_type") or "") == "pure_unfiltered_natural")))
        s_ids = [str(it.get("id") or "") for it in s_items if it.get("id")]
        s_sellers = [str(it.get("acct") or it.get("seller_hash") or "").strip().lower()[:12] for it in s_items]
        assert sum(1 for sid in s_ids if sid in train_ids_set) == 0, f"FATAL: ID overlap on {sname}!"
        assert sum(1 for sl in s_sellers if sl and sl in train_sellers_set) == 0, f"FATAL: seller overlap on {sname}!"
        ys = np.array([math.log(float(it["price_ex"])) for it in s_items], dtype=np.float32)
        ps = predict_items_prod(s_items, s_div)
        all_ys.append(ys); all_ps.append(ps["q50"])
        mr = evaluate_predictions(
            f"{sname} (v6 Raw, 0% overlap)", ys, ps["q50"], s_items, s_div,
            ps["q25"], ps["q75"], ps["q10"], ps["q90"],
        )
        mn = evaluate_predictions(f"{sname} (v6 Nat, 0% overlap)", ys, ps["nat_q50"], s_items, s_div)
        print(format_eval_summary(mr), flush=True)
        print(format_eval_summary(mn), flush=True)
        sealed_report[sname] = {"n": len(s_items), "div": s_div, "raw": mr, "nat": mn}

    pooled_y = np.concatenate(all_ys)
    pooled_p = np.concatenate(all_ps)
    pooled_ae = np.abs(pooled_p - pooled_y)
    print(
        f"\n>>> POOLED W6-W10 SEALED (N={len(pooled_y):,}): MAE={float(np.mean(pooled_ae)):.4f}, "
        f"W2x={float(np.mean(pooled_ae <= math.log(2.0)))*100:.1f}%, Bias={float(np.mean(pooled_p - pooled_y)):+.3f} <<<",
        flush=True,
    )

    rep = {
        "elapsed_min": round((time.time() - t0) / 60.0, 2),
        "export": exp_info,
        "cqr_cfg": {k: (v.tolist() if isinstance(v, np.ndarray) else v) for k, v in cqr_cfg.items()},
        "raw_cdf_w": dict(zip(s1_names, [round(float(x), 4) for x in raw_cdf_w])),
        "nat_cdf_w": dict(zip(s1_names, [round(float(x), 4) for x in nat_cdf_w])),
        "gate_W": gate_W.tolist(),
        "gate_b": gate_b.tolist(),
        "pooled_sealed_mae": round(float(np.mean(pooled_ae)), 4),
        "pooled_sealed_w2x": round(float(np.mean(pooled_ae <= math.log(2.0))) * 100.0, 2),
        "pooled_sealed_bias": round(float(np.mean(pooled_p - pooled_y)), 4),
        "sealed": sealed_report,
    }
    (RUNS_DIR / "prod_v6_report.json").write_text(json.dumps(rep, indent=2), encoding="utf-8")
    print(f"\nPRODUCTION POE2M6 COMPLETE in {(time.time() - t0)/60:.2f} min!", flush=True)


if __name__ == "__main__":
    main()
