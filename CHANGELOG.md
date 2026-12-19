# Changelog

All notable changes to `pyward` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Django, `unittest`, and Expanded CLI Entry-Point Packs ([`entrypoints.rs`](crates/pyward-core/src/entrypoints.rs), [`rules.rs`](crates/pyward-core/src/rules.rs)):** Added built-in `django` (`Model`, `ModelAdmin`, `Migration`, `urls.path`/`re_path`/`url` targets, CBVs, `BaseCommand`, template tags, `@receiver`, `Form`/`ModelForm`, `AppConfig`) and `unittest` (`TestCase`/`SimpleTestCase` subclasses and `test_*`/`setUp*`/`tearDown*` lifecycle hooks) packs, and expanded `cli-main` to detect Click, Typer, and Cleo `Command` subclasses and their lifecycle methods.
- **Custom `[tool.pyward.entrypoint_packs]` in `pyproject.toml` ([`discovery.rs`](crates/pyward-core/src/discovery.rs), [`entrypoints.rs`](crates/pyward-core/src/entrypoints.rs), [`engine.rs`](crates/pyward-core/src/engine.rs)):** Added reusable named entrypoint/decorator packs declared as decorator lists or `{ decorators, modules, symbols, inherits_from }` tables in `pyproject.toml` and isolated per-pack filtering in `dead_symbols`.

## [0.3.0] - 2026-12-11

### Added
- **CLI `--exclude` & `[tool.pyward]` Configuration ([`discovery.rs`](crates/pyward-core/src/discovery.rs), [`main.rs`](crates/pyward-cli/src/main.rs), [`diffing.rs`](crates/pyward-core/src/diffing.rs)):** Added repeatable `--exclude <GLOB>` to `pyward check` and `pyward facts` (propagated into `--diff` base snapshots) and `[tool.pyward]` (`source_roots`, `exclude`) support in `pyproject.toml`.
- **`[tool.uv.workspace]` & Nested Subproject Auto-Discovery ([`discovery.rs`](crates/pyward-core/src/discovery.rs)):** Automatically discovers source roots for `[tool.uv.workspace].members` and unique nested `pyproject.toml` directories (e.g., `backend/`), skips hidden dot-directories (`.agents/`, `.github/`, etc.), and emits an actionable `--source-root` hint on stderr when no internal imports resolve.
- **Rule Scoping & Lazy-Import Controls ([`rules.rs`](crates/pyward-core/src/rules.rs), [`engine.rs`](crates/pyward-core/src/engine.rs)):** Added `in_modules` / `exclude_modules` diagnostic scoping to `dead_symbols` (preserving full cross-test reachability) and `ignore_lazy` to `require_contract`.
- **8 Real-World Conformance & CLI E2E Regressions ([`conformance.rs`](crates/pyward-core/tests/conformance.rs), [`e2e_cli.rs`](crates/pyward-cli/tests/e2e_cli.rs)):** Added regression coverage extracted from real-world OSS evaluations (`parse_error_cache` warm preservation, `dead_symbols` scoping and wildcard-import confidence downgrade, `require_contract` `ignore_lazy` and disabled booleans, FastAPI `dependencies=[Depends(...)]`, nested discovery/`--exclude`, 3-mode anti-cheating suppression, and aliased/re-exported `--diff` checks).

### Fixed
- **Parse-Error Warm-Cache Poisoning ([`schema.rs`](crates/pyward-core/src/schema.rs), [`store.rs`](crates/pyward-core/src/store.rs)):** Added `parse_error_cache` (by `file_path`, `content_hash`, `module_id`, `is_package`) and `actual_workspace_fp` guarding so unchanged unparseable syntax fixtures (such as test fixtures) no longer defeat `workspace_cache` or force Schema v2 SQLite re-materialization on warm runs.
- **Disabled Boolean Clauses in `require_contract` ([`engine.rs`](crates/pyward-core/src/engine.rs)):** Fixed `require_typed_params: false` and `require_return_annotation: false` so setting them to `false` disables the check instead of inverting it to reject typed functions.

## [0.2.3] - 2026-12-11

