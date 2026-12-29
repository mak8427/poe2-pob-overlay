#!/usr/bin/env python3
"""Comprehensive E2E test & performance benchmark for poe2-pob-overlay v0.5.1."""
import json
import os
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

SOCK = os.path.join(
    os.environ.get("XDG_RUNTIME_DIR") or f"/tmp/poe2-pob-overlay-{os.getuid()}",
    "pob-overlay.sock",
)


def resolve_trade_port() -> int:
    env_port = (os.environ.get("POE2_OVERLAY_HTTP_PORT") or "").strip()
    if env_port:
        try:
            port = int(env_port)
            if 1 <= port <= 65535:
                return port
        except ValueError:
            pass

    cfg_env = (os.environ.get("POE2_OVERLAY_CONFIG") or "").strip()
    if cfg_env:
        cfg_path = os.path.expanduser(cfg_env)
    else:
        xdg_cfg = (os.environ.get("XDG_CONFIG_HOME") or "").strip()
        cfg_root = os.path.expanduser(xdg_cfg) if xdg_cfg else os.path.expanduser("~/.config")
        cfg_path = os.path.join(cfg_root, "poe2-pob-overlay", "config.toml")

    if os.path.isfile(cfg_path):
        try:
            import tomllib  # Python 3.11+

            with open(cfg_path, "rb") as f:
                data = tomllib.load(f)
            trade = data.get("trade")
            if isinstance(trade, dict) and trade.get("port") is not None:
                port = int(trade["port"])
                if 1 <= port <= 65535:
                    return port
        except ImportError:
            in_trade = False
            try:
                with open(cfg_path, "r", encoding="utf-8", errors="ignore") as f:
                    for raw in f:
                        line = raw.split("#", 1)[0].strip()
                        if not line:
                            continue
                        if line.startswith("[") and line.endswith("]"):
                            in_trade = line[1:-1].strip() == "trade"
                            continue
                        if in_trade and line.startswith("port"):
                            k, sep, v = line.partition("=")
                            if sep and k.strip() == "port":
                                port = int(v.strip())
                                if 1 <= port <= 65535:
                                    return port
            except Exception:
                pass
        except Exception:
            pass
    return 47621


TRADE_PORT = resolve_trade_port()
TRADE_BASE = f"http://127.0.0.1:{TRADE_PORT}"


def rpc(payload, timeout=20.0):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(timeout)
        s.connect(SOCK)
        s.sendall(json.dumps(payload).encode())
        s.shutdown(socket.SHUT_WR)
        chunks = []
        while True:
            b = s.recv(65536)
            if not b:
                break
            chunks.append(b)
    return json.loads(b"".join(chunks).decode())


def http_json(method, path, payload=None, headers=None, timeout=20.0):
    url = TRADE_BASE + path
    hdrs = dict(headers or {})
    data = None
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, json.loads(raw)
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        try:
            body = json.loads(raw)
        except Exception:
            body = {"raw": raw}
        return e.code, body


SAMPLES = {
    "ring_upgrade": """Item Class: Rings
Rarity: Rare
Storm Coil
Iron Ring
--------
Requirements:
Level: 16
--------
Adds 2 to 5 Physical Damage to Attacks
--------
+45 to maximum Life
+28% to Fire Resistance
+24% to Cold Resistance
Adds 4 to 9 Physical Damage to Attacks
+12 to Strength
""",
    "boots_ms": """Item Class: Boots
Rarity: Rare
Wind Stride
Iron Greaves
--------
Armour: 48
--------
Requirements:
Level: 16
Str: 25
--------
25% increased Movement Speed
+42 to maximum Life
+22% to Lightning Resistance
+4 to Thorns damage
""",
    "shield_wall_shield": """Item Class: Shields
Rarity: Rare
Aegis Bastion
Braced Tower Shield
--------
Block chance: 26%
Armour: 145
--------
Requirements:
Level: 16
Str: 35
--------
65% increased Armour
+58 to maximum Life
+26% to Fire Resistance
+24% to Cold Resistance
30% of Armour also applies to Elemental Damage
+8 to Strength
""",
    "gloves_acc": """Item Class: Gloves
Rarity: Rare
Eagle Grip
Moulded Mitts
--------
Armour: 35
--------
Requirements:
Level: 16
Str: 20
--------
+1 to Level of all Melee Skills
Adds 3 to 7 Physical Damage to Attacks
10% increased Attack Speed
+110 to Accuracy Rating
+32 to maximum Life
""",
    "crossbow_incompat": """Item Class: Crossbows
Rarity: Magic
Frost Varnished Crossbow
--------
Physical Damage: 18-32
--------
Requirements:
Level: 16
Str: 20
Dex: 20
--------
Adds 5 to 11 Cold Damage
""",
    "ring_negative_mod": """Item Class: Rings
Rarity: Rare
Blight Band
Iron Ring
--------
Requirements:
Level: 16
--------
Adds 2 to 5 Physical Damage to Attacks
--------
-15% to Fire Resistance
+28 to maximum Life
+10 to Strength
""",
    "ring_alt_ctrl_c": """Item Class: Rings
Rarity: Rare
Dread Loop
Iron Ring
--------
Item Level: 78
--------
Requirements:
Level: 16
--------
{ Implicit Modifier — Damage, Physical, Attack }
Adds 2(1-2) to 5(4-6) Physical Damage to Attacks (implicit)
--------
{ Prefix Modifier "Vigorous" (Tier: 2) — Life }
+76(70-79) to maximum Life
{ Suffix Modifier "of the Furnace" (Tier: 1) — Elemental, Fire, Resistance }
+44(41-45)% to Fire Resistance
{ Suffix Modifier "of the Walrus" (Tier: 2) — Elemental, Cold, Resistance }
+36(35-40)% to Cold Resistance
""",
}

