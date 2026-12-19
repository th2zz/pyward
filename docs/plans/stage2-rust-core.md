# Stage 2 Plan: Full Rust Core & `maturin` Distribution

**Status:** Complete (R0–R5 shipped in `v0.2.0`; Stage 1 Python retired)  
**Architectural Basis:** [ADR 0001](../adr/0001-declarative-six-kind-rule-model-and-sql-escape-hatch.md), [ADR 0002](../adr/0002-fact-schema-and-semantic-invariants.md), [ADR 0003](../adr/0003-stage2-full-rust-rewrite-strategy.md)

---

## 1. Prerequisites & Validation Note

Stage 1 (`v0.1.0`/`v0.1.1`) validated Schema v2, `forbid_import_path`, `restrict_import`, `forbid_usage`, and Tier 2 SQL rules on a real company codebase (`sol` trial), after which Stage 2 (R0–R5) delivered full Rust parity and retired Stage 1 Python for `v0.2.0`.

## 1.5. R0 Quality Gate, Style & Verification Strategy

- **Pre-commit (`prek`):** `.pre-commit-config.yaml` enforces `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `cargo run --quiet --bin pyward -- test-rules examples/rules`, and runs in CI (`prek run --all-files`).
- **Google Rust Style Guide:** Enforced via `rustfmt.toml` (`max_width = 100`), `clippy.toml` (`catch_unwind` banned), root `Cargo.toml` `[workspace.lints]` (`unsafe_code = "forbid"`, `unwrap_used = "deny"`, `wildcard_imports = "deny"`), and `AGENTS.md` architectural rules.
- **Robustness & Conformance Suites:** Core invariants use `proptest` property tests, self-contained golden conformance tests ([conformance.rs](../../crates/pyward-core/tests/conformance.rs)), and CLI end-to-end tests ([e2e_cli.rs](../../crates/pyward-cli/tests/e2e_cli.rs)).
- **Optional Post-R5 `google/anneal` Pilot:** Formal verification via Lean 4 (`google/anneal` Profile v2) is deferred as an optional post-R5 experiment on an isolated, zero-dependency graph kernel (e.g., pure integer BFS witness reconstruction), rather than AST/SQLite crates outside Anneal's subset.

---

## 2. Target Workspace & Distribution Layout

Package with [`maturin`](https://www.maturin.rs/) (`bindings = "bin"`) so `uvx`, `pip`, and `.pre-commit-hooks.yaml` invoke the compiled Rust `pyward` binary seamlessly on Linux, macOS, and Windows:

```text
crates/
  pyward-core/      # Pure Rust library (no CLI stdout/stderr printing outside tests)
    src/
      lib.rs        # Crate root & stdout/stderr deny lints
      error.rs      # Typed PywardError enum (thiserror)
      models.rs     # Raw*, Resolved*, and IndexStats structs
      schema.rs     # Exact Schema v2 SQLite DDL & v1->v2 migration
      store.rs      # rusqlite FactStore, file_cache caching, Pass-2 wiring
      discovery.rs  # File discovery (.gitignore + src/ layout + --source-root)
      globmatch.rs  # Module (** / *) and symbol (mod:** :sym) pattern matching
      extractor.rs  # Pass 1 parallel AST extraction via ruff_python_parser + rayon
      resolver.rs   # Pass 2 whole-workspace cross-file linking
      entrypoints.rs# 7 built-in packs (fastapi, pytest, pydantic, cli-main, pyproject-scripts, django, unittest) + custom packs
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
- **Discovery & Matching:** Custom `.gitignore` walker (`discovery.rs`), `globmatch.rs`, `regex`
- **Serialization:** `serde`, `serde_yaml` (or `serde_yml`), `serde_json`, `toml` (for `pyproject-scripts`)
- **SQLite Persistence & Tier 2 SQL:** `rusqlite` with `features = ["bundled"]`
- **CLI:** `clap` (derive)

---

