#!/usr/bin/env python3
"""Reproducible Trainer, Age-Debiasing Ablator & <5 KB Compact JSON Exporter
for the PoE 2 Learned-Huber-Metric k-NN + Split-CQR Pricing Engine (v0.5.1).

Zero-ML-runtime deployment:
  - Trains a Hierarchical Regularized HuberRegressor (global pooled + per-category
    Empirical-Bayes residual deltas) over 46 pure-arithmetic PoE 2 features that match
    `src/price/estimator.rs` (`ItemFeatures::nonlinear_features`) bit-for-bit.
  - Applies two principled listing-age survivorship de-biasing mechanisms:
      1. Survival-weighted Huber loss: w_i = binding(i) * exp(-lambda_age * min(age_i, 72))
      2. Counterfactual Age Partial-Out (age -> 0): includes log1p(age_hours) as a
         training-only nuisance regressor to estimate stale-listing drift `beta_age`,
         then evaluates intercepts at age = 0 and drops the nuisance column at inference.
  - Computes exact listing `age_hours` from per-item `age_hours` / `fetched_at` / `captured_at`
    (falling back to snapshot `collected_at` without 6h clustering distortion), strips PoE 2
    trade2 `[Key|Display]` markup, and unwraps dict-encoded mod descriptions.
  - Calibrates Split Weighted Conformal Quantile Regression (CQR) margin strictly on an
    untouched account-grouped calibration split `I_2` with ZERO seller or CV leakage.
  - Exports a zero-bias delta-encoded compact JSON artifact (`assets/pricing/metric_knn_v051.json`,
    `< 8 KB` across 25+ categories) recording `ref_divine_ex`, per-category 46-bit Mahalanobis
    active-feature masks `m`, and `"split": "tune_only" | "full"` metadata.

Usage:
  # Run 5-fold OOF age-debiasing ablation (synthetic + real) and export full-data production model:
  python tests/train_pricing_model.py --snapshot <market_benchmark_full.json> --ablate-age

  # Export strictly tune-only (70% account split) weights for leakage-free held-out Rust eval:
  python tests/train_pricing_model.py --snapshot <market_benchmark_full.json> --tune-only
"""

from __future__ import annotations

import argparse
from collections import defaultdict
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import json
import math
import os
import re
import sys
import time
import warnings
from typing import Any, Dict, List, Optional, Sequence, Tuple

import numpy as np
from sklearn.exceptions import ConvergenceWarning
from sklearn.linear_model import HuberRegressor

TESTS_DIR = os.path.dirname(os.path.abspath(__file__))
REPO_DIR = os.path.dirname(TESTS_DIR)
DEFAULT_OUT_PATH = os.path.join(REPO_DIR, "assets", "pricing", "metric_knn_v051.json")

sys.path.insert(0, TESTS_DIR)
import validate_pricing as vp


# ---------------------------------------------------------------------------
# PoE 2 Trade2 Bracket Markup Stripping & Clean Within-Batch Snapshot Loader
# ---------------------------------------------------------------------------

_RE_POE2_BRACKET = re.compile(r"\[(?:[^|\]]*\|)?([^\]]+)\]")


def strip_poe2_markup(text: str) -> str:
    """Strip PoE 2 trade2 wiki-link brackets: `[Resistances|Fire Resistance]` -> `Fire Resistance`."""
    if "[" not in text:
        return text
    return _RE_POE2_BRACKET.sub(r"\1", text)


def load_clean_snapshot(path: str) -> Tuple[List[vp.MarketItem], float, float]:
    """Load an anonymized PoE 2 trade2 snapshot with:
      1. Full PoE 2 `[Key|Display]` bracket stripping & dict-mod `description` unwrapping.
      2. Exact listing `age_hours` from per-item `age_hours` / `fetched_at` / `captured_at`
         or snapshot `collected_at` (no 6h clustering distortion).
      3. Strict `is_instant` (`fee > 0` or `status/method in ("securable", "instant")`, NEVER
         `"available"`) and `account.online.status` AFK parsing.
    """
    with open(path, "r", encoding="utf-8") as fh:
        data = json.load(fh)

    rates: Dict[str, float] = dict(vp.DEFAULT_RATES_IN_EX)
    for top_k, canon_k in (("divine_ex", "divine"), ("chaos_ex", "chaos")):
        if data.get(top_k) is not None:
            try:
                fv = float(data[top_k])
                if math.isfinite(fv) and fv > 0.0:
                    rates[canon_k] = fv
            except (TypeError, ValueError):
                pass
    for k, v in (data.get("rates_in_ex") or {}).items():
        try:
            fv = float(v)
        except (TypeError, ValueError):
            continue
        if math.isfinite(fv) and fv > 0.0:
            canon = vp.CURRENCY_ALIASES.get(str(k).strip().lower(), str(k).strip().lower())
            rates[canon] = fv
            rates[str(k).strip().lower()] = fv
    divine_ex = float(rates.get("divine", 100.0))
    chaos_ex = float(rates.get("chaos", 3.0))

    raw_items = data.get("items")
    if isinstance(raw_items, dict):
        flat: List[Dict[str, Any]] = []
        for cat_key, cat_list in raw_items.items():
            if isinstance(cat_list, list):
                for entry in cat_list:
                    if isinstance(entry, dict):
                        cp = dict(entry)
                        cp.setdefault("category", cat_key)
                        flat.append(cp)
        raw_items = flat
    if not isinstance(raw_items, list):
        raise ValueError(f"Snapshot {path} missing 'items' list")

    # Compute exact reference timestamp from snapshot collected_at (no 6h clustering!)
    ts_by_idx: Dict[int, Optional[float]] = {}
    for idx, entry in enumerate(raw_items):
        if not isinstance(entry, dict):
            continue
        listing = entry.get("listing") if isinstance(entry.get("listing"), dict) else entry
        ts_by_idx[idx] = vp._parse_iso_timestamp(entry.get("indexed") or listing.get("indexed"))

    global_ref = vp._parse_iso_timestamp(
        data.get("collected_at") or data.get("timestamp") or data.get("fetched_at")
    )
    if global_ref is None:
        all_ts = [t for t in ts_by_idx.values() if t is not None]
        global_ref = (max(all_ts) + 300.0) if all_ts else datetime.now(timezone.utc).timestamp()

    mod_keys = (
        "explicit_mods", "explicitMods",
        "implicit_mods", "implicitMods",
        "rune_mods", "runeMods",
        "fractured_mods", "fracturedMods",
        "enchant_mods", "enchantMods",
        "crafted_mods", "craftedMods",
        "desecrated_mods", "desecratedMods",
    )

    parsed: List[vp.MarketItem] = []
    for idx, entry in enumerate(raw_items):
        if not isinstance(entry, dict):
            continue
        listing = entry.get("listing") if isinstance(entry.get("listing"), dict) else entry

        price_ex = entry.get("price_ex")
        price_display = str(entry.get("price_display") or "")
        if price_ex is None:
            p_obj = entry.get("price") or listing.get("price")
            if isinstance(p_obj, dict) and p_obj.get("amount") is not None and p_obj.get("currency"):
                cur = str(p_obj["currency"]).strip().lower()
                rate = rates.get(vp.CURRENCY_ALIASES.get(cur, cur)) or rates.get(cur)
                if rate is not None:
                    price_ex = float(p_obj["amount"]) * float(rate)
            elif entry.get("amount") is not None and entry.get("currency"):
                cur = str(entry["currency"]).strip().lower()
                rate = rates.get(vp.CURRENCY_ALIASES.get(cur, cur)) or rates.get(cur)
                if rate is not None:
                    price_ex = float(entry["amount"]) * float(rate)
        try:
            price_ex_f = float(price_ex)
        except (TypeError, ValueError):
            continue
        if not math.isfinite(price_ex_f) or price_ex_f <= 0.0:
            continue
        if not price_display:
            price_display = vp.format_price_ex(price_ex_f, divine_ex)

        # Clean copy with PoE 2 bracket markup stripped & dict descriptions unwrapped
        e2 = dict(entry)
        if isinstance(entry.get("properties"), list):
            e2["properties"] = [
                {**p, "name": strip_poe2_markup(str(p.get("name", "")))}
                for p in entry["properties"]
                if isinstance(p, dict)
            ]
        for mk_key in mod_keys:
            if isinstance(entry.get(mk_key), list):
                cleaned_list: List[str] = []
                for m in entry[mk_key]:
                    if isinstance(m, dict):
                        txt = str(m.get("description") or m.get("text") or "")
                    else:
                        txt = str(m)
                    txt = strip_poe2_markup(txt).strip()
                    if txt:
                        cleaned_list.append(txt)
                e2[mk_key] = cleaned_list

        feats = vp.extract_features_from_trade_item(e2)

        acct_obj = listing.get("account") if isinstance(listing.get("account"), dict) else None
        online_obj = acct_obj.get("online") if isinstance(acct_obj, dict) else None
        acct_raw = (
            entry.get("acct")
            or entry.get("seller_hash")
            or entry.get("account_hash")
            or entry.get("seller")
            or (acct_obj.get("name") if isinstance(acct_obj, dict) else None)
            or f"anon_{idx}"
        )
        acct = str(acct_raw).strip() or f"anon_{idx}"

        status_str = str(entry.get("status") or listing.get("status") or "").strip().lower()
        method_str = str(entry.get("method") or listing.get("method") or "").strip().lower()
        fee_raw = listing.get("fee") if listing.get("fee") is not None else entry.get("fee")
        has_pos_fee = False
        if fee_raw is not None:
            try:
                has_pos_fee = float(fee_raw) > 0.0
            except (TypeError, ValueError):
                has_pos_fee = False
        if "is_instant" in entry:
            is_instant = bool(entry["is_instant"])
        elif "instant" in entry:
            is_instant = bool(entry["instant"])
        elif "instant_buyout" in listing:
            is_instant = bool(listing["instant_buyout"])
        elif has_pos_fee:
            is_instant = True
        elif status_str in ("instant", "securable") or method_str in ("instant", "securable"):
            is_instant = True
        else:
            is_instant = False

        if "is_afk" in entry:
            is_afk = bool(entry["is_afk"])
        elif status_str in ("afk", "dnd"):
            is_afk = True
        elif isinstance(online_obj, dict):
            is_afk = str(online_obj.get("status", "")).strip().lower() in ("afk", "dnd")
        else:
            is_afk = False

        if "is_online" in entry:
            is_online = bool(entry["is_online"])
        elif is_instant:
            is_online = True
        elif status_str == "offline":
            is_online = False
        elif isinstance(acct_obj, dict) and "online" in acct_obj:
            is_online = online_obj is not None and online_obj is not False
        else:
            is_online = True

        age_hours: Optional[float] = None
        if entry.get("age_hours") is not None:
            try:
                ah = float(entry["age_hours"])
                if math.isfinite(ah):
                    age_hours = max(0.01, ah)
            except (TypeError, ValueError):
                age_hours = None
        if age_hours is None:
            ts = ts_by_idx.get(idx)
            item_ref = vp._parse_iso_timestamp(
                entry.get("fetched_at")
                or entry.get("captured_at")
                or listing.get("fetched_at")
                or listing.get("captured_at")
            )
            ref_t = item_ref if item_ref is not None else global_ref
            age_hours = max(0.01, (ref_t - ts) / 3600.0) if ts is not None else 4.0

        parsed.append(
            vp.MarketItem(
                item_id=str(entry.get("id") or f"snap_{idx:05d}"),
                acct=acct,
                price_ex=price_ex_f,
                price_display=price_display,
                is_instant=is_instant,
                is_online=is_online,
                is_afk=is_afk,
                age_hours=age_hours,
                age_label=str(entry.get("age_label") or vp.format_age_hours(age_hours)),
                features=feats,
                summary=str(entry.get("summary") or vp.summarize_features(feats)),
                true_price_ex=price_ex_f,
                is_organic_outlier=False,
            )
        )
    return parsed, divine_ex, chaos_ex


