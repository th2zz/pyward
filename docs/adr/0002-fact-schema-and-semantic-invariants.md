# ADR 0002: Two-Pass Fact Schema v2 & Semantic Invariants

**Status:** Accepted  
**Date:** 2026-12-09  

## Context

Correct cross-file Python static analysis (imports, `__init__.py` re-exports, aliases, class inheritance, entry-point reachability) requires whole-workspace context, while fast incremental CLI/pre-commit runs require caching unchanged files. Mixing parsing, cross-file linking, and rule evaluation creates fragile coupling and cache invalidation bugs.

## Decision

Separate indexing into two strict passes backed by SQLite Schema v2 (`SCHEMA_VERSION = 2` in [schema.rs](../../crates/pyward-core/src/schema.rs)):

1. **Pass 1 (`discovery.rs`, `extractor.rs`) — Per-file AST extraction cached by SHA-256:**
   - Resolves `src/` layouts, `[tool.uv.workspace]` members, unique nested `pyproject.toml` subpackages, `[tool.pyward]` settings (`source_roots`, `exclude`), `--exclude` globs, `.gitignore`, and dot-directory exclusions.
   - Produces self-contained `RawModuleFacts` zstd-compressed binary-cached (`postcard`) per file in `file_cache(file_path, content_hash, module_id, is_package, raw_blob)` and caches unparseable syntax fixtures in `parse_error_cache` so broken test files never defeat `workspace_cache` or incremental SQLite materialization.
   - Kept decoupled from Pass 2 linking, SQLite queries, and CLI printing (enforced by crate separation and `pyward-core` stdout/stderr deny lints; Stage 1 `.pyward/rules/architecture.yaml` was retired at R5).
2. **Pass 2 (`resolver.rs`) — Whole-workspace cross-file linking + lazy SQLite materialization (`store.rs`):**
   - Links all active `RawModuleFacts` in memory into `ResolvedWorkspace` (cached in `workspace_cache` as zstd-compressed, string-interned split `postcard` blobs: `core_blob`, `refs_blob`, `parameters_blob`, and `call_sites_blob`, tracked via `meta.cache_format = 'postcard_zstd_v2'` for instant selective warm loads without breaking Schema v2), resolving transitive `__init__.py` re-exports (with cycle guards), local/module import bindings, inheritance hierarchies, decorators, parameter annotations/defaults, `refs`, and `call_sites`.
   - Tier 1 rule presets (`engine.rs`) and entry-point packs (`entrypoints.rs`) evaluate directly in memory over `ResolvedWorkspace`; the **10 core fact tables** (`modules`, `symbols`, `imports`, `reexports`, `inherits`, `decorators`, `parameters`, `refs`, `call_sites`, `dynamic_escapes`) and `entrypoints` are materialized into SQLite lazily when Tier 2 `query:` rules or `pyward facts` execute.

## Non-Negotiable Invariants

All changes in the Rust analyzer must preserve these invariants:

1. **`refs` table naming:** Table #8 is named `refs` (not `references`) because `REFERENCES` is a SQLite reserved keyword.
2. **Python 3.14 & 3.15 syntax semantics:**
   - PEP 749 deferred annotations emit `refs` (`ref_kind = 'annotation'`) and `parameters.annotation_symbol_id` without counting as eager runtime module imports.
   - PEP 810 `lazy import` / `lazy from` and function/method-local imports set `imports.is_lazy = 1`.
3. **Lexical scope & unique symbol IDs (`module:qualname`):**
   - Compound control-flow blocks (`if`, `for`, `async for`, `while`, `with`, `async with`, `try`, `try*`, `match`) share the enclosing lexical scope in Python and **must** be scanned during symbol ID pre-assignment so nested definitions get full qualified IDs (`example:a.helper`, `example:b.helper`) rather than unqualified fallbacks.
   - Non-`@overload` definitions claim the canonical bare `module:qualname` ID; overloads and same-scope redefinitions get `#2`, `#3`, ... suffixes.
   - Nested recursion inside classes/functions uses the parent's allocated qualname (`sym_id.split(":", 1)[1]`), isolating children of `#2` symbols cleanly.
4. **`from package import submodule` normalization:**
   - If `from pkg import submod` resolves `submod` to an internal module `pkg.submod`, `imports.to_module_id` **must** normalize to `"pkg.submod"` (`imported_name = NULL`, `target_symbol_id = "pkg.submod"`), while direct symbol definitions in `pkg/__init__.py` still take precedence over same-named submodules, `reexports` rows are still emitted for `from . import submod` in packages/`__all__`, and raw import bindings remain intact for `refs`/`call_sites` resolution (`submod.fn()`).
5. **SRC-layout discovery without double-indexing:**
   - `discovery.rs` computes module IDs relative to detected `src/` or project root without indexing the same file twice under both `src.pkg.mod` and `pkg.mod`.
6. **Parent-before-child symbol insertion:**
   - Because `symbols.parent_symbol_id` has a self-referential FK (`ON DELETE CASCADE` under `PRAGMA foreign_keys = ON`), parent symbols are always inserted before child symbols.

## Consequences

- **Positive:** Cross-file renames, `__init__.py` edits, and deleted files never leave stale semantic links because Pass 2 atomically relinks active raw facts while unchanged files skip AST parsing.
- **Trade-off:** Full cross-file relinking rewrites the 10 fact tables on cache misses while Pass 1 extraction runs in parallel via `rayon` and unchanged files skip AST parsing.
