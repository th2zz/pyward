# Changelog

All notable changes to `pyward` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