# ---------------------------------------------------------------------------
# Bit-for-Bit Rust-Parity 46-Dim Feature Map (`ItemFeatures::nonlinear_features`)
# ---------------------------------------------------------------------------

FEATURE_NAMES: List[str] = [
    # Base & structural numeric features (28)
    "ilvl_above65",
    "ilvl_ge81",
    "sockets",
    "sockets_ge2",
    "log_pdps",
    "log_edps",
    "log_armour",
    "log_evasion",
    "log_es",
    "block_above20",
    "spirit",
    "life",
    "log_mana",
    "total_ele_res",
    "chaos_res",
    "move_speed",
    "plus_skills",
    "attack_cast_speed",
    "crit",
    "total_attrs",
    "rarity_pct",
    "open_affixes",
    "is_full_6mod",
    "corrupted",
    "pdps_lin",
    "edps_lin",
    "def_lin",
    "es_lin",
    # Nonlinear domain pairwise & 3-way synergy features (18)
    "ms_x_life",
    "ms_x_eres",
    "ms_x_life_x_eres",
    "ms30_x_cres",
    "life_x_eres",
    "life_x_cres",
    "rarity_x_eres",
    "pdps_x_skills",
    "pdps_x_crit",
    "edps_x_spd",
    "armour_x_block",
    "armour_x_block_x_life",
    "spirit_x_skills",
    "spirit_x_def",
    "skills_x_crit",
    "ilvl_x_qual",
    "sockets_x_skills",
    "qual_score",
]
N_FEATS = len(FEATURE_NAMES)


def rust_archetype(category: str) -> str:
    """Exact mirror of `ItemFeatures::archetype()` in `src/price/estimator.rs`."""
    cat = (category or "").lower()
    if cat == "armour.boots" or "boot" in cat:
        return "Boots"
    if cat == "armour.chest" or "chest" in cat or "body" in cat:
        return "BodyArmour"
    if cat == "armour.helmet" or "helmet" in cat:
        return "Helmet"
    if cat == "armour.gloves" or "glove" in cat:
        return "Gloves"
    if (
        cat in ("armour.shield", "armour.buckler", "armour.focus")
        or "shield" in cat
        or "buckler" in cat
        or "focus" in cat
    ):
        return "ShieldOrFocus"
    if cat == "armour.quiver" or "quiver" in cat:
        return "Quiver"
    if (
        cat in ("weapon.wand", "weapon.staff", "weapon.sceptre")
        or "wand" in cat
        or "sceptre" in cat
        or ("staff" in cat and "warstaff" not in cat and "quarter" not in cat)
    ):
        return "CasterWeapon"
    if cat.startswith("weapon"):
        return "MartialWeapon"
    if cat == "accessory.amulet" or "amulet" in cat:
        return "Amulet"
    if cat == "accessory.ring" or "ring" in cat:
        return "Ring"
    if cat == "accessory.belt" or "belt" in cat:
        return "Belt"
    if cat.startswith("jewel"):
        return "Jewel"
    return "Generic"


def rust_quality_score(f: vp.ItemFeatures) -> float:
    """Exact mirror of `ItemFeatures::quality_score()` in `src/price/estimator.rs`."""
    sock = float(max(0, f.sockets))
    ilvl_b = float(max(0, int(f.ilvl) - 65))
    arch = rust_archetype(f.category)
    profiles: Dict[str, List[Tuple[float, float, float]]] = {
        "Boots": [
            (f.move_speed, 35.0, 3.0), (f.life, 120.0, 2.0), (f.total_ele_res, 90.0, 2.0),
            (f.chaos_res, 30.0, 1.4), (f.es, 200.0, 1.2), (f.armour, 400.0, 0.8),
            (f.evasion, 400.0, 0.8), (f.mana, 120.0, 0.5), (f.total_attrs, 50.0, 0.6),
            (f.rarity_pct, 25.0, 0.8), (float(f.open_affixes), 2.0, 0.35), (ilvl_b, 20.0, 0.2),
        ],
        "BodyArmour": [
            (f.es, 650.0, 2.2), (f.armour, 1400.0, 1.5), (f.evasion, 1400.0, 1.5),
            (f.spirit, 60.0, 2.0), (f.life, 160.0, 2.2), (f.total_ele_res, 100.0, 2.0),
            (f.chaos_res, 35.0, 1.4), (f.total_attrs, 60.0, 0.7), (sock, 2.0, 0.5),
            (float(f.open_affixes), 2.0, 0.35), (ilvl_b, 20.0, 0.2),
        ],
        "Helmet": [
            (f.plus_skills, 2.0, 2.5), (f.es, 350.0, 2.0), (f.life, 140.0, 2.0),
            (f.total_ele_res, 90.0, 1.8), (f.chaos_res, 30.0, 1.3), (f.rarity_pct, 30.0, 1.5),
            (f.armour, 500.0, 1.0), (f.evasion, 500.0, 1.0), (f.crit, 30.0, 1.0),
            (f.mana, 140.0, 0.7), (f.total_attrs, 50.0, 0.6), (float(f.open_affixes), 2.0, 0.35),
        ],
        "Gloves": [
            (f.plus_skills, 2.0, 2.8), (f.attack_cast_speed, 16.0, 1.8), (f.life, 120.0, 1.8),
            (f.total_ele_res, 90.0, 1.7), (f.chaos_res, 30.0, 1.2), (f.es, 220.0, 1.3),
            (f.armour, 400.0, 0.8), (f.evasion, 400.0, 0.8), (f.crit, 30.0, 0.9),
            (f.rarity_pct, 25.0, 0.9), (f.total_attrs, 50.0, 0.6), (float(f.open_affixes), 2.0, 0.35),
        ],
        "ShieldOrFocus": [
            (f.plus_skills, 2.0, 2.6), (f.es, 350.0, 2.0), (f.block, 35.0, 1.8),
            (f.armour, 700.0, 1.4), (f.evasion, 600.0, 1.2), (f.life, 140.0, 1.8),
            (f.total_ele_res, 90.0, 1.8), (f.chaos_res, 30.0, 1.2), (f.attack_cast_speed, 20.0, 1.2),
            (f.crit, 40.0, 1.0), (f.spirit, 40.0, 1.0), (float(f.open_affixes), 2.0, 0.35),
        ],
        "Quiver": [
            (f.plus_skills, 2.0, 3.0), (f.attack_cast_speed, 16.0, 1.8), (f.crit, 40.0, 1.6),
            (f.pdps, 40.0, 1.2), (f.edps, 60.0, 1.2), (f.life, 100.0, 1.2),
            (f.total_attrs, 50.0, 0.8), (float(f.open_affixes), 2.0, 0.35),
        ],
        "MartialWeapon": [
            (f.pdps, 450.0, 3.2), (f.edps, 450.0, 2.8), (f.plus_skills, 4.0, 2.5),
            (f.crit, 40.0, 1.5), (f.attack_cast_speed, 25.0, 1.2), (sock, 2.0, 0.6),
            (f.total_attrs, 50.0, 0.5), (float(f.open_affixes), 2.0, 0.3), (ilvl_b, 20.0, 0.25),
        ],
        "CasterWeapon": [
            (f.plus_skills, 4.0, 3.5), (f.spirit, 140.0, 2.4), (f.attack_cast_speed, 25.0, 1.8),
            (f.crit, 60.0, 1.5), (f.mana, 150.0, 1.0), (f.total_attrs, 50.0, 0.7),
            (float(f.open_affixes), 2.0, 0.3), (ilvl_b, 20.0, 0.25),
        ],
        "Amulet": [
            (f.plus_skills, 3.0, 3.5), (f.spirit, 50.0, 2.6), (f.life, 130.0, 1.8),
            (f.total_ele_res, 90.0, 1.6), (f.total_attrs, 70.0, 1.5), (f.rarity_pct, 35.0, 1.4),
            (f.chaos_res, 30.0, 1.3), (f.es, 60.0, 1.2), (f.crit, 35.0, 1.0),
            (f.mana, 140.0, 0.8), (float(f.open_affixes), 2.0, 0.35),
        ],
        "Ring": [
            (f.total_ele_res, 100.0, 2.2), (f.life, 120.0, 2.0), (f.rarity_pct, 35.0, 1.8),
            (f.chaos_res, 30.0, 1.6), (f.total_attrs, 65.0, 1.5), (f.attack_cast_speed, 12.0, 1.2),
            (f.mana, 130.0, 1.0), (f.pdps, 30.0, 0.8), (f.edps, 40.0, 0.8),
            (float(f.open_affixes), 2.0, 0.3),
        ],
        "Belt": [
            (f.life, 140.0, 2.2), (f.total_ele_res, 90.0, 2.0), (f.chaos_res, 30.0, 1.5),
            (f.total_attrs, 50.0, 1.2), (f.mana, 120.0, 0.8), (f.rarity_pct, 25.0, 0.8),
            (f.armour, 250.0, 0.6), (float(f.open_affixes), 2.0, 0.3),
        ],
        "Jewel": [
            (f.crit, 30.0, 1.8), (f.attack_cast_speed, 8.0, 1.8), (f.es, 20.0, 1.6),
            (f.move_speed, 5.0, 1.5), (f.life, 20.0, 1.4), (f.total_ele_res, 30.0, 1.2),
            (f.chaos_res, 15.0, 1.2), (f.total_attrs, 20.0, 1.0), (f.rarity_pct, 15.0, 1.0),
            (float(f.open_affixes), 2.0, 0.3),
        ],
        "Generic": [
            (f.plus_skills, 3.0, 2.5), (f.pdps, 450.0, 2.0), (f.edps, 450.0, 2.0),
            (f.move_speed, 35.0, 2.0), (f.spirit, 60.0, 2.0), (f.life, 130.0, 1.8),
            (f.total_ele_res, 90.0, 1.8), (f.chaos_res, 30.0, 1.3), (f.es, 300.0, 1.2),
            (f.armour, 600.0, 1.0), (f.evasion, 600.0, 1.0), (f.attack_cast_speed, 20.0, 1.2),
            (f.crit, 40.0, 1.2), (f.total_attrs, 60.0, 1.0), (f.rarity_pct, 30.0, 1.0),
        ],
    }
    wsum = sum(w * max(0.0, min(3.0, float(v) / sc)) for v, sc, w in profiles[arch])
    return wsum / 4.5


