#!/usr/bin/env python3
"""Shared PoE 2 clipboard parsing, mod-skeleton normalization, FNV-1a hashing,
119-feature base dense extractor, and synthetic clipboard renderer.

Used by `tests/train_pricing_v3.py` and mirrored bit-for-bit in Rust (`src/price/model_v3.rs`).
"""

from __future__ import annotations

import math
import re
from typing import Any, Dict, List, Optional, Tuple

import numpy as np

# ---------------------------------------------------------------------------
# Canonical 25 PoE 2 Categories (exact ID order shared with Rust `model_v3.rs`)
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
    "(forgemarked)",
    "(mutated)",
    "(unscalable)",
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

# Token kinds emitted by `extract_item_v2`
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
        or low == "forgemarked"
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
