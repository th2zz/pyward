# Milestone 1 Plan: Fact Extractor & SQLite Store

**Status:** In Progress  
**Target:** `pyward facts <path>` extracting all 9 core fact tables incrementally into SQLite with cross-file symbol resolution.

---

## 1. Key Architectural Decisions

1. **Table Naming (`refs` instead of `references`):**
   `REFERENCES` is an SQL reserved keyword; SQLite rejects unquoted `CREATE TABLE references (...)`. The 8th fact table is named `refs` across schema, docs, and SQL rules.

2. **Two-Pass Pipeline for Cache Correctness:**
   - **Pass 1 (`extractor.py`):** Pure per-file `ast` extraction producing `RawModuleFacts`, serialized and cached by `(file_path, content_hash)` in an internal `file_cache` table. Unchanged files skip `ast.parse`.
   - **Pass 2 (`resolver.py`):** Whole-workspace cross-file linking across all active `RawModuleFacts` in memory, resolving transitive `reexports` (with cycle guards), `imports`, `inherits`, `decorators`, `parameters`, and `refs`, then atomically writing the 9 fact tables in a single SQLite transaction.
   - *Why two passes:* If `b.py` changes while `a.py` is unchanged, `a.py`'s per-file AST facts stay cached while `a.py -> b.py` target bindings still update accurately during Pass 2. If zero files changed/added/deleted and `--rebuild` is not set, Pass 2 is skipped completely.

3. **Canonical Symbol IDs:**
   - Module symbol: `<module_id>` (e.g., `app.controllers.orders`)
   - Top-level symbol: `<module_id>:<name>` (e.g., `app.auth:CurrentUser`)
   - Nested/method symbol: `<module_id>:<QualName>` (e.g., `app.models:User.save`)
   - External symbol: `<mod>` or `<mod>:<name>` (e.g., `fastapi:Depends`)
   - Duplicate definitions in the same scope (e.g., `@overload` + implementation, or conditional `if/else` definitions): non-`@overload` implementations take priority for the canonical ID; secondary duplicates receive `#2`, `#3`, etc. so `symbols.id` primary keys never collide.

4. **Source Root Auto-Detection (`discovery.py`):**
   - If `source_roots` is not specified and `<root>/src` exists without `<root>/src/__init__.py`, `<root>/src` is automatically treated as a source root (`src/pyward/cli.py` -> `pyward.cli`) while remaining top-level packages (like `tests/`) are discovered relative to `<root>` without double-indexing `src/`.

---

## 2. Module Breakdown

| Module | Responsibility |
| :--- | :--- |
| `src/pyward/schema.py` | `SCHEMA_VERSION`, `SCHEMA_SQL` (`meta`, `file_cache`, 9 fact tables + `entrypoints`, indexes), `init_db()` |
| `src/pyward/models.py` | Pass 1 `Raw*` dataclasses with JSON round-trip + Pass 2 `ResolvedWorkspace` and `IndexStats` |
| `src/pyward/discovery.py` | Workspace traversal, default/gitignore exclusions, `src/` auto-detection, module ID mapping |
| `src/pyward/extractor.py` | Pass 1 per-file AST extraction: scopes, `TYPE_CHECKING`, PEP 749/810 flags, `__all__`, imports, inherits, decorators, parameters, refs, dynamic escapes |
| `src/pyward/resolver.py` | Pass 2 cross-file linker: transitive `__init__.py` re-exports, aliases, class inheritance/method resolution, `self.`/`cls.` dispatch, `refs.resolution_status` |
| `src/pyward/store.py` | `FactStore` SQLite wrapper, SHA-256 incremental caching, atomic persistence, read-only SQL query helper |
| `src/pyward/cli.py` | `pyward facts [path] [--db PATH] [--source-root DIR] [--rebuild] [--json] [--sql QUERY]` |

---

## 3. Acceptance Criteria

1. All 9 core fact tables (`modules`, `symbols`, `imports`, `reexports`, `inherits`, `decorators`, `parameters`, `refs`, `dynamic_escapes`) are populated with FK integrity (`PRAGMA foreign_keys = ON`).
2. Transitive import-boundary CTE queries (Example 1) and FastAPI auth SQL queries (Example 2) from `docs/design-facts-and-rules.md` execute directly against the generated SQLite DB and produce the expected results.
3. Re-export chains (`__init__.py`) and aliased imports resolve to canonical defining `target_symbol_id` / `to_symbol_id` (Example 3), and cyclic re-exports terminate cleanly.
4. Warm re-runs achieve 100% `file_cache` hits and skip Pass 2; modifying a target module re-links importers without re-parsing unchanged importers; deleted files are pruned cleanly.
5. `pyward facts .` dogfoods cleanly on the `pyward` repository itself, and all tests + `ruff check .` pass.