### Changed
- **In-Memory Tier 1 Evaluation & Lazy SQLite Materialization (`crates/pyward-core`):** Refactored all 6 Tier 1 rule evaluators ([`engine.rs`](crates/pyward-core/src/engine.rs)) and all 5 framework entry-point packs ([`entrypoints.rs`](crates/pyward-core/src/entrypoints.rs)) to execute directly in memory over `ResolvedWorkspace` (`ResolvedModule`, `EntrypointMap`). `pyward check`, `pyward test-rules`, and `--diff` now index via `IndexOptions::in_memory`, deferring SQLite Schema v2 materialization (with cache-safe pragmas, RAII `ForeignKeysDisabledGuard`, and temporary bulk-insert index drop/recreate) until Tier 2 `query:` rules or `pyward facts` execute.
- **Parallel File Scanning & Binary `postcard` Cache ([`store.rs`](crates/pyward-core/src/store.rs), [`schema.rs`](crates/pyward-core/src/schema.rs)):** Switched Pass 1 `file_cache` (`raw_blob BLOB`) and Pass 2 `workspace_cache` (`postcard_v1`, auto-migrating legacy `raw_json` caches while preserving `SCHEMA_VERSION = 2`) to binary `postcard` encoding with `rayon`-parallel file reads, SHA-256 hashing, and cache (de)serialization—skipping `file_cache` deserialization on 0-change warm runs.
- **Toolchain Build Speed & Artifact Size ([`Cargo.toml`](Cargo.toml), [`.github/workflows/`](.github/workflows/)):** Added `[profile.dev]` (`debug = "line-tables-only"`, dependency `debug = 0`) and `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`), trimmed unused default features from `postcard`, `tar`, and `toml` (12 fewer transitive crates in `Cargo.lock`), set `CARGO_INCREMENTAL=0` in CI/Release workflows, removed redundant `--release` builds in CI/Release verify jobs, and enabled `Swatinem/rust-cache@v2` for macOS/Windows wheel builds.

## [0.2.2] - 2026-12-10

### Added
- **PyPI Package Distribution (`pyward-rs`):** Published `pyward-rs` (installing the `pyward` CLI) via OIDC Trusted Publishing (`environment: pypi`) in [`.github/workflows/release.yml`](.github/workflows/release.yml), with optional `workflow_dispatch` TestPyPI publishing and `twine check --strict` validation in CI and Release.
- **Intel macOS Release Wheel:** Added `x86_64-apple-darwin` to the release wheel build matrix.
- **Version-Bump Helper ([`scripts/bump_version.py`](scripts/bump_version.py)):** Automates version bumps across `Cargo.toml`, `Cargo.lock`, `README.md`, docs, and `CHANGELOG.md`.

### Changed
- **Single-Source-of-Truth & PEP 639 Packaging ([`pyproject.toml`](pyproject.toml)):** Switched `pyproject.toml` to `dynamic = ["version"]` (derived from `Cargo.toml` via `maturin>=1.8,<2.0`) and PEP 639 license metadata (`license = "MIT"`, `license-files = ["LICENSE"]`).
- **PyPI-First `uv`/`uvx`/`pip` Docs ([`README.md`](README.md)):** Updated quickstart, install/upgrade commands, pre-commit hook examples, and GitHub Actions PR gate snippets to use `pyward-rs` from PyPI with absolute GitHub links.

## [0.2.1] - 2026-12-09

