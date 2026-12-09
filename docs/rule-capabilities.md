# pyward Rule Capabilities & Presets Reference

`pyward` is a **cross-file relational semantic and architectural linter**. Understanding the clean boundary between what it **can** and **cannot** check makes both human-authored and agent-authored rules reliable.

---

## 1. What `pyward` Can Check vs. Cannot Check (By Design)

| Can Check (Supported & Fast) | Cannot Check (Out of Scope / Use Another Tool) |
| :--- | :--- |
| **Transitive module import paths** (`A -> B -> C`, ignoring `TYPE_CHECKING` or lazy imports) | **Runtime values & dynamic strings** (e.g., `eval(user_input)`, URL strings built dynamically at runtime) |
| **Canonical symbol calls across aliases & `__init__.py` re-exports** (`from pkg import x as y; y()`) | **Path-sensitive control flow & taint tracking** (e.g., *"is `x` sanitized on every branch before `sink(x)`?"* → use Semgrep / CodeQL) |
| **Class inheritance hierarchies** (transitive `inherits_from`, `self.method()` dispatch) | **Full unannotated local type inference** (e.g., `obj = make(); obj.save()` without type hints → use `ty` / `pyright`) |
| **Decorator & callable parameter contracts** (`@router.post`, `user: CurrentUser`, `Depends(...)`) | **Single-file style, formatting, & local unused vars** (use **Ruff**) |
| **Entry-point reachability & dead symbols** (with `dynamic_escapes` confidence scoring) | **Purely syntactic AST pattern rewrites** (use **ast-grep**) |
| **Custom multi-table joins over the 9 fact tables** via read-only Tier 2 SQL (`query:`) | **Arbitrary imperative Python visitor plugins** (intentionally omitted for determinism, safety, and future Rust portability) |

---

## 2. Tier 1 YAML Presets (Covers ~90% of Rules)

Every rule accepts either flat top-level config keys or a nested `config:` block, plus optional `suggest:` and inline `tests:` (`pass:` / `fail:`).

### `forbid_import_path`
Forbids direct or transitive import paths from `from_modules` to `to_modules`.
- **Required:** `from_modules` (glob or list), `to_modules` (glob or list)
- **Optional:** `ignore_type_checking` (bool, default `true`), `ignore_lazy` (bool, default `false`), `suggest` (str)

### `forbid_call`
Forbids calls to canonical symbols (catching aliases and `__init__.py` re-exports).
- **Required:** `target_symbols` (symbol glob or list, e.g. `app.legacy_billing:charge`)
- **Optional:** `allow_in_modules` (glob or list), `forbid_in_modules` (glob or list), `suggest` (str)

### `require_contract`
Enforces a semantic contract on symbols matching `where:` using `require_any:`, `require_all:`, and/or `forbid:`.
- **Required:** `where` + at least one of `require_any`, `require_all`, `forbid`
- **`where` filters:** `in_modules`, `exclude_modules`, `symbol_kind`, `decorated_with`, `inherits_from`, `name_matches`
- **Clause keys (`require_any` / `require_all` / `forbid`):**
  - `calls` (symbol glob/list)
  - `imports` (module glob/list)
  - `has_parameter_annotation` (symbol/expr pattern or list)
  - `has_parameter_default_call` (symbol/expr pattern or list)
  - `has_decorator` (decorator pattern or list)
- **Optional:** `ignore_type_checking` (bool, default `true`), `suggest` (str)

### `dead_symbols`
Finds symbols unreachable from declared entry points and downgrades confidence when `dynamic_escapes` exist.
- **Optional:**
  - `entrypoints`: `{modules: [...], symbols: [...], decorators: [...]}`
  - `include_kinds` (default `["function", "async_function", "class", "method"]`)
  - `ignore_dunder` (bool, default `true`)
  - `ignore_public_all_exports` (bool, default `true`)
  - `downgrade_on_dynamic_escapes` (bool, default `true`)
  - `min_confidence` (`high` | `medium` | `low`, default `high`)
  - `suggest` (str)

---

## 3. Tier 2 Escape Hatch (`query:`)

When Tier 1 presets are insufficient, omit `preset` and provide a read-only SQLite `query:` against the 9 fact tables (`modules`, `symbols`, `imports`, `reexports`, `inherits`, `decorators`, `parameters`, `refs`, `dynamic_escapes`) and `entrypoints`.

Returned rows should project `file_path` (or `file`), `line`, `col`, and optional `primary_symbol_id` (or `symbol`), `message`, `hint`, and `confidence`.
