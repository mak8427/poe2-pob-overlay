#!/usr/bin/env python3
"""Optional live GGG Trade2 filtering & pricing E2E suite backed by real PoE 2 dataset items.

Loads 33 explanatory real-dataset + regression cases from
`tests/fixtures/live_pricing_dataset_cases.json` and exercises the live daemon
`{"action": "price", ...}` RPC end-to-end against real GGG Trade2 filtering,
exact `?q=` URL encoding, per-listing `listing_url` generation, economy routing,
and market valuation sanity bounds.

Because this suite makes live, rate-paced GGG Trade2 API calls (~25s for `--subset quick`,
~85s for `--subset full`), it is OPTIONAL by default and supports `--if-changed [BASE_REF]`
so CI / developers only run it when pricing, filtering, or profit-craft files changed.

Examples:
    # Run ONLY if pricing/filter/trade files changed in working tree or vs HEAD~1:
    python3 tests/test_live_pricing_e2e.py --if-changed

    # Run fast 12-item smoke subset (all key archetypes + Armageddon Salvation):
    python3 tests/test_live_pricing_e2e.py --subset quick

    # Run all 33 real-dataset + edge cases:
    python3 tests/test_live_pricing_e2e.py --subset full

    # Dry-run validate fixture JSON & git path-change detection (0 network calls):
    python3 tests/test_live_pricing_e2e.py --dry-run
"""
import argparse
import json
import os
import re
import socket
import subprocess
import sys
import time
import urllib.parse
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
FIXTURES_PATH = REPO_ROOT / "tests/fixtures/live_pricing_dataset_cases.json"
DEFAULT_SOCK = Path(
    os.environ.get("XDG_RUNTIME_DIR") or f"/tmp/poe2-pob-overlay-{os.getuid()}"
) / "pob-overlay.sock"

DEFAULT_WATCHED_PATHS = (
    "crates/poe2-price/",
    "crates/poe2-craft/src/profit/",
    "crates/poe2-core/src/types.rs",
    "assets/pricing/",
    "tests/fixtures/live_pricing_dataset_cases.json",
    "tests/test_live_pricing_e2e.py",
)


def git_changed_files(base_ref: str | None) -> list[str]:
    """Returns repo-relative paths modified in working tree, index, or since `base_ref`."""
    changed: set[str] = set()
    cmds = [
        ["git", "diff", "--name-only"],
        ["git", "diff", "--cached", "--name-only"],
        ["git", "ls-files", "--others", "--exclude-standard"],
    ]
    if base_ref:
        cmds.append(["git", "diff", "--name-only", f"{base_ref}...HEAD"])
    for cmd in cmds:
        try:
            res = subprocess.run(
                cmd,
                cwd=str(REPO_ROOT),
                capture_output=True,
                text=True,
                check=False,
            )
            if res.returncode == 0:
                for ln in res.stdout.splitlines():
                    p = ln.strip()
                    if p:
                        changed.add(p)
        except OSError:
            pass
    # If working tree is completely clean and no explicit base_ref was given, check HEAD~1..HEAD.
    if not changed and not base_ref:
        try:
            res = subprocess.run(
                ["git", "diff", "--name-only", "HEAD~1..HEAD"],
                cwd=str(REPO_ROOT),
                capture_output=True,
                text=True,
                check=False,
            )
            if res.returncode == 0:
                for ln in res.stdout.splitlines():
                    p = ln.strip()
                    if p:
                        changed.add(p)
        except OSError:
            pass
    return sorted(changed)


def matching_watched_files(changed: list[str], watched: list[str]) -> list[str]:
    hits = []
    for path in changed:
        for pat in watched:
            if pat.endswith("/") and path.startswith(pat):
                hits.append(path)
                break
            if path == pat:
                hits.append(path)
                break
    return sorted(set(hits))


def rpc_price(sock_path: Path, item_text: str, options: dict | None = None, league: str | None = None, timeout: float = 45.0) -> dict:
    payload: dict = {"action": "price", "item_text": item_text}
    if options is not None:
        payload["options"] = options
    if league:
        payload["league"] = league
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(timeout)
        s.connect(str(sock_path))
        s.sendall(json.dumps(payload).encode("utf-8"))
        s.shutdown(socket.SHUT_WR)
        chunks = []
        while True:
            b = s.recv(65536)
            if not b:
                break
            chunks.append(b)
    return json.loads(b"".join(chunks).decode("utf-8"))