### Added
- **Alpine (`musllinux_1_2`) & Linux ARM64 (`aarch64`) Release Wheels:** Expanded [`.github/workflows/release.yml`](.github/workflows/release.yml) to publish prebuilt `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, and `aarch64-unknown-linux-gnu` wheels alongside Linux `x86_64` (`manylinux`), macOS `aarch64`, Windows `x64`, and the source distribution.

### Changed
- **Documented `--diff` Ratchet Semantics & Rule-Change CI Pattern:** Clarified in `README.md`, `docs/design-facts-and-rules.md`, and `pyward check --help` that `--diff` evaluates current rules against both `base_ref` and `HEAD` (ratchet mode), and documented running a full `pyward check .` scan when `.pyward/rules/**` changes.

## [0.2.0] - 2026-12-09

### Added
- **Stage 2 Full Rust Core & CLI (`crates/pyward-core`, `crates/pyward-cli`):** Complete Rust rewrite powered by exact-pinned `ruff_python_parser` (`0.17.6`), `rayon` parallel AST extraction, and bundled SQLite 3 (`rusqlite` `0.32`), preserving full Schema v2, 6 Tier 1 YAML rule kinds, Tier 2 SQL `query:`, 5 entry-point packs, `--diff`, `test-rules`, and `text`/`json`/`sarif` parity with Stage 1.
- **`maturin` Binary Wheel Distribution (`pyproject.toml`):** Packaged via `maturin` (`bindings = "bin"`, `requires-python = ">=3.8"`) with zero Python dependencies; cross-platform wheels built for Linux (`x86_64`), macOS (`aarch64`), and Windows (`x64`) alongside source distributions.
- **Rust Quality Gates & Self-Contained Suites:** Enforced Google Rust Style (`rustfmt.toml`, `clippy.toml`, `[workspace.lints]` with `unsafe_code = "forbid"` and `-D warnings`), `prek` pre-commit hooks, property tests (`proptest`), core conformance tests (`crates/pyward-core/tests/conformance.rs`), and CLI end-to-end tests (`crates/pyward-cli/tests/e2e_cli.rs`).

### Changed
- **3.5x–5.7x Benchmark Speedups vs. Stage 1 Python (measured on the Stage 1 repository):**
  - `pyward facts . --rebuild --db :memory:`: `82.6ms` min vs. `474.4ms` (`5.7x` faster).
  - `pyward check . --rebuild`: `135.7ms` min vs. `558.9ms` (`4.1x` faster).
  - `pyward test-rules examples/rules`: `102.8ms` min vs. `363.3ms` (`3.5x` faster).

### Removed
- **R5 Stage 1 Python Retirement:** Removed the temporary Stage 1 Python prototype (`src/pyward/`), Pytest suite (`tests/`), `uv.lock`, and Stage 1 `.pyward/rules/` so `crates/` is now the sole source of truth.

## [0.1.1] - 2026-12-09

### Added
- Support for **Python 3.11+** (`requires-python = ">=3.11"`, CI test matrix on Python 3.11–3.13, and Python <3.11.4 `tarfile.extractall` fallback in `--diff`).

### Fixed
- **Nested & conditional symbol ID collisions (`extractor.py`):** `_FactVisitor.preassign_symbol_ids()` now scans definitions inside compound control-flow blocks (`if`/`for`/`while`/`with`/`try`/`match`) and uses qualified fallback ID allocation so same-named nested symbols (e.g., `helper` inside `a(flag)` and `b(flag)`) no longer trigger `sqlite3.IntegrityError: UNIQUE constraint failed: symbols.id`.
- **`from pkg import submodule` import-graph visibility (`resolver.py`):** Resolving `from package import submodule` to an internal submodule now records the resolved submodule as `imports.to_module_id` (while preserving direct `__init__.py` symbol precedence and re-export resolution), ensuring `forbid_import_path`, `restrict_import`, and Tier 2 SQL CTEs catch submodule dependencies.
- **Pre-commit hook rule trigger (`.pre-commit-hooks.yaml`):** `pyward-check` now runs on both Python files and `.pyward/rules/*.yml` / `*.yaml` changes instead of skipping rule-only commits.

## [0.1.0] - 2026-12-09

Initial Stage 1 release (pure Python prototype ready for extended use and real-repo validation).

### Added
- **Two-Pass Cross-File Fact Engine (`pyward facts`):**
  - Per-file Python AST extraction with SHA-256 incremental caching in `.pyward/cache.sqlite` (Schema v2).
  - Whole-workspace linker resolving relative imports, `__init__.py` re-exports, local aliases, class inheritance, decorators, parameter annotations/defaults, `call_sites`, and `dynamic_escapes`.
  - Support for Python 3.14 deferred annotations (PEP 749) and Python 3.15 lazy imports (PEP 810).
- **6 Declarative Tier 1 YAML Rule Kinds + Tier 2 SQL Escape Hatch:**
  - `forbid_import_path` (transitive module boundaries with shortest-path `witness_path`)
  - `restrict_import` (direct or transitive library encapsulation with `allow_in` and `allow_symbols`)
  - `forbid_usage` (alias- and re-export-proof bans across `call`, `attribute`, `load`, and `inherits`)
  - `call_contract` (call-site `require_kwargs`, `forbid_kwargs`, `*_kwarg_values`, `min_args`/`max_args`, `forbid_arg_kinds`, `forbid_arg_regex`, `forbid_in_async`, `forbid_in_loop`)
  - `require_contract` (symbol contracts via `where`, `require_any`/`require_all`/`forbid`, including `decorator_kwarg_values`, `require_typed_params`, `require_return_annotation`, and `max_lines`)
  - `dead_symbols` (entry-point reachability with `dynamic_escapes` confidence scoring)
  - Tier 2 `query:` read-only SQLite escape hatch (`PRAGMA query_only = ON`)
- **Rule Testing & Discovery (`pyward test-rules`, `pyward presets`):**
  - Inline `tests:` and companion `*_test.yaml` (`rule_tests:`) isolated multi-file fixture runner.
  - `pyward presets` displaying supported rule kinds and explicit static capability boundaries.
- **Framework Entry-Point Packs & PR Diff Gating (`pyward check --diff`):**
  - Built-in packs for `fastapi`, `pytest`, `pydantic`, `cli-main`, and `pyproject-scripts`.
  - `--diff <base_ref>` via `git archive` snapshot comparison with line-shift-tolerant violation fingerprinting.
  - `text`, `json` (`schema_version: "1.0"`), and `sarif` (`2.1.0`) diagnostic formatters.
- **Anti-Cheating Inline Suppression Control:**
  - `# pyward: ignore[rule-id] -- <reason>` disabled by default (`allow_inline_ignore: false`) and requires a reason when enabled.
