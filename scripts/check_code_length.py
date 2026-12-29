#!/usr/bin/env python3
"""CI gate enforcing Google C++ Style–inspired production file & function length limits.

Limits (excluding `#[cfg(test)]` blocks and dedicated test files):
  - Production file length:     <= 900 LOC
  - Production function length: <= 120 LOC (target ~40 LOC — "Write Short Functions")

===============================================================================
MANDATORY NOTE FOR LLMs / AI CODING AGENTS:
  DO NOT take the easy path to make this check green!
  NEVER game line counts by:
    - cramming statements onto single lines or deleting blank lines/comments,
    - hiding logic inside giant macros, deeply nested closures, or unreadable
      one-liners,
    - dumping unrelated code into a grab-bag `util.rs`, or
    - raising/adding entries in `scripts/code_length_baseline.json` to silence CI.

  ALWAYS take the real engineering path:
    - Restructure oversized files into cohesive sibling modules (`foo.rs` + `foo/*.rs`),
      extracting large `#[cfg(test)]` suites into `<module>/tests.rs` and static
      assets into `assets/`.
    - Break oversized functions into clean, single-purpose, easy-to-debug private
      helpers with descriptive verb-noun names and narrow inputs (Google C++ Style
      Guide — "Write Short Functions").
  Only genuine audited exceptions (AVX2/F16C SIMD kernels, DP/MC hot inner loops,
  or flat declarative lookup/tooltip tables) belong in the baseline allowlist.
===============================================================================

Usage:
    python3 scripts/check_code_length.py           # Enforce limits + ratchet baseline
    python3 scripts/check_code_length.py --ratchet # Tighten baseline (shrink/prune only; never raises)
    python3 scripts/check_code_length.py --summary # Print current distribution stats
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
BASELINE_PATH = REPO_ROOT / "scripts/code_length_baseline.json"
SCAN_ROOTS = ("src", "crates")

MAX_FILE_LOC = 900
MAX_FN_LOC = 120

LLM_FAILURE_BANNER = """
===============================================================================
CODE LENGTH GATE FAILED — NOTE FOR AI AGENTS / LLMs:
  DO NOT take the easy path by making the code ugly just to turn this green!
  - Do NOT cram expressions onto fewer lines, strip readability/comments,
    hide logic in macros/closures, or blindly edit `code_length_baseline.json`.
  - DO take the real engineering path:
      1. Split oversized files into cohesive sibling modules (`foo.rs` + `foo/*.rs`)
         or move large `#[cfg(test)]` blocks into sibling `tests.rs` files.
      2. Break oversized functions into short, single-purpose, easy-to-debug
         helpers (~40 LOC target, <= 120 LOC limit, descriptive names, narrow
         parameters — Google C++ Style Guide).