NON_EQUIPMENT_SAMPLES = {
    "currency_exalt": """Item Class: Stackable Currency
Rarity: Currency
Exalted Orb
--------
Stack Size: 1/20
--------
Augments a Rare item with a new random modifier
""",
}

WAYSTONE_T15_RISKY = """Item Class: Waystones
Rarity: Rare
Blighted Path
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
+45% Waystone Drop Chance
Area contains 20% more Monster Packs
Players have -12% to all maximum Resistances
Players have 30% less Armour
"""


def build_adapted_waystone(extra_defense_mod: str) -> str:
    return f"""Item Class: Waystones
Rarity: Rare
Shattered Horizon
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
+40% Waystone Drop Chance
Players have -12% to all maximum Resistances
{extra_defense_mod}
"""


def is_expected_2h_shield_error(res: dict) -> bool:
    """True when a shield compare returns the expected structured 2H-weapon incompatibility error."""
    if not isinstance(res, dict) or res.get("ok") is not False:
        return False
    err = str(res.get("error") or "").lower()
    return any(
        tok in err
        for tok in ("requires 1h", "2h weapon", "no compatible slot", "two-hand", "two hand")
    )


def expected_unusable_from_eval(res: dict, best: dict) -> tuple[bool, bool, bool]:
    """Derive exact (should_be_unusable, disables_main, fails_reqs) from the active build's stats."""
    d = best["deltas"]
    disables_main = float(d.get("old_dps", 0.0) or 0.0) > 0.0 and float(d.get("new_dps", 0.0) or 0.0) == 0.0
    char = res.get("character") or {}
    meta = res.get("item_meta") or {}
    char_level = int(char.get("level") or 0)
    req_level = int(meta.get("req_level") or 0)
    req_str = int(meta.get("req_str") or 0)
    req_dex = int(meta.get("req_dex") or 0)
    req_int = int(meta.get("req_int") or 0)

    def _trunc_nonneg(v) -> int:
        fv = float(v or 0.0)
        return int(fv) if fv > 0.0 else 0

    base_stats = res.get("base_stats") or {}
    slot_base_stats = best.get("slot_base_stats") or {}
    new_stats = best.get("new_stats") or {}
    eff_stats = new_stats if new_stats else (slot_base_stats or base_stats)
    ignore_attr_reqs = float(eff_stats.get("IgnoreAttributeRequirements", 0.0) or 0.0) > 0.5

    fails_level = char_level > 0 and req_level > char_level
    fails_attrs = (not ignore_attr_reqs) and (
        (req_str > 0 and _trunc_nonneg(d.get("new_str")) < req_str)
        or (req_dex > 0 and _trunc_nonneg(d.get("new_dex")) < req_dex)
        or (req_int > 0 and _trunc_nonneg(d.get("new_int")) < req_int)
    )
    fails_reqs = fails_level or fails_attrs
    return (disables_main or fails_reqs), disables_main, fails_reqs


def expected_waystone_defense_severity(base_stats: dict, defense_kind: str) -> str:
    """Mirror `src/pob/waystone.rs` build-aware defense risk classification."""
    has_stats = bool(base_stats)
    life = float(base_stats.get("Life", 0.0) or 0.0)
    es = float(base_stats.get("EnergyShield", 0.0) or 0.0)
    pool = max(life + es, 1.0)

    if defense_kind == "armour":
        armour = float(base_stats.get("Armour", 0.0) or 0.0)
        pdr = float(base_stats.get("PhysicalDamageReduction", 0.0) or 0.0)
        if has_stats and armour > 0.0 and (armour >= 1500.0 or pdr >= 15.0 or armour / pool >= 0.45):
            return "brick"
        if (not has_stats) or armour >= 400.0 or (armour >= 100.0 and armour / pool >= 0.15):
            return "warn"
        return "safe"
    if defense_kind == "evasion":
        evasion = float(base_stats.get("Evasion", 0.0) or 0.0)
        if has_stats and evasion > 0.0 and (evasion >= 1500.0 or evasion / pool >= 0.60):
            return "brick"
        if (not has_stats) or evasion >= 400.0 or (evasion >= 100.0 and evasion / pool >= 0.20):
            return "warn"
        return "safe"
    if defense_kind == "es":
        if has_stats and es > 0.0 and (es >= 1500.0 or es / pool >= 0.25):
            return "brick"
        if (not has_stats) or (es >= 200.0 and es / pool >= 0.10):
            return "warn"
        return "safe"
    raise ValueError(f"unknown defense_kind: {defense_kind}")