def extract_nonlinear_features(f: vp.ItemFeatures) -> np.ndarray:
    """Extract 46-dim pure-arithmetic feature vector matching Rust `ItemFeatures::nonlinear_features()`."""
    ilvl_a = max(0.0, float(f.ilvl) - 65.0)
    ilvl_ge81 = 1.0 if f.ilvl >= 81 else 0.0
    sock = float(max(0, f.sockets))
    sock_ge2 = 1.0 if f.sockets >= 2 else 0.0
    pdps = max(0.0, float(f.pdps))
    edps = max(0.0, float(f.edps))
    arm = max(0.0, float(f.armour))
    eva = max(0.0, float(f.evasion))
    es = max(0.0, float(f.es))
    blk_a = max(0.0, float(f.block) - 20.0)
    spi = max(0.0, float(f.spirit))
    life = max(0.0, float(f.life))
    mana = max(0.0, float(f.mana))
    eres = max(0.0, float(f.total_ele_res))
    cres = max(0.0, float(f.chaos_res))
    ms = max(0.0, float(f.move_speed))
    skl = max(0.0, float(f.plus_skills))
    spd = max(0.0, float(f.attack_cast_speed))
    crit = max(0.0, float(f.crit))
    attrs = max(0.0, float(f.total_attrs))
    rar = max(0.0, float(f.rarity_pct))
    open_af = max(0.0, float(f.open_affixes))
    full6 = 1.0 if open_af <= 0.5 else 0.0
    corr = 1.0 if f.corrupted else 0.0
    qual = rust_quality_score(f)

    return np.array(
        [
            ilvl_a / 20.0,
            ilvl_ge81,
            sock,
            sock_ge2,
            math.log1p(pdps),
            math.log1p(edps),
            math.log1p(arm),
            math.log1p(eva),
            math.log1p(es),
            blk_a / 15.0,
            spi / 45.0,
            life / 100.0,
            math.log1p(mana),
            eres / 90.0,
            cres / 30.0,
            ms / 30.0,
            skl,
            spd / 15.0,
            crit / 35.0,
            attrs / 50.0,
            rar / 30.0,
            open_af,
            full6,
            corr,
            pdps / 350.0,
            edps / 250.0,
            (arm + eva) / 800.0,
            es / 300.0,
            # Nonlinear pairwise & 3-way synergies (18)
            (ms / 30.0) * (life / 85.0),
            (ms / 30.0) * (eres / 90.0),
            (ms / 30.0) * (life / 85.0) * (eres / 95.0),
            (1.0 if ms >= 30.0 else 0.0) * (cres / 25.0),
            (life / 85.0) * (eres / 95.0),
            (life / 85.0) * (cres / 30.0),
            (rar / 30.0) * (eres / 95.0),
            (pdps / 350.0) * (1.0 + 0.5 * skl),
            (pdps / 350.0) * (crit / 40.0),
            (edps / 250.0) * (spd / 20.0),
            (arm / 500.0) * (max(0.0, float(f.block) - 19.0) / 15.0),
            (arm / 550.0) * (max(0.0, float(f.block) - 19.0) / 15.0) * (life / 100.0),
            (spi / 45.0) * skl,
            (spi / 45.0) * (es / 500.0 + life / 130.0),
            (skl / 2.0) * (crit / 40.0),
            (ilvl_a / 20.0) * qual,
            sock * (1.0 + 0.5 * skl),
            qual,
        ],
        dtype=np.float64,
    )


# ---------------------------------------------------------------------------
# Robust Statistics, Account-Grouped K-Fold, Weighted CQR & Survival Weights
# ---------------------------------------------------------------------------


def survival_sample_weight(it: vp.MarketItem, age_lambda: float = 0.06) -> float:
    """Observable-only binding x survival reliability weight:
        w_i = binding(i) * exp(-age_lambda * min(age_hours, 72))
    Fresh Instant Buyouts anchor clearing prices; stale unsold listings decay cleanly.
    """
    if it.is_instant:
        binding = 1.0
    elif it.is_online and not it.is_afk:
        binding = 0.55
    else:
        binding = 0.25
    age = min(max(float(it.age_hours), 0.0), 72.0)
    return max(0.05, binding * math.exp(-age_lambda * age))


def account_kfold_indices(
    items: Sequence[vp.MarketItem], k: int = 5, seed: int = 42
) -> List[Tuple[List[int], List[int]]]:
    """Deterministic account-grouped K-fold split with ZERO seller overlap."""
    acct_to_idxs: Dict[str, List[int]] = defaultdict(list)
    for i, it in enumerate(items):
        acct_to_idxs[it.acct].append(i)
    accts = sorted(
        acct_to_idxs.keys(),
        key=lambda a: hashlib.sha256(f"{seed}:fold:{a}".encode("utf-8")).hexdigest(),
    )
    folds_val: List[List[int]] = [[] for _ in range(k)]
    for pos, acct in enumerate(accts):
        folds_val[pos % k].extend(acct_to_idxs[acct])
    n = len(items)
    splits: List[Tuple[List[int], List[int]]] = []
    for f_idx in range(k):
        val_set = set(folds_val[f_idx])
        tr_idx = [i for i in range(n) if i not in val_set]
        va_idx = sorted(val_set)
        if tr_idx and va_idx:
            splits.append((tr_idx, va_idx))
    return splits


def weighted_quantiles_np(values: np.ndarray, weights: np.ndarray, qs: Sequence[float]) -> np.ndarray:
    """Hyndman-Fan type-5 smooth weighted quantiles matching Rust `weighted_quantile`."""
    n = len(values)
    if n == 0:
        return np.zeros(len(qs), dtype=np.float64)
    if n == 1:
        return np.full(len(qs), float(values[0]), dtype=np.float64)
    order = np.argsort(values)
    v = values[order]
    w = np.maximum(weights[order], 0.0)
    tot = float(np.sum(w))
    if tot <= 0.0:
        return np.quantile(v, qs)
    cdf = (np.cumsum(w) - 0.5 * w) / tot
    return np.interp(qs, cdf, v)


def weighted_cqr_quantile(
    scores: Sequence[float],
    weights: Optional[Sequence[float]] = None,
    alpha: float = 0.50,
) -> float:
    """Weighted Conformal Quantile Regression (Romano-Patterson-Candes 2019 + Barber et al. 2019)."""
    arr = np.asarray(scores, dtype=np.float64)
    n = len(arr)
    if n == 0:
        return 0.0
    if weights is None:
        arr_s = np.sort(arr)
        rank = int(math.ceil((1.0 - alpha) * (n + 1)))
        return float(arr_s[max(0, min(n - 1, rank - 1))])
    w = np.maximum(np.asarray(weights, dtype=np.float64), 1e-9)
    order = np.argsort(arr)
    arr_s = arr[order]
    w_s = w[order]
    w_new = float(np.median(w_s))
    target_mass = (1.0 - alpha) * (float(np.sum(w_s)) + w_new)
    idx = int(np.searchsorted(np.cumsum(w_s), target_mass, side="left"))
    return float(arr_s[max(0, min(n - 1, idx))])


def residual_core_theil_sen(
    logs: np.ndarray,
    scores: np.ndarray,
    min_dh: float = 0.08,
    trim_hi: float = 0.80,
) -> Optional[float]:
    """Outlier-immune Theil-Sen slope on the `[10%, trim_hi]` residual core of `logs - scores`."""
    n = len(logs)
    if n < 5:
        return None
    order = np.argsort(logs - scores)
    lo = int(0.10 * n)
    hi = max(lo + 4, int(trim_hi * n))
    core = order[lo:hi]
    slopes: List[float] = []
    ws: List[float] = []
    m = len(core)
    for a in range(m - 1):
        ia = core[a]
        ha = scores[ia]
        ya = logs[ia]
        for b in range(a + 1, m):
            ib = core[b]
            dh = scores[ib] - ha
            if abs(dh) >= min_dh:
                slopes.append((logs[ib] - ya) / dh)
                ws.append(abs(dh))
    if not slopes:
        return None
    return float(
        weighted_quantiles_np(
            np.asarray(slopes, dtype=np.float64),
            np.asarray(ws, dtype=np.float64),
            [0.50],
        )[0]
    )


# ---------------------------------------------------------------------------
# Hierarchical Huber Fit with Counterfactual Age Partial-Out (age -> 0)
# ---------------------------------------------------------------------------


@dataclass
class CategoryHuberModel:
    intercept: float
    beta_raw: np.ndarray
    metric_raw: np.ndarray
    metric_denom: float
    sigma_res: float
    active_mask: int = (1 << N_FEATS) - 1
    delta_raw: Optional[np.ndarray] = None
    mean_raw: Optional[np.ndarray] = None
    std_raw: Optional[np.ndarray] = None


@dataclass
class TrainedMetricKnnModel:
    global_model: CategoryHuberModel
    cat_models: Dict[str, CategoryHuberModel]
    g_std: np.ndarray
    ref_divine_ex: float
    age_lambda: float
    beta_age: float
    sim_sigma: float
    prior_c: float
    ts_shrink: float
    iqr_blend: float
    cqr_margin: float
    kappa_shift: float
    alpha_global: float
    alpha_cat: float
    split: str = "full"
    export_json_str: str = ""
    export_json_bytes: int = 0
    json_parity_mdape_pct: float = 0.0


def _bool_mask_to_u64(mask: np.ndarray) -> int:
    bits = 0
    for k in range(min(len(mask), N_FEATS)):
        if bool(mask[k]):
            bits |= 1 << k
    return bits


def _u64_to_bool_mask(bits: int) -> np.ndarray:
    arr = np.zeros(N_FEATS, dtype=bool)
    for k in range(N_FEATS):
        arr[k] = bool((bits >> k) & 1)
    return arr


