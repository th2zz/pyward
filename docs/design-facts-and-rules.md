# Fact Schema & Rule Engine Design

`pyward` models a Python codebase as a **small, normalized relational database** of cross-file semantic facts. Every built-in check (dead code, transitive import boundaries) and every user- or agent-authored custom rule queries the **same 10 fact tables** plus a derived `entrypoints` relation.

---

## 1. Architecture Pipeline

```text
Python files ──► Fact Extractor (per-file AST + cross-file resolver, cached by SHA-256)
                      │
                      ▼
               10 Core Fact Tables (SQLite)
                      │
                      ├──► Entry-Point Packs ──► entrypoints(symbol_id, reason, pack)
                      │
                      ▼
               Rule Evaluator (Tier 1 native Rust evaluators, or Tier 2 raw SQL)
                      │
                      ▼
               Witness Path Builder + Diff Filter (--diff) ──► text / json / sarif
```

### Why SQLite & Two-Tier Rules?
Modeling code as relational tables follows proven prior art (**CodeQL**, **Glean**, **Kythe**), adapted specifically for fast Python pre-commit and coding-agent workflows ([ADR 0001](adr/0001-declarative-six-kind-rule-model-and-sql-escape-hatch.md)). Tier 1 YAML presets handle ~95% of architectural boundaries, call contracts, and entry-point dead code cleanly, while Tier 2 read-only SQLite SQL (`query:`) handles bespoke multi-table joins and per-library exemption matrices without forcing users or agents to learn a proprietary query language.

### Python 3.14 & 3.15 Semantics
- **Deferred annotations (PEP 749, Python 3.14):** Type annotations on functions, parameters, and attributes are extracted into `parameters.annotation_expr` / `annotation_symbol_id` and `refs` (`ref_kind = 'annotation'`) *without* assuming eager runtime evaluation at module import time. Rules can distinguish runtime dependencies from annotation-only references.
- **Lazy imports (PEP 810, Python 3.15):** `lazy import ...` / `lazy from ... import ...` statements (as well as function-local imports inside `in_symbol_id IS NOT NULL`) set `imports.is_lazy = 1`. Architectural rules can choose whether lazy or `TYPE_CHECKING` imports (`is_type_checking = 1`) count toward forbidden dependency paths.

---

## 2. The Core Fact Tables (SQLite DDL — Schema v2)

In addition to the 10 core fact tables and `entrypoints` below, `.pyward/cache.sqlite` stores internal zstd-compressed binary `postcard` and negative parse caches (`file_cache`, `parse_error_cache`, and split string-interned `workspace_cache` blobs `core_blob`/`refs_blob`/`parameters_blob`/`call_sites_blob`, tracked by `meta.cache_format = 'postcard_zstd_v2'`) without bumping Schema v2.

