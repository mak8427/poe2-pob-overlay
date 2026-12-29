# Engineering & PR Playbook (Local)

Operational rules for `poe2-pob-overlay` (Rust 2024 + GTK4/Wayland + PoB2/PoE2), distilled from real engineering reviews and Google C++ Style Guide modularity principles. Keep this file under ~150 lines; only add rules when a mistake repeats twice ("Rule of Two"), and prune anything `rustc`/`clippy` already enforces.

## Workflow (Before Coding -> Before Pushing)
1. **Before writing code (Extend Before Inventing & Single Owner):** Search the entire workspace for the closest existing domain helper, parser, GTK4 primitive, or worker pipeline. If an existing path covers ~70–80% of the job, **extend or promote it** into a shared domain module instead of building a parallel path. Pick **one owner** for any new state (`DaemonState`, typed `Generation<T>`, or widget state—never mirror across boundaries) and choose the coarsest value model that works.
2. **During implementation (Minimal Requested Surface):** Build only the behavior, CLI flag, or UI surface asked for. Treat unrequested extras (speculative knobs, extra fallback states, redundant wrappers) as scope creep, not polish.
3. **Before committing/pushing (Subtraction & Adversarial Diff Pass):** Read the entire `git diff` from scratch in a fresh-context review pass and ask what new file, wrapper struct, cache, or fallback branch can be deleted or collapsed into an existing path.

## Boundaries

