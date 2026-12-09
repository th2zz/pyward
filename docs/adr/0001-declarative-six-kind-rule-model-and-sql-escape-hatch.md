# ADR 0001: Declarative Six-Kind Rule Model & Read-Only SQL Escape Hatch

**Status:** Accepted  
**Date:** 2026-12-09  

## Context

`pyward` exists to fill the gap left by single-file linters (`ruff`), structural pattern tools (`ast-grep`), module-allowlist checkers (`import-linter`), and dead-code tools (`vulture`/`skylos`): user- and coding-agent-defined **cross-file architectural, semantic usage, call-contract, and reachability rules** that run in pre-commit and CI.

Three competing rule authoring models were considered:
1. **Imperative Python visitor plugins** (write custom Python AST/graph callbacks imported at lint time).
2. **Pure raw query language only** (Datalog or raw SQL for every rule).
3. **Two-tier declarative model:** 6 curated high-level YAML rule kinds (`Tier 1`) + a read-only SQL escape hatch (`Tier 2`).

## Decision

Adopt the **two-tier declarative model** and explicitly omit imperative Python plugin APIs:

1. **Tier 1 — Six declarative YAML rule kinds (~95% of real-world guardrails):**
   - `forbid_import_path` (transitive module boundaries with shortest-path `witness_path`)
   - `restrict_import` (layer/library encapsulation with `allow_in`, `allow_symbols`, `direct`/`transitive`)
   - `forbid_usage` (alias-, re-export-, and inheritance-aware symbol usage bans; `forbid_call` retained as a call-only alias)
   - `call_contract` (call-site argument counts, literal/keyword constraints, regex/arg-kind checks, async/loop bans)
   - `require_contract` (decorator/inheritance/module `where` selectors + `require_any`/`require_all`/`forbid` clauses)
   - `dead_symbols` (entry-point reachability with `dynamic_escapes` confidence scoring)
2. **Tier 2 — Read-only SQLite SQL (`query:`):**
   - When Tier 1 cannot express a bespoke multi-table join, rules can provide a `query:` string executed under `PRAGMA query_only = ON` against Schema v2 (`10` core fact tables + derived `entrypoints`).
3. **First-class TDD via `pyward test-rules`:**
   - Every rule can carry inline `tests:` (`pass` / `fail` multi-file fixtures) or companion `*_test.yaml` (`rule_tests:`) fixtures so humans and coding agents iterate deterministically until fixtures pass.
4. **Anti-cheating inline suppression defaults:**
   - `# pyward: ignore[rule-id] -- <reason>` is **disabled by default** (`allow_inline_ignore: false`) and requires `-- <reason>` (`require_ignore_reason: true`) when enabled, preventing coding agents in software-factory loops from silently suppressing architectural or security rules.

## Explicit Boundaries (Non-Goals)

`pyward` intentionally delegates the following to dedicated tools:
- Single-file style, formatting, and local unused imports/variables → **Ruff**
- General unannotated local type inference → **`ty` / `pyright`**
- Full branch/path-sensitive taint tracking → **Semgrep / CodeQL**
- Syntactic AST rewrites → **`ast-grep`**

## Consequences

- **Positive:** Rules are human-readable in code review, safe to execute untrusted (`PRAGMA query_only = ON`, no arbitrary Python execution), inspectable via `pyward presets`, and cleanly portable to the **Stage 2 Rust engine** without embedding a Python interpreter.
- **Trade-off:** ~5% of edge-case bespoke policies require Tier 2 `query:` SQL instead of a Python callback. We accept this trade-off deliberately; any recurring Tier 2 pattern can promote into a declarative Tier 1 clause after real-repo validation.

## Prior Art & Positioning (Why SQLite + Two-Tier YAML/SQL)

The underlying paradigm — extracting source code into normalized relational fact tables — is mature, battle-tested prior art used by **CodeQL** (GitHub/Semmle), **Meta Glean**, **Soufflé / Doop** (Datalog), and **Google Kythe**, while dev tools such as **mypy** (`--sqlite-cache`) and **coverage.py** rely on SQLite for zero-dependency local indexing and caching.

What makes `pyward` distinct in the Python ecosystem is the combination of four design choices:
1. **Standard SQLite SQL instead of a proprietary DSL or Python AST plugins:** Engineers and coding agents already speak SQLite SQL fluently — unlike QL/Datalog or fragile, unsafe imperative visitor callbacks — and it runs identically under Python's stdlib `sqlite3` (Stage 1) and Rust's bundled `rusqlite` (Stage 2).
2. **Two tiers over one compact 10-table schema:** 6 readable Tier 1 YAML rule kinds handle ~95% of everyday policies cleanly, while Tier 2 `query:` SQL handles bespoke multi-table joins and fine-grained per-library exemption matrices without bloating the YAML schema.
3. **Lightweight pre-commit scope:** Bridges the middle gap between single-file syntactic linters (`ruff`, `ast-grep`) and heavy security/CI platforms (`CodeQL`, `Semgrep`) in one cross-file Python fact graph.
4. **Agent-ready TDD & anti-cheating guardrails:** Built-in `pyward test-rules` multi-file fixtures and `allow_inline_ignore: false` defaults treat coding agents as both rule authors and constrained code authors.