```sql
PRAGMA foreign_keys = ON;

-- 1. Python modules discovered in the workspace
CREATE TABLE modules (
    id               TEXT PRIMARY KEY, -- dotted module name, e.g. 'app.controllers.orders'
    file_path        TEXT NOT NULL UNIQUE, -- workspace-relative POSIX path
    is_package       INTEGER NOT NULL CHECK (is_package IN (0, 1)), -- 1 for __init__.py
    content_hash     TEXT NOT NULL,    -- SHA-256 hex digest for incremental caching
    has_explicit_all INTEGER NOT NULL DEFAULT 0 CHECK (has_explicit_all IN (0, 1)),
    has_dynamic_all  INTEGER NOT NULL DEFAULT 0 CHECK (has_dynamic_all IN (0, 1)),
    has_main_guard   INTEGER NOT NULL DEFAULT 0 CHECK (has_main_guard IN (0, 1)) -- if __name__ == '__main__'
);

-- 2. Named definitions within modules (module itself, classes, functions, methods, module vars)
CREATE TABLE symbols (
    id                     TEXT PRIMARY KEY, -- canonical qualified ID, e.g. 'app.controllers.orders:OrderController.create'
    module_id              TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    parent_symbol_id       TEXT REFERENCES symbols(id) ON DELETE CASCADE,
    name                   TEXT NOT NULL,    -- unqualified identifier
    kind                   TEXT NOT NULL CHECK (kind IN ('module', 'class', 'function', 'async_function', 'method', 'variable')),
    visibility             TEXT NOT NULL CHECK (visibility IN ('public', 'internal', 'private')), -- '_', '__' conventions
    is_exported            INTEGER NOT NULL DEFAULT 0 CHECK (is_exported IN (0, 1)), -- 1 if in __all__ or public module API
    is_async               INTEGER NOT NULL DEFAULT 0 CHECK (is_async IN (0, 1)),
    return_annotation_expr TEXT,
    line                   INTEGER NOT NULL,
    col                    INTEGER NOT NULL,
    end_line               INTEGER NOT NULL,
    end_col                INTEGER NOT NULL
);

-- 3. Import edges and symbol bindings
CREATE TABLE imports (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    from_module_id   TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    to_module_id     TEXT NOT NULL,    -- resolved dotted target module (may be external)
    imported_name    TEXT,             -- NULL for 'import pkg.mod', '*' for wildcard, else symbol/submodule name
    alias            TEXT NOT NULL,    -- local bound name inside from_module_id / in_symbol_id
    target_symbol_id TEXT,             -- resolved canonical symbol ID when internal & resolved
    is_internal      INTEGER NOT NULL CHECK (is_internal IN (0, 1)),
    is_type_checking INTEGER NOT NULL DEFAULT 0 CHECK (is_type_checking IN (0, 1)),
    is_lazy          INTEGER NOT NULL DEFAULT 0 CHECK (is_lazy IN (0, 1)), -- PEP 810 lazy import
    in_symbol_id     TEXT REFERENCES symbols(id) ON DELETE CASCADE, -- NULL if module-level, else enclosing fn/method
    line             INTEGER NOT NULL,
    col              INTEGER NOT NULL
);

-- 4. Package/module re-exports (e.g. __init__.py exposing symbols from submodules)
CREATE TABLE reexports (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    exporting_module_id TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    exported_name       TEXT NOT NULL,
    target_symbol_id    TEXT NOT NULL, -- canonical symbol ID at original definition site
    is_in_all           INTEGER NOT NULL DEFAULT 0 CHECK (is_in_all IN (0, 1)),
    line                INTEGER NOT NULL,
    col                 INTEGER NOT NULL
);

-- 5. Class inheritance edges (MRO foundations)
CREATE TABLE inherits (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    class_symbol_id TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    base_expr       TEXT NOT NULL,     -- raw base expression, e.g. 'BaseService' or 'pydantic.BaseModel'
    base_symbol_id  TEXT,              -- resolved canonical symbol ID if resolvable
    position        INTEGER NOT NULL,  -- 0-based base class index
    line            INTEGER NOT NULL,
    col             INTEGER NOT NULL
);

-- 6. Decorators attached to classes, functions, and methods
CREATE TABLE decorators (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    target_symbol_id   TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    decorator_expr     TEXT NOT NULL,  -- raw expression without '@'
    resolved_symbol_id TEXT,           -- resolved target if statically known
    root_name          TEXT NOT NULL,  -- leftmost identifier, e.g. 'router' in '@router.post("/orders")'
    attr_name          TEXT,           -- trailing attribute if dotted, e.g. 'post'
    is_call            INTEGER NOT NULL CHECK (is_call IN (0, 1)),
    arg_summary_json   TEXT NOT NULL DEFAULT '{}', -- positional/keyword literals for framework packs
    line               INTEGER NOT NULL,
    col                INTEGER NOT NULL
);

-- 7. Callable parameters (annotations & defaults, critical for DI / FastAPI / auth invariants)
CREATE TABLE parameters (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    symbol_id              TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    name                   TEXT NOT NULL,
    position               INTEGER NOT NULL,
    kind                   TEXT NOT NULL CHECK (kind IN ('posonly', 'arg', 'vararg', 'kwonly', 'kwarg')),
    annotation_expr        TEXT,       -- raw annotation text (supports PEP 749 deferred annotations)
    annotation_symbol_id   TEXT,       -- resolved canonical symbol ID of the primary annotation type
    default_expr           TEXT,       -- raw default expression text
    default_call_symbol_id TEXT,       -- e.g. resolved 'fastapi:Depends' if default is Depends(...)
    line                   INTEGER NOT NULL,
    col                    INTEGER NOT NULL
);

-- 8. Cross-file and intra-module references (calls, loads, annotations, attribute access)
-- Note: Named `refs` rather than `references` because `REFERENCES` is an SQL reserved keyword.
CREATE TABLE refs (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    from_module_id    TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    from_symbol_id    TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    to_symbol_id      TEXT,            -- resolved canonical target symbol ID (NULL if unresolved)
    raw_expr          TEXT NOT NULL,   -- source expression text
    ref_kind          TEXT NOT NULL CHECK (ref_kind IN ('call', 'load', 'annotation', 'attribute')),
    resolution_status TEXT NOT NULL CHECK (resolution_status IN ('resolved', 'external', 'dynamic', 'unresolved')),
    line              INTEGER NOT NULL,
    col               INTEGER NOT NULL
);

-- 9. Call-site argument & context metadata (Category C guardrails)
CREATE TABLE call_sites (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    from_module_id TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    from_symbol_id TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    to_symbol_id   TEXT,
    raw_expr       TEXT NOT NULL,
    arg_count      INTEGER NOT NULL,
    pos_args_json  TEXT NOT NULL DEFAULT '[]',
    kwargs_json    TEXT NOT NULL DEFAULT '{}',
    in_loop        INTEGER NOT NULL DEFAULT 0 CHECK (in_loop IN (0, 1)),
    in_async       INTEGER NOT NULL DEFAULT 0 CHECK (in_async IN (0, 1)),
    line           INTEGER NOT NULL,
    col            INTEGER NOT NULL
);

-- 10. Dynamic language features that limit static certainty
CREATE TABLE dynamic_escapes (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id   TEXT NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    symbol_id   TEXT REFERENCES symbols(id) ON DELETE CASCADE, -- NULL if module-level
    kind        TEXT NOT NULL CHECK (kind IN (
                    'getattr', 'importlib', 'globals_locals',
                    'exec_eval', 'wildcard_import', 'dynamic_all'
                )),
    target_hint TEXT,                  -- string literal hint if statically observable, e.g. 'plugins.billing'
    line        INTEGER NOT NULL,
    col         INTEGER NOT NULL
);

-- Indexes for fast relational queries and shortest-path traversal
CREATE INDEX idx_symbols_module ON symbols(module_id);
CREATE INDEX idx_imports_from_to ON imports(from_module_id, to_module_id);
CREATE INDEX idx_imports_target ON imports(target_symbol_id);
CREATE INDEX idx_reexports_target ON reexports(target_symbol_id);
CREATE INDEX idx_inherits_base ON inherits(base_symbol_id);
CREATE INDEX idx_decorators_target ON decorators(target_symbol_id);
CREATE INDEX idx_parameters_symbol ON parameters(symbol_id);
CREATE INDEX idx_refs_from ON refs(from_symbol_id);
CREATE INDEX idx_refs_to ON refs(to_symbol_id);
CREATE INDEX idx_call_sites_from ON call_sites(from_symbol_id);
CREATE INDEX idx_call_sites_to ON call_sites(to_symbol_id);
CREATE INDEX idx_dynamic_module ON dynamic_escapes(module_id);
```

