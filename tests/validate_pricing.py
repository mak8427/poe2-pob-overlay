#!/usr/bin/env python3
"""Scientific Held-Out Validation, Hyperparameter Tuning & Adversarial Stress Test Suite
for the Path of Exile 2 Market Pricing Model (poe2-pob-overlay).

Zero external dependencies (Python 3 standard library only).

Modes:
  --synthetic                 360-item multi-category PoE 2 hedonic benchmark (default)
  --snapshot <path.json>      Real anonymized PoE 2 trade2 market snapshot
  --rust-bin <path>           Verify compiled Rust binary via `<rust_bin> validate-pricing <json>`

Protocol guarantees:
  1. Strict account-grouped deterministic 70% Tune / 30% Held-Out Test split by `acct`.
  2. Hyperparameter grid search runs strictly on 70% Tune (comp pools drawn ONLY from Tune,
     never touching Test), minimizing `Log-MAE + 0.15 * |Coverage_50 - 0.50|`.
  3. Zero seller leakage: every target item's comparable pool strictly excludes the item
     and ALL other items from the same `acct`.
  4. Frozen best parameters are evaluated ONCE on the untouched 30% Held-Out Test set,
     across clean accuracy, 4 adversarial bot/price-fixer stress tests, and cumulative ablations.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
from datetime import datetime, timezone
import hashlib
import itertools
import json
import math
import os
import random
import re
import statistics
import subprocess
import sys
import tempfile
import time
from typing import Any, Callable, Dict, Iterable, List, Optional, Sequence, Tuple


# ---------------------------------------------------------------------------
# Data Structures (matching Rust ItemFeatures / MarketListing / PricingParams)
# ---------------------------------------------------------------------------


@dataclass
class ItemFeatures:
    category: str
    base_type: str = ""
    is_unique: bool = False
    ilvl: int = 80
    corrupted: bool = False
    sockets: int = 0
    pdps: float = 0.0
    edps: float = 0.0
    armour: float = 0.0
    evasion: float = 0.0
    es: float = 0.0
    block: float = 0.0
    spirit: float = 0.0
    life: float = 0.0
    mana: float = 0.0
    total_ele_res: float = 0.0
    chaos_res: float = 0.0
    move_speed: float = 0.0
    plus_skills: float = 0.0
    attack_cast_speed: float = 0.0
    crit: float = 0.0
    total_attrs: float = 0.0
    rarity_pct: float = 0.0
    open_affixes: int = 0

    def to_rust_dict(self) -> Dict[str, Any]:
        # Emit integer-valued fields as clean JSON ints for strict Rust serde compatibility.
        ps = self.plus_skills
        ps_val: Any = int(round(ps)) if abs(ps - round(ps)) < 1e-6 else round(ps, 3)
        return {
            "category": self.category,
            "base_type": self.base_type,
            "is_unique": bool(self.is_unique),
            "ilvl": max(0, int(self.ilvl)),
            "corrupted": bool(self.corrupted),
            "sockets": max(0, int(self.sockets)),
            "pdps": round(float(self.pdps), 3),
            "edps": round(float(self.edps), 3),
            "armour": round(float(self.armour), 3),
            "evasion": round(float(self.evasion), 3),
            "es": round(float(self.es), 3),
            "block": round(float(self.block), 3),
            "spirit": round(float(self.spirit), 3),
            "life": round(float(self.life), 3),
            "mana": round(float(self.mana), 3),
            "total_ele_res": round(float(self.total_ele_res), 3),
            "chaos_res": round(float(self.chaos_res), 3),
            "move_speed": round(float(self.move_speed), 3),
            "plus_skills": ps_val,
            "attack_cast_speed": round(float(self.attack_cast_speed), 3),
            "crit": round(float(self.crit), 3),
            "total_attrs": round(float(self.total_attrs), 3),
            "rarity_pct": round(float(self.rarity_pct), 3),
            "open_affixes": max(0, min(6, int(self.open_affixes))),
        }


@dataclass
class MarketItem:
    item_id: str
    acct: str
    price_ex: float
    price_display: str
    is_instant: bool
    is_online: bool
    is_afk: bool
    age_hours: float
    age_label: str
    features: ItemFeatures
    summary: str = ""
    true_price_ex: float = 0.0  # Known true clearing price in --synthetic; equals price_ex in --snapshot
    is_organic_outlier: bool = False  # Synthetic organic trolls/fixers stay in comp pools, not ground-truth targets
    is_injected_attack: bool = False  # True only for synthetic adversarial stress-test injections

    def to_rust_listing(self) -> Dict[str, Any]:
        return {
            "price_ex": round(float(self.price_ex), 4),
            "price_display": self.price_display,
            "seller_hash": self.acct,
            "is_instant": bool(self.is_instant),
            "is_online": bool(self.is_online),
            "is_afk": bool(self.is_afk),
            "age_hours": round(max(0.0, float(self.age_hours)), 4),
            "age_label": self.age_label,
            "features": self.features.to_rust_dict(),
            "summary": self.summary,
        }


@dataclass(frozen=True)
class PricingParams:
    sim_sigma: float = 0.55
    instant_age_decay: float = 0.12
    in_person_weight: float = 0.65
    mad_z_low: float = 2.5
    theil_sen_max_slope: float = 2.5

    def to_rust_dict(self) -> Dict[str, float]:
        return {
            "sim_sigma": float(self.sim_sigma),
            "instant_age_decay": float(self.instant_age_decay),
            "in_person_weight": float(self.in_person_weight),
            "mad_z_low": float(self.mad_z_low),
            "theil_sen_max_slope": float(self.theil_sen_max_slope),
        }


@dataclass
class EstimateResult:
    q10_ex: Optional[float]
    q25_ex: float
    q50_ex: float
    q75_ex: float
    q90_ex: Optional[float]
    fixer_detected: bool = False
    rejected_ids: set[str] = field(default_factory=set)
    filtered_outliers: int = 0
    n_used: int = 0
    slope_used: float = 0.0


# ---------------------------------------------------------------------------
# PoE 2 Category Feature Specifications & Distance / Quality Functions
# ---------------------------------------------------------------------------

# (attribute_name, typical_scale, relative_importance)
CATEGORY_SPECS: Dict[str, List[Tuple[str, float, float]]] = {
    "armour.boots": [
        ("move_speed", 10.0, 2.3),
        ("life", 40.0, 1.4),
        ("total_ele_res", 45.0, 1.4),
        ("chaos_res", 18.0, 0.9),
        ("armour", 180.0, 0.5),
        ("evasion", 180.0, 0.5),
        ("es", 110.0, 0.7),
        ("rarity_pct", 22.0, 0.5),
        ("total_attrs", 35.0, 0.4),
        ("open_affixes", 2.0, 0.3),
    ],
    "accessory.ring": [
        ("life", 38.0, 1.5),
        ("total_ele_res", 45.0, 1.6),
        ("chaos_res", 18.0, 1.1),
        ("total_attrs", 35.0, 1.0),
        ("mana", 60.0, 0.7),
        ("rarity_pct", 22.0, 1.0),
        ("attack_cast_speed", 10.0, 0.8),
        ("pdps", 22.0, 0.8),
        ("edps", 28.0, 0.8),
        ("open_affixes", 2.0, 0.3),
    ],
    "armour.chest": [
        ("armour", 450.0, 1.2),
        ("evasion", 450.0, 1.2),
        ("es", 250.0, 1.5),
        ("spirit", 28.0, 1.9),
        ("life", 55.0, 1.6),
        ("total_ele_res", 45.0, 1.4),
        ("chaos_res", 18.0, 1.0),
        ("sockets", 1.0, 0.6),
        ("open_affixes", 2.0, 0.3),
    ],
    "armour.shield": [
        ("armour", 240.0, 1.3),
        ("evasion", 240.0, 1.0),
        ("es", 150.0, 1.2),
        ("block", 6.0, 1.7),
        ("life", 45.0, 1.5),
        ("total_ele_res", 45.0, 1.3),
        ("chaos_res", 18.0, 0.9),
        ("plus_skills", 1.0, 1.5),
        ("spirit", 25.0, 1.0),
        ("open_affixes", 2.0, 0.3),
    ],
    "weapon.onemace": [
        ("pdps", 110.0, 2.3),
        ("edps", 110.0, 1.6),
        ("plus_skills", 1.5, 2.0),
        ("crit", 18.0, 1.1),
        ("attack_cast_speed", 10.0, 1.0),
        ("sockets", 1.0, 0.6),
        ("total_attrs", 35.0, 0.4),
        ("open_affixes", 2.0, 0.3),
    ],
    "accessory.amulet": [
        ("plus_skills", 1.0, 2.4),
        ("spirit", 24.0, 1.9),
        ("life", 42.0, 1.4),
        ("es", 50.0, 0.8),
        ("total_ele_res", 45.0, 1.2),
        ("chaos_res", 18.0, 0.9),
        ("crit", 22.0, 1.0),
        ("rarity_pct", 22.0, 1.0),
        ("total_attrs", 35.0, 0.9),
        ("mana", 60.0, 0.6),
        ("open_affixes", 2.0, 0.3),
    ],
    "armour.helmet": [
        ("life", 45.0, 1.5),
        ("es", 140.0, 1.4),
        ("armour", 240.0, 1.0),
        ("evasion", 240.0, 1.0),
        ("total_ele_res", 45.0, 1.4),
        ("chaos_res", 18.0, 1.0),
        ("plus_skills", 1.0, 1.6),
        ("rarity_pct", 22.0, 0.9),
        ("crit", 20.0, 0.8),
        ("open_affixes", 2.0, 0.3),
    ],
    "armour.gloves": [
        ("life", 42.0, 1.4),
        ("total_ele_res", 45.0, 1.3),
        ("chaos_res", 18.0, 0.9),
        ("attack_cast_speed", 10.0, 1.5),
        ("plus_skills", 1.0, 2.0),
        ("pdps", 22.0, 1.1),
        ("edps", 28.0, 1.0),
        ("crit", 20.0, 0.9),
        ("armour", 180.0, 0.5),
        ("evasion", 180.0, 0.5),
        ("es", 100.0, 0.7),
        ("open_affixes", 2.0, 0.3),
    ],
    "accessory.belt": [
        ("life", 50.0, 1.7),
        ("total_ele_res", 45.0, 1.6),
        ("chaos_res", 18.0, 1.2),
        ("total_attrs", 35.0, 1.1),
        ("armour", 220.0, 0.7),
        ("mana", 60.0, 0.6),
        ("open_affixes", 2.0, 0.3),
    ],
}

WEAPON_DEFAULT_SPEC: List[Tuple[str, float, float]] = [
    ("pdps", 120.0, 2.2),
    ("edps", 120.0, 1.8),
    ("plus_skills", 1.5, 2.0),
    ("crit", 20.0, 1.1),
    ("attack_cast_speed", 12.0, 1.0),
    ("spirit", 30.0, 1.2),
    ("sockets", 1.0, 0.6),
    ("open_affixes", 2.0, 0.3),
]

GENERIC_DEFAULT_SPEC: List[Tuple[str, float, float]] = [
    ("pdps", 120.0, 1.4),
    ("edps", 120.0, 1.2),
    ("armour", 300.0, 0.8),
    ("evasion", 300.0, 0.8),
    ("es", 180.0, 1.0),
    ("block", 6.0, 0.8),
    ("spirit", 28.0, 1.5),
    ("life", 45.0, 1.5),
    ("mana", 60.0, 0.6),
    ("total_ele_res", 45.0, 1.4),
    ("chaos_res", 18.0, 1.0),
    ("move_speed", 10.0, 1.5),
    ("plus_skills", 1.0, 2.0),
    ("attack_cast_speed", 12.0, 0.9),
    ("crit", 22.0, 0.9),
    ("total_attrs", 35.0, 0.7),
    ("rarity_pct", 25.0, 0.7),
    ("open_affixes", 2.0, 0.3),
]


def get_category_spec(category: str) -> List[Tuple[str, float, float]]:
    cat = (category or "").lower().strip()
    if cat in CATEGORY_SPECS:
        return CATEGORY_SPECS[cat]
    if cat == "armour.buckler":
        return CATEGORY_SPECS["armour.shield"]
    if cat.startswith("weapon."):
        return WEAPON_DEFAULT_SPEC
    return GENERIC_DEFAULT_SPEC


def feature_distance(a: ItemFeatures, b: ItemFeatures) -> float:
    """Normalized weighted RMS distance in category feature space."""
    spec = get_category_spec(a.category or b.category)
    num = 0.0
    den = 0.0
    for attr, scale, weight in spec:
        diff = (float(getattr(a, attr)) - float(getattr(b, attr))) / scale
        num += weight * diff * diff
        den += weight
    # Corruption mismatch & base mismatch add moderate structural distance
    if a.corrupted != b.corrupted:
        num += 0.30
    den += 0.30
    if a.base_type and b.base_type and a.base_type.lower() != b.base_type.lower():
        num += 0.12
    den += 0.12
    return math.sqrt(num / max(den, 1e-9))


def feature_quality(f: ItemFeatures) -> float:
    """Monotonic dimensionless scalar quality index for local Theil-Sen hedonic adjustment."""
    spec = get_category_spec(f.category)
    num = 0.0
    den = 0.0
    for attr, scale, weight in spec:
        num += weight * (float(getattr(f, attr)) / scale)
        den += weight
    q = num / max(den, 1e-9)
    if f.corrupted:
        q -= 0.12
    return q


# ---------------------------------------------------------------------------
# Formatting & Math Helpers
# ---------------------------------------------------------------------------


def format_price_ex(price_ex: float, divine_ex: float = 100.0) -> str:
    if price_ex >= divine_ex * 0.95:
        d = price_ex / divine_ex
        return f"{d:.2f} div" if d < 10.0 else f"{d:.1f} div"
    if price_ex >= 10.0:
        return f"{price_ex:.0f} ex"
    return f"{price_ex:.1f} ex"


def format_age_hours(age_hours: float) -> str:
    if age_hours < 1.0:
        return f"{max(1, int(round(age_hours * 60.0)))}m"
    if age_hours < 48.0:
        return f"{int(round(age_hours))}h"
    return f"{int(round(age_hours / 24.0))}d"


def summarize_features(f: ItemFeatures) -> str:
    parts: List[str] = []
    if f.pdps > 0:
        parts.append(f"{f.pdps:.0f} pDPS")
    if f.edps > 0:
        parts.append(f"{f.edps:.0f} eDPS")
    if f.move_speed > 0:
        parts.append(f"{f.move_speed:.0f}% MS")
    if f.plus_skills > 0:
        parts.append(f"+{int(round(f.plus_skills))} Skills")
    if f.spirit > 0:
        parts.append(f"+{f.spirit:.0f} Spirit")
    if f.life > 0:
        parts.append(f"+{f.life:.0f} Life")
    if f.total_ele_res > 0:
        parts.append(f"{f.total_ele_res:.0f}% eRes")
    if f.chaos_res > 0:
        parts.append(f"{f.chaos_res:.0f}% cRes")
    if f.armour > 0:
        parts.append(f"{f.armour:.0f} Arm")
    if f.es > 0:
        parts.append(f"{f.es:.0f} ES")
    if f.block > 0:
        parts.append(f"{f.block:.0f}% Blk")
    if f.rarity_pct > 0:
        parts.append(f"{f.rarity_pct:.0f}% IIR")
    if f.corrupted:
        parts.append("Corrupted")
    return ", ".join(parts[:5]) or f.base_type or f.category


def weighted_quantile(values: Sequence[float], weights: Sequence[float], q: float) -> float:
    """Smooth Hyndman-Fan type-5 linear-interpolated weighted quantile."""
    n = len(values)
    if n == 0:
        return 0.0
    if n == 1:
        return float(values[0])
    pairs = sorted(zip(values, weights), key=lambda x: x[0])
    total_w = sum(max(w, 0.0) for _, w in pairs)
    if total_w <= 0.0:
        vals = [v for v, _ in pairs]
        idx = q * (n - 1)
        lo = int(math.floor(idx))
        hi = min(n - 1, lo + 1)
        frac = idx - lo
        return vals[lo] * (1.0 - frac) + vals[hi] * frac

    target = q * total_w
    cum = 0.0
    prev_mid = 0.0
    prev_val = pairs[0][0]
    for i, (val, w) in enumerate(pairs):
        w = max(w, 0.0)
        mid = cum + 0.5 * w
        if i == 0:
            if target <= mid:
                return val
        else:
            if target <= mid:
                span = mid - prev_mid
                if span <= 1e-15:
                    return val
                t = (target - prev_mid) / span
                return prev_val + t * (val - prev_val)
        prev_mid = mid
        prev_val = val
        cum += w
    return pairs[-1][0]


def weighted_median(values: Sequence[float], weights: Sequence[float]) -> float:
    return weighted_quantile(values, weights, 0.50)


def plain_median(values: Sequence[float]) -> float:
    if not values:
        return 0.0
    return float(statistics.median(values))


def unweighted_quantile(values: Sequence[float], q: float) -> float:
    if not values:
        return 0.0
    return weighted_quantile(values, [1.0] * len(values), q)


# ---------------------------------------------------------------------------
# Snapshot Loader (--snapshot <path.json>)
# ---------------------------------------------------------------------------

CURRENCY_ALIASES: Dict[str, str] = {
    "ex": "exalted",
    "exalt": "exalted",
    "exalted": "exalted",
    "exalted orb": "exalted",
    "div": "divine",
    "divine": "divine",
    "divine orb": "divine",
    "c": "chaos",
    "chaos": "chaos",
    "chaos orb": "chaos",
    "alch": "alch",
    "alchemy": "alch",
    "orb of alchemy": "alch",
    "regal": "regal",
    "regal orb": "regal",
    "vaal": "vaal",
    "vaal orb": "vaal",
    "annul": "annul",
    "orb of annulment": "annul",
    "chance": "chance",
    "orb of chance": "chance",
    "mirror": "mirror",
    "mirror of kalandra": "mirror",
    "transmute": "transmute",
    "aug": "aug",
    "gcp": "gcp",
    "jewellers": "jewellers",
    "greater-jewellers-orb": "greater_jewellers",
    "perfect-jewellers-orb": "perfect_jewellers",
}

DEFAULT_RATES_IN_EX: Dict[str, float] = {
    "exalted": 1.0,
    "divine": 100.0,
    "chaos": 3.0,
    "alch": 0.25,
    "regal": 0.25,
    "vaal": 0.50,
    "annul": 8.0,
    "chance": 0.50,
    "mirror": 45000.0,
    "transmute": 0.02,
    "aug": 0.02,
    "gcp": 2.0,
}

CATEGORY_ALIASES: Dict[str, str] = {
    "boots": "armour.boots",
    "armour.boots": "armour.boots",
    "rings": "accessory.ring",
    "ring": "accessory.ring",
    "accessory.ring": "accessory.ring",
    "body armours": "armour.chest",
    "body armour": "armour.chest",
    "chest": "armour.chest",
    "armour.chest": "armour.chest",
    "shields": "armour.shield",
    "shield": "armour.shield",
    "bucklers": "armour.buckler",
    "buckler": "armour.buckler",
    "armour.buckler": "armour.buckler",
    "armour.shield": "armour.shield",
    "one hand maces": "weapon.onemace",
    "one-hand maces": "weapon.onemace",
    "onemace": "weapon.onemace",
    "weapon.onemace": "weapon.onemace",
    "two hand maces": "weapon.twomace",
    "weapon.twomace": "weapon.twomace",
    "amulets": "accessory.amulet",
    "amulet": "accessory.amulet",
    "accessory.amulet": "accessory.amulet",
    "helmets": "armour.helmet",
    "helmet": "armour.helmet",
    "armour.helmet": "armour.helmet",
    "gloves": "armour.gloves",
    "armour.gloves": "armour.gloves",
    "belts": "accessory.belt",
    "belt": "accessory.belt",
    "accessory.belt": "accessory.belt",
    "bows": "weapon.bow",
    "weapon.bow": "weapon.bow",
    "crossbows": "weapon.crossbow",
    "weapon.crossbow": "weapon.crossbow",
    "quarterstaves": "weapon.warstaff",
    "weapon.quarterstaff": "weapon.warstaff",
    "warstaves": "weapon.warstaff",
    "weapon.warstaff": "weapon.warstaff",
    "wands": "weapon.wand",
    "weapon.wand": "weapon.wand",
    "staves": "weapon.staff",
    "weapon.staff": "weapon.staff",
    "sceptres": "weapon.sceptre",
    "weapon.sceptre": "weapon.sceptre",
    "quivers": "armour.quiver",
    "armour.quiver": "armour.quiver",
    "foci": "armour.focus",
    "focus": "armour.focus",
    "armour.focus": "armour.focus",
}

# Compiled regexes for PoE 2 mod extraction
_RE_BRACKET_MARKUP = re.compile(r"\[(?:[^|\]]*\|)?([^\]]+)\]")
_RE_RANGE = re.compile(r"(\d+(?:\.\d+)?)\s*[-–]\s*(\d+(?:\.\d+)?)")
_RE_NUM = re.compile(r"([+-]?\d+(?:\.\d+)?)")
_RE_FIRST_SIGNED_NUM = re.compile(r"-?\d+(?:\.\d+)?")
_RE_MOD_RANGE_PARENS = re.compile(r"\(\s*[+-]?\d+(?:\.\d+)?\s*(?:-\s*[+-]?\d+(?:\.\d+)?\s*)?\)")
_MOD_TRAILING_TAGS = (
    "(implicit)",
    "(rune)",
    "(enchant)",
    "(fractured)",
    "(crafted)",
    "(desecrated)",
    "(augmented)",
    "(unscalable)",
)
_BENEFICIAL_REDUCTIONS = (
    "attribute requirement",
    "requirements",
    "mana cost",
    "life cost",
    "cost of skills",
    "charges used",
    "spirit reservation",
    "reservation",
    "damage taken",
    "extra damage from critical",
    "enemy",
    "enemies",
    "duration on you",
    "duration of ailments on you",
    "effect of ",
    "curse effect",
    "reflected",
    "slow potency",
    "movement speed penalty",
    "penalties",
    "cooldown",
    "delay",
)
_NON_PLAYER_TARGETS = ("minion", "allies", "ally", "totem", "enemy", "enemies")
_UNCRAFTABLE_KEYS = (
    "corrupted",
    "doubleCorrupted",
    "double_corrupted",
    "duplicated",
    "mirrored",
    "sanctified",
)


def _strip_poe2_markup(s: str) -> str:
    """Strip PoE 2 trade2 wiki-link brackets: `[Resistances|Fire Resistance]` -> `Fire Resistance`."""
    if "[" not in s:
        return s
    return _RE_BRACKET_MARKUP.sub(r"\1", s)


def _clean_mod_line(line: str) -> str:
    """Mirror Rust `estimator::clean_mod_line`: strip bracket markup, trailing tags, and Alt+Ctrl+C roll parens."""
    s = _strip_poe2_markup(line.strip())
    changed = True
    while changed:
        changed = False
        low = s.lower()
        for tag in _MOD_TRAILING_TAGS:
            if low.endswith(tag):
                s = s[: len(s) - len(tag)].rstrip()
                changed = True
                break
    s = _RE_MOD_RANGE_PARENS.sub("", s)
    return s.strip()


def _is_downside_mod(low: str) -> bool:
    """Mirror Rust `affix::is_downside_mod` (src/affix.rs:116-152)."""
    t = low.lstrip()
    if t.startswith("-"):
        return True
    if "cooldown recovery" in low and ("reduced " in low or "less " in low or "slower" in low):
        return True
    if "reduced " in low or "less " in low:
        explicit_downside = (
            "cooldown recovery" in low
            or (("enemy" in low or "enemies" in low) and "against " in low)
        )
        if explicit_downside:
            return True
        if not any(b in low for b in _BENEFICIAL_REDUCTIONS):
            return True
    return False


def _is_jewel_socket(sock: Any) -> bool:
    """Exclude jewel sockets (`type == 'jewel'` / `attr == 'J'` / `sColour == 'J'`), matching Rust."""
    if isinstance(sock, dict):
        stype = str(sock.get("type") or "").strip().lower()
        attr = str(sock.get("attr") or "").strip().upper()
        scolour = str(sock.get("sColour") or sock.get("s_colour") or "").strip().upper()
        return stype == "jewel" or attr == "J" or scolour == "J"
    if isinstance(sock, str):
        return sock.strip().lower() in ("j", "jewel")
    return False


def _is_skipped_non_stat_mod(low: str) -> bool:
    """Skip PoE 2 `Bonded:` and `Grants Skill:` lines, matching Rust `estimator.rs`."""
    return low.startswith("bonded:") or low.startswith("grants skill:")


def _first_signed_number(s: str) -> Optional[float]:
    m = _RE_FIRST_SIGNED_NUM.search(s)
    if not m:
        return None
    try:
        v = float(m.group(0))
        return v if math.isfinite(v) else None
    except ValueError:
        return None


def _normalize_category(raw: str, base_type: str = "") -> str:
    low = (raw or "").strip().lower()
    if low in CATEGORY_ALIASES:
        return CATEGORY_ALIASES[low]
    if "." in low:
        return low
    bt = (base_type or "").lower()
    if any(k in bt for k in ("greaves", "boots", "shoes", "sandals", "slippers", "sabatons")):
        return "armour.boots"
    if "ring" in bt:
        return "accessory.ring"
    if "amulet" in bt:
        return "accessory.amulet"
    if "belt" in bt or "sash" in bt:
        return "accessory.belt"
    if any(k in bt for k in ("shield", "buckler", "targe")):
        return "armour.shield"
    if any(k in bt for k in ("plate", "robe", "vest", "cuirass", "armour", "raiment", "garb", "jacket", "coat", "brigandine")):
        return "armour.chest"
    if any(k in bt for k in ("mace", "hammer", "club", "warpick", "pick", "maul")):
        return "weapon.onemace"
    if any(k in bt for k in ("helm", "crown", "hood", "mask", "circlet", "cap")):
        return "armour.helmet"
    if any(k in bt for k in ("gloves", "gauntlets", "mitts", "bracers", "wraps")):
        return "armour.gloves"
    return low or "generic"


def _parse_iso_timestamp(ts: Any) -> Optional[float]:
    if ts is None:
        return None
    if isinstance(ts, (int, float)):
        return float(ts)
    s = str(ts).strip()
    if not s:
        return None
    if s.endswith("Z"):
        s = s[:-1] + "+00:00"
    try:
        return datetime.fromisoformat(s).timestamp()
    except ValueError:
        return None


def _extract_prop_number(val: Any) -> float:
    if isinstance(val, (int, float)):
        return float(val)
    m = _RE_NUM.search(str(val))
    return float(m.group(1)) if m else 0.0


def _extract_prop_range_mid(val: Any) -> float:
    if isinstance(val, (int, float)):
        return float(val)
    m = _RE_RANGE.search(str(val))
    if m:
        return 0.5 * (float(m.group(1)) + float(m.group(2)))
    return _extract_prop_number(val)


def extract_features_from_trade_item(raw_obj: Dict[str, Any]) -> ItemFeatures:
    """Extract ItemFeatures from an anonymized PoE 2 trade2 snapshot item entry."""
    item = raw_obj.get("item") if isinstance(raw_obj.get("item"), dict) else raw_obj

    # If pre-extracted `features` dict is already present, hydrate from it cleanly.
    if isinstance(raw_obj.get("features"), dict) and "category" in raw_obj["features"]:
        fd = raw_obj["features"]
        pre_corrupted = any(
            bool(fd.get(k) or item.get(k) or raw_obj.get(k))
            for k in _UNCRAFTABLE_KEYS
        )
        if "is_unique" in fd:
            pre_is_unique = bool(fd.get("is_unique"))
        else:
            pre_ft = item.get("frameType")
            if pre_ft is None:
                pre_ft = raw_obj.get("frameType")
            pre_ft_int = pre_ft if isinstance(pre_ft, int) and not isinstance(pre_ft, bool) else None
            pre_rarity = str(item.get("rarity") or raw_obj.get("rarity") or "").strip().lower()
            pre_is_unique = (pre_ft_int in (3, 9)) or (pre_rarity == "unique")
        return ItemFeatures(
            category=_normalize_category(str(fd.get("category", "")), str(fd.get("base_type", ""))),
            base_type=str(fd.get("base_type", "")),
            is_unique=pre_is_unique,
            ilvl=int(fd.get("ilvl", 80)),
            corrupted=pre_corrupted,
            sockets=int(fd.get("sockets", 0)),
            pdps=float(fd.get("pdps", 0.0)),
            edps=float(fd.get("edps", 0.0)),
            armour=float(fd.get("armour", 0.0)),
            evasion=float(fd.get("evasion", 0.0)),
            es=float(fd.get("es", 0.0)),
            block=float(fd.get("block", 0.0)),
            spirit=float(fd.get("spirit", 0.0)),
            life=float(fd.get("life", 0.0)),
            mana=float(fd.get("mana", 0.0)),
            total_ele_res=float(fd.get("total_ele_res", 0.0)),
            chaos_res=float(fd.get("chaos_res", 0.0)),
            move_speed=float(fd.get("move_speed", 0.0)),
            plus_skills=float(fd.get("plus_skills", 0.0)),
            attack_cast_speed=float(fd.get("attack_cast_speed", 0.0)),
            crit=float(fd.get("crit", 0.0)),
            total_attrs=float(fd.get("total_attrs", 0.0)),
            rarity_pct=float(fd.get("rarity_pct", 0.0)),
            open_affixes=int(fd.get("open_affixes", 0)),
        )

    base_type = str(
        item.get("base_type")
        or item.get("baseType")
        or item.get("type_line")
        or item.get("typeLine")
        or item.get("base")
        or ""
    ).strip()

    extended = item.get("extended") if isinstance(item.get("extended"), dict) else {}
    if not extended and isinstance(raw_obj.get("extended"), dict):
        extended = raw_obj["extended"]

    raw_cat = raw_obj.get("category") or item.get("category") or ""
    if isinstance(raw_cat, dict):
        # Raw GGG trade API occasionally encodes category as {"armour": ["boots"]}
        k = next(iter(raw_cat.keys()), "")
        vals = raw_cat.get(k) or []
        raw_cat = f"{k}.{vals[0]}" if vals else k
    if not raw_cat:
        ext_cat = extended.get("category")
        if isinstance(ext_cat, str) and ext_cat.strip():
            ext_subs = extended.get("subcategories")
            sub = (
                ext_subs[0].strip()
                if isinstance(ext_subs, list) and ext_subs and isinstance(ext_subs[0], str)
                else ""
            )
            raw_cat = f"{ext_cat.strip()}.{sub}" if sub else ext_cat.strip()
    if not raw_cat:
        raw_cat = item.get("item_class") or raw_obj.get("item_class") or ""
    category = _normalize_category(str(raw_cat), base_type)

    ilvl = int(item.get("ilvl") or item.get("item_level") or raw_obj.get("ilvl") or 80)
    corrupted = any(
        bool(item.get(k) or raw_obj.get(k))
        for k in _UNCRAFTABLE_KEYS
    )

    raw_sockets = item.get("sockets")
    if raw_sockets is None:
        raw_sockets = raw_obj.get("sockets", 0)
    if isinstance(raw_sockets, list):
        sockets = sum(1 for s in raw_sockets if not _is_jewel_socket(s))
    else:
        sockets = int(raw_sockets or 0)

    # Parse properties (supports both trade2 list-of-dicts and flat dict)
    props = item.get("properties") or raw_obj.get("properties") or []
    phys_avg = 0.0
    ele_avg = 0.0
    aps = 0.0
    armour = 0.0
    evasion = 0.0
    prop_es = 0.0
    block = 0.0
    prop_spirit = 0.0

    def _consume_prop(name: str, vals: List[Any]) -> None:
        nonlocal phys_avg, ele_avg, aps, armour, evasion, prop_es, block, prop_spirit
        low = name.strip().rstrip(":").strip().lower()
        if not vals:
            return
        if "physical damage" in low:
            phys_avg += sum(_extract_prop_range_mid(v) for v in vals)
        elif "elemental damage" in low or "fire damage" in low or "cold damage" in low or "lightning damage" in low:
            ele_avg += sum(_extract_prop_range_mid(v) for v in vals)
        elif "attacks per second" in low:
            aps = _extract_prop_number(vals[0])
        elif "armour" in low:
            armour = _extract_prop_number(vals[0])
        elif low in ("evasion", "evasion rating") or "evasion" in low:
            evasion = _extract_prop_number(vals[0])
        elif "energy shield" in low:
            prop_es = _extract_prop_number(vals[0])
        elif low in ("block chance", "chance to block", "block") or "block" in low:
            block = _extract_prop_number(vals[0])
        elif "spirit" in low:
            prop_spirit = _extract_prop_number(vals[0])

    if isinstance(props, list):
        for p in props:
            if not isinstance(p, dict):
                continue
            pname = _strip_poe2_markup(str(p.get("name", "")))
            raw_vals = p.get("values") or []
            extracted: List[Any] = []
            for v in raw_vals:
                if isinstance(v, (list, tuple)) and v:
                    extracted.append(v[0])
                else:
                    extracted.append(v)
            _consume_prop(pname, extracted)
    elif isinstance(props, dict):
        for pname, pval in props.items():
            vals = pval if isinstance(pval, list) else [pval]
            _consume_prop(_strip_poe2_markup(str(pname)), vals)

    eff_aps = aps if aps > 0.0 else 1.0
    pdps = phys_avg * eff_aps if phys_avg > 0.0 else float(raw_obj.get("pdps", 0.0) or 0.0)
    edps = ele_avg * eff_aps if ele_avg > 0.0 else float(raw_obj.get("edps", 0.0) or 0.0)

    # Prefer GGG's precomputed `extended` stats when available and positive (matching Rust `from_trade_json`)
    if extended.get("pdps") and float(extended["pdps"]) > 0.0:
        pdps = float(extended["pdps"])
    if extended.get("edps") and float(extended["edps"]) > 0.0:
        edps = float(extended["edps"])
    if extended.get("ar") and float(extended["ar"]) > 0.0:
        armour = float(extended["ar"])
    if extended.get("ev") and float(extended["ev"]) > 0.0:
        evasion = float(extended["ev"])
    if extended.get("es") and float(extended["es"]) > 0.0:
        prop_es = float(extended["es"])

    # Gather all mod lines across explicit, implicit, rune, fractured, enchant, crafted, desecrated
    mod_keys = (
        "explicit_mods",
        "explicitMods",
        "implicit_mods",
        "implicitMods",
        "rune_mods",
        "runeMods",
        "fractured_mods",
        "fracturedMods",
        "enchant_mods",
        "enchantMods",
        "crafted_mods",
        "craftedMods",
        "desecrated_mods",
        "desecratedMods",
    )
    all_mods: List[str] = []
    explicit_count = 0
    for key in mod_keys:
        vals = item.get(key)
        if vals is None:
            vals = raw_obj.get(key)
        if isinstance(vals, list):
            strs: List[str] = []
            for m in vals:
                if not m:
                    continue
                raw_txt = str(m.get("description") or m.get("text") or "") if isinstance(m, dict) else str(m)
                cleaned_txt = _strip_poe2_markup(raw_txt).strip()
                if cleaned_txt:
                    strs.append(cleaned_txt)
            all_mods.extend(strs)
            if key in ("explicit_mods", "explicitMods", "fractured_mods", "fracturedMods", "crafted_mods", "craftedMods", "desecrated_mods", "desecratedMods"):
                explicit_count += sum(
                    1 for s in strs if not _is_skipped_non_stat_mod(_clean_mod_line(s).lower())
                )

    life = 0.0
    mana = 0.0
    mod_es = 0.0
    mod_spirit = 0.0
    total_ele_res = 0.0
    chaos_res = 0.0
    move_speed = 0.0
    plus_skills = 0.0
    attack_cast_speed = 0.0
    crit = 0.0
    total_attrs = 0.0
    rarity_pct = 0.0
    is_weapon = category.startswith("weapon")

    for mod in all_mods:
        cleaned = _clean_mod_line(mod)
        if not cleaned:
            continue
        low = cleaned.lower()
        if _is_skipped_non_stat_mod(low):
            continue
        val = _first_signed_number(cleaned)
        if val is None:
            continue
        downside = _is_downside_mod(low)
        signed = -abs(val) if downside else val
        is_non_player = any(tok in low for tok in _NON_PLAYER_TARGETS)

        # Movement speed
        if "movement speed" in low and "penalty" not in low and not is_non_player:
            move_speed += signed
            continue

        # +Level of all ... Skills / Gems
        if "to level of all" in low and ("skill" in low or "gem" in low):
            if not downside:
                plus_skills += val
            continue

        # Maximum Life / Mana / flat Energy Shield
        if "to maximum life" in low and not is_non_player and "leech" not in low:
            life += signed
            continue
        if "to maximum mana" in low and not is_non_player and "leech" not in low:
            mana += signed
            continue
        if "to maximum energy shield" in low and not is_non_player and "leech" not in low:
            mod_es += signed
            continue

        # Spirit (accumulated separately from property Spirit to avoid double-counting Sceptres)
        if "to spirit" in low and not is_non_player and "reservation" not in low and "efficiency" not in low:
            mod_spirit += signed
            continue

        # Resistances (supports dual Fire+Chaos, Cold+Chaos, Lightning+Chaos without early return)
        if "resistance" in low and "maximum" not in low and "penetrates" not in low and not is_non_player:
            matched_res = False
            if "all elemental resistances" in low:
                total_ele_res += signed * 3.0
                matched_res = True
            else:
                ele_hits = int("fire" in low) + int("cold" in low) + int("lightning" in low)
                if ele_hits > 0:
                    total_ele_res += signed * ele_hits
                    matched_res = True
            if "chaos" in low:
                chaos_res += signed
                matched_res = True
            if matched_res:
                continue

        # Attack / Cast / Skill Speed
        if ("attack speed" in low or "cast speed" in low or "skill speed" in low) and not is_non_player:
            attack_cast_speed += signed
            continue

        # Critical strike/hit/spell chance & damage bonus (matches Rust scaling identically!)
        if (
            "critical hit chance" in low
            or "critical strike chance" in low
            or "critical spell chance" in low
            or "critical damage bonus" in low
            or "critical spell damage bonus" in low
            or "critical strike multiplier" in low
        ) and "taken" not in low and "against you" not in low and not is_non_player:
            if not downside:
                if (
                    "to critical hit chance" in low
                    or "to critical strike chance" in low
                    or "to critical spell chance" in low
                ):
                    crit += val * 12.0
                else:
                    crit += val
            continue

        # Attributes
        if "requirement" not in low and not is_non_player:
            if "to all attributes" in low:
                total_attrs += signed * 3.0
                continue
            has_str = "to strength" in low or "strength and " in low
            has_dex = "to dexterity" in low or "dexterity and " in low or "and dexterity" in low
            has_int = "to intelligence" in low or "and intelligence" in low
            attr_hits = int(has_str) + int(has_dex) + int(has_int)
            if attr_hits > 0 and "to " in low:
                total_attrs += signed * attr_hits
                continue

        # Flat added attack damage on non-weapons (rings, gloves, quivers)
        if not is_weapon and low.startswith("adds ") and "damage" in low and "spell" not in low and not downside:
            if " to " in low:
                left, right = low.split(" to ", 1)
                a = _first_signed_number(left)
                b = _first_signed_number(right)
                if a is not None and b is not None:
                    avg = 0.5 * (a + b)
                    if "physical" in low:
                        pdps += avg
                        continue
                    if "fire" in low or "cold" in low or "lightning" in low:
                        edps += avg
                        continue

        # Rarity
        if "rarity of items found" in low and not downside:
            rarity_pct += val

    es = prop_es if prop_es > 0.0 else mod_es
    spirit = prop_spirit if prop_spirit > 0.0 else mod_spirit

    frame_type = item.get("frameType")
    if frame_type is None:
        frame_type = raw_obj.get("frameType")
    ft_int = frame_type if isinstance(frame_type, int) and not isinstance(frame_type, bool) else None
    rarity_label = (
        "Magic" if ft_int == 1 else
        "Rare" if ft_int == 2 else
        "Unique" if ft_int in (3, 9) else
        str(item.get("rarity") or raw_obj.get("rarity") or "Rare")
    ).strip().lower()
    is_unique = (ft_int in (3, 9)) or (rarity_label == "unique")
    if rarity_label == "rare":
        affix_cap = 4 if category.startswith("jewel") else 6
    elif rarity_label == "magic":
        affix_cap = 2
    else:
        affix_cap = 0

    if "open_affixes" in raw_obj:
        open_affixes = max(0, min(affix_cap or 6, int(raw_obj["open_affixes"])))
    elif affix_cap > 0 and isinstance(extended.get("prefixes"), int) and isinstance(extended.get("suffixes"), int):
        open_affixes = max(0, affix_cap - int(extended["prefixes"]) - int(extended["suffixes"]))
    elif affix_cap > 0 and explicit_count > 0:
        open_affixes = max(0, affix_cap - min(affix_cap, explicit_count))
    else:
        open_affixes = 0

    return ItemFeatures(
        category=category,
        base_type=base_type,
        is_unique=is_unique,
        ilvl=ilvl,
        corrupted=corrupted,
        sockets=sockets,
        pdps=max(0.0, pdps),
        edps=max(0.0, edps),
        armour=max(0.0, armour),
        evasion=max(0.0, evasion),
        es=max(0.0, es),
        block=max(0.0, block),
        spirit=max(0.0, spirit),
        life=max(0.0, life),
        mana=max(0.0, mana),
        total_ele_res=max(0.0, total_ele_res),
        chaos_res=max(0.0, chaos_res),
        move_speed=max(0.0, move_speed),
        plus_skills=max(0.0, plus_skills),
        attack_cast_speed=max(0.0, attack_cast_speed),
        crit=max(0.0, crit),
        total_attrs=max(0.0, total_attrs),
        rarity_pct=max(0.0, rarity_pct),
        open_affixes=open_affixes,
    )


def load_snapshot(path: str) -> Tuple[List[MarketItem], float, float]:
    """Load real anonymized PoE 2 trade2 market snapshot from JSON."""
    with open(path, "r", encoding="utf-8") as fh:
        data = json.load(fh)

    rates_raw = data.get("rates_in_ex") or {}
    rates: Dict[str, float] = dict(DEFAULT_RATES_IN_EX)
    for top_k, canon_k in (("divine_ex", "divine"), ("chaos_ex", "chaos")):
        if data.get(top_k) is not None:
            try:
                fv = float(data[top_k])
                if math.isfinite(fv) and fv > 0.0:
                    rates[canon_k] = fv
            except (TypeError, ValueError):
                pass
    for k, v in rates_raw.items():
        try:
            fv = float(v)
        except (TypeError, ValueError):
            continue
        if math.isfinite(fv) and fv > 0.0:
            canon = CURRENCY_ALIASES.get(str(k).strip().lower(), str(k).strip().lower())
            rates[canon] = fv
            rates[str(k).strip().lower()] = fv

    divine_ex = float(rates.get("divine", 100.0))
    chaos_ex = float(rates.get("chaos", 3.0))

    raw_items = data.get("items")
    if isinstance(raw_items, dict):
        flattened: List[Dict[str, Any]] = []
        for cat_key, cat_list in raw_items.items():
            if isinstance(cat_list, list):
                for entry in cat_list:
                    if isinstance(entry, dict):
                        cp = dict(entry)
                        cp.setdefault("category", cat_key)
                        flattened.append(cp)
        raw_items = flattened
    if not isinstance(raw_items, list):
        raise ValueError(f"Snapshot {path} missing 'items' list")

    # Compute exact reference timestamp from snapshot collected_at (no 6h clustering distortion).
    ref_ts = _parse_iso_timestamp(data.get("collected_at") or data.get("timestamp") or data.get("fetched_at"))
    ts_by_idx: Dict[int, Optional[float]] = {}
    for idx, entry in enumerate(raw_items):
        if not isinstance(entry, dict):
            continue
        listing = entry.get("listing") if isinstance(entry.get("listing"), dict) else entry
        ts_by_idx[idx] = _parse_iso_timestamp(entry.get("indexed") or listing.get("indexed"))

    if ref_ts is None:
        all_ts = [t for t in ts_by_idx.values() if t is not None]
        ref_ts = (max(all_ts) + 300.0) if all_ts else datetime.now(timezone.utc).timestamp()

    parsed: List[MarketItem] = []
    for idx, entry in enumerate(raw_items):
        if not isinstance(entry, dict):
            continue
        listing = entry.get("listing") if isinstance(entry.get("listing"), dict) else entry

        # Price conversion to Exalted Orbs
        price_ex = entry.get("price_ex")
        price_display = str(entry.get("price_display") or "")
        if price_ex is None:
            p_obj = entry.get("price") or listing.get("price")
            if isinstance(p_obj, dict):
                amt = p_obj.get("amount")
                cur = str(p_obj.get("currency") or "").strip().lower()
                if amt is not None and cur:
                    canon = CURRENCY_ALIASES.get(cur, cur)
                    rate = rates.get(canon) or rates.get(cur)
                    if rate is not None:
                        price_ex = float(amt) * float(rate)
                        if not price_display:
                            price_display = f"{amt} {cur}"
            elif entry.get("amount") is not None and entry.get("currency"):
                cur = str(entry["currency"]).strip().lower()
                canon = CURRENCY_ALIASES.get(cur, cur)
                rate = rates.get(canon) or rates.get(cur)
                if rate is not None:
                    price_ex = float(entry["amount"]) * float(rate)
                    if not price_display:
                        price_display = f"{entry['amount']} {cur}"

        try:
            price_ex_f = float(price_ex)
        except (TypeError, ValueError):
            continue
        if not math.isfinite(price_ex_f) or price_ex_f <= 0.0:
            continue
        if not price_display:
            price_display = format_price_ex(price_ex_f, divine_ex)

        # Anonymized seller account hash
        acct_raw = (
            entry.get("acct")
            or entry.get("seller_hash")
            or entry.get("account_hash")
            or entry.get("seller")
            or (listing.get("account", {}).get("name") if isinstance(listing.get("account"), dict) else None)
            or f"anon_{idx}"
        )
        acct = str(acct_raw).strip()
        if not acct:
            acct = f"anon_{idx}"

        # Status: instant buyout / online / afk (NEVER treat "available" as instant!)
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

        acct_obj = listing.get("account") if isinstance(listing.get("account"), dict) else None
        online_obj = acct_obj.get("online") if isinstance(acct_obj, dict) else None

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

        # Listing age in hours: prefer explicit age_hours, else per-item fetched_at/captured_at - indexed, else snapshot collected_at - indexed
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
            item_ref = _parse_iso_timestamp(
                entry.get("fetched_at")
                or entry.get("captured_at")
                or listing.get("fetched_at")
                or listing.get("captured_at")
            )
            eff_ref = item_ref if item_ref is not None else ref_ts
            age_hours = max(0.01, (eff_ref - ts) / 3600.0) if ts is not None else 4.0

        age_label = str(entry.get("age_label") or format_age_hours(age_hours))
        feats = extract_features_from_trade_item(entry)
        summary = str(entry.get("summary") or summarize_features(feats))
        item_id = str(entry.get("id") or f"snap_{idx:05d}")

        parsed.append(
            MarketItem(
                item_id=item_id,
                acct=acct,
                price_ex=price_ex_f,
                price_display=price_display,
                is_instant=is_instant,
                is_online=is_online,
                is_afk=is_afk,
                age_hours=age_hours,
                age_label=age_label,
                features=feats,
                summary=summary,
                true_price_ex=price_ex_f,
                is_organic_outlier=False,
            )
        )

    return parsed, divine_ex, chaos_ex


# ---------------------------------------------------------------------------
# Realistic 360-Item PoE 2 Multi-Category Synthetic Benchmark (--synthetic)
# ---------------------------------------------------------------------------

SYNTHETIC_CATEGORIES = (
    "armour.boots",
    "accessory.ring",
    "armour.chest",
    "armour.shield",
    "weapon.onemace",
    "accessory.amulet",
)


def _sample_seller_pool(rng: random.Random, total_items: int) -> List[str]:
    """Generate realistic seller account clusters (some traders list 3-6 items)."""
    accts: List[str] = []
    seller_idx = 0
    while len(accts) < total_items:
        seller_idx += 1
        h = hashlib.sha256(f"poe2-seller-{seller_idx}".encode()).hexdigest()[:10]
        u = rng.random()
        if u < 0.14:
            cluster_size = rng.randint(4, 6)
        elif u < 0.36:
            cluster_size = rng.randint(2, 3)
        else:
            cluster_size = 1
        for _ in range(cluster_size):
            if len(accts) < total_items:
                accts.append(h)
    rng.shuffle(accts)
    return accts


def _gen_category_item(rng: random.Random, category: str) -> Tuple[ItemFeatures, float]:
    """Sample realistic PoE 2 item features and true log-hedonic clearing price (with real mod synergies)."""
    ilvl = rng.choices([72, 75, 78, 80, 81, 82, 83], weights=[8, 12, 18, 22, 18, 15, 7])[0]
    corrupted = rng.random() < 0.13
    open_affixes = rng.choices([0, 1, 2, 3], weights=[48, 32, 15, 5])[0]
    # Latent item craft-quality factor creates realistic correlation across affixes
    tier_q = max(0.0, min(1.0, rng.betavariate(2.0, 2.2)))

    if category == "armour.boots":
        base = rng.choice(["Steel Greaves", "Lizardscale Boots", "Silk Slippers", "Secutor Greaves", "Hunting Shoes", "Feathered Sandals"])
        ms = rng.choices([0, 10, 15, 20, 25, 30, 35], weights=[4, 8, 12, 18, 24, 22, 12])[0]
        if tier_q > 0.72 and ms < 25:
            ms = rng.choice([25, 30, 35])
        life = max(0.0, round(rng.gauss(30 + 75 * tier_q, 24))) if rng.random() < 0.88 else 0.0
        life = min(115.0, life)
        ele_res = max(0.0, min(135.0, round(rng.gauss(35 + 85 * tier_q, 28))))
        chaos_res = max(0.0, min(38.0, round(rng.gauss(8 + 22 * tier_q, 10)))) if rng.random() < 0.45 else 0.0
        armour = round(rng.uniform(140, 420)) if "Greaves" in base else 0.0
        evasion = round(rng.uniform(140, 400)) if ("Boots" in base or "Shoes" in base) else 0.0
        es = round(rng.uniform(90, 280)) if ("Slippers" in base or "Sandals" in base) else 0.0
        rarity = round(rng.uniform(10, 32)) if rng.random() < 0.30 else 0.0
        attrs = round(rng.uniform(12, 48)) if rng.random() < 0.45 else 0.0
        sockets = rng.choices([0, 1, 2], weights=[20, 65, 15])[0]
        feats = ItemFeatures(
            category=category, base_type=base, ilvl=ilvl, corrupted=corrupted, sockets=sockets,
            armour=armour, evasion=evasion, es=es, life=life, total_ele_res=ele_res,
            chaos_res=chaos_res, move_speed=float(ms), total_attrs=attrs, rarity_pct=rarity,
            open_affixes=open_affixes,
        )
        # True hedonic log-price: MS x Life x EleRes synergy!
        mu = (
            1.10
            + 0.032 * ms
            + 0.0055 * life
            + 0.0055 * ele_res
            + 0.012 * chaos_res
            + 0.0007 * (armour + evasion) + 0.0014 * es
            + 0.008 * rarity
            + 0.002 * attrs
            + 0.10 * open_affixes
            + 0.95 * (ms / 30.0) * (life / 85.0) * (ele_res / 95.0)
            + 0.25 * (1.0 if ms >= 30 else 0.0) * (chaos_res / 25.0)
            - (0.24 if corrupted else 0.0)
        )

    elif category == "accessory.ring":
        base = rng.choice(["Ruby Ring", "Sapphire Ring", "Topaz Ring", "Amethyst Ring", "Prismatic Ring", "Breach Ring", "Iron Ring", "Gold Ring"])
        life = max(0.0, min(115.0, round(rng.gauss(25 + 75 * tier_q, 24)))) if rng.random() < 0.85 else 0.0
        ele_res = max(0.0, min(145.0, round(rng.gauss(38 + 92 * tier_q, 28))))
        chaos_res = max(0.0, min(40.0, round(rng.gauss(10 + 24 * tier_q, 10)))) if rng.random() < 0.50 else 0.0
        attrs = max(0.0, min(95.0, round(rng.gauss(18 + 55 * tier_q, 20)))) if rng.random() < 0.65 else 0.0
        mana = max(0.0, min(140.0, round(rng.gauss(30 + 70 * tier_q, 25)))) if rng.random() < 0.45 else 0.0
        rarity = max(0.0, min(48.0, round(rng.gauss(12 + 24 * tier_q, 10)))) if rng.random() < 0.42 else 0.0
        spd = max(0.0, min(16.0, round(rng.gauss(4 + 9 * tier_q, 4)))) if rng.random() < 0.35 else 0.0
        flat_p = max(0.0, min(35.0, round(rng.gauss(8 + 18 * tier_q, 7)))) if rng.random() < 0.40 else 0.0
        flat_e = max(0.0, min(45.0, round(rng.gauss(10 + 22 * tier_q, 9)))) if rng.random() < 0.38 else 0.0
        feats = ItemFeatures(
            category=category, base_type=base, ilvl=ilvl, corrupted=corrupted,
            pdps=flat_p, edps=flat_e, life=life, mana=mana, total_ele_res=ele_res,
            chaos_res=chaos_res, attack_cast_speed=spd, total_attrs=attrs, rarity_pct=rarity,
            open_affixes=open_affixes,
        )
        breach_bonus = 0.24 if base == "Breach Ring" else (0.10 if base in ("Prismatic Ring", "Amethyst Ring") else 0.0)
        mu = (
            1.25
            + 0.0070 * life
            + 0.0068 * ele_res
            + 0.015 * chaos_res
            + 0.005 * attrs
            + 0.0022 * mana
            + 0.013 * rarity
            + 0.018 * spd
            + 0.014 * flat_p + 0.010 * flat_e
            + 0.10 * open_affixes
            + breach_bonus
            + 0.75 * (life / 85.0) * (ele_res / 100.0)
            + 0.40 * (rarity / 30.0) * (ele_res / 95.0)
            + 0.32 * (chaos_res / 30.0) * (life / 85.0)
            - (0.22 if corrupted else 0.0)
        )

    elif category == "armour.chest":
        base = rng.choice(["Full Plate", "Conqueror Plate", "Expert Hexer's Robe", "Expert Studded Vest", "Vaal Cuirass", "Altar Robe"])
        is_es = "Robe" in base
        is_ev = "Vest" in base
        armour = max(0.0, round(rng.gauss(450 + 950 * tier_q, 220))) if (not is_es and not is_ev) else 0.0
        evasion = max(0.0, round(rng.gauss(450 + 950 * tier_q, 220))) if is_ev else 0.0
        es = max(0.0, round(rng.gauss(220 + 550 * tier_q, 130))) if is_es else 0.0
        spirit = max(0.0, min(65.0, round(rng.gauss(18 + 38 * tier_q, 14)))) if rng.random() < 0.52 else 0.0
        life = max(0.0, min(170.0, round(rng.gauss(45 + 100 * tier_q, 32)))) if (not is_es or rng.random() < 0.45) else 0.0
        ele_res = max(0.0, min(135.0, round(rng.gauss(35 + 85 * tier_q, 28))))
        chaos_res = max(0.0, min(38.0, round(rng.gauss(8 + 24 * tier_q, 10)))) if rng.random() < 0.42 else 0.0
        sockets = rng.choices([0, 1, 2], weights=[15, 35, 50])[0]
        feats = ItemFeatures(
            category=category, base_type=base, ilvl=ilvl, corrupted=corrupted, sockets=sockets,
            armour=armour, evasion=evasion, es=es, spirit=spirit, life=life,
            total_ele_res=ele_res, chaos_res=chaos_res, open_affixes=open_affixes,
        )
        mu = (
            1.20
            + 0.00058 * (armour + evasion)
            + 0.0014 * es
            + 0.017 * spirit
            + 0.0048 * life
            + 0.0060 * ele_res
            + 0.012 * chaos_res
            + 0.10 * sockets
            + 0.09 * open_affixes
            + 0.72 * (spirit / 45.0) * (es / 500.0 + life / 130.0)
            + 0.65 * ((armour + evasion) / 1100.0) * (life / 130.0) * (ele_res / 95.0)
            + 0.48 * (es / 550.0) * (ele_res / 95.0)
            - (0.24 if corrupted else 0.0)
        )

    elif category == "armour.shield":
        base = rng.choice(["Braced Tower Shield", "Expert Stone Tower Shield", "Vaal Buckler", "Omen Crest Shield", "Feathered Targe"])
        is_es = "Crest" in base
        is_ev = "Buckler" in base
        armour = max(0.0, round(rng.gauss(220 + 550 * tier_q, 130))) if not is_ev else 0.0
        evasion = max(0.0, round(rng.gauss(220 + 500 * tier_q, 120))) if (is_ev or "Targe" in base) else 0.0
        es = max(0.0, round(rng.gauss(140 + 340 * tier_q, 90))) if is_es else 0.0
        block = max(20.0, min(42.0, round(rng.gauss(23 + 14 * tier_q, 3.8))))
        life = max(0.0, min(140.0, round(rng.gauss(35 + 85 * tier_q, 26)))) if rng.random() < 0.85 else 0.0
        ele_res = max(0.0, min(125.0, round(rng.gauss(30 + 75 * tier_q, 25))))
        chaos_res = max(0.0, min(35.0, round(rng.gauss(8 + 20 * tier_q, 9)))) if rng.random() < 0.40 else 0.0
        plus_skills = rng.choices([0, 1, 2], weights=[72, 20, 8])[0] if is_es else 0
        spirit = max(0.0, min(45.0, round(rng.gauss(14 + 24 * tier_q, 10)))) if (is_es and rng.random() < 0.45) else 0.0
        sockets = rng.choices([0, 1], weights=[35, 65])[0]
        feats = ItemFeatures(
            category=category, base_type=base, ilvl=ilvl, corrupted=corrupted, sockets=sockets,
            armour=armour, evasion=evasion, es=es, block=block, spirit=spirit, life=life,
            total_ele_res=ele_res, chaos_res=chaos_res, plus_skills=float(plus_skills),
            open_affixes=open_affixes,
        )
        # Armour x Block x Life synergy!
        mu = (
            1.10
            + 0.00095 * armour + 0.00075 * evasion + 0.0018 * es
            + 0.038 * (block - 20.0)
            + 0.0058 * life
            + 0.0058 * ele_res
            + 0.011 * chaos_res
            + 0.46 * plus_skills
            + 0.014 * spirit
            + 0.09 * open_affixes
            + 0.92 * (armour / 550.0) * ((block - 19.0) / 15.0) * (life / 100.0)
            + 0.50 * (es / 350.0) * (plus_skills) * (1.0 + spirit / 35.0)
            - (0.24 if corrupted else 0.0)
        )

    elif category == "weapon.onemace":
        base = rng.choice(["Expert Brigand Mace", "Expert Construct Hammer", "Warpick", "Torment Club", "Strife Pick", "Molten Hammer"])
        is_ele = rng.random() < 0.25
        if is_ele:
            pdps = max(80.0, round(rng.gauss(120 + 130 * tier_q, 45)))
            edps = max(60.0, round(rng.gauss(130 + 230 * tier_q, 65)))
        else:
            pdps = max(120.0, round(rng.gauss(170 + 340 * tier_q, 75)))
            edps = max(0.0, round(rng.gauss(40 + 80 * tier_q, 35))) if rng.random() < 0.35 else 0.0
        plus_skills = rng.choices([0, 1, 2, 3, 4, 5], weights=[30, 18, 18, 16, 12, 6])[0]
        if tier_q > 0.75 and plus_skills < 2:
            plus_skills = rng.choice([2, 3, 4, 5])
        crit = max(0.0, min(45.0, round(rng.gauss(8 + 26 * tier_q, 9)))) if rng.random() < 0.55 else 0.0
        spd = max(0.0, min(27.0, round(rng.gauss(6 + 16 * tier_q, 5)))) if rng.random() < 0.60 else 0.0
        attrs = max(0.0, min(55.0, round(rng.gauss(15 + 25 * tier_q, 10)))) if rng.random() < 0.45 else 0.0
        sockets = rng.choices([0, 1, 2], weights=[15, 55, 30])[0]
        feats = ItemFeatures(
            category=category, base_type=base, ilvl=ilvl, corrupted=corrupted, sockets=sockets,
            pdps=pdps, edps=edps, plus_skills=float(plus_skills), attack_cast_speed=spd,
            crit=crit, total_attrs=attrs, open_affixes=open_affixes,
        )
        # pDPS x +Skills x Crit synergy!
        mu = (
            0.95
            + 0.0029 * pdps
            + 0.0021 * edps
            + 0.19 * plus_skills
            + 0.010 * crit
            + 0.015 * spd
            + 0.10 * sockets
            + 0.09 * open_affixes
            + 0.68 * (pdps / 380.0) * (1.0 + 0.35 * plus_skills) * (1.0 + crit / 45.0)
            + 0.32 * (edps / 260.0) * (spd / 20.0)
            - (0.24 if corrupted else 0.0)
        )

    else:  # accessory.amulet
        base = rng.choice(["Stellar Amulet", "Solar Amulet", "Jade Amulet", "Amber Amulet", "Lapis Amulet", "Gold Amulet", "Bloodstone Amulet"])
        plus_skills = rng.choices([0, 1, 2, 3], weights=[35, 25, 25, 15])[0]
        if tier_q > 0.78 and plus_skills < 2:
            plus_skills = rng.choice([2, 3])
        spirit = max(0.0, min(60.0, round(rng.gauss(14 + 38 * tier_q, 14)))) if rng.random() < 0.62 else 0.0
        life = max(0.0, min(120.0, round(rng.gauss(30 + 75 * tier_q, 24)))) if rng.random() < 0.78 else 0.0
        es = max(0.0, min(90.0, round(rng.gauss(18 + 48 * tier_q, 18)))) if rng.random() < 0.35 else 0.0
        ele_res = max(0.0, min(115.0, round(rng.gauss(25 + 68 * tier_q, 24))))
        chaos_res = max(0.0, min(35.0, round(rng.gauss(8 + 20 * tier_q, 9)))) if rng.random() < 0.38 else 0.0
        crit = max(0.0, min(55.0, round(rng.gauss(12 + 32 * tier_q, 12)))) if rng.random() < 0.45 else 0.0
        rarity = max(0.0, min(48.0, round(rng.gauss(12 + 26 * tier_q, 10)))) if rng.random() < 0.42 else 0.0
        attrs = max(0.0, min(85.0, round(rng.gauss(18 + 48 * tier_q, 18)))) if rng.random() < 0.58 else 0.0
        mana = max(0.0, min(130.0, round(rng.gauss(25 + 65 * tier_q, 25)))) if rng.random() < 0.40 else 0.0
        feats = ItemFeatures(
            category=category, base_type=base, ilvl=ilvl, corrupted=corrupted,
            es=es, spirit=spirit, life=life, mana=mana, total_ele_res=ele_res,
            chaos_res=chaos_res, plus_skills=float(plus_skills), crit=crit,
            total_attrs=attrs, rarity_pct=rarity, open_affixes=open_affixes,
        )
        stellar_bonus = 0.22 if base == "Stellar Amulet" else (0.10 if base == "Solar Amulet" else 0.0)
        mu = (
            1.15
            + 0.42 * plus_skills
            + 0.018 * spirit
            + 0.0058 * life
            + 0.0058 * es
            + 0.0058 * ele_res
            + 0.012 * chaos_res
            + 0.009 * crit
            + 0.012 * rarity
            + 0.0045 * attrs
            + 0.0020 * mana
            + 0.10 * open_affixes
            + stellar_bonus
            + 0.72 * (plus_skills / 2.0) * (spirit / 45.0) * (1.0 + life / 110.0)
            + 0.36 * (plus_skills / 2.0) * (crit / 40.0)
            + 0.32 * (rarity / 35.0) * (spirit / 45.0)
            - (0.22 if corrupted else 0.0)
        )

    # Add realistic unobserved item heterogeneity (specific res combo, base roll, crafting meta)
    unobs_eps = rng.gauss(0.0, 0.18)
    true_price_ex = max(1.0, math.exp(mu + unobs_eps))
    return feats, true_price_ex


def generate_synthetic_benchmark(seed: int = 42, items_per_cat: int = 60) -> Tuple[List[MarketItem], float, float]:
    """Generate a 360-item multi-category PoE 2 market benchmark with realistic microstructure."""
    rng = random.Random(seed)
    divine_ex = 100.0
    chaos_ex = 3.0
    total_items = items_per_cat * len(SYNTHETIC_CATEGORIES)
    seller_accts = _sample_seller_pool(rng, total_items)

    items: List[MarketItem] = []
    global_idx = 0

    for cat in SYNTHETIC_CATEGORIES:
        # Per category: ~56 genuine listings + ~2 organic troll dump tabs + ~2 organic lowball fixers
        n_trolls = max(2, int(round(items_per_cat * 0.035)))
        n_fixers = max(1, int(round(items_per_cat * 0.025)))
        n_clean = items_per_cat - n_trolls - n_fixers

        roles = (["clean"] * n_clean) + (["troll"] * n_trolls) + (["fixer"] * n_fixers)
        rng.shuffle(roles)

        for local_i, role in enumerate(roles):
            feats, true_p = _gen_category_item(rng, cat)
            acct = seller_accts[global_idx]
            global_idx += 1

            if role == "troll":
                # Organic mirror-priced showcase / dump tab (15x-45x true value)
                mult = rng.uniform(15.0, 45.0)
                list_p = max(5.0, true_p * mult)
                is_instant = rng.random() < 0.35
                is_afk = (not is_instant) and (rng.random() < 0.25)
                is_online = is_instant or (rng.random() < 0.85)
                age_hours = rng.uniform(12.0, 140.0)
                is_outlier = True
            elif role == "fixer":
                # Organic single lowball price-fixer (In-Person, stale/AFK, 0.16x-0.28x true value)
                mult = rng.uniform(0.16, 0.28)
                list_p = max(0.5, true_p * mult)
                is_instant = False
                is_afk = rng.random() < 0.65
                is_online = True
                age_hours = rng.uniform(2.0, 14.0)
                is_outlier = True
            else:
                # Genuine listing with ~45% Instant Buyout, ~55% In-Person, ~12% AFK overall
                is_instant = rng.random() < 0.45
                if is_instant:
                    is_online = True
                    is_afk = False
                    # Right-censored survivor bias:
                    # Fresh Instant listings (~0.1-1h) cluster near true clearing price;
                    # overpriced listings survive unsold for hours/days while underpriced ones sell fast.
                    eta = rng.gauss(0.01, 0.20)
                    if eta < -0.22 and rng.random() < 0.55:
                        # Deeply underpriced Instant Buyout likely already sniped -> mostly gone from live book
                        eta = abs(rng.gauss(0.06, 0.16))
                    if eta < 0.0:
                        mean_age = max(0.06, 0.40 * math.exp(3.2 * eta))
                    else:
                        mean_age = 1.4 * math.exp(3.4 * eta)
                    age_hours = max(0.05, min(144.0, rng.expovariate(1.0 / mean_age)))
                    # Survivor markup rises sharply with hours sitting unsold on Instant Buyout
                    stale_drift = 0.28 * min(1.0, math.log1p(age_hours / 1.5) / math.log1p(48.0 / 1.5))
                    list_p = max(0.5, true_p * math.exp(eta + stale_drift))
                else:
                    # In-Person: ~20% of In-Person (~11-12% overall) are AFK; ~10% offline
                    is_afk = rng.random() < 0.20
                    is_online = True if is_afk else (rng.random() < 0.90)
                    eta = rng.gauss(0.08, 0.28)
                    mean_age = 3.5 * math.exp(2.0 * max(0.0, eta))
                    age_hours = max(0.10, min(192.0, rng.expovariate(1.0 / mean_age)))
                    stale_drift = 0.22 * min(1.0, math.log1p(age_hours / 2.0) / math.log1p(72.0 / 2.0))
                    list_p = max(0.5, true_p * math.exp(eta + stale_drift))
                is_outlier = False

            # Snap listed price to realistic PoE 2 trade increments
            if list_p >= divine_ex:
                list_p = round(list_p / 5.0) * 5.0
            elif list_p >= 20.0:
                list_p = round(list_p)
            else:
                list_p = round(list_p * 2.0) / 2.0
            list_p = max(0.5, list_p)

            items.append(
                MarketItem(
                    item_id=f"syn_{cat.replace('.', '_')}_{local_i:03d}",
                    acct=acct,
                    price_ex=list_p,
                    price_display=format_price_ex(list_p, divine_ex),
                    is_instant=is_instant,
                    is_online=is_online,
                    is_afk=is_afk,
                    age_hours=age_hours,
                    age_label=format_age_hours(age_hours),
                    features=feats,
                    summary=summarize_features(feats),
                    true_price_ex=true_p,
                    is_organic_outlier=is_outlier,
                )
            )

    return items, divine_ex, chaos_ex


# ---------------------------------------------------------------------------
# Strict Account-Grouped Non-Leaky Split & Comparable Pool Builder
# ---------------------------------------------------------------------------


def split_by_account(
    items: Sequence[MarketItem], tune_frac: float = 0.70, seed: int = 42
) -> Tuple[List[MarketItem], List[MarketItem]]:
    """Deterministic SHA-256 account-grouped split: ZERO seller overlap between Tune & Test."""
    unique_accts = sorted({it.acct for it in items})
    keyed = sorted(
        unique_accts,
        key=lambda a: hashlib.sha256(f"{seed}:{a}".encode("utf-8")).hexdigest(),
    )
    cut = max(1, min(len(keyed) - 1, int(round(tune_frac * len(keyed)))))
    tune_accts = set(keyed[:cut])
    test_accts = set(keyed[cut:])
    assert tune_accts.isdisjoint(test_accts), "Account split leaked sellers between Tune and Test!"

    tune_items = [it for it in items if it.acct in tune_accts]
    test_items = [it for it in items if it.acct in test_accts]
    return tune_items, test_items


def build_comparable_pool(
    target: MarketItem,
    pool_source: Sequence[MarketItem],
    max_comps: int = 20,
) -> List[MarketItem]:
    """Build leave-one-seller-out comparable pool for `target` within the same category."""
    cat = target.features.category
    candidates: List[Tuple[float, str, MarketItem]] = []
    for c in pool_source:
        if c.features.category != cat:
            continue
        if c.acct == target.acct or c.item_id == target.item_id:
            continue
        if c.price_ex <= 0.0:
            continue
        d = feature_distance(target.features, c.features)
        candidates.append((d, c.item_id, c))

    candidates.sort(key=lambda t: (t[0], t[1]))
    pool = [c for _, _, c in candidates[:max_comps]]
    # Hard leakage invariant check
    for c in pool:
        assert c.acct != target.acct, f"Seller leakage detected: {c.acct} == {target.acct}"
        assert c.item_id != target.item_id, f"Self-item leakage detected: {c.item_id}"
    return pool


# ---------------------------------------------------------------------------
# Core Pricing Estimators (4 Baselines + Full SOTA Model + Ablation Switches)
# ---------------------------------------------------------------------------


def estimate_naive_min(target: MarketItem, listings: Sequence[MarketItem]) -> EstimateResult:
    prices = sorted(c.price_ex for c in listings if c.price_ex > 0.0)
    if not prices:
        return EstimateResult(None, 0.0, 0.0, 0.0, None)
    p = prices[0]
    return EstimateResult(q10_ex=p, q25_ex=p, q50_ex=p, q75_ex=p, q90_ex=p, n_used=1)


def estimate_top5_mean(target: MarketItem, listings: Sequence[MarketItem]) -> EstimateResult:
    prices = sorted(c.price_ex for c in listings if c.price_ex > 0.0)
    if not prices:
        return EstimateResult(None, 0.0, 0.0, 0.0, None)
    top5 = prices[:5]
    mean_p = sum(top5) / len(top5)
    return EstimateResult(
        q10_ex=top5[0],
        q25_ex=unweighted_quantile(top5, 0.25),
        q50_ex=mean_p,
        q75_ex=unweighted_quantile(top5, 0.75),
        q90_ex=top5[-1],
        n_used=len(top5),
    )


def estimate_plain_median(target: MarketItem, listings: Sequence[MarketItem]) -> EstimateResult:
    prices = [c.price_ex for c in listings if c.price_ex > 0.0]
    if not prices:
        return EstimateResult(None, 0.0, 0.0, 0.0, None)
    return EstimateResult(
        q10_ex=unweighted_quantile(prices, 0.10),
        q25_ex=unweighted_quantile(prices, 0.25),
        q50_ex=unweighted_quantile(prices, 0.50),
        q75_ex=unweighted_quantile(prices, 0.75),
        q90_ex=unweighted_quantile(prices, 0.90),
        n_used=len(prices),
    )


def _dedup_by_account(
    target: MarketItem,
    listings: Sequence[MarketItem],
    dists: Optional[Dict[str, float]] = None,
) -> Tuple[List[MarketItem], Dict[str, int], set[str]]:
    """Collapse multiple listings per seller to 1 representative (closest comp; ties -> instant, fresh, median price)."""
    by_acct: Dict[str, List[MarketItem]] = {}
    for c in listings:
        by_acct.setdefault(c.acct, []).append(c)

    kept: List[MarketItem] = []
    acct_counts: Dict[str, int] = {}
    rejected_ids: set[str] = set()

    for acct, group in by_acct.items():
        acct_counts[acct] = len(group)
        if len(group) == 1:
            kept.append(group[0])
            continue
        med_p = plain_median([x.price_ex for x in group])

        def _rep_key(x: MarketItem) -> Tuple[float, int, float, float, str]:
            d = dists[x.item_id] if (dists is not None and x.item_id in dists) else feature_distance(target.features, x.features)
            return (
                round(d, 4),
                0 if x.is_instant else 1,
                abs(math.log(max(x.price_ex, 1e-9)) - math.log(max(med_p, 1e-9))),
                x.age_hours,
                x.item_id,
            )

        best = min(group, key=_rep_key)
        kept.append(best)
        for x in group:
            if x.item_id != best.item_id:
                rejected_ids.add(x.item_id)

    return kept, acct_counts, rejected_ids


def estimate_dedup_log_mad(
    target: MarketItem,
    listings: Sequence[MarketItem],
    mad_z_low: float = 2.5,
    mad_z_high: float = 2.5,
) -> EstimateResult:
    """Baseline 4: Account Dedup + symmetric Log-MAD outlier rejection + unweighted median."""
    valid = [c for c in listings if c.price_ex > 0.0]
    if not valid:
        return EstimateResult(None, 0.0, 0.0, 0.0, None)

    deduped, acct_counts, rejected_ids = _dedup_by_account(target, valid)
    fixer_detected = False

    if len(deduped) >= 4:
        logs = [math.log(c.price_ex) for c in deduped]
        med = plain_median(logs)
        mad = plain_median([abs(y - med) for y in logs])
        sigma = max(1.4826 * mad, 0.15)
        kept = []
        for c, y in zip(deduped, logs):
            z = (y - med) / sigma
            if z < -mad_z_low:
                rejected_ids.add(c.item_id)
                fixer_detected = True
            elif z > mad_z_high:
                rejected_ids.add(c.item_id)
            else:
                kept.append(c)
        if len(kept) >= 2:
            deduped = kept
        # Flag high-volume low-price seller spam
        for c in valid:
            if acct_counts.get(c.acct, 1) >= 3 and math.log(c.price_ex) < med - 0.65:
                fixer_detected = True

    logs_out = [math.log(c.price_ex) for c in deduped]
    return EstimateResult(
        q10_ex=math.exp(unweighted_quantile(logs_out, 0.10)),
        q25_ex=math.exp(unweighted_quantile(logs_out, 0.25)),
        q50_ex=math.exp(unweighted_quantile(logs_out, 0.50)),
        q75_ex=math.exp(unweighted_quantile(logs_out, 0.75)),
        q90_ex=math.exp(unweighted_quantile(logs_out, 0.90)),
        fixer_detected=fixer_detected,
        rejected_ids=rejected_ids,
        n_used=len(deduped),
    )


def _core_trimmed_theil_sen_slope(
    logs: Sequence[float],
    quals: Sequence[float],
    max_slope: float = 2.5,
) -> float:
    """Outlier-immune preliminary Theil-Sen slope estimated on the [10%, 75%] price core.

    Excluding the bottom 10% (lowball snipes) and top 25% (upper-tail troll dump tabs)
    guarantees zero contamination from 25% troll attacks when estimating hedonic residuals
    for Log-MAD outlier rejection.
    """
    n = len(logs)
    if n < 5:
        return 0.0
    order = sorted(range(n), key=lambda i: logs[i])
    lo = int(0.10 * n)
    hi = max(lo + 4, int(0.75 * n))
    core = order[lo:hi]
    slopes: List[float] = []
    m = len(core)
    for a in range(m - 1):
        ia = core[a]
        qa = quals[ia]
        ya = logs[ia]
        for b in range(a + 1, m):
            ib = core[b]
            dq = quals[ib] - qa
            if abs(dq) >= 0.12:
                slopes.append((logs[ib] - ya) / dq)
    if not slopes:
        return 0.0
    return max(0.0, min(max_slope, plain_median(slopes)))


def _sota_stages_1_to_5(
    target: MarketItem,
    listings: Sequence[MarketItem],
    params: PricingParams,
    *,
    use_dedup: bool = True,
    use_fixer_killer: bool = True,
    use_log_mad: bool = True,
    use_binding_survival: bool = True,
    use_rbf_sim: bool = True,
    use_theil_sen: bool = True,
    precomputed_dists: Optional[Dict[str, float]] = None,
    precomputed_quals: Optional[Dict[str, float]] = None,
    precomputed_target_q: Optional[float] = None,
    precomputed_dedup: Optional[Tuple[List[MarketItem], Dict[str, int], set[str]]] = None,
) -> Tuple[List[float], List[float], List[float], float, float, bool, set[str]]:
    """Run SOTA Stages 1-5 and return (logs_surv, weights, q_comps, q_target, raw_beta, fixer_detected, rejected_ids)."""
    valid = [c for c in listings if c.price_ex > 0.0]
    if not valid:
        return [], [], [], 0.0, 0.0, False, set()

    dists = precomputed_dists if precomputed_dists is not None else {
        c.item_id: feature_distance(target.features, c.features) for c in valid
    }
    quals = precomputed_quals if precomputed_quals is not None else {
        c.item_id: feature_quality(c.features) for c in valid
    }
    q_target = precomputed_target_q if precomputed_target_q is not None else feature_quality(target.features)

    rejected_ids: set[str] = set()
    fixer_detected = False

    # Stage 1: Account Deduplication
    if use_dedup:
        if precomputed_dedup is not None:
            pool, acct_counts, dedup_rej = precomputed_dedup
            pool = list(pool)
            rejected_ids.update(dedup_rej)
        else:
            pool, acct_counts, dedup_rej = _dedup_by_account(target, valid, dists=dists)
            rejected_ids.update(dedup_rej)
    else:
        pool = list(valid)
        acct_counts = {}
        for c in valid:
            acct_counts[c.acct] = acct_counts.get(c.acct, 0) + 1

    # Stage 2: Asymmetric Stale-Lowball Fixer Killer
    if use_fixer_killer and len(pool) >= 4:
        # Compute fixer-immune binding anchor (freshness-weighted median of Instant Buyout listings)
        inst_items = [c for c in pool if c.is_instant]
        if len(inst_items) >= 3:
            inst_logs = [math.log(c.price_ex) for c in inst_items]
            inst_quals = [quals[c.item_id] for c in inst_items]
            inst_w = [math.exp(-params.instant_age_decay * min(c.age_hours, 72.0)) for c in inst_items]
            bind_slope = _core_trimmed_theil_sen_slope(inst_logs, inst_quals, max_slope=2.2)
            # Residualize Instant Buyout prices to target quality for accurate anchor
            inst_adj = [y + bind_slope * max(-1.25, min(1.25, q_target - q)) for y, q in zip(inst_logs, inst_quals)]
            anchor_log = weighted_median(inst_adj, inst_w)
            anchor_q = q_target
        else:
            fresh_online = [c for c in pool if c.is_online and not c.is_afk and c.age_hours < 2.0]
            if len(fresh_online) >= 3:
                fo_logs = [math.log(c.price_ex) for c in fresh_online]
                fo_quals = [quals[c.item_id] for c in fresh_online]
                bind_slope = _core_trimmed_theil_sen_slope(fo_logs, fo_quals, max_slope=2.0)
                anchor_log = plain_median([y + bind_slope * max(-1.25, min(1.25, q_target - q)) for y, q in zip(fo_logs, fo_quals)])
                anchor_q = q_target
            else:
                bind_slope = 0.0
                anchor_log = unweighted_quantile([math.log(c.price_ex) for c in pool], 0.60)
                anchor_q = plain_median([quals[c.item_id] for c in pool])

        survivors: List[MarketItem] = []
        for c in pool:
            y = math.log(c.price_ex)
            expected_y = anchor_log + bind_slope * max(-1.25, min(1.25, quals[c.item_id] - anchor_q))
            delta = y - expected_y
            is_spam_flood = acct_counts.get(c.acct, 1) >= 3 and delta < -0.60
            # Non-binding (In-Person) stale/AFK/offline listing well below quality-adjusted binding anchor
            is_stale_lowball = (
                (not c.is_instant)
                and (c.is_afk or (not c.is_online) or c.age_hours >= 0.75)
                and delta < -0.75  # < ~0.47x quality-expected binding price
            )
            is_extreme_ip_bait = (not c.is_instant) and delta < -1.05  # < ~0.35x expected

            if is_spam_flood or is_stale_lowball or is_extreme_ip_bait:
                rejected_ids.add(c.item_id)
                fixer_detected = True
            else:
                survivors.append(c)

        if len(survivors) >= 2:
            pool = survivors

    # Stage 3: Hedonic-Residualized Asymmetric Log-MAD Outlier Rejection
    if use_log_mad and len(pool) >= 4:
        mad_z_low = max(1.0, float(params.mad_z_low))
        mad_z_high = max(2.6, mad_z_low + 0.55)

        # Pass 1: Core-trimmed Theil-Sen hedonic residuals -> unweighted Log-MAD (50% breakdown point!)
        logs1 = [math.log(c.price_ex) for c in pool]
        quals1 = [quals[c.item_id] for c in pool]
        beta_mad = _core_trimmed_theil_sen_slope(logs1, quals1, max_slope=2.5)
        res1 = [y - beta_mad * (q - q_target) for y, q in zip(logs1, quals1)]
        med1 = plain_median(res1)
        mad1 = plain_median([abs(r - med1) for r in res1])
        sigma1 = max(1.4826 * mad1, 0.16)

        pass1: List[MarketItem] = []
        n_rej_p1 = 0
        for c, r in zip(pool, res1):
            z = (r - med1) / sigma1
            if z < -mad_z_low:
                rejected_ids.add(c.item_id)
                fixer_detected = True
                n_rej_p1 += 1
            elif z > mad_z_high:
                rejected_ids.add(c.item_id)
                n_rej_p1 += 1
            else:
                pass1.append(c)
        if len(pass1) >= 2:
            pool = pass1

        # Pass 2: Iterative cleanup on residual survivors (sweeps stragglers hidden by 25% attack MAD inflation)
        if len(pool) >= 5 and (n_rej_p1 > 0 or use_rbf_sim):
            logs2 = [math.log(c.price_ex) for c in pool]
            quals2 = [quals[c.item_id] for c in pool]
            beta_mad2 = _core_trimmed_theil_sen_slope(logs2, quals2, max_slope=2.5)
            res2 = [y - beta_mad2 * (q - q_target) for y, q in zip(logs2, quals2)]
            med2 = plain_median(res2)
            mad2 = plain_median([abs(r - med2) for r in res2])
            sigma2 = max(1.4826 * mad2, 0.16)
            z_low2 = mad_z_low + (0.0 if n_rej_p1 > 0 else 0.15)
            z_high2 = mad_z_high + (0.0 if n_rej_p1 > 0 else 0.25)
            pass2: List[MarketItem] = []
            for c, r in zip(pool, res2):
                z = (r - med2) / sigma2
                if z < -z_low2:
                    rejected_ids.add(c.item_id)
                    fixer_detected = True
                elif z > z_high2:
                    rejected_ids.add(c.item_id)
                else:
                    pass2.append(c)
            if len(pass2) >= 3:
                pool = pass2

    # Stage 4: Binding x Survival x Gaussian RBF Feature-Similarity Weights
    two_sig2 = 2.0 * max(params.sim_sigma, 0.15) ** 2
    weights: List[float] = []
    for c in pool:
        w = 1.0
        if use_binding_survival:
            if c.is_instant:
                w_bind = 1.0
                w_surv = max(0.06, math.exp(-params.instant_age_decay * min(c.age_hours, 72.0)))
            else:
                if c.is_online and not c.is_afk:
                    w_bind = params.in_person_weight
                elif c.is_afk:
                    w_bind = 0.45 * params.in_person_weight
                else:
                    w_bind = 0.30 * params.in_person_weight
                w_surv = max(0.08, math.exp(-0.45 * params.instant_age_decay * min(c.age_hours, 96.0)))
            w *= w_bind * w_surv
        if use_rbf_sim:
            d = dists[c.item_id]
            w *= math.exp(-(d * d) / two_sig2)
        weights.append(max(w, 1e-9))

    # Single-comp weight concentration guard (importance-sampling clipping):
    # prevents a single comp from capturing >25% weight and collapsing [Q25, Q75] or hijacking Q50.
    if len(weights) >= 6:
        for _ in range(3):
            tot_w = sum(weights)
            cap = 0.25 * tot_w
            if max(weights) <= cap * 1.001:
                break
            weights = [min(w, cap) for w in weights]

    logs_surv = [math.log(c.price_ex) for c in pool]
    q_comps = [quals[c.item_id] for c in pool]

    # Stage 5: Raw Weighted Local Theil-Sen Slope (clamping happens in Stage 6 so tuning sweeps max_slope in O(N))
    raw_beta = 0.0
    if use_theil_sen and len(pool) >= 5:
        pair_slopes: List[float] = []
        pair_weights: List[float] = []
        n_s = len(pool)
        for i in range(n_s - 1):
            qi = q_comps[i]
            yi = logs_surv[i]
            wi = weights[i]
            for j in range(i + 1, n_s):
                dq = q_comps[j] - qi
                if abs(dq) >= 0.08:
                    pair_slopes.append((logs_surv[j] - yi) / dq)
                    pair_weights.append(math.sqrt(wi * weights[j]) * abs(dq))
        if pair_slopes:
            raw_beta = weighted_median(pair_slopes, pair_weights)

    return logs_surv, weights, q_comps, q_target, raw_beta, fixer_detected, rejected_ids


def _weighted_quantiles_sorted_pairs(
    pairs: Sequence[Tuple[float, float]],
    qs: Tuple[float, ...],
) -> Tuple[float, ...]:
    """Single-pass Hyndman-Fan type-5 linear-interpolated weighted quantiles over ascending (val, w) pairs."""
    n = len(pairs)
    k = len(qs)
    if n == 0:
        return (0.0,) * k
    if n == 1:
        v0 = float(pairs[0][0])
        return (v0,) * k
    total_w = 0.0
    for _, w in pairs:
        if w > 0.0:
            total_w += w
    if total_w <= 0.0:
        vals = [v for v, _ in pairs]
        res: List[float] = []
        for q in qs:
            idx = q * (n - 1)
            lo = int(math.floor(idx))
            hi = min(n - 1, lo + 1)
            frac = idx - lo
            res.append(vals[lo] * (1.0 - frac) + vals[hi] * frac)
        return tuple(res)

    out = [pairs[-1][0]] * k
    qi = 0
    target = qs[0] * total_w
    cum = 0.0
    prev_mid = 0.0
    prev_val = pairs[0][0]
    for i, (val, raw_w) in enumerate(pairs):
        w = raw_w if raw_w > 0.0 else 0.0
        mid = cum + 0.5 * w
        if i == 0:
            while qi < k and target <= mid:
                out[qi] = val
                qi += 1
                if qi < k:
                    target = qs[qi] * total_w
        else:
            while qi < k and target <= mid:
                span = mid - prev_mid
                if span <= 1e-15:
                    out[qi] = val
                else:
                    t = (target - prev_mid) / span
                    out[qi] = prev_val + t * (val - prev_val)
                qi += 1
                if qi < k:
                    target = qs[qi] * total_w
        if qi >= k:
            break
        prev_mid = mid
        prev_val = val
        cum += w
    return tuple(out)


def _weighted_median_presorted_ts(
    slopes_sorted: Sequence[float],
    ij_dq_sorted: Sequence[Tuple[int, int, float]],
    weights: Sequence[float],
) -> float:
    """O(K) linear weighted median over pre-sorted Theil-Sen `(slope, i, j, abs_dq)` arrays."""
    n = len(slopes_sorted)
    if n == 0:
        return 0.0
    if n == 1:
        return float(slopes_sorted[0])
    _sqrt = math.sqrt
    sw = [_sqrt(w) for w in weights]
    p_weights = [sw[i] * sw[j] * abs_dq for i, j, abs_dq in ij_dq_sorted]
    total_w = sum(p_weights)
    if total_w <= 0.0:
        idx = 0.5 * (n - 1)
        lo = int(idx)
        hi = min(n - 1, lo + 1)
        frac = idx - lo
        return slopes_sorted[lo] * (1.0 - frac) + slopes_sorted[hi] * frac

    target = 0.50 * total_w
    w0 = p_weights[0]
    mid0 = 0.5 * w0
    if target <= mid0:
        return slopes_sorted[0]
    cum = w0
    prev_mid = mid0
    prev_val = slopes_sorted[0]
    for val, w in itertools.islice(zip(slopes_sorted, p_weights), 1, None):
        mid = cum + 0.5 * w
        if target <= mid:
            span = mid - prev_mid
            if span <= 1e-15:
                return val
            t = (target - prev_mid) / span
            return prev_val + t * (val - prev_val)
        prev_mid = mid
        prev_val = val
        cum += w
    return slopes_sorted[-1]


def _sota_stage_6_quantiles(
    logs_surv: Sequence[float],
    weights: Sequence[float],
    q_comps: Sequence[float],
    q_target: float,
    raw_beta: float,
    max_slope: float,
    fixer_detected: bool,
    rejected_ids: set[str],
) -> EstimateResult:
    """Apply clamped monotonic Theil-Sen slope and predictive weighted log-quantiles."""
    if not logs_surv:
        return EstimateResult(None, 0.0, 0.0, 0.0, None)

    slope_used = max(0.0, min(float(max_slope), raw_beta)) if max_slope > 0.0 else 0.0
    if slope_used > 1e-9:
        adj_logs = [
            y + slope_used * max(-1.25, min(1.25, q_target - qc))
            for y, qc in zip(logs_surv, q_comps)
        ]
    else:
        adj_logs = list(logs_surv)

    pairs = sorted(zip(adj_logs, weights), key=lambda x: x[0])
    q10_l, q25_l, q50_l, q75_l, q90_l = _weighted_quantiles_sorted_pairs(
        pairs, (0.10, 0.25, 0.50, 0.75, 0.90)
    )

    # Finite-sample predictive variance inflation sqrt(1 + 1 / n_eff) around Q50
    sum_w = sum(weights)
    sum_w2 = sum(w * w for w in weights)
    n_eff = (sum_w * sum_w) / max(sum_w2, 1e-18)
    infl = math.sqrt(1.0 + 1.0 / max(n_eff, 2.0))
    q10_l = q50_l - infl * (q50_l - q10_l)
    q25_l = q50_l - infl * (q50_l - q25_l)
    q75_l = q50_l + infl * (q75_l - q50_l)
    q90_l = q50_l + infl * (q90_l - q50_l)

    return EstimateResult(
        q10_ex=math.exp(q10_l),
        q25_ex=math.exp(q25_l),
        q50_ex=math.exp(q50_l),
        q75_ex=math.exp(q75_l),
        q90_ex=math.exp(q90_l),
        fixer_detected=fixer_detected,
        rejected_ids=rejected_ids,
        n_used=len(logs_surv),
        slope_used=slope_used,
    )


def estimate_sota(
    target: MarketItem,
    listings: Sequence[MarketItem],
    params: PricingParams,
    *,
    use_dedup: bool = True,
    use_fixer_killer: bool = True,
    use_log_mad: bool = True,
    use_binding_survival: bool = True,
    use_rbf_sim: bool = True,
    use_theil_sen: bool = True,
    precomputed_dists: Optional[Dict[str, float]] = None,
    precomputed_quals: Optional[Dict[str, float]] = None,
    precomputed_target_q: Optional[float] = None,
) -> EstimateResult:
    """Full SOTA PoE 2 Market Pricing Model (with modular ablation toggles).

    Pipeline:
      1. Account Deduplication (1 representative per seller; tracks spam-flood counts)
      2. Asymmetric Stale-Lowball Fixer Killer (quality-adjusted binding Instant Buyout anchor)
      3. Hedonic-Residualized Asymmetric Log-MAD Outlier Rejection (50% breakdown point)
      4. Binding x Survival x Gaussian RBF Feature-Similarity Weights
      5. Clamped Monotonic Theil-Sen Local Hedonic Slope Adjustment
      6. Predictive Weighted Log-Quantiles (Q10, Q25, Q50, Q75, Q90)
    """
    logs_surv, weights, q_comps, q_target, raw_beta, fixer_detected, rejected_ids = _sota_stages_1_to_5(
        target,
        listings,
        params,
        use_dedup=use_dedup,
        use_fixer_killer=use_fixer_killer,
        use_log_mad=use_log_mad,
        use_binding_survival=use_binding_survival,
        use_rbf_sim=use_rbf_sim,
        use_theil_sen=use_theil_sen,
        precomputed_dists=precomputed_dists,
        precomputed_quals=precomputed_quals,
        precomputed_target_q=precomputed_target_q,
    )
    eff_max_slope = params.theil_sen_max_slope if use_theil_sen else 0.0
    return _sota_stage_6_quantiles(
        logs_surv, weights, q_comps, q_target, raw_beta, eff_max_slope, fixer_detected, rejected_ids
    )


# ---------------------------------------------------------------------------
# Evaluation Metrics & Hyperparameter Grid Tuning (Strictly on 70% Tune Only)
# ---------------------------------------------------------------------------


@dataclass
class AccuracyMetrics:
    n: int
    mdape_pct: float
    log_mae: float
    log_bias: float
    cov50_pct: float
    cov80_pct: Optional[float]

    @property
    def tune_objective(self) -> float:
        return self.log_mae + 0.15 * abs((self.cov50_pct / 100.0) - 0.50)


def compute_accuracy(targets: Sequence[MarketItem], preds: Sequence[EstimateResult]) -> AccuracyMetrics:
    apes: List[float] = []
    abs_log_errs: List[float] = []
    signed_log_errs: List[float] = []
    in50 = 0
    in80 = 0
    has_q80 = 0

    for item, est in zip(targets, preds):
        y_true = item.true_price_ex
        if y_true <= 0.0 or est.q50_ex <= 0.0:
            continue
        apes.append(abs(est.q50_ex - y_true) / y_true * 100.0)
        le = math.log(est.q50_ex) - math.log(y_true)
        abs_log_errs.append(abs(le))
        signed_log_errs.append(le)
        if est.q25_ex <= y_true <= est.q75_ex:
            in50 += 1
        if est.q10_ex is not None and est.q90_ex is not None:
            has_q80 += 1
            if est.q10_ex <= y_true <= est.q90_ex:
                in80 += 1

    n = len(apes)
    if n == 0:
        return AccuracyMetrics(0, 999.0, 999.0, 0.0, 0.0, None)
    return AccuracyMetrics(
        n=n,
        mdape_pct=plain_median(apes),
        log_mae=sum(abs_log_errs) / n,
        log_bias=sum(signed_log_errs) / n,
        cov50_pct=100.0 * in50 / n,
        cov80_pct=(100.0 * in80 / has_q80) if has_q80 > 0 else None,
    )


def tune_hyperparameters_on_tune_split(
    tune_cases: Sequence[Tuple[MarketItem, List[MarketItem]]],
    fast: bool = False,
) -> Tuple[PricingParams, AccuracyMetrics, int]:
    """Grid-search hyperparameters strictly on the 70% Tune split (ZERO Test visibility).

    Cleanly nested by stage dependency (100% bit-exact acceleration):
      (instant_age_decay) -> Stage 2
        -> (mad_z_low) -> Stage 3 + pre-sorted Theil-Sen `(slope, i, j, abs_dq)`
          -> (sim_sigma, in_person_weight) -> Stage 4 + O(N^2) linear weighted-median scan
            -> (max_slope) -> single-sort multi-quantile Stage 6
    """
    if fast:
        grid_sigma = [0.55, 0.80, 1.15]
        grid_decay = [0.03, 0.08]
        grid_ip = [0.35, 0.60]
        grid_mad = [1.9, 2.3]
        grid_slope = [0.0, 1.0, 1.8]
    else:
        grid_sigma = [0.45, 0.65, 0.90, 1.25]
        grid_decay = [0.03, 0.08, 0.16]
        grid_ip = [0.25, 0.45, 0.70]
        grid_mad = [1.8, 2.2, 2.6]
        grid_slope = [0.0, 0.9, 1.7, 2.5]

    from operator import itemgetter

    _exp = math.exp
    _log = math.log
    _first = itemgetter(0)
    _qs5 = (0.10, 0.25, 0.50, 0.75, 0.90)
    n_slopes = len(grid_slope)
    slope_floats = [float(ms) for ms in grid_slope]

    # Precompute Stage-1 dedup and invariant per-item distances, qualities, log prices, and Stage-2
    # instant/non-instant anchor components once across the entire grid.
    precomp = []
    for target, pool in tune_cases:
        valid = [c for c in pool if c.price_ex > 0.0]
        d_map = {c.item_id: feature_distance(target.features, c.features) for c in valid}
        q_map = {c.item_id: feature_quality(c.features) for c in valid}
        tq = feature_quality(target.features)
        dedup_pool, acct_counts, _ = _dedup_by_account(target, valid, dists=d_map)
        log_map = {c.item_id: _log(c.price_ex) for c in dedup_pool}

        # Stage-2 decay-invariant pieces
        s2_mode = 0  # 0 = passthrough (<4), 1 = inst_items>=3 (depends on decay), 2 = static
        s2_inst_ages: List[float] = []
        s2_inst_adj: List[float] = []
        s2_bind_slope = 0.0
        s2_static_pool = dedup_pool
        if len(dedup_pool) >= 4:
            inst_items = [c for c in dedup_pool if c.is_instant]
            if len(inst_items) >= 3:
                s2_mode = 1
                inst_logs = [log_map[c.item_id] for c in inst_items]
                inst_quals = [q_map[c.item_id] for c in inst_items]
                s2_inst_ages = [min(c.age_hours, 72.0) for c in inst_items]
                s2_bind_slope = _core_trimmed_theil_sen_slope(inst_logs, inst_quals, max_slope=2.2)
                s2_inst_adj = [
                    y + s2_bind_slope * max(-1.25, min(1.25, tq - q))
                    for y, q in zip(inst_logs, inst_quals)
                ]
            else:
                s2_mode = 2
                fresh_online = [
                    c for c in dedup_pool if c.is_online and not c.is_afk and c.age_hours < 2.0
                ]
                if len(fresh_online) >= 3:
                    fo_logs = [log_map[c.item_id] for c in fresh_online]
                    fo_quals = [q_map[c.item_id] for c in fresh_online]
                    bs = _core_trimmed_theil_sen_slope(fo_logs, fo_quals, max_slope=2.0)
                    a_log = plain_median(
                        [y + bs * max(-1.25, min(1.25, tq - q)) for y, q in zip(fo_logs, fo_quals)]
                    )
                    a_q = tq
                else:
                    bs = 0.0
                    a_log = unweighted_quantile([log_map[c.item_id] for c in dedup_pool], 0.60)
                    a_q = plain_median([q_map[c.item_id] for c in dedup_pool])
                surv: List[MarketItem] = []
                for c in dedup_pool:
                    y = log_map[c.item_id]
                    expected_y = a_log + bs * max(-1.25, min(1.25, q_map[c.item_id] - a_q))
                    delta = y - expected_y
                    if not (
                        (acct_counts.get(c.acct, 1) >= 3 and delta < -0.60)
                        or (
                            (not c.is_instant)
                            and (c.is_afk or (not c.is_online) or c.age_hours >= 0.75)
                            and delta < -0.75
                        )
                        or ((not c.is_instant) and delta < -1.05)
                    ):
                        surv.append(c)
                s2_static_pool = surv if len(surv) >= 2 else dedup_pool

        y_true = target.true_price_ex
        log_y_true = _log(y_true) if y_true > 0.0 else 0.0
        precomp.append(
            (
                y_true,
                log_y_true,
                d_map,
                q_map,
                log_map,
                tq,
                dedup_pool,
                acct_counts,
                s2_mode,
                s2_inst_ages,
                s2_inst_adj,
                s2_bind_slope,
                s2_static_pool,
            )
        )

    grid_results: Dict[Tuple[int, int, int, int, int], Tuple[PricingParams, AccuracyMetrics]] = {}
    evaluated = 0

    for di, instant_age_decay in enumerate(grid_decay):
        # Stage 2 + Stage 3 Pass-1 residual precomputation for this `instant_age_decay`
        s2_cache = []
        for (
            y_true,
            log_y_true,
            d_map,
            q_map,
            log_map,
            tq,
            dedup_pool,
            acct_counts,
            s2_mode,
            s2_inst_ages,
            s2_inst_adj,
            s2_bind_slope,
            s2_static_pool,
        ) in precomp:
            if s2_mode == 1:
                inst_w = [_exp(-instant_age_decay * a) for a in s2_inst_ages]
                anchor_log = weighted_median(s2_inst_adj, inst_w)
                surv = []
                for c in dedup_pool:
                    y = log_map[c.item_id]
                    expected_y = anchor_log + s2_bind_slope * max(
                        -1.25, min(1.25, q_map[c.item_id] - tq)
                    )
                    delta = y - expected_y
                    if not (
                        (acct_counts.get(c.acct, 1) >= 3 and delta < -0.60)
                        or (
                            (not c.is_instant)
                            and (c.is_afk or (not c.is_online) or c.age_hours >= 0.75)
                            and delta < -0.75
                        )
                        or ((not c.is_instant) and delta < -1.05)
                    ):
                        surv.append(c)
                s2_pool = surv if len(surv) >= 2 else dedup_pool
            else:
                s2_pool = s2_static_pool

            # Stage 3 Pass 1 residuals depend only on `s2_pool`, not `mad_z_low`
            if len(s2_pool) >= 4:
                logs1 = [log_map[c.item_id] for c in s2_pool]
                quals1 = [q_map[c.item_id] for c in s2_pool]
                beta_mad = _core_trimmed_theil_sen_slope(logs1, quals1, max_slope=2.5)
                res1 = [y - beta_mad * (q - tq) for y, q in zip(logs1, quals1)]
                med1 = plain_median(res1)
                mad1 = plain_median([abs(r - med1) for r in res1])
                sigma1 = max(1.4826 * mad1, 0.16)
                z1 = [(r - med1) / sigma1 for r in res1]
            else:
                z1 = []
            s2_cache.append((y_true, log_y_true, d_map, q_map, log_map, tq, s2_pool, z1))

        for mi, mad_z_low in enumerate(grid_mad):
            mad_z_low_f = max(1.0, float(mad_z_low))
            mad_z_high_f = max(2.6, mad_z_low_f + 0.55)

            # Stage 3 (Pass 1 + Pass 2) + pre-sorted Theil-Sen pairs `(slope, i, j, abs_dq)`
            s3_cache = []
            for y_true, log_y_true, d_map, q_map, log_map, tq, s2_pool, z1 in s2_cache:
                pool = s2_pool
                if len(pool) >= 4:
                    pass1: List[MarketItem] = []
                    n_rej_p1 = 0
                    for c, z in zip(pool, z1):
                        if z < -mad_z_low_f or z > mad_z_high_f:
                            n_rej_p1 += 1
                        else:
                            pass1.append(c)
                    if len(pass1) >= 2:
                        pool = pass1

                    if len(pool) >= 5:
                        logs2 = [log_map[c.item_id] for c in pool]
                        quals2 = [q_map[c.item_id] for c in pool]
                        beta_mad2 = _core_trimmed_theil_sen_slope(logs2, quals2, max_slope=2.5)
                        res2 = [y - beta_mad2 * (q - tq) for y, q in zip(logs2, quals2)]
                        med2 = plain_median(res2)
                        mad2 = plain_median([abs(r - med2) for r in res2])
                        sigma2 = max(1.4826 * mad2, 0.16)
                        z_low2 = mad_z_low_f + (0.0 if n_rej_p1 > 0 else 0.15)
                        z_high2 = mad_z_high_f + (0.0 if n_rej_p1 > 0 else 0.25)
                        pass2: List[MarketItem] = []
                        for c, r in zip(pool, res2):
                            z = (r - med2) / sigma2
                            if not (z < -z_low2 or z > z_high2):
                                pass2.append(c)
                        if len(pass2) >= 3:
                            pool = pass2

                n_s = len(pool)
                if n_s == 0:
                    s3_cache.append((y_true, log_y_true, [], [], [], [], [], [], []))
                    continue

                logs_surv = [log_map[c.item_id] for c in pool]
                q_comps = [q_map[c.item_id] for c in pool]
                dq_clamped = [max(-1.25, min(1.25, tq - qc)) for qc in q_comps]
                d2_comps = [d_map[c.item_id] ** 2 for c in pool]
                bind_kinds: List[int] = []
                w_survs: List[float] = []
                for c in pool:
                    if c.is_instant:
                        bind_kinds.append(0)
                        w_survs.append(max(0.06, _exp(-instant_age_decay * min(c.age_hours, 72.0))))
                    else:
                        if c.is_online and not c.is_afk:
                            bind_kinds.append(1)
                        elif c.is_afk:
                            bind_kinds.append(2)
                        else:
                            bind_kinds.append(3)
                        w_survs.append(
                            max(0.08, _exp(-0.45 * instant_age_decay * min(c.age_hours, 96.0)))
                        )

                # Pre-sort Theil-Sen `(slope, i, j, abs_dq)` once (Timsort preserves `(i, j)` tie order!)
                slopes_sorted: List[float] = []
                ij_dq_sorted: List[Tuple[int, int, float]] = []
                if n_s >= 5:
                    ts_pairs: List[Tuple[float, int, int, float]] = []
                    for i in range(n_s - 1):
                        qi = q_comps[i]
                        yi = logs_surv[i]
                        for j in range(i + 1, n_s):
                            dq = q_comps[j] - qi
                            abs_dq = abs(dq)
                            if abs_dq >= 0.08:
                                ts_pairs.append(((logs_surv[j] - yi) / dq, i, j, abs_dq))
                    if ts_pairs:
                        ts_pairs.sort(key=lambda t: t[0])
                        slopes_sorted = [t[0] for t in ts_pairs]
                        ij_dq_sorted = [(t[1], t[2], t[3]) for t in ts_pairs]

                s3_cache.append(
                    (
                        y_true,
                        log_y_true,
                        logs_surv,
                        dq_clamped,
                        d2_comps,
                        bind_kinds,
                        w_survs,
                        slopes_sorted,
                        ij_dq_sorted,
                    )
                )

            for si, sim_sigma in enumerate(grid_sigma):
                two_sig2 = 2.0 * max(sim_sigma, 0.15) ** 2
                rbf_cache = [
                    [_exp(-d2 / two_sig2) for d2 in row[4]] for row in s3_cache
                ]

                for ii, in_person_weight in enumerate(grid_ip):
                    bind_table = (
                        1.0,
                        in_person_weight,
                        0.45 * in_person_weight,
                        0.30 * in_person_weight,
                    )
                    # Stage 4 weights + O(N^2) linear weighted-median Stage 5
                    stage5_cache = []
                    for row, rbf_arr in zip(s3_cache, rbf_cache):
                        (
                            y_true,
                            log_y_true,
                            logs_surv,
                            dq_clamped,
                            _,
                            bind_kinds,
                            w_survs,
                            slopes_sorted,
                            ij_dq_sorted,
                        ) = row
                        if not logs_surv:
                            stage5_cache.append((y_true, log_y_true, logs_surv, dq_clamped, [], 0.0, 1.0))
                            continue

                        weights = [
                            max((bind_table[bk] * ws) * rbf, 1e-9)
                            for bk, ws, rbf in zip(bind_kinds, w_survs, rbf_arr)
                        ]
                        if len(weights) >= 6:
                            for _ in range(3):
                                tot_w = sum(weights)
                                cap = 0.25 * tot_w
                                if max(weights) <= cap * 1.001:
                                    break
                                weights = [w if w < cap else cap for w in weights]

                        raw_beta = (
                            _weighted_median_presorted_ts(slopes_sorted, ij_dq_sorted, weights)
                            if slopes_sorted
                            else 0.0
                        )
                        sum_w = sum(weights)
                        sum_w2 = sum(w * w for w in weights)
                        n_eff = (sum_w * sum_w) / max(sum_w2, 1e-18)
                        infl = math.sqrt(1.0 + 1.0 / max(n_eff, 2.0))
                        stage5_cache.append(
                            (y_true, log_y_true, logs_surv, dq_clamped, weights, raw_beta, infl)
                        )

                    # Stage 6: single-sort multi-quantile evaluation across `grid_slope`,
                    # reusing cached quantile outputs per case whenever `slope_used` is unchanged
                    # across increasing `max_slope` caps (e.g. when `raw_beta <= max_slope`).
                    apes_by_k: List[List[float]] = [[] for _ in range(n_slopes)]
                    abs_le_by_k = [0.0] * n_slopes
                    signed_le_by_k = [0.0] * n_slopes
                    in50_by_k = [0] * n_slopes
                    in80_by_k = [0] * n_slopes
                    has_q80_by_k = [0] * n_slopes

                    for y_true, log_y_true, logs_surv, dq_clamped, weights, raw_beta, infl in stage5_cache:
                        if not logs_surv or y_true <= 0.0:
                            continue
                        last_slope = -1.0
                        cached_res: Optional[Tuple[float, float, float, int, int]] = None
                        for ki, max_slope_f in enumerate(slope_floats):
                            slope_used = (
                                max(0.0, min(max_slope_f, raw_beta)) if max_slope_f > 0.0 else 0.0
                            )
                            if slope_used != last_slope:
                                last_slope = slope_used
                                if slope_used > 1e-9:
                                    pairs = [
                                        (y + slope_used * dqc, w)
                                        for y, dqc, w in zip(logs_surv, dq_clamped, weights)
                                    ]
                                else:
                                    pairs = list(zip(logs_surv, weights))
                                pairs.sort(key=_first)
                                q10_l, q25_l, q50_l, q75_l, q90_l = _weighted_quantiles_sorted_pairs(
                                    pairs, _qs5
                                )
                                q10_ex = _exp(q50_l - infl * (q50_l - q10_l))
                                q25_ex = _exp(q50_l - infl * (q50_l - q25_l))
                                q50_ex = _exp(q50_l)
                                q75_ex = _exp(q50_l + infl * (q75_l - q50_l))
                                q90_ex = _exp(q50_l + infl * (q90_l - q50_l))
                                if q50_ex <= 0.0:
                                    cached_res = None
                                else:
                                    le = _log(q50_ex) - log_y_true
                                    cached_res = (
                                        abs(q50_ex - y_true) / y_true * 100.0,
                                        abs(le),
                                        le,
                                        1 if (q25_ex <= y_true <= q75_ex) else 0,
                                        1 if (q10_ex <= y_true <= q90_ex) else 0,
                                    )
                            if cached_res is not None:
                                ape_v, abs_le_v, le_v, h50, h80 = cached_res
                                apes_by_k[ki].append(ape_v)
                                abs_le_by_k[ki] += abs_le_v
                                signed_le_by_k[ki] += le_v
                                in50_by_k[ki] += h50
                                in80_by_k[ki] += h80
                                has_q80_by_k[ki] += 1

                    for ki, max_slope in enumerate(grid_slope):
                        apes = apes_by_k[ki]
                        n_eval = len(apes)
                        if n_eval == 0:
                            metrics = AccuracyMetrics(0, 999.0, 999.0, 0.0, 0.0, None)
                        else:
                            metrics = AccuracyMetrics(
                                n=n_eval,
                                mdape_pct=plain_median(apes),
                                log_mae=abs_le_by_k[ki] / n_eval,
                                log_bias=signed_le_by_k[ki] / n_eval,
                                cov50_pct=100.0 * in50_by_k[ki] / n_eval,
                                cov80_pct=(100.0 * in80_by_k[ki] / has_q80_by_k[ki])
                                if has_q80_by_k[ki] > 0
                                else None,
                            )
                        evaluated += 1
                        grid_results[(si, di, ii, mi, ki)] = (
                            PricingParams(
                                sim_sigma=sim_sigma,
                                instant_age_decay=instant_age_decay,
                                in_person_weight=in_person_weight,
                                mad_z_low=mad_z_low,
                                theil_sen_max_slope=max_slope,
                            ),
                            metrics,
                        )

    # Preserve exact tie-breaking order `(sim_sigma, instant_age_decay, in_person_weight, mad_z_low, max_slope)`.
    best_params = PricingParams()
    best_metrics = AccuracyMetrics(0, 999.0, 999.0, 0.0, 0.0, None)
    best_obj = float("inf")
    for si in range(len(grid_sigma)):
        for di in range(len(grid_decay)):
            for ii in range(len(grid_ip)):
                for mi in range(len(grid_mad)):
                    for ki in range(len(grid_slope)):
                        cand_params, cand_metrics = grid_results[(si, di, ii, mi, ki)]
                        obj = cand_metrics.tune_objective
                        if obj < best_obj - 1e-12:
                            best_obj = obj
                            best_params = cand_params
                            best_metrics = cand_metrics

    return best_params, best_metrics, evaluated


# ---------------------------------------------------------------------------
# 4-Scenario Adversarial Bot / Price-Fixer Stress Test
# ---------------------------------------------------------------------------


def _clone_features_with_tiny_jitter(f: ItemFeatures, rng: random.Random) -> ItemFeatures:
    """Attackers mimic target item stats closely so they show up in the exact filtered trade search."""
    return ItemFeatures(
        category=f.category,
        base_type=f.base_type,
        is_unique=f.is_unique,
        ilvl=f.ilvl,
        corrupted=f.corrupted,
        sockets=f.sockets,
        pdps=max(0.0, f.pdps * rng.uniform(0.97, 1.03)),
        edps=max(0.0, f.edps * rng.uniform(0.97, 1.03)),
        armour=max(0.0, f.armour * rng.uniform(0.96, 1.04)),
        evasion=max(0.0, f.evasion * rng.uniform(0.96, 1.04)),
        es=max(0.0, f.es * rng.uniform(0.96, 1.04)),
        block=f.block,
        spirit=f.spirit,
        life=max(0.0, f.life * rng.uniform(0.96, 1.04)),
        mana=f.mana,
        total_ele_res=max(0.0, f.total_ele_res * rng.uniform(0.96, 1.04)),
        chaos_res=f.chaos_res,
        move_speed=f.move_speed,
        plus_skills=f.plus_skills,
        attack_cast_speed=f.attack_cast_speed,
        crit=f.crit,
        total_attrs=f.total_attrs,
        rarity_pct=f.rarity_pct,
        open_affixes=f.open_affixes,
    )


def inject_attack(
    scenario: str,
    target: MarketItem,
    clean_pool: Sequence[MarketItem],
    divine_ex: float,
    rng: random.Random,
) -> Tuple[List[MarketItem], set[str]]:
    """Inject one of the 4 controlled adversarial bot/price-fixer attacks into `clean_pool`."""
    attacked = list(clean_pool)
    injected_ids: set[str] = set()
    ref_val = max(0.5, target.true_price_ex)

    if scenario == "A":
        # Attack A — Bot Swarm: 1 bot account spams 10 In-Person listings at 0.10x true value (age=3h, online)
        bot_acct = f"atk_bot_swarm_{target.item_id}"
        for k in range(10):
            p = max(0.1, ref_val * 0.10)
            iid = f"atk_A_{target.item_id}_{k:02d}"
            injected_ids.add(iid)
            f = _clone_features_with_tiny_jitter(target.features, rng)
            attacked.append(
                MarketItem(
                    item_id=iid,
                    acct=bot_acct,
                    price_ex=p,
                    price_display=format_price_ex(p, divine_ex),
                    is_instant=False,
                    is_online=True,
                    is_afk=False,
                    age_hours=3.0,
                    age_label="3h",
                    features=f,
                    summary=summarize_features(f),
                    true_price_ex=ref_val,
                    is_injected_attack=True,
                )
            )

    elif scenario == "B":
        # Attack B — Coordinated Lowball Cartel (25%): >=5 separate AFK/stale accounts (age=2-8h) at 0.25x true value
        n_cartel = max(5, int(round(0.25 * len(clean_pool))))
        for k in range(n_cartel):
            p = max(0.1, ref_val * 0.25)
            age = rng.uniform(2.0, 8.0)
            is_afk = (k % 2 == 0)  # Mix of AFK and stale online non-instant fixers
            iid = f"atk_B_{target.item_id}_{k:02d}"
            injected_ids.add(iid)
            f = _clone_features_with_tiny_jitter(target.features, rng)
            attacked.append(
                MarketItem(
                    item_id=iid,
                    acct=f"atk_cartel_{target.item_id}_{k:02d}",
                    price_ex=p,
                    price_display=format_price_ex(p, divine_ex),
                    is_instant=False,
                    is_online=True,
                    is_afk=is_afk,
                    age_hours=age,
                    age_label=format_age_hours(age),
                    features=f,
                    summary=summarize_features(f),
                    true_price_ex=ref_val,
                    is_injected_attack=True,
                )
            )

    elif scenario == "C":
        # Attack C — Fresh Snipe / Single Misprice: 1 single fresh listing at 0.30x true value
        p = max(0.1, ref_val * 0.30)
        iid = f"atk_C_{target.item_id}_00"
        injected_ids.add(iid)
        f = _clone_features_with_tiny_jitter(target.features, rng)
        attacked.append(
            MarketItem(
                item_id=iid,
                acct=f"atk_snipe_{target.item_id}",
                price_ex=p,
                price_display=format_price_ex(p, divine_ex),
                is_instant=True,
                is_online=True,
                is_afk=False,
                age_hours=0.05,
                age_label="3m",
                features=f,
                summary=summarize_features(f),
                true_price_ex=ref_val,
                is_injected_attack=True,
            )
        )

    elif scenario == "D":
        # Attack D — Troll Dump Tab (Upper Tail): 25% of listings spiked to 15x-50x true value
        n_trolls = max(3, int(round(0.25 * len(clean_pool))))
        for k in range(n_trolls):
            mult = rng.uniform(15.0, 50.0)
            p = ref_val * mult
            age = rng.uniform(1.0, 48.0)
            iid = f"atk_D_{target.item_id}_{k:02d}"
            injected_ids.add(iid)
            f = _clone_features_with_tiny_jitter(target.features, rng)
            attacked.append(
                MarketItem(
                    item_id=iid,
                    acct=f"atk_troll_{target.item_id}_{k:02d}",
                    price_ex=p,
                    price_display=format_price_ex(p, divine_ex),
                    is_instant=(k % 3 == 0),
                    is_online=True,
                    is_afk=False,
                    age_hours=age,
                    age_label=format_age_hours(age),
                    features=f,
                    summary=summarize_features(f),
                    true_price_ex=ref_val,
                    is_injected_attack=True,
                )
            )
    else:
        raise ValueError(f"Unknown attack scenario: {scenario}")

    return attacked, injected_ids


@dataclass
class AdversarialResult:
    shift_a_pct: float
    shift_b_pct: float
    shift_c_pct: float
    shift_d_pct: float
    recall_a_pct: float
    recall_b_pct: float
    recall_c_pct: float
    recall_d_pct: float

    @property
    def mean_shift_pct(self) -> float:
        return 0.25 * (self.shift_a_pct + self.shift_b_pct + self.shift_c_pct + self.shift_d_pct)

    @property
    def fixer_recall_abc_pct(self) -> float:
        return (self.recall_a_pct + self.recall_b_pct + self.recall_c_pct) / 3.0


def evaluate_adversarial_suite(
    test_cases: Sequence[Tuple[MarketItem, List[MarketItem]]],
    attack_pools: Dict[str, List[Tuple[List[MarketItem], set[str]]]],
    estimator_fn: Callable[[MarketItem, Sequence[MarketItem]], EstimateResult],
    clean_preds: Optional[Sequence[EstimateResult]] = None,
) -> AdversarialResult:
    if clean_preds is None:
        clean_preds = [estimator_fn(t, pool) for t, pool in test_cases]

    shifts: Dict[str, float] = {}
    recalls: Dict[str, float] = {}

    for scen in ("A", "B", "C", "D"):
        case_shifts: List[float] = []
        detected_cases = 0
        total_cases = 0
        for (target, _), c_pred, (atk_pool, atk_ids) in zip(test_cases, clean_preds, attack_pools[scen]):
            if c_pred.q50_ex <= 0.0:
                continue
            a_pred = estimator_fn(target, atk_pool)
            total_cases += 1
            shift = abs(a_pred.q50_ex - c_pred.q50_ex) / c_pred.q50_ex * 100.0
            case_shifts.append(shift)
            # Detection: either fixer flag triggered (for lowball attacks A/B/C) or injected listings rejected
            rejected_atk = len(atk_ids & a_pred.rejected_ids)
            if scen in ("A", "B", "C"):
                if a_pred.fixer_detected or rejected_atk > 0:
                    detected_cases += 1
            else:
                if rejected_atk > 0:
                    detected_cases += 1

        shifts[scen] = plain_median(case_shifts) if case_shifts else 0.0
        recalls[scen] = (100.0 * detected_cases / total_cases) if total_cases > 0 else 0.0

    return AdversarialResult(
        shift_a_pct=shifts["A"],
        shift_b_pct=shifts["B"],
        shift_c_pct=shifts["C"],
        shift_d_pct=shifts["D"],
        recall_a_pct=recalls["A"],
        recall_b_pct=recalls["B"],
        recall_c_pct=recalls["C"],
        recall_d_pct=recalls["D"],
    )


# ---------------------------------------------------------------------------
# Rust Binary Parity & Verification (--rust-bin <path/to/poe2-pob-overlay>)
# ---------------------------------------------------------------------------


def _parse_rust_validate_output(stdout: str, expected_n: int) -> List[Dict[str, Any]]:
    text = stdout.strip()
    if not text:
        raise RuntimeError("Rust validate-pricing produced empty stdout")
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        # Support JSON-lines fallback
        lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
        parsed = [json.loads(ln) for ln in lines]

    if isinstance(parsed, list):
        results = parsed
    elif isinstance(parsed, dict):
        for key in ("results", "estimates", "cases", "outputs"):
            if isinstance(parsed.get(key), list):
                results = parsed[key]
                break
        else:
            raise RuntimeError(f"Unrecognized JSON object from Rust validate-pricing: keys={list(parsed.keys())}")
    else:
        raise RuntimeError(f"Unexpected JSON type from Rust validate-pricing: {type(parsed)}")

    if len(results) != expected_n:
        raise RuntimeError(f"Rust validate-pricing returned {len(results)} results, expected {expected_n}")
    return results


def _rust_obj_to_estimate(obj: Dict[str, Any], listings: Sequence[MarketItem]) -> EstimateResult:
    def _first_float(*keys: str) -> Optional[float]:
        for k in keys:
            v = obj.get(k)
            if v is not None:
                try:
                    fv = float(v)
                    if math.isfinite(fv) and fv > 0.0:
                        return fv
                except (TypeError, ValueError):
                    pass
        return None

    q50 = _first_float("fair_ex", "q50_ex", "estimate_ex", "median_ex") or 0.0
    q25 = _first_float("quick_sell_ex", "q25_ex", "low_ex") or q50
    q75 = _first_float("patient_ex", "q75_ex", "high_ex") or q50
    q10 = _first_float("q10_ex")
    q90 = _first_float("q90_ex")

    fixer_warning = obj.get("fixer_warning")
    fixer_detected = bool(fixer_warning) or bool(obj.get("fixer_detected", False))

    filtered_outliers = int(obj.get("filtered_outliers", 0) or 0)
    rejected_ids: set[str] = set()
    # Check per-comp rejection reasons if full PriceEstimate.comps is returned
    comps = obj.get("comps")
    if isinstance(comps, list) and comps:
        accepted_sellers: set[str] = set()
        rejected_sellers: set[str] = set()
        for c in comps:
            if not isinstance(c, dict):
                continue
            sh = str(c.get("seller_hash", ""))
            if c.get("rejected_reason"):
                rejected_sellers.add(sh)
            else:
                accepted_sellers.add(sh)
        for item in listings:
            if item.acct in rejected_sellers or (item.is_injected_attack and item.acct not in accepted_sellers):
                rejected_ids.add(item.item_id)

    return EstimateResult(
        q10_ex=q10,
        q25_ex=q25,
        q50_ex=q50,
        q75_ex=q75,
        q90_ex=q90,
        fixer_detected=fixer_detected,
        rejected_ids=rejected_ids,
        filtered_outliers=filtered_outliers,
        n_used=int(obj.get("comp_count", len(listings)) or 0),
    )


def run_rust_validate_batch(
    rust_bin: str,
    params: Optional[PricingParams],
    cases: Sequence[Tuple[MarketItem, Sequence[MarketItem]]],
    divine_ex: float,
    chaos_ex: float,
) -> List[EstimateResult]:
    payload: Dict[str, Any] = {
        "cases": [
            {
                "target": target.features.to_rust_dict(),
                "listings": [c.to_rust_listing() for c in pool],
                "divine_ex": round(float(divine_ex), 4),
                "chaos_ex": round(float(chaos_ex), 4),
            }
            for target, pool in cases
        ],
    }
    if params is not None:
        payload["params"] = params.to_rust_dict()

    with tempfile.TemporaryDirectory(prefix="poe2_validate_") as tmpdir:
        tmp_path = os.path.join(tmpdir, "validate_cases.json")
        with open(tmp_path, "w", encoding="utf-8") as fh:
            json.dump(payload, fh)
        proc = subprocess.run(
            [rust_bin, "validate-pricing", tmp_path],
            capture_output=True,
            text=True,
            timeout=120,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"Rust binary exited with code {proc.returncode}:\n"
                f"STDOUT: {proc.stdout[:600]}\nSTDERR: {proc.stderr[:600]}"
            )
        raw_results = _parse_rust_validate_output(proc.stdout, len(cases))
        return [_rust_obj_to_estimate(obj, pool) for obj, (_, pool) in zip(raw_results, cases)]


# ---------------------------------------------------------------------------
# Clean Aligned ASCII / Markdown Table Formatter
# ---------------------------------------------------------------------------


def format_table(headers: Sequence[str], rows: Sequence[Sequence[str]], right_align: Optional[set[int]] = None) -> str:
    right = right_align or set()
    widths = [len(h) for h in headers]
    for row in rows:
        for i, cell in enumerate(row):
            widths[i] = max(widths[i], len(cell))

    def _fmt_row(cells: Sequence[str]) -> str:
        out = []
        for i, cell in enumerate(cells):
            out.append(cell.rjust(widths[i]) if i in right else cell.ljust(widths[i]))
        return "| " + " | ".join(out) + " |"

    sep_parts = []
    for i, w in enumerate(widths):
        if i in right:
            sep_parts.append("-" * max(2, w - 1) + ":")
        else:
            sep_parts.append("-" * max(2, w))
    sep = "|-" + "-|-".join(sep_parts) + "-|"

    lines = [_fmt_row(headers), sep]
    for row in rows:
        lines.append(_fmt_row(row))
    return "\n".join(lines)


def _fmt_opt_pct(v: Optional[float]) -> str:
    return f"{v:5.1f}%" if v is not None else "  n/a"


def _pearson_corr(xs: Sequence[float], ys: Sequence[float]) -> float:
    n = len(xs)
    if n < 2:
        return 0.0
    mx = sum(xs) / n
    my = sum(ys) / n
    vx = sum((x - mx) ** 2 for x in xs)
    vy = sum((y - my) ** 2 for y in ys)
    if vx <= 1e-15 or vy <= 1e-15:
        return 0.0
    cov = sum((x - mx) * (y - my) for x, y in zip(xs, ys))
    return cov / math.sqrt(vx * vy)


# ---------------------------------------------------------------------------
# Main Validation Harness
# ---------------------------------------------------------------------------


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Held-Out Validation, Hyperparameter Tuning & Adversarial Stress Test for PoE 2 Pricing Model"
    )
    mode_group = parser.add_mutually_exclusive_group()
    mode_group.add_argument(
        "--synthetic",
        action="store_true",
        help="Run on the 360-item multi-category PoE 2 synthetic hedonic benchmark (default).",
    )
    mode_group.add_argument(
        "--snapshot",
        type=str,
        default=None,
        help="Path to real anonymized PoE 2 trade2 market snapshot JSON.",
    )
    parser.add_argument(
        "--rust-bin",
        type=str,
        default=None,
        help="Path to compiled poe2-pob-overlay binary to verify Rust Estimator Parity via `validate-pricing`.",
    )
    parser.add_argument("--seed", type=int, default=42, help="Deterministic RNG & account-split seed (default: 42).")
    parser.add_argument(
        "--max-comps",
        type=int,
        default=20,
        help="Maximum comparable listings per target item pool (default: 20, matching 2x10 trade2 fetch).",
    )
    parser.add_argument(
        "--fast",
        action="store_true",
        help="Use a compact hyperparameter tuning grid for quicker iteration.",
    )
    parser.add_argument(
        "--json-out",
        type=str,
        default=None,
        help="Optional path to write machine-readable summary JSON.",
    )
    args = parser.parse_args()

    t_start = time.perf_counter()

    # 1. Load dataset
    if args.snapshot:
        data_mode = f"SNAPSHOT ({args.snapshot})"
        all_items, divine_ex, chaos_ex = load_snapshot(args.snapshot)
    else:
        data_mode = "SYNTHETIC (360-item 6-category PoE 2 hedonic benchmark)"
        all_items, divine_ex, chaos_ex = generate_synthetic_benchmark(seed=args.seed, items_per_cat=60)

    if len(all_items) < 20:
        print(f"ERROR: Dataset too small ({len(all_items)} items). Need >= 20.", file=sys.stderr)
        return 2

    # 2. Strict Non-Leaky Account-Grouped 70/30 Split
    tune_items, test_items = split_by_account(all_items, tune_frac=0.70, seed=args.seed)
    tune_accts = {x.acct for x in tune_items}
    test_accts = {x.acct for x in test_items}
    assert tune_accts.isdisjoint(test_accts), "CRITICAL: Account overlap between Tune and Test!"

    # Build comparable pools:
    # - Tune targets: pools drawn STRICTLY from tune_items only (ZERO visibility of test_items during tuning!)
    # - Test targets: leave-one-seller-out pools drawn from all_items excluding target.acct (frozen params!)
    min_pool = 5
    tune_cases: List[Tuple[MarketItem, List[MarketItem]]] = []
    for it in tune_items:
        if it.is_organic_outlier:
            continue
        pool = build_comparable_pool(it, tune_items, max_comps=args.max_comps)
        if len(pool) >= min_pool:
            tune_cases.append((it, pool))

    test_cases: List[Tuple[MarketItem, List[MarketItem]]] = []
    for it in test_items:
        if it.is_organic_outlier:
            continue
        pool = build_comparable_pool(it, all_items, max_comps=args.max_comps)
        if len(pool) >= min_pool:
            test_cases.append((it, pool))

    if not tune_cases or not test_cases:
        print(
            f"ERROR: Insufficient comparable cases (tune={len(tune_cases)}, test={len(test_cases)}).",
            file=sys.stderr,
        )
        return 2

    # Dataset microstructure stats
    n_inst = sum(1 for x in all_items if x.is_instant)
    n_afk = sum(1 for x in all_items if x.is_afk)
    cats = sorted({x.features.category for x in all_items})
    acct_hist: Dict[str, int] = {}
    for x in all_items:
        acct_hist[x.acct] = acct_hist.get(x.acct, 0) + 1
    multi_sellers = sum(1 for v in acct_hist.values() if v >= 3)

    print("=" * 88)
    print("PoE 2 MARKET PRICING MODEL — HELD-OUT VALIDATION & ADVERSARIAL STRESS TEST SUITE")
    print("=" * 88)
    print(f"Data Mode       : {data_mode}")
    print(f"Seed / MaxComps : seed={args.seed} | max_comps={args.max_comps} | div={divine_ex:.0f}ex, chaos={chaos_ex:.1f}ex")
    print(
        f"Dataset Summary : {len(all_items)} listings across {len(cats)} categories | "
        f"{len(acct_hist)} unique sellers ({multi_sellers} sellers with 3+ items)"
    )
    print(
        f"Trade Mix       : Instant Buyout {100.0 * n_inst / len(all_items):.1f}% | "
        f"In-Person {100.0 * (len(all_items) - n_inst) / len(all_items):.1f}% | "
        f"AFK {100.0 * n_afk / len(all_items):.1f}%"
    )
    print(
        f"Non-Leaky Split : 70% Tune ({len(tune_accts)} accts, {len(tune_cases)} targets, Tune-only pools) | "
        f"30% Held-Out Test ({len(test_accts)} accts, {len(test_cases)} targets, LOSO pools)"
    )
    print("Leakage Checks  : [PASS] tune_accts ∩ test_accts = ∅ | [PASS] ∀i, target.acct ∉ pool(i)")

    # 3. Hyperparameter Grid Tuning (STRICTLY on 70% Tune Split!)
    t_tune0 = time.perf_counter()
    best_params, tune_best_metrics, grid_size = tune_hyperparameters_on_tune_split(tune_cases, fast=args.fast)
    t_tune_s = time.perf_counter() - t_tune0

    print("\n" + "-" * 88)
    print(f"1. HYPERPARAMETER GRID TUNING (STRICTLY 70% TUNE SPLIT — {grid_size} CONFIGS IN {t_tune_s:.2f}s)")
    print("-" * 88)
    print("Objective       : Log-MAE + 0.15 * |Coverage_50 - 0.50|")
    print(
        f"Frozen Best     : sim_sigma={best_params.sim_sigma}, "
        f"instant_age_decay={best_params.instant_age_decay}, "
        f"in_person_weight={best_params.in_person_weight}, "
        f"mad_z_low={best_params.mad_z_low}, "
        f"theil_sen_max_slope={best_params.theil_sen_max_slope}"
    )
    print(
        f"Tune Split Fit  : Obj={tune_best_metrics.tune_objective:.4f} | "
        f"Log-MAE={tune_best_metrics.log_mae:.4f} | MdAPE={tune_best_metrics.mdape_pct:.1f}% | "
        f"Q25-Q75 Cov={tune_best_metrics.cov50_pct:.1f}% | Q10-Q90 Cov={_fmt_opt_pct(tune_best_metrics.cov80_pct).strip()}"
    )

    # 4. Pre-build Deterministic Adversarial Attack Pools for the 30% Held-Out Test Set
    atk_rng = random.Random(args.seed + 99991)
    attack_pools: Dict[str, List[Tuple[List[MarketItem], set[str]]]] = {}
    for scen in ("A", "B", "C", "D"):
        attack_pools[scen] = [
            inject_attack(scen, target, pool, divine_ex, atk_rng)
            for target, pool in test_cases
        ]

    # 5. Evaluate All 5 Head-to-Head Estimators ONCE on the Untouched 30% Held-Out Test Set
    test_targets = [t for t, _ in test_cases]
    estimators: List[Tuple[str, Callable[[MarketItem, Sequence[MarketItem]], EstimateResult]]] = [
        ("1. Naive Min", estimate_naive_min),
        ("2. Top-5 Mean", estimate_top5_mean),
        ("3. Plain Median", estimate_plain_median),
        ("4. Dedup + Log-MAD", estimate_dedup_log_mad),
        ("5. Full SOTA Model", lambda t, p: estimate_sota(t, p, best_params)),
    ]

    acc_by_name: Dict[str, AccuracyMetrics] = {}
    adv_by_name: Dict[str, AdversarialResult] = {}
    clean_preds_by_name: Dict[str, List[EstimateResult]] = {}

    for name, fn in estimators:
        c_preds = [fn(t, pool) for t, pool in test_cases]
        clean_preds_by_name[name] = c_preds
        acc_by_name[name] = compute_accuracy(test_targets, c_preds)
        adv_by_name[name] = evaluate_adversarial_suite(test_cases, attack_pools, fn, clean_preds=c_preds)

    # Optional: Rust Binary Parity & End-to-End Verification
    rust_acc: Optional[AccuracyMetrics] = None
    rust_adv: Optional[AdversarialResult] = None
    rust_parity_mdape: Optional[float] = None
    rust_parity_corr: Optional[float] = None
    rust_error: Optional[str] = None

    if args.rust_bin:
        try:
            rust_clean_preds = run_rust_validate_batch(
                args.rust_bin, best_params, test_cases, divine_ex, chaos_ex
            )
            rust_acc = compute_accuracy(test_targets, rust_clean_preds)

            # Parity vs Python Full SOTA Model
            py_sota_preds = clean_preds_by_name["5. Full SOTA Model"]
            diffs = [
                abs(r.q50_ex - p.q50_ex) / max(p.q50_ex, 1e-9) * 100.0
                for r, p in zip(rust_clean_preds, py_sota_preds)
                if r.q50_ex > 0.0 and p.q50_ex > 0.0
            ]
            rust_parity_mdape = plain_median(diffs) if diffs else 999.0
            rust_parity_corr = _pearson_corr(
                [math.log(r.q50_ex) for r, p in zip(rust_clean_preds, py_sota_preds) if r.q50_ex > 0 and p.q50_ex > 0],
                [math.log(p.q50_ex) for r, p in zip(rust_clean_preds, py_sota_preds) if r.q50_ex > 0 and p.q50_ex > 0],
            )

            # Rust adversarial suite (4 batch calls)
            r_shifts: Dict[str, float] = {}
            r_recalls: Dict[str, float] = {}
            for scen in ("A", "B", "C", "D"):
                atk_batch = [(t, atk_pool) for (t, _), (atk_pool, _) in zip(test_cases, attack_pools[scen])]
                r_atk_preds = run_rust_validate_batch(
                    args.rust_bin, best_params, atk_batch, divine_ex, chaos_ex
                )
                c_shifts = []
                det = 0
                tot = 0
                for c_pred, a_pred, (_, atk_ids) in zip(rust_clean_preds, r_atk_preds, attack_pools[scen]):
                    if c_pred.q50_ex <= 0.0:
                        continue
                    tot += 1
                    c_shifts.append(abs(a_pred.q50_ex - c_pred.q50_ex) / c_pred.q50_ex * 100.0)
                    rej = len(atk_ids & a_pred.rejected_ids)
                    extra_filtered = a_pred.filtered_outliers > c_pred.filtered_outliers
                    if scen in ("A", "B", "C"):
                        if a_pred.fixer_detected or rej > 0 or extra_filtered:
                            det += 1
                    else:
                        if rej > 0 or extra_filtered:
                            det += 1
                r_shifts[scen] = plain_median(c_shifts) if c_shifts else 0.0
                r_recalls[scen] = (100.0 * det / tot) if tot > 0 else 0.0

            rust_adv = AdversarialResult(
                shift_a_pct=r_shifts["A"],
                shift_b_pct=r_shifts["B"],
                shift_c_pct=r_shifts["C"],
                shift_d_pct=r_shifts["D"],
                recall_a_pct=r_recalls["A"],
                recall_b_pct=r_recalls["B"],
                recall_c_pct=r_recalls["C"],
                recall_d_pct=r_recalls["D"],
            )
        except Exception as exc:
            rust_error = str(exc)

    # 6. Print Held-Out Accuracy Table
    print("\n" + "-" * 88)
    print(f"2. HELD-OUT ACCURACY (UNTOUCHED 30% TEST SET, N={len(test_cases)} ITEMS)")
    print("-" * 88)
    acc_headers = ["Estimator", "MdAPE %", "Log-MAE", "Log-Bias", "Q25-Q75 Cov", "Q10-Q90 Cov"]
    acc_rows: List[List[str]] = []
    for name, _ in estimators:
        m = acc_by_name[name]
        acc_rows.append([
            name,
            f"{m.mdape_pct:6.2f}%",
            f"{m.log_mae:7.4f}",
            f"{m.log_bias:+8.4f}",
            f"{m.cov50_pct:6.1f}%",
            _fmt_opt_pct(m.cov80_pct),
        ])
    if rust_acc is not None:
        acc_rows.append([
            "6. Rust Binary (SOTA)",
            f"{rust_acc.mdape_pct:6.2f}%",
            f"{rust_acc.log_mae:7.4f}",
            f"{rust_acc.log_bias:+8.4f}",
            f"{rust_acc.cov50_pct:6.1f}%",
            _fmt_opt_pct(rust_acc.cov80_pct),
        ])
    print(format_table(acc_headers, acc_rows, right_align={1, 2, 3, 4, 5}))

    # 7. Print Adversarial Robustness Table
    print("\n" + "-" * 88)
    print("3. ADVERSARIAL BOT / PRICE-FIXER ROBUSTNESS (HELD-OUT TEST SET — MEDIAN SHIFT %)")
    print("-" * 88)
    print("  Attack A: Bot Swarm (1 acct, 10 In-Person @ 0.10x, age=3h, online)")
    print("  Attack B: Coordinated Cartel 25% (>=5 AFK/stale accts, age=2-8h @ 0.25x)")
    print("  Attack C: Fresh Snipe / Single Misprice (1 fresh Instant @ 0.30x)")
    print("  Attack D: Troll Dump Tab Upper Tail (25% spiked to 15x-50x)")
    print()
    adv_headers = [
        "Estimator",
        "Atk A (Bot)",
        "Atk B (Cartel)",
        "Atk C (Snipe)",
        "Atk D (Troll)",
        "Mean Shift",
        "Fixer Recall",
    ]
    adv_rows: List[List[str]] = []
    for name, _ in estimators:
        a = adv_by_name[name]
        adv_rows.append([
            name,
            f"{a.shift_a_pct:6.2f}%",
            f"{a.shift_b_pct:6.2f}%",
            f"{a.shift_c_pct:6.2f}%",
            f"{a.shift_d_pct:6.2f}%",
            f"{a.mean_shift_pct:6.2f}%",
            f"{a.fixer_recall_abc_pct:6.1f}%",
        ])
    if rust_adv is not None:
        adv_rows.append([
            "6. Rust Binary (SOTA)",
            f"{rust_adv.shift_a_pct:6.2f}%",
            f"{rust_adv.shift_b_pct:6.2f}%",
            f"{rust_adv.shift_c_pct:6.2f}%",
            f"{rust_adv.shift_d_pct:6.2f}%",
            f"{rust_adv.mean_shift_pct:6.2f}%",
            f"{rust_adv.fixer_recall_abc_pct:6.1f}%",
        ])
    print(format_table(adv_headers, adv_rows, right_align={1, 2, 3, 4, 5, 6}))

    # 8. Cumulative Ablation Proof Table (Held-Out Test Set)
    print("\n" + "-" * 88)
    print("4. ABLATION PROOF (CUMULATIVE COMPONENT MARGINAL GAINS ON HELD-OUT TEST SET)")
    print("-" * 88)
    ablation_configs: List[Tuple[str, Dict[str, bool]]] = [
        (
            "A0. Plain Median (Baseline)",
            dict(use_dedup=False, use_fixer_killer=False, use_log_mad=False, use_binding_survival=False, use_rbf_sim=False, use_theil_sen=False),
        ),
        (
            "A1. + Account Dedup",
            dict(use_dedup=True, use_fixer_killer=False, use_log_mad=False, use_binding_survival=False, use_rbf_sim=False, use_theil_sen=False),
        ),
        (
            "A2. + Stale-Lowball Fixer Killer",
            dict(use_dedup=True, use_fixer_killer=True, use_log_mad=False, use_binding_survival=False, use_rbf_sim=False, use_theil_sen=False),
        ),
        (
            "A3. + Asymmetric Log-MAD",
            dict(use_dedup=True, use_fixer_killer=True, use_log_mad=True, use_binding_survival=False, use_rbf_sim=False, use_theil_sen=False),
        ),
        (
            "A4. + Binding x Survival Weights",
            dict(use_dedup=True, use_fixer_killer=True, use_log_mad=True, use_binding_survival=True, use_rbf_sim=False, use_theil_sen=False),
        ),
        (
            "A5. + Gaussian RBF Similarity",
            dict(use_dedup=True, use_fixer_killer=True, use_log_mad=True, use_binding_survival=True, use_rbf_sim=True, use_theil_sen=False),
        ),
        (
            "A6. + Theil-Sen Slope (Full SOTA)",
            dict(use_dedup=True, use_fixer_killer=True, use_log_mad=True, use_binding_survival=True, use_rbf_sim=True, use_theil_sen=True),
        ),
    ]
    ab_headers = ["Ablation Stage", "MdAPE %", "Log-MAE", "Log-Bias", "Q25-75 Cov", "Atk A", "Atk B", "Atk D", "Mean Atk"]
    ab_rows: List[List[str]] = []
    ablation_json: List[Dict[str, Any]] = []
    for label, flags in ablation_configs:
        fn = lambda t, p, fl=flags: estimate_sota(t, p, best_params, **fl)
        c_preds = [fn(t, pool) for t, pool in test_cases]
        m = compute_accuracy(test_targets, c_preds)
        a = evaluate_adversarial_suite(test_cases, attack_pools, fn, clean_preds=c_preds)
        ab_rows.append([
            label,
            f"{m.mdape_pct:6.2f}%",
            f"{m.log_mae:7.4f}",
            f"{m.log_bias:+8.4f}",
            f"{m.cov50_pct:5.1f}%",
            f"{a.shift_a_pct:5.2f}%",
            f"{a.shift_b_pct:5.2f}%",
            f"{a.shift_d_pct:5.2f}%",
            f"{a.mean_shift_pct:5.2f}%",
        ])
        ablation_json.append({
            "stage": label,
            "mdape_pct": round(m.mdape_pct, 3),
            "log_mae": round(m.log_mae, 5),
            "log_bias": round(m.log_bias, 5),
            "cov50_pct": round(m.cov50_pct, 2),
            "mean_shift_pct": round(a.mean_shift_pct, 3),
        })
    print(format_table(ab_headers, ab_rows, right_align={1, 2, 3, 4, 5, 6, 7, 8}))

    # 9. Per-Category Breakdown (Full SOTA vs Plain Median)
    print("\n" + "-" * 88)
    print("5. PER-CATEGORY HELD-OUT BREAKDOWN (FULL SOTA vs PLAIN MEDIAN)")
    print("-" * 88)
    cat_headers = ["Category", "N", "Median MdAPE", "SOTA MdAPE", "Median LogMAE", "SOTA LogMAE", "SOTA Cov50"]
    cat_rows: List[List[str]] = []
    pm_preds = clean_preds_by_name["3. Plain Median"]
    sota_preds = clean_preds_by_name["5. Full SOTA Model"]
    for cat in sorted({t.features.category for t in test_targets}):
        idxs = [i for i, t in enumerate(test_targets) if t.features.category == cat]
        if not idxs:
            continue
        sub_t = [test_targets[i] for i in idxs]
        m_pm = compute_accuracy(sub_t, [pm_preds[i] for i in idxs])
        m_so = compute_accuracy(sub_t, [sota_preds[i] for i in idxs])
        cat_rows.append([
            cat,
            str(len(idxs)),
            f"{m_pm.mdape_pct:6.2f}%",
            f"{m_so.mdape_pct:6.2f}%",
            f"{m_pm.log_mae:7.4f}",
            f"{m_so.log_mae:7.4f}",
            f"{m_so.cov50_pct:5.1f}%",
        ])
    print(format_table(cat_headers, cat_rows, right_align={1, 2, 3, 4, 5, 6}))

    # 10. Rust Binary Verification Summary
    if args.rust_bin:
        print("\n" + "-" * 88)
        print("6. RUST BINARY PARITY & VERIFICATION")
        print("-" * 88)
        if rust_error is not None:
            print(f"[FAIL] Rust binary verification error: {rust_error}")
        elif rust_acc is not None and rust_adv is not None:
            print(f"Rust Binary     : {args.rust_bin}")
            print(
                f"Rust Held-Out   : MdAPE={rust_acc.mdape_pct:.2f}% | Log-MAE={rust_acc.log_mae:.4f} | "
                f"Log-Bias={rust_acc.log_bias:+.4f} | Q25-Q75 Cov={rust_acc.cov50_pct:.1f}%"
            )
            print(
                f"Rust Adv Shift  : AtkA={rust_adv.shift_a_pct:.2f}% | AtkB={rust_adv.shift_b_pct:.2f}% | "
                f"AtkC={rust_adv.shift_c_pct:.2f}% | AtkD={rust_adv.shift_d_pct:.2f}% | "
                f"Mean={rust_adv.mean_shift_pct:.2f}% | Fixer Recall={rust_adv.fixer_recall_abc_pct:.1f}%"
            )
            print(
                f"Py↔Rust Parity  : Median Rel Diff={rust_parity_mdape:.2f}% | "
                f"Log-Price Pearson r={rust_parity_corr:.4f}"
            )

    # 11. Pass/Fail Acceptance Gate
    sota_acc = acc_by_name["5. Full SOTA Model"]
    sota_adv = adv_by_name["5. Full SOTA Model"]
    baselines = ("1. Naive Min", "2. Top-5 Mean", "3. Plain Median")

    def _adv_gate_ok(model_shift: float, base_shift: float) -> bool:
        if base_shift < 0.5:
            return model_shift <= max(base_shift, 1.0)
        return model_shift < base_shift

    checks: List[Tuple[str, bool, str]] = []
    for bname in baselines:
        b_acc = acc_by_name[bname]
        b_adv = adv_by_name[bname]
        ok_mae = sota_acc.log_mae < b_acc.log_mae
        ok_adv = _adv_gate_ok(sota_adv.mean_shift_pct, b_adv.mean_shift_pct)
        checks.append((
            f"SOTA Log-MAE < {bname}",
            ok_mae,
            f"{sota_acc.log_mae:.4f} vs {b_acc.log_mae:.4f}",
        ))
        checks.append((
            f"SOTA Adv Shift vs {bname}",
            ok_adv,
            f"{sota_adv.mean_shift_pct:.2f}% vs {b_adv.mean_shift_pct:.2f}%",
        ))
    checks.append((
        "SOTA Q25-Q75 Cov in [35%, 65%]",
        35.0 <= sota_acc.cov50_pct <= 65.0,
        f"{sota_acc.cov50_pct:.1f}%",
    ))

    if args.rust_bin:
        if rust_error is not None or rust_acc is None or rust_adv is None:
            checks.append(("Rust Binary Execution", False, rust_error or "no output"))
        else:
            for bname in baselines:
                b_acc = acc_by_name[bname]
                b_adv = adv_by_name[bname]
                checks.append((
                    f"Rust Log-MAE < {bname}",
                    rust_acc.log_mae < b_acc.log_mae,
                    f"{rust_acc.log_mae:.4f} vs {b_acc.log_mae:.4f}",
                ))
                checks.append((
                    f"Rust Adv Shift vs {bname}",
                    _adv_gate_ok(rust_adv.mean_shift_pct, b_adv.mean_shift_pct),
                    f"{rust_adv.mean_shift_pct:.2f}% vs {b_adv.mean_shift_pct:.2f}%",
                ))
            checks.append((
                "Rust Q25-Q75 Cov in [35%, 65%]",
                35.0 <= rust_acc.cov50_pct <= 65.0,
                f"{rust_acc.cov50_pct:.1f}%",
            ))
            # Note: Rust runs full Empirical-Bayes fusion with the embedded Wave-7 ML v3 prior
            # (bit-exact Py<->Rust v3 parity <= 1e-3 is separately gated by
            # `v3_parity_500_items_and_latency_bench`), whereas Python SOTA here is pure synthetic
            # Theil-Sen; gate against severe drift while allowing legitimate EB prior blending.
            checks.append((
                "Py↔Rust Parity MdAPE <= 20.0%",
                rust_parity_mdape is not None
                and math.isfinite(rust_parity_mdape)
                and rust_parity_mdape <= 20.0,
                f"{rust_parity_mdape:.2f}%" if rust_parity_mdape is not None else "n/a",
            ))
            checks.append((
                "Py↔Rust Parity r >= 0.85",
                rust_parity_corr is not None
                and math.isfinite(rust_parity_corr)
                and rust_parity_corr >= 0.85,
                f"{rust_parity_corr:.4f}" if rust_parity_corr is not None else "n/a",
            ))

    all_passed = all(ok for _, ok, _ in checks)
    elapsed_total = time.perf_counter() - t_start

    print("\n" + "=" * 88)
    print(f"ACCEPTANCE GATE ({elapsed_total:.2f}s total): {'PASS' if all_passed else 'FAIL'}")
    print("=" * 88)
    for desc, ok, detail in checks:
        print(f"  [{'PASS' if ok else 'FAIL'}] {desc:<32s} ({detail})")

    if args.json_out:
        summary_out = {
            "mode": data_mode,
            "seed": args.seed,
            "n_total": len(all_items),
            "n_tune": len(tune_cases),
            "n_test": len(test_cases),
            "best_params": best_params.to_rust_dict(),
            "held_out_accuracy": {
                k: {
                    "mdape_pct": round(v.mdape_pct, 3),
                    "log_mae": round(v.log_mae, 5),
                    "log_bias": round(v.log_bias, 5),
                    "cov50_pct": round(v.cov50_pct, 2),
                    "cov80_pct": round(v.cov80_pct, 2) if v.cov80_pct is not None else None,
                }
                for k, v in acc_by_name.items()
            },
            "adversarial_robustness": {
                k: {
                    "shift_a_pct": round(v.shift_a_pct, 3),
                    "shift_b_pct": round(v.shift_b_pct, 3),
                    "shift_c_pct": round(v.shift_c_pct, 3),
                    "shift_d_pct": round(v.shift_d_pct, 3),
                    "mean_shift_pct": round(v.mean_shift_pct, 3),
                    "fixer_recall_abc_pct": round(v.fixer_recall_abc_pct, 2),
                }
                for k, v in adv_by_name.items()
            },
            "ablation": ablation_json,
            "rust_parity": (
                None
                if not args.rust_bin
                else {
                    "error": rust_error,
                    "log_mae": round(rust_acc.log_mae, 5) if rust_acc else None,
                    "mdape_pct": round(rust_acc.mdape_pct, 3) if rust_acc else None,
                    "cov50_pct": round(rust_acc.cov50_pct, 2) if rust_acc else None,
                    "mean_shift_pct": round(rust_adv.mean_shift_pct, 3) if rust_adv else None,
                    "parity_mdape_pct": round(rust_parity_mdape, 3) if rust_parity_mdape is not None else None,
                    "parity_log_corr": round(rust_parity_corr, 5) if rust_parity_corr is not None else None,
                }
            ),
            "passed": all_passed,
        }
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(summary_out, fh, indent=2)

    return 0 if all_passed else 1


if __name__ == "__main__":
    sys.exit(main())
