# Stage 2 Plan: Full Rust Core & `maturin` Distribution

**Status:** Planned *(blocked on completing Stage 1 Exit Criteria on real repositories)*  
**Architectural Basis:** [ADR 0001](../adr/0001-declarative-six-kind-rule-model-and-sql-escape-hatch.md), [ADR 0002](../adr/0002-fact-schema-and-semantic-invariants.md), [ADR 0003](../adr/0003-stage2-full-rust-rewrite-strategy.md)

---

## 1. Prerequisites Before Starting Stage 2

Per [ROADMAP.md](../../ROADMAP.md), do not begin the Rust rewrite until Stage 1 (`v0.1.x` Python implementation) has:
1. Been run on at least one medium-to-large real Python repository.
2. Validated **10+ real custom rules** (at least **5 authored by coding agents**).
3. Resolved any remaining false-positive or Schema v2 gaps in the fast-to-iterate Python codebase and captured regression fixtures for every edge case.

---

## 2. Target Workspace & Distribution Layout

Package with [`maturin`](https://www.maturin.rs/) (`bindings = "bin"`) so `uvx`, `pip`, and `.pre-commit-hooks.yaml` invoke the compiled Rust `pyward` binary seamlessly on Linux, macOS, and Windows:

```text
crates/
  pyward-core/      # Pure Rust library (no CLI stdout/exit printing)
    src/
      models.rs     # Mirrors src/pyward/models.py
      schema.rs     # Exact Schema v2 SQLite DDL & v1->v2 migration + rusqlite store
      discovery.rs  # File discovery (.gitignore + src/ layout + --source-root)
      globmatch.rs  # Module (** / *) and symbol (mod:** :sym) pattern matching
      extractor.rs  # Pass 1 parallel AST extraction via ruff_python_parser + rayon
      resolver.rs   # Pass 2 whole-workspace cross-file linking
      entrypoints.rs# 5 framework packs (fastapi, pytest, pydantic, cli-main, pyproject-scripts)
      rules.rs      # YAML rule & companion *_test.yaml parser/validator
      engine.rs     # Tier 1 evaluators (BFS witness paths) + Tier 2 rusqlite query_only
      suppressions.rs
      diffing.rs    # --diff <base_ref> via git archive + multiset fingerprinting
      rule_tester.rs
      diagnostics.rs# text, json (schema_version "1.0"), sarif (2.1.0)
  pyward-cli/       # clap CLI binary entrypoint (`pyward`)
```

### Recommended Crate Stack
- **Parser:** `ruff_python_parser` (exact git tag / commit pin from Ruff)
- **Parallelism & Hashing:** `rayon`, `sha2`
- **Discovery & Matching:** `ignore` (`.gitignore` walking), `regex`
- **Serialization:** `serde`, `serde_yaml` (or `serde_yml`), `serde_json`, `toml` (for `pyproject-scripts`)
- **SQLite Persistence & Tier 2 SQL:** `rusqlite` with `features = ["bundled"]`
- **CLI:** `clap` (derive)

---

## 3. Strict Stage 1 Parity Contract

Stage 2 is a **drop-in replacement**, not a breaking v2 spec. Every item below must match Stage 1 (`src/pyward/`):

1. **CLI subcommands, flags, and exit codes ([src/pyward/cli.py](../../src/pyward/cli.py)):**
   - `pyward check [PATH] [--rules PATH]... [--db PATH] [--source-root PATH]... [--rebuild] [--diff BASE_REF] [--format text|json|sarif] [--fail-on error|warning|info]`
   - `pyward test-rules [RULES_PATH] [--json]`
   - `pyward presets [--json]`
   - `pyward facts [PATH] [--db PATH] [--source-root PATH]... [--rebuild] [--json] [--sql QUERY]`
   - Exit codes: `0` pass / clean, `1` lint or fixture failure, `2` CLI/path/rule-validation/SQL/`--diff` error.
2. **Schema v2 & Semantic Invariants ([ADR 0002](../adr/0002-fact-schema-and-semantic-invariants.md)):**
   - Identical SQLite table/column/index names (`SCHEMA_VERSION = 2`, 10 core tables + `entrypoints`, `file_cache`, `meta`, table #8 named `refs`).
   - Exact preservation of nested conditional symbol IDs (`module:outer.inner`, `#2` dedup), `@overload` dedup, `from pkg import submod` `to_module_id` normalization with `__init__.py` precedence, and PEP 749/810 annotation/lazy handling.
3. **Rule YAML, Suppressions, Entry-Point Packs & Output Schemas:**
   - All 6 Tier 1 kinds + `forbid_call` alias, `kind:` / `preset:` alias, short keys (`from`, `to`, `targets`, `allow_in`, `forbid_in`), flat & nested `config:` support, and companion `*_test.yaml` merging (`[docs/rule-capabilities.md](../rule-capabilities.md)`).
   - Output formats: JSON (`schema_version = "1.0"`, `tool = "pyward"`, `diagnostics` with deterministic `witness_path` hops and `uncertainty`) and SARIF 2.1.0 ([src/pyward/diagnostics.py](../../src/pyward/diagnostics.py)).

---

## 4. Phased Implementation Milestones (R1–R5)

- **R1 — `schema`, `discovery`, `models`, `extractor` + `pyward facts`:**
  - Port Pass 1 + `rusqlite` Schema v2 store + `file_cache` caching; compare SQLite table contents against Python Stage 1 on fixture repos and on `pyward`'s own `tests/` corpus.
- **R2 — `resolver` + `entrypoints`:**
  - Port Pass 2 whole-workspace linking (`reexports`, `imports`, `inherits`, `decorators`, `parameters`, `refs`, `call_sites`) and all 5 entry-point packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`).
- **R3 — `rules`, `engine`, `suppressions`, `diagnostics` + `pyward check` / `pyward presets`:**
  - Port YAML parser/validator, all 6 Tier 1 kinds in Rust, Tier 2 `query:` via read-only `rusqlite`, suppression filtering, and `text`/`json`/`sarif` formatters.
- **R4 — `rule_tester`, `diffing` + `pyward test-rules` / `--diff`:**
  - Port temp-dir isolated fixture runner and `git archive` snapshot diffing with multiset fingerprinting.
- **R5 — Black-Box Conformance Harness & `maturin` Wheels:**
  - Run the entire Stage 1 fixture suite (`examples/rules`, `.pyward/rules`, plus expanded real-repo tests) and CLI/JSON/exit-code contract tests against the compiled Rust binary, then benchmark cold & warm runs vs. Stage 1 before cutting a `v0.2.0` release.