def has_niri_ipc():
    if not shutil.which("niri") or not os.environ.get("NIRI_SOCKET"):
        return False
    res = subprocess.run(
        ["niri", "msg", "-j", "focused-window"],
        capture_output=True,
        text=True,
    )
    return res.returncode == 0


def run_offline_pricing_regressions():
    """Fast, 100% deterministic offline pricing regression checks via `validate-pricing` CLI.

    Verifies both dual-tier market microstructure regressions (`Phoenix Grasp` and `Morbid Blow`)
    directly against the compiled Rust binary with zero GGG Trade2 network/rate-limit tokens.
    """
    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    candidates = [
        os.environ.get("POE2_OVERLAY_BIN") or "",
        os.path.join(repo_root, "target", "release", "poe2-pob-overlay"),
        os.path.join(repo_root, "target", "debug", "poe2-pob-overlay"),
    ]
    bin_path = next((p for p in candidates if p and os.path.isfile(p)), None)
    assert bin_path is not None, (
        f"Compiled poe2-pob-overlay binary not found in {candidates[1:]}; build it before running E2E"
    )

    phoenix_feat = {
        "category": "armour.gloves",
        "base_type": "Rope Cuffs",
        "is_unique": False,
        "ilvl": 11,
        "req_lvl": 8,
        "armour": 14.0,
        "es": 7.0,
        "life": 23.0,
        "plus_skills": 1.0,
        "total_attrs": 12.0,
        "open_affixes": 1.0,
    }
    phoenix_listings = [
        {
            "price_ex": p,
            "seller_hash": f"pg_ip_{i}",
            "is_instant": False,
            "is_online": True,
            "is_afk": False,
            "age_hours": age_h,
            "features": phoenix_feat,
        }
        for i, (p, age_h) in enumerate(
            [
                (1.0, 24.0),
                (1.0, 36.0),
                (1.0, 48.0),
                (2.0, 18.0),
                (2.0, 30.0),
                (3.0, 12.0),
                (5.0, 16.0),
                (10.0, 8.0),
                (18.0, 6.0),
            ]
        )
    ]
    phoenix_listings.append(
        {
            "price_ex": 18.28,
            "seller_hash": "pg_mature_inst_52m",
            "is_instant": True,
            "is_online": True,
            "is_afk": False,
            "age_hours": 52.0 / 60.0,
            "features": phoenix_feat,
        }
    )
    phoenix_listings.extend(
        {
            "price_ex": p,
            "seller_hash": f"pg_inst_dump_{i}",
            "is_instant": True,
            "is_online": True,
            "is_afk": False,
            "age_hours": 4.0 + i,
            "features": phoenix_feat,
        }
        for i, p in enumerate(
            [73.12, 73.12, 91.4, 91.4, 109.68, 127.96, 146.24, 164.52, 182.8, 182.8]
        )
    )

    morbid_feat = {
        "category": "weapon.onemace",
        "base_type": "Warpick",
        "is_unique": False,
        "ilvl": 29,
        "req_lvl": 22,
        "pdps": 46.5,
        "plus_skills": 1.0,
        "total_attrs": 16.0,
        "open_affixes": 1.0,
    }
    morbid_listings = [
        {
            "price_ex": p,
            "seller_hash": f"mb_ip_{i}",
            "is_instant": False,
            "is_online": True,
            "is_afk": False,
            "age_hours": age_h,
            "features": morbid_feat,
        }
        for i, (p, age_h) in enumerate(
            [
                (1.0, 48.0),
                (1.0, 36.0),
                (1.0, 24.0),
                (1.0, 18.0),
                (2.0, 30.0),
                (2.0, 20.0),
                (2.0, 12.0),
                (3.0, 10.0),
                (3.0, 8.0),
                (4.0, 6.0),
            ]
        )
    ]
    morbid_listings.extend(
        {
            "price_ex": p,
            "seller_hash": f"mb_inst_dump_{i}",
            "is_instant": True,
            "is_online": True,
            "is_afk": False,
            "age_hours": 3.0 + i,
            "features": morbid_feat,
        }
        for i, p in enumerate(
            [274.0, 290.0, 310.0, 330.0, 350.0, 367.0, 367.0, 367.0, 385.0, 400.0]
        )
    )

    snapshot = {
        "params": {"query_total": 163},
        "cases": [
            {
                "target": phoenix_feat,
                "divine_ex": 367.0,
                "chaos_ex": 18.28,
                "listings": phoenix_listings,
            },
            {
                "target": morbid_feat,
                "divine_ex": 367.0,
                "chaos_ex": 18.28,
                "listings": morbid_listings,
            },
        ],
    }

    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as tf:
        json.dump(snapshot, tf)
        snap_path = tf.name
    try:
        proc = subprocess.run(
            [bin_path, "validate-pricing", snap_path],
            capture_output=True,
            text=True,
            timeout=20.0,
            check=False,
        )
        assert proc.returncode == 0, f"validate-pricing failed (rc={proc.returncode}): {proc.stderr}"
        rows = json.loads(proc.stdout)
    finally:
        try:
            os.unlink(snap_path)
        except OSError:
            pass

    assert isinstance(rows, list) and len(rows) == 2, f"Expected 2 pricing results, got {rows}"
    pg, mb = rows[0], rows[1]

    pg_fixers = [
        c for c in pg.get("comps", []) if "price-fixer" in str(c.get("rejected_reason") or "").lower()
    ]
    pg_mature = next(
        (c for c in pg.get("comps", []) if c.get("seller_hash") == "pg_mature_inst_52m"),
        None,
    )
    assert pg.get("ok") is True, f"Phoenix Grasp pricing failed: {pg}"
    assert len(pg_fixers) == 0, f"Phoenix Grasp stripped real floor sellers as fixers: {pg_fixers}"
    assert pg_mature is not None and pg_mature.get("rejected_reason") is None, (
        f"Phoenix Grasp mature 52m Instant Buyout was rejected: {pg_mature}"
    )
    assert float(pg["fair_ex"]) <= 6.0, f"Phoenix Grasp inflated above 6.0 Ex: {pg['fair_ex']:.2f}"

    mb_fixers = [
        c for c in mb.get("comps", []) if "price-fixer" in str(c.get("rejected_reason") or "").lower()
    ]
    assert mb.get("ok") is True, f"Morbid Blow pricing failed: {mb}"
    assert len(mb_fixers) == 0, f"Morbid Blow stripped real floor sellers as fixers: {mb_fixers}"
    assert float(mb["fair_ex"]) <= 5.0, f"Morbid Blow inflated above 5.0 Ex: {mb['fair_ex']:.2f}"

    print(
        f"  Phoenix Grasp dual-tier floor OK: fair={pg['fair_ex']:.2f} Ex "
        f"(fixers=0, mature_52m_inst=kept, comps={pg['comp_count']})"
    )
    print(
        f"  Morbid Blow dual-tier floor OK:   fair={mb['fair_ex']:.2f} Ex "
        f"(fixers=0, comps={mb['comp_count']})"
    )


