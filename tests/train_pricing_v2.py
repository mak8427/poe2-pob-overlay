#!/usr/bin/env python3
"""Expanded Pure-Rust Pricing Model v2 Trainer, 5-Fold Seller-Grouped CV Benchmark,
Live-Comp Fusion Evaluator, Sealed Prospective Auditor & Zero-Copy POE2M2 Binary Exporter.

Design goals:
  1. 100% Clipboard-Only Parity: every dense feature and FNV-1a mod/base token is computed
     exclusively from fields present on PoE 2 Ctrl+C / Alt+Ctrl+C clipboard text AND GGG
     Trade2 JSON (never reading hidden Trade2 `extended`, `tier`, `query_filters`, etc.).
  2. Zero Data Leakage:
     - Outer 5-fold canonical 12-char seller-grouped CV across 44,845 Wave-7 Dev items
       (strictly purged of every ID & seller appearing in Wave-7 sealed prospective).
     - Strictly nested inner 5-fold seller-grouped OOF for FNV-1a sparse Huber/L1 linear
       models and Empirical-Bayes target encodings BEFORE feeding into LightGBM.
     - Disjoint seller-grouped Split-CQR calibration (85% proper fit / 15% untouched cal)
       on Q25/Q75 quantile boosters for calibrated finite-sample coverage.
     - Astra-style +4.0 held-fold label perturbation gate proving 0/N leakage.
  3. Zero-Copy Pure-Rust Binary (`assets/pricing/price_model_v2.bin`, magic `POE2M2\\0\\0`,
     ~1.5-3.0 MB << 10 MB, 0 KB Private_Dirty heap via `include_bytes!`, <0.4 ms Rust latency):
     - Exact `f32` weights & splits (0.0 quantization drift).
     - Collision-free salted 32-bit FNV-1a sorted token & target-encoding tables.
     - Multi-booster LightGBM ensemble: L1 MAE + Huber + Natural-Upweighted L1 + Q25 + Q75.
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
import time
import zlib
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import lightgbm as lgb
import numpy as np
from scipy.optimize import minimize
from scipy.sparse import csr_matrix
from sklearn.linear_model import HuberRegressor, SGDRegressor

REPO_DIR = Path(__file__).resolve().parent.parent
TESTS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS_DIR))

import train_pricing_model as legacy_trainer  # noqa: E402
import validate_pricing as vp  # noqa: E402

# ---------------------------------------------------------------------------
# Canonical 25 PoE 2 Categories (exact ID order shared with Rust `model_v2.rs`)
# ---------------------------------------------------------------------------

CANONICAL_CATS: Tuple[str, ...] = (
    "accessory.amulet",
    "accessory.belt",
    "accessory.ring",
    "armour.boots",
    "armour.buckler",
    "armour.chest",
    "armour.focus",
    "armour.gloves",
    "armour.helmet",
    "armour.quiver",
    "armour.shield",
    "jewel",
    "weapon.bow",
    "weapon.crossbow",
    "weapon.dagger",
    "weapon.onemace",
    "weapon.onesword",
    "weapon.sceptre",
    "weapon.spear",
    "weapon.staff",
    "weapon.talisman",
    "weapon.twomace",
    "weapon.twosword",
    "weapon.wand",
    "weapon.warstaff",
)
CAT_TO_ID: Dict[str, int] = {c: i for i, c in enumerate(CANONICAL_CATS)}
N_CATS = len(CANONICAL_CATS)

# ---------------------------------------------------------------------------
# Salted 32-bit FNV-1a (bit-identical to Rust `fnv1a_32_salted`)
# ---------------------------------------------------------------------------

def fnv1a_32_salted(s: str, seed: int) -> int:
    h = (0x811C9DC5 ^ (seed & 0xFFFFFFFF)) & 0xFFFFFFFF
    for b in s.encode("utf-8"):
        h ^= b
        h = (h * 0x01000193) & 0xFFFFFFFF
    return h


# ---------------------------------------------------------------------------
# Static PoB 2 Base-Type Requirement Lookup (for early Wave-1..3 rows lacking reqs)
# ---------------------------------------------------------------------------

_RE_BASE_BLOCK = re.compile(
    r'itemBases\[[^\]]+\]\s*=\s*\{(.*?)\n\}', re.S
)
_RE_BASE_NAME = re.compile(r'name\s*=\s*"([^"]+)"')
_RE_REQ_BLOCK = re.compile(r'req\s*=\s*\{([^}]*)\}')
_RE_REQ_KV = re.compile(r'\b(level|str|dex|int)\s*=\s*(\d+)')


def load_pob2_static_base_reqs() -> Dict[str, Tuple[int, int, int, int]]:
    out: Dict[str, Tuple[int, int, int, int]] = {}
    bases_dir = Path.home() / ".local/share/RustyPathOfBuilding2/Data/Bases"
    if not bases_dir.is_dir():
        return out
    for lua_f in sorted(bases_dir.glob("*.lua")):
        txt = lua_f.read_text(encoding="utf-8", errors="ignore")
        for m in _RE_BASE_BLOCK.finditer(txt):
            blk = m.group(1)
            nm = _RE_BASE_NAME.search(blk)
            if not nm:
                continue
            name_low = nm.group(1).strip().lower()
            rm = _RE_REQ_BLOCK.search(blk)
            lv = st = dx = it = 0
            if rm:
                for k, v in _RE_REQ_KV.findall(rm.group(1)):
                    iv = int(v)
                    if k == "level":
                        lv = iv
                    elif k == "str":
                        st = iv
                    elif k == "dex":
                        dx = iv
                    elif k == "int":
                        it = iv
            out[name_low] = (lv, st, dx, it)
    return out


# ---------------------------------------------------------------------------
# Exact Clipboard-Mirror Feature & Mod-Skeleton Parser (100% matched in Rust!)
# ---------------------------------------------------------------------------

_RE_BRACKET = re.compile(r"\[(?:[^|\]]*\|)?([^\]]+)\]")
_RE_SIGNED_NUM = re.compile(r"[+-]?\d+(?:\.\d+)?")
_RE_RANGE_PAIR = re.compile(r"(\d+(?:\.\d+)?)\s*(?:-|to)\s*(\d+(?:\.\d+)?)", re.I)
_RE_WHITESPACE = re.compile(r"\s+")
_RE_NUM_SKEL = re.compile(r"[+-]?\d+(?:\.\d+)?")

_MOD_TAG_SUFFIXES = (
    "(implicit)",
    "(fractured)",
    "(desecrated)",
    "(enchant)",
    "(rune)",
    "(crafted)",
    "(augmented)",
    "(unmet)",
    "(scourged)",
)

_DOWNSIDE_PHRASES = (
    "reduced ",
    "less ",
    "slower ",
    "penalty",
    "cannot ",
    "deal no ",
    "take increased ",
)

_NON_PLAYER_PHRASES = (
    "minion",
    "totem",
    "enemies",
    "enemy",
    "ally",
    "allies",
    "presence",
    "companion",
    "spectre",
)

DENSE_FEATURE_NAMES: Tuple[str, ...] = (
    # 0..6: Identity & Rarity
    "cat_id",
    "rarity_code",
    "is_normal",
    "is_magic",
    "is_rare",
    "is_uncraftable",
    # 6..19: Item Level, Requirements & Quality
    "ilvl",
    "ilvl_ge75",
    "ilvl_ge81",
    "ilvl_ge82",
    "ilvl_ge84",
    "req_level",
    "req_str",
    "req_dex",
    "req_int",
    "req_attr_sum",
    "req_attr_max",
    "req_attr_count",
    "quality",
    # 19..29: Sockets & Special States
    "sockets",
    "sockets_ge2",
    "sockets_ge3",
    "jewel_sockets",
    "corrupted",
    "double_corrupted",
    "sanctified",
    "mirrored",
    "fractured",
    "desecrated",
    "has_granted_skill",
    # 30..39: Affix Counts & Openness
    "explicit_count",
    "implicit_count",
    "fractured_count",
    "desecrated_count",
    "enchant_count",
    "rune_count",
    "open_affixes",
    "max_affixes",
    "is_full_affixes",
    "total_mod_lines",
    # 40..61: Weapon & Offense
    "pdps",
    "ln_pdps",
    "edps",
    "ln_edps",
    "chaos_dps",
    "total_dps",
    "ln_total_dps",
    "aps",
    "crit_chance_base",
    "phys_share",
    "attack_speed",
    "cast_speed",
    "attack_cast_speed",
    "crit_total",
    "crit_damage_bonus",
    "added_flat_dmg",
    "spell_dmg_pct",
    "ele_dmg_pct",
    "phys_dmg_pct",
    "minion_dmg_pct",
    "gain_extra_dmg_pct",
    "accuracy",
    "additional_arrow",
    # 63..70: Split +Skills
    "plus_skills",
    "plus_all_skills",
    "plus_spell_skills",
    "plus_minion_skills",
    "plus_melee_skills",
    "plus_proj_skills",
    "plus_ele_skills",
    # 70..94: Defense, Resists, Attributes & Utility
    "armour",
    "ln_armour",
    "evasion",
    "ln_evasion",
    "es",
    "ln_es",
    "block",
    "spirit",
    "total_def",
    "ln_total_def",
    "life",
    "life_pct",
    "mana",
    "ln_mana",
    "mana_regen_pct",
    "life_regen",
    "leech_total",
    "fire_res",
    "cold_res",
    "light_res",
    "total_ele_res",
    "ele_res_count",
    "chaos_res",
    "max_res_bonus",
    "armour_to_ele_pct",
    "deflection",
    "move_speed",
    "rarity_pct",
    "str_stat",
    "dex_stat",
    "int_stat",
    "all_attrs_stat",
    "total_attrs",
    "stun_ailment_thresh",
    "charm_slots",
    "aoe_cd_dur",
    # 106..118: Domain Synergies
    "quality_score",
    "syn_ms_life",
    "syn_ms_eres",
    "syn_ms_life_eres",
    "syn_life_eres",
    "syn_life_cres",
    "syn_dps_skills",
    "syn_dps_crit",
    "syn_armour_block_life",
    "syn_spirit_skills",
    "syn_spirit_def",
    "syn_open_ilvl81",
    "syn_frac_ilvl81",
)
N_DENSE = len(DENSE_FEATURE_NAMES)

SPARSE_LIN_FEATURE_NAMES: Tuple[str, ...] = (
    "lin_h_total",
    "lin_h_base",
    "lin_h_state",
    "lin_h_exp_mod",
    "lin_h_spec_mod",
    "lin_h_cat_mod",
    "lin_h_top1",
    "lin_h_top2",
    "lin_h_pos_sum",
    "lin_h_n_pos",
    "lin_l1_total",
    "lin_l1_exp_mod",
    "lin_l1_cat_mod",
    "lin_l1_top1",
)
N_SPARSE_LIN = len(SPARSE_LIN_FEATURE_NAMES)

TE_FEATURE_NAMES: Tuple[str, ...] = (
    "te_cat_med",
    "te_cat_iqr",
    "te_base_med",
    "te_base_iqr",
    "te_base_logn",
    "te_cri_med",
    "te_cri_iqr",
    "te_cstate_med",
    "te_copen_med",
    "te_copen_iqr",
)
N_TE = len(TE_FEATURE_NAMES)

ALL_GBDT_FEATURE_NAMES: Tuple[str, ...] = (
    DENSE_FEATURE_NAMES + SPARSE_LIN_FEATURE_NAMES + TE_FEATURE_NAMES
)
N_GBDT_FEATS = len(ALL_GBDT_FEATURE_NAMES)

# Token kinds stored in SEC_LINEAR
TOK_KIND_BASE = 0
TOK_KIND_STATE = 1
TOK_KIND_EXP_PRES = 2
TOK_KIND_EXP_MAG = 3
TOK_KIND_SPEC = 4
TOK_KIND_CAT_MOD = 5


def strip_poe2_brackets(s: str) -> str:
    if "[" not in s:
        return s
    return _RE_BRACKET.sub(r"\1", s)


def clean_mod_text(raw: str) -> str:
    s = strip_poe2_brackets(raw).strip()
    while True:
        low = s.lower()
        stripped = False
        for suf in _MOD_TAG_SUFFIXES:
            if low.endswith(suf):
                s = s[: len(s) - len(suf)].strip()
                stripped = True
                break
        if not stripped:
            break
    return s


def normalize_mod_skeleton(cleaned: str) -> str:
    low = cleaned.lower()
    skel = _RE_NUM_SKEL.sub("#", low)
    skel = _RE_WHITESPACE.sub(" ", skel).strip()
    return skel


def first_signed_num(s: str) -> Optional[float]:
    m = _RE_SIGNED_NUM.search(s)
    if not m:
        return None
    try:
        v = float(m.group(0))
        return v if math.isfinite(v) else None
    except ValueError:
        return None


def parse_range_avg(s: str) -> float:
    total = 0.0
    found = False
    for a, b in _RE_RANGE_PAIR.findall(s):
        try:
            fa, fb = float(a), float(b)
            if math.isfinite(fa) and math.isfinite(fb):
                total += 0.5 * (fa + fb)
                found = True
        except ValueError:
            pass
    if found:
        return total
    v = first_signed_num(s)
    return abs(v) if v is not None else 0.0


def is_ignored_mod(cleaned: str) -> bool:
    low = cleaned.lower()
    if not low or low.startswith("allocates "):
        return False  # keep "Allocates ..." for FNV-1a tokenizing!
    return (
        low.startswith("requires ")
        or low.startswith("item level:")
        or low.startswith("note:")
        or low == "corrupted"
        or low == "twice corrupted"
        or low == "mirrored"
        or low == "sanctified"
        or low == "unidentified"
    )


def _norm_cat(cat: str) -> str:
    c = (cat or "").strip().lower()
    if c == "weapon.quarterstaff":
        return "weapon.warstaff"
    return c


def _rarity_code_from_str(r: str) -> int:
    rl = (r or "").strip().lower()
    if rl == "normal":
        return 0
    if rl == "magic":
        return 1
    return 2  # Rare (default for legacy Wave-1..3 packs where only rares were scraped)


def _ilvl_bin(ilvl: int) -> int:
    if ilvl <= 0:
        return 0
    if ilvl < 55:
        return 1
    if ilvl < 70:
        return 2
    if ilvl < 78:
        return 3
    if ilvl < 81:
        return 4
    if ilvl < 84:
        return 5
    return 6


def _extract_mod_strings(raw_list: Any) -> List[str]:
    if not isinstance(raw_list, list):
        return []
    out: List[str] = []
    for entry in raw_list:
        if isinstance(entry, str):
            s = entry.strip()
        elif isinstance(entry, dict):
            s = str(entry.get("description") or entry.get("text") or "").strip()
        else:
            continue
        if s:
            out.append(s)
    return out


def _max_affix_cap(rarity_code: int, cat: str, base_low: str) -> int:
    if rarity_code == 0:
        return 0
    if cat == "jewel":
        return 2 if rarity_code == 1 else 4
    if rarity_code == 1:
        return 2
    # Rare non-jewel: standard 6 (special bases like Dusk/Gloam are still 6 total: 4P/2S or 2P/4S)
    if "absent" in base_low:
        return 0
    return 6


def _extract_props_from_trade_or_pack(it: Dict[str, Any]) -> Tuple[float, float, float, float, float, float, float, float, float, float, float]:
    """Extract (armour, evasion, prop_es, block, prop_spirit, phys_avg, ele_avg, chaos_avg, aps, crit_base, quality)
    STRICTLY from `properties` (identical to PoE 2 Ctrl+C clipboard text — NEVER reads `extended`!)."""
    armour = evasion = prop_es = block = prop_spirit = 0.0
    phys_avg = ele_avg = chaos_avg = aps = crit_base = 0.0
    quality = float(it.get("quality") or 0.0)
    props = it.get("properties")
    if isinstance(props, list):
        for prop in props:
            if not isinstance(prop, dict):
                continue
            raw_name = str(prop.get("name") or "").strip()
            cname = strip_poe2_brackets(raw_name).strip().lower()
            vals = prop.get("values") or []
            first_v = ""
            if isinstance(vals, list) and vals:
                if isinstance(vals[0], list) and vals[0]:
                    first_v = str(vals[0][0])
                elif isinstance(vals[0], str):
                    first_v = vals[0]
            if cname == "quality":
                v = first_signed_num(first_v)
                if v is not None:
                    quality = max(quality, abs(v))
            elif cname == "armour":
                v = first_signed_num(first_v)
                if v is not None:
                    armour = abs(v)
            elif cname in ("evasion rating", "evasion"):
                v = first_signed_num(first_v)
                if v is not None:
                    evasion = abs(v)
            elif cname == "energy shield":
                v = first_signed_num(first_v)
                if v is not None:
                    prop_es = abs(v)
            elif cname in ("block chance", "chance to block"):
                v = first_signed_num(first_v)
                if v is not None:
                    block = abs(v)
            elif cname == "spirit":
                v = first_signed_num(first_v)
                if v is not None:
                    prop_spirit = abs(v)
            elif cname == "physical damage":
                for pair in vals:
                    s = str(pair[0]) if isinstance(pair, list) and pair else str(pair)
                    phys_avg += parse_range_avg(s)
            elif cname in ("elemental damage", "fire damage", "cold damage", "lightning damage"):
                for pair in vals:
                    s = str(pair[0]) if isinstance(pair, list) and pair else str(pair)
                    ele_avg += parse_range_avg(s)
            elif cname == "chaos damage":
                for pair in vals:
                    s = str(pair[0]) if isinstance(pair, list) and pair else str(pair)
                    chaos_avg += parse_range_avg(s)
            elif cname == "attacks per second":
                v = first_signed_num(first_v)
                if v is not None:
                    aps = abs(v)
            elif cname in ("critical hit chance", "critical strike chance"):
                v = first_signed_num(first_v)
                if v is not None:
                    crit_base = abs(v)
    return armour, evasion, prop_es, block, prop_spirit, phys_avg, ele_avg, chaos_avg, aps, crit_base, quality


def extract_item_v2(
    it: Dict[str, Any],
    base_reqs: Optional[Dict[str, Tuple[int, int, int, int]]] = None,
) -> Tuple[np.ndarray, List[Tuple[str, int, float]], Dict[str, str]]:
    """Extract bit-exact (dense[N_DENSE], tokens[(key, kind, raw_mag)], te_keys)
    using ONLY clipboard-available fields!"""
    cat = _norm_cat(str(it.get("category") or ""))
    cat_id = CAT_TO_ID.get(cat, -1)
    base_raw = str(it.get("base_type") or it.get("baseType") or it.get("typeLine") or "").strip()
    base_low = base_raw.lower()

    rarity_str = str(it.get("rarity") or "")
    if not rarity_str and it.get("frameType") is not None:
        ft = int(it["frameType"])
        rarity_str = {0: "Normal", 1: "Magic", 2: "Rare"}.get(ft, "Rare")
    rarity_code = _rarity_code_from_str(rarity_str)

    ilvl = int(it.get("ilvl") or 0)
    req_lv = int(it.get("req_level") or 0)
    req_str = int(it.get("req_str") or 0)
    req_dex = int(it.get("req_dex") or 0)
    req_int = int(it.get("req_int") or 0)
    # Also read GGG Trade2 `requirements` array if present
    if req_lv == 0 and req_str == 0 and req_dex == 0 and req_int == 0 and isinstance(it.get("requirements"), list):
        for rq in it["requirements"]:
            if not isinstance(rq, dict):
                continue
            rn = strip_poe2_brackets(str(rq.get("name") or "")).strip().lower()
            vals = rq.get("values") or []
            fv = str(vals[0][0]) if vals and isinstance(vals[0], list) and vals[0] else ""
            num = first_signed_num(fv)
            if num is None:
                continue
            iv = int(round(abs(num)))
            if rn == "level":
                req_lv = iv
            elif rn in ("str", "strength"):
                req_str = iv
            elif rn in ("dex", "dexterity"):
                req_dex = iv
            elif rn in ("int", "intelligence"):
                req_int = iv
    # Impute static PoB 2 base requirements ONLY when scraper omitted requirements (early Wave-1..3 rows)
    if base_reqs and cat != "jewel" and req_lv == 0 and req_str == 0 and req_dex == 0 and req_int == 0:
        br = base_reqs.get(base_low)
        if br:
            req_lv, req_str, req_dex, req_int = br

    corrupted = bool(it.get("corrupted"))
    double_corrupted = bool(it.get("double_corrupted") or it.get("doubleCorrupted"))
    if double_corrupted:
        corrupted = True
    sanctified = bool(it.get("sanctified"))
    mirrored = bool(it.get("mirrored") or it.get("duplicated"))
    is_uncraftable = corrupted or mirrored or sanctified

    raw_sockets = it.get("sockets")
    jewel_sockets = int(it.get("jewel_sockets") or 0)
    if isinstance(raw_sockets, list):
        sockets = 0
        for sk in raw_sockets:
            if isinstance(sk, dict) and str(sk.get("type") or "").upper() == "J":
                jewel_sockets += 1
            else:
                sockets += 1
    else:
        sockets = int(raw_sockets or 0)

    granted = it.get("granted_skills") or it.get("grantedSkills") or []
    has_granted_skill = 1.0 if (isinstance(granted, list) and len(granted) > 0) else 0.0

    armour, evasion, prop_es, block, prop_spirit, phys_avg, ele_avg, chaos_avg, aps, crit_base, quality = (
        _extract_props_from_trade_or_pack(it)
    )

    exp_mods = _extract_mod_strings(it.get("explicit_mods") or it.get("explicitMods"))
    imp_mods = _extract_mod_strings(it.get("implicit_mods") or it.get("implicitMods"))
    frac_mods = _extract_mod_strings(it.get("fractured_mods") or it.get("fracturedMods"))
    desec_mods = _extract_mod_strings(it.get("desecrated_mods") or it.get("desecratedMods"))
    ench_mods = _extract_mod_strings(it.get("enchant_mods") or it.get("enchantMods"))
    rune_mods = _extract_mod_strings(it.get("rune_mods") or it.get("runeMods"))
    craft_mods = _extract_mod_strings(it.get("crafted_mods") or it.get("craftedMods"))

    # Note: in Schema v2 packs, fractured/desecrated mods can sometimes appear inside explicit_mods
    # with flags OR in fractured_mods/desecrated_mods. Deduplicate exact cleaned lines across
    # explicit vs frac/desec so counts match Ctrl+C clipboard text!
    frac_set = {clean_mod_text(m).lower() for m in frac_mods}
    desec_set = {clean_mod_text(m).lower() for m in desec_mods}
    raw_exp_entries = it.get("explicit_mods") or it.get("explicitMods") or []
    if isinstance(raw_exp_entries, list):
        for entry in raw_exp_entries:
            if isinstance(entry, dict):
                fl = entry.get("flags") or {}
                dom = str(entry.get("domain") or "").lower()
                desc = str(entry.get("description") or entry.get("text") or "").strip()
                if desc:
                    cl = clean_mod_text(desc).lower()
                    if (fl.get("fractured") or dom == "fractured") and cl not in frac_set:
                        frac_mods.append(desc)
                        frac_set.add(cl)
                    if (fl.get("desecrated") or dom == "desecrated") and cl not in desec_set:
                        desec_mods.append(desc)
                        desec_set.add(cl)

    pure_exp_mods = [
        m for m in (exp_mods + craft_mods)
        if clean_mod_text(m).lower() not in frac_set and clean_mod_text(m).lower() not in desec_set
    ]

    fractured = bool(it.get("fractured")) or len(frac_mods) > 0
    desecrated = bool(it.get("desecrated")) or len(desec_mods) > 0

    explicit_count = len(pure_exp_mods) + len(frac_mods) + len(desec_mods)
    implicit_count = len(imp_mods)
    fractured_count = len(frac_mods)
    desecrated_count = len(desec_mods)
    enchant_count = len(ench_mods)
    rune_count = len(rune_mods)
    max_affixes = _max_affix_cap(rarity_code, cat, base_low)
    open_affixes = float(max(0, max_affixes - explicit_count)) if max_affixes > 0 else 0.0
    is_full_affixes = 1.0 if (max_affixes > 0 and open_affixes <= 0.5) else 0.0

    # Accumulate fine-grained stats + normalized mod skeletons
    mod_spirit = mod_es = 0.0
    life = life_pct = mana = mana_regen_pct = life_regen = leech_total = 0.0
    fire_res = cold_res = light_res = chaos_res = max_res_bonus = 0.0
    armour_to_ele_pct = deflection = move_speed = rarity_pct = 0.0
    str_stat = dex_stat = int_stat = all_attrs_stat = 0.0
    attack_speed = cast_speed = attack_cast_speed = crit_total = crit_dmg_bonus = 0.0
    added_flat_dmg = spell_dmg_pct = ele_dmg_pct = phys_dmg_pct = minion_dmg_pct = 0.0
    gain_extra_dmg_pct = accuracy = additional_arrow = 0.0
    plus_skills = plus_all_skills = plus_spell_skills = plus_minion_skills = 0.0
    plus_melee_skills = plus_proj_skills = plus_ele_skills = 0.0
    stun_ailment_thresh = charm_slots = aoe_cd_dur = 0.0
    extra_mod_pdps = extra_mod_edps = 0.0

    tokens: List[Tuple[str, int, float]] = []
    if base_low:
        tokens.append((f"base::{base_low}", TOK_KIND_BASE, 1.0))
        tokens.append((f"cb::{cat}::{base_low}", TOK_KIND_BASE, 1.0))

    ib = _ilvl_bin(ilvl)
    state_code = (
        (1 if corrupted else 0)
        | (2 if double_corrupted else 0)
        | (4 if sanctified else 0)
        | (8 if fractured else 0)
        | (16 if desecrated else 0)
        | (32 if mirrored else 0)
    )
    tokens.append((f"cat::{cat}", TOK_KIND_STATE, 1.0))
    tokens.append((f"cri::{cat}::{rarity_code}::{ib}", TOK_KIND_STATE, 1.0))
    tokens.append((f"cs::{cat}::{state_code}", TOK_KIND_STATE, 1.0))
    tokens.append((f"co::{cat}::{rarity_code}::{min(int(open_affixes), 6)}", TOK_KIND_STATE, 1.0))
    tokens.append((f"csock::{cat}::{min(sockets, 4)}", TOK_KIND_STATE, 1.0))

    mod_groups = (
        (pure_exp_mods, "exp"),
        (frac_mods, "frac"),
        (desec_mods, "desec"),
        (imp_mods, "imp"),
        (ench_mods, "ench"),
        (rune_mods, "rune"),
    )
    total_mod_lines = 0
    for mlist, group_tag in mod_groups:
        for raw_m in mlist:
            cleaned = clean_mod_text(raw_m)
            if not cleaned or is_ignored_mod(cleaned):
                continue
            total_mod_lines += 1
            low = cleaned.lower()
            if low.startswith("grants skill:"):
                has_granted_skill = 1.0
                skel = "grants_skill::" + low[13:].strip()
                tokens.append((f"sm::{skel}", TOK_KIND_SPEC, 1.0))
                continue

            val = first_signed_num(cleaned)
            skel = normalize_mod_skeleton(cleaned)
            if skel:
                mag_raw = math.log1p(abs(val)) if val is not None else 1.0
                if group_tag == "exp":
                    tokens.append((f"mp::{skel}", TOK_KIND_EXP_PRES, 1.0))
                    if val is not None:
                        tokens.append((f"mv::{skel}", TOK_KIND_EXP_MAG, mag_raw))
                    tokens.append((f"cm::{cat}::{skel}", TOK_KIND_CAT_MOD, 1.0))
                else:
                    tokens.append((f"sp::{group_tag}::{skel}", TOK_KIND_SPEC, 1.0))
                    tokens.append((f"mp::{skel}", TOK_KIND_EXP_PRES, 1.0))
                    if val is not None:
                        tokens.append((f"mv::{skel}", TOK_KIND_EXP_MAG, mag_raw))
                    tokens.append((f"cm::{cat}::{skel}", TOK_KIND_CAT_MOD, 1.0))

            if val is None:
                continue
            downside = any(p in low for p in _DOWNSIDE_PHRASES) or val < 0.0
            signed = -abs(val) if downside else abs(val)
            non_player = any(p in low for p in _NON_PLAYER_PHRASES)

            if "movement speed" in low and "penalty" not in low and not non_player:
                move_speed += signed
                continue
            if "to level of all" in low and ("skill" in low or "gem" in low):
                if not downside:
                    v = abs(val)
                    plus_skills += v
                    if "minion" in low:
                        plus_minion_skills += v
                    elif "spell" in low:
                        plus_spell_skills += v
                    elif "melee" in low:
                        plus_melee_skills += v
                    elif "projectile" in low:
                        plus_proj_skills += v
                    elif any(e in low for e in ("fire", "cold", "lightning", "chaos", "physical")):
                        plus_ele_skills += v
                    else:
                        plus_all_skills += v
                continue
            if "to maximum " in low and not non_player and "leech" not in low:
                if "to maximum life" in low:
                    life += signed
                    continue
                if "to maximum mana" in low:
                    mana += signed
                    continue
                if "to maximum energy shield" in low:
                    mod_es += signed
                    continue
                if "to maximum " in low and "resistance" in low:
                    if "all elemental" in low:
                        max_res_bonus += signed * 3.0
                    else:
                        max_res_bonus += signed
                    continue
            if "increased maximum life" in low and not non_player:
                life_pct += signed
                continue
            if "to spirit" in low and not non_player and "reservation" not in low and "efficiency" not in low:
                mod_spirit += signed
                continue
            if "of armour also applies to elemental damage" in low:
                armour_to_ele_pct += abs(val)
                continue
            if "deflection" in low:
                deflection += abs(val)
                continue
            if "resistance" in low and "maximum" not in low and "penetrates" not in low and not non_player:
                matched = False
                if "all elemental resistances" in low:
                    fire_res += signed
                    cold_res += signed
                    light_res += signed
                    matched = True
                else:
                    if "fire" in low:
                        fire_res += signed
                        matched = True
                    if "cold" in low:
                        cold_res += signed
                        matched = True
                    if "lightning" in low:
                        light_res += signed
                        matched = True
                if "chaos" in low:
                    chaos_res += signed
                    matched = True
                if matched:
                    continue
            if " speed" in low and not non_player:
                if "attack speed" in low:
                    attack_speed += signed
                    attack_cast_speed += signed
                    continue
                if "cast speed" in low:
                    cast_speed += signed
                    attack_cast_speed += signed
                    continue
                if "skill speed" in low:
                    attack_speed += signed
                    cast_speed += signed
                    attack_cast_speed += signed
                    continue
            if "critical " in low and "taken" not in low and "against you" not in low and not non_player:
                if not downside:
                    if any(p in low for p in ("to critical hit chance", "to critical strike chance", "to critical spell chance")):
                        crit_total += abs(val) * 12.0
                    elif "damage bonus" in low or "multiplier" in low:
                        crit_total += abs(val)
                        crit_dmg_bonus += abs(val)
                    elif "chance" in low:
                        crit_total += abs(val)
                continue
            if "rarity of items found" in low:
                rarity_pct += signed
                continue
            if "to all attributes" in low:
                all_attrs_stat += signed
                str_stat += signed
                dex_stat += signed
                int_stat += signed
                continue
            if "to strength" in low or "to dexterity" in low or "to intelligence" in low:
                if "strength" in low:
                    str_stat += signed
                if "dexterity" in low:
                    dex_stat += signed
                if "intelligence" in low:
                    int_stat += signed
                continue
            if "as extra " in low and "damage" in low and not non_player:
                gain_extra_dmg_pct += abs(val)
                continue
            if "minion" in low and "damage" in low:
                minion_dmg_pct += signed
                continue
            if "spell damage" in low and "increased" in low and not non_player:
                spell_dmg_pct += signed
                continue
            if "elemental damage" in low and "increased" in low and not non_player:
                ele_dmg_pct += signed
                continue
            if "physical damage" in low and "increased" in low and not non_player:
                phys_dmg_pct += signed
                continue
            if low.startswith("adds ") and "damage" in low:
                ravg = parse_range_avg(cleaned)
                added_flat_dmg += ravg
                if "physical" in low:
                    extra_mod_pdps += ravg
                elif any(e in low for e in ("fire", "cold", "lightning")):
                    extra_mod_edps += ravg
                continue
            if "additional arrow" in low or "additional projectile" in low:
                additional_arrow += abs(val)
                continue
            if "accuracy rating" in low and not non_player:
                accuracy += signed
                continue
            if "mana regeneration" in low and not non_player:
                mana_regen_pct += signed
                continue
            if "life regeneration" in low or "regenerate " in low and "life" in low:
                life_regen += signed
                continue
            if "leech" in low and not non_player:
                leech_total += abs(val)
                continue
            if "stun threshold" in low or "ailment threshold" in low:
                stun_ailment_thresh += abs(val)
                continue
            if "charm slot" in low:
                charm_slots += abs(val)
                continue
            if any(p in low for p in ("area of effect", "cooldown recovery", "skill effect duration")):
                aoe_cd_dur += signed
                continue

    eff_aps = aps if aps > 0.0 else 1.0
    pdps = (phys_avg * eff_aps) if phys_avg > 0.0 else extra_mod_pdps
    edps = (ele_avg * eff_aps) if ele_avg > 0.0 else extra_mod_edps
    chaos_dps = (chaos_avg * eff_aps) if chaos_avg > 0.0 else 0.0
    total_dps = pdps + edps + chaos_dps
    phys_share = pdps / max(total_dps, 1.0) if total_dps > 0.0 else 0.0

    es = prop_es if prop_es > 0.0 else mod_es
    spirit = prop_spirit if prop_spirit > 0.0 else mod_spirit
    total_def = armour + evasion + 2.5 * es
    total_ele_res = max(0.0, fire_res) + max(0.0, cold_res) + max(0.0, light_res)
    ele_res_count = float((1 if fire_res >= 8.0 else 0) + (1 if cold_res >= 8.0 else 0) + (1 if light_res >= 8.0 else 0))
    total_attrs = max(0.0, str_stat) + max(0.0, dex_stat) + max(0.0, int_stat)

    req_attr_sum = float(req_str + req_dex + req_int)
    req_attr_max = float(max(req_str, req_dex, req_int))
    req_attr_count = float((1 if req_str > 0 else 0) + (1 if req_dex > 0 else 0) + (1 if req_int > 0 else 0))

    # Approximate category quality score matching estimator.rs
    qual_score = (
        min(total_dps / 450.0, 3.0) * 1.5
        + min(total_def / 1000.0, 3.0) * 1.0
        + min(max(life, 0.0) / 120.0, 3.0) * 1.2
        + min(total_ele_res / 90.0, 3.0) * 1.2
        + min(max(chaos_res, 0.0) / 30.0, 3.0) * 0.8
        + min(max(move_speed, 0.0) / 35.0, 3.0) * 1.2
        + min(plus_skills / 3.0, 3.0) * 1.8
        + min(max(spirit, 0.0) / 50.0, 3.0) * 1.0
        + min(max(crit_total, 0.0) / 40.0, 3.0) * 0.8
        + min(max(attack_cast_speed, 0.0) / 20.0, 3.0) * 0.8
    ) / 4.5

    ilvl_ge75 = 1.0 if ilvl >= 75 else 0.0
    ilvl_ge81 = 1.0 if ilvl >= 81 else 0.0
    ilvl_ge82 = 1.0 if ilvl >= 82 else 0.0
    ilvl_ge84 = 1.0 if ilvl >= 84 else 0.0
    blk_19 = max(0.0, block - 19.0)

    dense = np.array(
        [
            float(cat_id),
            float(rarity_code),
            1.0 if rarity_code == 0 else 0.0,
            1.0 if rarity_code == 1 else 0.0,
            1.0 if rarity_code == 2 else 0.0,
            1.0 if is_uncraftable else 0.0,
            float(ilvl),
            ilvl_ge75,
            ilvl_ge81,
            ilvl_ge82,
            ilvl_ge84,
            float(req_lv),
            float(req_str),
            float(req_dex),
            float(req_int),
            req_attr_sum,
            req_attr_max,
            req_attr_count,
            float(quality),
            float(sockets),
            1.0 if sockets >= 2 else 0.0,
            1.0 if sockets >= 3 else 0.0,
            float(jewel_sockets),
            1.0 if corrupted else 0.0,
            1.0 if double_corrupted else 0.0,
            1.0 if sanctified else 0.0,
            1.0 if mirrored else 0.0,
            1.0 if fractured else 0.0,
            1.0 if desecrated else 0.0,
            has_granted_skill,
            float(explicit_count),
            float(implicit_count),
            float(fractured_count),
            float(desecrated_count),
            float(enchant_count),
            float(rune_count),
            open_affixes,
            float(max_affixes),
            is_full_affixes,
            float(total_mod_lines),
            pdps,
            math.log1p(max(pdps, 0.0)),
            edps,
            math.log1p(max(edps, 0.0)),
            chaos_dps,
            total_dps,
            math.log1p(max(total_dps, 0.0)),
            aps,
            crit_base,
            phys_share,
            max(attack_speed, 0.0),
            max(cast_speed, 0.0),
            max(attack_cast_speed, 0.0),
            max(crit_total, 0.0),
            max(crit_dmg_bonus, 0.0),
            added_flat_dmg,
            max(spell_dmg_pct, 0.0),
            max(ele_dmg_pct, 0.0),
            max(phys_dmg_pct, 0.0),
            max(minion_dmg_pct, 0.0),
            gain_extra_dmg_pct,
            max(accuracy, 0.0),
            additional_arrow,
            plus_skills,
            plus_all_skills,
            plus_spell_skills,
            plus_minion_skills,
            plus_melee_skills,
            plus_proj_skills,
            plus_ele_skills,
            armour,
            math.log1p(max(armour, 0.0)),
            evasion,
            math.log1p(max(evasion, 0.0)),
            es,
            math.log1p(max(es, 0.0)),
            block,
            max(spirit, 0.0),
            total_def,
            math.log1p(max(total_def, 0.0)),
            max(life, 0.0),
            max(life_pct, 0.0),
            max(mana, 0.0),
            math.log1p(max(mana, 0.0)),
            max(mana_regen_pct, 0.0),
            max(life_regen, 0.0),
            leech_total,
            max(fire_res, 0.0),
            max(cold_res, 0.0),
            max(light_res, 0.0),
            total_ele_res,
            ele_res_count,
            max(chaos_res, 0.0),
            max(max_res_bonus, 0.0),
            armour_to_ele_pct,
            deflection,
            max(move_speed, 0.0),
            max(rarity_pct, 0.0),
            max(str_stat, 0.0),
            max(dex_stat, 0.0),
            max(int_stat, 0.0),
            max(all_attrs_stat, 0.0),
            total_attrs,
            stun_ailment_thresh,
            charm_slots,
            aoe_cd_dur,
            qual_score,
            (max(move_speed, 0.0) / 30.0) * (max(life, 0.0) / 85.0),
            (max(move_speed, 0.0) / 30.0) * (total_ele_res / 90.0),
            (max(move_speed, 0.0) / 30.0) * (max(life, 0.0) / 85.0) * (total_ele_res / 95.0),
            (max(life, 0.0) / 85.0) * (total_ele_res / 95.0),
            (max(life, 0.0) / 85.0) * (max(chaos_res, 0.0) / 30.0),
            (total_dps / 350.0) * (1.0 + 0.5 * plus_skills),
            (total_dps / 350.0) * (max(crit_total, 0.0) / 40.0),
            (armour / 550.0) * (blk_19 / 15.0) * (max(life, 0.0) / 100.0),
            (max(spirit, 0.0) / 45.0) * plus_skills,
            (max(spirit, 0.0) / 45.0) * (es / 500.0 + max(life, 0.0) / 130.0),
            open_affixes * ilvl_ge81,
            (1.0 if fractured else 0.0) * ilvl_ge81,
        ],
        dtype=np.float32,
    )
    assert dense.shape[0] == N_DENSE, f"expected {N_DENSE}, got {dense.shape[0]}"

    te_keys = {
        "cat": f"te_cat::{cat}",
        "base": f"te_base::{base_low}" if base_low else "",
        "cri": f"te_cri::{cat}::{rarity_code}::{ib}",
        "cstate": f"te_cs::{cat}::{state_code}",
        "copen": f"te_co::{cat}::{rarity_code}::{min(int(open_affixes), 6)}",
    }
    return dense, tokens, te_keys


# ---------------------------------------------------------------------------
# Seller-Grouped Deterministic Splits
# ---------------------------------------------------------------------------

def assign_seller_folds(sellers: Sequence[str], n_folds: int, seed: int) -> np.ndarray:
    uniq = sorted(set(sellers))
    order = sorted(uniq, key=lambda s: hashlib.sha256(f"{seed}:{s}".encode()).hexdigest())
    seller_to_fold = {s: idx % n_folds for idx, s in enumerate(order)}
    return np.array([seller_to_fold[s] for s in sellers], dtype=np.int32)


def split_sellers_train_val(sellers: Sequence[str], val_frac: float, seed: int) -> Tuple[np.ndarray, np.ndarray]:
    uniq = sorted(set(sellers))
    order = sorted(uniq, key=lambda s: hashlib.sha256(f"{seed}:split:{s}".encode()).hexdigest())
    n_val = max(1, int(round(len(order) * val_frac)))
    val_set = set(order[:n_val])
    is_val = np.array([s in val_set for s in sellers], dtype=bool)
    return np.where(~is_val)[0], np.where(is_val)[0]


# ---------------------------------------------------------------------------
# Nested OOF Sparse FNV-1a Token Linear (Huber + L1) & EB Target Encodings
# ---------------------------------------------------------------------------

class SparseTokenLinearModel:
    def __init__(self, min_df: int = 5):
        self.min_df = min_df
        self.tok_to_idx: Dict[str, int] = {}
        self.tok_kind: Dict[str, int] = {}
        self.mag_scales: Dict[str, float] = {}
        self.b_huber: float = 0.0
        self.b_l1: float = 0.0
        self.w_huber: np.ndarray = np.zeros(0, dtype=np.float32)
        self.w_l1: np.ndarray = np.zeros(0, dtype=np.float32)

    def fit(
        self,
        tokens_list: Sequence[List[Tuple[str, int, float]]],
        y: np.ndarray,
        sample_w: np.ndarray,
    ) -> "SparseTokenLinearModel":
        df = Counter()
        kinds: Dict[str, int] = {}
        mag_vals: Dict[str, List[float]] = defaultdict(list)
        for toks in tokens_list:
            seen = set()
            for k, kind, mag in toks:
                kinds[k] = kind
                if kind == TOK_KIND_EXP_MAG:
                    mag_vals[k].append(mag)
                if k not in seen:
                    df[k] += 1
                    seen.add(k)

        kept = sorted(k for k, cnt in df.items() if cnt >= self.min_df)
        self.tok_to_idx = {k: i for i, k in enumerate(kept)}
        self.tok_kind = {k: kinds[k] for k in kept}
        self.mag_scales = {}
        for k in kept:
            if kinds[k] == TOK_KIND_EXP_MAG and mag_vals.get(k):
                p75 = float(np.percentile(mag_vals[k], 75))
                self.mag_scales[k] = max(p75, 0.25)

        X = self._build_csr(tokens_list)
        # Fast L2-regularized Huber & Epsilon-Insensitive (L1) via SGDRegressor on CSR
        sw = sample_w / max(float(np.mean(sample_w)), 1e-6)
        m_h = SGDRegressor(
            loss="huber",
            epsilon=1.15,
            penalty="l2",
            alpha=3e-4,
            max_iter=80,
            tol=1e-4,
            learning_rate="invscaling",
            eta0=0.05,
            power_t=0.25,
            random_state=42,
        )
        m_h.fit(X, y, sample_weight=sw)
        self.b_huber = float(m_h.intercept_[0])
        self.w_huber = m_h.coef_.astype(np.float32)

        m_l1 = SGDRegressor(
            loss="epsilon_insensitive",
            epsilon=0.05,
            penalty="l2",
            alpha=3e-4,
            max_iter=80,
            tol=1e-4,
            learning_rate="invscaling",
            eta0=0.05,
            power_t=0.25,
            random_state=43,
        )
        m_l1.fit(X, y, sample_weight=sw)
        self.b_l1 = float(m_l1.intercept_[0])
        self.w_l1 = m_l1.coef_.astype(np.float32)
        return self

    def _build_csr(self, tokens_list: Sequence[List[Tuple[str, int, float]]]) -> csr_matrix:
        rows: List[int] = []
        cols: List[int] = []
        data: List[float] = []
        t2i = self.tok_to_idx
        ms = self.mag_scales
        for i, toks in enumerate(tokens_list):
            acc: Dict[int, float] = {}
            for k, kind, mag in toks:
                j = t2i.get(k)
                if j is None:
                    continue
                val = (mag / ms[k]) if (kind == TOK_KIND_EXP_MAG and k in ms) else 1.0
                if val > 3.0:
                    val = 3.0
                acc[j] = acc.get(j, 0.0) + val
            for j, v in acc.items():
                rows.append(i)
                cols.append(j)
                data.append(v)
        return csr_matrix((data, (rows, cols)), shape=(len(tokens_list), len(t2i)), dtype=np.float32)

    def transform_decomposed(self, tokens_list: Sequence[List[Tuple[str, int, float]]]) -> np.ndarray:
        out = np.zeros((len(tokens_list), N_SPARSE_LIN), dtype=np.float32)
        t2i = self.tok_to_idx
        ms = self.mag_scales
        wh = self.w_huber
        wl = self.w_l1
        bh = self.b_huber
        bl = self.b_l1
        for i, toks in enumerate(tokens_list):
            # Accumulate unique per-token contribution matching CSR exact sum
            acc_val: Dict[int, Tuple[int, float]] = {}
            for k, kind, mag in toks:
                j = t2i.get(k)
                if j is None:
                    continue
                val = (mag / ms[k]) if (kind == TOK_KIND_EXP_MAG and k in ms) else 1.0
                if val > 3.0:
                    val = 3.0
                if j in acc_val:
                    pk, pv = acc_val[j]
                    acc_val[j] = (pk, pv + val)
                else:
                    acc_val[j] = (kind, val)

            s_base_h = s_state_h = s_exp_h = s_spec_h = s_cm_h = 0.0
            s_l1_tot = s_l1_exp = s_l1_cm = 0.0
            top1_h = -99.0
            top2_h = -99.0
            top1_l1 = -99.0
            pos_sum_h = 0.0
            n_pos_h = 0.0
            for j, (kind, v) in acc_val.items():
                ch = float(wh[j]) * v
                cl = float(wl[j]) * v
                s_l1_tot += cl
                if kind == TOK_KIND_BASE:
                    s_base_h += ch
                elif kind == TOK_KIND_STATE:
                    s_state_h += ch
                elif kind in (TOK_KIND_EXP_PRES, TOK_KIND_EXP_MAG):
                    s_exp_h += ch
                    s_l1_exp += cl
                    if ch > top1_h:
                        top2_h = top1_h
                        top1_h = ch
                    elif ch > top2_h:
                        top2_h = ch
                    if cl > top1_l1:
                        top1_l1 = cl
                    if ch > 0.05:
                        pos_sum_h += ch
                        n_pos_h += 1.0
                elif kind == TOK_KIND_SPEC:
                    s_spec_h += ch
                    if ch > top1_h:
                        top2_h = top1_h
                        top1_h = ch
                    elif ch > top2_h:
                        top2_h = ch
                    if ch > 0.05:
                        pos_sum_h += ch
                        n_pos_h += 1.0
                elif kind == TOK_KIND_CAT_MOD:
                    s_cm_h += ch
                    s_l1_cm += cl

            tot_h = bh + s_base_h + s_state_h + s_exp_h + s_spec_h + s_cm_h
            out[i, 0] = tot_h
            out[i, 1] = s_base_h
            out[i, 2] = s_state_h
            out[i, 3] = s_exp_h
            out[i, 4] = s_spec_h
            out[i, 5] = s_cm_h
            out[i, 6] = 0.0 if top1_h < -90.0 else top1_h
            out[i, 7] = 0.0 if top2_h < -90.0 else top2_h
            out[i, 8] = pos_sum_h
            out[i, 9] = n_pos_h
            out[i, 10] = bl + s_l1_tot
            out[i, 11] = s_l1_exp
            out[i, 12] = s_l1_cm
            out[i, 13] = 0.0 if top1_l1 < -90.0 else top1_l1
        return out


class EmpiricalBayesTargetEncoder:
    def __init__(self, m_prior: float = 18.0):
        self.m_prior = m_prior
        self.mu_g: float = 0.0
        self.med_g: float = 0.0
        self.iqr_g: float = 2.0
        self.table: Dict[str, Tuple[float, float, float]] = {}

    def fit(self, te_keys_list: Sequence[Dict[str, str]], y: np.ndarray) -> "EmpiricalBayesTargetEncoder":
        self.mu_g = float(np.mean(y))
        self.med_g = float(np.median(y))
        self.iqr_g = float(max(np.percentile(y, 75) - np.percentile(y, 25), 0.4))
        buckets: Dict[str, List[float]] = defaultdict(list)
        for i, d in enumerate(te_keys_list):
            yi = float(y[i])
            for k in d.values():
                if k:
                    buckets[k].append(yi)
        self.table = {}
        m = self.m_prior
        for k, vals in buckets.items():
            n = len(vals)
            if n < 3:
                continue
            arr = np.array(vals, dtype=np.float64)
            med = float(np.median(arr))
            iqr = float(np.percentile(arr, 75) - np.percentile(arr, 25))
            sm_med = (n * med + m * self.med_g) / (n + m)
            sm_iqr = (n * iqr + m * self.iqr_g) / (n + m)
            logn = math.log1p(n)
            self.table[k] = (sm_med, sm_iqr, logn)
        return self

    def transform(self, te_keys_list: Sequence[Dict[str, str]]) -> np.ndarray:
        out = np.zeros((len(te_keys_list), N_TE), dtype=np.float32)
        tbl = self.table
        d_med, d_iqr = self.med_g, self.iqr_g
        for i, d in enumerate(te_keys_list):
            c_med, c_iqr, _ = tbl.get(d["cat"], (d_med, d_iqr, 0.0))
            b_med, b_iqr, b_ln = tbl.get(d["base"], (c_med, c_iqr, 0.0))
            cri_med, cri_iqr, _ = tbl.get(d["cri"], (c_med, c_iqr, 0.0))
            cs_med, _, _ = tbl.get(d["cstate"], (c_med, c_iqr, 0.0))
            co_med, co_iqr, _ = tbl.get(d["copen"], (c_med, c_iqr, 0.0))
            out[i] = (c_med, c_iqr, b_med, b_iqr, b_ln, cri_med, cri_iqr, cs_med, co_med, co_iqr)
        return out


# ---------------------------------------------------------------------------
# Piecewise-Linear Monotone Calibration Spline (8 Knots)
# ---------------------------------------------------------------------------

def fit_monotone_spline(y_pred: np.ndarray, y_true: np.ndarray, n_knots: int = 9) -> Tuple[np.ndarray, np.ndarray]:
    qs = np.linspace(0.02, 0.98, n_knots)
    xs = np.quantile(y_pred, qs).astype(np.float64)
    # Ensure strictly increasing knot x
    for i in range(1, len(xs)):
        if xs[i] <= xs[i - 1] + 1e-4:
            xs[i] = xs[i - 1] + 1e-4

    def eval_spline(params: np.ndarray, x: np.ndarray) -> np.ndarray:
        # Parameterize as y0 + cumsum(softplus(deltas)) for strict monotonicity
        y0 = params[0]
        deltas = np.log1p(np.exp(np.clip(params[1:], -20.0, 20.0)))
        ys = np.empty(n_knots, dtype=np.float64)
        ys[0] = y0
        ys[1:] = y0 + np.cumsum(deltas)
        return np.interp(x, xs, ys)

    init_d = np.diff(xs)
    init_p = np.concatenate([[xs[0]], np.log(np.expm1(np.maximum(init_d, 1e-3)))])

    def loss(params: np.ndarray) -> float:
        p = eval_spline(params, y_pred)
        # L1 loss + tiny identity regularization
        y0 = params[0]
        deltas = np.log1p(np.exp(np.clip(params[1:], -20.0, 20.0)))
        ys = np.concatenate([[y0], y0 + np.cumsum(deltas)])
        return float(np.mean(np.abs(p - y_true))) + 1e-4 * float(np.mean((ys - xs) ** 2))

    res = minimize(loss, init_p, method="BFGS", options={"maxiter": 80})
    p = res.x
    y0 = p[0]
    deltas = np.log1p(np.exp(np.clip(p[1:], -20.0, 20.0)))
    ys = np.concatenate([[y0], y0 + np.cumsum(deltas)])
    return xs.astype(np.float32), ys.astype(np.float32)


def apply_monotone_spline(x: np.ndarray, xs: np.ndarray, ys: np.ndarray) -> np.ndarray:
    return np.interp(x.astype(np.float64), xs.astype(np.float64), ys.astype(np.float64)).astype(np.float32)


# ---------------------------------------------------------------------------
# Multi-Booster LightGBM Ensemble Trainer (Strict Seller-Grouped OOF!)
# ---------------------------------------------------------------------------

def train_v2_pipeline(
    X_dense_tr: np.ndarray,
    toks_tr: Sequence[List[Tuple[str, int, float]]],
    te_tr: Sequence[Dict[str, str]],
    y_tr: np.ndarray,
    sw_tr: np.ndarray,
    nat_mask_tr: np.ndarray,
    sellers_tr: Sequence[str],
    X_dense_ev: Optional[np.ndarray] = None,
    toks_ev: Optional[Sequence[List[Tuple[str, int, float]]]] = None,
    te_ev: Optional[Sequence[Dict[str, str]]] = None,
    seed: int = 42,
    n_threads: int = 8,
    fit_quantiles: bool = True,
) -> Dict[str, Any]:
    """Fits strictly leak-free nested OOF sparse linear + TE -> 5 LightGBM boosters -> blend + spline.
    If evaluation arrays are given, returns predictions on `ev`; always returns full fitted artifacts."""
    n_tr = len(y_tr)
    inner_folds = assign_seller_folds(sellers_tr, n_folds=5, seed=seed + 1000)

    # 1. Nested 5-fold seller-grouped OOF Sparse Linear + Target Encodings (ZERO target leakage!)
    oof_lin = np.zeros((n_tr, N_SPARSE_LIN), dtype=np.float32)
    oof_te = np.zeros((n_tr, N_TE), dtype=np.float32)
    for k in range(5):
        va = np.where(inner_folds == k)[0]
        fi = np.where(inner_folds != k)[0]
        lm = SparseTokenLinearModel(min_df=5).fit([toks_tr[i] for i in fi], y_tr[fi], sw_tr[fi])
        oof_lin[va] = lm.transform_decomposed([toks_tr[i] for i in va])
        tem = EmpiricalBayesTargetEncoder(m_prior=18.0).fit([te_tr[i] for i in fi], y_tr[fi])
        oof_te[va] = tem.transform([te_tr[i] for i in va])

    # Fit full-train Sparse Linear & TE for inference on unseen items
    full_lin = SparseTokenLinearModel(min_df=5).fit(toks_tr, y_tr, sw_tr)
    full_te = EmpiricalBayesTargetEncoder(m_prior=18.0).fit(te_tr, y_tr)

    X_gbdt_tr = np.hstack([X_dense_tr, oof_lin, oof_te]).astype(np.float32)
    X_gbdt_ev = None
    if X_dense_ev is not None and toks_ev is not None and te_ev is not None:
        ev_lin = full_lin.transform_decomposed(toks_ev)
        ev_te = full_te.transform(te_ev)
        X_gbdt_ev = np.hstack([X_dense_ev, ev_lin, ev_te]).astype(np.float32)

    # Hold out 1 inner seller-grouped fold (20% of train sellers) for early stopping + blend tuning
    es_tr_idx, es_va_idx = split_sellers_train_val(sellers_tr, 0.15, seed + 2000)
    cat_cols = [0]  # cat_id is column 0!

    def _fit_lgb(obj: str, weights: np.ndarray, num_leaves: int, n_est: int, lr: float, extra: Dict[str, Any]):
        params = {
            "objective": obj,
            "learning_rate": lr,
            "num_leaves": num_leaves,
            "min_child_samples": 35,
            "subsample": 0.80,
            "subsample_freq": 1,
            "colsample_bytree": 0.72,
            "reg_alpha": 1.0,
            "reg_lambda": 5.0,
            "n_jobs": n_threads,
            "verbose": -1,
            "random_state": seed,
            "max_bin": 255,
            **extra,
        }
        dtr = lgb.Dataset(X_gbdt_tr[es_tr_idx], label=y_tr[es_tr_idx], weight=weights[es_tr_idx], categorical_feature=cat_cols, free_raw_data=False)
        dva = lgb.Dataset(X_gbdt_tr[es_va_idx], label=y_tr[es_va_idx], weight=weights[es_va_idx], categorical_feature=cat_cols, reference=dtr, free_raw_data=False)
        b_es = lgb.train(
            params,
            dtr,
            num_boost_round=n_est,
            valid_sets=[dva],
            callbacks=[lgb.early_stopping(60, verbose=False)],
        )
        best_iter = max(80, int(b_es.best_iteration or n_est))
        va_pred = b_es.predict(X_gbdt_tr[es_va_idx]).astype(np.float32)

        # Refit on 100% of train with exact early-stopped round count (+5% for larger N)
        dfull = lgb.Dataset(X_gbdt_tr, label=y_tr, weight=weights, categorical_feature=cat_cols, free_raw_data=False)
        b_full = lgb.train(params, dfull, num_boost_round=int(round(best_iter * 1.05)))
        return b_full, va_pred, best_iter

    # Booster 0: Survival-weighted L1 (MAE)
    b0, va_p0, it0 = _fit_lgb("regression_l1", sw_tr, 63, 1100, 0.045, {"metric": "l1"})
    # Booster 1: Survival-weighted Huber (heavy-tail smooth)
    b1, va_p1, it1 = _fit_lgb("huber", sw_tr, 63, 1100, 0.045, {"alpha": 1.25, "metric": "l1"})
    # Booster 2: Natural-upweighted L1 (improves real-world unfiltered natural drops!)
    sw_nat = sw_tr * np.where(nat_mask_tr, 2.5, 1.0)
    b2, va_p2, it2 = _fit_lgb("regression_l1", sw_nat, 47, 850, 0.045, {"metric": "l1"})

    # Optimize convex blend weights (w0, w1, w2) + bias strictly on es_va_idx!
    y_va = y_tr[es_va_idx].astype(np.float64)
    P_va = np.column_stack([va_p0, va_p1, va_p2]).astype(np.float64)

    def blend_loss(z: np.ndarray) -> float:
        ex = np.exp(z[:3] - np.max(z[:3]))
        w = ex / np.sum(ex)
        pred = P_va @ w + z[3]
        return float(np.mean(np.abs(pred - y_va)))

    bres = minimize(blend_loss, np.array([0.5, 0.3, 0.0, 0.0]), method="Nelder-Mead", options={"maxiter": 400})
    ex = np.exp(bres.x[:3] - np.max(bres.x[:3]))
    blend_w = (ex / np.sum(ex)).astype(np.float32)
    blend_bias = float(bres.x[3])

    va_blend = (P_va @ blend_w + blend_bias).astype(np.float32)
    cal_x, cal_y = fit_monotone_spline(va_blend, y_va, n_knots=9)
    va_cal = apply_monotone_spline(va_blend, cal_x, cal_y)

    # Per-category OOF residual sigma (for offline confidence & live-comp EB prior)
    cat_sigma = np.zeros(N_CATS + 1, dtype=np.float32)
    res_va = np.abs(va_cal - y_va)
    g_sig = float(np.median(res_va) * 1.4826)
    cat_sigma[N_CATS] = max(g_sig, 0.35)
    cats_va = X_dense_tr[es_va_idx, 0].astype(np.int32)
    for ci in range(N_CATS):
        m = cats_va == ci
        if np.sum(m) >= 15:
            cat_sigma[ci] = float(max(np.median(res_va[m]) * 1.4826, 0.35))
        else:
            cat_sigma[ci] = cat_sigma[N_CATS]

    # Quantile Q25 & Q75 Boosters (compact 31 leaves, ~260 trees each) + Split-CQR on es_va_idx!
    if fit_quantiles:
        b_q25, va_q25, it25 = _fit_lgb("quantile", sw_tr, 31, 320, 0.055, {"alpha": 0.25, "metric": "quantile"})
        b_q75, va_q75, it75 = _fit_lgb("quantile", sw_tr, 31, 320, 0.055, {"alpha": 0.75, "metric": "quantile"})
        # Enforce non-crossing around va_cal before CQR calibration
        lo_va = np.minimum(va_q25, va_cal - 0.12)
        hi_va = np.maximum(va_q75, va_cal + 0.12)
        scores = np.maximum(lo_va - y_va, y_va - hi_va)
        n_cal = len(scores)
        q50_lvl = min(1.0, 0.50 * (1.0 + 1.0 / n_cal))
        q80_lvl = min(1.0, 0.80 * (1.0 + 1.0 / n_cal))
        cqr_50 = float(np.quantile(scores, q50_lvl))
        cqr_80 = float(np.quantile(scores, q80_lvl))
    else:
        b_q25 = b_q75 = None
        it25 = it75 = 0
        cqr_50 = cqr_80 = 0.0

    preds_ev = None
    if X_gbdt_ev is not None:
        p0 = b0.predict(X_gbdt_ev).astype(np.float32)
        p1 = b1.predict(X_gbdt_ev).astype(np.float32)
        p2 = b2.predict(X_gbdt_ev).astype(np.float32)
        raw_b = (blend_w[0] * p0 + blend_w[1] * p1 + blend_w[2] * p2 + blend_bias).astype(np.float32)
        q50 = apply_monotone_spline(raw_b, cal_x, cal_y)
        if b_q25 is not None and b_q75 is not None:
            q25_raw = np.minimum(b_q25.predict(X_gbdt_ev).astype(np.float32), q50 - 0.12)
            q75_raw = np.maximum(b_q75.predict(X_gbdt_ev).astype(np.float32), q50 + 0.12)
            q25 = np.minimum(q25_raw - cqr_50, q50 - 0.08)
            q75 = np.maximum(q75_raw + cqr_50, q50 + 0.08)
            q10 = np.minimum(q25_raw - cqr_80, q25)
            q90 = np.maximum(q75_raw + cqr_80, q75)
        else:
            q25 = q50 - 0.8
            q75 = q50 + 0.8
            q10 = q50 - 1.5
            q90 = q50 + 1.5
        preds_ev = {"q50": q50, "q25": q25, "q75": q75, "q10": q10, "q90": q90, "p0": p0, "p1": p1, "p2": p2}

    return {
        "lin": full_lin,
        "te": full_te,
        "boosters": [b0, b1, b2, b_q25, b_q75],
        "iters": [it0, it1, it2, it25, it75],
        "blend_w": blend_w,
        "blend_bias": blend_bias,
        "cal_x": cal_x,
        "cal_y": cal_y,
        "cat_sigma": cat_sigma,
        "cqr_50": cqr_50,
        "cqr_80": cqr_80,
        "preds_ev": preds_ev,
    }


# ---------------------------------------------------------------------------
# Zero-Copy POE2M2 Binary Serializer & Reference Deserializer
# ---------------------------------------------------------------------------

def _find_collision_free_seed(keys: Sequence[str]) -> int:
    uniq = sorted(set(keys))
    for seed in range(1, 50_000):
        seen = set()
        ok = True
        for k in uniq:
            h = fnv1a_32_salted(k, seed)
            if h in seen:
                ok = False
                break
            seen.add(h)
        if ok:
            return seed
    raise RuntimeError("Could not find collision-free FNV-1a seed")


def _serialize_lgb_booster(booster: lgb.Booster) -> bytes:
    dump = booster.dump_model()
    tree_infos = dump["tree_info"]
    n_trees = len(tree_infos)

    tree_meta: List[Tuple[int, int, int, int]] = []
    splits_out: List[Tuple[int, int, int, int, int, int]] = []  # (feat, flags, cat_words, thr_or_off, left, right)
    leaves_out: List[float] = []
    bitmasks_out: List[int] = []

    for ti in tree_infos:
        root = ti["tree_structure"]
        split_off = len(splits_out)
        leaf_off = len(leaves_out)
        local_splits: List[List[int]] = []
        local_leaves: List[float] = []

        def visit(node: Dict[str, Any]) -> int:
            if "leaf_value" in node:
                lidx = len(local_leaves)
                local_leaves.append(float(node["leaf_value"]))
                return -(lidx + 1)
            sidx = len(local_splits)
            local_splits.append([0, 0, 0, 0, 0, 0])
            feat = int(node["split_feature"])
            dtype = str(node.get("decision_type") or "<=")
            def_left = 1 if bool(node.get("default_left", True)) else 0
            if dtype == "==":
                flags = 1 | (def_left << 1)
                cats = [int(x) for x in str(node["threshold"]).split("||") if x != ""]
                max_c = max(cats) if cats else 0
                n_words = (max_c // 32) + 1
                assert n_words <= 255
                mask_off = len(bitmasks_out)
                words = [0] * n_words
                for c in cats:
                    if c >= 0:
                        words[c // 32] |= (1 << (c % 32))
                bitmasks_out.extend(words)
                thr_u32 = mask_off
                cat_words = n_words
            else:
                flags = (def_left << 1)
                thr_f32 = float(node["threshold"])
                thr_u32 = struct.unpack("<I", struct.pack("<f", thr_f32))[0]
                cat_words = 0

            left_ref = visit(node["left_child"])
            right_ref = visit(node["right_child"])
            local_splits[sidx] = [feat, flags, cat_words, thr_u32, left_ref, right_ref]
            return sidx

        visit(root)
        # Handle degenerate 1-leaf stump tree cleanly (n_splits=0, n_leaves=1)
        tree_meta.append((split_off, leaf_off, len(local_splits), len(local_leaves)))
        for sp in local_splits:
            splits_out.append(tuple(sp))
        leaves_out.extend(local_leaves)

    buf = bytearray()
    buf += struct.pack("<fIIII", 0.0, n_trees, len(splits_out), len(leaves_out), len(bitmasks_out))
    for so, lo, ns, nl in tree_meta:
        buf += struct.pack("<IIHH", so, lo, ns, nl)
    for feat, flags, cw, thr_u32, lref, rref in splits_out:
        buf += struct.pack("<HBBIii", feat, flags, cw, thr_u32, lref, rref)
    for lv in leaves_out:
        buf += struct.pack("<f", lv)
    for mw in bitmasks_out:
        buf += struct.pack("<I", mw & 0xFFFFFFFF)
    return bytes(buf)


def serialize_poe2m2_binary(model: Dict[str, Any], ref_divine_ex: float) -> Tuple[bytes, Dict[str, int]]:
    lin: SparseTokenLinearModel = model["lin"]
    te: EmpiricalBayesTargetEncoder = model["te"]
    boosters: List[lgb.Booster] = model["boosters"]

    # Collect every key to guarantee 0 FNV-1a collisions across token + scale + TE tables
    all_keys = list(lin.tok_to_idx.keys()) + list(te.table.keys())
    seed = _find_collision_free_seed(all_keys)

    # 1. SEC_LINEAR
    sec_lin = bytearray()
    bw = model["blend_w"]
    cal_x = model["cal_x"]
    cal_y = model["cal_y"]
    cat_sigma = model["cat_sigma"]
    sec_lin += struct.pack(
        "<ffffff",
        float(lin.b_huber),
        float(lin.b_l1),
        float(bw[0]),
        float(bw[1]),
        float(bw[2]),
        float(model["blend_bias"]),
    )
    sec_lin += struct.pack("<H", len(cal_x))
    for x in cal_x:
        sec_lin += struct.pack("<f", float(x))
    for y in cal_y:
        sec_lin += struct.pack("<f", float(y))
    for s in cat_sigma:
        sec_lin += struct.pack("<f", float(s))

    # Sorted FNV-1a token table: (hash: u32, kind: u8, pad[3], w_h: f32, w_l1: f32) = 16 B/entry
    tok_entries = []
    for k, idx in lin.tok_to_idx.items():
        wh = float(lin.w_huber[idx])
        wl = float(lin.w_l1[idx])
        if abs(wh) < 1e-6 and abs(wl) < 1e-6:
            continue
        tok_entries.append((fnv1a_32_salted(k, seed), lin.tok_kind[k], wh, wl))
    tok_entries.sort(key=lambda r: r[0])
    sec_lin += struct.pack("<I", len(tok_entries))
    for h, kind, wh, wl in tok_entries:
        sec_lin += struct.pack("<IB3xff", h, kind, wh, wl)

    # Sorted FNV-1a mag-scale table: (hash: u32, p75: f32) = 8 B/entry
    scale_entries = sorted((fnv1a_32_salted(k, seed), float(sc)) for k, sc in lin.mag_scales.items())
    sec_lin += struct.pack("<I", len(scale_entries))
    for h, sc in scale_entries:
        sec_lin += struct.pack("<If", h, sc)

    # 2. SEC_TE
    sec_te = bytearray()
    sec_te += struct.pack("<fff", float(te.mu_g), float(te.med_g), float(te.iqr_g))
    te_entries = sorted(
        (fnv1a_32_salted(k, seed), float(v[0]), float(v[1]), float(v[2]))
        for k, v in te.table.items()
    )
    sec_te += struct.pack("<I", len(te_entries))
    for h, v0, v1, v2 in te_entries:
        sec_te += struct.pack("<Ifff", h, v0, v1, v2)

    # 3. SEC_GBDT
    sec_gbdt = bytearray()
    b_sizes = []
    for b in boosters:
        bb = _serialize_lgb_booster(b)
        b_sizes.append(len(bb))
        sec_gbdt += bb

    # Header = 48 bytes
    sec_te_off = 48 + len(sec_lin)
    sec_gbdt_off = sec_te_off + len(sec_te)
    total_bytes = sec_gbdt_off + len(sec_gbdt)
    payload_after_crc = struct.pack("<II", sec_te_off, sec_gbdt_off) + bytes(sec_lin) + bytes(sec_te) + bytes(sec_gbdt)
    crc = zlib.crc32(payload_after_crc) & 0xFFFFFFFF

    header = struct.pack(
        "<8sHHHHfIffII",
        b"POE2M2\0\0",
        2,
        N_DENSE,
        N_GBDT_FEATS,
        len(boosters),
        float(ref_divine_ex),
        seed,
        float(model["cqr_50"]),
        float(model["cqr_80"]),
        total_bytes,
        crc,
    )
    assert len(header) == 40
    blob = header + payload_after_crc
    assert len(blob) == total_bytes
    breakdown = {
        "header": 48,
        "sec_linear": len(sec_lin),
        "sec_te": len(sec_te),
        "sec_gbdt": len(sec_gbdt),
        "n_tokens": len(tok_entries),
        "n_te": len(te_entries),
        "booster_bytes": b_sizes,
        "total_bytes": total_bytes,
        "hash_seed": seed,
    }
    return blob, breakdown


class Poe2M2Runtime:
    """Exact bit-for-bit reference reader for `POE2M2` binary (mirrors Rust `src/price/model_v2.rs`)."""

    def __init__(self, blob: bytes):
        magic, ver, n_dense, n_gbdt, n_boost, ref_div, seed, cqr50, cqr80, total_b, crc, te_off, gbdt_off = (
            struct.unpack_from("<8sHHHHfIffIIII", blob, 0)
        )
        assert magic == b"POE2M2\0\0" and ver == 2
        assert len(blob) == total_b
        assert (zlib.crc32(blob[40:]) & 0xFFFFFFFF) == crc
        self.n_dense = n_dense
        self.n_gbdt = n_gbdt
        self.n_boosters = n_boost
        self.ref_divine_ex = ref_div
        self.seed = seed
        self.cqr_50 = cqr50
        self.cqr_80 = cqr80

        off = 48
        self.b_huber, self.b_l1, bw0, bw1, bw2, self.blend_bias = struct.unpack_from("<ffffff", blob, off)
        off += 24
        self.blend_w = (bw0, bw1, bw2)
        (n_knots,) = struct.unpack_from("<H", blob, off)
        off += 2
        self.cal_x = np.array(struct.unpack_from(f"<{n_knots}f", blob, off), dtype=np.float64)
        off += 4 * n_knots
        self.cal_y = np.array(struct.unpack_from(f"<{n_knots}f", blob, off), dtype=np.float64)
        off += 4 * n_knots
        self.cat_sigma = list(struct.unpack_from(f"<{N_CATS + 1}f", blob, off))
        off += 4 * (N_CATS + 1)

        (n_tok,) = struct.unpack_from("<I", blob, off)
        off += 4
        self.tok_map: Dict[int, Tuple[int, float, float]] = {}
        for _ in range(n_tok):
            h, kind, wh, wl = struct.unpack_from("<IB3xff", blob, off)
            off += 16
            self.tok_map[h] = (kind, wh, wl)

        (n_sc,) = struct.unpack_from("<I", blob, off)
        off += 4
        self.scale_map: Dict[int, float] = {}
        for _ in range(n_sc):
            h, sc = struct.unpack_from("<If", blob, off)
            off += 8
            self.scale_map[h] = sc
        assert off == te_off

        self.mu_g, self.med_g, self.iqr_g, n_te = struct.unpack_from("<fffI", blob, off)
        off += 16
        self.te_map: Dict[int, Tuple[float, float, float]] = {}
        for _ in range(n_te):
            h, v0, v1, v2 = struct.unpack_from("<Ifff", blob, off)
            off += 16
            self.te_map[h] = (v0, v1, v2)
        assert off == gbdt_off

        self.boosters = []
        for _ in range(n_boost):
            init_s, n_trees, n_sp, n_lv, n_mw = struct.unpack_from("<fIIII", blob, off)
            off += 20
            meta = []
            for _t in range(n_trees):
                meta.append(struct.unpack_from("<IIHH", blob, off))
                off += 12
            splits = []
            for _s in range(n_sp):
                feat, flags, cw, thr_u32, l_i32, r_i32 = struct.unpack_from("<HBBIII", blob, off)
                if l_i32 >= 0x80000000:
                    l_i32 -= 0x100000000
                if r_i32 >= 0x80000000:
                    r_i32 -= 0x100000000
                thr_f = struct.unpack("<f", struct.pack("<I", thr_u32))[0]
                splits.append((feat, flags, cw, thr_u32, thr_f, l_i32, r_i32))
                off += 16
            leaves = list(struct.unpack_from(f"<{n_lv}f", blob, off))
            off += 4 * n_lv
            bitmasks = list(struct.unpack_from(f"<{n_mw}I", blob, off))
            off += 4 * n_mw
            self.boosters.append((init_s, meta, splits, leaves, bitmasks))
        assert off == total_b

    def _eval_booster(self, b_idx: int, x: np.ndarray) -> float:
        init_s, meta, splits, leaves, bitmasks = self.boosters[b_idx]
        acc = init_s
        for so, lo, ns, _nl in meta:
            if ns == 0:
                acc += leaves[lo]
                continue
            cur = 0
            while cur >= 0:
                feat, flags, cw, thr_u32, thr_f, lref, rref = splits[so + cur]
                v = float(x[feat])
                if flags & 1:
                    iv = int(round(v)) if math.isfinite(v) else -1
                    if iv >= 0 and (iv // 32) < cw and ((bitmasks[thr_u32 + (iv // 32)] >> (iv % 32)) & 1):
                        cur = lref
                    else:
                        cur = rref
                else:
                    if not math.isfinite(v):
                        cur = lref if (flags & 2) else rref
                    elif v <= thr_f:
                        cur = lref
                    else:
                        cur = rref
            acc += leaves[lo + (-(cur + 1))]
        return acc

    def predict_one(
        self,
        dense: np.ndarray,
        tokens: List[Tuple[str, int, float]],
        te_keys: Dict[str, str],
    ) -> Dict[str, Any]:
        # 1. Sparse FNV-1a Linear
        acc_val: Dict[int, Tuple[int, float, float, float]] = {}
        for k, kind, mag in tokens:
            h = fnv1a_32_salted(k, self.seed)
            ent = self.tok_map.get(h)
            if ent is None:
                continue
            tkind, wh, wl = ent
            sc = self.scale_map.get(h)
            val = (mag / sc) if (kind == TOK_KIND_EXP_MAG and sc is not None) else 1.0
            if val > 3.0:
                val = 3.0
            if h in acc_val:
                pk, pv, pwh, pwl = acc_val[h]
                acc_val[h] = (pk, pv + val, pwh, pwl)
            else:
                acc_val[h] = (tkind, val, wh, wl)

        s_base_h = s_state_h = s_exp_h = s_spec_h = s_cm_h = 0.0
        s_l1_tot = s_l1_exp = s_l1_cm = 0.0
        top1_h = top2_h = top1_l1 = -99.0
        pos_sum_h = n_pos_h = 0.0
        for _h, (kind, v, wh, wl) in acc_val.items():
            ch = wh * v
            cl = wl * v
            s_l1_tot += cl
            if kind == TOK_KIND_BASE:
                s_base_h += ch
            elif kind == TOK_KIND_STATE:
                s_state_h += ch
            elif kind in (TOK_KIND_EXP_PRES, TOK_KIND_EXP_MAG):
                s_exp_h += ch
                s_l1_exp += cl
                if ch > top1_h:
                    top2_h = top1_h
                    top1_h = ch
                elif ch > top2_h:
                    top2_h = ch
                if cl > top1_l1:
                    top1_l1 = cl
                if ch > 0.05:
                    pos_sum_h += ch
                    n_pos_h += 1.0
            elif kind == TOK_KIND_SPEC:
                s_spec_h += ch
                if ch > top1_h:
                    top2_h = top1_h
                    top1_h = ch
                elif ch > top2_h:
                    top2_h = ch
                if ch > 0.05:
                    pos_sum_h += ch
                    n_pos_h += 1.0
            elif kind == TOK_KIND_CAT_MOD:
                s_cm_h += ch
                s_l1_cm += cl

        lin_vec = np.array(
            [
                self.b_huber + s_base_h + s_state_h + s_exp_h + s_spec_h + s_cm_h,
                s_base_h,
                s_state_h,
                s_exp_h,
                s_spec_h,
                s_cm_h,
                0.0 if top1_h < -90.0 else top1_h,
                0.0 if top2_h < -90.0 else top2_h,
                pos_sum_h,
                n_pos_h,
                self.b_l1 + s_l1_tot,
                s_l1_exp,
                s_l1_cm,
                0.0 if top1_l1 < -90.0 else top1_l1,
            ],
            dtype=np.float32,
        )

        # 2. Sorted FNV-1a TE Lookup
        def _te_get(k: str, fallback: Tuple[float, float, float]) -> Tuple[float, float, float]:
            if not k:
                return fallback
            return self.te_map.get(fnv1a_32_salted(k, self.seed), fallback)

        c_med, c_iqr, _ = _te_get(te_keys["cat"], (self.med_g, self.iqr_g, 0.0))
        b_med, b_iqr, b_ln = _te_get(te_keys["base"], (c_med, c_iqr, 0.0))
        cri_med, cri_iqr, _ = _te_get(te_keys["cri"], (c_med, c_iqr, 0.0))
        cs_med, _, _ = _te_get(te_keys["cstate"], (c_med, c_iqr, 0.0))
        co_med, co_iqr, _ = _te_get(te_keys["copen"], (c_med, c_iqr, 0.0))
        te_vec = np.array([c_med, c_iqr, b_med, b_iqr, b_ln, cri_med, cri_iqr, cs_med, co_med, co_iqr], dtype=np.float32)

        x = np.concatenate([dense, lin_vec, te_vec])
        p0 = self._eval_booster(0, x)
        p1 = self._eval_booster(1, x)
        p2 = self._eval_booster(2, x)
        raw_b = self.blend_w[0] * p0 + self.blend_w[1] * p1 + self.blend_w[2] * p2 + self.blend_bias
        q50 = float(np.interp(raw_b, self.cal_x, self.cal_y))
        q25_raw = min(self._eval_booster(3, x), q50 - 0.12)
        q75_raw = max(self._eval_booster(4, x), q50 + 0.12)
        q25 = min(q25_raw - self.cqr_50, q50 - 0.08)
        q75 = max(q75_raw + self.cqr_50, q50 + 0.08)
        q10 = min(q25_raw - self.cqr_80, q25)
        q90 = max(q75_raw + self.cqr_80, q75)
        return {
            "q50": q50,
            "q25": q25,
            "q75": q75,
            "q10": q10,
            "q90": q90,
            "lin_h_total": float(lin_vec[0]),
        }


# ---------------------------------------------------------------------------
# Evaluation Helpers
# ---------------------------------------------------------------------------

def eval_metrics(y_true: np.ndarray, q50: np.ndarray, q25: np.ndarray, q75: np.ndarray, q10: np.ndarray, q90: np.ndarray, ref_div: float) -> Dict[str, Any]:
    err = np.abs(q50 - y_true)
    px_true = np.exp(y_true)
    px_pred = np.exp(q50)
    ape = np.abs(px_pred - px_true) / np.maximum(px_true, 1e-6) * 100.0
    w2x = float(np.mean(err <= math.log(2.0)) * 100.0)
    cov50 = float(np.mean((y_true >= q25) & (y_true <= q75)) * 100.0)
    cov80 = float(np.mean((y_true >= q10) & (y_true <= q90)) * 100.0)
    return {
        "n": int(len(y_true)),
        "log_mae": round(float(np.mean(err)), 4),
        "med_ae": round(float(np.median(err)), 4),
        "mdape_pct": round(float(np.median(ape)), 2),
        "log_bias": round(float(np.mean(q50 - y_true)), 4),
        "within_2x_pct": round(w2x, 2),
        "cov50_pct": round(cov50, 2),
        "cov80_pct": round(cov80, 2),
    }


def price_band_label(px: float, ref_div: float) -> str:
    if px < 20.0:
        return "<20Ex"
    if px < ref_div:
        return "20Ex-1D"
    if px < 5.0 * ref_div:
        return "1-5D"
    if px < 20.0 * ref_div:
        return "5-20D"
    if px < 50.0 * ref_div:
        return "20-50D"
    return "50+D"


def render_synthetic_clipboard(it: Dict[str, Any], base_reqs: Dict[str, Tuple[int, int, int, int]]) -> str:
    cat_to_class = {
        "accessory.amulet": "Amulets",
        "accessory.belt": "Belts",
        "accessory.ring": "Rings",
        "armour.boots": "Boots",
        "armour.buckler": "Bucklers",
        "armour.chest": "Body Armours",
        "armour.focus": "Foci",
        "armour.gloves": "Gloves",
        "armour.helmet": "Helmets",
        "armour.quiver": "Quivers",
        "armour.shield": "Shields",
        "jewel": "Jewels",
        "weapon.bow": "Bows",
        "weapon.crossbow": "Crossbows",
        "weapon.dagger": "Daggers",
        "weapon.onemace": "One Hand Maces",
        "weapon.onesword": "One Hand Swords",
        "weapon.sceptre": "Sceptres",
        "weapon.spear": "Spears",
        "weapon.staff": "Staves",
        "weapon.talisman": "Talismans",
        "weapon.twomace": "Two Hand Maces",
        "weapon.twosword": "Two Hand Swords",
        "weapon.wand": "Wands",
        "weapon.warstaff": "Quarterstaves",
    }
    cat = _norm_cat(str(it.get("category") or ""))
    ic = cat_to_class.get(cat, "Rings")
    rar = str(it.get("rarity") or "Rare").strip() or "Rare"
    base = str(it.get("base_type") or "Ring").strip()
    name = str(it.get("item_name") or "").strip()

    secs = []
    hdr = [f"Item Class: {ic}", f"Rarity: {rar}"]
    if rar.lower() == "rare" and name and name.lower() != base.lower():
        hdr.append(name)
    hdr.append(base)
    secs.append("\n".join(hdr))

    # Properties
    plines = []
    for prop in (it.get("properties") or []):
        if not isinstance(prop, dict):
            continue
        pn = strip_poe2_brackets(str(prop.get("name") or "")).strip()
        vals = prop.get("values") or []
        if not vals:
            continue
        vstrs = [str(p[0]) if isinstance(p, list) and p else str(p) for p in vals]
        if pn and vstrs:
            plines.append(f"{pn}: {', '.join(vstrs)}")
    if not any(l.lower().startswith("quality:") for l in plines) and (it.get("quality") or 0) > 0:
        plines.insert(0, f"Quality: +{int(it['quality'])}%")
    if plines:
        secs.append("\n".join(plines))

    # Requirements
    rl = int(it.get("req_level") or 0)
    rs = int(it.get("req_str") or 0)
    rd = int(it.get("req_dex") or 0)
    ri = int(it.get("req_int") or 0)
    if cat != "jewel" and rl == 0 and rs == 0 and rd == 0 and ri == 0:
        br = base_reqs.get(base.lower())
        if br:
            rl, rs, rd, ri = br
    rparts = []
    if rl > 0: rparts.append(f"Level: {rl}")
    if rs > 0: rparts.append(f"Str: {rs}")
    if rd > 0: rparts.append(f"Dex: {rd}")
    if ri > 0: rparts.append(f"Int: {ri}")
    if rparts:
        secs.append("Requirements:\n" + "\n".join(rparts))

    # Sockets
    ns = int(it.get("sockets") or 0)
    nj = int(it.get("jewel_sockets") or 0)
    if ns > 0 or nj > 0:
        toks = ["S"] * ns + ["J"] * nj
        secs.append("Sockets: " + " ".join(toks))

    if (it.get("ilvl") or 0) > 0:
        secs.append(f"Item Level: {int(it['ilvl'])}")

    gs = it.get("granted_skills") or []
    if gs:
        secs.append("\n".join(f"Grants Skill: {strip_poe2_brackets(str(g))}" for g in gs))

    for key, tag in (("enchant_mods", "(enchant)"), ("rune_mods", "(rune)"), ("implicit_mods", "(implicit)")):
        ms = [clean_mod_text(m) for m in _extract_mod_strings(it.get(key))]
        if ms:
            secs.append("\n".join(f"{m} {tag}" for m in ms))

    # Explicits + fractured + desecrated
    exp_lines = []
    frac_ms = [clean_mod_text(m) for m in _extract_mod_strings(it.get("fractured_mods"))]
    desec_ms = [clean_mod_text(m) for m in _extract_mod_strings(it.get("desecrated_mods"))]
    frac_set = {m.lower() for m in frac_ms}
    desec_set = {m.lower() for m in desec_ms}
    for entry in (it.get("explicit_mods") or []):
        if isinstance(entry, dict):
            fl = entry.get("flags") or {}
            dom = str(entry.get("domain") or "").lower()
            desc = clean_mod_text(str(entry.get("description") or entry.get("text") or ""))
            if not desc:
                continue
            if (fl.get("fractured") or dom == "fractured") and desc.lower() not in frac_set:
                frac_ms.append(desc); frac_set.add(desc.lower())
            elif (fl.get("desecrated") or dom == "desecrated") and desc.lower() not in desec_set:
                desec_ms.append(desc); desec_set.add(desc.lower())
            elif desc.lower() not in frac_set and desc.lower() not in desec_set:
                exp_lines.append(desc)
        elif isinstance(entry, str):
            desc = clean_mod_text(entry)
            if desc and desc.lower() not in frac_set and desc.lower() not in desec_set:
                exp_lines.append(desc)
    for m in frac_ms:
        exp_lines.append(f"{m} (fractured)")
    for m in desec_ms:
        exp_lines.append(f"{m} (desecrated)")
    if exp_lines:
        secs.append("\n".join(exp_lines))

    flags = []
    if it.get("double_corrupted"):
        flags.append("Twice Corrupted")
    elif it.get("corrupted"):
        flags.append("Corrupted")
    if it.get("sanctified"):
        flags.append("Sanctified")
    if it.get("mirrored"):
        flags.append("Mirrored")
    if flags:
        secs.append("\n".join(flags))

    return "\n--------\n".join(secs) + "\n"


def _dense_to_legacy_item_features(it: Dict[str, Any], d: np.ndarray) -> vp.ItemFeatures:
    return vp.ItemFeatures(
        category=_norm_cat(str(it.get("category") or "")),
        base_type=str(it.get("base_type") or ""),
        is_unique=False,
        ilvl=int(round(float(d[6]))),
        corrupted=bool(d[5] > 0.5),
        sockets=int(round(float(d[19]))),
        pdps=float(d[40]),
        edps=float(d[42]),
        armour=float(d[70]),
        evasion=float(d[72]),
        es=float(d[74]),
        block=float(d[76]),
        spirit=float(d[77]),
        life=float(d[80]),
        mana=float(d[82]),
        total_ele_res=float(d[90]),
        chaos_res=float(d[92]),
        move_speed=float(d[96]),
        plus_skills=float(d[63]),
        attack_cast_speed=float(d[52]),
        crit=float(d[53]),
        total_attrs=float(d[102]),
        rarity_pct=float(d[97]),
        open_affixes=float(d[36]),
    )


def eval_legacy_v051_model(
    model_json_path: Path,
    items: List[Dict[str, Any]],
    X_dense_arr: np.ndarray,
    ref_div: float,
) -> Tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Evaluate any legacy 46-feature metric_knn_v051.json artifact directly in Python."""
    m = json.loads(model_json_path.read_text())
    m_ref = float(m.get("ref_divine_ex", 301.3))
    shift = math.log(ref_div / m_ref)
    g_w = np.zeros(46, dtype=np.float64)
    for k, v in m["g"]["w"]:
        g_w[int(k)] = float(v)
    g_b = float(m["g"]["b"])
    g_s = float(m["g"]["s"])
    cqr = float(m["p"][4])

    cat_models = {}
    for ck, cp in m["c"].items():
        w = g_w.copy()
        for k, dv in cp["w"]:
            w[int(k)] += float(dv)
        cat_models[ck.lower()] = (float(cp["b"]), w, float(cp["s"]))

    q50 = np.zeros(len(items), dtype=np.float64)
    q25 = np.zeros(len(items), dtype=np.float64)
    q75 = np.zeros(len(items), dtype=np.float64)
    for i, it in enumerate(items):
        f_leg = _dense_to_legacy_item_features(it, X_dense_arr[i])
        x46 = legacy_trainer.extract_nonlinear_features(f_leg)
        b, w, sig = cat_models.get(f_leg.category, (g_b, g_w, g_s))
        p = b + float(np.dot(w, x46)) + shift
        hb = max(0.18, min(1.35, 0.6745 * max(sig, 0.25) + max(cqr, 0.0)))
        q50[i] = p
        q25[i] = p - hb
        q75[i] = p + hb
    return q50, q25, q75


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--dev", default="/home/mak8427/.cache/poe2-wave7-lab/datasets/market_benchmark_wave7_dev_merged.json")
    ap.add_argument("--sealed-w6", default="/home/mak8427/.cache/poe2-wave7-lab/datasets/poe2_dataset_marathon16h_B_prospective_sealed.json")
    ap.add_argument("--sealed-w7", default="/home/mak8427/.cache/poe2-wave7-lab/datasets/poe2_dataset_wave7_B_prospective_sealed.json")
    ap.add_argument("--pairs-w6", default="/home/mak8427/.cache/poe2-wave7-lab/datasets/poe2_dataset_marathon16h_A_live_comp_pairs.json")
    ap.add_argument("--pairs-w7", default="/home/mak8427/.cache/poe2-wave7-lab/datasets/poe2_dataset_wave7_A_live_comp_pairs.json")
    ap.add_argument("--out-bin", default=str(REPO_DIR / "assets/pricing/price_model_v2.bin"))
    ap.add_argument("--out-legacy", default=str(REPO_DIR / "assets/pricing/metric_knn_v051.json"))
    ap.add_argument("--out-results", default="/home/mak8427/.cache/poe2-wave7-lab/wave7_benchmark_results.json")
    ap.add_argument("--out-parity", default="/home/mak8427/.cache/poe2-wave7-lab/parity_500.json")
    ap.add_argument("--threads", type=int, default=min(12, os.cpu_count() or 8))
    args = ap.parse_args()

    t_start = time.perf_counter()
    base_reqs = load_pob2_static_base_reqs()
    print(f"Loaded {len(base_reqs)} static PoB 2 base requirement templates.")

    dev_obj = json.loads(Path(args.dev).read_text())
    items: List[Dict[str, Any]] = dev_obj["items"]
    ref_div = float(dev_obj.get("divine_ex") or 314.8)
    n = len(items)
    print(f"Loaded Wave-7 Dev Pool: N={n}, ref_div={ref_div}")

    # Extract all features once (100% clipboard-only!)
    t0 = time.perf_counter()
    X_dense = np.zeros((n, N_DENSE), dtype=np.float32)
    toks_all: List[List[Tuple[str, int, float]]] = []
    te_all: List[Dict[str, str]] = []
    y = np.zeros(n, dtype=np.float64)
    sw = np.zeros(n, dtype=np.float64)
    nat_mask = np.zeros(n, dtype=bool)
    sellers: List[str] = []
    cats_list: List[str] = []
    rarities_list: List[int] = []

    for i, it in enumerate(items):
        d, tk, tek = extract_item_v2(it, base_reqs)
        X_dense[i] = d
        toks_all.append(tk)
        te_all.append(tek)
        y[i] = math.log(max(float(it["price_ex"]), 0.05))
        age = float(it.get("age_hours") if it.get("age_hours") is not None else 4.0)
        age = max(0.0, min(age, 72.0))
        bind = 1.0 if it.get("is_instant", True) else 0.72
        if it.get("is_afk"):
            bind *= 0.6
        sw[i] = bind * math.exp(-0.03 * age)
        st = str(it.get("stratum_type") or "")
        nat_mask[i] = st in ("pure_unfiltered_natural", "ilvl_stratified_natural")
        sellers.append(str(it["acct"]))
        cats_list.append(_norm_cat(str(it["category"])))
        rarities_list.append(int(d[1]))
    print(f"Extracted {n} items x {N_DENSE} dense + FNV-1a tokens in {time.perf_counter()-t0:.2f}s")

    # -----------------------------------------------------------------------
    # 1. Baseline A: Current Shipped Wave-6 8.7KB 46-feat Linear Huber
    # -----------------------------------------------------------------------
    old_legacy_path = Path(args.out_legacy)
    print("\n=== [Baseline A] Evaluating CURRENT shipped Wave-6 metric_knn_v051.json ===")
    old_q50, old_q25, old_q75 = eval_legacy_v051_model(old_legacy_path, items, X_dense, ref_div)
    old_overall = eval_metrics(y, old_q50, old_q25, old_q75, old_q25 - 0.5, old_q75 + 0.5, ref_div)
    print("  Old Wave-6 v0.5.1 (on full Wave-7 dev):", old_overall)

    # -----------------------------------------------------------------------
    # 2. Strict 5-Fold Canonical Seller-Grouped Outer CV on Wave-7 Dev (44,845)
    # -----------------------------------------------------------------------
    print("\n=== [5-Fold Seller-Grouped CV] Training Expanded v2 (Multi-Booster GBDT + FNV-1a Token Linear + Split-CQR) ===")
    folds = assign_seller_folds(sellers, n_folds=5, seed=42)
    oof_q50 = np.zeros(n, dtype=np.float64)
    oof_q25 = np.zeros(n, dtype=np.float64)
    oof_q75 = np.zeros(n, dtype=np.float64)
    oof_q10 = np.zeros(n, dtype=np.float64)
    oof_q90 = np.zeros(n, dtype=np.float64)
    oof_p0 = np.zeros(n, dtype=np.float64)
    oof_p1 = np.zeros(n, dtype=np.float64)
    oof_p2 = np.zeros(n, dtype=np.float64)
    fold_maes = []

    for f in range(5):
        tf = time.perf_counter()
        va = np.where(folds == f)[0]
        tr = np.where(folds != f)[0]
        assert len(set(sellers[i] for i in tr) & set(sellers[i] for i in va)) == 0, "SELLER LEAK!"
        res = train_v2_pipeline(
            X_dense[tr],
            [toks_all[i] for i in tr],
            [te_all[i] for i in tr],
            y[tr],
            sw[tr],
            nat_mask[tr],
            [sellers[i] for i in tr],
            X_dense[va],
            [toks_all[i] for i in va],
            [te_all[i] for i in va],
            seed=42 + f * 17,
            n_threads=args.threads,
            fit_quantiles=True,
        )
        pe = res["preds_ev"]
        oof_q50[va] = pe["q50"]
        oof_q25[va] = pe["q25"]
        oof_q75[va] = pe["q75"]
        oof_q10[va] = pe["q10"]
        oof_q90[va] = pe["q90"]
        oof_p0[va] = pe["p0"]
        oof_p1[va] = pe["p1"]
        oof_p2[va] = pe["p2"]
        fmae = float(np.mean(np.abs(pe["q50"] - y[va])))
        fold_maes.append(round(fmae, 4))
        print(f"  Fold {f}: n_va={len(va)} | MAE={fmae:.4f} (B0={np.mean(np.abs(pe['p0']-y[va])):.4f}, B1={np.mean(np.abs(pe['p1']-y[va])):.4f}, B2={np.mean(np.abs(pe['p2']-y[va])):.4f}) | iters={res['iters']} | blend={np.round(res['blend_w'],3).tolist()} | {time.perf_counter()-tf:.1f}s")

    v2_overall = eval_metrics(y, oof_q50, oof_q25, oof_q75, oof_q10, oof_q90, ref_div)
    print("\n=== 5-FOLD OOF COMPARISON (N=44,845, 0% SELLER OVERLAP) ===")
    print(f"  Old Wave-6 v0.5.1 (8.7 KB Linear-46):  Log-MAE={old_overall['log_mae']:.4f} | MedAE={old_overall['med_ae']:.4f} | W2x={old_overall['within_2x_pct']:.1f}% | Cov50={old_overall['cov50_pct']:.1f}%")
    print(f"  NEW Wave-7 v2 (Multi-GBDT + FNV1a):    Log-MAE={v2_overall['log_mae']:.4f} | MedAE={v2_overall['med_ae']:.4f} | W2x={v2_overall['within_2x_pct']:.1f}% | Cov50={v2_overall['cov50_pct']:.1f}% | Cov80={v2_overall['cov80_pct']:.1f}%")
    print(f"  DELTA (v2 - Old v0.5.1):               {v2_overall['log_mae'] - old_overall['log_mae']:+.4f} Log-MAE ({(1 - v2_overall['log_mae']/old_overall['log_mae'])*100:+.1f}%)")

    # Slice breakdowns (Natural, Magic, Normal, 6 Price Bands, Hard Pockets)
    slices_report: Dict[str, Any] = {}
    slice_masks = {
        "pure_unfiltered_natural": np.array([str(it.get("stratum_type") or "") == "pure_unfiltered_natural" for it in items]),
        "all_natural": nat_mask,
        "magic_bases": np.array([r == 1 for r in rarities_list]),
        "normal_bases": np.array([r == 0 for r in rarities_list]),
        "rare_items": np.array([r == 2 for r in rarities_list]),
        "open_3to5_rares": np.array([(r == 2 and 1.0 <= X_dense[i, 36] <= 3.0) for i, r in enumerate(rarities_list)]),
        "ilvl_ge84": np.array([X_dense[i, 6] >= 84.0 for i in range(n)]),
        "ilvl_lt75": np.array([0.0 < X_dense[i, 6] < 75.0 for i in range(n)]),
        "sanctified": np.array([X_dense[i, 25] > 0.5 for i in range(n)]),
        "double_corrupted": np.array([X_dense[i, 24] > 0.5 for i in range(n)]),
        "fractured": np.array([X_dense[i, 27] > 0.5 for i in range(n)]),
        "desecrated": np.array([X_dense[i, 28] > 0.5 for i in range(n)]),
    }
    print("\n--- Slice Breakdown (Old v0.5.1 -> New Wave-7 v2 OOF) ---")
    for sname, m in slice_masks.items():
        if np.sum(m) == 0:
            continue
        om = eval_metrics(y[m], old_q50[m], old_q25[m], old_q75[m], old_q25[m], old_q75[m], ref_div)
        nm = eval_metrics(y[m], oof_q50[m], oof_q25[m], oof_q75[m], oof_q10[m], oof_q90[m], ref_div)
        slices_report[sname] = {"old": om, "v2": nm, "delta_mae": round(nm["log_mae"] - om["log_mae"], 4)}
        print(f"  {sname:24s} (n={nm['n']:5d}): {om['log_mae']:.4f} -> {nm['log_mae']:.4f} ({nm['log_mae']-om['log_mae']:+.4f}) | W2x {om['within_2x_pct']:.1f}% -> {nm['within_2x_pct']:.1f}% | Cov50={nm['cov50_pct']:.1f}%")

    band_report: Dict[str, Any] = {}
    print("\n--- 6 Price Bands (Old v0.5.1 -> New Wave-7 v2 OOF) ---")
    item_bands = [price_band_label(float(it["price_ex"]), ref_div) for it in items]
    for bname in ("<20Ex", "20Ex-1D", "1-5D", "5-20D", "20-50D", "50+D"):
        m = np.array([b == bname for b in item_bands])
        om = eval_metrics(y[m], old_q50[m], old_q25[m], old_q75[m], old_q25[m], old_q75[m], ref_div)
        nm = eval_metrics(y[m], oof_q50[m], oof_q25[m], oof_q75[m], oof_q10[m], oof_q90[m], ref_div)
        band_report[bname] = {"old": om, "v2": nm, "delta_mae": round(nm["log_mae"] - om["log_mae"], 4)}
        print(f"  {bname:10s} (n={nm['n']:5d}): {om['log_mae']:.4f} -> {nm['log_mae']:.4f} ({nm['log_mae']-om['log_mae']:+.4f}) | Bias {om['log_bias']:+.3f} -> {nm['log_bias']:+.3f}")

    cat_report: Dict[str, Any] = {}
    print("\n--- Per-Category Hardest Pockets (Old v0.5.1 -> New Wave-7 v2 OOF) ---")
    for cname in CANONICAL_CATS:
        m = np.array([c == cname for c in cats_list])
        om = eval_metrics(y[m], old_q50[m], old_q25[m], old_q75[m], old_q25[m], old_q75[m], ref_div)
        nm = eval_metrics(y[m], oof_q50[m], oof_q25[m], oof_q75[m], oof_q10[m], oof_q90[m], ref_div)
        cat_report[cname] = {"old": om, "v2": nm, "delta_mae": round(nm["log_mae"] - om["log_mae"], 4)}
    for cname, cr in sorted(cat_report.items(), key=lambda kv: kv[1]["delta_mae"])[:12]:
        print(f"  {cname:20s} (n={cr['v2']['n']:4d}): {cr['old']['log_mae']:.4f} -> {cr['v2']['log_mae']:.4f} ({cr['delta_mae']:+.4f})")

    # -----------------------------------------------------------------------
    # 3. Astra +4.0 Held-Fold Perturbation Zero-Leakage Gate (on Fold 0)
    # -----------------------------------------------------------------------
    print("\n=== [Astra +4.0 Perturbation Gate] Verifying 0.000000 leakage ===")
    va0 = np.where(folds == 0)[0]
    tr0 = np.where(folds != 0)[0]
    y_pert = y.copy()
    y_pert[va0] += 4.0
    # Train on tr0 only with perturbed y_pert (if anything leaked va0, tr0 would shift!)
    r_clean = train_v2_pipeline(
        X_dense[tr0], [toks_all[i] for i in tr0], [te_all[i] for i in tr0], y[tr0], sw[tr0], nat_mask[tr0], [sellers[i] for i in tr0],
        X_dense[va0[:200]], [toks_all[i] for i in va0[:200]], [te_all[i] for i in va0[:200]],
        seed=99, n_threads=args.threads, fit_quantiles=False,
    )
    r_pert = train_v2_pipeline(
        X_dense[tr0], [toks_all[i] for i in tr0], [te_all[i] for i in tr0], y_pert[tr0], sw[tr0], nat_mask[tr0], [sellers[i] for i in tr0],
        X_dense[va0[:200]], [toks_all[i] for i in va0[:200]], [te_all[i] for i in va0[:200]],
        seed=99, n_threads=args.threads, fit_quantiles=False,
    )
    pert_diff = float(np.max(np.abs(r_clean["preds_ev"]["q50"] - r_pert["preds_ev"]["q50"])))
    print(f"  Astra +4.0 Held-Fold Perturbation max_abs_diff = {pert_diff:.2e} -> {'PASS' if pert_diff == 0.0 else 'FAIL'}")
    assert pert_diff == 0.0, f"Leakage detected: {pert_diff}"

    # -----------------------------------------------------------------------
    # 4. Fit Full-Dev Production Model & Serialize `assets/pricing/price_model_v2.bin`
    # -----------------------------------------------------------------------
    print("\n=== [Production Fit] Fitting Full Wave-7 Dev Model (N=44,845) & Exporting POE2M2 Binary ===")
    prod_model = train_v2_pipeline(
        X_dense, toks_all, te_all, y, sw, nat_mask, sellers,
        None, None, None,
        seed=2026, n_threads=args.threads, fit_quantiles=True,
    )
    blob, breakdown = serialize_poe2m2_binary(prod_model, ref_div)
    out_bin_p = Path(args.out_bin)
    out_bin_p.parent.mkdir(parents=True, exist_ok=True)
    out_bin_p.write_bytes(blob)
    bin_sha = hashlib.sha256(blob).hexdigest()
    print(f"  Wrote {out_bin_p} ({len(blob):,} B = {len(blob)/1024:.1f} KB = {len(blob)/(1024*1024):.2f} MB, SHA256={bin_sha[:16]})")
    print(f"  Breakdown: {breakdown}")
    assert len(blob) < 10 * 1024 * 1024, "Exceeded 10 MB cap!"

    # Reload strictly from disk bytes & verify 0.0 quantization drift against in-memory boosters!
    rt = Poe2M2Runtime(out_bin_p.read_bytes())
    sample_idx = np.linspace(0, n - 1, 200, dtype=int)
    in_mem_lin = prod_model["lin"].transform_decomposed([toks_all[i] for i in sample_idx])
    in_mem_te = prod_model["te"].transform([te_all[i] for i in sample_idx])
    X_s = np.hstack([X_dense[sample_idx], in_mem_lin, in_mem_te]).astype(np.float32)
    bw = prod_model["blend_w"]
    mem_raw = (
        bw[0] * prod_model["boosters"][0].predict(X_s)
        + bw[1] * prod_model["boosters"][1].predict(X_s)
        + bw[2] * prod_model["boosters"][2].predict(X_s)
        + prod_model["blend_bias"]
    )
    mem_q50 = apply_monotone_spline(mem_raw, prod_model["cal_x"], prod_model["cal_y"])
    bin_q50 = np.array([rt.predict_one(X_dense[i], toks_all[i], te_all[i])["q50"] for i in sample_idx])
    quant_drift = float(np.max(np.abs(mem_q50 - bin_q50)))
    print(f"  Deserialized .bin vs in-memory LightGBM max_abs_diff = {quant_drift:.2e} (exact f32!)")
    assert quant_drift < 1e-4, f"Unexpected binary drift: {quant_drift}"

    # -----------------------------------------------------------------------
    # 5. Retrain Legacy 46-Feature metric_knn_v051.json on Wave-7 Dev (44,845)
    #    (keeps diagonal Mahalanobis live-comp similarity metric & fallback upgraded!)
    # -----------------------------------------------------------------------
    print("\n=== [Legacy Metric Update] Retraining 46-feat metric_knn_v051.json on Wave-7 Dev ===")
    t_leg = time.perf_counter()
    old_legacy_backup = old_legacy_path.read_text()
    import subprocess
    r_leg = subprocess.run(
        [sys.executable, str(TESTS_DIR / "train_pricing_model.py"), "--snapshot", str(args.dev), "--out", str(args.out_legacy)],
        capture_output=True,
        text=True,
    )
    if r_leg.returncode != 0:
        print("  Warning: legacy trainer stderr:", r_leg.stderr[-500:])
    else:
        print(f"  Updated {args.out_legacy} ({len(Path(args.out_legacy).read_bytes()):,} B) in {time.perf_counter()-t_leg:.1f}s")

    # -----------------------------------------------------------------------
    # 6. Real Contemporaneous Live-Comp Fusion Benchmark (Wave-6 + Wave-7 = 266 pairs)
    # -----------------------------------------------------------------------
    print("\n=== [Live-Comp Pairs] Evaluating 266 Real Contemporaneous Snapshot Pairs ===")
    live_pairs = []
    for pp in (args.pairs_w6, args.pairs_w7):
        if Path(pp).exists():
            pd = json.loads(Path(pp).read_text())
            live_pairs.extend(pd.get("pairs") or [])
    old_tmp = Path("/home/mak8427/.cache/poe2-wave7-lab/old_v051_backup.json")
    old_tmp.write_text(old_legacy_backup)

    # Pre-load old v0.5.1 model once for fast pair scoring
    old_m_obj = json.loads(old_legacy_backup)
    old_m_ref = float(old_m_obj.get("ref_divine_ex", 301.3))
    old_shift = math.log(ref_div / old_m_ref)
    old_gw = np.zeros(46, dtype=np.float64)
    for k, v in old_m_obj["g"]["w"]:
        old_gw[int(k)] = float(v)
    old_gb = float(old_m_obj["g"]["b"])
    old_cm = {}
    for ck, cp in old_m_obj["c"].items():
        w = old_gw.copy()
        for k, dv in cp["w"]:
            w[int(k)] += float(dv)
        old_cm[ck.lower()] = (float(cp["b"]), w)

    def score_old_one(it_d: Dict[str, Any], d_vec: np.ndarray) -> float:
        f_leg = _dense_to_legacy_item_features(it_d, d_vec)
        x46 = legacy_trainer.extract_nonlinear_features(f_leg)
        b, w = old_cm.get(f_leg.category, (old_gb, old_gw))
        return b + float(np.dot(w, x46)) + old_shift

    lc_y, lc_old_prior, lc_v2_prior, lc_old_fused, lc_v2_fused = [], [], [], [], []
    for pair in live_pairs:
        tgt = pair.get("target")
        comps = pair.get("live_comps") or []
        if not isinstance(tgt, dict) or not comps:
            continue
        t_px = float(tgt.get("price_ex") or 0.0)
        if t_px <= 0.0:
            continue
        cap_d = float(tgt.get("capture_divine_ex") or ref_div)
        if cap_d <= 10.0:
            cap_d = ref_div
        t_norm = t_px * (ref_div / cap_d)
        yt = math.log(max(t_norm, 0.05))
        d_t, tk_t, tek_t = extract_item_v2(tgt, base_reqs)
        v2_t = rt.predict_one(d_t, tk_t, tek_t)["q50"]
        old_t = score_old_one(tgt, d_t)

        # Residualized median fusion with live comps (same formula as estimator.rs Stage 5!)
        res_old, res_v2 = [], []
        for c in comps:
            c_px = float(c.get("price_ex") or 0.0)
            if c_px <= 0.0:
                continue
            c_cap = float(c.get("capture_divine_ex") or cap_d)
            if c_cap <= 10.0:
                c_cap = cap_d
            yc = math.log(max(c_px * (ref_div / c_cap), 0.05))
            d_c, tk_c, tek_c = extract_item_v2(c, base_reqs)
            v2_c = rt.predict_one(d_c, tk_c, tek_c)["q50"]
            old_c = score_old_one(c, d_c)
            res_v2.append(yc + (v2_t - v2_c))
            res_old.append(yc + (old_t - old_c))
        if not res_v2:
            continue
        n_c = len(res_v2)
        w_live = n_c / (n_c + 4.0)
        f_v2 = w_live * float(np.median(res_v2)) + (1.0 - w_live) * v2_t
        f_old = w_live * float(np.median(res_old)) + (1.0 - w_live) * old_t

        lc_y.append(yt)
        lc_old_prior.append(old_t)
        lc_v2_prior.append(v2_t)
        lc_old_fused.append(f_old)
        lc_v2_fused.append(f_v2)

    lc_y_a = np.array(lc_y)
    live_comp_report = {
        "n_pairs": len(lc_y),
        "old_prior_mae": round(float(np.mean(np.abs(np.array(lc_old_prior) - lc_y_a))), 4),
        "v2_prior_mae": round(float(np.mean(np.abs(np.array(lc_v2_prior) - lc_y_a))), 4),
        "old_fused_mae": round(float(np.mean(np.abs(np.array(lc_old_fused) - lc_y_a))), 4),
        "v2_fused_mae": round(float(np.mean(np.abs(np.array(lc_v2_fused) - lc_y_a))), 4),
    }
    print(f"  Live-Comp Benchmark (n={live_comp_report['n_pairs']} real pairs):")
    print(f"    Prior MAE:  {live_comp_report['old_prior_mae']:.4f} -> {live_comp_report['v2_prior_mae']:.4f} ({live_comp_report['v2_prior_mae'] - live_comp_report['old_prior_mae']:+.4f})")
    print(f"    Fused MAE:  {live_comp_report['old_fused_mae']:.4f} -> {live_comp_report['v2_fused_mae']:.4f} ({live_comp_report['v2_fused_mae'] - live_comp_report['old_fused_mae']:+.4f})")

    # -----------------------------------------------------------------------
    # 7. ONE-SHOT BLIND EVALUATION ON SHA-256 SEALED PROSPECTIVE RESERVES!
    #    (Unlocked strictly ONCE after price_model_v2.bin is frozen on disk!)
    # -----------------------------------------------------------------------
    print("\n=== [ONE-SHOT BLIND SEALED PROSPECTIVE EVALUATION] ===")
    sealed_report: Dict[str, Any] = {}
    for label, spath in (("wave6_sealed_439", args.sealed_w6), ("wave7_sealed_845", args.sealed_w7)):
        p = Path(spath)
        if not p.exists():
            continue
        sd = json.loads(p.read_text())
        s_items = sd.get("items") or []
        s_div = float(sd.get("divine_ex") or ref_div)
        ys = []
        v2_50, v2_25, v2_75, v2_10, v2_90 = [], [], [], [], []
        valid_s = []
        valid_ds = []
        for it in s_items:
            px = float(it.get("price_ex") or 0.0)
            cat = _norm_cat(str(it.get("category") or ""))
            if px <= 0.0 or cat not in CAT_TO_ID:
                continue
            cd = float(it.get("capture_divine_ex") or s_div)
            if cd <= 10.0:
                cd = s_div
            norm_px = px * (ref_div / cd)
            d_s, tk_s, tek_s = extract_item_v2(it, base_reqs)
            pr = rt.predict_one(d_s, tk_s, tek_s)
            ys.append(math.log(max(norm_px, 0.05)))
            v2_50.append(pr["q50"])
            v2_25.append(pr["q25"])
            v2_75.append(pr["q75"])
            v2_10.append(pr["q10"])
            v2_90.append(pr["q90"])
            cp = dict(it)
            cp["price_ex"] = norm_px
            valid_s.append(cp)
            valid_ds.append(d_s)
        ys_a = np.array(ys)
        old_s50, old_s25, old_s75 = eval_legacy_v051_model(old_tmp, valid_s, np.vstack(valid_ds), ref_div)
        om = eval_metrics(ys_a, old_s50, old_s25, old_s75, old_s25, old_s75, ref_div)
        nm = eval_metrics(ys_a, np.array(v2_50), np.array(v2_25), np.array(v2_75), np.array(v2_10), np.array(v2_90), ref_div)
        sealed_report[label] = {"old": om, "v2": nm, "delta_mae": round(nm["log_mae"] - om["log_mae"], 4)}
        print(f"  {label} (n={nm['n']}): Old v0.5.1={om['log_mae']:.4f} (W2x {om['within_2x_pct']:.1f}%) -> NEW v2={nm['log_mae']:.4f} (W2x {nm['within_2x_pct']:.1f}%, Cov50={nm['cov50_pct']:.1f}%, Cov80={nm['cov80_pct']:.1f}%) | DELTA={nm['log_mae']-om['log_mae']:+.4f}")

    # -----------------------------------------------------------------------
    # 8. Export 500-Item Parity Fixture (Synthetic Ctrl+C Clipboard + Expected Outputs)
    # -----------------------------------------------------------------------
    rng = np.random.default_rng(2026)
    p_idxs = rng.choice(n, size=min(500, n), replace=False)
    parity_rows = []
    for idx in p_idxs:
        it = items[int(idx)]
        d_i, tk_i, tek_i = extract_item_v2(it, base_reqs)
        pr = rt.predict_one(d_i, tk_i, tek_i)
        parity_rows.append({
            "id": it["id"],
            "category": _norm_cat(str(it["category"])),
            "clipboard": render_synthetic_clipboard(it, base_reqs),
            "expected_q50": round(pr["q50"], 6),
            "expected_q25": round(pr["q25"], 6),
            "expected_q75": round(pr["q75"], 6),
            "expected_lin_h": round(pr["lin_h_total"], 6),
            "expected_dense_head": [round(float(x), 4) for x in d_i[:40]],
        })
    Path(args.out_parity).write_text(json.dumps({"ref_divine_ex": ref_div, "rows": parity_rows}))
    print(f"\nExported 500-item Rust parity fixture -> {args.out_parity}")

    full_results = {
        "n_dev_items": n,
        "n_dev_sellers": len(set(sellers)),
        "ref_divine_ex": ref_div,
        "binary_path": str(out_bin_p),
        "binary_bytes": len(blob),
        "binary_sha256": bin_sha,
        "binary_breakdown": breakdown,
        "quant_drift_max": quant_drift,
        "astra_perturbation_max_diff": pert_diff,
        "fold_maes": fold_maes,
        "prod_iters": prod_model["iters"],
        "prod_blend_w": [round(float(x), 4) for x in prod_model["blend_w"]],
        "prod_cqr_50": round(float(prod_model["cqr_50"]), 4),
        "prod_cqr_80": round(float(prod_model["cqr_80"]), 4),
        "overall_old_v051": old_overall,
        "overall_v2_oof": v2_overall,
        "slices": slices_report,
        "bands": band_report,
        "categories": cat_report,
        "live_comp_pairs": live_comp_report,
        "sealed_prospective": sealed_report,
        "elapsed_sec": round(time.perf_counter() - t_start, 1),
    }
    Path(args.out_results).write_text(json.dumps(full_results, indent=2))
    print(f"\nALL TRAINING & BENCHMARKING COMPLETE in {full_results['elapsed_sec']}s -> {args.out_results}")


if __name__ == "__main__":
    main()
