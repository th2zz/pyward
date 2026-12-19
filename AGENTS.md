# pyward Repository Conventions

## Artifact Persistence Policy

All design documents, milestone plans, Architecture Decision Records (ADRs), and development-related artifacts for `pyward` **must be persisted in this repository under `docs/`** rather than left only in chat history or external scratch directories:

- `docs/design-*.md` — Architecture and subsystem design specifications (e.g., `docs/design-facts-and-rules.md`)
- `docs/plans/` — Milestone & Stage 2 implementation plans (e.g., `docs/plans/stage2-rust-core.md`)
- `docs/adr/` — Architecture Decision Records (`0001` rule model, `0002` Schema v2 invariants, `0003` Stage 2 Rust strategy)

## Documentation Sync Policy (Required Pre-Push Step)

As a **fixed final step before committing or pushing any shipped update** (feature, milestone, release, or CLI/schema change), reconcile all documentation drift across the repository so docs never lag behind code:

- Check and update `README.md`, `ROADMAP.md`, `CHANGELOG.md`, `AGENTS.md`, `CONTRIBUTING.md`, `docs/design-*.md`, `docs/rule-capabilities.md`, `docs/adr/*.md`, `docs/plans/*.md` (including `**Status:**` headers), and CLI help/preset copy (`crates/pyward-cli/src/main.rs`, `crates/pyward-core/src/rules.rs`).
- Verify schema version and table counts, supported Tier 1 rule kinds and options, milestone completion markers, shipped integrations (e.g., pre-commit/CI/releases), and verification commands match the current codebase.

## Agent Onboarding Reading Order

1. `ROADMAP.md` — Project stages (`Stage 1` retired prototype, `Stage 2` Rust shipped in `v0.2.0`, `Stage 3` ecosystem).
2. `docs/adr/0001-*.md`, `0002-*.md`, `0003-*.md` — Settled decisions and non-negotiable semantic/schema invariants.
3. `docs/design-facts-and-rules.md` — SQLite Schema v2 DDL (`10` core tables + `entrypoints`) and diagnostic JSON schema.
4. `docs/rule-capabilities.md` — Complete 6-kind Tier 1 YAML spec, suppression policy, and Tier 2 `query:` contract.
5. `docs/plans/stage2-rust-core.md` — Rust architecture, module map, and `maturin` distribution design.

## Architecture & Module Map (`crates/`)

Pipeline order (`discovery` -> `extractor` -> `resolver` -> `store` -> `entrypoints` -> `engine` -> `cli`):

- **`crates/pyward-core/src/` (Pure library — no stdout/stderr outside tests):**
  - **Pass 1 (Per-file AST extraction, SHA-256 cacheable):** `discovery.rs` (`src/` / `uv` workspace / nested `pyproject.toml` auto-discovery, `[tool.pyward]`, `--exclude`, `.gitignore`, dot-dir skipping), `extractor.rs` (`ruff_python_parser` `0.17.6` + `rayon` -> `RawModuleFacts`), `models.rs` (`Raw*` and `Resolved*` structs), `error.rs` (`PywardError`).
  - **Pass 2 & Persistence:** `resolver.rs` (whole-workspace linker: `reexports`, `imports`, `inherits`, `refs`, `call_sites` -> `ResolvedWorkspace`), `schema.rs` (`SCHEMA_VERSION = 2` DDL, `postcard_zstd_v2` & `parse_error_cache` tables & migrations), `store.rs` (`FactStore`, `.pyward/cache.sqlite` zstd-compressed `postcard` cache + string-interned split `workspace_cache` slices + `parse_error_cache` + lazy Schema v2 SQLite materialization, `PRAGMA query_only = ON`).
  - **Evaluation & Formatting:** `entrypoints.rs` (in-memory `fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts` detection), `rules.rs` (YAML & `*_test.yaml` validation + `preset_capabilities_json()`), `globmatch.rs`, `engine.rs` (6 in-memory Tier 1 evaluators + lazy SQLite Tier 2 SQL), `suppressions.rs`, `diffing.rs` (`git archive` `--diff`), `rule_tester.rs`, `diagnostics.rs` (`text`/`json`/`sarif`).