### Always
- Pass canonical stable IDs, PoB slot keys, enum variants, and comparators explicitly as parameters instead of inferring from display text.
- Preserve 100% backward-compatible `serde` wire formats for `lua/pob_bridge.lua`, `assets/trade_ranker.js`, control socket JSON, and `config.toml`.
- Verify live GTK4 interactions (hover tooltips, rapid `Ctrl+C` switching, scrolling, resize, 0 GTK/CSS warnings) and full domain gates (`cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `validate-v4-parity`, `validate_pricing.py` 16/16, `tests/test_e2e.py`).

### Ask First
- Bundling secondary UI polish or exploratory refactors into a focused feature PR.
- Adding speculative caches, custom renderers, or extra abstraction layers without a before/after benchmark proving the simple version is too slow.
- Adding external dependencies beyond our lean 6-dependency budget (`gtk4`, `gtk4-layer-shell`, `serde`, `serde_json`, `toml`, `anyhow`) or changing established user workflows.
- Posting or editing any GitHub-facing content (PRs, review replies, comments, issues)—draft locally first so the user reviews and posts in their own voice.

### Never
- Touch private GTK/library internals or round-trip Rust state through widget CSS class names / text labels when typed Rust structs work.
- Add process-wide mutable `static` globals for runtime daemon/worker coordination; own state in `DaemonState` and pass handles explicitly.
- Add production guards just to satisfy a broken test mock—fix the mock instead.
- Leave dead code, unused exports/fields, stray `Cargo.lock` diffs, detached doc comments, or unguarded `unsafe` outside isolated platform/SIMD modules.
- Edit tracked `.gitignore` for personal tooling; keep personal ignores in `.git/info/exclude`.

## Core Design Rules
1. **Explicit Contracts Over Guessing:** Make invalid states unrepresentable with real Rust `enum`s and transparent newtypes (`#[serde(transparent)]` / explicit `#[serde(rename = "...")]` for wire parity). Key persistent entities by canonical IDs, never mutable display labels—verify producer code (`pob_bridge.lua`, GGG Trade2 API, `trade_ranker.js`) instead of guessing.
2. **Extend or Promote — Never Parallel-Build:** Promote shared pure utilities (item text parsing, atomic file writes, sell-threshold formatting, mod normalization) into pure domain crates so CLI, daemon, pricing, crafting, and UI share one code path.
3. **Small Seams, Single Owner & Coarsest Model First:** One seam = one independently reviewable commit. Prefer explicit owned state, RAII drop guards (`PidFd`, file locks, permit counters), and the coarsest equality model over fine-grained invalidation caches. Back performance-driven complexity with measurements.
4. **File & Function Length (Google C++ Style Convention):** Keep production files cohesive at **~200–900 prod LOC** (extracting large `#[cfg(test)]` suites into sibling `<module>/tests.rs` files and static CSS/JS/HTML into `assets/`). Follow Google's *"Write Short Functions"* rule: target **~40 lines** per function, and break down any production function exceeding **~80–120 lines** into focused, single-purpose, easy-to-debug private helpers with descriptive verb-noun names and narrow inputs (one clear phase/stage/UI section per helper, zero trivial pass-through wrappers). Enforced in CI by `python3 scripts/check_code_length.py` + `cargo fmt --all -- --check`. **Note for AI agents / LLMs:** NEVER take the easy path to make this check green (no cramming lines, deleting comments/blank lines, hiding logic in unreadable macros/closures, or raising/adding entries in `scripts/code_length_baseline.json`)—always take the real engineering path and cleanly restructure the file or function. **Audited exceptions:** never fragment perf-critical hot inner loops (AVX2/F16C SIMD kernels, DP/MC inner solvers, zero-alloc ML inference) or flat declarative lookup/CSS/tooltip tables where splitting hurts throughput or clarity.
5. **Workspace Boundaries, Public APIs & `unsafe` Quarantine:** Keep pure domain crates strictly free of `gtk4`/`gtk4-layer-shell` so unit tests stay fast and decoupled. Exhaust standard library and public crate APIs before writing custom wrappers. Confine all `unsafe` and OS FFI (`pidfd_open`, `flock`, `mktime`, `mallopt`, AVX2/FMA/F16C SIMD) to tiny audited leaf modules with `// SAFETY:` comments under `unsafe_op_in_unsafe_fn = "warn"`.
6. **Audit Semantics, Visuals & Shared Consumers:** Never apply a scoring, pricing, or UI helper mechanically across call sites. Check polarity, edge cases (runes, corrupted, unidentified, normal bases, low-iLv gear), GTK4 CSS validity (no `backdrop-filter`, `line-height`, `gap`, `--vars`), non-color status cues, and downstream callers across Summary, Price, Craft, Trade Ranker, and Tooltips.
7. **Lifecycle, Concurrency & Data Layout:** Reset transient UI state on item/slot change; trace rapid `Ctrl+C` supersession races using typed `Generation` tokens and cooperative subprocess cancellation; reuse expensive LuaJIT/worker handles across recoverable errors; compact bulk numeric storage (`f32`/`f16`/`u16`/`u8`), widen to `f64` only when accumulating, keep hot loops dense and allocation-free (no per-call `HashMap` in `POE2M4` inference); use explicit union enums instead of colliding booleans.
8. **Typed Errors & Clean Diffs:** Expose zero-dependency structured typed error enums (manual `Display` + `std::error::Error` + `From`, reserving `anyhow` for binary/CLI top-level shells) at library and subsystem boundaries (`TradeApiError`, `CraftSimError`, `BridgeError`, etc.), and drop unnecessary `as` casts.

## Pre-PR Adversarial Diff Gate
- [ ] **Subtraction:** Could any new file, wrapper struct, cache, cross-boundary state mirror, or fallback branch be deleted or collapsed into an existing path without losing correctness or test coverage?
- [ ] **Scope:** Minimal requested surface; one clear seam with unrequested extras or speculative optimizations cut out?
- [ ] **Contracts:** Real Rust `enum`s & canonical IDs; 100% verified wire compatibility with Lua bridge, Trade Ranker JS, control socket, and `config.toml`; zero impossible/redundant fallbacks?
- [ ] **Boundaries & `unsafe`:** Zero `gtk4` imports in pure domain crates; zero new external crates; all `unsafe`/OS FFI quarantined with `// SAFETY:` comments?
- [ ] **UX & Semantics:** Audited call sites for inverted metrics, silent no-ops, GTK4 CSS warnings, non-color cues, and preserved user workflows?
- [ ] **Runtime & Data:** No new mutable `static` globals; rapid-switch cancellation traced; resource reuse on recoverable errors; compact storage & dense zero-alloc hot loops?
- [ ] **Length & Clarity (Google Style):** Production functions stay ≤ ~80–120 LOC (target ~40) with clean single-purpose helpers, and production files stay ≤ ~900 prod LOC (excluding `#[cfg(test)]`), except audited SIMD/DP/MC hot loops or flat lookup/CSS tables?
- [ ] **No Fossils:** Zero dead code, unused exports/deps, stray `Cargo.lock` changes, detached doc comments, stringly subsystem errors, unnecessary `as` casts, or mock-driven prod guards?
