# ADR 0003: Stage 2 Full Rust Rewrite Strategy (No Go, Retain Bundled SQLite)

**Status:** Accepted  
**Date:** 2026-12-09  

## Context

Stage 1 (`v0.1.x`) is a pure Python prototype validating Schema v2, the 6-kind Tier 1 rule language, and `test-rules` UX on real repositories. Once Stage 1 exit criteria are met, Stage 2 targets Ruff-like speed across large monorepos.

Four architectural choices needed resolution before Stage 2:
1. **Implementation language:** Pure Go vs. hybrid Python+Rust vs. full Rust rewrite.
2. **Python parser dependency:** Hand-rolled parser vs. `tree-sitter-python` vs. Astral's `ruff_python_parser` vs. `ty_python_semantic`.
3. **Query engine & Tier 2 SQL:** Replace SQLite entirely with an embedded Datalog engine (`ascent`) vs. native Rust Tier 1 + bundled SQLite (`rusqlite`).
4. **Distribution:** Standalone Rust binary only vs. `maturin` Python wheels (`uvx`, `pip`, `pre-commit`).

## Decision

1. **Full Rust rewrite over Go or hybrid Python+Rust (after Stage 1 validation):**
   - **Why not Go:** There is no actively maintained pure-Go parser tracking Python 3.11–3.15 (PEP 701 f-strings, soft keywords `match`/`type`/`lazy`, PEP 695/749/810). Hand-rolling a Python parser creates permanent parser-maintenance debt, and `tree-sitter-python` requires CGo (losing Go's cross-compilation ergonomics) while exposing a low-level CST rather than a typed AST.
   - **Why full Rust for Stage 2:** Once Stage 1 validates the rule semantics on real repos, a full Rust rewrite delivers single-binary sub-second cold + warm runs, zero Python runtime dependency inside pre-commit/CI hooks, and parallel AST extraction (`rayon`).
2. **Exact-pinned `ruff_python_parser`, not `ty_python_semantic`:**
   - Astral's `ruff_python_parser` gives battle-tested, PEP-current Python parsing in Rust.
   - Do **not** couple Stage 2 to `ty_python_semantic` internal crates, which evolve rapidly without semver stability. Any future optional inferred-type integration should invoke `ty` / `pyright` lazily via CLI/LSP only for explicitly requested spans.
3. **Retain bundled SQLite (`rusqlite`) for Schema v2 & Tier 2 `query:` (superseding raw Datalog replacement):**
   - Do **not** drop SQLite in favor of a Datalog-only engine (`ascent`), because doing so would break Tier 2 `query:` YAML rules, `pyward facts --sql`, and `.pyward/cache.sqlite` compatibility.
   - Instead, execute Tier 1 presets in native Rust over resolved in-memory relations / indexed graphs, and maintain Schema v2 persistence + Tier 2 `query:` (`PRAGMA query_only = ON`) + `pyward facts --sql` via bundled `rusqlite`.
4. **Distribute via `maturin` binary wheels (`bindings = "bin"`):**
   - Keep `pyward` installable with `uvx pyward`, `pip install pyward`, and `.pre-commit-hooks.yaml` with no Rust toolchain required on user machines.
5. **Black-box golden conformance:**
   - Keep Stage 1's entire YAML rule spec, CLI flags/exit codes, JSON/SARIF schemas, pytest CLI behavior, and `test-rules` fixture suite as the strict conformance oracle for Stage 2.
6. **Complete retirement of the Stage 1 Python implementation at R5 cutover:**
   - `src/pyward/` and Python-internal unit tests remain during R1–R4 strictly as a temporary differential-testing oracle.
   - Once R5 conformance parity and `maturin` (`bindings = "bin"`) packaging pass, completely delete `src/pyward/` (and obsolete Python-internal tests, Ruff/hatch build config, and Python-only CI/hook targets), convert `pyproject.toml` to `maturin` binary-wheel builds, snapshot any remaining parity fixtures into self-contained Rust golden tests, and promote `crates/` as the **sole source of truth** for `v0.2.0+`.

## Consequences

- **Positive:** Preserves 100% compatibility with Stage 1 rules (both Tier 1 YAML and Tier 2 SQL), CLI integrations, and `.pre-commit-hooks.yaml` while removing Python interpreter overhead.
- **Trade-off:** Rust `ruff_python_parser` AST types have higher reading complexity than Python `stdlib.ast`; this is why Stage 1 stays in Python until semantics and real-repo edge cases settle.
