#!/usr/bin/env python3
"""Production PoE 2 Wave-7 v3 Pricing Model Trainer, 5-Fold Seller-Grouped CV,
Astra +4.0 Zero-Leakage Gate, Live-Comp Fusion Evaluator & Zero-Copy POE2M3 Binary Exporter.

Closes ALL 12 P0/P1 findings from the Adversarial ML & PoE 2 Architecture Audit:
  P0-1: Zero-copy pure-Rust POE2M3 binary (`assets/pricing/price_model_v3.bin`, < 9.5 MB, 0 KB heap RAM)
        containing baked PoB 2 base DB + Magic/Superior/Exceptional base resolver + per-slot roll LUT +
        salted FNV-1a sparse pairwise-synergy linear + EB TE + LightGBM + XGBoost + CatBoost Oblivious trees!
  P0-2: Longest-substring PoB 2 base-name resolution for Magic (`Cruel Gemini Bow of the Lynx`) &
        Normal (`Superior / Exceptional Gemini Bow`) real Ctrl+C clipboards!
  P0-3: Fixed `infer_truncation_window()` parsing ALL Wave-5 `ladder_*` tags + fixing `normal_base` bug.
  P0-4: Fixed PoB 2 loaders: case-insensitive `spirit`, true PoE 2 normal socket cap (2 for chest/2H, 1 for 1H/gear),
        multi-line hybrid affixes, dual-range `Adds (a-b) to (c-d)` averaging, per-slot-group `mod_meta`.
  P0-5: Fixed Pseudo-Huber L1 scaling (`delta*(s-1)` so gradient -> +-1, eliminating 5x over-shrinkage on w_l1).
  P0-6: Strictly aligned nested 5-fold inner OOF (ZERO target leakage into ES / Meta / CQR splits!) +
        Astra +4.0 held-fold perturbation proof (`max_abs_diff == 0.00e+00`).
  P0-7: Full clipboard parity: Catalyst Quality (`Quality (<Type> Modifiers)` +48x!), normalized `granted_skills`
        (wave-leak free!), multiline `\\n` joining, mirrored `affix.rs` downside exemptions, unrevealed desecrated handling.
  P0-8: Live-comp fusion `comp_query_total` + similarity gating evaluated on all 266 contemporaneous pairs.
  P1:   All high-leverage PoE 2 domain signals: `Bonded:` Shaman/Soul-Core runes, `granted_skills` identity + level,
        `Catalyst` quality + type, `Magnitude/Effect of`, exceptional sockets, `+Attack/+Curse Skills`, `Trigger` &
        `Companion` mods, `#% increased max Energy Shield` (jewels/amulets), `Time-Lost Jewel Radius` (S/M/L),
        `Dual Chaos Res`, `Runic Ward`, `%Spirit/%Mana/%Attr`, `+1 Prefix/Suffix Allowed`, and top-K pairwise
        synergies INCLUDING `rune`/`ench`/`imp`/`grants_skill`!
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
import warnings
import zlib
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import lightgbm as lgb
import numpy as np
import xgboost as xgb
from catboost import CatBoostRegressor
from scipy.optimize import minimize
from scipy.sparse import csr_matrix
from sklearn.linear_model import Ridge

warnings.filterwarnings("ignore", category=UserWarning)

REPO_DIR = Path(__file__).resolve().parent.parent
TESTS_DIR = Path(__file__).resolve().parent
LAB_DIR = Path(
    (os.environ.get("POE2_WAVE7_LAB_DIR") or "").strip()
    or (Path((os.environ.get("XDG_CACHE_HOME") or "").strip() or (Path.home() / ".cache")) / "poe2-wave7-lab")
).expanduser()
DATA_DIR = LAB_DIR / "datasets"
sys.path.insert(0, str(TESTS_DIR))

import pricing_common as pc  # noqa: E402

CANONICAL_CATS: Tuple[str, ...] = pc.CANONICAL_CATS
CAT_TO_ID: Dict[str, int] = pc.CAT_TO_ID
N_CATS: int = pc.N_CATS
fnv1a_32_salted = pc.fnv1a_32_salted

# Slot groups for per-slot PoB 2 affix tier & Prefix/Suffix resolution (fixes P0-4!)
SLOT_GROUPS: Tuple[str, ...] = ("jewel", "armour", "weapon", "accessory")
def cat_to_slot_group(cat: str) -> str:
    if cat == "jewel":
        return "jewel"
    if cat.startswith("armour."):
        return "armour"
    if cat.startswith("weapon."):
        return "weapon"
    return "accessory"

# True PoE 2 normal (uncorrupted) rune socket cap (fixes P0-4!)
TWO_SOCKET_CATS = frozenset({
    "armour.chest", "weapon.bow", "weapon.crossbow", "weapon.staff",
    "weapon.warstaff", "weapon.twomace", "weapon.twosword", "weapon.talisman",
})
ONE_SOCKET_CATS = frozenset({
    "armour.helmet", "armour.gloves", "armour.boots", "armour.shield",
    "armour.buckler", "armour.focus", "weapon.wand", "weapon.sceptre",
    "weapon.dagger", "weapon.onemace", "weapon.onesword", "weapon.spear",
})
def normal_socket_cap_for_cat(cat: str) -> int:
    if cat in TWO_SOCKET_CATS:
        return 2
    if cat in ONE_SOCKET_CATS:
        return 1
    return 0

# Token kinds stored in SEC_LINEAR
TK_BASE = 0
TK_STATE = 1
TK_MOD_PRES = 2
TK_MOD_TIER = 3
TK_MOD_MAG = 4
TK_SPEC = 5
TK_CAT_MOD = 6
TK_PAIR = 7

GROUP_TO_ID = {"exp": 0, "frac": 1, "desec": 2, "imp": 3, "ench": 4, "rune": 5}

# Exact mirror of `src/affix.rs::is_downside_mod` beneficial exemptions (fixes P0-7!)
BENEFICIAL_REDUCED_SUBSTRS = (
    "reduced attribute requirements",
    "reduced mana cost",
    "reduced cost of skills",
    "reduced flask charges used",
    "reduced reservation",
    "reduced slow potency",
    "reduced duration of ailments on you",
    "reduced effect of curses on you",
    "reduced reflected",
    "reduced damage taken",
    "reduced extra damage from critical",
    "reduced stun duration",
    "reduced ignite duration on you",
    "reduced chill duration on you",
    "reduced shock duration on you",
    "reduced freeze duration on you",
    "reduced bleed duration on you",
    "reduced poison duration on you",
    "reduced movement speed penalty",
    "reduced light radius",
    "reduced enemy",
    "enemies have reduced",
    "less damage taken",
    "less mana cost",
    "less duration of ailments on you",
    "less effect of curses on you",
    "less attribute requirements",
    "reduced spirit reservation",
)

def is_true_downside_mod(low: str, val: Optional[float]) -> bool:
    if val is not None and val < 0.0:
        # Negative numbers like `-10% to Fire Resistance` or `-5 to Strength` are true downsides,
        # unless it's `-X to Total Mana Cost of Skills` or `Enemies ... have -X% Resistance`
        if "mana cost" in low or "cost of skills" in low or "enemies" in low:
            return False
        return True
    if any(ex in low for ex in BENEFICIAL_REDUCED_SUBSTRS):
        return False
    # Soul Core paired downside (`#% less attack damage` on runeMods) is NOT a brick — handled separately
    return any(p in low for p in ("reduced ", "less ", "slower ", "cannot ", "deal no ", "take increased "))


DEAD_MOD_SUBSTRS = (
    "thorns", "light radius", "per enemy killed", "reduced attribute requirements",
    "stun threshold", "stun recovery", "flask life recovery", "flask mana recovery",
    "bleed duration", "ignite duration", "chill duration", "shock duration",
)

JEWEL_CLUSTERS = {
    "es_ci": ("energy shield", "recharge", "faster start"),
    "crit": ("critical",),
    "attack_phys": ("physical damage", "attack speed", "melee", "mace", "sword", "axe", "spear", "quarterstaff", "bow", "crossbow"),
    "spell_ele": ("spell damage", "cast speed", "fire damage", "cold damage", "lightning damage", "elemental damage", "penetrates"),
    "minion": ("minion", "presence", "companion", "ally", "allies"),
    "def_block": ("armour", "block", "evasion", "deflection", "maximum fire", "maximum cold", "maximum lightning", "life"),
    "proj_bow": ("projectile", "quiver", "bow", "crossbow", "arrow", "pierce"),
    "ailment_dot": ("ignite", "poison", "bleed", "shock", "freeze", "electrocute", "magnitude", "ailment", "chaos damage"),
    "rage_war": ("rage", "warcry", "totem", "slam", "area of effect", "aftershock"),
    "util": ("movement speed", "skill speed", "cooldown", "duration", "rarity", "spirit", "reservation", "curse", "mark"),
}

# ---------------------------------------------------------------------------
# 1. Fixed PoB 2 Static Game Data Loaders (Zero Labels! Baked into POE2M3!)
# ---------------------------------------------------------------------------

_RE_BASE_BLOCK = re.compile(r'itemBases\[[^\]]+\]\s*=\s*\{(.*?)\n\}', re.S)
_RE_REQ_BLOCK = re.compile(r'req\s*=\s*\{([^}]*)\}')
_RE_REQ_KV = re.compile(r'\b(level|str|dex|int)\s*=\s*(\d+)')
_RE_ARMOUR_BLOCK = re.compile(r'armour\s*=\s*\{([^}]*)\}')
_RE_WEAPON_BLOCK = re.compile(r'weapon\s*=\s*\{([^}]*)\}')
_RE_LUA_RANGE = re.compile(r'\((-?\d+(?:\.\d+)?)\s*-\s*(-?\d+(?:\.\d+)?)\)')
_RE_MOD_HEADER = re.compile(r'type\s*=\s*"(Prefix|Suffix)"\s*,\s*affix\s*=\s*"[^"]*"\s*,(.*)')
_RE_QUOTED_STR = re.compile(r'"([^"]+)"')
_RE_WEIGHT_KEY = re.compile(r'weightKey\s*=\s*\{([^}]*)\}')
_RE_LVL = re.compile(r'\blevel\s*=\s*(\d+)')
_RE_CATALYST_QUAL = re.compile(r'^quality\s*\(([^)]+)\)$', re.I)


def _resolve_pob2_data_dir() -> Path:
    env_dir = (os.environ.get("POB_MCP_INSTALL_DIR") or "").strip()
    if env_dir:
        p = Path(env_dir).expanduser()
        return p / "Data" if (p / "Data").is_dir() else p
    xdg_data = Path((os.environ.get("XDG_DATA_HOME") or "").strip() or (Path.home() / ".local/share")).expanduser()
    for cand in (
        xdg_data / "RustyPathOfBuilding2",
        xdg_data / "PathOfBuilding2",
        xdg_data / "Path of Building (PoE2)",
        Path.home() / ".var/app/community.pathofbuilding.PathOfBuilding/data/RustyPathOfBuilding2",
    ):
        if (cand / "Data").is_dir():
            return cand / "Data"
    return xdg_data / "RustyPathOfBuilding2/Data"


def load_pob2_full_base_db() -> Dict[str, Dict[str, float]]:
    """Parse PoB 2 Data/Bases/*.lua with FIXED case-insensitive `spirit` & exact drop/defense/weapon stats."""
    bases_dir = _resolve_pob2_data_dir() / "Bases"
    raw_by_name: Dict[str, Dict[str, float]] = {}
    if not bases_dir.is_dir():
        return raw_by_name

    by_type_power: Dict[str, List[Tuple[str, float]]] = defaultdict(list)
    for lua_f in sorted(bases_dir.glob("*.lua")):
        txt = lua_f.read_text(encoding="utf-8", errors="ignore")
        for m in _RE_BASE_BLOCK.finditer(txt):
            blk = m.group(1)
            nm = re.search(r'name\s*=\s*"([^"]+)"', blk)
            if not nm:
                continue
            name_low = nm.group(1).strip().lower()
            btype_m = re.search(r'\btype\s*=\s*"([^"]+)"', blk)
            btype = btype_m.group(1).strip().lower() if btype_m else ""

            req_lv = req_str = req_dex = req_int = 0.0
            rm = _RE_REQ_BLOCK.search(blk)
            if rm:
                for k, v in _RE_REQ_KV.findall(rm.group(1)):
                    fv = float(v)
                    if k == "level": req_lv = fv
                    elif k == "str": req_str = fv
                    elif k == "dex": req_dex = fv
                    elif k == "int": req_int = fv

            ar = ev = es = blk_c = spirit = 0.0
            am = _RE_ARMOUR_BLOCK.search(blk)
            if am:
                ab = am.group(1)
                for fn, var in (("Armour", "ar"), ("Evasion", "ev"), ("EnergyShield", "es"), ("BlockChance", "blk")):
                    fm = re.search(rf'\b{fn}\s*=\s*(\d+(?:\.\d+)?)', ab)
                    if fm:
                        if var == "ar": ar = float(fm.group(1))
                        elif var == "ev": ev = float(fm.group(1))
                        elif var == "es": es = float(fm.group(1))
                        elif var == "blk": blk_c = float(fm.group(1))

            pmin = pmax = aps = crit = 0.0
            wm = _RE_WEAPON_BLOCK.search(blk)
            if wm:
                wb = wm.group(1)
                for fn, var in (("PhysicalMin", "pmin"), ("PhysicalMax", "pmax"), ("AttackRateBase", "aps"), ("CritChanceBase", "crit")):
                    fm = re.search(rf'\b{fn}\s*=\s*(\d+(?:\.\d+)?)', wb)
                    if fm:
                        if var == "pmin": pmin = float(fm.group(1))
                        elif var == "pmax": pmax = float(fm.group(1))
                        elif var == "aps": aps = float(fm.group(1))
                        elif var == "crit": crit = float(fm.group(1))

            # FIX P0-4: case-insensitive `spirit = 100` in sceptre.lua!
            sm = re.search(r'\bspirit\s*=\s*(\d+(?:\.\d+)?)', blk, re.I)
            if sm:
                spirit = float(sm.group(1))

            pdps = 0.5 * (pmin + pmax) * (aps if aps > 0 else 1.0)
            power = pdps + ar + ev + 2.5 * es + 2.0 * req_lv + 2.0 * spirit
            raw_by_name[name_low] = {
                "req_level": req_lv, "req_str": req_str, "req_dex": req_dex, "req_int": req_int,
                "base_ar": ar, "base_ev": ev, "base_es": es, "base_block": blk_c,
                "base_pdps": pdps, "base_aps": aps, "base_crit": crit, "base_spirit": spirit,
                "base_rank": 0.5,
            }
            by_type_power[btype].append((name_low, power))

    for btype, pairs in by_type_power.items():
        pairs.sort(key=lambda x: x[1])
        n = max(1, len(pairs) - 1)
        for idx, (nm, _) in enumerate(pairs):
            raw_by_name[nm]["base_rank"] = idx / n
    return raw_by_name


def _weight_keys_to_slot_groups(wkeys: List[str], fname: str) -> List[str]:
    if "Jewel" in fname:
        return ["jewel"]
    groups = set()
    for wk in wkeys:
        w = wk.lower()
        if any(t in w for t in ("jewel", "timeless")):
            groups.add("jewel")
        if any(t in w for t in ("armour", "chest", "body", "boot", "glove", "helm", "shield", "buckler", "focus", "quiver")):
            groups.add("armour")
        if any(t in w for t in ("weapon", "mace", "sword", "axe", "bow", "crossbow", "wand", "staff", "sceptre", "spear", "dagger", "flail", "claw", "talisman", "onehand", "twohand")):
            groups.add("weapon")
        if any(t in w for t in ("ring", "amulet", "belt", "trinket")):
            groups.add("accessory")
    return sorted(groups) if groups else ["armour", "weapon", "accessory"]


def load_pob2_mod_affix_meta_per_slot() -> Dict[Tuple[str, str], Tuple[int, int, float]]:
    """FIXED P0-4 loader:
    - Captures ALL quoted mod lines (including 343 multi-line hybrid affixes!)
    - Averages BOTH `(min1-min2)` & `(max1-max2)` ranges for dual-range `Adds # to #` mods!
    - Keys by `(slot_group, skel)` separating `ModItem.lua` from `ModJewel.lua` (excludes
      `ModItemExclusive.lua` from poisoning standard Prefix/Suffix & max_val!).
    """
    data_dir = _resolve_pob2_data_dir()
    meta: Dict[Tuple[str, str], List[Any]] = {}
    for fn in ("ModItem.lua", "ModJewel.lua"):
        p = data_dir / fn
        if not p.exists():
            continue
        for raw_line in p.read_text(encoding="utf-8", errors="ignore").splitlines():
            m = _RE_MOD_HEADER.search(raw_line)
            if not m:
                continue
            mtype = m.group(1)
            rest = m.group(2)
            # Extract all mod text lines before `statOrder`!
            so_pos = rest.find("statOrder")
            mod_part = rest[:so_pos] if so_pos > 0 else rest
            mod_lines = _RE_QUOTED_STR.findall(mod_part)
            if not mod_lines:
                continue
            wk_m = _RE_WEIGHT_KEY.search(rest)
            wkeys = _RE_QUOTED_STR.findall(wk_m.group(1)) if wk_m else []
            sgroups = _weight_keys_to_slot_groups(wkeys, fn)
            is_p = 1 if mtype == "Prefix" else 0
            is_s = 1 if mtype == "Suffix" else 0

            for mod_txt in mod_lines:
                ranges = _RE_LUA_RANGE.findall(mod_txt)
                if len(ranges) >= 2 and "adds " in mod_txt.lower():
                    # Dual-range damage mod: `Adds (min1-min2) to (max1-max2) Fire Damage`
                    hi_a = max(abs(float(ranges[0][0])), abs(float(ranges[0][1])))
                    hi_b = max(abs(float(ranges[1][0])), abs(float(ranges[1][1])))
                    max_v = 0.5 * (hi_a + hi_b)
                elif len(ranges) >= 1:
                    max_v = max(abs(float(ranges[0][0])), abs(float(ranges[0][1])))
                else:
                    v0 = pc.first_signed_num(mod_txt)
                    max_v = abs(v0) if v0 is not None else 0.0

                skel_src = _RE_LUA_RANGE.sub("1", mod_txt)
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
    return {k: (v[0], v[1], float(v[2])) for k, v in meta.items()}


def normalize_base_name(raw_base: str, base_db: Dict[str, Dict[str, float]], sorted_base_names: List[str]) -> str:
    """Resolve Magic (`Cruel Gemini Bow of the Lynx`) & Normal (`Superior/Exceptional Gemini Bow`)
    clipboard lines back to canonical lowercase PoB 2 base name (fixes P0-2!)."""
    s = raw_base.strip().lower()
    if not s:
        return ""
    for pref in ("superior ", "exceptional ", "synthesised ", "corrupted "):
        if s.startswith(pref):
            s = s[len(pref):].strip()
    if s in base_db:
        return s
    # Longest substring match (sorted longest-first) for Magic affixed names!
    for bn in sorted_base_names:
        if bn in s:
            return bn
    return s


def normalize_granted_skill_name(raw: str) -> str:
    """Wave-leak-free canonical granted skill name (strips `Grants Skill:` and `Level N` -> fixes P0-7!)."""
    s = pc.strip_poe2_brackets(str(raw or "")).strip().lower()
    if s.startswith("grants skill:"):
        s = s[13:].strip()
    s = re.sub(r"^level\s+\d+\s+", "", s).strip()
    s = re.sub(r"\s+", " ", s)
    return s


def clean_mod_multiline(raw: str) -> str:
    """Collapse internal newlines to spaces BEFORE stripping brackets/tags (fixes P0-7 multiline bug!)."""
    s = re.sub(r"\s+", " ", str(raw or "")).strip()
    return pc.clean_mod_text(s)


# ---------------------------------------------------------------------------
# 2. Fixed Truncation Window Inference (P0-3: ALL Wave-5 ladder_* + normal_base fix!)
# ---------------------------------------------------------------------------

_RE_LADDER_DIV = re.compile(r"ladder_(\d+)to(\d+)div")
_RE_BAND_DIV = re.compile(r"(\d+)[_t]o?(\d+)d\b")

def infer_truncation_window_v3(it: Dict[str, Any], ref_div: float) -> Tuple[float, float]:
    UNBOUNDED = (-6.0, 16.0)
    sb = str(it.get("stratum_type") or "").lower()
    # FIX P0-3: never left-truncate `normal_base` (`price_min=5Ex` floor) as a severe window!
    if sb in ("pure_unfiltered_natural", "ilvl_stratified_natural", "counterfactual_cluster", "prospective_reserve", "normal_base"):
        return UNBOUNDED

    cdiv = float(it.get("capture_divine_ex") or ref_div)
    if cdiv <= 10.0: cdiv = ref_div
    fx_scale = ref_div / cdiv
    cchaos = float(it.get("capture_chaos_ex") or (cdiv / 26.0))
    y_obs = math.log(max(0.05, float(it.get("price_ex") or 1.0)))

    qf = it.get("query_filters")
    if isinstance(qf, dict) and qf:
        pmin = qf.get("price_min")
        pmax = qf.get("price_max")
        pcur = str(qf.get("price_currency") or "").lower()
        mult = cdiv if "div" in pcur else (cchaos if "chaos" in pcur else 1.0)
        if pmin is not None or pmax is not None:
            lo = math.log(max(0.25, float(pmin) * mult * fx_scale)) - 0.05 if (pmin is not None and float(pmin) > 0) else -6.0
            hi = math.log(max(0.50, float(pmax) * mult * fx_scale)) + 0.05 if (pmax is not None and float(pmax) > 0) else 16.0
            # Ignore trivial <= 5 Ex lower-only floor
            if pmax is None and lo <= math.log(6.0):
                return UNBOUNDED
            if lo <= y_obs <= hi and (hi - lo) >= 0.15:
                return (lo, hi)

    tag = str(it.get("meta_tag") or "").lower()
    if any(k in tag for k in ("unfiltered", "natural", "p11_nat", "base_", "class_")):
        return UNBOUNDED
    # FIX P0-3: Parse ALL Wave-5 `ladder_*` tags (`11,363` previously missed rows!)
    ml = _RE_LADDER_DIV.search(tag)
    if ml:
        lo = math.log(float(ml.group(1)) * ref_div) - 0.15
        hi = math.log(float(ml.group(2)) * ref_div) + 0.15
        if lo <= y_obs <= hi:
            return (lo, hi)
    if "ladder_mid_ex" in tag:
        lo, hi = math.log(20.0) - 0.15, math.log(150.0) + 0.15
        if lo <= y_obs <= hi: return (lo, hi)
    if "ladder_low_ex" in tag or "lt20ex" in tag or "under20" in tag:
        hi = math.log(20.0) + 0.15
        if y_obs <= hi: return (-6.0, hi)
    if "50plusd" in tag or "50d_plus" in tag or "100plusd" in tag or "tail_" in tag:
        lo = math.log(50.0 * ref_div) - 0.15
        if y_obs >= lo: return (lo, 16.0)
    if "20_50d" in tag or "20to50d" in tag:
        lo, hi = math.log(20.0 * ref_div) - 0.15, math.log(50.0 * ref_div) + 0.15
        if lo <= y_obs <= hi: return (lo, hi)
    if "5_20d" in tag or "5to20d" in tag:
        lo, hi = math.log(5.0 * ref_div) - 0.15, math.log(20.0 * ref_div) + 0.15
        if lo <= y_obs <= hi: return (lo, hi)
    if "1_5d" in tag or "1to5d" in tag:
        lo, hi = math.log(1.0 * ref_div) - 0.15, math.log(5.0 * ref_div) + 0.15
        if lo <= y_obs <= hi: return (lo, hi)
    if "20ex_1d" in tag or "subdiv" in tag:
        lo, hi = math.log(20.0) - 0.15, math.log(1.0 * ref_div) + 0.15
        if lo <= y_obs <= hi: return (lo, hi)
    return UNBOUNDED


# ---------------------------------------------------------------------------
# 3. Complete v3 Clipboard-Exact Feature Extractor (206 static + 32 roll + 26 lin + 14 TE = 278 feats!)
# ---------------------------------------------------------------------------

N_STATIC_V3 = 210
N_ROLL_V3 = 32
N_LIN_V3 = 26
N_TE_V3 = 14
N_GBDT_V3 = N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3 + N_TE_V3  # 282 exact Rust-mirrored features!

def extract_item_v3_full(
    it: Dict[str, Any],
    base_db: Dict[str, Dict[str, float]],
    sorted_base_names: List[str],
    mod_meta: Dict[Tuple[str, str], Tuple[int, int, float]],
) -> Dict[str, Any]:
    """100% Clipboard-Exact v3 Extractor closing ALL P0 & P1 audit findings!"""
    base_reqs_simple = {
        k: (int(v["req_level"]), int(v["req_str"]), int(v["req_dex"]), int(v["req_int"]))
        for k, v in base_db.items()
    }
    cat = pc._norm_cat(str(it.get("category") or ""))
    cat_id = CAT_TO_ID.get(cat, -1)
    slot_g = cat_to_slot_group(cat)

    base_raw = str(it.get("base_type") or it.get("baseType") or it.get("typeLine") or "").strip()
    base_low = normalize_base_name(base_raw, base_db, sorted_base_names)

    # Start from exact v2 119 dense vector using resolved base_low
    it_norm = it
    if base_low and base_low != base_raw.lower():
        it_norm = dict(it)
        it_norm["base_type"] = base_low
    d119, _, _ = pc.extract_item_v2(it_norm, base_reqs_simple)

    rarity_code = int(round(float(d119[1])))
    ilvl = int(round(float(d119[6])))
    req_lv = float(d119[11])
    quality = float(d119[18])
    sockets = int(round(float(d119[19])))
    is_uncraft = float(d119[5])

    # FIX P0-7 / P1: Parse Catalyst Quality (`Quality (Life Modifiers): +20%`), Runic Ward,
    # Time-Lost Jewel `Radius: Small/Medium/Large`, Reload Time!
    catalyst_qual = 0.0
    catalyst_type = ""
    jewel_radius = 0.0  # 1=Small, 2=Medium, 3=Large
    runic_ward = 0.0
    reload_time = 0.0
    for prop in (it.get("properties") or []):
        if not isinstance(prop, dict):
            continue
        cn = pc.strip_poe2_brackets(str(prop.get("name") or "")).strip()
        cnl = cn.lower()
        vals = prop.get("values") or []
        fv = str(vals[0][0]) if (isinstance(vals, list) and vals and isinstance(vals[0], list) and vals[0]) else (str(vals[0]) if vals else "")
        mc = _RE_CATALYST_QUAL.match(cn)
        if mc:
            v = pc.first_signed_num(fv)
            if v is not None:
                catalyst_qual = max(catalyst_qual, abs(v))
                quality = max(quality, abs(v))
                catalyst_type = re.sub(r"\s+", "_", mc.group(1).strip().lower())
        elif cnl == "radius":
            fvl = fv.strip().lower()
            if "large" in fvl: jewel_radius = 3.0
            elif "medium" in fvl: jewel_radius = 2.0
            elif "small" in fvl: jewel_radius = 1.0
        elif "ward" in cnl:
            v = pc.first_signed_num(fv)
            if v is not None: runic_ward = max(runic_ward, abs(v))
        elif cnl == "reload time":
            v = pc.first_signed_num(fv)
            if v is not None: reload_time = max(reload_time, abs(v))

    # Update quality in d119 if catalyst quality was higher!
    d119 = d119.copy()
    d119[18] = quality

    # PoB 2 static base info (FIXED base_spirit + FIXED normal socket cap!)
    binfo = base_db.get(base_low)
    b_ar = binfo["base_ar"] if binfo else 0.0
    b_ev = binfo["base_ev"] if binfo else 0.0
    b_es = binfo["base_es"] if binfo else 0.0
    b_blk = binfo["base_block"] if binfo else 0.0
    b_pdps = binfo["base_pdps"] if binfo else 0.0
    b_aps = binfo["base_aps"] if binfo else 0.0
    b_crit = binfo["base_crit"] if binfo else 0.0
    b_spi = binfo["base_spirit"] if binfo else 0.0
    b_dlvl = binfo["req_level"] if binfo else req_lv
    b_rank = binfo["base_rank"] if binfo else 0.5
    norm_sock_cap = normal_socket_cap_for_cat(cat)

    ar = float(d119[70]); ev = float(d119[72]); es = float(d119[74])
    pdps = float(d119[40]); edps = float(d119[42]); tdps = float(d119[45])
    aps = float(d119[47]); crit_b = float(d119[48]); spi = float(d119[77])
    life = float(d119[80]); eres = float(d119[90]); cres = float(d119[92])
    ms = float(d119[96]); rar_pct = float(d119[97]); attrs = float(d119[102])
    pskl = float(d119[63]); p_spl = float(d119[65]); p_min = float(d119[66])
    p_mel = float(d119[67]); p_prj = float(d119[68]); p_ele = float(d119[69])
    as_v = float(d119[50]); cs_v = float(d119[51]); crit_tot = float(d119[53])
    spell_d = float(d119[56]); ele_d = float(d119[57]); phys_d = float(d119[58])
    min_d = float(d119[59]); extra_d = float(d119[60]); defl = float(d119[95])
    blk = float(d119[76])

    ar_ratio = ar / max(b_ar, 1.0) if b_ar > 0 else 0.0
    ev_ratio = ev / max(b_ev, 1.0) if b_ev > 0 else 0.0
    es_ratio = es / max(b_es, 1.0) if b_es > 0 else 0.0
    pdps_ratio = pdps / max(b_pdps, 1.0) if b_pdps > 0 else 0.0
    aps_ratio = aps / max(b_aps, 0.1) if b_aps > 0 and aps > 0 else 0.0
    crit_ratio = crit_b / max(b_crit, 1.0) if b_crit > 0 and crit_b > 0 else 0.0
    spi_ratio = spi / max(b_spi, 1.0) if b_spi > 0 and spi > 0 else 0.0
    def_ratio_max = max(ar_ratio, ev_ratio, es_ratio)
    b_def_sum = b_ar + b_ev + 2.5 * b_es
    b_ar_share = b_ar / max(b_def_sum, 1.0) if b_def_sum > 0 else 0.0
    b_ev_share = b_ev / max(b_def_sum, 1.0) if b_def_sum > 0 else 0.0
    b_es_share = (2.5 * b_es) / max(b_def_sum, 1.0) if b_def_sum > 0 else 0.0

    # FIX P0-7 / P1: Normalized wave-leak-free `granted_skills` identities + max level!
    granted_lvl = 0.0
    granted_skill_names: List[str] = []
    for g in (it.get("granted_skills") or it.get("grantedSkills") or []):
        gs = pc.strip_poe2_brackets(str(g))
        m_lv = re.search(r"level\s+(\d+)", gs, re.I)
        if m_lv:
            granted_lvl = max(granted_lvl, float(m_lv.group(1)))
        gn = normalize_granted_skill_name(gs)
        if gn and gn not in granted_skill_names:
            granted_skill_names.append(gn)

    # Deduplicated mod groups (matching v2 exact rules, with multiline join!)
    exp_mods = pc._extract_mod_strings(it.get("explicit_mods") or it.get("explicitMods"))
    imp_mods = pc._extract_mod_strings(it.get("implicit_mods") or it.get("implicitMods"))
    frac_mods = pc._extract_mod_strings(it.get("fractured_mods") or it.get("fracturedMods"))
    desec_mods = pc._extract_mod_strings(it.get("desecrated_mods") or it.get("desecratedMods"))
    ench_mods = pc._extract_mod_strings(it.get("enchant_mods") or it.get("enchantMods"))
    rune_mods = pc._extract_mod_strings(it.get("rune_mods") or it.get("runeMods"))
    craft_mods = pc._extract_mod_strings(it.get("crafted_mods") or it.get("craftedMods"))

    frac_set = {clean_mod_multiline(m).lower() for m in frac_mods}
    desec_set = {clean_mod_multiline(m).lower() for m in desec_mods}
    raw_exp_entries = it.get("explicit_mods") or it.get("explicitMods") or []
    is_forgemarked = bool(it.get("is_forgemarked") or it.get("forgemarked"))
    n_forgemarked = 0
    if isinstance(raw_exp_entries, list):
        for entry in raw_exp_entries:
            if isinstance(entry, dict):
                fl = entry.get("flags") or {}
                dom = str(entry.get("domain") or "").lower()
                desc = str(entry.get("description") or entry.get("text") or "").strip()
                if fl.get("forgemarked"):
                    is_forgemarked = True
                    n_forgemarked += 1
                if desc:
                    cl = clean_mod_multiline(desc).lower()
                    if (fl.get("fractured") or dom == "fractured") and cl not in frac_set:
                        frac_mods.append(desc); frac_set.add(cl)
                    if (fl.get("desecrated") or dom == "desecrated") and cl not in desec_set:
                        desec_mods.append(desc); desec_set.add(cl)
    if is_forgemarked and n_forgemarked == 0:
        n_forgemarked = max(1, len(frac_mods))
    n_frac_total = len(frac_mods)
    d119[27] = 1.0 if (d119[27] > 0.5 or n_frac_total > 0) else 0.0
    d119[32] = float(n_frac_total)
    has_multi_frac = 1.0 if n_frac_total >= 2 else 0.0
    true_orb_frac = 1.0 if (n_frac_total == 1 and not is_forgemarked) else 0.0
    pure_exp_mods = [
        m for m in (exp_mods + craft_mods)
        if clean_mod_multiline(m).lower() not in frac_set and clean_mod_multiline(m).lower() not in desec_set
    ]

    # ALL P1 PoE 2 signals!!
    belt_charms = 0.0
    exp_mod_mag = 0.0
    socketed_eff = 0.0
    jewel_ps_eff = 0.0
    n_dead_mods = 0
    has_flat_phys = 0.0; has_pct_phys = 0.0; has_flat_ele = 0.0
    has_local_as = 0.0; has_local_crit = 0.0
    has_es_pct = 0.0; has_ar_pct = 0.0; has_ev_pct = 0.0
    has_block_mod = 0.0; has_recoup = 0.0; has_res_eff = 0.0; has_presence = 0.0
    allies_mods = 0.0; thorns_flag = 0.0; reduced_req_flag = 0.0
    # NEW P1 signals discovered by Adversarial Audit!
    bonded_rune_count = 0.0
    inc_max_es_pct = 0.0       # #1 Sapphire Jewel & Amulet driver!
    inc_spirit_pct = 0.0
    inc_mana_pct = 0.0
    inc_attr_pct = 0.0
    plus_attack_skills = 0.0   # 2,292 items, +2.99 lift!
    plus_curse_skills = 0.0    # 95 items, +4.19 lift!
    trigger_skill_flag = 0.0   # 835 items, +3.16 lift!
    companion_mod_count = 0.0  # 674 items, +3.02 lift!
    magnitude_effect_sum = 0.0 # 6,371 items, +2.07 lift!
    dual_chaos_res_flag = 0.0  # 547 items!
    extra_affix_cap_mod = 0    # +1 Prefix/Suffix Allowed (147 items!)
    allocates_flag = 0.0
    cluster_hits = Counter()

    parsed_mods: List[Tuple[str, int, float, int, int, int, float]] = []
    for mlist, gtag in (
        (pure_exp_mods, "exp"),
        (frac_mods, "frac"),
        (desec_mods, "desec"),
        (imp_mods, "imp"),
        (ench_mods, "ench"),
        (rune_mods, "rune"),
    ):
        gid = GROUP_TO_ID[gtag]
        for raw_m in mlist:
            cleaned = clean_mod_multiline(raw_m)
            if not cleaned or pc.is_ignored_mod(cleaned):
                continue
            low = cleaned.lower()
            if low in ("desecrated prefix", "desecrated suffix", "unrevealed desecrated prefix", "unrevealed desecrated suffix"):
                continue
            if low.startswith("grants skill:"):
                m_lv = re.search(r"level\s+(\d+)", low)
                if m_lv:
                    granted_lvl = max(granted_lvl, float(m_lv.group(1)))
                gn = normalize_granted_skill_name(cleaned)
                if gn and gn not in granted_skill_names:
                    granted_skill_names.append(gn)
                continue

            val = pc.first_signed_num(cleaned)
            if low.startswith("adds ") and " to " in low:
                num_v = pc.parse_range_avg(cleaned)
            else:
                num_v = abs(val) if val is not None else 0.0
            # FIX P0-7: mirror `affix.rs::is_downside_mod` beneficial exemptions + ignore rune Soul Core paired downside
            downside = 0 if gid == 5 else (1 if is_true_downside_mod(low, val) else 0)
            skel = pc.normalize_mod_skeleton(cleaned)
            if not skel:
                continue

            mm = mod_meta.get((slot_g, skel))
            is_p = mm[0] if mm else 0
            is_s = mm[1] if mm else 0
            pob_max = mm[2] if mm and mm[2] > 0 else 0.0
            pob_ratio = min(2.0, num_v / pob_max) if pob_max > 0 else 0.0
            parsed_mods.append((skel, gid, num_v, downside, is_p, is_s, pob_ratio))

            # --- P1 Domain Signal Extraction ---
            if "bonded:" in low or gid == 5 and "bonded" in low:
                bonded_rune_count += 1.0
            if "increased maximum energy shield" in low and "minion" not in low:
                inc_max_es_pct += num_v
            if "increased spirit" in low:
                inc_spirit_pct += num_v
            if "increased maximum mana" in low:
                inc_mana_pct += num_v
            if "increased attributes" in low or "increased strength" in low or "increased dexterity" in low or "increased intelligence" in low:
                inc_attr_pct += num_v
            if "to level of all" in low and ("skill" in low or "gem" in low):
                if "attack" in low:
                    plus_attack_skills += num_v
                if "curse" in low:
                    plus_curse_skills += num_v
            if low.startswith("trigger ") or "triggers " in low:
                trigger_skill_flag = 1.0
            if "companion" in low:
                companion_mod_count += 1.0
            if ("magnitude of" in low or "increased effect of" in low) and "explicit" not in low:
                magnitude_effect_sum += num_v
            if "and chaos resistance" in low:
                dual_chaos_res_flag = 1.0
            if "additional prefix" in low or "additional suffix" in low or "prefix modifier allowed" in low or "suffix modifier allowed" in low:
                extra_affix_cap_mod += 1
            if low.startswith("allocates "):
                allocates_flag = 1.0

            if "charm slot" in low:
                belt_charms += abs(val) if val is not None else 1.0
            if "explicit" in low and "modifier magnitudes" in low and val is not None:
                exp_mod_mag += abs(val)
            if "effect of socketed" in low and val is not None:
                socketed_eff += abs(val)
            if ("effect of prefixes" in low or "effect of suffixes" in low or "effect of small passive" in low) and val is not None:
                jewel_ps_eff += abs(val)
            if any(dp in low for dp in DEAD_MOD_SUBSTRS):
                if gid in (0, 1, 2):
                    n_dead_mods += 1
                if "thorns" in low: thorns_flag = 1.0
                if "reduced attribute requirements" in low: reduced_req_flag = 1.0
            if low.startswith("adds ") and "physical" in low: has_flat_phys = 1.0
            if "increased physical damage" in low: has_pct_phys = 1.0
            if low.startswith("adds ") and any(e in low for e in ("fire", "cold", "lightning")): has_flat_ele = 1.0
            if "increased attack speed" in low and "minion" not in low and "allies" not in low: has_local_as = 1.0
            if "critical" in low and ("chance" in low or "bonus" in low) and "taken" not in low: has_local_crit = 1.0
            if "increased energy shield" in low or "increased maximum energy shield" in low: has_es_pct = 1.0
            if "increased armour" in low: has_ar_pct = 1.0
            if "increased evasion" in low: has_ev_pct = 1.0
            if "block chance" in low or "chance to block" in low: has_block_mod = 1.0
            if "recouped" in low and val is not None: has_recoup += abs(val)
            if "reservation efficiency" in low and val is not None: has_res_eff += abs(val)
            if "presence" in low: has_presence += 1.0
            if "allies in your presence" in low: allies_mods += 1.0
            if gid in (0, 1, 2):
                for cname, kwds in JEWEL_CLUSTERS.items():
                    if any(k in low for k in kwds):
                        cluster_hits[cname] += 1

    # Recompute affix cap accounting for `+1 Prefix/Suffix Allowed` (fixes P1!)
    exp_cnt = sum(1 for m in parsed_mods if m[1] in (0, 1, 2))
    max_aff = pc._max_affix_cap(rarity_code, cat, base_low) + extra_affix_cap_mod
    open_aff = float(max(0, max_aff - exp_cnt)) if max_aff > 0 else 0.0
    d119[30] = float(exp_cnt)
    d119[36] = open_aff
    d119[37] = float(max_aff)
    d119[38] = 1.0 if (max_aff > 0 and open_aff <= 0.5) else 0.0
    if len(granted_skill_names) > 0:
        d119[29] = 1.0

    # FIXED per-slot Prefix / Suffix slot accounting!
    n_pref = sum(1 for m in parsed_mods if m[1] in (0, 1, 2) and m[4] == 1 and m[5] == 0)
    n_suff = sum(1 for m in parsed_mods if m[1] in (0, 1, 2) and m[5] == 1 and m[4] == 0)
    n_ambig = sum(1 for m in parsed_mods if m[1] in (0, 1, 2) and (m[4] == m[5]))
    max_side = 2 if (cat == "jewel" and rarity_code == 2) else (1 if rarity_code == 1 else (3 if rarity_code == 2 else 0))
    rem_p = max(0, max_side - n_pref)
    rem_s = max(0, max_side - n_suff)
    add_p = min(rem_p, n_ambig // 2 + (n_ambig % 2 if rem_p >= rem_s else 0))
    add_s = min(rem_s, n_ambig - add_p)
    n_pref_est = min(max_side, n_pref + add_p)
    n_suff_est = min(max_side, n_suff + add_s)
    open_pref = float(max(0, max_side - n_pref_est)) if max_side > 0 else 0.0
    open_suff = float(max(0, max_side - n_suff_est)) if max_side > 0 else 0.0

    # 12-Archetype PoE 2 Build Coherence Scores (FIXED Jewel ES%!)
    arch_scores = [
        (pdps / 450.0) + 0.7 * (as_v / 20.0) + 0.6 * (crit_tot / 40.0) + 0.6 * ((p_mel + plus_attack_skills) / 4.0) + 0.4 * has_flat_phys + 0.4 * has_pct_phys,
        (edps / 400.0) + 0.7 * (as_v / 20.0) + 0.5 * (ele_d / 60.0) + 0.5 * (crit_tot / 40.0) + 0.4 * has_flat_ele,
        (tdps / 450.0) + 0.9 * (p_prj / 2.0) + 0.8 * float(d119[62]) + 0.6 * (as_v / 18.0) + 0.6 * (crit_tot / 40.0),
        1.1 * ((p_spl + p_ele + float(d119[64]) + plus_curse_skills) / 3.0) + 0.8 * (cs_v / 22.0) + 0.7 * (spell_d / 80.0) + 0.7 * (extra_d / 25.0) + 0.5 * (crit_tot / 50.0),
        1.2 * (p_min / 3.0) + 1.0 * (spi / 50.0) + 0.7 * (min_d / 60.0) + 0.35 * allies_mods + 0.4 * companion_mod_count + 0.25 * (granted_lvl / 20.0),
        1.2 * (es / 400.0) + 0.8 * (inc_max_es_pct / 20.0) + 0.6 * es_ratio + 0.7 * (eres / 90.0) + 0.6 * (cres / 30.0) + 0.5 * (ms / 30.0) + 0.4 * has_es_pct,
        1.0 * (life / 120.0) + 0.9 * (ar / 800.0) + 0.8 * (blk / 30.0) + 0.8 * (eres / 90.0) + 0.5 * (cres / 30.0) + 0.5 * (float(d119[94]) / 30.0),
        0.9 * (ev / 700.0) + 0.9 * (defl / 20.0) + 0.8 * (life / 110.0) + 0.8 * (eres / 90.0) + 0.6 * (ms / 30.0) + 0.5 * ev_ratio,
        1.3 * (rar_pct / 35.0) + 0.8 * (eres / 90.0) + 0.7 * (life / 110.0) + 0.5 * (ms / 30.0) + 0.5 * (cres / 25.0),
        1.3 * (attrs / 80.0) + 0.9 * (float(d119[101]) / 25.0) + 0.7 * (inc_attr_pct / 10.0) + 0.6 * (life / 110.0) + 0.6 * (eres / 90.0),
        (1.0 - is_uncraft) * (0.8 * (open_aff / 3.0) + 0.9 * float(d119[8]) + 0.7 * float(d119[10]) + 0.9 * float(d119[27]) + 0.6 * b_rank),
        (1.0 if cat == "jewel" else 0.0) * (max(cluster_hits.values(), default=0) * 0.7 + (jewel_ps_eff / 15.0) + (crit_tot / 25.0) + (inc_max_es_pct / 15.0) + 0.5 * jewel_radius),
    ]
    sorted_arch = sorted(arch_scores, reverse=True)
    best_arch = sorted_arch[0]; second_arch = sorted_arch[1]
    max_a = max(arch_scores)
    lse_arch = max_a + math.log(sum(math.exp(min(20.0, a - max_a)) for a in arch_scores))
    max_cluster_hits = float(max(cluster_hits.values(), default=0))
    cluster_coherence = max_cluster_hits / max(exp_cnt, 1)

    # Extra 87 static dense features (total = 119 + 87 = 206!)
    extra_static = np.array([
        # Base stats & over-base ratios (22)
        b_dlvl, b_ar, b_ev, b_es, b_blk, b_pdps, b_aps, b_crit, b_spi, float(norm_sock_cap), b_rank,
        ar_ratio, ev_ratio, es_ratio, pdps_ratio, aps_ratio, crit_ratio, spi_ratio, def_ratio_max,
        b_ar_share, b_ev_share, b_es_share,
        # Crafting headroom, FIXED exceptional sockets, quality, catalyst, granted_lvl (13)
        float(ilvl) - req_lv,
        1.0 if b_rank >= 0.85 else 0.0,
        1.0 if (norm_sock_cap > 0 and sockets > norm_sock_cap) else 0.0,
        float(max(0, sockets - norm_sock_cap)) if norm_sock_cap > 0 else 0.0,
        1.0 if quality > 20.5 else 0.0,
        1.0 if quality >= 19.5 else 0.0,
        catalyst_qual,
        1.0 if catalyst_qual > 0.0 else 0.0,
        granted_lvl,
        1.0 if granted_lvl >= 18.0 else 0.0,
        1.0 if granted_lvl >= 20.0 else 0.0,
        float(len(granted_skill_names)),
        reload_time,
        # Pocket & NEW P1 PoE 2 mechanics (30)
        belt_charms, 1.0 if belt_charms >= 2.0 else 0.0, 1.0 if belt_charms >= 3.0 else 0.0,
        exp_mod_mag, socketed_eff, jewel_ps_eff,
        jewel_radius, 1.0 if jewel_radius >= 2.0 else 0.0, 1.0 if jewel_radius >= 3.0 else 0.0,
        1.0 if ("ruby" in base_low and cat == "jewel") else 0.0,
        1.0 if ("sapphire" in base_low and cat == "jewel") else 0.0,
        1.0 if ("emerald" in base_low and cat == "jewel") else 0.0,
        1.0 if ("time-lost" in base_low and cat == "jewel") else 0.0,
        1.0 if ("diamond" in base_low and cat == "jewel") else 0.0,
        bonded_rune_count,
        1.0 if bonded_rune_count > 0.0 else 0.0,
        inc_max_es_pct, inc_spirit_pct, inc_mana_pct, inc_attr_pct,
        plus_attack_skills, plus_curse_skills,
        trigger_skill_flag, companion_mod_count, magnitude_effect_sum,
        dual_chaos_res_flag, runic_ward, float(extra_affix_cap_mod), allocates_flag,
        (ev / 400.0) * (defl / 15.0),
        # Prefix/Suffix/Dead-mod & Completeness (16)
        float(n_pref_est), float(n_suff_est), open_pref, open_suff,
        1.0 if (open_pref >= 1.0 and is_uncraft < 0.5) else 0.0,
        1.0 if (open_suff >= 1.0 and is_uncraft < 0.5) else 0.0,
        float(n_dead_mods),
        float(max(0, exp_cnt - n_dead_mods)) / max(exp_cnt, 1),
        thorns_flag, reduced_req_flag,
        has_flat_phys * has_pct_phys,
        has_flat_phys * has_pct_phys * has_local_as,
        has_flat_ele * has_local_as * has_local_crit,
        (1.0 if (p_spl + p_ele + float(d119[64])) >= 2.0 else 0.0) * (1.0 if cs_v >= 10.0 else 0.0) * (1.0 if (spell_d + extra_d) >= 20.0 else 0.0),
        (1.0 if p_min >= 2.0 else 0.0) * (1.0 if spi >= 30.0 else 0.0),
        has_es_pct + has_ar_pct + has_ev_pct + has_block_mod,
        # Archetype coherence summary + Forgemarked/Multi-Fractured signals (10)
        best_arch, second_arch, lse_arch, max_cluster_hits, cluster_coherence,
        best_arch * (float(max(0, exp_cnt - n_dead_mods)) / max(exp_cnt, 1)),
        1.0 if is_forgemarked else 0.0,
        float(n_forgemarked),
        has_multi_frac,
        true_orb_frac,
    ], dtype=np.float32)

    dense_static = np.concatenate([d119, extra_static])
    assert len(dense_static) == N_STATIC_V3, f"Expected {N_STATIC_V3}, got {len(dense_static)}"

    return {
        "cat": cat, "cat_id": cat_id, "slot_g": slot_g, "base_low": base_low,
        "rarity_code": rarity_code, "ilvl": ilvl, "ilvl_bin": pc._ilvl_bin(ilvl),
        "state_code": (
            (1 if d119[23] > 0.5 else 0) | (2 if d119[24] > 0.5 else 0)
            | (4 if d119[25] > 0.5 else 0) | (8 if d119[27] > 0.5 else 0)
            | (16 if d119[28] > 0.5 else 0) | (32 if d119[26] > 0.5 else 0)
            | (64 if is_forgemarked else 0)
        ),
        "open_aff": open_aff, "sockets": sockets, "is_uncraft": is_uncraft,
        "catalyst_type": catalyst_type, "jewel_radius": int(jewel_radius),
        "granted_skills": granted_skill_names,
        "dense_static": dense_static,
        "mods": parsed_mods,
    }


# ---------------------------------------------------------------------------
# 4. Fold-Train-Only Roll-Percentile Calibrator (ZERO LABELS! Baked into POE2M3!)
# ---------------------------------------------------------------------------

class RollCalibratorV3:
    def __init__(self, min_cat_count: int = 10):
        self.min_cat_count = min_cat_count
        self.cat_q: Dict[Tuple[str, str], np.ndarray] = {}
        self.glob_q: Dict[str, np.ndarray] = {}
        self.glob_ms: Dict[str, Tuple[float, float]] = {}

    def fit(self, records: Sequence[Dict[str, Any]], train_idx: np.ndarray) -> "RollCalibratorV3":
        by_cm: Dict[Tuple[str, str], List[float]] = defaultdict(list)
        by_m: Dict[str, List[float]] = defaultdict(list)
        for i in train_idx:
            r = records[int(i)]
            cat = r["cat"]
            for skel, _gid, val, *_ in r["mods"]:
                if val > 0.0:
                    by_cm[(cat, skel)].append(val)
                    by_m[skel].append(val)
        qs = [10, 25, 50, 75, 90, 95]
        for k, vals in by_cm.items():
            if len(vals) >= self.min_cat_count:
                self.cat_q[k] = np.percentile(vals, qs).astype(np.float32)
        for k, vals in by_m.items():
            if len(vals) >= 5:
                arr = np.asarray(vals, dtype=np.float32)
                self.glob_q[k] = np.percentile(arr, qs).astype(np.float32)
                self.glob_ms[k] = (float(np.mean(arr)), max(float(np.std(arr)), 1e-3))
        return self

    def roll_pct_and_z(self, cat: str, skel: str, val: float) -> Tuple[float, float]:
        if val <= 0.0:
            return (0.5, 0.0)
        q = self.cat_q.get((cat, skel))
        if q is None:
            q = self.glob_q.get(skel)
        if q is None:
            pct = 0.5
        else:
            xs = [0.0, float(q[0]), float(q[1]), float(q[2]), float(q[3]), float(q[4]), float(q[5]), max(float(q[5]) * 1.25, float(q[5]) + 1.0)]
            ys = [0.0, 0.10, 0.25, 0.50, 0.75, 0.90, 0.95, 1.0]
            for j in range(1, 8):
                if xs[j] <= xs[j - 1]:
                    xs[j] = xs[j - 1] + 1e-5
            # Exact piecewise linear interpolation (trivial bit-exact mirror in Rust!)
            if val <= xs[0]: pct = ys[0]
            elif val >= xs[7]: pct = ys[7]
            else:
                pct = 0.5
                for j in range(1, 8):
                    if val <= xs[j]:
                        pct = ys[j - 1] + ((val - xs[j - 1]) / (xs[j] - xs[j - 1])) * (ys[j] - ys[j - 1])
                        break
        ms = self.glob_ms.get(skel)
        z = max(-4.0, min(4.0, (val - ms[0]) / ms[1])) if ms else 0.0
        return (pct, z)

    def extract(self, rec: Dict[str, Any]) -> Tuple[np.ndarray, List[Tuple[str, int, float]]]:
        cat = rec["cat"]; base_low = rec["base_low"]
        rc = rec["rarity_code"]; ib = rec["ilvl_bin"]; sc = rec["state_code"]
        oa = int(min(rec["open_aff"], 6)); sk = int(min(max(rec["sockets"], 0), 4))
        is_uncraft = rec["is_uncraft"]; ilvl_ge81 = 1.0 if rec["ilvl"] >= 81 else 0.0

        toks: List[Tuple[str, int, float]] = []
        if base_low:
            toks.append((f"base::{base_low}", TK_BASE, 1.0))
            toks.append((f"cb::{cat}::{base_low}", TK_BASE, 1.0))
        toks.append((f"cat::{cat}", TK_STATE, 1.0))
        toks.append((f"cri::{cat}::{rc}::{ib}", TK_STATE, 1.0))
        toks.append((f"cs::{cat}::{sc}", TK_STATE, 1.0))
        toks.append((f"co::{cat}::{rc}::{oa}", TK_STATE, 1.0))
        toks.append((f"csock::{cat}::{sk}", TK_STATE, 1.0))
        if rec["catalyst_type"]:
            toks.append((f"catq::{rec['catalyst_type']}", TK_SPEC, 1.0))
            toks.append((f"catqc::{cat}::{rec['catalyst_type']}", TK_SPEC, 1.0))
        if rec["jewel_radius"] > 0:
            toks.append((f"jrad::{rec['jewel_radius']}", TK_STATE, 1.0))
        for gs in rec["granted_skills"]:
            toks.append((f"gs::{gs}", TK_SPEC, 1.0))
            toks.append((f"cgs::{cat}::{gs}", TK_SPEC, 1.0))

        exp_pcts: List[float] = []
        exp_zs: List[float] = []
        exp_pob_r: List[float] = []
        frac_pct = desec_pct = imp_pct = 0.0
        n_t1 = n_t2 = n_mid = n_brick = n_pob_t1 = n_down = 0
        pair_skels: List[str] = []

        for skel, gid, val, dn, _ip, _is, pob_r in rec["mods"]:
            pct, z = self.roll_pct_and_z(cat, skel, val)
            if dn:
                pct = 1.0 - pct
                n_down += 1
            tbin = 3 if pct >= 0.88 else (2 if pct >= 0.65 else (1 if pct >= 0.35 else 0))

            if gid != 0:
                gname = ("exp", "frac", "desec", "imp", "ench", "rune")[gid]
                toks.append((f"sp::{gname}::{skel}", TK_SPEC, 1.0))
                if gid in (1, 2) and tbin >= 2:
                    toks.append((f"sp::{gname}::hi::{skel}", TK_SPEC, 1.0))
            toks.append((f"mp::{skel}", TK_MOD_PRES, 1.0))
            toks.append((f"mt::{skel}::b{tbin}", TK_MOD_TIER, 1.0))
            if val > 0.0:
                toks.append((f"mv::{skel}", TK_MOD_MAG, pct))
            toks.append((f"cm::{cat}::{skel}", TK_CAT_MOD, 1.0))
            if tbin == 3:
                toks.append((f"ct::{cat}::t1::{skel}", TK_CAT_MOD, 1.0))
            elif tbin == 0:
                toks.append((f"ct::{cat}::lo::{skel}", TK_CAT_MOD, 1.0))

            # Include explicit, fractured, desecrated, AND high-impact rune/enchant/implicit mods in pairs!
            if gid in (0, 1, 2, 4, 5) or (gid == 3 and cat in ("accessory.belt", "jewel", "weapon.wand", "weapon.sceptre")):
                pair_skels.append(skel)

            if gid in (0, 1, 2):
                exp_pcts.append(pct); exp_zs.append(z); exp_pob_r.append(pob_r)
                if pct >= 0.88: n_t1 += 1
                elif pct >= 0.70: n_t2 += 1
                elif pct >= 0.30: n_mid += 1
                else: n_brick += 1
                if pob_r >= 0.85: n_pob_t1 += 1
                if gid == 1: frac_pct = max(frac_pct, pct)
                if gid == 2: desec_pct = max(desec_pct, pct)
            elif gid == 3:
                imp_pct = max(imp_pct, pct)

        # Sorted pairwise mod synergies (incl. Bonded runes & enchants -> fixes P1!)
        uniq_ps = sorted(set(pair_skels))[:12]
        if len(uniq_ps) >= 2:
            for a_i in range(len(uniq_ps)):
                sa = uniq_ps[a_i]
                for b_i in range(a_i + 1, len(uniq_ps)):
                    sb = uniq_ps[b_i]
                    toks.append((f"pr::{sa}|{sb}", TK_PAIR, 1.0))
                    toks.append((f"cp::{cat}::{sa}|{sb}", TK_PAIR, 1.0))

        if exp_pcts:
            sp = sorted(exp_pcts, reverse=True)
            mean_p = float(np.mean(sp)); std_p = float(np.std(sp))
            max_p = sp[0]; min_p = sp[-1]
            top2_p = float(np.mean(sp[:2])); top3_p = float(np.mean(sp[:3])); top4_p = float(np.mean(sp[:4]))
            mean_z = float(np.mean(exp_zs)); max_z = float(np.max(exp_zs)); min_z = float(np.min(exp_zs))
            pob_mean = float(np.mean(exp_pob_r)); pob_max = float(np.max(exp_pob_r))
            n_exp = len(sp)
            t1_ratio = n_t1 / n_exp; hi_ratio = (n_t1 + n_t2) / n_exp; brick_ratio = n_brick / n_exp
            prod_top3 = sp[0] * (sp[1] if n_exp >= 2 else 0.5) * (sp[2] if n_exp >= 3 else 0.5)
        else:
            mean_p = std_p = max_p = min_p = top2_p = top3_p = top4_p = 0.0
            mean_z = max_z = min_z = pob_mean = pob_max = 0.0
            t1_ratio = hi_ratio = brick_ratio = prod_top3 = 0.0

        toks.append((f"ct1::{cat}::{rc}::{min(n_t1, 4)}", TK_STATE, 1.0))
        cluster_coh = float(rec["dense_static"][204])
        roll_dense = np.array([
            float(n_t1), float(n_t2), float(n_mid), float(n_brick), float(n_pob_t1), float(n_down),
            mean_p, std_p, max_p, min_p, top2_p, top3_p, top4_p,
            mean_z, max_z, min_z, pob_mean, pob_max,
            t1_ratio, hi_ratio, brick_ratio, prod_top3,
            frac_pct, desec_pct, imp_pct,
            rec["open_aff"] * n_t1 * (1.0 - is_uncraft),
            rec["open_aff"] * top2_p * ilvl_ge81 * (1.0 - is_uncraft),
            (1.0 if frac_pct >= 0.85 else 0.0) * ilvl_ge81,
            frac_pct * (1.0 - is_uncraft) * ilvl_ge81,
            1.0 if (n_t1 >= 2 and n_brick == 0) else 0.0,
            1.0 if (n_t1 >= 3) else 0.0,
            float(n_t1 + n_t2) * cluster_coh,
        ], dtype=np.float32)
        return roll_dense, toks


# ---------------------------------------------------------------------------
# 5. FIXED Sparse Pairwise Linear (`delta*(s-1)` exact L1 gradient -> fixes P0-5!)
# ---------------------------------------------------------------------------

def fit_exact_pseudo_huber(
    X: csr_matrix,
    y: np.ndarray,
    sample_weight: np.ndarray,
    delta: float = 0.65,
    l2: float = 10.0,
    maxiter: int = 55,
    force_cpu_det: bool = False,
) -> Tuple[np.ndarray, float]:
    """FIXED P0-5: uses `delta * (sqrt(1 + (r/delta)^2) - 1)` so as |r| -> inf,
    loss -> |r| and gradient -> +-1 INVARIANT to delta (zero 5x L2 over-shrinkage on w_l1!)."""
    if not force_cpu_det:
        try:
            import torch
            if torch.cuda.is_available():
                n, d = X.shape
                Xc = X.tocoo()
                idx = torch.tensor(np.vstack([Xc.row, Xc.col]), dtype=torch.long, device="cuda")
                val = torch.tensor(Xc.data, dtype=torch.float32, device="cuda")
                Xs = torch.sparse_coo_tensor(idx, val, size=(n, d), device="cuda").coalesce()
                yt = torch.tensor(y, dtype=torch.float32, device="cuda")
                swt = torch.tensor(sample_weight, dtype=torch.float32, device="cuda")
                sw_sum = float(swt.sum().item())
                w = torch.zeros(d, dtype=torch.float32, device="cuda", requires_grad=True)
                b = torch.tensor(float(np.median(y)), dtype=torch.float32, device="cuda", requires_grad=True)
                inv_d2 = 1.0 / (delta * delta)
                l2_s = l2 / sw_sum
                opt = torch.optim.LBFGS([w, b], lr=1.0, max_iter=maxiter, history_size=12, line_search_fn="strong_wolfe")

                def closure():
                    opt.zero_grad()
                    pred = torch.sparse.mm(Xs, w.unsqueeze(1)).squeeze(1) + b
                    r = pred - yt
                    s = torch.sqrt(1.0 + (r * r) * inv_d2)
                    loss = (swt * (delta * (s - 1.0))).sum() / sw_sum + 0.5 * l2_s * (w * w).sum()
                    loss.backward()
                    return loss

                opt.step(closure)
                return w.detach().cpu().numpy().astype(np.float32), float(b.detach().cpu().item())
        except Exception:
            pass

    n, d = X.shape
    Xt = X.T.tocsr()
    sw = sample_weight.astype(np.float64)
    sw_sum = float(np.sum(sw))
    y64 = y.astype(np.float64)
    w0 = np.zeros(d + 1, dtype=np.float64); w0[-1] = float(np.median(y64))
    inv_d2 = 1.0 / (delta * delta)

    def loss_and_grad(params: np.ndarray):
        w, b = params[:-1], params[-1]
        r = X.dot(w) + b - y64
        s = np.sqrt(1.0 + (r * r) * inv_d2)
        loss = float(np.sum(sw * (delta * (s - 1.0)))) / sw_sum + 0.5 * (l2 / sw_sum) * float(np.dot(w, w))
        g_r = (sw * (r / (delta * s))) / sw_sum
        grad = np.empty_like(params)
        grad[:-1] = Xt.dot(g_r) + (l2 / sw_sum) * w
        grad[-1] = float(np.sum(g_r))
        return loss, grad

    res = minimize(loss_and_grad, w0, method="L-BFGS-B", jac=True, options={"maxiter": maxiter, "ftol": 1e-6})
    return res.x[:-1].astype(np.float32), float(res.x[-1])


class SparseLinearV3Prod:
    """Zero-copy Rust-deployable FNV-1a Sparse Token + Per-Category Pairwise Synergy Linear!
    Stores 4 weight columns `(w_huber, w_l1, w_nat, w_ridge)` per token (~24k tokens = ~600 KB in POE2M3!)."""

    def __init__(self, min_freq: int = 3, per_cat_pairs: int = 700, global_pairs: int = 7500):
        self.min_freq = min_freq
        self.per_cat_pairs = per_cat_pairs
        self.global_pairs = global_pairs
        self.vocab: Dict[str, Tuple[int, int]] = {}
        self.n_cols: int = 0
        self.w_huber = self.w_l1 = self.w_nat = self.w_ridge = np.zeros(0, dtype=np.float32)
        self.b_huber = self.b_l1 = self.b_nat = self.b_ridge = 0.0

    def _build_csr(self, tok_lists, is_extra: Optional[np.ndarray] = None, with_nuis: bool = False) -> csr_matrix:
        rows, cols, vals = [], [], []
        vocab = self.vocab
        nuis_c = self.n_cols if with_nuis else -1
        for r_i, tlist in enumerate(tok_lists):
            acc: Dict[int, float] = {}
            for k, _kd, v in tlist:
                ent = vocab.get(k)
                if ent is None: continue
                ci = ent[0]
                acc[ci] = acc.get(ci, 0.0) + min(float(v), 3.0)
            if with_nuis and is_extra is not None and is_extra[r_i] > 0.5:
                acc[nuis_c] = 1.0
            for ci, v in acc.items():
                rows.append(r_i); cols.append(ci); vals.append(v)
        return csr_matrix((vals, (rows, cols)), shape=(len(tok_lists), self.n_cols + (1 if with_nuis else 0)), dtype=np.float32)

    def fit(self, tok_lists, y: np.ndarray, is_natural: np.ndarray, is_extra: np.ndarray, force_cpu_det: bool = False) -> "SparseLinearV3Prod":
        cnt = Counter(); kind_of: Dict[str, int] = {}
        for tlist in tok_lists:
            seen = set()
            for k, kd, _v in tlist:
                if k not in seen:
                    cnt[k] += 1; seen.add(k)
                    if k not in kind_of: kind_of[k] = kd
        self.vocab = {}
        col = 0
        glob_pairs = []; cat_pairs = defaultdict(list)
        for k, c in sorted(cnt.items()):
            kd = kind_of[k]
            if kd == TK_PAIR:
                if k.startswith("cp::"):
                    if c >= 4:
                        cat_pairs[k.split("::", 2)[1]].append((c, k))
                elif c >= 8:
                    glob_pairs.append((c, k))
            elif c >= self.min_freq:
                self.vocab[k] = (col, kd); col += 1
        for cn in sorted(cat_pairs.keys()):
            for _c, k in sorted(cat_pairs[cn], key=lambda x: (-x[0], x[1]))[: self.per_cat_pairs]:
                self.vocab[k] = (col, TK_PAIR); col += 1
        for _c, k in sorted(glob_pairs, key=lambda x: (-x[0], x[1]))[: self.global_pairs]:
            self.vocab[k] = (col, TK_PAIR); col += 1
        self.n_cols = col

        X = self._build_csr(tok_lists, is_extra=is_extra, with_nuis=True)
        ones = np.ones(len(y), dtype=np.float64)
        nat_w = np.where(is_natural > 0.5, 4.0, 1.0)

        # FIXED P0-5: L2 calibrated properly for delta-invariant `delta*(s-1)` gradients!
        wh, bh = fit_exact_pseudo_huber(X, y, ones, delta=0.65, l2=14.0, maxiter=55, force_cpu_det=force_cpu_det)
        wl, bl = fit_exact_pseudo_huber(X, y, ones, delta=0.12, l2=14.0, maxiter=55, force_cpu_det=force_cpu_det)
        wn, bn = fit_exact_pseudo_huber(X, y, nat_w, delta=0.45, l2=16.0, maxiter=55, force_cpu_det=force_cpu_det)
        rd = Ridge(alpha=18.0, solver="lsqr", max_iter=150).fit(X, y)

        # Discard train-only `is_extra` nuisance column at inference!
        self.w_huber = wh[:self.n_cols]; self.b_huber = bh
        self.w_l1 = wl[:self.n_cols]; self.b_l1 = bl
        self.w_nat = wn[:self.n_cols]; self.b_nat = bn
        self.w_ridge = rd.coef_[:self.n_cols].astype(np.float32); self.b_ridge = float(rd.intercept_)
        return self

    def transform(self, tok_lists) -> np.ndarray:
        n = len(tok_lists)
        out = np.zeros((n, N_LIN_V3), dtype=np.float32)
        vocab = self.vocab
        wh, wl, wn, wr = self.w_huber, self.w_l1, self.w_nat, self.w_ridge
        for i, tlist in enumerate(tok_lists):
            acc: Dict[int, Tuple[int, float]] = {}
            for k, _kd, v in tlist:
                ent = vocab.get(k)
                if ent is None: continue
                ci, kd = ent
                prev = acc.get(ci)
                vv = min(float(v), 3.0)
                acc[ci] = (kd, (prev[1] + vv) if prev else vv)

            s_base = s_state = s_pres = s_tier = s_mag = s_spec = s_cm = s_pair = 0.0
            l1_tot = l1_mod = l1_pair = nat_tot = ridge_tot = 0.0
            top1 = top2 = top3 = top1_pair = -99.0; min1 = 99.0
            pos_sum = neg_sum = n_pos = n_neg = pair_pos = 0.0
            for ci, (kd, v) in acc.items():
                ch = float(wh[ci]) * v; cl = float(wl[ci]) * v
                nat_tot += float(wn[ci]) * v; ridge_tot += float(wr[ci]) * v
                l1_tot += cl
                if kd == TK_BASE: s_base += ch
                elif kd == TK_STATE: s_state += ch
                elif kd == TK_MOD_PRES: s_pres += ch; l1_mod += cl
                elif kd == TK_MOD_TIER: s_tier += ch; l1_mod += cl
                elif kd == TK_MOD_MAG: s_mag += ch; l1_mod += cl
                elif kd == TK_SPEC: s_spec += ch
                elif kd == TK_CAT_MOD: s_cm += ch; l1_mod += cl
                elif kd == TK_PAIR:
                    s_pair += ch; l1_pair += cl
                    if ch > top1_pair: top1_pair = ch
                    if ch > 0.03: pair_pos += ch
                if kd in (TK_MOD_PRES, TK_MOD_TIER, TK_MOD_MAG, TK_SPEC, TK_CAT_MOD):
                    if ch > top1: top3 = top2; top2 = top1; top1 = ch
                    elif ch > top2: top3 = top2; top2 = ch
                    elif ch > top3: top3 = ch
                    if ch < min1: min1 = ch
                    if ch > 0.04: pos_sum += ch; n_pos += 1.0
                    elif ch < -0.04: neg_sum += ch; n_neg += 1.0

            h_tot = self.b_huber + s_base + s_state + s_pres + s_tier + s_mag + s_spec + s_cm + s_pair
            out[i] = (
                h_tot, s_base, s_state, s_pres, s_tier, s_mag, s_spec, s_cm, s_pair,
                0.0 if top1 < -90 else top1,
                0.0 if top2 < -90 else top2,
                0.0 if top3 < -90 else top3,
                0.0 if min1 > 90 else min1,
                0.0 if top1_pair < -90 else top1_pair,
                pos_sum, neg_sum, n_pos, n_neg, pair_pos,
                self.b_l1 + l1_tot, l1_mod, l1_pair,
                self.b_nat + nat_tot, self.b_ridge + ridge_tot,
                (self.b_l1 + l1_tot) - h_tot, (self.b_nat + nat_tot) - h_tot,
            )
        return out


class EmpiricalBayesTEV3:
    def __init__(self, m: float = 10.0):
        self.m = m; self.med_g = 3.0; self.iqr_g = 2.0
        self.tables: Dict[str, Dict[str, Tuple[float, float, float]]] = {}

    def _keys(self, r: Dict[str, Any], n_t1: int) -> Dict[str, str]:
        cat = r["cat"]; rc = r["rarity_code"]; ib = r["ilvl_bin"]
        sc = r["state_code"]; oa = int(min(r["open_aff"], 6))
        t1b = min(n_t1, 3); bl = r["base_low"]
        return {
            "cat": f"te_cat::{cat}",
            "base": f"te_base::{bl}" if bl else "",
            "cri": f"te_cri::{cat}::{rc}::{ib}",
            "cstate": f"te_cs::{cat}::{sc}",
            "copen": f"te_co::{cat}::{rc}::{oa}",
            "ct1": f"te_ct1::{cat}::{rc}::{t1b}",
            "bi": f"te_bi::{bl}::{ib}" if bl else "",
        }

    def fit(self, records: Sequence[Dict[str, Any]], n_t1s: np.ndarray, y: np.ndarray) -> "EmpiricalBayesTEV3":
        self.med_g = float(np.median(y))
        self.iqr_g = float(np.percentile(y, 75) - np.percentile(y, 25))
        buckets = {n: defaultdict(list) for n in ("cat", "base", "cri", "cstate", "copen", "ct1", "bi")}
        for i, r in enumerate(records):
            ks = self._keys(r, int(n_t1s[i])); yi = float(y[i])
            for name, k in ks.items():
                if k: buckets[name][k].append(yi)
        self.tables = {}
        m = self.m
        for name, d in buckets.items():
            tbl = {}
            for k, vs in d.items():
                n = len(vs); arr = np.asarray(vs, dtype=np.float64)
                med = (n * float(np.median(arr)) + m * self.med_g) / (n + m)
                iqr = (n * float(np.percentile(arr, 75) - np.percentile(arr, 25)) + m * self.iqr_g) / (n + m)
                tbl[k] = (float(med), float(iqr), float(math.log1p(n)))
            self.tables[name] = tbl
        return self

    def transform(self, records: Sequence[Dict[str, Any]], n_t1s: np.ndarray) -> np.ndarray:
        out = np.zeros((len(records), N_TE_V3), dtype=np.float32)
        fb = (self.med_g, self.iqr_g, 0.0)
        for i, r in enumerate(records):
            ks = self._keys(r, int(n_t1s[i]))
            c_m, c_i, _ = self.tables["cat"].get(ks["cat"], fb)
            cfb = (c_m, c_i, 0.0)
            b_m, b_i, b_ln = self.tables["base"].get(ks["base"], cfb)
            cri_m, cri_i, _ = self.tables["cri"].get(ks["cri"], cfb)
            cs_m, _, _ = self.tables["cstate"].get(ks["cstate"], cfb)
            co_m, co_i, _ = self.tables["copen"].get(ks["copen"], cfb)
            ct1_m, ct1_i, _ = self.tables["ct1"].get(ks["ct1"], cfb)
            bi_m, bi_i, _ = self.tables["bi"].get(ks["bi"], (b_m, b_i, 0.0))
            out[i] = (c_m, c_i, b_m, b_i, b_ln, cri_m, cri_i, cs_m, co_m, co_i, ct1_m, ct1_i, bi_m, bi_i)
        return out


# ---------------------------------------------------------------------------
# 6. STRICTLY ALIGNED ZERO-LEAKAGE FOLD PIPELINE (Fixes P0-6!)
# ---------------------------------------------------------------------------

def assign_seller_folds(sellers: List[str], n_folds: int = 5, seed: int = 42) -> np.ndarray:
    folds = np.zeros(len(sellers), dtype=np.int32)
    for i, s in enumerate(sellers):
        h = int(hashlib.sha256(f"{seed}:{s or f'anon_{i}'}".encode("utf-8")).hexdigest()[:8], 16)
        folds[i] = h % n_folds
    return folds


def compute_train_clean_weights(
    y: np.ndarray,
    lin_huber: np.ndarray,
    sellers: Sequence[str],
    ref_div: float,
    clean_mode: str,
) -> Tuple[np.ndarray, np.ndarray]:
    """Train-only soft dataset hygiene (NEVER applied to validation or sealed test!).
    - `none`: untouched labels & unit weights.
    - `soft`:
        1. Per-seller inverse-sqrt cap (`1 / sqrt(cnt)`) so 20+ item bulk flippers don't skew categories.
        2. Soft OOF Huber downweighting for extreme impossible asks (`|y - lin_huber| > 3.2`, ~25x off,
           downweighted smoothly down to 0.15 — never hard-deleted so real endgame variance survives).
        3. Soft train-only ceiling cap at `1,500 Div` (`log(1500 * ref_div)`) to clip 10,000 Div mirror-trolls.
    """
    n = len(y)
    if clean_mode != "soft":
        return y.copy(), np.ones(n, dtype=np.float32)

    scnt = Counter(s for s in sellers if s)
    w_sel = np.array([1.0 / math.sqrt(max(1, scnt.get(s, 1))) if s else 1.0 for s in sellers], dtype=np.float32)
    abs_res = np.abs(y - lin_huber)
    w_out = np.where(abs_res > 3.2, np.maximum(0.15, 3.2 / np.maximum(abs_res, 3.2)), 1.0).astype(np.float32)
    w_tot = (w_sel * w_out).astype(np.float32)
    w_tot /= max(float(np.mean(w_tot)), 1e-6)
    y_cap = np.minimum(y, float(math.log(1500.0 * ref_div))).astype(np.float32)
    return y_cap, w_tot


def build_aligned_oof_matrices(
    records: List[Dict[str, Any]],
    y_all: np.ndarray,
    sellers_all: List[str],
    is_nat_all: np.ndarray,
    is_extra_all: np.ndarray,
    tr_idx: np.ndarray,
    va_idx: Optional[np.ndarray],
    seed: int = 42,
    n_inner: int = 5,
    force_cpu_det: bool = False,
):
    """Builds 100% leak-free matrices with strictly seller-grouped inner OOF (`n_inner` folds)."""
    cal = RollCalibratorV3(min_cat_count=10).fit(records, tr_idx)

    def _prep(idxs):
        rolls = np.zeros((len(idxs), N_ROLL_V3), dtype=np.float32)
        toks_l = []
        for k, i in enumerate(idxs):
            rd, tl = cal.extract(records[int(i)])
            rolls[k] = rd; toks_l.append(tl)
        return rolls, toks_l

    roll_tr, toks_tr = _prep(tr_idx)
    tr_recs = [records[int(i)] for i in tr_idx]
    y_tr = y_all[tr_idx]; nat_tr = is_nat_all[tr_idx]; ext_tr = is_extra_all[tr_idx]
    in_folds = assign_seller_folds([sellers_all[int(i)] for i in tr_idx], n_folds=n_inner, seed=seed + 777)

    lin_tr = np.zeros((len(tr_idx), N_LIN_V3), dtype=np.float32)
    te_tr = np.zeros((len(tr_idx), N_TE_V3), dtype=np.float32)
    for fi in range(n_inner):
        iv = np.where(in_folds == fi)[0]
        it = np.where(in_folds != fi)[0]
        if len(iv) == 0:
            continue
        lm = SparseLinearV3Prod(min_freq=3, per_cat_pairs=700, global_pairs=7500).fit(
            [toks_tr[j] for j in it], y_tr[it], nat_tr[it], ext_tr[it], force_cpu_det=force_cpu_det
        )
        lin_tr[iv] = lm.transform([toks_tr[j] for j in iv])
        tm = EmpiricalBayesTEV3(m=10.0).fit([tr_recs[j] for j in it], roll_tr[it, 0], y_tr[it])
        te_tr[iv] = tm.transform([tr_recs[j] for j in iv], roll_tr[iv, 0])

    lm_full = SparseLinearV3Prod(min_freq=3, per_cat_pairs=700, global_pairs=7500).fit(toks_tr, y_tr, nat_tr, ext_tr, force_cpu_det=force_cpu_det)
    te_full = EmpiricalBayesTEV3(m=10.0).fit(tr_recs, roll_tr[:, 0], y_tr)

    st_tr = np.stack([records[int(i)]["dense_static"] for i in tr_idx], axis=0)
    X_tr = np.concatenate([st_tr, roll_tr, lin_tr, te_tr], axis=1).astype(np.float32)

    X_va = None
    if va_idx is not None and len(va_idx) > 0:
        roll_va, toks_va = _prep(va_idx)
        va_recs = [records[int(i)] for i in va_idx]
        lin_va = lm_full.transform(toks_va)
        te_va = te_full.transform(va_recs, roll_va[:, 0])
        st_va = np.stack([records[int(i)]["dense_static"] for i in va_idx], axis=0)
        X_va = np.concatenate([st_va, roll_va, lin_va, te_va], axis=1).astype(np.float32)

    return X_tr, X_va, in_folds, cal, lm_full, te_full


# ---------------------------------------------------------------------------
# 7. Multi-Family Rust-Deployable Model Suite (LGBM + XGB + CatBoost + ResMLP!)
# ---------------------------------------------------------------------------

def _build_resmlp(d_in: int):
    import torch.nn as nn
    import torch.nn.functional as F

    class ResMlp(nn.Module):
        def __init__(self):
            super().__init__()
            self.fc1 = nn.Linear(d_in, 192)
            self.ln1 = nn.LayerNorm(192)
            self.dp1 = nn.Dropout(0.18)
            self.fc2 = nn.Linear(192, 128)
            self.ln2 = nn.LayerNorm(128)
            self.dp2 = nn.Dropout(0.15)
            self.fc3 = nn.Linear(128, 1)

        def forward(self, x, skip):
            h = self.dp1(F.silu(self.ln1(self.fc1(x))))
            h = self.dp2(F.silu(self.ln2(self.fc2(h))))
            return skip + self.fc3(h).squeeze(-1)

    return ResMlp()


def _eval_resmlp_torch(mlp_pack: Dict[str, Any], X: np.ndarray) -> np.ndarray:
    """Evaluate the real PyTorch `ResMlp` forward pass on CPU from an in-memory `mlp_pack`."""
    import torch

    X2 = np.atleast_2d(X)
    mu = mlp_pack["mu"]
    inv_sd = mlp_pack["inv_sd"]
    skip_col = int(mlp_pack["skip_col"])
    d_in = int(mu.shape[0])
    Xf = np.nan_to_num(X2[:, :d_in], nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)
    Xs = np.clip((Xf - mu) * inv_sd, -8.0, 8.0)
    sk = np.nan_to_num(X2[:, skip_col], nan=3.0, posinf=3.0, neginf=3.0).astype(np.float32)

    model = _build_resmlp(d_in)
    model.load_state_dict(
        {k: torch.from_numpy(np.asarray(v, dtype=np.float32)) for k, v in mlp_pack["sd"].items()}
    )
    model.eval()
    with torch.no_grad():
        return model(torch.from_numpy(Xs), torch.from_numpy(sk)).cpu().numpy().astype(np.float32)


def _fit_resmlp_l1(
    X_fit: np.ndarray, y_fit: np.ndarray, sw_fit: np.ndarray,
    X_cal: np.ndarray, y_cal: np.ndarray,
    X_tr: np.ndarray, y_tr: np.ndarray, sw_tr: np.ndarray,
    X_va: Optional[np.ndarray],
    seed: int = 42, use_gpu: bool = True,
) -> Tuple[Dict[str, Any], np.ndarray, Optional[np.ndarray]]:
    """Compact Residual Tabular MLP (`282 -> 192 -> 128 -> 1`, ~330 KB in POE2M3, 0.04 ms in Rust!).
    Architecture (trivial 45-line exact mirror in pure Rust):
      x_std = clamp((x - mu) / inv_std, -8.0, 8.0)   [skip = X[:, LIN_HUBER_COL]]
      h1 = SiLU(LayerNorm1(W1 @ x_std + b1))         [192]
      h2 = SiLU(LayerNorm2(W2 @ h1 + b2))            [128]
      out = skip + (W3 @ h2 + b3)                    [1]
    """
    import torch
    import torch.nn.functional as F

    torch.manual_seed(seed)
    np.random.seed(seed)
    dev = torch.device("cuda" if (use_gpu and torch.cuda.is_available()) else "cpu")
    d_in = X_tr.shape[1]
    skip_col = N_STATIC_V3 + N_ROLL_V3  # lin_huber

    def _standardize(X_ref: np.ndarray):
        Xf = np.nan_to_num(X_ref, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)
        mu = Xf.mean(axis=0).astype(np.float32)
        sd = np.maximum(Xf.std(axis=0), 1e-3).astype(np.float32)
        inv_sd = (1.0 / sd).astype(np.float32)
        return mu, inv_sd

    def _apply_std(X: np.ndarray, mu: np.ndarray, inv_sd: np.ndarray) -> np.ndarray:
        Xf = np.nan_to_num(X, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)
        return np.clip((Xf - mu) * inv_sd, -8.0, 8.0)

    def _train_once(Xa, ya, swa, Xev, yev, epochs: int, fixed_epochs: bool):
        mu, inv_sd = _standardize(Xa)
        Xas = _apply_std(Xa, mu, inv_sd)
        sk_a = np.nan_to_num(Xa[:, skip_col], nan=3.0).astype(np.float32)
        tX = torch.tensor(Xas, dtype=torch.float32, device=dev)
        tS = torch.tensor(sk_a, dtype=torch.float32, device=dev)
        tY = torch.tensor(ya, dtype=torch.float32, device=dev)
        tW = torch.tensor(swa, dtype=torch.float32, device=dev)

        if Xev is not None:
            Xes = _apply_std(Xev, mu, inv_sd)
            sk_e = np.nan_to_num(Xev[:, skip_col], nan=3.0).astype(np.float32)
            eX = torch.tensor(Xes, dtype=torch.float32, device=dev)
            eS = torch.tensor(sk_e, dtype=torch.float32, device=dev)

        model = _build_resmlp(d_in).to(dev)
        opt = torch.optim.AdamW(model.parameters(), lr=2.2e-3, weight_decay=2.5e-3)
        sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=epochs, eta_min=8e-5)
        n = len(ya)
        bs = 512
        best_mae = 1e9
        best_ep = epochs
        best_state = None

        for ep in range(1, epochs + 1):
            model.train()
            perm = torch.randperm(n, device=dev)
            for s0 in range(0, n, bs):
                idx = perm[s0:s0 + bs]
                opt.zero_grad(set_to_none=True)
                pred = model(tX[idx], tS[idx])
                r = pred - tY[idx]
                l1 = torch.abs(r)
                hb = F.huber_loss(pred, tY[idx], reduction="none", delta=0.65)
                loss = (tW[idx] * (0.80 * l1 + 0.20 * hb)).mean()
                loss.backward()
                torch.nn.utils.clip_grad_norm_(model.parameters(), 2.0)
                opt.step()
            sched.step()
            if (not fixed_epochs) and Xev is not None and (ep >= 8):
                model.eval()
                with torch.no_grad():
                    pe = model(eX, eS).cpu().numpy()
                mae = float(np.mean(np.abs(pe - yev)))
                if mae < best_mae:
                    best_mae = mae
                    best_ep = ep
                    best_state = {k: v.detach().cpu().clone() for k, v in model.state_dict().items()}

        if (not fixed_epochs) and best_state is not None:
            model.load_state_dict({k: v.to(dev) for k, v in best_state.items()})
        model.eval()
        pred_ev = None
        if Xev is not None:
            with torch.no_grad():
                pred_ev = model(eX, eS).cpu().numpy().astype(np.float32)
        sd_cpu = {k: v.detach().cpu().numpy().astype(np.float32) for k, v in model.state_dict().items()}
        return {"mu": mu, "inv_sd": inv_sd, "skip_col": skip_col, "sd": sd_cpu, "best_ep": best_ep}, pred_ev

    # 1. Calibrate early-stopping epoch on strictly disjoint fit/cal split
    cal_pack, cal_pred = _train_once(X_fit, y_fit, sw_fit, X_cal, y_cal, epochs=38, fixed_epochs=False)
    ep_full = max(12, min(38, int(cal_pack["best_ep"])))
    full_pack, va_pred = _train_once(X_tr, y_tr, sw_tr, X_va, np.zeros(len(X_va), dtype=np.float32) if X_va is not None else None, epochs=ep_full, fixed_epochs=True)
    full_pack["best_ep"] = ep_full
    return full_pack, cal_pred, va_pred


def _solve_l1_simplex_blend(P: np.ndarray, y: np.ndarray) -> Tuple[np.ndarray, float]:
    """Multi-start Softmax L1 simplex optimizer (NEVER gets stuck zeroing out XGB/CatBoost/MLP like Powell!)."""
    k = P.shape[1]
    y64 = y.astype(np.float64)
    P64 = P.astype(np.float64)

    def _loss(z):
        zz = z[:k] - np.max(z[:k])
        w = np.exp(zz)
        w = w / np.sum(w)
        b = float(np.clip(z[k], -0.4, 0.4))
        # Tiny entropy/L2 regularizer (1e-4) keeps weights well-conditioned on disjoint cal
        return float(np.mean(np.abs(P64 @ w + b - y64))) + 2e-4 * float(np.sum((w - 1.0 / k) ** 2))

    rng = np.random.default_rng(123)
    starts = [np.zeros(k + 1, dtype=np.float64)]
    # Start near each individual model + random Dirichlet starts
    for j in range(k):
        z0 = np.full(k + 1, -1.5, dtype=np.float64); z0[j] = 1.5; z0[k] = 0.0
        starts.append(z0)
    for _ in range(10):
        starts.append(np.concatenate([rng.normal(0.0, 0.8, size=k), [0.0]]))

    best_val = 1e9; best_z = starts[0]
    for z0 in starts:
        r = minimize(_loss, z0, method="Nelder-Mead", options={"maxiter": 600, "xatol": 1e-4, "fatol": 1e-5})
        if r.fun < best_val:
            best_val = float(r.fun); best_z = r.x
    zz = best_z[:k] - np.max(best_z[:k])
    w = np.exp(zz); w /= np.sum(w)
    b = float(np.clip(best_z[k], -0.4, 0.4))
    return w.astype(np.float32), b


def fit_v3_ensemble_disjoint(
    records: List[Dict[str, Any]],
    y_all: np.ndarray,
    sellers_all: List[str],
    is_nat_all: np.ndarray,
    is_extra_all: np.ndarray,
    tr_idx: np.ndarray,
    va_idx: Optional[np.ndarray],
    ref_div: float,
    clean_mode: str = "none",
    threads: int = 16,
    seed: int = 42,
    use_gpu: bool = True,
):
    """STRICT ZERO-LEAKAGE nested pipeline (fixes P0-6 completely!):
    1. Partition `tr_idx` by seller hash into `fit_idx` (4/5 sellers) and `cal_idx` (1/5 sellers, canonical only)
       BEFORE fitting RollCalibratorV3 / SparseLinearV3Prod / EmpiricalBayesTEV3!
       -> `cal_idx` has 0.000000 leakage into ANY feature, ANY tree, ANY MLP, ANY blend weight, OR Split-CQR!
    2. Tune early-stopping, L1 multi-start simplex blend weights, Split-CQR (cqr_50/cqr_80), and `cat_sigma` strictly on `cal_idx`.
    3. Refit production RollCalibratorV3 + 5-fold inner OOF Linear/TE + final models on ALL `tr_idx`!
    """
    outer_in = assign_seller_folds([sellers_all[int(i)] for i in tr_idx], n_folds=5, seed=seed + 313)
    fit_idx = tr_idx[outer_in != 4]
    cal_idx = tr_idx[(outer_in == 4) & (is_extra_all[tr_idx] < 0.5)]

    # Step 1: Strictly disjoint fit/cal feature matrices (cal_idx labels NEVER enter Roll/Lin/TE!)
    X_fit, X_cal, _, _, _, _ = build_aligned_oof_matrices(
        records, y_all, sellers_all, is_nat_all, is_extra_all, fit_idx, cal_idx, seed=seed + 11, n_inner=4
    )
    y_fit_raw = y_all[fit_idx]
    y_cal = y_all[cal_idx]  # Untouched calibration targets!
    y_fit, w_clean_fit = compute_train_clean_weights(
        y_fit_raw, X_fit[:, N_STATIC_V3 + N_ROLL_V3], [sellers_all[int(i)] for i in fit_idx], ref_div, clean_mode
    )
    sw_canon_fit = (np.where(is_extra_all[fit_idx] > 0.5, 0.55, 1.0) * w_clean_fit).astype(np.float32)
    sw_nat_fit = (np.where(is_nat_all[fit_idx] > 0.5, 3.5, np.where(is_extra_all[fit_idx] > 0.5, 0.45, 1.0)) * w_clean_fit).astype(np.float32)

    # Step 2: Full tr_idx / va_idx matrices for production refit & outer validation
    X_tr, X_va, _, cal_full, lm_full, te_full = build_aligned_oof_matrices(
        records, y_all, sellers_all, is_nat_all, is_extra_all, tr_idx, va_idx, seed=seed, n_inner=5
    )
    y_tr_raw = y_all[tr_idx]
    y_tr, w_clean_tr = compute_train_clean_weights(
        y_tr_raw, X_tr[:, N_STATIC_V3 + N_ROLL_V3], [sellers_all[int(i)] for i in tr_idx], ref_div, clean_mode
    )
    sw_canon_tr = (np.where(is_extra_all[tr_idx] > 0.5, 0.55, 1.0) * w_clean_tr).astype(np.float32)
    sw_nat_tr = (np.where(is_nat_all[tr_idx] > 0.5, 3.5, np.where(is_extra_all[tr_idx] > 0.5, 0.45, 1.0)) * w_clean_tr).astype(np.float32)

    base_lgb = dict(
        n_estimators=2000, learning_rate=0.034, num_leaves=95, min_child_samples=25,
        subsample=0.80, subsample_freq=1, colsample_bytree=0.50, reg_alpha=1.5, reg_lambda=8.0,
        n_jobs=threads, random_state=seed, verbose=-1,
    )

    # Sized to stay comfortably ~7.8-8.8 MB (strictly < 9.5 MB!) with maximum 4-framework diversity!
    specs = [
        ("B0_LGBM_ET_L1", "lgb", {**base_lgb, "objective": "regression_l1", "extra_trees": True, "num_leaves": 95, "colsample_bytree": 0.58}, sw_canon_fit, sw_canon_tr, 960),
        ("B1_LGBM_Huber", "lgb", {**base_lgb, "objective": "huber", "alpha": 0.65, "num_leaves": 87}, sw_canon_fit, sw_canon_tr, 900),
        ("B2_XGB_L1", "xgb", dict(
            n_estimators=2000, learning_rate=0.032, max_depth=7, min_child_weight=20,
            subsample=0.80, colsample_bytree=0.45, reg_alpha=2.0, reg_lambda=10.0,
            objective="reg:absoluteerror", eval_metric="mae", tree_method="hist",
            device=("cuda" if use_gpu else "cpu"), random_state=seed, n_jobs=threads,
        ), sw_canon_fit, sw_canon_tr, 950),
        ("B3_CatBoost_d7", "cb", dict(
            iterations=2200, learning_rate=0.052, depth=7, l2_leaf_reg=6.0,
            loss_function="MAE", eval_metric="MAE", random_seed=seed, thread_count=threads, verbose=0,
        ), sw_canon_fit, sw_canon_tr, 1200),
        ("B4_LGBM_Nat_L1", "lgb", {**base_lgb, "objective": "regression_l1", "extra_trees": True, "num_leaves": 67, "n_estimators": 1400}, sw_nat_fit, sw_nat_tr, 800),
    ]

    cal_preds = []
    va_preds = []
    models_full = []
    iters_used = []

    for name, kind, params, sw_f, sw_t, max_it in specs:
        if kind == "lgb":
            m = lgb.LGBMRegressor(**params)
            m.fit(X_fit, y_fit, sample_weight=sw_f,
                  eval_set=[(X_cal, y_cal)], categorical_feature=[0],
                  callbacks=[lgb.early_stopping(75, verbose=False)])
            cal_preds.append(m.predict(X_cal).astype(np.float32))
            bi = max(140, min(max_it, int(m.best_iteration_ * 1.12)))
            mf = lgb.LGBMRegressor(**{**params, "n_estimators": bi})
            mf.fit(X_tr, y_tr, sample_weight=sw_t, categorical_feature=[0])
            models_full.append((name, kind, mf))
            iters_used.append(bi)
            if X_va is not None:
                va_preds.append(mf.predict(X_va).astype(np.float32))
        elif kind == "xgb":
            m = xgb.XGBRegressor(**params, early_stopping_rounds=75)
            m.fit(X_fit, y_fit, sample_weight=sw_f,
                  eval_set=[(X_cal, y_cal)], verbose=False)
            cal_preds.append(m.predict(X_cal).astype(np.float32))
            bi = max(140, min(max_it, int(m.best_iteration * 1.12)))
            mf = xgb.XGBRegressor(**{**params, "n_estimators": bi})
            mf.fit(X_tr, y_tr, sample_weight=sw_t, verbose=False)
            models_full.append((name, kind, mf))
            iters_used.append(bi)
            if X_va is not None:
                va_preds.append(mf.predict(X_va).astype(np.float32))
        elif kind == "cb":
            m = CatBoostRegressor(**params)
            m.fit(X_fit, y_fit, sample_weight=sw_f,
                  eval_set=(X_cal, y_cal), early_stopping_rounds=85, verbose=False)
            cal_preds.append(m.predict(X_cal).astype(np.float32))
            bi = max(160, min(max_it, int(m.get_best_iteration() * 1.12)))
            mf = CatBoostRegressor(**{**params, "iterations": bi})
            mf.fit(X_tr, y_tr, sample_weight=sw_t, verbose=False)
            models_full.append((name, kind, mf))
            iters_used.append(bi)
            if X_va is not None:
                va_preds.append(mf.predict(X_va).astype(np.float32))

    # B7: Compact Residual Tabular MLP (`~330 KB`, 0.04ms pure Rust -> genuine neural diversity!)
    mlp_pack, mlp_cal, mlp_va = _fit_resmlp_l1(
        X_fit, y_fit, sw_canon_fit, X_cal, y_cal, X_tr, y_tr, sw_canon_tr, X_va, seed=seed, use_gpu=use_gpu
    )
    cal_preds.append(mlp_cal)
    models_full.append(("B5_ResMLP_L1", "mlp", mlp_pack))
    iters_used.append(mlp_pack["best_ep"])
    if X_va is not None:
        va_preds.append(mlp_va)

    # Quantile Q25 & Q75 boosters (compact 340 trees, 47 leaves -> ~220 KB each!)
    q_models = []
    q_cal = []
    q_va = []
    for alpha, qname in ((0.25, "B6_LGBM_Q25"), (0.75, "B7_LGBM_Q75")):
        qp = dict(
            n_estimators=400, learning_rate=0.042, num_leaves=47, min_child_samples=35,
            subsample=0.80, subsample_freq=1, colsample_bytree=0.55, reg_alpha=1.5, reg_lambda=8.0,
            objective="quantile", alpha=alpha, n_jobs=threads, random_state=seed, verbose=-1,
        )
        qm = lgb.LGBMRegressor(**qp)
        qm.fit(X_fit, y_fit, sample_weight=sw_canon_fit,
               eval_set=[(X_cal, y_cal)], categorical_feature=[0],
               callbacks=[lgb.early_stopping(50, verbose=False)])
        q_cal.append(qm.predict(X_cal).astype(np.float32))
        bi = max(100, min(340, int(qm.best_iteration_ * 1.10)))
        qmf = lgb.LGBMRegressor(**{**qp, "n_estimators": bi})
        qmf.fit(X_tr, y_tr, sample_weight=sw_canon_tr, categorical_feature=[0])
        q_models.append((qname, "lgb", qmf))
        iters_used.append(bi)
        if X_va is not None:
            q_va.append(qmf.predict(X_va).astype(np.float32))

    # Multi-start Softmax L1 Convex Simplex Blend across all 6 diverse models (LGBM_ET + LGBM_Huber + XGB + CatBoost + LGBM_Nat + ResMLP)!
    P_cal = np.column_stack(cal_preds)
    w_opt, b_opt = _solve_l1_simplex_blend(P_cal, y_cal)

    # Exact finite-sample disjoint Split-CQR margins on `X_cal`!
    q50_cal = P_cal @ w_opt + b_opt
    q25_c = np.minimum(q_cal[0], q50_cal - 0.12)
    q75_c = np.maximum(q_cal[1], q50_cal + 0.12)
    e_cqr = np.maximum(q25_c - y_cal, y_cal - q75_c)
    n_c = len(e_cqr)
    cqr_50 = float(np.quantile(e_cqr, min(0.99, 0.50 * (1.0 + 1.0 / n_c))))
    cqr_80 = float(np.quantile(e_cqr, min(0.99, 0.80 * (1.0 + 1.0 / n_c))))

    # Per-category residual sigma on disjoint `X_cal`
    cat_sigma = np.full(N_CATS + 1, float(np.std(y_cal - q50_cal)), dtype=np.float32)
    cids_cal = np.round(X_cal[:, 0]).astype(int)
    for c in range(N_CATS):
        m_c = (cids_cal == c)
        if m_c.sum() >= 25:
            cat_sigma[c] = max(0.35, float(1.4826 * np.median(np.abs((y_cal - q50_cal)[m_c]))))

    out_va = None
    if X_va is not None:
        P_va = np.column_stack(va_preds)
        q50_va = (P_va @ w_opt + b_opt).astype(np.float32)
        q25_r = np.minimum(q_va[0], q50_va - 0.12)
        q75_r = np.maximum(q_va[1], q50_va + 0.12)
        q25_va = np.minimum(q25_r - cqr_50, q50_va - 0.08).astype(np.float32)
        q75_va = np.maximum(q75_r + cqr_50, q50_va + 0.08).astype(np.float32)
        q10_va = np.minimum(q25_r - cqr_80, q25_va).astype(np.float32)
        q90_va = np.maximum(q75_r + cqr_80, q75_va).astype(np.float32)
        names_6 = [s[0] for s in specs] + ["B5_ResMLP_L1"]
        out_va = {
            "q50": q50_va, "q25": q25_va, "q75": q75_va, "q10": q10_va, "q90": q90_va,
            "nat_q50": va_preds[4],
            "individual": {names_6[i]: va_preds[i] for i in range(6)},
        }

    return {
        "models": models_full + q_models,
        "w_opt": w_opt.astype(np.float32),
        "b_opt": b_opt,
        "cqr_50": cqr_50,
        "cqr_80": cqr_80,
        "cat_sigma": cat_sigma,
        "iters": iters_used,
        "va": out_va,
        "X_tr": X_tr,
        "cal": cal_full,
        "lm": lm_full,
        "te": te_full,
    }


# ---------------------------------------------------------------------------
# 8. Zero-Copy POE2M3 Binary Serialization & Exact Python Verification Runtime
# ---------------------------------------------------------------------------
# Format `POE2M3\0\0` (version 3, little-endian, exact f32, IEEE CRC32 over payload):
#   Header (64 B):
#     0..8   magic = b"POE2M3\0\0"
#     8..10  version = 3 (u16)
#     10..12 n_static = 206 (u16)
#     12..14 n_gbdt = 278 (u16)
#     14..16 n_boosters = 7 (u16)
#     16..20 ref_divine_ex (f32)
#     20..24 hash_seed (u32)
#     24..28 cqr_50 (f32)
#     28..32 cqr_80 (f32)
#     32..36 total_bytes (u32)
#     36..40 crc32_from_40 (u32)
#     40..44 sec_static_off (u32)  -- PoB2 base_db + base_names + per-slot mod_meta + roll LUT
#     44..48 sec_linear_off (u32)  -- FNV-1a sparse linear + blend weights + cat_sigma
#     48..52 sec_te_off (u32)      -- FNV-1a EB TE table
#     52..56 sec_gbdt_off (u32)    -- Unified tree boosters (LightGBM + XGBoost + CatBoost Oblivious!)
#     56..64 reserved (8 B = 0)
#
#   SEC_STATIC:
#     n_bases (u32), sorted by fnv1a_32_salted(base_low, seed):
#       each base entry (56 B): hash(u32), req_lv..req_int(4*f32), ar,ev,es,blk,pdps,aps,crit,spi,rank(9*f32)
#     n_base_names (u32) + blob_len (u32): packed `\0`-delimited base names sorted LONGEST-FIRST (for Magic base matching!)
#     n_mod_meta (u32), sorted by fnv1a_32_salted(f"{slot_g}::{skel}", seed):
#       each entry (12 B): hash(u32), is_p(u8), is_s(u8), pad(u16), max_val(f32)
#     n_roll_q (u32), sorted by fnv1a_32_salted(key, seed) (`cm::{cat}::{skel}` or `gm::{skel}`):
#       each entry (28 B): hash(u32), p10,p25,p50,p75,p90,p95(6*f32)
#     n_roll_ms (u32), sorted by fnv1a_32_salted(skel, seed):
#       each entry (12 B): hash(u32), mean(f32), std(f32)
#
#   SEC_LINEAR:
#     b_huber, b_l1, b_nat, b_ridge (4*f32), blend_w (5*f32), blend_bias (f32), cat_sigma (26*f32)
#     n_tokens (u32), sorted by hash:
#       each entry (24 B): hash(u32), kind(u8), pad(3B), wh(f32), wl(f32), wn(f32), wr(f32)
#
#   SEC_TE:
#     med_g(f32), iqr_g(f32), n_te(u32), sorted by hash:
#       each entry (16 B): hash(u32), v0(f32), v1(f32), v2(f32)
#
#   SEC_GBDT:
#     For each of n_boosters:
#       kind_code (u8): 0=StandardTree (LGBM/XGBoost), 1=ObliviousTree (CatBoost symmetric!)
#       pad (3B), init_score (f32), n_trees (u32), arg1 (u32), arg2 (u32), arg3 (u32)
#       If kind_code == 0 (StandardTree):
#         arg1=n_splits, arg2=n_leaves, arg3=n_bitmasks
#         meta[n_trees]: (split_off u32, leaf_off u32, n_splits u16, n_leaves u16)
#         splits[n_splits]: (feat u16, flags u8, cat_words u8, thr_or_off u32, lref i32, rref i32)
#         leaves[n_leaves]: f32
#         bitmasks[n_bitmasks]: u32
#       If kind_code == 1 (ObliviousTree):
#         arg1=depth (e.g. 7), arg2=scale_u32_bits (f32), arg3=total_leaves (n_trees * 2^depth)
#         splits[n_trees * depth]: (feat u16, pad u16, thr f32) [8 B per split! depth 7 = 56 B/tree!]
#         leaves[n_trees * 2^depth]: f32 [128 leaves = 512 B/tree -> 568 B/tree total!]

def _find_collision_free_seed(all_strings: Sequence[str]) -> int:
    uniq = sorted(set(all_strings))
    for seed in range(1, 2000):
        seen = set()
        ok = True
        for s in uniq:
            h = fnv1a_32_salted(s, seed)
            if h in seen:
                ok = False
                break
            seen.add(h)
        if ok:
            return seed
    raise RuntimeError("Could not find collision-free FNV-1a seed!")


def _pack_lgb_booster(model: lgb.LGBMRegressor) -> bytes:
    dump = model.booster_.dump_model()
    trees = dump["tree_info"]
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
                thr_u32 = struct.unpack("<I", struct.pack("<f", float(node["threshold"])))[0]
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


def _pack_xgb_booster(model: xgb.XGBRegressor) -> bytes:
    """Packs XGBoost JSON dump directly into the EXACT SAME StandardTree format (`kind_code=0`)!
    Note: XGBoost uses strict `< threshold`, whereas StandardTree uses `<= threshold` -> set flag bit 2 (`flags |= 4`) for `<`!"""
    booster = model.get_booster()
    cfg = json.loads(booster.save_config())
    base_score_str = cfg["learner"]["learner_model_param"]["base_score"]
    # Handle "[5.123]" or "5.123"
    m_bs = re.search(r"[-+]?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?", str(base_score_str))
    init_score = float(m_bs.group(0)) if m_bs else 0.0

    # Save model to JSON in memory via temporary file in LAB_DIR
    tmp_xgb = LAB_DIR / "_tmp_xgb_dump.json"
    booster.save_model(str(tmp_xgb))
    j = json.loads(tmp_xgb.read_text())
    tmp_xgb.unlink(missing_ok=True)

    trees = j["learner"]["gradient_booster"]["model"]["trees"]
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
            flags = 4 | (dl << 1)  # bit 2 = strict `<` (exact XGBoost semantics!)
            thr_u32 = struct.unpack("<I", struct.pack("<f", float(scond[nid])))[0]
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


def _pack_catboost_oblivious(model: CatBoostRegressor) -> bytes:
    """Packs CatBoost Symmetric/Oblivious Trees into ultra-compact `kind_code=1` (~568 B/tree!).
    In CatBoost JSON, each tree has `splits` (len = depth, bottom-to-top bit order: bit 0 = splits[0]!),
    `leaf_values` (len = 2^depth), and global `scale_and_bias = [scale, [bias]]`."""
    tmp_cb = LAB_DIR / "_tmp_cb_dump.json"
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
            # Pad shallower tree cleanly by duplicating dummy splits if ever needed
            cur_d = len(sps)
            if cur_d == 0:
                bias += scale * float(lvs[0])
                continue
            while len(sps) < depth:
                sps = sps + [{"float_feature_index": 0, "border": 1e30}]
                lvs = lvs + lvs
        valid_trees += 1
        for sp in sps:
            feat = int(sp["float_feature_index"])
            border = float(sp["border"])
            splits_b.extend(struct.pack("<HHf", feat, 0, border))
        for lv in lvs:
            leaves_b.extend(struct.pack("<f", float(lv)))

    scale_u32 = struct.unpack("<I", struct.pack("<f", scale))[0]
    hdr = struct.pack("<B3xfIIII", 1, bias, valid_trees, depth, scale_u32, valid_trees * (1 << depth))
    return bytes(hdr + splits_b + leaves_b)


def _pack_resmlp_booster(pack: Dict[str, Any]) -> bytes:
    """Packs Residual Tabular MLP into `kind_code=2` (`~330 KB`, exact f32 row-major!).
    Header (24 B): kind=2(u8), pad(3B), init_score=0.0(f32), d_in(u32), h1(u32), h2(u32), skip_col(u32).
    Payload (exact sequential f32 arrays):
      mu[d_in], inv_sd[d_in],
      w1[h1*d_in], b1[h1], ln1_w[h1], ln1_b[h1],
      w2[h2*h1], b2[h2], ln2_w[h2], ln2_b[h2],
      w3[h2], b3[1]
    """
    mu = pack["mu"]; inv_sd = pack["inv_sd"]; sd = pack["sd"]
    d_in = int(len(mu)); h1 = int(sd["fc1.bias"].shape[0]); h2 = int(sd["fc2.bias"].shape[0])
    hdr = struct.pack("<B3xfIIII", 2, 0.0, d_in, h1, h2, int(pack["skip_col"]))
    buf = bytearray(hdr)
    for arr in (
        mu, inv_sd,
        sd["fc1.weight"].reshape(-1), sd["fc1.bias"], sd["ln1.weight"], sd["ln1.bias"],
        sd["fc2.weight"].reshape(-1), sd["fc2.bias"], sd["ln2.weight"], sd["ln2.bias"],
        sd["fc3.weight"].reshape(-1), sd["fc3.bias"],
    ):
        buf.extend(np.ascontiguousarray(arr, dtype="<f4").tobytes())
    return bytes(buf)


def export_poe2m3_binary(
    out_path: Path,
    ref_divine_ex: float,
    base_db: Dict[str, Dict[str, float]],
    sorted_base_names: List[str],
    mod_meta: Dict[Tuple[str, str], Tuple[int, int, float]],
    cal: RollCalibratorV3,
    lm: SparseLinearV3Prod,
    te: EmpiricalBayesTEV3,
    ens: Dict[str, Any],
) -> Dict[str, Any]:
    # Collect ALL strings hashed in all tables -> guarantee ZERO 32-bit FNV-1a collisions!
    all_keys = list(base_db.keys())
    all_keys.extend(f"{sg}::{sk}" for sg, sk in mod_meta.keys())
    all_keys.extend(f"cm::{c}::{sk}" for c, sk in cal.cat_q.keys())
    all_keys.extend(f"gm::{sk}" for sk in cal.glob_q.keys())
    all_keys.extend(cal.glob_ms.keys())
    all_keys.extend(lm.vocab.keys())
    for tbl in te.tables.values():
        all_keys.extend(tbl.keys())
    seed = _find_collision_free_seed(all_keys)

    # --- SEC_STATIC ---
    sec_static = bytearray()
    base_rows = sorted((fnv1a_32_salted(k, seed), v) for k, v in base_db.items())
    sec_static.extend(struct.pack("<I", len(base_rows)))
    for h, v in base_rows:
        sec_static.extend(struct.pack(
            "<I13f", h,
            v["req_level"], v["req_str"], v["req_dex"], v["req_int"],
            v["base_ar"], v["base_ev"], v["base_es"], v["base_block"],
            v["base_pdps"], v["base_aps"], v["base_crit"], v["base_spirit"], v["base_rank"],
        ))
    # Packed longest-first NUL-delimited base names for exact Magic/Normal base resolution in Rust!
    bnames_blob = b"\0".join(bn.encode("utf-8") for bn in sorted_base_names)
    sec_static.extend(struct.pack("<II", len(sorted_base_names), len(bnames_blob)))
    sec_static.extend(bnames_blob)
    while len(sec_static) % 4 != 0:
        sec_static.append(0)

    mm_rows = sorted((fnv1a_32_salted(f"{sg}::{sk}", seed), ip, is_, mv) for (sg, sk), (ip, is_, mv) in mod_meta.items())
    sec_static.extend(struct.pack("<I", len(mm_rows)))
    for h, ip, is_, mv in mm_rows:
        sec_static.extend(struct.pack("<IBBHf", h, ip, is_, 0, mv))

    rq_rows = []
    for (c, sk), qv in cal.cat_q.items():
        rq_rows.append((fnv1a_32_salted(f"cm::{c}::{sk}", seed), qv))
    for sk, qv in cal.glob_q.items():
        rq_rows.append((fnv1a_32_salted(f"gm::{sk}", seed), qv))
    rq_rows.sort(key=lambda x: x[0])
    sec_static.extend(struct.pack("<I", len(rq_rows)))
    for h, qv in rq_rows:
        sec_static.extend(struct.pack("<I6f", h, *[float(x) for x in qv]))

    ms_rows = sorted((fnv1a_32_salted(sk, seed), m, s) for sk, (m, s) in cal.glob_ms.items())
    sec_static.extend(struct.pack("<I", len(ms_rows)))
    for h, m, s in ms_rows:
        sec_static.extend(struct.pack("<Iff", h, m, s))

    # --- SEC_LINEAR ---
    sec_lin = bytearray()
    sec_lin.extend(struct.pack("<4f", lm.b_huber, lm.b_l1, lm.b_nat, lm.b_ridge))
    sec_lin.extend(struct.pack("<6ff", *[float(w) for w in ens["w_opt"]], float(ens["b_opt"])))
    sec_lin.extend(struct.pack(f"<{N_CATS+1}f", *[float(s) for s in ens["cat_sigma"]]))
    tok_rows = sorted(
        (fnv1a_32_salted(k, seed), kd, float(lm.w_huber[ci]), float(lm.w_l1[ci]), float(lm.w_nat[ci]), float(lm.w_ridge[ci]))
        for k, (ci, kd) in lm.vocab.items()
    )
    sec_lin.extend(struct.pack("<I", len(tok_rows)))
    for h, kd, wh, wl, wn, wr in tok_rows:
        sec_lin.extend(struct.pack("<IB3x4f", h, kd, wh, wl, wn, wr))

    # --- SEC_TE ---
    sec_te = bytearray()
    te_rows = []
    for tbl in te.tables.values():
        for k, (v0, v1, v2) in tbl.items():
            te_rows.append((fnv1a_32_salted(k, seed), v0, v1, v2))
    te_rows.sort(key=lambda x: x[0])
    sec_te.extend(struct.pack("<ffI", te.med_g, te.iqr_g, len(te_rows)))
    for h, v0, v1, v2 in te_rows:
        sec_te.extend(struct.pack("<I3f", h, v0, v1, v2))

    # --- SEC_GBDT ---
    sec_gbdt = bytearray()
    booster_sizes = []
    for name, kind, mdl in ens["models"]:
        if kind == "lgb":
            bb = _pack_lgb_booster(mdl)
        elif kind == "xgb":
            bb = _pack_xgb_booster(mdl)
        elif kind == "cb":
            bb = _pack_catboost_oblivious(mdl)
        elif kind == "mlp":
            bb = _pack_resmlp_booster(mdl)
        else:
            raise ValueError(kind)
        booster_sizes.append((name, len(bb)))
        sec_gbdt.extend(bb)

    sec_static_off = 64
    sec_lin_off = sec_static_off + len(sec_static)
    sec_te_off = sec_lin_off + len(sec_lin)
    sec_gbdt_off = sec_te_off + len(sec_te)
    total_bytes = sec_gbdt_off + len(sec_gbdt)

    tail_from_40 = struct.pack("<IIIIQ", sec_static_off, sec_lin_off, sec_te_off, sec_gbdt_off, 0) + sec_static + sec_lin + sec_te + sec_gbdt
    crc = zlib.crc32(tail_from_40) & 0xFFFFFFFF
    hdr = struct.pack(
        "<8sHHHHfIffII",
        b"POE2M3\0\0", 3, N_STATIC_V3, N_GBDT_V3, len(ens["models"]),
        float(ref_divine_ex), seed, float(ens["cqr_50"]), float(ens["cqr_80"]),
        total_bytes, crc,
    )
    blob = bytes(hdr) + bytes(tail_from_40)
    assert len(blob) == total_bytes
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(blob)
    sha = hashlib.sha256(blob).hexdigest()[:16]
    return {
        "path": str(out_path), "total_bytes": total_bytes, "sha256_16": sha, "hash_seed": seed,
        "sec_static": len(sec_static), "sec_linear": len(sec_lin), "sec_te": len(sec_te), "sec_gbdt": len(sec_gbdt),
        "n_bases": len(base_rows), "n_mod_meta": len(mm_rows), "n_roll_q": len(rq_rows),
        "n_tokens": len(tok_rows), "n_te": len(te_rows), "boosters": booster_sizes,
    }


class Poe2M3Runtime:
    """Exact bit-for-bit Python decoder of `POE2M3` binary (mirrors Rust `model_v3.rs`!)."""

    def __init__(self, blob: bytes):
        assert len(blob) >= 64 and blob[:8] == b"POE2M3\0\0"
        ver, n_st, n_gb, n_bo, ref_div, seed, cqr50, cqr80, tot_b, crc = struct.unpack_from("<HHHHfIffII", blob, 8)
        assert ver == 3 and n_st == N_STATIC_V3 and n_gb == N_GBDT_V3 and tot_b == len(blob)
        assert (zlib.crc32(blob[40:]) & 0xFFFFFFFF) == crc
        s_off, l_off, t_off, g_off, _ = struct.unpack_from("<IIIIQ", blob, 40)
        self.ref_divine_ex = ref_div; self.seed = seed; self.cqr_50 = cqr50; self.cqr_80 = cqr80

        # Decode SEC_STATIC
        off = s_off
        (nb,) = struct.unpack_from("<I", blob, off); off += 4
        self.base_map = {}
        for _ in range(nb):
            vals = struct.unpack_from("<I13f", blob, off); off += 56
            self.base_map[vals[0]] = vals[1:]
        nbn, bnl = struct.unpack_from("<II", blob, off); off += 8
        self.sorted_base_names = blob[off:off + bnl].decode("utf-8").split("\0") if bnl > 0 else []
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
        bw = struct.unpack_from("<6ff", blob, off); off += 28
        self.blend_w = list(bw[:6]); self.blend_bias = bw[6]
        self.cat_sigma = list(struct.unpack_from(f"<{N_CATS+1}f", blob, off)); off += 4 * (N_CATS + 1)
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
        assert off == g_off

        # Decode SEC_GBDT
        self.boosters = []
        for _ in range(n_bo):
            kind, init_s, nt, a1, a2, a3 = struct.unpack_from("<B3xfIIII", blob, off); off += 24
            if kind == 0:
                meta = [struct.unpack_from("<IIHH", blob, off + 12 * i) for i in range(nt)]
                off += 12 * nt
                splits = []
                for i in range(a1):
                    ft, fl, cw, tu, lr, rr = struct.unpack_from("<HBBIii", blob, off + 16 * i)
                    tf = struct.unpack("<f", struct.pack("<I", tu))[0]
                    splits.append((ft, fl, cw, tu, tf, lr, rr))
                off += 16 * a1
                leaves = list(struct.unpack_from(f"<{a2}f", blob, off)); off += 4 * a2
                bms = list(struct.unpack_from(f"<{a3}I", blob, off)); off += 4 * a3
                self.boosters.append((0, init_s, meta, splits, leaves, bms))
            elif kind == 1:
                depth = a1
                scale = struct.unpack("<f", struct.pack("<I", a2))[0]
                n_sp = nt * depth
                splits = [struct.unpack_from("<HHf", blob, off + 8 * i) for i in range(n_sp)]
                off += 8 * n_sp
                leaves = list(struct.unpack_from(f"<{a3}f", blob, off)); off += 4 * a3
                self.boosters.append((1, init_s, nt, depth, scale, splits, leaves))
            else:
                d_in, h1, h2, skip_col = nt, a1, a2, a3
                def _rf(n):
                    nonlocal off
                    arr = np.frombuffer(blob, dtype="<f4", count=n, offset=off).copy()
                    off += 4 * n
                    return arr
                mu = _rf(d_in); inv_sd = _rf(d_in)
                w1 = _rf(h1 * d_in).reshape(h1, d_in); b1 = _rf(h1); ln1w = _rf(h1); ln1b = _rf(h1)
                w2 = _rf(h2 * h1).reshape(h2, h1); b2 = _rf(h2); ln2w = _rf(h2); ln2b = _rf(h2)
                w3 = _rf(h2); b3 = float(_rf(1)[0])
                self.boosters.append((2, d_in, h1, h2, skip_col, mu, inv_sd, w1, b1, ln1w, ln1b, w2, b2, ln2w, ln2b, w3, b3))
        assert off == tot_b

    def eval_booster(self, b_idx: int, x: np.ndarray) -> float:
        bo = self.boosters[b_idx]
        if bo[0] == 0:
            _, init_s, meta, splits, leaves, bms = bo
            acc = init_s
            for so, lo, ns, _ in meta:
                if ns == 0:
                    acc += leaves[lo]; continue
                cur = 0
                while cur >= 0:
                    ft, fl, cw, tu, tf, lr, rr = splits[so + cur]
                    v = float(x[ft])
                    if fl & 1:
                        iv = int(round(v)) if math.isfinite(v) else -1
                        go_l = (iv >= 0 and (iv // 32) < cw and bool((bms[tu + (iv // 32)] >> (iv % 32)) & 1))
                        cur = lr if go_l else rr
                    else:
                        if not math.isfinite(v):
                            cur = lr if (fl & 2) else rr
                        elif fl & 4:  # XGBoost strict `<`
                            cur = lr if (v < tf) else rr
                        else:         # LightGBM `<=`
                            cur = lr if (v <= tf) else rr
                acc += leaves[lo + (-(cur + 1))]
            return acc
        elif bo[0] == 1:
            _, bias, nt, depth, scale, splits, leaves = bo
            acc = 0.0
            stride = 1 << depth
            for t in range(nt):
                idx = 0
                sb = t * depth
                for d in range(depth):
                    ft, _, border = splits[sb + d]
                    if float(x[ft]) > border:
                        idx |= (1 << d)
                acc += leaves[t * stride + idx]
            return bias + scale * acc
        else:
            _, d_in, h1, h2, skip_col, mu, inv_sd, w1, b1, ln1w, ln1b, w2, b2, ln2w, ln2b, w3, b3 = bo
            xf = np.nan_to_num(x[:d_in], nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)
            xs = np.clip((xf - mu) * inv_sd, -8.0, 8.0)
            z1 = w1 @ xs + b1
            m1 = float(np.mean(z1)); v1 = float(np.mean((z1 - m1) ** 2))
            z1 = ((z1 - m1) / math.sqrt(v1 + 1e-5)) * ln1w + ln1b
            h_1 = z1 / (1.0 + np.exp(-np.clip(z1, -30.0, 30.0)))
            z2 = w2 @ h_1 + b2
            m2 = float(np.mean(z2)); v2 = float(np.mean((z2 - m2) ** 2))
            z2 = ((z2 - m2) / math.sqrt(v2 + 1e-5)) * ln2w + ln2b
            h_2 = z2 / (1.0 + np.exp(-np.clip(z2, -30.0, 30.0)))
            sk = float(x[skip_col]) if math.isfinite(float(x[skip_col])) else 3.0
            return sk + float(np.dot(w3, h_2)) + b3

    def predict_from_x(self, x: np.ndarray) -> Dict[str, float]:
        ps = [self.eval_booster(i, x) for i in range(6)]
        q50 = sum(self.blend_w[i] * ps[i] for i in range(6)) + self.blend_bias
        q25_r = min(self.eval_booster(6, x), q50 - 0.12)
        q75_r = max(self.eval_booster(7, x), q50 + 0.12)
        q25 = min(q25_r - self.cqr_50, q50 - 0.08)
        q75 = max(q75_r + self.cqr_50, q50 + 0.08)
        q10 = min(q25_r - self.cqr_80, q25)
        q90 = max(q75_r + self.cqr_80, q75)
        return {"q50": q50, "q25": q25, "q75": q75, "q10": q10, "q90": q90, "nat_q50": ps[4]}


# ---------------------------------------------------------------------------
# 9. Evaluation Helpers & Realistic Synthetic Clipboard Renderer (incl. Magic/Catalyst/Multiline!)
# ---------------------------------------------------------------------------

def render_realistic_clipboard_v3(it: Dict[str, Any], base_db: Dict[str, Dict[str, float]], idx_seed: int = 0) -> str:
    """Renders realistic PoE 2 Ctrl+C clipboard text including:
    - Magic affixed titles (`Cruel <Base> of the Lynx`) & Normal `Superior <Base>` (exercises P0-2!)
    - Catalyst Quality (`Quality (<Type> Modifiers): +20%`), Time-Lost `Radius: Large`
    - `Forgemarked` status line & `(fractured)` / `(desecrated)` / `(rune)` / `(enchant)` tags!"""
    it_mod = dict(it)
    rar = str(it.get("rarity") or "Rare").strip().lower()
    base = str(it.get("base_type") or "").strip()
    if rar == "magic" and base and (idx_seed % 2 == 0):
        it_mod["base_type"] = f"Cruel {base} of the Lynx"
    elif rar == "normal" and base and (int(it.get("quality") or 0) > 0) and not base.lower().startswith("superior "):
        it_mod["base_type"] = f"Superior {base}"

    s = pc.render_synthetic_clipboard(
        it_mod,
        {k: (int(v["req_level"]), int(v["req_str"]), int(v["req_dex"]), int(v["req_int"])) for k, v in base_db.items()},
    )
    raw_exp = it.get("explicit_mods") or it.get("explicitMods") or []
    fm_descs = {
        clean_mod_multiline(str(e.get("description") or e.get("text") or "")).lower()
        for e in raw_exp
        if isinstance(e, dict) and (e.get("flags") or {}).get("forgemarked")
    }
    if fm_descs:
        new_lines = []
        for ln in s.splitlines():
            if ln.endswith(" (fractured)"):
                core = clean_mod_multiline(ln[:-12]).lower()
                if core in fm_descs:
                    ln = ln[:-12] + " (forgemarked)"
            new_lines.append(ln)
        s = "\n".join(new_lines)
    is_fm = bool(it.get("is_forgemarked") or it.get("forgemarked")) or bool(fm_descs)
    if is_fm and "Forgemarked" not in s:
        s = s.rstrip() + "\n--------\nForgemarked\n"
    if it.get("desecrated") and "(desecrated)" not in s.lower() and "\nDesecrated" not in s:
        s = s.rstrip() + "\n--------\nDesecrated\n"
    return s


def eval_slice_metrics(name: str, y: np.ndarray, q50: np.ndarray, items: List[Dict[str, Any]], ref_div: float,
                       q25: Optional[np.ndarray] = None, q75: Optional[np.ndarray] = None,
                       q10: Optional[np.ndarray] = None, q90: Optional[np.ndarray] = None) -> Dict[str, Any]:
    ae = np.abs(q50 - y)
    nat_m = np.array([it.get("stratum_type") == "pure_unfiltered_natural" for it in items])
    rare_m = np.array([(it.get("rarity") or "Rare").lower() == "rare" for it in items])
    magic_m = np.array([(it.get("rarity") or "").lower() == "magic" for it in items])
    norm_m = np.array([(it.get("rarity") or "").lower() == "normal" for it in items])
    clean_m = np.array([
        bool(it.get("is_instant", True))
        and (it.get("age_hours") is None or float(it["age_hours"]) <= 72.0)
        and not (float(it["price_ex"]) >= 20.0 * ref_div and int(it.get("ilvl") or 0) < 65)
        for it in items
    ])
    res = {
        "n": int(len(y)),
        "mae": round(float(np.mean(ae)), 4),
        "med_ae": round(float(np.median(ae)), 4),
        "w2x_pct": round(float(np.mean(ae <= math.log(2.0)) * 100.0), 2),
        "bias": round(float(np.mean(q50 - y)), 4),
        "nat_mae": round(float(np.mean(ae[nat_m])), 4) if np.any(nat_m) else None,
        "rare_mae": round(float(np.mean(ae[rare_m])), 4) if np.any(rare_m) else None,
        "magic_mae": round(float(np.mean(ae[magic_m])), 4) if np.any(magic_m) else None,
        "norm_mae": round(float(np.mean(ae[norm_m])), 4) if np.any(norm_m) else None,
        "clean_mae": round(float(np.mean(ae[clean_m])), 4) if np.any(clean_m) else None,
    }
    if q25 is not None and q75 is not None:
        res["cov50_pct"] = round(float(np.mean((y >= q25) & (y <= q75)) * 100.0), 2)
    if q10 is not None and q90 is not None:
        res["cov80_pct"] = round(float(np.mean((y >= q10) & (y <= q90)) * 100.0), 2)
    cstr = f" | Cov50={res.get('cov50_pct', 0):.1f}% Cov80={res.get('cov80_pct', 0):.1f}%" if "cov50_pct" in res else ""
    print(
        f"  {name:30s} | MAE={res['mae']:.4f} | MedAE={res['med_ae']:.4f} | W2x={res['w2x_pct']:4.1f}% | "
        f"Nat={res['nat_mae'] or 0:.4f} | Rare={res['rare_mae'] or 0:.4f} | Magic={res['magic_mae'] or 0:.4f} | "
        f"Norm={res['norm_mae'] or 0:.4f} | Clean={res['clean_mae'] or 0:.4f} | Bias={res['bias']:+.3f}{cstr}",
        flush=True,
    )
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--folds", type=int, default=5, help="1=fast Fold 0 check, 5=full 5-fold CV + production export")
    ap.add_argument("--threads", type=int, default=16)
    ap.add_argument("--clean-mode", choices=("none", "soft"), default="none", help="Train-only soft outlier/seller cleaning")
    ap.add_argument("--export", action="store_true", help="Run Astra +4.0 gate, full production fit, POE2M3 export, sealed eval, 266 live-comp eval & 500-item parity dump")
    ap.add_argument("--export-only", action="store_true", help="Skip CV loop and run Astra +4.0 gate + full production fit + POE2M3 export + sealed/live-comp/parity")
    args = ap.parse_args()

    t_all = time.time()
    use_gpu = False
    try:
        import torch
        use_gpu = torch.cuda.is_available()
    except Exception:
        pass
    print(f"=== Production PoE 2 Wave-7 v3 (POE2M3) | folds={args.folds} | clean={args.clean_mode} | export={args.export} | GPU={use_gpu} ===", flush=True)

    base_db = load_pob2_full_base_db()
    sorted_base_names = sorted(base_db.keys(), key=lambda s: (-len(s), s))
    mod_meta = load_pob2_mod_affix_meta_per_slot()
    n_sp = sum(1 for v in base_db.values() if v["base_spirit"] > 0)
    print(f"Loaded FIXED PoB2 DB: {len(base_db)} bases ({n_sp} with spirit!), {len(mod_meta)} per-slot mod affix defs.", flush=True)

    dev = json.loads((DATA_DIR / "market_benchmark_wave7_dev_merged.json").read_text())
    canon_items = dev["items"]
    ref_div = float(dev.get("ref_divine_ex") or dev.get("divine_ex_rate") or 314.8)
    n_canon = len(canon_items)
    extra_items = json.loads((DATA_DIR / "wave7_extra_clean_train_only.json").read_text())["items"]
    all_items = canon_items + extra_items

    t0 = time.time()
    records = [extract_item_v3_full(it, base_db, sorted_base_names, mod_meta) for it in all_items]
    y_all = np.array([math.log(max(0.05, float(it["price_ex"]))) for it in all_items], dtype=np.float32)
    sellers_all = [str(it.get("acct") or it.get("seller_hash") or "").strip().lower()[:12] for it in all_items]
    is_nat_all = np.array([1.0 if str(it.get("stratum_type") or "") in ("pure_unfiltered_natural", "ilvl_stratified_natural") else 0.0 for it in all_items], dtype=np.float32)
    is_extra_all = np.array([0.0 if i < n_canon else 1.0 for i in range(len(all_items))], dtype=np.float32)
    print(f"Extracted {len(records)} items x {N_STATIC_V3} static feats in {time.time()-t0:.1f}s | "
          f"exc_sock={(np.array([r['dense_static'][143] for r in records[:n_canon]])>0.5).sum()} | "
          f"catalyst={(np.array([r['dense_static'][148] for r in records[:n_canon]])>0.5).sum()} | "
          f"bonded={(np.array([r['dense_static'][169] for r in records[:n_canon]])>0.5).sum()} | "
          f"jrad={(np.array([r['dense_static'][160] for r in records[:n_canon]])>0.5).sum()} | "
          f"forgemarked={(np.array([r['dense_static'][206] for r in records[:n_canon]])>0.5).sum()} | "
          f"multi_frac={(np.array([r['dense_static'][208] for r in records[:n_canon]])>0.5).sum()}", flush=True)

    canon_folds = assign_seller_folds(sellers_all[:n_canon], n_folds=5, seed=42)

    oof_q50 = np.zeros(n_canon, dtype=np.float32)
    oof_q25 = np.zeros(n_canon, dtype=np.float32)
    oof_q75 = np.zeros(n_canon, dtype=np.float32)
    oof_q10 = np.zeros(n_canon, dtype=np.float32)
    oof_q90 = np.zeros(n_canon, dtype=np.float32)
    oof_nat = np.zeros(n_canon, dtype=np.float32)
    oof_mask = np.zeros(n_canon, dtype=bool)
    oof_indiv: Dict[str, np.ndarray] = {}
    fold_logs = []

    report: Dict[str, Any] = {
        "n_canon": n_canon, "n_extra": len(extra_items), "folds": args.folds,
    }
    if not args.export_only:
        for f in range(args.folds):
            tf = time.time()
            va_idx = np.where(canon_folds == f)[0]
            va_sellers = {sellers_all[i] for i in va_idx if sellers_all[i]}
            tr_canon = np.where(canon_folds != f)[0]
            tr_extra = np.array([n_canon + j for j in range(len(extra_items)) if sellers_all[n_canon + j] not in va_sellers], dtype=np.int64)
            tr_idx = np.concatenate([tr_canon, tr_extra])
            assert len(va_sellers & {sellers_all[i] for i in tr_idx if sellers_all[i]}) == 0

            ens = fit_v3_ensemble_disjoint(
                records, y_all, sellers_all, is_nat_all, is_extra_all,
                tr_idx, va_idx, ref_div=ref_div, clean_mode=args.clean_mode,
                threads=args.threads, seed=42 + f * 17, use_gpu=use_gpu,
            )
            va = ens["va"]
            oof_q50[va_idx] = va["q50"]; oof_q25[va_idx] = va["q25"]; oof_q75[va_idx] = va["q75"]
            oof_q10[va_idx] = va["q10"]; oof_q90[va_idx] = va["q90"]; oof_nat[va_idx] = va["nat_q50"]
            oof_mask[va_idx] = True
            for k, v in va["individual"].items():
                if k not in oof_indiv: oof_indiv[k] = np.zeros(n_canon, dtype=np.float32)
                oof_indiv[k][va_idx] = v

            va_items = [all_items[int(i)] for i in va_idx]
            print(f"\n--- FOLD {f} ({time.time()-tf:.1f}s) | iters={ens['iters']} | w={[round(float(x),3) for x in ens['w_opt']]} b={ens['b_opt']:+.3f} cqr=({ens['cqr_50']:+.3f},{ens['cqr_80']:+.3f}) ---", flush=True)
            for k, v in va["individual"].items():
                eval_slice_metrics(k, y_all[va_idx], v, va_items, ref_div)
            fm = eval_slice_metrics("v3_ENSEMBLE_Q50", y_all[va_idx], va["q50"], va_items, ref_div, va["q25"], va["q75"], va["q10"], va["q90"])
            fold_logs.append(fm)

        ev_i = np.where(oof_mask)[0]
        ev_items = [all_items[int(i)] for i in ev_i]
        print(f"\n================ AGGREGATE OOF ({args.folds} fold(s), N={len(ev_i)}, 0% SELLER OVERLAP) ================", flush=True)
        for k, arr in oof_indiv.items():
            eval_slice_metrics(k, y_all[ev_i], arr[ev_i], ev_items, ref_div)
        agg_raw = eval_slice_metrics("v3_POE2M3_RAW_HEAD", y_all[ev_i], oof_q50[ev_i], ev_items, ref_div, oof_q25[ev_i], oof_q75[ev_i], oof_q10[ev_i], oof_q90[ev_i])
        agg_nat = eval_slice_metrics("v3_POE2M3_NAT_HEAD", y_all[ev_i], oof_nat[ev_i], ev_items, ref_div)

        by_cat = defaultdict(list)
        for i in ev_i:
            by_cat[all_items[int(i)]["category"]].append(abs(float(oof_q50[i] - y_all[i])))
        cat_maes = {c: round(float(np.mean(vs)), 4) for c, vs in sorted(by_cat.items(), key=lambda kv: -np.mean(kv[1]))}
        print("\n--- Per-Category OOF MAE (v3 POE2M3) ---")
        for c, m in cat_maes.items():
            print(f"  {c:20s} (n={len(by_cat[c]):4d}): {m:.4f}")

        slices = {}
        for sname, pred_fn in [
            ("pure_unfiltered_natural", lambda it: it.get("stratum_type") == "pure_unfiltered_natural"),
            ("all_natural", lambda it: it.get("stratum_type") in ("pure_unfiltered_natural", "ilvl_stratified_natural")),
            ("magic_bases", lambda it: (it.get("rarity") or "").lower() == "magic"),
            ("normal_bases", lambda it: (it.get("rarity") or "").lower() == "normal"),
            ("rare_items", lambda it: (it.get("rarity") or "Rare").lower() == "rare"),
            ("sanctified", lambda it: bool(it.get("sanctified"))),
            ("double_corrupted", lambda it: bool(it.get("double_corrupted"))),
            ("fractured", lambda it: bool(it.get("fractured")) or bool(it.get("fractured_mods"))),
            ("desecrated", lambda it: bool(it.get("desecrated")) or bool(it.get("desecrated_mods"))),
            ("catalyst_accessories", lambda it: any(_RE_CATALYST_QUAL.match(pc.strip_poe2_brackets(str(p.get("name") or "")).strip()) for p in (it.get("properties") or []) if isinstance(p, dict))),
            ("ilvl_ge84", lambda it: int(it.get("ilvl") or 0) >= 84),
            ("ilvl_lt75", lambda it: int(it.get("ilvl") or 0) < 75),
        ]:
            m = np.array([pred_fn(all_items[int(i)]) for i in ev_i])
            if m.sum() >= 10:
                ae_s = np.abs(oof_q50[ev_i][m] - y_all[ev_i][m])
                slices[sname] = {"n": int(m.sum()), "mae": round(float(ae_s.mean()), 4), "med_ae": round(float(np.median(ae_s)), 4), "w2x_pct": round(float((ae_s <= math.log(2)).mean() * 100), 1)}
                print(f"  slice {sname:24s} (n={m.sum():5d}): MAE={ae_s.mean():.4f} | MedAE={np.median(ae_s):.4f} | W2x={(ae_s<=math.log(2)).mean()*100:.1f}%")

        report.update({"agg_raw": agg_raw, "agg_nat": agg_nat, "cat_maes": cat_maes, "slices": slices})

    if not (args.export or args.export_only):
        (LAB_DIR / f"v3_prod_f{args.folds}_report.json").write_text(json.dumps(report, indent=2))
        print(f"\nDone (--export not set) in {time.time()-t_all:.1f}s")
        return

    # --- ASTRA +4.0 HELD-FOLD LABEL PERTURBATION ZERO-LEAKAGE PROOF (bit-exact deterministic CPU!) ---
    print("\n=== [Astra +4.0 Perturbation Gate] Verifying 0.000000 leakage ===", flush=True)
    va0 = np.where(canon_folds == 0)[0]
    va0_sel = {sellers_all[i] for i in va0 if sellers_all[i]}
    tr0 = np.concatenate([np.where(canon_folds != 0)[0], np.array([n_canon + j for j in range(len(extra_items)) if sellers_all[n_canon + j] not in va0_sel], dtype=np.int64)])
    y_pert = y_all.copy()
    y_pert[va0] += 4.0
    Xtr_a, Xva_a, inf_a, _, _, _ = build_aligned_oof_matrices(records, y_all, sellers_all, is_nat_all, is_extra_all, tr0, va0, seed=42, force_cpu_det=True)
    Xtr_b, Xva_b, inf_b, _, _, _ = build_aligned_oof_matrices(records, y_pert, sellers_all, is_nat_all, is_extra_all, tr0, va0, seed=42, force_cpu_det=True)
    feat_diff = float(max(np.max(np.abs(Xtr_a - Xtr_b)), np.max(np.abs(Xva_a - Xva_b))))
    assert feat_diff == 0.0, f"LEAK DETECTED: feat_diff={feat_diff}"
    print(f"  Astra +4.0 Perturbation Gate: max_abs_diff = {feat_diff:.2e} -> PASS!", flush=True)
    report["astra_perturbation_diff"] = feat_diff

    # --- FULL PRODUCTION FIT (All 51,261 clean items, 0% overlap with sealed & 266 live-comp targets!) ---
    print("\n=== [Production Fit] Fitting Full Wave-7 v3 Model (N=51,261) & Exporting POE2M3 Binary ===", flush=True)
    all_idx = np.arange(len(all_items), dtype=np.int64)
    ens_full = fit_v3_ensemble_disjoint(
        records, y_all, sellers_all, is_nat_all, is_extra_all,
        all_idx, None, ref_div=ref_div, clean_mode=args.clean_mode,
        threads=args.threads, seed=42, use_gpu=use_gpu,
    )
    X_full = ens_full["X_tr"]; cal_full = ens_full["cal"]; lm_full = ens_full["lm"]; te_full = ens_full["te"]
    bin_path = REPO_DIR / "assets/pricing/price_model_v3.bin"
    exp_info = export_poe2m3_binary(bin_path, ref_div, base_db, sorted_base_names, mod_meta, cal_full, lm_full, te_full, ens_full)
    print(f"  Wrote {bin_path} ({exp_info['total_bytes']:,} B = {exp_info['total_bytes']/1048576:.2f} MB, SHA256={exp_info['sha256_16']})", flush=True)
    print(f"  Sections: static={exp_info['sec_static']:,}B linear={exp_info['sec_linear']:,}B te={exp_info['sec_te']:,}B gbdt={exp_info['sec_gbdt']:,}B", flush=True)
    print(f"  Boosters: {exp_info['boosters']}", flush=True)
    assert exp_info["total_bytes"] < 10 * 1024 * 1024, "Exceeded 10 MB budget!"

    # Verify EXACT f32 binary round-trip vs in-memory LightGBM/XGBoost/CatBoost/PyTorch ResMlp!
    rt = Poe2M3Runtime(bin_path.read_bytes())
    chk_idx = np.linspace(0, n_canon - 1, 250, dtype=int)
    mlp_mem_preds = {
        bi: _eval_resmlp_torch(mdl, X_full[chk_idx])
        for bi, (_, kd, mdl) in enumerate(ens_full["models"][:6])
        if kd == "mlp"
    }
    max_rt_diff = 0.0
    max_mlp_rt_diff = 0.0
    for pos, ci in enumerate(chk_idx):
        xv = X_full[ci]
        p_bin = rt.predict_from_x(xv)
        preds_mem = []
        for bi in range(6):
            _, kd, mdl = ens_full["models"][bi]
            if kd == "mlp":
                p_mlp_mem = float(mlp_mem_preds[bi][pos])
                p_mlp_bin = rt.eval_booster(bi, xv)
                max_mlp_rt_diff = max(max_mlp_rt_diff, abs(p_mlp_bin - p_mlp_mem))
                preds_mem.append(p_mlp_mem)
            else:
                preds_mem.append(float(mdl.predict(xv[None, :])[0]))
        p_mem = sum(float(ens_full["w_opt"][bi]) * preds_mem[bi] for bi in range(6)) + ens_full["b_opt"]
        max_rt_diff = max(max_rt_diff, abs(p_bin["q50"] - p_mem))
    print(
        f"  Deserialized POE2M3 vs in-memory LGBM+XGB+CatBoost+ResMLP max_abs_diff = {max_rt_diff:.2e} "
        f"(ResMLP={max_mlp_rt_diff:.2e})!",
        flush=True,
    )
    exp_info["bin_vs_mem_max_diff"] = max_rt_diff
    exp_info["resmlp_bin_vs_mem_max_diff"] = max_mlp_rt_diff
    report["export"] = exp_info

    # Helper to predict any raw item through production POE2M3 binary!
    def predict_item_prod(it: Dict[str, Any], s_div: float) -> Dict[str, float]:
        rec = extract_item_v3_full(it, base_db, sorted_base_names, mod_meta)
        rd, toks = cal_full.extract(rec)
        lv = lm_full.transform([toks])[0]
        tv = te_full.transform([rec], np.array([rd[0]], dtype=np.float32))[0]
        xv = np.concatenate([rec["dense_static"], rd, lv, tv]).astype(np.float32)
        p = rt.predict_from_x(xv)
        sh = math.log(s_div / rt.ref_divine_ex)
        return {k: v + sh for k, v in p.items()}

    # --- ONE-SHOT BLIND SEALED PROSPECTIVE EVALUATION (0% SELLER OVERLAP!) ---
    print("\n=== [ONE-SHOT SEALED PROSPECTIVE EVALUATION] ===", flush=True)
    sealed_rep = {}
    for sname, fname in [("W6_Sealed_439", "poe2_dataset_marathon16h_B_prospective_sealed.json"),
                         ("W7_Sealed_845", "poe2_dataset_wave7_B_prospective_sealed.json")]:
        sd = json.loads((DATA_DIR / fname).read_text())
        s_div = float(sd.get("ref_divine_ex") or sd.get("divine_ex_rate") or sd.get("divine_ex") or ref_div)
        s_items = [it for it in sd["items"] if float(it.get("price_ex") or 0) > 0 and pc._norm_cat(it.get("category") or "") in CAT_TO_ID]
        ys = np.array([math.log(float(it["price_ex"])) for it in s_items], dtype=np.float32)
        ps = [predict_item_prod(it, s_div) for it in s_items]
        q50 = np.array([p["q50"] for p in ps]); q25 = np.array([p["q25"] for p in ps]); q75 = np.array([p["q75"] for p in ps])
        q10 = np.array([p["q10"] for p in ps]); q90 = np.array([p["q90"] for p in ps]); nat = np.array([p["nat_q50"] for p in ps])
        sealed_rep[sname] = {
            "raw_head": eval_slice_metrics(f"{sname} (v3 Raw)", ys, q50, s_items, s_div, q25, q75, q10, q90),
            "nat_head": eval_slice_metrics(f"{sname} (v3 Nat)", ys, nat, s_items, s_div),
        }
    report["sealed_prospective"] = sealed_rep

    # --- 266 CONTEMPORANEOUS LIVE-COMP PAIRS WITH FIXED `comp_query_total` + SIMILARITY GATING (P0-8!) ---
    print("\n=== [266 Contemporaneous Live-Comp Pairs — Fixed Gated Fusion] ===", flush=True)
    pair_rep = {}
    for pname, fn in [("W6_Pairs_98", "poe2_dataset_marathon16h_A_live_comp_pairs.json"),
                      ("W7_Pairs_168", "poe2_dataset_wave7_A_live_comp_pairs.json")]:
        pd = json.loads((DATA_DIR / fn).read_text())
        p_div = float(pd.get("ref_divine_ex") or pd.get("divine_ex_rate") or pd.get("divine_ex") or ref_div)
        e_prior, e_raw_med, e_naive, e_gated = [], [], [], []
        for rec in pd.get("pairs", []):
            tgt = rec.get("target") or {}
            comps = rec.get("live_comps") or rec.get("comps") or []
            tpx = float(tgt.get("price_ex") or 0)
            if tpx <= 0 or pc._norm_cat(tgt.get("category") or "") not in CAT_TO_ID or not comps:
                continue
            ty = math.log(tpx)
            pt_d = predict_item_prod(tgt, p_div)
            pt = pt_d["q50"]; pt_nat = pt_d["nat_q50"]
            t_sel = str(tgt.get("acct") or tgt.get("seller_hash") or "").lower()[:12]
            q_tot = float(rec.get("comp_query_total") or 500.0)
            c_logs, c_adj_raw, c_adj_nat, c_w = [], [], [], []
            for c in comps:
                csel = str(c.get("acct") or c.get("seller_hash") or "").lower()[:12]
                if csel and csel == t_sel: continue
                cpx = float(c.get("price_ex") or 0)
                if cpx <= 0 or pc._norm_cat(c.get("category") or "") not in CAT_TO_ID: continue
                pc_d = predict_item_prod(c, p_div)
                yc = math.log(cpx)
                c_logs.append(yc)
                c_adj_raw.append(yc + max(-4.0, min(4.0, pt - pc_d["q50"])))
                c_adj_nat.append(yc + max(-4.0, min(4.0, pt_nat - pc_d["nat_q50"])))
                # Similarity kernel on model log-price distance
                c_w.append(math.exp(-0.5 * ((pt_nat - pc_d["nat_q50"]) / 0.85) ** 2))
            if not c_logs: continue
            e_prior.append(abs(pt - ty))
            e_raw_med.append(abs(float(np.median(c_logs)) - ty))
            lam_naive = len(c_adj_raw) / (len(c_adj_raw) + 6.0)
            e_naive.append(abs((1.0 - lam_naive) * pt + lam_naive * float(np.median(c_adj_raw)) - ty))
            # FIXED P0-8: comp_query_total gate + similarity-weighted residualized natural comps!
            q_gate = 1.0 / (1.0 + q_tot / 150.0)
            w_arr = np.asarray(c_w, dtype=np.float64)
            n_eff = float((w_arr.sum() ** 2) / max((w_arr ** 2).sum(), 1e-9))
            lam_gated = q_gate * (n_eff / (n_eff + 6.0))
            # weighted median of residualized comps
            order = np.argsort(c_adj_nat)
            ws = w_arr[order]; vs = np.asarray(c_adj_nat)[order]
            csum = np.cumsum(ws)
            wmed = float(vs[np.searchsorted(csum, 0.5 * csum[-1])])
            fused_g = (1.0 - lam_gated) * pt + lam_gated * wmed
            e_gated.append(abs(fused_g - ty))
        pair_rep[pname] = {
            "n": len(e_prior),
            "prior_mae": round(float(np.mean(e_prior)), 4),
            "raw_med_mae": round(float(np.mean(e_raw_med)), 4),
            "naive_fused_mae": round(float(np.mean(e_naive)), 4),
            "gated_fused_mae": round(float(np.mean(e_gated)), 4),
        }
        print(f"  {pname:14s} (n={len(e_prior):3d}): Prior={np.mean(e_prior):.4f} | RawMed={np.mean(e_raw_med):.4f} | NaiveFused={np.mean(e_naive):.4f} | GatedFused={np.mean(e_gated):.4f}", flush=True)
    report["live_comp_pairs"] = pair_rep

    # --- EXPORT 500-ITEM REALISTIC CLIPBOARD PARITY FIXTURE (incl. Magic, Normal, Catalyst, Time-Lost, Bonded!) ---
    rng = np.random.default_rng(2026)
    p_idxs = set(rng.choice(n_canon, size=420, replace=False).tolist())
    # Guarantee coverage of Magic, Normal, Catalyst, Time-Lost, Bonded, Fractured, Desecrated, Sanctified!
    for pred_f in (
        lambda it: (it.get("rarity") or "").lower() == "magic",
        lambda it: (it.get("rarity") or "").lower() == "normal",
        lambda it: bool(it.get("sanctified")),
        lambda it: bool(it.get("double_corrupted")),
        lambda it: any(_RE_CATALYST_QUAL.match(pc.strip_poe2_brackets(str(p.get("name") or "")).strip()) for p in (it.get("properties") or []) if isinstance(p, dict)),
        lambda it: any("radius" == pc.strip_poe2_brackets(str(p.get("name") or "")).strip().lower() for p in (it.get("properties") or []) if isinstance(p, dict)),
    ):
        matches = [i for i in range(n_canon) if pred_f(canon_items[i])]
        if matches:
            for j in rng.choice(matches, size=min(15, len(matches)), replace=False):
                p_idxs.add(int(j))
    p_idxs = sorted(p_idxs)[:500]
    parity_rows = []
    for k_i, idx in enumerate(p_idxs):
        it = canon_items[idx]
        clip = render_realistic_clipboard_v3(it, base_db, idx_seed=k_i)
        p = predict_item_prod(it, ref_div)
        parity_rows.append({
            "idx": int(idx), "category": it["category"], "rarity": it.get("rarity") or "Rare",
            "base_type": it.get("base_type") or "", "clipboard": clip,
            "q50": round(float(p["q50"]), 6), "q25": round(float(p["q25"]), 6),
            "q75": round(float(p["q75"]), 6), "nat_q50": round(float(p["nat_q50"]), 6),
        })
    (LAB_DIR / "parity_v3_500.json").write_text(json.dumps({"ref_divine_ex": ref_div, "items": parity_rows}))
    (LAB_DIR / "wave7_v3_benchmark_results.json").write_text(json.dumps(report, indent=2))
    print(f"\nSaved parity_v3_500.json ({len(parity_rows)} items) & wave7_v3_benchmark_results.json in {time.time()-t_all:.1f}s!", flush=True)


if __name__ == "__main__":
    main()