- **`crates/pyward-cli/src/main.rs`:** `clap` binary entrypoint implementing `check`, `test-rules`, `presets`, and `facts`.

## Repository Layout

- `crates/pyward-core/` — Rust core library (sole source of truth for static analysis and rule evaluation)
- `crates/pyward-cli/` — Rust CLI binary crate (`pyward`)
- `examples/rules/` — Example rule suites and `pass`/`fail` fixture suites
- `docs/` — Persisted design docs, milestone plans, and ADRs
- `pyproject.toml` — `maturin` (`bindings = "bin"`, `dynamic = ["version"]` from `Cargo.toml`) packaging configuration for PyPI (`pyward-rs`) / `uvx` / `pip` / `.pre-commit-hooks.yaml`
- `scripts/bump_version.py` — Version-bump helper updating `Cargo.toml`, `README.md`, docs, `CHANGELOG.md`, and `Cargo.lock`
- `ROADMAP.md` — High-level 3-stage project roadmap

## Rust Engineering Standards (Google Rust Style Guide)

All Rust code in `crates/` follows the [Google Rust Style Guide](https://google.github.io/styleguide/rustguide.html), enforced in three layers:

1. **Formatting (`rustfmt.toml`):** 100-column max width (`max_width = 100`, edition `2024`). Run `cargo fmt --all -- --check`.
2. **Mechanical Lints (`Cargo.toml` `[workspace.lints]` + `clippy.toml`):**
   - `unsafe_code = "forbid"` and `unfulfilled_lint_expectations = "deny"` workspace-wide (so stale `#[expect(..., reason = "...")]` attributes fail immediately even outside `-D warnings`).
   - `clippy::all` (`deny`), `clippy::pedantic` (`warn`), `-D warnings` in CI/hooks.
   - `clippy::wildcard_imports`, `clippy::unwrap_used`, `clippy::allow_attributes_without_reason`, `clippy::dbg_macro`, `clippy::todo`, and `clippy::unimplemented` are `deny` (tests require explicit `reason = "..."` if allowing `unwrap_used`).
   - `std::panic::catch_unwind` and reference-counted / interior-mutable wrapper types (`std::rc::{Rc, Weak}`, `std::sync::{Arc, Weak, Mutex, RwLock}`, `std::cell::{RefCell, Cell, UnsafeCell}`) are disallowed in `clippy.toml`.
   - `pyward-core` forbids stdout/stderr printing outside tests (`#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]`) to preserve pure library separation from `pyward-cli`.
3. **Architecture & Idiom Rules (Human / Agent Review):**
   - Keep a **flat module layout** inside `crates/pyward-core/src/`.
   - Prefer unique ownership and borrowing over `Rc`/`Arc` unless cross-thread sharing (`rayon`) requires it.
   - Use typed `PywardError` (`thiserror`) enums for fallible paths; only use `.expect("invariant: ...")` for unrepresentable invariants.
   - Do not add `async` runtimes (e.g., `tokio`); CLI + `rayon` batch parallelism stays synchronous.
   - Test core invariants with `proptest`, `crates/pyward-core/tests/conformance.rs`, and `crates/pyward-cli/tests/e2e_cli.rs`.

## Development & Verification Commands

Run inside the repository root:

```bash
# Pre-commit quality gate (fmt, clippy, workspace tests, examples/rules)
prek run --all-files

# Rust workspace checks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release --bin pyward -- test-rules examples/rules

# Build and smoke-test the maturin Python wheel
uv build
uvx --from twine twine check --strict dist/*
uvx --from dist/pyward_rs-*.whl pyward --version
uvx --from dist/pyward_rs-*.whl pyward test-rules examples/rules

# Bump release version (dry-run preview)
python3 scripts/bump_version.py --patch --dry-run
```