## 3. Strict Stage 1 Parity Contract

Stage 2 is a **drop-in replacement**, not a breaking v2 spec. Every item below matches the Stage 1 contract:

1. **CLI subcommands, flags, and exit codes ([main.rs](../../crates/pyward-cli/src/main.rs)):**
   - `pyward check [PATH] [--rules PATH]... [--db PATH] [--source-root PATH]... [--rebuild] [--diff BASE_REF] [--format text|json|sarif] [--fail-on error|warning|info]`
   - `pyward test-rules [RULES_PATH] [--json]`
   - `pyward presets [--json]`
   - `pyward facts [PATH] [--db PATH] [--source-root PATH]... [--rebuild] [--json] [--sql QUERY]`
   - Exit codes: `0` pass / clean, `1` lint or fixture failure, `2` CLI/path/rule-validation/SQL/`--diff` error.
2. **Schema v2 & Semantic Invariants ([ADR 0002](../adr/0002-fact-schema-and-semantic-invariants.md)):**
   - Identical SQLite table/column/index names (`SCHEMA_VERSION = 2`, 10 core tables + `entrypoints`, `file_cache`, `meta`, table #8 named `refs`).
   - Exact preservation of nested conditional symbol IDs (`module:outer.inner`, `#2` dedup), `@overload` dedup, `from pkg import submod` `to_module_id` normalization with `__init__.py` precedence, and PEP 749/810 annotation/lazy handling.
3. **Rule YAML, Suppressions, Entry-Point Packs & Output Schemas:**
   - All 6 Tier 1 kinds + `forbid_call` alias, `kind:` / `preset:` alias, short keys (`from`, `to`, `targets`, `allow_in`, `forbid_in`), flat & nested `config:` support, and companion `*_test.yaml` merging ([docs/rule-capabilities.md](../rule-capabilities.md)).
   - Output formats: JSON (`schema_version = "1.0"`, `tool = "pyward"`, `diagnostics` with deterministic `witness_path` hops and `uncertainty`) and SARIF 2.1.0 ([diagnostics.rs](../../crates/pyward-core/src/diagnostics.rs)).

---

## 4. Phased Implementation Milestones (R1–R5) — Complete

- **R1 — `schema`, `discovery`, `models`, `extractor`, `store` + `pyward facts` *(Complete)*:**
  - Ported Pass 1 + `rusqlite` Schema v2 store + `file_cache` caching; verified SQLite tables against Stage 1 Python on fixture repos and live Stage 1 codebase.
- **R2 — `resolver` + `entrypoints` *(Complete)*:**
  - Ported Pass 2 whole-workspace linking (`reexports`, `imports`, `inherits`, `decorators`, `parameters`, `refs`, `call_sites`) and all 5 entry-point packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`).
- **R3 — `rules`, `engine`, `suppressions`, `diagnostics` + `pyward check` / `pyward presets` *(Complete)*:**
  - Ported YAML parser/validator, all 6 Tier 1 kinds in Rust, Tier 2 `query:` via read-only `rusqlite`, suppression filtering, and `text`/`json`/`sarif` formatters.
- **R4 — `rule_tester`, `diffing` + `pyward test-rules` / `--diff` *(Complete)*:**
  - Ported temp-dir isolated fixture runner and `git archive` snapshot diffing with multiset fingerprinting.
- **R5 — Black-Box Conformance Harness, `maturin` Wheels & Stage 1 Python Retirement *(Complete — v0.2.0)*:**
  - Verified `examples/rules` (40/40 fixtures), Stage 1 differential parity, and `3.5x–5.7x` benchmark speedups vs. Stage 1 Python.
  - Promoted self-contained `conformance.rs` and `e2e_cli.rs` suites, retired `src/pyward/`, `tests/`, `uv.lock`, and `.pyward/rules/`, converted `pyproject.toml` to `maturin` (`bindings = "bin"`), and updated CI/Release/`prek` workflows for `v0.2.0`.
