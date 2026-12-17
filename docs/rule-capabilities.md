# Rules and Examples

`pyward` is a **cross-file relational semantic and architectural linter** built to enforce deterministic guardrails for both humans and coding agents.

---

## 1. Quick example & repository suites

Start with the runnable quickstart rule ([`examples/quickstart/.pyward/rules/httpx_timeout.yaml`](https://github.com/th2zz/pyward/blob/main/examples/quickstart/.pyward/rules/httpx_timeout.yaml)), which enforces `timeout=` on any `httpx` request even when reached through `__init__.py` re-exports and local aliases:

```yaml
rules:
  - id: httpx-require-timeout
    kind: call_contract
    severity: error
    targets: ["httpx:get", "httpx:post", "httpx:put", "httpx:delete", "httpx:request"]
    require_kwargs: ["timeout"]
    message: "Pass an explicit team timeout= on every httpx request."
    suggest: "Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers."
```

Run the full set of example suites shipped in the repository (`40` inline & companion fixtures across `16` rules):

```bash
uvx --from pyward-rs==0.3.0 pyward test-rules examples/rules
```

- [`examples/rules/web_architecture.yaml`](https://github.com/th2zz/pyward/blob/main/examples/rules/web_architecture.yaml) — layered imports, client library encapsulation, centralized config (`web_architecture_test.yaml`)
- [`examples/rules/agent_guardrails.yaml`](https://github.com/th2zz/pyward/blob/main/examples/rules/agent_guardrails.yaml) — HTTP timeouts, `shell=True`, dynamic SQL strings, blocking I/O in `async`, HTTP in loops, `@dataclass(kw_only=True)`, typed bounded functions (`agent_guardrails_test.yaml`)
- [`examples/rules/showcase.yaml`](https://github.com/th2zz/pyward/blob/main/examples/rules/showcase.yaml) — all major Tier 1 rule kinds with inline `tests:`
- [`examples/rules/sql_escape_hatch.yaml`](https://github.com/th2zz/pyward/blob/main/examples/rules/sql_escape_hatch.yaml) — Tier 2 read-only SQL `query:` example

---

## 2. What `pyward` Can Check vs. Cannot Check (By Design)

| Can Check (Supported & Fast) | Cannot Check (Out of Scope / Use Another Tool) |
| :--- | :--- |
| **Transitive module import paths** (`A -> B -> C`, ignoring `TYPE_CHECKING` or lazy imports) | **Runtime values & dynamic strings** (e.g., `eval(user_input)`, URLs built dynamically) |
| **Library encapsulation boundaries** (restrict external or internal imports to a layer, with `allow_symbols`) | **Path-sensitive control flow & taint tracking** (e.g., *"is `x` sanitized on every branch before `sink(x)`?"* → use Semgrep / CodeQL) |
| **Canonical symbol usage across aliases, re-exports, & inheritance** (`call`, `attribute`, `load`, `inherits`) | **Full unannotated local type inference** (e.g., `obj = make(); obj.save()` without type hints → use `ty` / `pyright`) |
| **Call-site argument & context contracts** (`timeout=`, `shell=True`, f-string/concat SQL, async/loop bans) | **Single-file style, formatting, & local unused vars** (use **Ruff**) |
| **Decorator, parameter-type, return-type, line-budget, & inheritance contracts** (`@router.post`, `@dataclass(kw_only=True)`) | **Purely syntactic AST pattern rewrites** (use **ast-grep**) |
| **Entry-point reachability & PR-diff dead symbols** (with `dynamic_escapes` confidence scoring) | **Arbitrary imperative Python visitor plugins** (intentionally omitted for determinism, safety, and Rust engine portability) |
| **Custom multi-table joins over the fact tables** via read-only Tier 2 SQL (`query:`) | |

---

## 3. The 6 Tier 1 YAML Rule Kinds (~95% of Guardrails)

Every rule specifies `kind:` (or `preset:`) and accepts flat top-level keys or a nested `config:` block, plus optional `suggest:` and anti-cheating suppression settings (`allow_inline_ignore`, `require_ignore_reason`). Test fixtures can live inline under `tests:` or in a companion `*_test.yaml` file under `rule_tests:`.

### 1. `forbid_import_path`
Forbids direct or transitive import paths from `from` (`from_modules`) to `to` (`to_modules`).

- **Required:** `from` (or `from_modules`), `to` (or `to_modules`)
- **Optional:** `exclude_through` (module glob or list excluded from transitive BFS traversal while keeping direct imports audited), `ignore_type_checking` (bool, default `true`), `ignore_lazy` (bool, default `false`), `suggest` (str)

### 2. `restrict_import`
Restricts imports of internal or third-party targets to specific allowed layers (`allow_in`), with optional symbol-level exemptions (`allow_symbols`).

- **Required:** `targets` (module/library globs), `allow_in` (module globs)
- **Optional:** `allow_symbols` (symbol/submodule globs, e.g. `httpx:*Error`), `mode` (`direct` | `transitive`, default `direct`), `ignore_type_checking` (bool, default `true`), `ignore_lazy` (bool, default `false`), `suggest` (str)

### 3. `forbid_usage` *(generalizes `forbid_call`)*
Forbids usages of canonical symbols across `call`, `attribute`, `load`, and `inherits` (catching `os.getenv(...)`, `os.environ[...]`, `class X(BaseSettings)`, aliases, and `__init__.py` re-exports).

- **Required:** `targets` (or `target_symbols`)
- **Optional:** `allow_in` (`allow_in_modules`), `forbid_in` (`forbid_in_modules`), `kinds` (subset of `["call", "attribute", "load", "inherits"]`, default all four), `suggest` (str)
- *(Note: `forbid_call` remains supported as a call-only alias of `forbid_usage`.)*

### 4. `call_contract`
Enforces argument, keyword, async, and loop constraints at resolved call sites (alias- and re-export-aware).

- **Required:** `targets` (or `target_symbols`) + at least one constraint:
  - `require_kwargs` / `forbid_kwargs` (kwarg name or list)
  - `require_kwarg_values` / `forbid_kwarg_values` (mapping of kwarg -> scalar literal)
  - `min_args` / `max_args` (non-negative int)
  - `forbid_arg_kinds` (subset of `["fstring", "str_concat", "str_format", "literal", "starred"]`)
  - `forbid_arg_regex` (mapping of positional index `"0"` or kwarg name -> regex string)
  - `forbid_in_async` (bool)
  - `forbid_in_loop` (bool)
- **Optional:** `allow_in`, `forbid_in`, `suggest` (str)

### 5. `require_contract`
Enforces semantic contracts on symbols matching `where:` using `require_any:`, `require_all:`, and/or `forbid:`.

- **Required:** `where` + at least one of `require_any`, `require_all`, `forbid`
- **`where` filters:** `in_modules`, `exclude_modules`, `symbol_kind`, `decorated_with`, `inherits_from`, `name_matches`
- **Clause keys (`require_any` / `require_all` / `forbid`):**
  - `calls` (symbol glob/list)
  - `imports` (module glob/list)
  - `has_parameter_annotation` (symbol/expr pattern or list)
  - `has_parameter_default_call` (symbol/expr pattern or list)
  - `has_decorator` (decorator pattern or list)
  - `has_decorator_kwarg` (kwarg name pattern or list)
  - `decorator_kwarg_values` (mapping of kwarg -> scalar literal)
  - `require_typed_params` (bool)
  - `require_return_annotation` (bool)
  - `max_lines` (int >= 1)
- **Optional:** `ignore_type_checking` (bool, default `true`), `ignore_lazy` (bool, default `false`), `suggest` (str)

### 6. `dead_symbols`
Finds symbols unreachable from declared entry points and downgrades confidence when `dynamic_escapes` exist. Reachability still traces across tests and external callers even when diagnostic reporting is scoped with `in_modules` / `exclude_modules`.

- **Optional:**
  - `in_modules` / `exclude_modules` (module globs scoping reported diagnostics)
  - `entrypoints`: `{modules: [...], symbols: [...], decorators: [...]}`
  - `entrypoint_packs`: list (e.g. `["fastapi", "pytest", "pydantic", "cli-main", "pyproject-scripts"]`)
  - `include_kinds` (default `["function", "async_function", "class", "method"]`)
  - `ignore_dunder` (bool, default `true`)
  - `ignore_public_all_exports` (bool, default `true`)
  - `ignore_nested_functions` (bool, default `true`; excludes nested `function`/`async_function` closures defined inside another `function`, `async_function`, or `method`)
  - `downgrade_on_dynamic_escapes` (bool, default `true`)
  - `min_confidence` (`high` | `medium` | `low`, default `high`)
  - `suggest` (str)

---

## 4. Anti-Cheating Inline Suppression Control

Inline suppressions use `# pyward: ignore[rule-id] -- <reason>` (on the offending line or the comment line directly above).

- **Disabled by default (`allow_inline_ignore: false`):** Coding agents and PR authors cannot silence architectural or security rules with inline comments unless a maintainer explicitly sets `allow_inline_ignore: true` on that rule.
- **Reason required (`require_ignore_reason: true`):** Even when opted in, suppressions without `-- <reason>` are rejected.

---

## 5. Tier 2 Escape Hatch (`query:`)

When Tier 1 kinds are insufficient, omit `kind`/`preset` and provide a read-only SQLite `query:` against the fact tables (`modules`, `symbols`, `imports`, `reexports`, `inherits`, `decorators`, `parameters`, `refs`, `call_sites`, `dynamic_escapes`, `entrypoints`).

Returned rows should project `file_path` (or `file`), `line`, `col`, and optional `primary_symbol_id` (or `symbol`), `message`, `hint`, and `confidence`. See the full [Fact Schema & Diagnostic JSON Spec](https://github.com/th2zz/pyward/blob/main/docs/design-facts-and-rules.md) for table columns and indexes, and [How it works](how-it-works.md) for how Tier 1 and Tier 2 share the extracted fact graph.

---

## 6. Separating Tests Into `*_test.yaml`

Keep policy files short and scannable by putting test fixtures into a companion `<name>_test.yaml` file:

```yaml
rule_tests:
  my-rule-id:
    pass:
      - name: allowed_case
        files:
          src/ok.py: |
            ...
    fail:
      - name: violation_case
        files:
          src/bad.py: |
            ...
        expect:
          - file: src/bad.py
```

`pyward test-rules` automatically discovers `*_test.yaml` in directories and auto-loads `<stem>_test.yaml` when passed `<stem>.yaml`.