def main():
    print("=== 1. Ping & Profile/Guide Status ===")
    ping = rpc({"action": "ping"})
    assert ping.get("ok"), f"ping failed: {ping}"
    print(json.dumps(ping, indent=2))
    has_guide = bool(ping.get("guide"))
    if has_guide:
        assert ping["guide"].get("provider"), f"guide provider missing: {ping['guide']}"
        print(f"  Active guide: {ping['guide'].get('title')} ({ping['guide'].get('provider')})")
    else:
        print("  [SKIP] No active build guide configured in config.toml")

    print("\n=== 2. Live GGG OAuth Character Sync (Feature-Detected) ===")
    sync_res = rpc({"action": "sync"})
    gp = None
    if sync_res.get("ok"):
        print(
            f"  Synced: {sync_res['character']} Lv {sync_res['level']} "
            f"(items={sync_res['details']['itemCount']}, nodes={sync_res['details']['allocatedCount']})"
        )
        gp = sync_res.get("guide_progress")
    else:
        err_msg = str(sync_res.get("error", ""))
        skippable = (
            "HTTP 429",
            "not authorized",
            "Settings.xml",
            "character hash",
            "character_name",
            "refresh token",
            "curl failed",
        )
        if any(tok.lower() in err_msg.lower() for tok in skippable):
            print(f"  [SKIP] Live GGG OAuth sync unavailable on this machine: {err_msg}")
            g_res = rpc({"action": "guide"})
            gp = g_res.get("guide")
        else:
            raise AssertionError(f"sync failed unexpectedly: {sync_res}")

    if has_guide:
        assert gp and gp["total_in_stage"] >= 0, f"Guide progress missing: {gp}"
        print(
            f"  Guide: {gp['guide_title']} [{gp['active_stage_name']}] "
            f"passives={gp['allocated_in_stage']}/{gp['total_in_stage']}"
        )
        print("  Next 5 nodes:", [(n["node_type"], n["name"]) for n in gp["next_nodes"][:5]])
        print("  Skill checklist count:", len(gp["skill_groups"]))
    else:
        print("  [SKIP] Guide progress assertions skipped (no guide configured)")

    print("\n=== 3. Multi-Item Comparison, PoB Stats, Multi-Axis Tiering, Q20 Potential & Affix Ordering ===")
    valid_decisions = {"good", "analyze", "bad", "unusable"}
    valid_tier_codes = {"U4", "U3", "U2", "U1", "SIDE", "D1", "D2", "D3", "BLOCKED"}
    valid_strictness = {"relaxed", "balanced", "strict", "uber_strict", "custom"}
    sell_policy_checked = False
    active_base_stats = {}
    build_incompat_samples = set()
    q20_potential_verified = False
    for name, raw in SAMPLES.items():
        r = rpc({"action": "compare", "item_text": raw, "show_ui": False})
        assert isinstance(r, dict) and "ok" in r, f"Malformed compare response for {name}: {r}"
        if r.get("base_stats") and isinstance(r["base_stats"], dict) and not active_base_stats:
            active_base_stats = dict(r["base_stats"])

        # On 2H builds (Crossbow / Bow / Staff / 2H Mace / Quarterstaff without Giant's Blood),
        # comparing an offhand shield legitimately returns a structured 2H-incompatibility error.
        if name == "shield_wall_shield" and not r.get("ok"):
            assert is_expected_2h_shield_error(r), (
                f"shield_wall_shield failed with unexpected error (expected 2H/1H offhand blocker): {r}"
            )
            assert isinstance(r.get("item_header"), dict), f"Missing item_header on 2H shield error: {r}"
            assert isinstance(r.get("elapsed_ms"), (int, float)), f"Missing elapsed_ms on 2H shield error: {r}"
            build_incompat_samples.add(name)
            print(f"  {name:18s} -> [2H BUILD ADAPTED] structured offhand block: {r.get('error')}")
            continue

        assert r.get("ok"), f"{name} failed: {r}"
        assert isinstance(r.get("slots"), list) and r["slots"], f"Empty slots for {name}: {r}"
        best = r["slots"][r["best_slot_index"]]
        d = best["deltas"]
        affs = best["ranked_affixes"]
        assert best.get("decision") in valid_decisions, f"Invalid decision for {name}: {best.get('decision')}"
        assert isinstance(best.get("blockers"), list), f"Blockers missing for {name}"
        # Verify v0.5.1 multi-axis tier report when populated
        tr = best.get("tier_report")
        if tr is not None:
            assert tr.get("tier_code") in valid_tier_codes, f"Invalid tier_code for {name}: {tr}"
            for axis in ("mapping", "bossing", "tankiness"):
                assert isinstance(tr.get(axis), dict), f"Missing {axis} axis grade for {name}: {tr}"
        # Verify v0.5.1 wealth-calibrated SELL! policy metadata when pricing is enabled
        if r.get("sell_threshold_ex") is not None:
            assert float(r["sell_threshold_ex"]) > 0.0, f"Invalid sell_threshold_ex for {name}: {r}"
            assert r.get("sell_strictness") in valid_strictness, (
                f"Invalid sell_strictness for {name}: {r.get('sell_strictness')}"
            )
            assert isinstance(r.get("sell_hint"), str) and r["sell_hint"].strip(), (
                f"Missing sell_hint for {name}: {r}"
            )
            sell_policy_checked = True
        # Verify descending priority sort
        prios = [a["priority"] for a in affs]
        assert prios == sorted(prios, reverse=True), f"Affixes not sorted descending for {name}: {prios}"

        # Universal biconditional invariant: unusable <=> (disables main skill OR fails level/attr reqs)
        should_be_unusable, disables_main, fails_reqs = expected_unusable_from_eval(r, best)
        has_hard_blocker = any(str(b).startswith("!") for b in best["blockers"])
        if should_be_unusable:
            assert best["decision"] == "unusable", (
                f"{name}: expected unusable (disables_main={disables_main}, fails_reqs={fails_reqs}), "
                f"got {best['decision']} / blockers={best['blockers']}"
            )
            assert has_hard_blocker, f"{name}: unusable item missing '!' hard blocker: {best['blockers']}"
        else:
            assert best["decision"] != "unusable", (
                f"{name}: unexpectedly marked unusable despite meeting reqs and non-zero DPS: {best}"
            )
            assert not has_hard_blocker, (
                f"{name}: usable item has spurious '!' hard blocker: {best['blockers']}"
            )

        print(
            f"  {name:18s} -> {best['badge']:16s} [{best['decision']:8s}] [{best['slot']:8s}] "
            f"({r['elapsed_ms']:5.1f} ms) DPS:{d['dps_pct']:+6.1f}% EHP:{d['ehp_pct']:+6.1f}% "
            f"MaxHit:{d['old_worst_max_hit']:.0f}->{d['new_worst_max_hit']:.0f}"
        )
        top3 = [(a["affix_type"], a["tier"], a["priority"], a.get("mod_tier"), a["text"][:36]) for a in affs[:3]]
        print(f"     Top affixes: {top3}")
        if best.get("guide_match"):
            print(f"     Guide match: {best['guide_match']['match_pct']}% — {best['guide_match']['summary']}")

        if name in ("boots_ms", "shield_wall_shield"):
            pot = best.get("potential")
            assert pot is not None, f"Q0 uncorrupted {name} should populate potential, got: {best}"
            assert "Q20" in str(pot.get("label", "")).upper(), f"Expected Q20 potential label, got: {pot}"
            q20_potential_verified = True
            print(
                f"     Potential: {pot['label']} DPS:{pot['dps_pct']:+.1f}% "
                f"EHP:{pot['ehp_pct']:+.1f}% Arm:{pot['armour_new']:.0f}"
            )
        elif name == "crossbow_incompat":
            assert best["slot"].startswith("Weapon 1"), f"Crossbow should compare in Weapon 1, got {best['slot']}"
            if disables_main:
                assert "INCOMPATIBLE" in str(best.get("badge", "")).upper(), (
                    f"Skill-disabling crossbow should show INCOMPATIBLE badge, got {best['badge']}"
                )
            elif not fails_reqs:
                print(
                    f"     [BUILD ADAPTED] Active build can equip & deal DPS with Crossbow "
                    f"(new_dps={d['new_dps']:.1f}, decision={best['decision']})"
                )
        elif name == "ring_negative_mod":
            neg_fire = [a for a in affs if "fire resistance" in a["text"].lower()]
            assert neg_fire, f"Missing negative fire res affix in {affs}"
            assert neg_fire[0]["tier"] != "unique", (
                f"Negative fire resistance should NOT be Orange S-Tier ('unique'): {neg_fire[0]}"
            )
            assert neg_fire[0]["priority"] < 72, (
                f"Negative fire resistance priority should be low, got {neg_fire[0]}"
            )
        elif name == "ring_alt_ctrl_c":
            tiered = [a for a in affs if a.get("mod_tier") is not None]
            assert len(tiered) >= 2, f"Expected Alt+Ctrl+C mod_tier parsing on {affs}"
            fire_aff = next((a for a in affs if "fire resistance" in a["text"].lower()), None)
            assert fire_aff and fire_aff.get("mod_tier") == 1, f"Expected T1 on Fire Res: {fire_aff}"
            assert fire_aff.get("affix_type") == "SUF", f"Expected SUF on Fire Res: {fire_aff}"
            life_aff = next((a for a in affs if "maximum life" in a["text"].lower()), None)
            assert life_aff and life_aff.get("mod_tier") == 2, f"Expected T2 on Life: {life_aff}"
            assert life_aff.get("affix_type") == "PRE", f"Expected PRE on Life: {life_aff}"

    assert q20_potential_verified, "Expected Q20 potential to be verified on at least one Q0 uncorrupted armour item"

    if sell_policy_checked:
        print("  Wealth-calibrated SELL! policy metadata verified on compare responses.")
    else:
        print("  [INFO] SELL! policy metadata absent (pricing may be disabled in config.toml)")

    # Non-item text & non-equipment items (Currency) ignored rather than erroring
    ign = rpc({"action": "compare", "item_text": "hello regular clipboard text", "show_ui": False})
    assert ign.get("ignored") is True, f"non-item not ignored: {ign}"
    for ne_name, ne_raw in NON_EQUIPMENT_SAMPLES.items():
        ne_res = rpc({"action": "compare", "item_text": ne_raw, "show_ui": False})
        assert ne_res.get("ignored") is True, f"{ne_name} should be ignored, got: {ne_res}"
        print(f"  Ignored non-equipment: {ne_name}")

    print("\n=== 3b. v0.5.1 Pricing RPC Smoke Test (Currency Economy Path) ===")
    price_res = rpc({"action": "price", "item_text": NON_EQUIPMENT_SAMPLES["currency_exalt"]})
    assert isinstance(price_res, dict) and "ok" in price_res, f"Invalid price RPC response: {price_res}"
    if price_res.get("ok"):
        assert float(price_res.get("fair_ex", 0.0)) > 0.0, f"Exalted Orb fair_ex should be > 0: {price_res}"
        assert float(price_res.get("divine_ex_rate", 0.0)) > 0.0, f"divine_ex_rate should be > 0: {price_res}"
        assert price_res.get("source"), f"price source missing: {price_res}"
        print(
            f"  Price RPC OK: {price_res.get('item_name')} = {price_res.get('fair_ex')} Ex "
            f"(1 Div = {price_res.get('divine_ex_rate')} Ex, source={price_res.get('source')})"
        )
    else:
        print(f"  [SKIP] Economy cache offline/cold for currency smoke check: {price_res.get('error')}")

    print("\n=== 3c. Deterministic Offline Dual-Tier Pricing Regressions (Phoenix Grasp & Morbid Blow) ===")
    run_offline_pricing_regressions()

    print("\n=== 4. Waystone Risk Scanner (Build-Adapted Defense Profile) ===")
    ws_res = rpc({"action": "compare", "item_text": WAYSTONE_T15_RISKY, "show_ui": False})
    assert ws_res.get("ok"), f"waystone compare failed: {ws_res}"
    ws = ws_res.get("waystone")
    assert isinstance(ws, dict), f"waystone report missing from response: {ws_res}"
    assert ws.get("tier") == 15, f"Expected Tier 15 waystone, got: {ws}"
    assert ws.get("decision") in ("analyze", "unusable"), (
        f"risky waystone decision should be analyze/unusable, got: {ws}"
    )
    assert isinstance(ws.get("verdict"), str) and ws["verdict"].strip(), f"Missing waystone verdict: {ws}"
    assert isinstance(ws.get("summary"), str) and ws["summary"].strip(), f"Missing waystone summary: {ws}"
    ws_mods = ws.get("mods")
    assert isinstance(ws_mods, list) and len(ws_mods) >= 2, f"Waystone mods missing: {ws}"
    for m in ws_mods:
        assert m.get("severity") in ("brick", "warn", "safe"), f"Invalid waystone mod severity: {m}"
        assert isinstance(m.get("text"), str) and m["text"].strip(), f"Missing waystone mod text: {m}"
        assert isinstance(m.get("reason"), str), f"Missing waystone mod reason: {m}"
        if m.get("severity") in ("brick", "warn"):
            assert m["reason"].strip(), f"Empty waystone mod reason for flagged mod: {m}"

    flagged = [m for m in ws_mods if m.get("severity") in ("brick", "warn")]
    flagged_blob = " | ".join(
        f"{m.get('text', '')} ({m.get('reason', '')})" for m in flagged
    ).lower()
    assert ("maximum resist" in flagged_blob or "max res" in flagged_blob), (
        f"waystone scanner missed -max res: {flagged}"
    )

    armour_mod = next((m for m in ws_mods if "less armour" in m.get("text", "").lower()), None)
    assert armour_mod is not None, f"waystone scanner omitted less armour mod: {ws_mods}"
    ws_base_stats = ws_res.get("base_stats") or active_base_stats or {}
    expected_arm_sev = expected_waystone_defense_severity(ws_base_stats, "armour")
    if expected_arm_sev in ("brick", "warn"):
        assert armour_mod["severity"] == expected_arm_sev, (
            f"Armour-relevant build expected less armour={expected_arm_sev}, got {armour_mod} "
            f"(Armour={ws_base_stats.get('Armour')}, PDR={ws_base_stats.get('PhysicalDamageReduction')})"
        )
    else:
        assert armour_mod["severity"] == "safe", (
            f"Non-Armour build (ES/Evasion) expected less armour=safe, got {armour_mod} "
            f"(Armour={ws_base_stats.get('Armour')}, Evasion={ws_base_stats.get('Evasion')}, "
            f"ES={ws_base_stats.get('EnergyShield')})"
        )
        # Actively verify defense-shred detection against this build's actual ES or Evasion pool
        for def_kind, mod_line in (
            ("es", "Players have 30% less Energy Shield"),
            ("evasion", "Players have 30% less Evasion"),
        ):
            exp_sev = expected_waystone_defense_severity(ws_base_stats, def_kind)
            if exp_sev in ("brick", "warn"):
                ws_alt_res = rpc(
                    {"action": "compare", "item_text": build_adapted_waystone(mod_line), "show_ui": False}
                )
                assert ws_alt_res.get("ok") and isinstance(ws_alt_res.get("waystone"), dict), (
                    f"adapted {def_kind} waystone compare failed: {ws_alt_res}"
                )
                alt_mod = next(
                    (
                        m
                        for m in ws_alt_res["waystone"].get("mods", [])
                        if mod_line.lower() in m.get("text", "").lower()
                    ),
                    None,
                )
                assert alt_mod and alt_mod.get("severity") == exp_sev, (
                    f"Expected {def_kind} defense mod severity={exp_sev}, got {alt_mod}"
                )
                print(
                    f"  Adapted {def_kind.upper()} defense waystone verified: "
                    f"'{alt_mod['text']}' -> {alt_mod['severity']} ({alt_mod['reason']})"
                )
    print(
        f"  Waystone T{ws.get('tier')} -> {ws.get('verdict')} [{ws.get('decision')}] "
        f"({len(flagged)} flagged mods, less-armour={armour_mod['severity']})"
    )

    print("\n=== 5. Trade Ranker HTTP API (Q20+R, Skills, Omitted raw_text & Origin Guard) ===")
    rank_payload = {
        "focus_skill": "auto",
        "sort_by": "overall",
        "fresh_only": False,
        "normalize_q20": True,
        "divine_exalt_rate": 120.0,
        "items": [
            {
                "id": "trade_shield_1",
                "name": "Aegis Bastion",
                "base": "Braced Tower Shield",
                "price_text": "1× Divine Orb",
                "seller": "ExileOne",
                "age_text": "listed 15 minutes ago",
                "online_status": "Online",
                "raw_text": SAMPLES["shield_wall_shield"],
            },
            {
                "id": "trade_ring_1",
                "name": "Storm Coil",
                "base": "Iron Ring",
                "price_text": "5× Exalted Orb",
                "seller": "ExileTwo",
                "age_text": "listed 2 hours ago",
                "online_status": "Online",
                "raw_text": SAMPLES["ring_upgrade"],
            },
        ],
    }
    status, data = http_json(
        "POST",
        "/rank",
        rank_payload,
        headers={"Origin": "https://www.pathofexile.com"},
    )
    assert status == 200 and data.get("ok") is True, f"POST /rank failed ({status}): {data}"
    assert data.get("normalize_q20") is True, f"normalize_q20 not echoed: {data}"
    assert int(data.get("bookmarklet_version", 0)) >= 2, f"bookmarklet_version missing: {data}"
    items = data.get("items", [])
    assert len(items) == 2, f"Expected 2 ranked items, got {len(items)}"
    for it in items:
        assert isinstance(it.get("skills"), list), f"skills array missing on item {it['id']}: {it}"
        assert isinstance(it.get("base_score_parts"), dict), f"base_score_parts missing on item {it['id']}: {it}"
        assert "raw_text" not in it, f"raw_text must be omitted from RankedTradeItem: {it['id']}"
    shield_item = next(it for it in items if it["id"] == "trade_shield_1")
    assert shield_item["price_exalt"] == 120.0, f"Custom divine_exalt_rate not applied: {shield_item}"
    assert shield_item["base_score_parts"]["price_raw_divines"] == 1.0
    print(
        f"  POST /rank OK ({data.get('elapsed_ms')} ms, v{data.get('bookmarklet_version')}, "
        f"q20={data.get('normalize_q20')}, items={len(items)})"
    )

    bad_status, bad_body = http_json(
        "POST",
        "/rank",
        {"items": []},
        headers={"Origin": "https://evil.example.com"},
    )
    assert bad_status == 403, f"Third-party Origin should be blocked with 403, got {bad_status}: {bad_body}"
    print(f"  Origin guard OK: blocked third-party origin with HTTP {bad_status}")

    print("\n=== 6. Live Niri OVERLAY Layer & Zero-Focus-Steal Check (Feature-Detected) ===")
    if has_niri_ipc():
        win_before = subprocess.run(["niri", "msg", "-j", "focused-window"], capture_output=True, text=True)
        wb_obj = json.loads(win_before.stdout) if win_before.returncode == 0 and win_before.stdout.strip() else None
        id_before = wb_obj.get("id") if isinstance(wb_obj, dict) else None

        try:
            r_ui = rpc({"action": "compare", "item_text": SAMPLES["gloves_acc"], "show_ui": True})
            assert r_ui.get("ok")
            time.sleep(0.35)
            layers_out = subprocess.run(["niri", "msg", "-j", "layers"], capture_output=True, text=True)
            layers = json.loads(layers_out.stdout) if layers_out.returncode == 0 else []
            ours = [l for l in layers if l.get("namespace") == "pob-compare-overlay"]
            assert ours, f"overlay layer missing! layers={layers}"
            assert ours[0]["layer"] == "Overlay", f"wrong layer: {ours[0]}"
            assert ours[0]["keyboard_interactivity"] == "None", f"wrong interactivity: {ours[0]}"
            print("  Active niri layer:", ours[0])

            win_after = subprocess.run(["niri", "msg", "-j", "focused-window"], capture_output=True, text=True)
            wa_obj = json.loads(win_after.stdout) if win_after.returncode == 0 and win_after.stdout.strip() else None
            id_after = wa_obj.get("id") if isinstance(wa_obj, dict) else None
            assert id_before == id_after, f"Focus stolen! {id_before} -> {id_after}"
            print(f"  Focus preserved: {id_before} -> {id_after}")
        finally:
            try:
                rpc({"action": "hide"})
            except Exception:
                pass
            time.sleep(0.2)
    else:
        print("  [SKIP] Not running under Niri compositor — skipping Niri layer & focus-steal check")
        try:
            r_ui = rpc({"action": "compare", "item_text": SAMPLES["gloves_acc"], "show_ui": True})
            assert r_ui.get("ok")
            time.sleep(0.2)
        finally:
            try:
                rpc({"action": "hide"})
            except Exception:
                pass
            time.sleep(0.15)

    print(f"\n=== 7. {len(SAMPLES) * 4}-Run Warm Benchmark ({len(SAMPLES)} items x 4) ===")
    times = []
    for _ in range(4):
        for name, raw in SAMPLES.items():
            t0 = time.perf_counter()
            r = rpc({"action": "compare", "item_text": raw, "show_ui": False})
            if name in build_incompat_samples:
                assert is_expected_2h_shield_error(r), f"Unexpected 2H shield benchmark result: {r}"
            else:
                assert r.get("ok"), f"Warm benchmark failed for {name}: {r}"
            times.append((time.perf_counter() - t0) * 1000.0)
    times.sort()
    p50 = statistics.median(times)
    p95 = times[int(len(times) * 0.95)]
    print(
        f"  min={min(times):.1f} ms | p50={p50:.1f} ms | mean={statistics.mean(times):.1f} ms | "
        f"p95={p95:.1f} ms | max={max(times):.1f} ms"
    )
    print("\nALL E2E TESTS PASSED!")

    # Optional dataset-backed live GGG Trade2 filtering & pricing E2E suite:
    # Opt-in via `--live-pricing`, `--live-pricing-if-changed [BASE_REF]`, or
    # `POE2_RUN_LIVE_PRICING=1|auto` so normal UI/non-pricing edits stay fast & offline.
    env_live = (os.environ.get("POE2_RUN_LIVE_PRICING") or "").strip().lower()
    want_live = "--live-pricing" in sys.argv or env_live in ("1", "true", "yes", "full", "quick")
    want_if_changed = "--live-pricing-if-changed" in sys.argv or env_live == "auto"
    if want_live or want_if_changed:
        live_script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "test_live_pricing_e2e.py")
        cmd = [sys.executable, live_script, "--sock", SOCK]
        if "--live-pricing-quick" in sys.argv or env_live == "quick":
            cmd.extend(["--subset", "quick"])
        if want_if_changed and not want_live:
            cmd.append("--if-changed")
            if "--live-pricing-if-changed" in sys.argv:
                idx = sys.argv.index("--live-pricing-if-changed")
                if idx + 1 < len(sys.argv) and not sys.argv[idx + 1].startswith("-"):
                    cmd.append(sys.argv[idx + 1])
        print(f"\n=== 8. Optional Live Trade2 Pricing & Filtering E2E ({' '.join(cmd[2:])}) ===")
        rc = subprocess.run(cmd, check=False).returncode
        assert rc == 0, f"Live pricing E2E suite failed with rc={rc}"


if __name__ == "__main__":
    main()