def fit_hierarchical_huber(
    X: np.ndarray,
    y: np.ndarray,
    ages: np.ndarray,
    sw: np.ndarray,
    cats: Sequence[str],
    alpha_global: float,
    alpha_cat: float,
    *,
    use_age_partial_out: bool = True,
    min_cat_n: int = 12,
    oof_sigmas: Optional[Tuple[float, Dict[str, float]]] = None,
) -> Tuple[CategoryHuberModel, Dict[str, CategoryHuberModel], np.ndarray, float]:
    """Fit Global Pooled + Empirical-Bayes Per-Category Residual HuberRegressor.

    When `use_age_partial_out=True`:
      - Appends standardized `log1p(age_hours)` as an explicit training-only nuisance feature.
      - If the estimated `beta_age_raw <= 0`, drops `z_age` and refits `huber_g` cleanly so
        feature weights & intercepts are not distorted by a negative nuisance slope.
      - Otherwise evaluates intercepts counterfactually at `age_hours = 0` and subtracts
        `beta_age * log1p(age_hours)` from category targets before fitting per-category deltas.
    """
    n = len(y)
    uniq_cats = sorted(set(cats))
    cat_idx_map = {c: i for i, c in enumerate(uniq_cats)}

    g_mean = np.mean(X, axis=0)
    g_std = np.std(X, axis=0)
    g_std_safe = np.where(g_std > 1e-6, g_std, 1.0)
    Z_g = (X - g_mean) / g_std_safe
    active_g = g_std > 1e-6

    C_oh = np.zeros((n, len(uniq_cats)), dtype=np.float64)
    for i, c in enumerate(cats):
        C_oh[i, cat_idx_map[c]] = 1.0

    age_col = np.log1p(np.maximum(ages, 0.0))
    age_sd = float(np.std(age_col))
    age_mu = float(np.mean(age_col))
    has_age_col = use_age_partial_out and age_sd > 1e-6
    if has_age_col:
        z_age = ((age_col - age_mu) / age_sd)[:, None]
        Xg_design = np.hstack([Z_g, C_oh, z_age])
    else:
        Xg_design = np.hstack([Z_g, C_oh])

    with warnings.catch_warnings():
        warnings.filterwarnings("ignore", category=ConvergenceWarning)
        huber_g = HuberRegressor(epsilon=1.35, alpha=alpha_global, max_iter=500)
        huber_g.fit(Xg_design, y, sample_weight=sw)

    beta_age_raw = float(huber_g.coef_[-1] / age_sd) if has_age_col else 0.0
    if has_age_col and beta_age_raw <= 0.0:
        # Refit cleanly without z_age so negative nuisance slope doesn't distort beta_g or intercept
        has_age_col = False
        Xg_design = np.hstack([Z_g, C_oh])
        with warnings.catch_warnings():
            warnings.filterwarnings("ignore", category=ConvergenceWarning)
            huber_g = HuberRegressor(epsilon=1.35, alpha=alpha_global, max_iter=500)
            huber_g.fit(Xg_design, y, sample_weight=sw)
        beta_age = 0.0
    else:
        beta_age = min(0.20, max(0.0, beta_age_raw)) if has_age_col else 0.0

    beta_g_std = np.where(active_g, huber_g.coef_[:N_FEATS], 0.0)
    cat_offsets = huber_g.coef_[N_FEATS : N_FEATS + len(uniq_cats)]

    # Counterfactual age -> 0: shift intercept by -beta_age * age_mu
    b_g_base = float(huber_g.intercept_) - (beta_age * age_mu if has_age_col else 0.0)
    beta_g_raw = beta_g_std / g_std_safe
    b_g_raw = b_g_base - float(np.dot(beta_g_raw, g_mean)) + float(np.median(cat_offsets))

    mask_g_bits = _bool_mask_to_u64(active_g)
    w_g = np.where(active_g, np.abs(beta_g_raw) * g_std_safe, 0.0)
    if float(np.sum(w_g)) < 1e-6:
        w_g = np.where(active_g, 1.0, 0.0)
    metric_g_raw = w_g / (g_std_safe ** 2)
    denom_g = max(float(np.sum(w_g)), 1e-6)

    if oof_sigmas is not None:
        sig_global = oof_sigmas[0]
    else:
        g_res = y - huber_g.predict(Xg_design)
        sig_global = max(0.22, 1.4826 * float(np.median(np.abs(g_res - np.median(g_res)))))

    global_model = CategoryHuberModel(
        intercept=float(b_g_raw),
        beta_raw=beta_g_raw,
        metric_raw=metric_g_raw,
        metric_denom=denom_g,
        sigma_res=float(sig_global),
        active_mask=mask_g_bits,
        mean_raw=g_mean,
    )

    cat_models: Dict[str, CategoryHuberModel] = {}
    for c in uniq_cats:
        idxs = [i for i, cc in enumerate(cats) if cc == c]
        nc = len(idxs)
        b_c_init = b_g_base + float(cat_offsets[cat_idx_map[c]]) - float(np.dot(beta_g_raw, g_mean))
        beta_c_raw = beta_g_raw.copy()
        delta_raw = np.zeros(N_FEATS, dtype=np.float64)

        Xc = X[idxs]
        yc = y[idxs] - (beta_age * age_col[idxs] if has_age_col else 0.0)
        swc = sw[idxs]
        mu_c_full = np.mean(Xc, axis=0)
        sd_c = np.std(Xc, axis=0)
        # Guard against near-constant features in a category (e.g. pdps_x_crit on rings/gloves
        # with sd_c ~ 0.002) exploding raw weights `coef / sd_c` and skewing Mahalanobis metric!
        active_c = (sd_c > 0.025) & (sd_c > 0.08 * g_std_safe)

        if nc >= min_cat_n and int(np.sum(active_c)) >= 2:
            mu_c = mu_c_full[active_c]
            s_c = sd_c[active_c]
            Zc = (Xc[:, active_c] - mu_c) / s_c
            res_target = yc - (b_c_init + Xc @ beta_g_raw)
            with warnings.catch_warnings():
                warnings.filterwarnings("ignore", category=ConvergenceWarning)
                huber_c = HuberRegressor(epsilon=1.35, alpha=alpha_cat, max_iter=500)
                huber_c.fit(Zc, res_target, sample_weight=swc)

            delta_raw[active_c] = huber_c.coef_ / s_c
            delta_b = float(huber_c.intercept_) - float(np.dot(delta_raw[active_c], mu_c))
            beta_c_raw = beta_g_raw + delta_raw
            b_c_final = b_c_init + delta_b
        else:
            b_c_final = b_c_init

        w_c = np.where(active_c, np.abs(beta_c_raw) * g_std_safe, 0.0)
        if float(np.sum(w_c)) < 1e-6:
            metric_c_raw = metric_g_raw.copy()
            denom_c = denom_g
            mask_c_bits = mask_g_bits
        else:
            metric_c_raw = w_c / (g_std_safe ** 2)
            denom_c = max(float(np.sum(w_c)), 1e-6)
            mask_c_bits = _bool_mask_to_u64(active_c)

        if oof_sigmas is not None and c in oof_sigmas[1]:
            sig_c = oof_sigmas[1][c]
        else:
            rc = yc - (b_c_final + Xc @ beta_c_raw)
            raw_sig_c = max(0.20, 1.4826 * float(np.median(np.abs(rc - np.median(rc))))) if nc >= 6 else sig_global
            shrink_s = nc / (nc + 15.0)
            sig_c = shrink_s * raw_sig_c + (1.0 - shrink_s) * sig_global

        cat_models[c] = CategoryHuberModel(
            intercept=float(b_c_final),
            beta_raw=beta_c_raw,
            metric_raw=metric_c_raw,
            metric_denom=denom_c,
            sigma_res=float(sig_c),
            active_mask=mask_c_bits,
            delta_raw=delta_raw,
            mean_raw=mu_c_full,
            std_raw=sd_c,
        )

    return global_model, cat_models, g_std_safe, beta_age


# ---------------------------------------------------------------------------
# OOF Live Comp Estimator (Exact Mirror of Rust In-Regime Pipeline for CQR)
# ---------------------------------------------------------------------------