def cli_price(bin_path: Path, item_text: str, timeout: float = 45.0) -> dict:
    res = subprocess.run(
        [str(bin_path), "price", "-"],
        input=item_text,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    out = res.stdout.strip()
    if not out:
        raise RuntimeError(f"CLI price returned empty output (rc={res.returncode}): {res.stderr.strip()}")
    return json.loads(out)


def decode_trade_url_query(url: str) -> tuple[bool, dict | None, str | None]:
    """Validates a PoE 2 Trade URL and decodes its `?q=` JSON payload if present."""
    if not isinstance(url, str) or not url.startswith("https://www.pathofexile.com/trade2/search/poe2/"):
        return False, None, f"unexpected trade_url prefix: {url!r}"
    parsed = urllib.parse.urlparse(url)
    qs = urllib.parse.parse_qs(parsed.query)
    if "q" not in qs or not qs["q"]:
        return True, None, None
    try:
        q_obj = json.loads(qs["q"][0])
        if not isinstance(q_obj, dict):
            return False, None, "?q= JSON is not an object"
        return True, q_obj, None
    except json.JSONDecodeError as e:
        return False, None, f"invalid ?q= JSON: {e}"


def extract_retry_secs(err: str) -> int | None:
    m = re.search(r"retry in (\d+)s", err or "", re.IGNORECASE)
    return int(m.group(1)) if m else None


def evaluate_case(case: dict, est: dict) -> list[str]:
    """Runs all declarative filter, URL, listing, and market valuation assertions for `case`."""
    failures: list[str] = []
    asserts = case.get("assertions") or {}

    ok = bool(est.get("ok"))
    source = str(est.get("source") or "")
    err = est.get("error")
    fair = float(est.get("fair_ex") or 0.0)
    quick = float(est.get("quick_sell_ex") or 0.0)
    patient = float(est.get("patient_ex") or 0.0)
    div_rate = float(est.get("divine_ex_rate") or 0.0)
    total_matches = int(est.get("total_matches") or 0)
    comp_count = int(est.get("comp_count") or 0)
    active_filters = est.get("active_filters") or []
    comps = est.get("comps") or []
    trade_url = est.get("trade_url") or ""

    if asserts.get("expect_ok", True) and not ok:
        failures.append(f"expected ok=True, got ok=False (source={source!r}, error={err!r})")
        return failures

    if ok:
        if not (fair > 0.0 and quick > 0.0 and patient > 0.0):
            failures.append(f"non-positive prices: quick={quick}, fair={fair}, patient={patient}")
        if quick > fair * 1.01 + 1e-6 or fair > patient * 1.01 + 1e-6:
            failures.append(f"broken price ordering: quick={quick:.3f}, fair={fair:.3f}, patient={patient:.3f}")
        if div_rate < 10.0:
            failures.append(f"suspicious divine_ex_rate={div_rate}")

    if "expect_source_in" in asserts:
        allowed = asserts["expect_source_in"]
        if source not in allowed:
            failures.append(f"source={source!r} not in {allowed} (error={err!r})")
    elif case.get("category") != "currency" and not asserts.get("allow_offline_fallback", False):
        if err:
            failures.append(f"live Trade2 case degraded with error={err!r} (source={source!r})")
        elif source not in ("trade2-comps", "cache"):
            # `source == "offline-model"` with `error is None` and real fetched comps (`m > 0, c > 0`)
            # is intentional `q_gate` protection on broad 10k-match queries; fail if 0 live comps fetched!
            if not (source == "offline-model" and total_matches > 0 and comp_count > 0):
                failures.append(
                    f"live Trade2 case fell back to source={source!r} without live comps "
                    f"(m={total_matches}, c={comp_count}, error={err!r})"
                )

    if "expect_stack_size" in asserts:
        got_stack = est.get("stack_size")
        if got_stack != asserts["expect_stack_size"]:
            failures.append(f"stack_size={got_stack!r} != expected {asserts['expect_stack_size']!r}")

    # Filter checks (applies to non-economy Trade2 searches)
    enabled_filters = [f for f in active_filters if f.get("enabled")]
    enabled_stat_filters = [
        f for f in enabled_filters
        if not str(f.get("id") or "").startswith(("req.", "type.", "misc."))
        and not str(f.get("id") or "").endswith("#max")
    ]
    if "max_enabled_stat_filters" in asserts:
        cap = int(asserts["max_enabled_stat_filters"])
        if len(enabled_stat_filters) > cap:
            labels = [f"{f.get('id')}({f.get('label')})" for f in enabled_stat_filters]
            failures.append(f"enabled {len(enabled_stat_filters)} stat filters > cap {cap}: {labels}")

    if "must_enable_any_filter_substr" in asserts and active_filters:
        needles = [n.lower() for n in asserts["must_enable_any_filter_substr"]]
        hay = " | ".join(
            f"{f.get('id', '')} {f.get('label', '')}".lower()
            for f in enabled_filters
        )
        if not any(n in hay for n in needles):
            enabled_lbls = [f.get("label") or f.get("id") for f in enabled_filters]
            failures.append(f"none of expected filters {needles} enabled; got {enabled_lbls}")

    if "must_not_enable_filter_substr" in asserts and active_filters:
        forbidden = [n.lower() for n in asserts["must_not_enable_filter_substr"]]
        for f in enabled_filters:
            entry = f"{f.get('id', '')} {f.get('label', '')}".lower()
            for bad in forbidden:
                if bad in entry:
                    failures.append(
                        f"forbidden filter {bad!r} was auto-enabled: {f.get('id')}({f.get('label')})"
                    )

    # Ensure no raw rune markers leaked into enabled filter labels
    for f in enabled_filters:
        lbl = str(f.get("label") or "").lower()
        if "(rune)" in lbl or "bonded:" in lbl:
            failures.append(f"rune mod leaked into enabled filter: {f}")

    # Trade URL & exact ?q= JSON checks
    q_obj = None
    if asserts.get("expect_valid_trade_url"):
        url_ok, q_obj, url_err = decode_trade_url_query(trade_url)
        if not url_ok:
            failures.append(f"invalid trade_url: {url_err}")
        elif source in ("trade2-comps", "cache") and q_obj is not None:
            sort_obj = q_obj.get("sort")
            if sort_obj != {"price": "asc"}:
                failures.append(f"trade_url ?q= sort={sort_obj!r} != {{'price': 'asc'}}")

    if q_obj is not None:
        q_inner = q_obj.get("query") or {}
        q_filters = q_inner.get("filters") or {}
        type_f = (q_filters.get("type_filters") or {}).get("filters") or {}
        req_f = (q_filters.get("req_filters") or {}).get("filters") or {}
        misc_f = (q_filters.get("misc_filters") or {}).get("filters") or {}

        if asserts.get("expect_req_lvl_max"):
            lvl_max = (req_f.get("lvl") or {}).get("max")
            if lvl_max is None or float(lvl_max) > 65:
                failures.append(f"expected campaign req_filters.lvl.max <= 65 in ?q=, got {req_f!r}")

        if "expect_query_rarity" in asserts:
            got_rar = (type_f.get("rarity") or {}).get("option")
            if got_rar != asserts["expect_query_rarity"]:
                failures.append(f"?q= rarity={got_rar!r} != expected {asserts['expect_query_rarity']!r}")

        if "expect_query_type" in asserts:
            got_type = q_inner.get("type")
            if got_type != asserts["expect_query_type"]:
                failures.append(f"?q= type={got_type!r} != expected {asserts['expect_query_type']!r}")

        if "expect_query_name" in asserts:
            got_name = q_inner.get("name")
            if got_name != asserts["expect_query_name"]:
                failures.append(f"?q= name={got_name!r} != expected {asserts['expect_query_name']!r}")

        if "expect_query_category" in asserts:
            got_cat = (type_f.get("category") or {}).get("option")
            if got_cat != asserts["expect_query_category"]:
                failures.append(f"?q= category={got_cat!r} != expected {asserts['expect_query_category']!r}")

        if asserts.get("expect_ilvl_filter"):
            has_ilvl = ("ilvl" in type_f and type_f["ilvl"].get("min") is not None) or (
                "ilvl" in misc_f and misc_f["ilvl"].get("min") is not None
            )
            if not has_ilvl:
                failures.append(f"expected ilvl min filter in ?q=, got type_f={type_f!r}, misc_f={misc_f!r}")

    # Per-listing detail URLs (`↗` button in TOP COMPARABLE LISTINGS)
    if asserts.get("expect_valid_listing_urls") and comps:
        missing_urls = 0
        bad_urls = 0
        for c in comps:
            lurl = c.get("listing_url")
            if not lurl:
                missing_urls += 1
                continue
            lok, lq, _ = decode_trade_url_query(lurl)
            if not lok or not isinstance(lq, dict):
                bad_urls += 1
                continue
            tf = (((lq.get("query") or {}).get("filters") or {}).get("trade_filters") or {}).get("filters") or {}
            if not ((tf.get("account") or {}).get("input") and tf.get("price")):
                bad_urls += 1
        if missing_urls > 0 or bad_urls > 0:
            failures.append(f"comp listing_urls broken: missing={missing_urls}, malformed={bad_urls} (of {len(comps)})")

    if "min_total_matches" in asserts and total_matches < int(asserts["min_total_matches"]):
        failures.append(f"total_matches={total_matches} < min {asserts['min_total_matches']}")

    if "min_comps" in asserts and comp_count < int(asserts["min_comps"]):
        failures.append(f"comp_count={comp_count} < min {asserts['min_comps']}")

    if "price_min_ex" in asserts and fair < float(asserts["price_min_ex"]):
        failures.append(f"fair_ex={fair:.2f} < min {asserts['price_min_ex']} Ex")

    if "price_max_ex" in asserts and fair > float(asserts["price_max_ex"]):
        failures.append(f"fair_ex={fair:.2f} > max {asserts['price_max_ex']} Ex")

    return failures


def main() -> int:
    ap = argparse.ArgumentParser(description="Optional real-dataset live Trade2 pricing & filter E2E suite.")
    ap.add_argument("--fixtures", default=str(FIXTURES_PATH), help="Path to fixture JSON")
    ap.add_argument("--subset", choices=("quick", "full"), default="full", help="quick (~12 cases) or full (all 33 cases)")
    ap.add_argument("--category", default="", help="Filter cases by category prefix (e.g. weapon.bow, armour.)")
    ap.add_argument("--case", default="", help="Run only cases whose id contains this substring")
    ap.add_argument("--max-items", type=int, default=0, help="Cap number of cases executed (0 = all)")
    ap.add_argument("--pace-secs", type=float, default=2.2, help="Minimum pause between live Trade2 queries")
    ap.add_argument("--league", default="", help="Override league sent to daemon")
    ap.add_argument("--sock", default=str(DEFAULT_SOCK), help="Daemon Unix socket path")
    ap.add_argument("--standalone-bin", default="", help="Fallback CLI binary if daemon socket is absent")
    ap.add_argument(
        "--if-changed",
        nargs="?",
        const="__AUTO__",
        default=None,
        metavar="BASE_REF",
        help="Skip with exit 0 unless pricing/filtering/trade files changed (working tree or vs BASE_REF).",
    )
    ap.add_argument("--dry-run", action="store_true", help="Validate fixtures and change-detection without querying live API")
    ap.add_argument("--json-report", default="", help="Optional path to save detailed JSON results")
    args = ap.parse_args()

    fixture_data = json.loads(Path(args.fixtures).read_text(encoding="utf-8"))
    watched = fixture_data.get("watched_paths") or list(DEFAULT_WATCHED_PATHS)
    all_cases = fixture_data.get("cases") or []

    if args.if_changed is not None:
        base_ref = None if args.if_changed == "__AUTO__" else args.if_changed
        changed = git_changed_files(base_ref)
        hits = matching_watched_files(changed, watched)
        if not hits:
            print(
                f"[SKIP] No pricing/filtering files changed (checked {len(changed)} changed file(s) against {watched})."
            )
            return 0
        print(f"[RUN] Pricing/filtering files changed ({len(hits)}): {', '.join(hits[:8])}")

    selected = []
    for c in all_cases:
        if args.subset == "quick" and c.get("tier") != "quick":
            continue
        if args.category and not str(c.get("category") or "").startswith(args.category):
            continue
        if args.case and args.case not in c.get("id", ""):
            continue
        selected.append(c)
    if args.max_items > 0:
        selected = selected[: args.max_items]

    if not selected:
        print("No matching cases selected.", file=sys.stderr)
        return 1

    if args.dry_run:
        print(f"[DRY-RUN] Validated {len(selected)}/{len(all_cases)} cases from {args.fixtures}:")
        for c in selected:
            assert c.get("id") and c.get("item_text") and c.get("why"), f"Incomplete case: {c}"
            assert "Item Class:" in c["item_text"] and "Rarity:" in c["item_text"], f"Bad PoE2 clipboard: {c['id']}"
            print(f"  - {c['id']:42s} [{c['tier']:5s}] {c['category']:16s} ref={str(c.get('dataset_ref_ex')):>8s} Ex")
        print("[DRY-RUN] OK")
        return 0

    sock_path = Path(args.sock)
    use_sock = sock_path.exists()
    bin_path = Path(args.standalone_bin) if args.standalone_bin else (REPO_ROOT / "target/release/poe2-pob-overlay")
    if not use_sock and not bin_path.exists():
        print(f"ERROR: Neither daemon socket ({sock_path}) nor binary ({bin_path}) is available.", file=sys.stderr)
        return 2

    mode_desc = f"daemon socket {sock_path}" if use_sock else f"standalone CLI {bin_path}"
    print(f"=== Live Pricing & Filtering E2E Suite ({len(selected)} cases, subset={args.subset}, via {mode_desc}) ===")

    results = []
    passed = 0
    failed = 0
    last_live_ts = 0.0

    for idx, case in enumerate(selected, 1):
        cid = case["id"]
        is_economy = case.get("category") == "currency"
        if not is_economy and last_live_ts > 0:
            elapsed = time.monotonic() - last_live_ts
            if elapsed < args.pace_secs:
                time.sleep(args.pace_secs - elapsed)

        t0 = time.monotonic()
        est = None
        for attempt in range(2):
            try:
                if use_sock:
                    est = rpc_price(
                        sock_path,
                        case["item_text"],
                        options=case.get("options"),
                        league=args.league or None,
                    )
                else:
                    est = cli_price(bin_path, case["item_text"])
            except Exception as e:
                est = {"ok": False, "error": f"RPC exception: {e}", "source": "error"}
                break

            err_s = str(est.get("error") or "")
            retry_s = extract_retry_secs(err_s)
            if retry_s is not None and attempt == 0 and retry_s <= 45:
                print(f"  [PACE] GGG rate-limit notice on {cid}; sleeping {retry_s + 1}s before retry...")
                time.sleep(retry_s + 1)
                continue
            break

        dur_ms = int((time.monotonic() - t0) * 1000)
        if not is_economy and est.get("source") not in ("cache", "poe.ninja", "poe2scout"):
            last_live_ts = time.monotonic()

        errs = evaluate_case(case, est)
        ok_case = len(errs) == 0
        if ok_case:
            passed += 1
        else:
            failed += 1

        fair = float(est.get("fair_ex") or 0.0)
        ref = case.get("dataset_ref_ex")
        ref_str = f"{ref:7.1f} Ex" if isinstance(ref, (int, float)) else "      n/a"
        src = str(est.get("source") or "-")
        matches = int(est.get("total_matches") or 0)
        n_comps = int(est.get("comp_count") or 0)
        en_lbls = [
            f.get("label") or f.get("id")
            for f in (est.get("active_filters") or [])
            if f.get("enabled")
        ]
        tag = "PASS" if ok_case else "FAIL"
        print(
            f"[{idx:02d}/{len(selected):02d}] {tag:4s} {cid:40s} | live={fair:7.2f} Ex | ref={ref_str} | "
            f"src={src:12s} | m={matches:5d} c={n_comps:2d} | {dur_ms:4d}ms | flt={en_lbls[:4]}"
        )
        if not ok_case:
            print(f"         WHY: {case['why']}")
            for e in errs:
                print(f"         ERR: {e}")

        results.append(
            {
                "id": cid,
                "category": case.get("category"),
                "ok": ok_case,
                "failures": errs,
                "why": case.get("why"),
                "dataset_ref_ex": ref,
                "live_fair_ex": fair,
                "quick_sell_ex": est.get("quick_sell_ex"),
                "patient_ex": est.get("patient_ex"),
                "source": src,
                "total_matches": matches,
                "comp_count": n_comps,
                "enabled_filters": en_lbls,
                "trade_url": est.get("trade_url"),
                "elapsed_ms": dur_ms,
                "error": est.get("error"),
            }
        )

    print(f"\n=== Live Pricing E2E Summary: {passed}/{len(selected)} PASSED, {failed} FAILED ===")
    if args.json_report:
        Path(args.json_report).write_text(
            json.dumps({"passed": passed, "failed": failed, "results": results}, indent=2) + "\n",
            encoding="utf-8",
        )
        print(f"Saved JSON report to {args.json_report}")
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