### Derived Relation: `entrypoints`

Framework and project entry-point packs populate a derived table (or materialized view) before dead-code and reachability rules run:

```sql
CREATE TABLE entrypoints (
    symbol_id TEXT NOT NULL REFERENCES symbols(id) ON DELETE CASCADE,
    reason    TEXT NOT NULL, -- e.g. 'FastAPI route @router.post', 'pyproject [project.scripts]'
    pack      TEXT NOT NULL, -- e.g. 'fastapi', 'pytest', 'pydantic', 'cli-main', 'pyproject-scripts'
    PRIMARY KEY (symbol_id, pack)
);
```

For example, the `fastapi` pack marks any function/method with a `decorators` row where `attr_name IN ('get', 'post', 'put', 'delete', 'patch', 'options', 'head', 'websocket')` as an entry point, and also marks functions passed into `Depends(...)` (`parameters.default_call_symbol_id`).

---

## 3. Two-Tier Rule Model & 4 Concrete Examples

Every rule file supports inline `tests.pass` and `tests.fail` multi-file fixtures (or companion `*_test.yaml` files), validated by `pyward test-rules`. See [rule-capabilities.md](rule-capabilities.md) for the full 6-kind Tier 1 catalog.

### Example 1 — Transitive Import Boundary (Tier 1 YAML Preset)