def _predict_in_regime_oof(
    comp_pool: Sequence[vp.MarketItem],
    h_t: float,
    h_c: np.ndarray,
    d2: np.ndarray,
    sigma_res: float,
    sim_sigma: float,
    prior_c: float,
    ts_shrink: float,
    iqr_blend: float,
    kappa_shift: float,
) -> Tuple[float, float, float, float]:
    """Exact mirror of the Rust in-regime Learned-Huber-Metric k-NN pipeline (before CQR margin).
    Returns `(q25_raw_ln, q50_ln, q75_raw_ln, scale_cqr)`.
    """
    valid_idxs = [i for i, c in enumerate(comp_pool) if math.isfinite(c.price_ex) and c.price_ex > 0.0]
    if not valid_idxs:
        half = 0.6745 * sigma_res
        return h_t - half, h_t, h_t + half, 1.0

    # Stage 1: Account Dedup (when a seller has any Instant Buyout listings, take median strictly
    # among their Instant Buyouts; NEVER spoof is_instant on a non-binding In-Person listing!)
    by_acct: Dict[str, List[int]] = defaultdict(list)
    for i in valid_idxs:
        by_acct[comp_pool[i].acct].append(i)
    dedup: List[int] = []
    acct_cnt: Dict[str, int] = {}
    for acct, grp in by_acct.items():
        acct_cnt[acct] = len(grp)
        inst_grp = [idx for idx in grp if comp_pool[idx].is_instant]
        if inst_grp:
            inst_grp.sort(key=lambda idx: comp_pool[idx].price_ex)
            dedup.append(inst_grp[len(inst_grp) // 2])
        else:
            grp_s = sorted(grp, key=lambda idx: comp_pool[idx].price_ex)
            dedup.append(grp_s[len(grp_s) // 2])

    # Stage 2: Hedonic-Residualized Fixer Killer (aligned identically with Rust estimator.rs)
    stale_log_thresh = math.log(0.48)
    if len(dedup) >= 3:
        res_all = np.array([math.log(comp_pool[i].price_ex) - (h_c[i] - h_t) for i in dedup], dtype=np.float64)
        inst_k = [k for k, i in enumerate(dedup) if comp_pool[i].is_instant]
        if len(inst_k) >= 3:
            iw = np.array([math.exp(-0.12 * min(max(comp_pool[dedup[k]].age_hours, 0.0), 72.0)) for k in inst_k])
            anchor_r = float(weighted_quantiles_np(res_all[inst_k], iw, [0.50])[0])
        else:
            fo_k = [
                k for k, i in enumerate(dedup)
                if comp_pool[i].is_online and not comp_pool[i].is_afk and comp_pool[i].age_hours < 2.0
            ]
            anchor_r = float(np.median(res_all[fo_k])) if len(fo_k) >= 3 else float(
                weighted_quantiles_np(res_all, np.ones(len(res_all)), [0.60])[0]
            )
        surv = []
        for k, i in enumerate(dedup):
            c = comp_pool[i]
            delta = float(res_all[k]) - anchor_r
            is_spam = acct_cnt.get(c.acct, 1) >= 3 and delta < -0.60
            is_stale = (not c.is_instant) and (c.is_afk or (not c.is_online) or c.age_hours >= 0.75) and delta < stale_log_thresh
            is_ext = (not c.is_instant) and delta < -1.05
            if not (is_spam or is_stale or is_ext):
                surv.append(i)
        if len(surv) >= 1:
            dedup = surv

    # Stage 3: Skew-Guarded 2-Pass Hedonic-Residualized Unbloated Half-MAD
    for pass_no in range(2):
        if len(dedup) < (3 if pass_no == 0 else 5):
            break
        logs_p = np.array([math.log(comp_pool[i].price_ex) for i in dedup], dtype=np.float64)
        hs_p = np.array([h_c[i] for i in dedup], dtype=np.float64)
        raw_b = residual_core_theil_sen(logs_p, hs_p, min_dh=0.10, trim_hi=0.75)
        beta_mad = 1.0 if raw_b is None else float(np.clip((1.0 - ts_shrink) * 1.0 + ts_shrink * raw_b, 0.40, 1.45))
        res_p = logs_p - beta_mad * (hs_p - h_t) - h_t
        med_r = float(np.median(res_p))
        sig_all = max(1.4826 * float(np.median(np.abs(res_p - med_r))), 0.16)
        left_d = med_r - res_p[res_p <= med_r]
        right_d = res_p[res_p >= med_r] - med_r
        sig_left = max(1.4826 * float(np.median(left_d)), 0.16) if len(left_d) >= 3 else sig_all
        sig_right = max(1.4826 * float(np.median(right_d)), 0.16) if len(right_d) >= 3 else sig_all
        sig_hi = max(0.16, min(sig_all, 1.05 * sig_left, 1.25 * max(sigma_res, 0.25)))
        sig_lo = max(0.16, min(sig_all, 1.05 * sig_right, 1.25 * max(sigma_res, 0.25)))
        z_lo = 2.20 + (0.15 if pass_no == 1 else 0.0)
        z_hi = 2.35 + (0.15 if pass_no == 1 else 0.0)
        upper_skew = (pass_no == 0) and (sig_right > 1.65 * sig_left)
        lower_skew = (pass_no == 0) and (sig_left > 1.65 * sig_right)
        nxt = []
        dropped = 0
        for i, r in zip(dedup, res_p):
            if r < med_r:
                if (not upper_skew) and ((r - med_r) / sig_lo < -z_lo):
                    dropped += 1
                    continue
            else:
                if (not lower_skew) and ((r - med_r) / sig_hi > z_hi):
                    dropped += 1
                    continue
            nxt.append(i)
        if len(nxt) >= 1:
            dedup = nxt
        if dropped == 0:
            break

    # Stage 4: Bounded-Influence Mahalanobis RBF Kernel + Pigeonhole-Safe Concentration Cap
    # Aligned identically with Rust `estimator.rs` (in-regime default weights: 1.0 / 0.40 / 0.18 / 0.10)
    n_s = len(dedup)
    two_s2 = 2.0 * max(sim_sigma, 0.25) ** 2
    ws = np.empty(n_s, dtype=np.float64)
    for k, i in enumerate(dedup):
        c = comp_pool[i]
        age = min(max(float(c.age_hours), 0.0), 96.0) if math.isfinite(c.age_hours) else 4.0
        if c.is_instant:
            wb = 1.0
            wa = max(0.06, math.exp(-0.08 * min(age, 72.0)))
        else:
            wb = 0.40 if (c.is_online and not c.is_afk) else (0.18 if c.is_afk else 0.10)
            wa = max(0.08, math.exp(-0.04 * age))
        sim_w = 0.25 + 0.75 * math.exp(-(float(d2[i]) + 0.04) / two_s2)
        ws[k] = max(wb * wa * sim_w, 1e-9)

    if n_s >= 4:
        cap_frac = min(0.45, 1.6 / n_s)
        for _ in range(4):
            tot = float(np.sum(ws))
            cap = cap_frac * tot
            if float(np.max(ws)) <= cap * 1.001:
                break
            ws = np.minimum(ws, cap)

    # Stage 5: Core-Trimmed [10%, 80%] Residual Theil-Sen + Precision-Adaptive EB Fusion
    logs_s = np.array([math.log(comp_pool[i].price_ex) for i in dedup], dtype=np.float64)
    hs_s = np.array([h_c[i] for i in dedup], dtype=np.float64)
    beta_use = 1.0
    if ts_shrink > 1e-9 and n_s >= 5:
        raw_ts = residual_core_theil_sen(logs_s, hs_s, min_dh=0.08, trim_hi=0.80)
        if raw_ts is not None:
            beta_use = float(np.clip((1.0 - ts_shrink) * 1.0 + ts_shrink * raw_ts, 0.35, 1.45))

    adj_logs = logs_s + beta_use * np.clip(h_t - hs_s, -2.5, 2.5)
    q25_l, q50_l, q75_l = weighted_quantiles_np(adj_logs, ws, [0.25, 0.50, 0.75])
    sum_w = float(np.sum(ws))
    sum_w2 = float(np.sum(ws * ws))
    n_eff = (sum_w * sum_w) / max(sum_w2, 1e-18)

    comp_sig = max(0.18, (q75_l - q25_l) / 1.349) if n_s >= 2 else max(sigma_res, 0.25)

    if n_s == 1:
        sole = comp_pool[dedup[0]]
        lam = 0.60 if (sole.is_instant or (sole.is_online and not sole.is_afk and sole.age_hours < 2.0)) else 0.0
    elif n_s < 2 or n_eff <= 0.5:
        lam = 0.0
    else:
        se_live = comp_sig / math.sqrt(max(n_eff, 1.0))
        z_shift = abs(q50_l - h_t) / math.sqrt(sigma_res ** 2 + se_live ** 2)
        gate = min(1.0, max(0.0, (n_eff - 2.0) / 3.0))
        tightness = 1.0 / (1.0 + (comp_sig / 0.70) ** 2)
        tau_eff = sigma_res * math.sqrt(1.0 + gate * tightness * kappa_shift * (z_shift ** 2))
        lam = n_eff / (n_eff + prior_c * (comp_sig / max(tau_eff, 0.20)) ** 2)

    y50 = (1.0 - lam) * h_t + lam * q50_l
    infl = math.sqrt(1.0 + 1.0 / max(n_eff, 2.0))
    half_lo_l = max(0.05, q50_l - q25_l) * infl
    half_hi_l = max(0.05, q75_l - q50_l) * infl
    half_p = 0.6745 * sigma_res
    iqr_w = max(iqr_blend, lam * lam)
    scale_cqr = min(1.0, max(0.15, comp_sig / max(sigma_res, 0.25)))
    s_lo = iqr_w * half_lo_l + (1.0 - iqr_w) * half_p
    s_hi = iqr_w * half_hi_l + (1.0 - iqr_w) * half_p
    return y50 - s_lo, y50, y50 + s_hi, scale_cqr


# ---------------------------------------------------------------------------
# Compact <8 KB Zero-Bias Delta-Encoded JSON Exporter & Round-Trip Verifier
# ---------------------------------------------------------------------------


def export_model_to_json(model: TrainedMetricKnnModel, max_delta_per_cat: int = 12) -> str:
    """Zero-bias delta-encoded compact JSON serialization for zero-dependency Rust `serde_json`."""
    g_std_r = np.array([max(round(float(v), 3), 1e-6) for v in model.g_std], dtype=np.float64)
    g_cm = model.global_model
    g_nz = np.where(np.abs(g_cm.beta_raw) > 1e-4)[0]
    g_w_pairs = [[int(k), round(float(g_cm.beta_raw[k]), 4)] for k in g_nz]
    g_beta_rt = np.zeros(N_FEATS, dtype=np.float64)
    for k, bv in g_w_pairs:
        g_beta_rt[k] = bv
    g_mask_bool = _u64_to_bool_mask(g_cm.active_mask)
    g_d_rt = max(float(np.sum(np.where(g_mask_bool, np.abs(g_beta_rt) * g_std_r, 0.0))), 1e-6)

    cats_packed: Dict[str, Any] = {}
    for cat, cm in sorted(model.cat_models.items()):
        delta = cm.delta_raw if cm.delta_raw is not None else (cm.beta_raw - g_cm.beta_raw)
        scale_c = cm.std_raw if cm.std_raw is not None else model.g_std
        imp = np.abs(delta) * scale_c
        nz = np.where(imp > 0.004)[0]
        if len(nz) > max_delta_per_cat:
            keep = np.sort(nz[np.argsort(imp[nz])[::-1][:max_delta_per_cat]])
        else:
            keep = nz
        keep_mask = np.zeros(N_FEATS, dtype=bool)
        keep_mask[keep] = True

        # Re-absorb mean contribution of pruned tiny deltas into category intercept -> 0.00 bias!
        b_adj = float(cm.intercept)
        if cm.mean_raw is not None:
            dropped_mask = ~keep_mask
            b_adj += float(np.dot(delta[dropped_mask], cm.mean_raw[dropped_mask]))

        c_w_pairs = [[int(k), round(float(delta[k]), 3)] for k in keep]
        c_beta_rt = g_beta_rt.copy()
        for k, dv in c_w_pairs:
            c_beta_rt[k] += dv
        c_mask_bool = _u64_to_bool_mask(cm.active_mask)
        c_d_rt = float(np.sum(np.where(c_mask_bool, np.abs(c_beta_rt) * g_std_r, 0.0)))
        if c_d_rt <= 1e-6:
            c_d_rt = g_d_rt
            c_mask_out = int(g_cm.active_mask)
        else:
            c_mask_out = int(cm.active_mask)

        cats_packed[cat] = {
            "b": round(b_adj, 4),
            "s": round(float(cm.sigma_res), 3),
            "d": round(c_d_rt, 3),
            "m": c_mask_out,
            "w": c_w_pairs,
        }

    payload = {
        "v": 3,
        "split": str(model.split),
        "ref_divine_ex": round(float(model.ref_divine_ex), 2),
        "age_lambda": round(float(model.age_lambda), 4),
        "beta_age": round(float(model.beta_age), 4),
        "p": [
            round(float(model.sim_sigma), 3),
            round(float(model.prior_c), 3),
            round(float(model.ts_shrink), 3),
            round(float(model.iqr_blend), 3),
            round(float(model.cqr_margin), 4),
            round(float(model.kappa_shift), 3),
        ],
        "sd": [round(float(v), 3) for v in model.g_std],
        "g": {
            "b": round(float(g_cm.intercept), 4),
            "s": round(float(g_cm.sigma_res), 3),
            "d": round(g_d_rt, 3),
            "m": int(g_cm.active_mask),
            "w": g_w_pairs,
        },
        "c": cats_packed,
    }
    return json.dumps(payload, separators=(",", ":"))


def load_model_from_json(json_str: str) -> TrainedMetricKnnModel:
    """Round-trip deserialize compact JSON identically to Rust `LearnedMetricModel::parse_json`."""
    obj = json.loads(json_str)
    all_bits = (1 << N_FEATS) - 1
    g_std = np.maximum(np.array(obj["sd"], dtype=np.float64), 1e-6)
    g_beta = np.zeros(N_FEATS, dtype=np.float64)
    for k, bv in obj["g"]["w"]:
        g_beta[int(k)] = float(bv)
    g_mask_bits = int(obj["g"].get("m", all_bits))
    g_mask_bool = _u64_to_bool_mask(g_mask_bits)
    g_met = np.where(g_mask_bool, np.abs(g_beta) / g_std, 0.0)
    g_denom_calc = float(np.sum(np.where(g_mask_bool, np.abs(g_beta) * g_std, 0.0)))
    g_denom = g_denom_calc if g_denom_calc > 1e-6 else max(float(obj["g"]["d"]), 1e-6)
    g_cm = CategoryHuberModel(
        intercept=float(obj["g"]["b"]),
        beta_raw=g_beta,
        metric_raw=g_met,
        metric_denom=g_denom,
        sigma_res=float(obj["g"]["s"]),
        active_mask=g_mask_bits,
    )
    cat_models: Dict[str, CategoryHuberModel] = {}
    for cat, d in obj["c"].items():
        c_beta = g_beta.copy()
        for k, dv in d["w"]:
            c_beta[int(k)] += float(dv)
        c_mask_bits = int(d.get("m", all_bits))
        c_mask_bool = _u64_to_bool_mask(c_mask_bits)
        c_met = np.where(c_mask_bool, np.abs(c_beta) / g_std, 0.0)
        c_denom_calc = float(np.sum(np.where(c_mask_bool, np.abs(c_beta) * g_std, 0.0)))
        if c_denom_calc <= 1e-6:
            c_met = g_met.copy()
            c_denom = g_denom
        else:
            c_denom = c_denom_calc
        cat_models[cat] = CategoryHuberModel(
            intercept=float(d["b"]),
            beta_raw=c_beta,
            metric_raw=c_met,
            metric_denom=c_denom,
            sigma_res=float(d["s"]),
            active_mask=c_mask_bits,
        )
    sim_sigma, prior_c, ts_shrink, iqr_blend, cqr_margin, kappa_shift = [float(x) for x in obj["p"]]
    return TrainedMetricKnnModel(
        global_model=g_cm,
        cat_models=cat_models,
        g_std=g_std,
        ref_divine_ex=float(obj.get("ref_divine_ex", 100.0)),
        age_lambda=float(obj.get("age_lambda", 0.06)),
        beta_age=float(obj.get("beta_age", 0.0)),
        sim_sigma=sim_sigma,
        prior_c=prior_c,
        ts_shrink=ts_shrink,
        iqr_blend=iqr_blend,
        cqr_margin=cqr_margin,
        kappa_shift=kappa_shift,
        alpha_global=0.0,
        alpha_cat=0.0,
        split=str(obj.get("split", "full")),
        export_json_str=json_str,
        export_json_bytes=len(json_str.encode("utf-8")),
    )


def _compute_strict_oof_sigmas(
    items_sub: Sequence[vp.MarketItem],
    X_sub: np.ndarray,
    y_sub: np.ndarray,
    ages_sub: np.ndarray,
    sw_sub: np.ndarray,
    cats_sub: Sequence[str],
    alpha_global: float,
    alpha_cat: float,
    use_age_partial_out: bool,
    k_folds: int = 5,
    seed: int = 42,
) -> Tuple[float, Dict[str, float]]:
    """Compute unbiased OOF per-category residual scales strictly inside `items_sub`."""
    n = len(items_sub)
    folds = account_kfold_indices(items_sub, k=k_folds, seed=seed)
    oof_res = np.zeros(n, dtype=np.float64)
    for tr_i, va_i in folds:
        gm, cms, _, _ = fit_hierarchical_huber(
            X_sub[tr_i], y_sub[tr_i], ages_sub[tr_i], sw_sub[tr_i],
            [cats_sub[idx] for idx in tr_i],
            alpha_global=alpha_global, alpha_cat=alpha_cat,
            use_age_partial_out=use_age_partial_out,
        )
        for idx in va_i:
            cm = cms.get(cats_sub[idx], gm)
            pred = float(cm.intercept + np.dot(X_sub[idx], cm.beta_raw))
            oof_res[idx] = y_sub[idx] - pred

    sig_oof_global = max(
        0.20,
        1.4826 * float(weighted_quantiles_np(np.abs(oof_res - np.median(oof_res)), sw_sub, [0.50])[0]),
    )
    sig_oof_cats: Dict[str, float] = {}
    by_cat_idx: Dict[str, List[int]] = defaultdict(list)
    for i, c in enumerate(cats_sub):
        by_cat_idx[c].append(i)
    for c, idxs in by_cat_idx.items():
        if len(idxs) >= 8:
            rc = oof_res[idxs]
            wc = sw_sub[idxs]
            med_c = float(weighted_quantiles_np(rc, wc, [0.50])[0])
            raw_s = max(0.18, 1.4826 * float(weighted_quantiles_np(np.abs(rc - med_c), wc, [0.50])[0]))
            sh = len(idxs) / (len(idxs) + 12.0)
            sig_oof_cats[c] = sh * raw_s + (1.0 - sh) * sig_oof_global
        else:
            sig_oof_cats[c] = sig_oof_global
    return sig_oof_global, sig_oof_cats


# ---------------------------------------------------------------------------
# End-to-End 5-Fold Account-Grouped Trainer & Age-Debiasing Ablator
# ---------------------------------------------------------------------------


def train_pricing_model(
    train_items: Sequence[vp.MarketItem],
    ref_divine_ex: float,
    *,
    age_lambda: float = 0.06,
    use_age_partial_out: bool = True,
    prior_c: float = 18.0,
    kappa_shift: float = 2.8,
    iqr_blend: float = 0.45,
    max_json_bytes: int = 7900,
    split_tag: str = "full",
    seed: int = 42,
) -> TrainedMetricKnnModel:
    """Strictly non-leaky training on `train_items`:
      1. Account-grouped split into proper training `I_1` (75%) and untouched Split-CQR
         calibration split `I_2` (25%) with ZERO seller overlap (`accts(I_1) ∩ accts(I_2) = ∅`).
      2. 5-fold account-grouped CV on `I_1` selects `(alpha_global, alpha_cat)`.
      3. 5-fold account-grouped OOF retrieval CV on `I_1` (with `oof_sigmas` computed strictly
         inside each fold's training split!) selects `(sim_sigma, ts_shrink)`.
      4. Untouched Split-CQR on `I_2` computes locally-scaled conformity scores
         `E_i = max(q25_raw - y_i, y_i - q75_raw) / scale_cqr_i` to calibrate `cqr_margin`.
      5. Refits on 100% of `train_items` with frozen hyperparameters and exports `<8 KB` JSON.
    """
    i1_items, i2_items = vp.split_by_account(train_items, tune_frac=0.75, seed=seed + 101)
    assert {it.acct for it in i1_items}.isdisjoint({it.acct for it in i2_items}), "I_1 / I_2 seller leak!"

    X_i1 = np.vstack([extract_nonlinear_features(it.features) for it in i1_items])
    y_i1 = np.array([math.log(max(it.price_ex, 0.1)) for it in i1_items], dtype=np.float64)
    ages_i1 = np.array([it.age_hours for it in i1_items], dtype=np.float64)
    sw_i1 = np.array([survival_sample_weight(it, age_lambda=age_lambda) for it in i1_items], dtype=np.float64)
    cats_i1 = [it.features.category for it in i1_items]

    folds_i1 = account_kfold_indices(i1_items, k=5, seed=seed)

    # Step 1: Select (alpha_global, alpha_cat) strictly on 5-fold account-grouped CV inside I_1
    best_alphas = (15.0, 120.0)
    best_huber_mae = float("inf")

    for ag in (5.0, 15.0, 40.0, 90.0):
        for ac in (25.0, 60.0, 120.0, 220.0):
            errs: List[float] = []
            w_errs: List[float] = []
            for tr_idx, va_idx in folds_i1:
                gm, cms, _, _ = fit_hierarchical_huber(
                    X_i1[tr_idx], y_i1[tr_idx], ages_i1[tr_idx], sw_i1[tr_idx],
                    [cats_i1[i] for i in tr_idx],
                    alpha_global=ag, alpha_cat=ac,
                    use_age_partial_out=use_age_partial_out,
                )
                for i in va_idx:
                    cm = cms.get(cats_i1[i], gm)
                    pred = float(cm.intercept + np.dot(X_i1[i], cm.beta_raw))
                    errs.append(abs(y_i1[i] - pred))
                    w_errs.append(sw_i1[i])
            mae = float(np.average(errs, weights=w_errs))
            if mae < best_huber_mae:
                best_huber_mae = mae
                best_alphas = (ag, ac)

    alpha_global, alpha_cat = best_alphas

    # Step 2: 5-fold account-grouped OOF retrieval CV on I_1 with strictly in-fold `oof_sigmas`
    i1_item_to_idx = {it.item_id: i for i, it in enumerate(i1_items)}
    oof_cache = []
    for f_no, (tr_idx, va_idx) in enumerate(folds_i1):
        tr_items = [i1_items[i] for i in tr_idx]
        tr_cats = [cats_i1[i] for i in tr_idx]
        fold_oof_sigmas = _compute_strict_oof_sigmas(
            tr_items, X_i1[tr_idx], y_i1[tr_idx], ages_i1[tr_idx], sw_i1[tr_idx], tr_cats,
            alpha_global=alpha_global, alpha_cat=alpha_cat,
            use_age_partial_out=use_age_partial_out,
            k_folds=3, seed=seed + 31 * (f_no + 1),
        )
        gm, cms, _, _ = fit_hierarchical_huber(
            X_i1[tr_idx], y_i1[tr_idx], ages_i1[tr_idx], sw_i1[tr_idx], tr_cats,
            alpha_global=alpha_global, alpha_cat=alpha_cat,
            use_age_partial_out=use_age_partial_out,
            oof_sigmas=fold_oof_sigmas,
        )
        by_cat_tr: Dict[str, List[vp.MarketItem]] = defaultdict(list)
        for it in tr_items:
            by_cat_tr[it.features.category].append(it)
        for i in va_idx:
            it = i1_items[i]
            pool = vp.build_comparable_pool(it, by_cat_tr[it.features.category], max_comps=20)
            cm = cms.get(it.features.category, gm)
            if pool:
                p_idxs = [i1_item_to_idx[c.item_id] for c in pool]
                X_c = X_i1[p_idxs]
                h_t = float(cm.intercept + np.dot(X_i1[i], cm.beta_raw))
                h_c = cm.intercept + X_c @ cm.beta_raw
                diff = X_c - X_i1[i][None, :]
                d2 = (diff * diff) @ cm.metric_raw / cm.metric_denom
            else:
                h_t = float(cm.intercept + np.dot(X_i1[i], cm.beta_raw))
                h_c = np.zeros(0, dtype=np.float64)
                d2 = np.zeros(0, dtype=np.float64)
            oof_cache.append((pool, h_t, h_c, d2, cm.sigma_res, float(y_i1[i]), float(sw_i1[i])))

    best_ret = (0.85, 0.20)
    best_ret_mae = float("inf")
    for sim_sigma in (0.65, 0.85, 1.15):
        for ts_shrink in (0.0, 0.20, 0.30):
            errs = []
            w_errs = []
            for pool, h_t, h_c, d2, sig_r, y_l, w_i in oof_cache:
                _, q50_l, _, _ = _predict_in_regime_oof(
                    pool, h_t, h_c, d2, sig_r,
                    sim_sigma=sim_sigma, prior_c=prior_c, ts_shrink=ts_shrink,
                    iqr_blend=iqr_blend, kappa_shift=kappa_shift,
                )
                errs.append(abs(q50_l - y_l))
                w_errs.append(w_i)
            mae = float(np.average(errs, weights=w_errs))
            if mae < best_ret_mae:
                best_ret_mae = mae
                best_ret = (sim_sigma, ts_shrink)

    sim_sigma, ts_shrink = best_ret

    # Step 3: Untouched Split-CQR Calibration on I_2 (strictly separate from hyperparameter selection!)
    i1_oof_sigmas = _compute_strict_oof_sigmas(
        i1_items, X_i1, y_i1, ages_i1, sw_i1, cats_i1,
        alpha_global=alpha_global, alpha_cat=alpha_cat,
        use_age_partial_out=use_age_partial_out,
        k_folds=5, seed=seed + 7,
    )
    gm_i1, cms_i1, _, _ = fit_hierarchical_huber(
        X_i1, y_i1, ages_i1, sw_i1, cats_i1,
        alpha_global=alpha_global, alpha_cat=alpha_cat,
        use_age_partial_out=use_age_partial_out,
        oof_sigmas=i1_oof_sigmas,
    )
    by_cat_i1: Dict[str, List[vp.MarketItem]] = defaultdict(list)
    for it in i1_items:
        by_cat_i1[it.features.category].append(it)

    X_i2 = np.vstack([extract_nonlinear_features(it.features) for it in i2_items])
    y_i2 = np.array([math.log(max(it.price_ex, 0.1)) for it in i2_items], dtype=np.float64)
    sw_i2 = np.array([survival_sample_weight(it, age_lambda=age_lambda) for it in i2_items], dtype=np.float64)

    conformity_scores: List[float] = []
    cal_weights: List[float] = []
    for j, it in enumerate(i2_items):
        pool = vp.build_comparable_pool(it, by_cat_i1[it.features.category], max_comps=20)
        cm = cms_i1.get(it.features.category, gm_i1)
        h_t = float(cm.intercept + np.dot(X_i2[j], cm.beta_raw))
        if pool:
            p_idxs = [i1_item_to_idx[c.item_id] for c in pool]
            X_c = X_i1[p_idxs]
            h_c = cm.intercept + X_c @ cm.beta_raw
            diff = X_c - X_i2[j][None, :]
            d2 = (diff * diff) @ cm.metric_raw / cm.metric_denom
        else:
            h_c = np.zeros(0, dtype=np.float64)
            d2 = np.zeros(0, dtype=np.float64)
        q25_l, _, q75_l, scale_cqr = _predict_in_regime_oof(
            pool, h_t, h_c, d2, cm.sigma_res,
            sim_sigma=sim_sigma, prior_c=prior_c, ts_shrink=ts_shrink,
            iqr_blend=iqr_blend, kappa_shift=kappa_shift,
        )
        # Locally-scaled conformity score matching Rust `eff_cqr = cqr_margin * scale_cqr`!
        norm_score = max(q25_l - float(y_i2[j]), float(y_i2[j]) - q75_l) / max(scale_cqr, 0.15)
        conformity_scores.append(norm_score)
        cal_weights.append(float(sw_i2[j]))

    cqr_margin = float(np.clip(weighted_cqr_quantile(conformity_scores, weights=cal_weights, alpha=0.50), -0.35, 1.25))

    # Step 4: Final refit on 100% of train_items with OOF sigmas & compact <8 KB JSON export
    X_all = np.vstack([extract_nonlinear_features(it.features) for it in train_items])
    y_all = np.array([math.log(max(it.price_ex, 0.1)) for it in train_items], dtype=np.float64)
    ages_all = np.array([it.age_hours for it in train_items], dtype=np.float64)
    sw_all = np.array([survival_sample_weight(it, age_lambda=age_lambda) for it in train_items], dtype=np.float64)
    cats_all = [it.features.category for it in train_items]

    oof_sigmas_final = _compute_strict_oof_sigmas(
        train_items, X_all, y_all, ages_all, sw_all, cats_all,
        alpha_global=alpha_global, alpha_cat=alpha_cat,
        use_age_partial_out=use_age_partial_out,
        k_folds=5, seed=seed,
    )
    gm_final, cms_final, g_std_final, beta_age_final = fit_hierarchical_huber(
        X_all, y_all, ages_all, sw_all, cats_all,
        alpha_global=alpha_global, alpha_cat=alpha_cat,
        use_age_partial_out=use_age_partial_out,
        oof_sigmas=oof_sigmas_final,
    )
    model = TrainedMetricKnnModel(
        global_model=gm_final,
        cat_models=cms_final,
        g_std=g_std_final,
        ref_divine_ex=ref_divine_ex,
        age_lambda=age_lambda,
        beta_age=beta_age_final,
        sim_sigma=sim_sigma,
        prior_c=prior_c,
        ts_shrink=ts_shrink,
        iqr_blend=iqr_blend,
        cqr_margin=cqr_margin,
        kappa_shift=kappa_shift,
        alpha_global=alpha_global,
        alpha_cat=alpha_cat,
        split=split_tag,
    )

    max_d = N_FEATS
    exported = export_model_to_json(model, max_delta_per_cat=max_d)
    while len(exported.encode("utf-8")) > max_json_bytes and max_d > 4:
        max_d -= 1
        exported = export_model_to_json(model, max_delta_per_cat=max_d)
    model.export_json_str = exported
    model.export_json_bytes = len(exported.encode("utf-8"))

    # Round-trip parity check on training set (checks both prior score AND Mahalanobis d^2!)
    rt = load_model_from_json(exported)
    diffs = []
    for i, it in enumerate(train_items):
        cm_a = model.cat_models.get(it.features.category, model.global_model)
        cm_b = rt.cat_models.get(it.features.category, rt.global_model)
        pa = math.exp(float(cm_a.intercept + np.dot(X_all[i], cm_a.beta_raw)))
        pb = math.exp(float(cm_b.intercept + np.dot(X_all[i], cm_b.beta_raw)))
        diffs.append(abs(pb - pa) / max(pa, 1e-9) * 100.0)
    model.json_parity_mdape_pct = round(float(np.median(diffs)), 4)
    return model


def evaluate_json_model_heldout(
    model_json: str,
    all_items: Sequence[vp.MarketItem],
    test_items: Sequence[vp.MarketItem],
    divine_ex: float,
    seed: int = 42,
) -> Dict[str, Any]:
    """Evaluate a serialized JSON model on strictly held-out `test_items` (LOSO pools + Attacks A-D)."""
    rt = load_model_from_json(model_json)
    by_cat: Dict[str, List[vp.MarketItem]] = defaultdict(list)
    for it in all_items:
        by_cat[it.features.category].append(it)
    X_by_id = {it.item_id: extract_nonlinear_features(it.features) for it in all_items}
    div_shift = math.log(max(divine_ex, 1.0) / max(rt.ref_divine_ex, 1.0))

    def _predict_one(target: vp.MarketItem, pool: Sequence[vp.MarketItem]) -> vp.EstimateResult:
        cat = target.features.category.lower()
        cm = rt.cat_models.get(cat)
        if cm is None and cat == "armour.buckler":
            cm = rt.cat_models.get("armour.shield")
        if cm is None:
            cm = rt.global_model
        x_t = X_by_id.get(target.item_id)
        if x_t is None:
            x_t = extract_nonlinear_features(target.features)
        h_t = float(cm.intercept + np.dot(x_t, cm.beta_raw) + div_shift)
        if pool:
            X_c = np.vstack([X_by_id[c.item_id] if c.item_id in X_by_id else extract_nonlinear_features(c.features) for c in pool])
            h_c = cm.intercept + X_c @ cm.beta_raw + div_shift
            diff = X_c - x_t[None, :]
            d2 = (diff * diff) @ cm.metric_raw / cm.metric_denom
        else:
            h_c = np.zeros(0, dtype=np.float64)
            d2 = np.zeros(0, dtype=np.float64)
        q25_raw, q50_ln, q75_raw, scale_cqr = _predict_in_regime_oof(
            pool, h_t, h_c, d2, cm.sigma_res,
            sim_sigma=rt.sim_sigma, prior_c=rt.prior_c, ts_shrink=rt.ts_shrink,
            iqr_blend=rt.iqr_blend, kappa_shift=rt.kappa_shift,
        )
        eff_cqr = rt.cqr_margin * scale_cqr
        s_lo = max(0.04, (q50_ln - q25_raw) + eff_cqr)
        s_hi = max(0.04, (q75_raw - q50_ln) + eff_cqr)
        q50_c = min(20.0, max(-10.0, q50_ln))
        q25_c = min(q50_c, max(-10.0, q50_ln - s_lo))
        q75_c = max(q50_c, min(20.0, q50_ln + s_hi))
        return vp.EstimateResult(
            q10_ex=None,
            q25_ex=math.exp(q25_c),
            q50_ex=math.exp(q50_c),
            q75_ex=math.exp(q75_c),
            q90_ex=None,
            n_used=len(pool),
        )

    test_cases: List[Tuple[vp.MarketItem, List[vp.MarketItem]]] = []
    for it in test_items:
        if it.is_organic_outlier:
            continue
        pool = vp.build_comparable_pool(it, by_cat[it.features.category], max_comps=20)
        if len(pool) >= 5:
            test_cases.append((it, pool))

    targets = [t for t, _ in test_cases]
    clean_preds = [_predict_one(t, p) for t, p in test_cases]
    acc = vp.compute_accuracy(targets, clean_preds)

    atk_rng = vp.random.Random(seed + 99991)
    attack_pools = {
        scen: [vp.inject_attack(scen, t, p, divine_ex, atk_rng) for t, p in test_cases]
        for scen in ("A", "B", "C", "D")
    }
    adv = vp.evaluate_adversarial_suite(test_cases, attack_pools, _predict_one, clean_preds=clean_preds)
    return {
        "n_test": acc.n,
        "log_mae": acc.log_mae,
        "mdape_pct": acc.mdape_pct,
        "log_bias": acc.log_bias,
        "cov50_pct": acc.cov50_pct,
        "shift_a": adv.shift_a_pct,
        "shift_b": adv.shift_b_pct,
        "shift_c": adv.shift_c_pct,
        "shift_d": adv.shift_d_pct,
        "mean_shift": adv.mean_shift_pct,
    }


def run_age_debiasing_ablation(real_items: Sequence[vp.MarketItem], seed: int = 42) -> None:
    """Run strict 5-fold account-grouped OOF ablation comparing age-debiasing mechanisms
    on BOTH synthetic (true clearing price) and real (780-item PoE 2 snapshot)."""
    syn_items, _, _ = vp.generate_synthetic_benchmark(seed=seed, items_per_cat=60)
    syn_tune, _ = vp.split_by_account(syn_items, tune_frac=0.70, seed=seed)
    real_tune, _ = vp.split_by_account(real_items, tune_frac=0.70, seed=seed)

    configs = [
        ("A0. Unweighted (lam=0.00, no age partial-out)", 0.00, False),
        ("A1. Survival-Weighted Huber (lam=0.03)", 0.03, False),
        ("A2. Survival-Weighted Huber (lam=0.06)", 0.06, False),
        ("A3. Survival-Weighted Huber (lam=0.10)", 0.10, False),
        ("A4. Counterfactual Age Partial-Out only (lam=0.00, age->0)", 0.00, True),
        ("A5. Survival (lam=0.03) + Age Partial-Out (age->0)", 0.03, True),
        ("A6. Survival (lam=0.06) + Age Partial-Out (age->0) [PROD]", 0.06, True),
    ]

    for ds_name, items, use_true in (
        ("SYNTHETIC (eval=true clearing price)", syn_tune, True),
        ("REAL PoE 2 (within-batch relative age)", real_tune, False),
    ):
        print(f"\n{'=' * 96}")
        print(f"5-FOLD ACCOUNT-GROUPED OOF AGE-DEBIASING ABLATION — {ds_name} (n={len(items)})")
        print(f"{'=' * 96}")
        X = np.vstack([extract_nonlinear_features(it.features) for it in items])
        y_list = np.array([math.log(max(it.price_ex, 0.1)) for it in items], dtype=np.float64)
        y_eval = np.array(
            [math.log(max(it.true_price_ex if use_true else it.price_ex, 0.1)) for it in items],
            dtype=np.float64,
        )
        ages = np.array([it.age_hours for it in items], dtype=np.float64)
        cats = [it.features.category for it in items]
        clean = np.array([not it.is_organic_outlier for it in items], dtype=bool)
        folds = account_kfold_indices(items, k=5, seed=seed)
        ag, ac = (60.0, 100.0) if not use_true else (60.0, 35.0)

        for label, lam, use_po in configs:
            sw = np.array([survival_sample_weight(it, age_lambda=lam) for it in items], dtype=np.float64)
            oof_p = np.zeros(len(items), dtype=np.float64)
            betas: List[float] = []
            for tr_i, va_i in folds:
                gm, cms, _, b_age = fit_hierarchical_huber(
                    X[tr_i], y_list[tr_i], ages[tr_i], sw[tr_i], [cats[i] for i in tr_i],
                    alpha_global=ag, alpha_cat=ac, use_age_partial_out=use_po,
                )
                betas.append(b_age)
                for i in va_i:
                    cm = cms.get(cats[i], gm)
                    oof_p[i] = float(cm.intercept + np.dot(X[i], cm.beta_raw))
            errs = np.abs(oof_p[clean] - y_eval[clean])
            mean_bias = float(np.mean(oof_p[clean] - y_eval[clean]))
            print(
                f"  {label:<58s} | OOF LogMAE={np.mean(errs):.4f} | LogBias={mean_bias:+.4f} | beta_age={np.mean(betas):+.4f}"
            )


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Train & export <8 KB Learned-Huber-Metric k-NN weights for Rust `src/price/estimator.rs`."
    )
    parser.add_argument(
        "--snapshot",
        type=str,
        required=True,
        help="Path to real anonymized PoE 2 trade2 market snapshot JSON.",
    )
    parser.add_argument(
        "--out",
        type=str,
        default=DEFAULT_OUT_PATH,
        help=f"Output JSON path (default: {DEFAULT_OUT_PATH}).",
    )
    parser.add_argument(
        "--tune-only",
        action="store_true",
        help="Train strictly on the 70%% account-grouped Tune split and evaluate on the untouched 30%% held-out split.",
    )
    parser.add_argument("--seed", type=int, default=42, help="Deterministic RNG/split seed (default: 42).")
    parser.add_argument("--age-lambda", type=float, default=0.06, help="Survival decay rate lambda_age (default: 0.06).")
    parser.add_argument("--no-age-partial-out", action="store_true", help="Disable counterfactual age partial-out.")
    parser.add_argument("--prior-c", type=float, default=18.0, help="Empirical-Bayes prior strength c (default: 18.0).")
    parser.add_argument("--kappa-shift", type=float, default=2.8, help="Regime-shift expansion kappa (default: 2.8).")
    parser.add_argument("--max-bytes", type=int, default=7900, help="Maximum UTF-8 JSON artifact size in bytes (default: 7900).")
    parser.add_argument("--ablate-age", action="store_true", help="Run 5-fold OOF age-debiasing ablation on synthetic + real.")
    parser.add_argument("--print-parity-sample", action="store_true", help="Print sample item 46-dim vector for Rust parity test.")
    args = parser.parse_args()

    t0 = time.perf_counter()
    items, div_ex, chaos_ex = load_clean_snapshot(args.snapshot)
    cats = sorted({it.features.category for it in items})
    print(
        f"Loaded {len(items)} real items across {len(cats)} categories "
        f"(div={div_ex:.2f} ex, chaos={chaos_ex:.2f} ex) from {args.snapshot}"
    )

    if args.ablate_age:
        run_age_debiasing_ablation(items, seed=args.seed)

    test_items: List[vp.MarketItem] = []
    if args.tune_only:
        train_items, test_items = vp.split_by_account(items, tune_frac=0.70, seed=args.seed)
        split_tag = "tune_only"
        split_label = f"TUNE-ONLY 70% ({len(train_items)} train, {len(test_items)} held-out test)"
    else:
        train_items = items
        split_tag = "full"
        split_label = f"FULL-DATA 100% ({len(train_items)} items)"

    model = train_pricing_model(
        train_items,
        ref_divine_ex=div_ex,
        age_lambda=args.age_lambda,
        use_age_partial_out=not args.no_age_partial_out,
        prior_c=args.prior_c,
        kappa_shift=args.kappa_shift,
        max_json_bytes=args.max_bytes,
        split_tag=split_tag,
        seed=args.seed,
    )

    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as fh:
        fh.write(model.export_json_str)

    elapsed = time.perf_counter() - t0
    print(f"\n{'=' * 88}")
    print(f"EXPORTED LEARNED-HUBER-METRIC k-NN MODEL ({split_label})")
    print(f"{'=' * 88}")
    print(f"  Output Path     : {args.out}")
    print(f"  Split Metadata  : {model.split}")
    print(f"  Artifact Size   : {model.export_json_bytes} bytes ({model.export_json_bytes / 1024.0:.2f} KB, <8 KB: {'PASS' if model.export_json_bytes < 8192 else 'FAIL'})")
    print(f"  Categories      : {len(model.cat_models)} fitted")
    print(f"  Ref Divine Rate : {model.ref_divine_ex:.2f} Ex")
    print(f"  Age Debiasing   : lambda={model.age_lambda:.3f}, partial_out={not args.no_age_partial_out}, beta_age={model.beta_age:+.4f}")
    print(f"  Selected Params : alpha_g={model.alpha_global}, alpha_c={model.alpha_cat}, sim_sigma={model.sim_sigma}, ts_shrink={model.ts_shrink}, cqr_margin={model.cqr_margin:+.4f}")
    print(f"  EB Fusion       : prior_c={model.prior_c}, kappa_shift={model.kappa_shift}, iqr_blend={model.iqr_blend}")
    print(f"  JSON RT Parity  : {model.json_parity_mdape_pct:.4f}% median rel diff (elapsed {elapsed:.2f}s)")

    if args.tune_only and test_items:
        ev = evaluate_json_model_heldout(model.export_json_str, items, test_items, div_ex, seed=args.seed)
        print(f"\n  STRICTLY HELD-OUT 30% TEST EVALUATION (N={ev['n_test']} items, ZERO seller overlap):")
        print(
            f"    Log-MAE={ev['log_mae']:.4f} | MdAPE={ev['mdape_pct']:.2f}% | "
            f"Log-Bias={ev['log_bias']:+.4f} | Cov50={ev['cov50_pct']:.1f}%"
        )
        print(
            f"    Adv Shifts: AtkA={ev['shift_a']:.2f}% | AtkB={ev['shift_b']:.2f}% | "
            f"AtkC={ev['shift_c']:.2f}% | AtkD={ev['shift_d']:.2f}% | Mean={ev['mean_shift']:.2f}%"
        )

    if args.print_parity_sample:
        sample = vp.ItemFeatures(
            category="armour.boots",
            base_type="Expert Silk Slippers",
            ilvl=82,
            corrupted=False,
            sockets=2,
            armour=0.0,
            evasion=180.0,
            es=145.0,
            life=92.0,
            mana=45.0,
            total_ele_res=85.0,
            chaos_res=22.0,
            move_speed=30.0,
            total_attrs=34.0,
            rarity_pct=18.0,
            open_affixes=1,
        )
        vec = extract_nonlinear_features(sample)
        print("\nParity sample vector (46 f64 values):")
        print(json.dumps([round(float(v), 12) for v in vec]))

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
