#!/usr/bin/env python3
"""Comprehensive E2E test & performance benchmark for poe2-pob-overlay v0.5.1."""
import json
import os
import shutil
import socket
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request

SOCK = os.path.join(
    os.environ.get("XDG_RUNTIME_DIR") or f"/tmp/poe2-pob-overlay-{os.getuid()}",
    "pob-overlay.sock",
)
TRADE_PORT = int(os.environ.get("POE2_OVERLAY_HTTP_PORT", "47621"))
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


def has_niri_ipc():
    if not shutil.which("niri") or not os.environ.get("NIRI_SOCKET"):
        return False
    res = subprocess.run(
        ["niri", "msg", "-j", "focused-window"],
        capture_output=True,
        text=True,
    )
    return res.returncode == 0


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
    for name, raw in SAMPLES.items():
        r = rpc({"action": "compare", "item_text": raw, "show_ui": False})
        assert r.get("ok"), f"{name} failed: {r}"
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
        print(
            f"  {name:18s} -> {best['badge']:16s} [{best['decision']:8s}] [{best['slot']:8s}] "
            f"({r['elapsed_ms']:5.1f} ms) DPS:{d['dps_pct']:+6.1f}% EHP:{d['ehp_pct']:+6.1f}% "
            f"MaxHit:{d['old_worst_max_hit']:.0f}->{d['new_worst_max_hit']:.0f}"
        )
        top3 = [(a["affix_type"], a["tier"], a["priority"], a.get("mod_tier"), a["text"][:36]) for a in affs[:3]]
        print(f"     Top affixes: {top3}")
        if best.get("guide_match"):
            print(f"     Guide match: {best['guide_match']['match_pct']}% — {best['guide_match']['summary']}")

        if name == "shield_wall_shield":
            pot = best.get("potential")
            assert pot is not None, f"Q0 uncorrupted shield should populate potential, got: {best}"
            assert "Q20" in str(pot.get("label", "")).upper(), f"Expected Q20 potential label, got: {pot}"
            print(
                f"     Potential: {pot['label']} DPS:{pot['dps_pct']:+.1f}% "
                f"EHP:{pot['ehp_pct']:+.1f}% Arm:{pot['armour_new']:.0f}"
            )
        elif name == "crossbow_incompat":
            assert best["decision"] == "unusable", f"crossbow_incompat should be unusable, got {best['decision']}"
            assert any(b.startswith("!") for b in best["blockers"]), (
                f"crossbow_incompat should have a hard '!' blocker, got {best['blockers']}"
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

    print("\n=== 4. Waystone Risk Scanner ===")
    ws_res = rpc({"action": "compare", "item_text": WAYSTONE_T15_RISKY, "show_ui": False})
    assert ws_res.get("ok"), f"waystone compare failed: {ws_res}"
    ws = ws_res.get("waystone")
    assert ws is not None, f"waystone report missing from response: {ws_res}"
    assert ws.get("decision") in ("analyze", "unusable"), (
        f"risky waystone decision should be analyze/unusable, got: {ws}"
    )
    flagged = [m for m in ws.get("mods", []) if m.get("severity") in ("brick", "warn")]
    flagged_blob = " | ".join(
        f"{m.get('text', '')} ({m.get('reason', '')})" for m in flagged
    ).lower()
    assert ("maximum resist" in flagged_blob or "max res" in flagged_blob), (
        f"waystone scanner missed -max res: {flagged}"
    )
    assert "armour" in flagged_blob, (
        f"waystone scanner missed less armour: {flagged}"
    )
    print(f"  Waystone T{ws.get('tier')} -> {ws.get('verdict')} [{ws.get('decision')}] ({len(flagged)} flagged mods)")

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
        for raw in SAMPLES.values():
            t0 = time.perf_counter()
            r = rpc({"action": "compare", "item_text": raw, "show_ui": False})
            assert r.get("ok")
            times.append((time.perf_counter() - t0) * 1000.0)
    times.sort()
    p50 = statistics.median(times)
    p95 = times[int(len(times) * 0.95)]
    print(
        f"  min={min(times):.1f} ms | p50={p50:.1f} ms | mean={statistics.mean(times):.1f} ms | "
        f"p95={p95:.1f} ms | max={max(times):.1f} ms"
    )
    print("\nALL E2E TESTS PASSED!")


if __name__ == "__main__":
    main()