> *"Controllers must never reach routers, even through helpers. Ignore `TYPE_CHECKING` imports, and report the exact witness path."*

```yaml
id: no-controller-to-router
severity: error
preset: forbid_import_path
message: "Controllers must not depend on routers (even transitively)."
config:
  from_modules: "app.controllers.**"
  to_modules: "app.routers.**"
  ignore_type_checking: true
  ignore_lazy: false
  suggest: "Move shared request/response schemas into app.schemas and depend on those instead."
tests:
  pass:
    - name: type_checking_only_is_allowed
      files:
        app/routers/orders.py: |
          def create_order_route(): ...
        app/controllers/orders.py: |
          from typing import TYPE_CHECKING
          if TYPE_CHECKING:
              from app.routers.orders import create_order_route
  fail:
    - name: transitive_via_helper
      files:
        app/routers/orders.py: |
          def router_helper(): ...
        app/helpers/links.py: |
          from app.routers.orders import router_helper
        app/controllers/orders.py: |
          from app.helpers.links import router_helper
      expect:
        - rule: no-controller-to-router
          witness_modules:
            - app.controllers.orders
            - app.helpers.links
            - app.routers.orders
```

*How it evaluates:* A native BFS over internal `imports` (`WHERE is_internal = 1 AND is_type_checking = 0`) traverses from modules matching `from_modules` to modules matching `to_modules`, returning the shortest hop chain with exact `line:col` for each edge.

---

### Example 2 — Framework Semantic Invariant (Tier 1 `require_contract` + Tier 2 SQL Escape Hatch)

> *"Every FastAPI mutating route (`@router.post`, `@router.put`, `@router.delete`, `@router.patch`) must declare a `CurrentUser`-annotated parameter OR call `auth.require_permission`."*

In practice, most semantic invariants do **not** require raw SQL — they are expressed directly using the Tier 1 `require_contract` preset:

```yaml
id: fastapi-mutating-routes-require-auth
severity: error
preset: require_contract
message: "Mutating FastAPI route handler is missing CurrentUser dependency or auth.require_permission() call."
where:
  decorated_with:
    - "router.post"
    - "router.put"
    - "router.delete"
    - "router.patch"
    - "app.post"
    - "app.put"
    - "app.delete"
    - "app.patch"
require_any:
  has_parameter_annotation:
    - "app.auth:CurrentUser"
  calls:
    - "app.auth:require_permission"
suggest: "Add a `user: CurrentUser` parameter or call `app.auth.require_permission(...)`."
tests:
  pass:
    - name: authenticated_via_parameter_annotation
      files:
        app/auth.py: |
          class CurrentUser: ...
          def require_permission(perm: str): ...
        app/routers/orders.py: |
          from app.auth import CurrentUser
          @router.post("/orders")
          def create_order(user: CurrentUser):
              return {"ok": True}
    - name: authenticated_via_explicit_call_alias
      files:
        app/auth.py: |
          def require_permission(perm: str): ...
        app/routers/orders.py: |
          from app.auth import require_permission as check_perm
          @router.delete("/orders/{id}")
          def delete_order(id: int):
              check_perm("orders:delete")
  fail:
    - name: unauthenticated_post_route
      files:
        app/auth.py: |
          class CurrentUser: ...
          def require_permission(perm: str): ...
        app/routers/orders.py: |
          @router.post("/orders")
          def create_order():
              return {"ok": True}
      expect:
        - rule: fastapi-mutating-routes-require-auth
          file: app/routers/orders.py
          symbol: create_order
```

And when an organization needs a truly bespoke multi-join check not covered by Tier 1 presets, the Tier 2 `query:` SQL escape hatch queries the exact same tables:

```yaml
id: fastapi-mutating-routes-require-auth-sql
severity: error
message: "Mutating FastAPI route handler is missing CurrentUser dependency or auth.require_permission() call."
query: |
  SELECT
      s.id          AS primary_symbol_id,
      m.file_path   AS file_path,
      s.line        AS line,
      s.col         AS col,
      'Move auth check into a CurrentUser parameter or call app.auth.require_permission(...).' AS hint
  FROM symbols s
  JOIN modules m ON m.id = s.module_id
  JOIN decorators d ON d.target_symbol_id = s.id
  WHERE d.root_name IN ('router', 'app')
    AND d.attr_name IN ('post', 'put', 'delete', 'patch')
    AND NOT EXISTS (
        SELECT 1 FROM parameters p
        WHERE p.symbol_id = s.id
          AND (
              p.annotation_symbol_id = 'app.auth:CurrentUser'
              OR p.annotation_expr LIKE '%CurrentUser%'
          )
    )
    AND NOT EXISTS (
        SELECT 1 FROM refs r
        WHERE r.from_symbol_id = s.id
          AND r.ref_kind = 'call'
          AND r.to_symbol_id = 'app.auth:require_permission'
    );
```

---

### Example 3 — Alias- & Re-Export-Proof Forbidden Call (Tier 1 YAML Preset)

> *"Never call `app.legacy_billing.charge` (even via an alias or `__init__.py` re-export) outside `app.compat.*`."*

```yaml
id: no-legacy-billing-outside-compat
severity: error
preset: forbid_call
message: "Calls to app.legacy_billing.charge are forbidden outside app.compat.*."
config:
  target_symbols:
    - "app.legacy_billing:charge"
  allow_in_modules:
    - "app.compat.**"
  suggest: "Call app.billing.v2.charge_customer() instead."
tests:
  pass:
    - name: allowed_inside_compat_adapter
      files:
        app/legacy_billing.py: |
          def charge(amount: int): ...
        app/compat/billing_adapter.py: |
          from app.legacy_billing import charge
          def legacy_charge(amount: int):
              return charge(amount)
  fail:
    - name: blocked_through_reexport_and_alias
      files:
        app/legacy_billing.py: |
          def charge(amount: int): ...
        app/services/__init__.py: |
          from app.legacy_billing import charge as legacy_charge
        app/checkout/flow.py: |
          from app.services import legacy_charge as do_bill
          def run():
              do_bill(100)
      expect:
        - rule: no-legacy-billing-outside-compat
          file: app/checkout/flow.py
          line: 3
```

Because `refs.to_symbol_id` resolves through `reexports` and `imports.alias`, `do_bill(100)` resolves canonically to `app.legacy_billing:charge` — catching what syntactic tools like `ast-grep` miss.

---

### Example 4 — Entry-Point-Aware Dead Symbol / Unused Export (Tier 1 YAML + `--diff`)