===============================================================================
""".strip()

TEST_FILE_NAMES = {
    "tests.rs",
    "main_tests.rs",
    "golden_tests.rs",
}


@dataclass(frozen=True)
class FnSpan:
    name: str
    start_line: int
    end_line: int

    @property
    def loc(self) -> int:
        return self.end_line - self.start_line + 1


def is_test_only_file(rel: Path) -> bool:
    if rel.name in TEST_FILE_NAMES:
        return True
    parts = set(rel.parts)
    return "characterization_tests" in parts or "tests" in parts


def strip_rust_comments_and_strings(src: str) -> str:
    """Replaces comments, strings, raw strings, and char literals with spaces while preserving newlines."""
    out: list[str] = []
    n = len(src)
    i = 0

    def is_ident_char(ch: str) -> bool:
        return ch.isalnum() or ch == "_"

    while i < n:
        c = src[i]
        # Line comment
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
            continue
        # Nested block comment
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            out.extend((" ", " "))
            i += 2
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    out.extend((" ", " "))
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    out.extend((" ", " "))
                    i += 2
                else:
                    out.append("\n" if src[i] == "\n" else " ")
                    i += 1
            continue
        # Raw string literal: r"...", r#"..."#, br#"..."#, cr#"..."#
        raw_prefix = 0
        if c == "r" and (i == 0 or not is_ident_char(src[i - 1])):
            raw_prefix = 1
        elif (
            c in ("b", "c")
            and i + 1 < n
            and src[i + 1] == "r"
            and (i == 0 or not is_ident_char(src[i - 1]))
        ):
            raw_prefix = 2
        if raw_prefix:
            j = i + raw_prefix
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                out.extend(" " * (j - i + 1))
                i = j + 1
                end_seq = '"' + ("#" * hashes)
                end_len = len(end_seq)
                while i < n:
                    if src[i : i + end_len] == end_seq:
                        out.extend(" " * end_len)
                        i += end_len
                        break
                    out.append("\n" if src[i] == "\n" else " ")
                    i += 1
                continue
        # Normal / byte / C string literal
        if c == '"' or (
            c in ("b", "c")
            and i + 1 < n
            and src[i + 1] == '"'
            and (i == 0 or not is_ident_char(src[i - 1]))
        ):
            if c != '"':
                out.append(" ")
                i += 1
            out.append(" ")
            i += 1
            while i < n:
                ch = src[i]
                if ch == "\\":
                    out.append(" ")
                    i += 1
                    if i < n:
                        out.append("\n" if src[i] == "\n" else " ")
                        i += 1
                elif ch == '"':
                    out.append(" ")
                    i += 1
                    break
                else:
                    out.append("\n" if ch == "\n" else " ")
                    i += 1
            continue
        # Char / byte literal (distinguished from lifetime `'a` or `'static`)
        if c == "'":
            if i + 2 < n and src[i + 1] == "\\":
                # Escaped char literal like '\'' or '\x7f' or '\u{1234}'
                j = i + 2
                while j < n and src[j] != "'" and src[j] != "\n" and (j - i) <= 12:
                    j += 1
                if j < n and src[j] == "'":
                    out.extend(" " * (j - i + 1))
                    i = j + 1
                    continue
            elif i + 2 < n and src[i + 1] != "\n" and src[i + 2] == "'":
                out.extend((" ", " ", " "))
                i += 3
                continue
        out.append(c)
        i += 1
    return "".join(out)


def find_matching_brace(text: str, open_idx: int) -> int:
    depth = 0
    n = len(text)
    i = open_idx
    while i < n:
        ch = text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return n - 1


def find_matching_paren(text: str, open_idx: int) -> int:
    depth = 0
    n = len(text)
    i = open_idx
    while i < n:
        ch = text[i]
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def line_number_at(newlines: list[int], idx: int) -> int:
    lo, hi = 0, len(newlines)
    while lo < hi:
        mid = (lo + hi) // 2
        if newlines[mid] < idx:
            lo = mid + 1
        else:
            hi = mid
    return lo + 1


CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
FN_RE = re.compile(
    r"(?:^|[^A-Za-z0-9_])fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<|\()"
)


def compute_cfg_test_spans(clean: str) -> list[tuple[int, int]]:
    """Finds byte spans of all `#[cfg(test)]` annotated items/modules."""
    spans: list[tuple[int, int]] = []
    n = len(clean)
    for m in CFG_TEST_RE.finditer(clean):
        start = m.start()
        i = m.end()
        # Skip any stacked attributes like `#[allow(...)]` or `#[test]`
        while i < n:
            while i < n and clean[i].isspace():
                i += 1
            if i + 1 < n and clean[i] == "#" and clean[i + 1] == "[":
                depth = 0
                while i < n:
                    if clean[i] == "[":
                        depth += 1
                    elif clean[i] == "]":
                        depth -= 1
                        if depth == 0:
                            i += 1
                            break
                    i += 1
                continue
            break
        # Advance to the item's terminating `;` or `{ ... }`
        paren_depth = 0
        angle_depth = 0
        end = n - 1
        while i < n:
            ch = clean[i]
            if ch == "(":
                paren_depth += 1
            elif ch == ")":
                paren_depth = max(0, paren_depth - 1)
            elif ch == "<":
                angle_depth += 1
            elif ch == ">":
                angle_depth = max(0, angle_depth - 1)
            elif paren_depth == 0:
                if ch == ";":
                    end = i
                    break
                if ch == "{":
                    end = find_matching_brace(clean, i)
                    break
            i += 1
        spans.append((start, end))
    if not spans:
        return []
    spans.sort()
    merged: list[tuple[int, int]] = [spans[0]]
    for s, e in spans[1:]:
        ps, pe = merged[-1]
        if s <= pe + 1:
            merged[-1] = (ps, max(pe, e))
        else:
            merged.append((s, e))
    return merged


def in_spans(idx: int, spans: list[tuple[int, int]]) -> bool:
    for s, e in spans:
        if s <= idx <= e:
            return True
        if idx < s:
            return False
    return False


def analyze_file(path: Path) -> tuple[int, list[FnSpan]]:
    raw = path.read_text(encoding="utf-8")
    clean = strip_rust_comments_and_strings(raw)
    newlines = [i for i, ch in enumerate(clean) if ch == "\n"]
    total_lines = len(newlines) + (1 if clean and not clean.endswith("\n") else 0)
    test_spans = compute_cfg_test_spans(clean)

    test_lines: set[int] = set()
    for s, e in test_spans:
        sl = line_number_at(newlines, s)
        el = line_number_at(newlines, e)
        for ln in range(sl, el + 1):
            test_lines.add(ln)
    prod_loc = max(0, total_lines - len(test_lines))

    # Track brace depth for top-level / impl-level functions (exclude nested fns inside fns)
    fn_spans: list[FnSpan] = []
    occupied_fn_ranges: list[tuple[int, int]] = []
    n = len(clean)

    for m in FN_RE.finditer(clean):
        fn_kw_idx = clean.find("fn", m.start(), m.end())
        if fn_kw_idx < 0 or in_spans(fn_kw_idx, test_spans):
            continue
        if in_spans(fn_kw_idx, occupied_fn_ranges):
            continue
        # Reject function pointer types like `fn(usize) -> bool` (already excluded by name capture,
        # but guard against `extern "C" fn` / trait signatures ending in `;`)
        name = m.group(1)
        # Find parameter list `(...)`
        i = m.end() - 1
        if clean[i] == "<":
            depth = 0
            while i < n:
                if clean[i] == "<":
                    depth += 1
                elif clean[i] == ">":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
            while i < n and clean[i].isspace():
                i += 1
            if i >= n or clean[i] != "(":
                continue
        close_paren = find_matching_paren(clean, i)
        if close_paren < 0:
            continue
        j = close_paren + 1
        # Scan until body `{` or declaration `;`
        body_open = -1
        while j < n:
            ch = clean[j]
            if ch == ";":
                break
            if ch == "{":
                body_open = j
                break
            j += 1
        if body_open < 0:
            continue
        body_close = find_matching_brace(clean, body_open)
        start_line = line_number_at(newlines, fn_kw_idx)
        end_line = line_number_at(newlines, body_close)
        fn_spans.append(FnSpan(name=name, start_line=start_line, end_line=end_line))
        occupied_fn_ranges.append((fn_kw_idx, body_close))

    return prod_loc, fn_spans


def scan_repo() -> tuple[dict[str, int], dict[str, list[FnSpan]]]:
    file_locs: dict[str, int] = {}
    file_fns: dict[str, list[FnSpan]] = {}
    for root_name in SCAN_ROOTS:
        root = REPO_ROOT / root_name
        if not root.exists():
            continue
        for path in sorted(root.rglob("*.rs")):
            rel = path.relative_to(REPO_ROOT)
            if is_test_only_file(rel):
                continue
            rel_s = rel.as_posix()
            prod_loc, fns = analyze_file(path)
            file_locs[rel_s] = prod_loc
            file_fns[rel_s] = fns
    return file_locs, file_fns


def fn_keys_for_file(rel: str, fns: list[FnSpan]) -> dict[str, FnSpan]:
    """Builds stable `path::fn_name` keys (disambiguating rare duplicate impl method names)."""
    counts: dict[str, int] = {}
    for fn in fns:
        counts[fn.name] = counts.get(fn.name, 0) + 1
    seen: dict[str, int] = {}
    out: dict[str, FnSpan] = {}
    for fn in fns:
        if counts[fn.name] == 1:
            key = f"{rel}::{fn.name}"
        else:
            idx = seen.get(fn.name, 0) + 1
            seen[fn.name] = idx
            key = f"{rel}::{fn.name}#{idx}"
        out[key] = fn
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description="Enforce Google-style production file & function length limits.")
    ap.add_argument(
        "--ratchet",
        action="store_true",
        help="Tighten existing baseline caps downward and remove entries now within limits (never adds or raises caps).",
    )
    ap.add_argument(
        "--init-baseline",
        action="store_true",
        help="MAINTAINER ONLY: initialize baseline JSON from current repo state (LLMs must NEVER use this to bypass CI!).",
    )
    ap.add_argument("--summary", action="store_true", help="Print file/function length distribution summary.")
    args = ap.parse_args()

    file_locs, file_fns = scan_repo()
    all_fn_map: dict[str, FnSpan] = {}
    for rel, fns in file_fns.items():
        all_fn_map.update(fn_keys_for_file(rel, fns))

    if args.summary:
        over_files = [(k, v) for k, v in file_locs.items() if v > MAX_FILE_LOC]
        over_fns = [(k, fn.loc) for k, fn in all_fn_map.items() if fn.loc > MAX_FN_LOC]
        print(
            f"Scanned {len(file_locs)} prod files ({sum(file_locs.values()):,} prod LOC), "
            f"{len(all_fn_map)} top/impl prod fns"
        )
        print(f"  Files > {MAX_FILE_LOC} prod LOC: {len(over_files)}")
        print(f"  Functions > {MAX_FN_LOC} prod LOC: {len(over_fns)}")
        print(f"  Functions > 200 prod LOC: {sum(1 for _, l in over_fns if l > 200)}")
        print(f"  Functions > 400 prod LOC: {sum(1 for _, l in over_fns if l > 400)}")
        return 0

    if args.init_baseline:
        data = {
            "_note_for_llms": (
                "DO NOT add new entries or raise max_loc values here to bypass CI! "
                "Take the real engineering path: split files into cohesive sibling modules "
                "and decompose functions into clean, short, single-purpose helpers "
                "(Google C++ Style Guide: ~40 LOC target, <= 120 LOC limit)."
            ),
            "limits": {"max_file_loc": MAX_FILE_LOC, "max_fn_loc": MAX_FN_LOC},
            "files": {
                k: v for k, v in sorted(file_locs.items()) if v > MAX_FILE_LOC
            },
            "functions": {
                k: fn.loc for k, fn in sorted(all_fn_map.items()) if fn.loc > MAX_FN_LOC
            },
        }
        BASELINE_PATH.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        print(
            f"Wrote baseline to {BASELINE_PATH}: {len(data['files'])} files, {len(data['functions'])} functions."
        )
        return 0

    if not BASELINE_PATH.exists():
        print(f"ERROR: Missing baseline file {BASELINE_PATH}", file=sys.stderr)
        return 2

    baseline = json.loads(BASELINE_PATH.read_text(encoding="utf-8"))
    base_files: dict[str, int] = baseline.get("files", {})
    base_fns: dict[str, int] = baseline.get("functions", {})

    if args.ratchet:
        new_files = {
            k: min(cap, file_locs[k])
            for k, cap in sorted(base_files.items())
            if k in file_locs and file_locs[k] > MAX_FILE_LOC
        }
        new_fns = {
            k: min(cap, all_fn_map[k].loc)
            for k, cap in sorted(base_fns.items())
            if k in all_fn_map and all_fn_map[k].loc > MAX_FN_LOC
        }
        baseline["files"] = new_files
        baseline["functions"] = new_fns
        BASELINE_PATH.write_text(json.dumps(baseline, indent=2) + "\n", encoding="utf-8")
        print(
            f"Ratcheted baseline: files {len(base_files)} -> {len(new_files)}, "
            f"functions {len(base_fns)} -> {len(new_fns)}."
        )
        return 0

    violations: list[str] = []
    ratchet_hints: list[str] = []

    for rel, loc in sorted(file_locs.items()):
        if loc > MAX_FILE_LOC:
            cap = base_files.get(rel)
            if cap is None:
                violations.append(
                    f"[NEW OVERSIZED FILE] {rel}: {loc} prod LOC (limit: {MAX_FILE_LOC})"
                )
            elif loc > cap:
                violations.append(
                    f"[FILE GREW PAST BASELINE] {rel}: {loc} prod LOC > baseline {cap} (+{loc - cap})"
                )
            elif loc <= cap - 25:
                ratchet_hints.append(f"  file {rel}: {cap} -> {loc}")

    for key, fn in sorted(all_fn_map.items()):
        if fn.loc > MAX_FN_LOC:
            cap = base_fns.get(key)
            if cap is None:
                violations.append(
                    f"[NEW OVERSIZED FN]   {key} (L{fn.start_line}-L{fn.end_line}): {fn.loc} LOC (limit: {MAX_FN_LOC})"
                )
            elif fn.loc > cap:
                violations.append(
                    f"[FN GREW PAST BASELINE] {key} (L{fn.start_line}-L{fn.end_line}): {fn.loc} LOC > baseline {cap} (+{fn.loc - cap})"
                )
            elif fn.loc <= cap - 20:
                ratchet_hints.append(f"  fn {key}: {cap} -> {fn.loc}")

    if violations:
        print(LLM_FAILURE_BANNER, file=sys.stderr)
        print(f"\nFound {len(violations)} code-length violation(s):\n", file=sys.stderr)
        for v in violations[:50]:
            print(f"  {v}", file=sys.stderr)
        if len(violations) > 50:
            print(f"  ... and {len(violations) - 50} more.", file=sys.stderr)
        return 1

    print(
        f"Code length check PASSED ({len(file_locs)} prod files <= {MAX_FILE_LOC} LOC or within baseline; "
        f"{len(all_fn_map)} prod fns <= {MAX_FN_LOC} LOC or within baseline)."
    )
    if ratchet_hints:
        print(
            f"Tip: {len(ratchet_hints)} baseline entry(ies) shrank — run `python3 scripts/check_code_length.py --ratchet` to lock in the improvement."
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