> *"Find functions, classes, and methods unreachable from declared entry points, downgrade confidence when dynamic escapes are present, and gate PRs with `--diff`."*

```yaml
id: no-dead-symbols
severity: warning
preset: dead_symbols
message: "Symbol is unreachable from any configured entry point."
config:
  entrypoint_packs:
    - fastapi
    - pytest
    - pydantic
    - cli-main
    - pyproject-scripts
  include_kinds: ["function", "async_function", "class", "method"]
  ignore_dunder: true
  ignore_public_all_exports: true
  # Downgrade confidence from 'high' to 'medium' if the defining module uses getattr/importlib/globals
  downgrade_on_dynamic_escapes: true
  min_confidence: high
tests:
  pass:
    - name: reachable_from_fastapi_route
      files:
        app/helpers.py: |
          def compute_total(x: int) -> int:
              return x * 2
        app/routes.py: |
          from app.helpers import compute_total
          @router.get("/total")
          def get_total():
              return compute_total(21)
  fail:
    - name: orphaned_helper_after_refactor
      files:
        app/helpers.py: |
          def compute_total(x: int) -> int:
              return x * 2
          def obsolete_discount(x: int) -> int:
              return x - 5
        app/routes.py: |
          from app.helpers import compute_total
          @router.get("/total")
          def get_total():
              return compute_total(21)
      expect:
        - rule: no-dead-symbols
          file: app/helpers.py
          symbol: obsolete_discount
          confidence: high
```

Running `pyward check . --diff origin/main` evaluates the current rules against both `origin/main` and `HEAD` (ratchet mode) and reports **only violations newly introduced in the current PR** (such as symbols that became newly unreachable). When a PR adds or tightens rules in `.pyward/rules/`, run a full `pyward check .` scan rather than `--diff` so pre-existing violations of the new rule are caught.

---

## 4. Structured Diagnostic & Witness Path JSON Schema

When invoked with `--format json`, `pyward` emits a deterministic, agent-consumable payload:

```json
{
  "schema_version": "1.0",
  "tool": "pyward",
  "tool_version": "0.3.0",
  "diff_base": "origin/main",
  "diagnostics": [
    {
      "rule_id": "no-controller-to-router",
      "severity": "error",
      "confidence": "high",
      "message": "Controllers must not depend on routers (even transitively).",
      "primary_location": {
        "file": "app/controllers/orders.py",
        "line": 1,
        "col": 1,
        "symbol": "app.controllers.orders"
      },
      "witness_path": [
        {
          "hop": 1,
          "kind": "import",
          "from_module": "app.controllers.orders",
          "to_module": "app.helpers.links",
          "file": "app/controllers/orders.py",
          "line": 1,
          "col": 1,
          "snippet": "from app.helpers.links import router_helper"
        },
        {
          "hop": 2,
          "kind": "import",
          "from_module": "app.helpers.links",
          "to_module": "app.routers.orders",
          "file": "app/helpers/links.py",
          "line": 1,
          "col": 1,
          "snippet": "from app.routers.orders import router_helper"
        }
      ],
      "uncertainty": [],
      "suggested_fix": "Move shared request/response schemas into app.schemas and depend on those instead."
    }
  ]
}
```

---

## 5. Explicit Non-Goals

To keep static analysis fast, deterministic, and low-noise, `pyward` explicitly avoids:
1. **Full whole-program type inference:** Leave general type checking to `ty` / `pyright`; `pyward` uses annotations, lexical aliases, and class inheritance.
2. **Salsa-style keystroke IDE incrementalism:** Content-hashed per-file caching in SQLite is sufficient for sub-second CLI, pre-commit, and CI runs.
3. **Flow-sensitive interprocedural call graphs (JARVIS-style):** Overkill for application-level custom rules and fragile on dynamic Python idioms.
4. **Single-file formatting or style rules:** Leave PEP 8, formatting, and single-file lints (`F401`, `F841`, etc.) to Ruff.
