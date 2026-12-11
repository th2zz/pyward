# pyward

**Customizable cross-file guardrails for Python — turn code-review comments and architecture conventions into deterministic CI checks.**

Write rules in YAML alongside BDD-style `pass`/`fail` behavioral fixtures (`pyward test-rules`), verify them deterministically across files, imports, and module boundaries, and enforce them across local coding-agent loops, pre-commit, and CI (`pyward check --diff`)—with inline bypasses disabled by default.

[Try the example](quickstart.md){ .md-button .md-button--primary }
[View on GitHub](https://github.com/th2zz/pyward){ .md-button }

---

## One guardrail in action

Prose conventions in `AGENTS.md` or review comments like *"Pass an explicit `timeout=` on HTTPX calls"* are easy for both humans and coding agents to overlook when calls pass through helper modules. Here, `app/orders.py` imports `fetch_json` from a package that re-exports `httpx.get`:

=== "Python code (`app/`)"

    ```python
    # examples/quickstart/app/http/__init__.py
    from httpx import get as http_get

    __all__ = ["http_get"]
    ```

    ```python
    # examples/quickstart/app/orders.py
    from app.http import http_get as fetch_json


    def load_order(order_id: str):
        return fetch_json(f"https://api.example.com/orders/{order_id}")
    ```

=== "YAML rule (`.pyward/rules/httpx_timeout.yaml`)"

    ```yaml
    rules:
      - id: httpx-require-timeout
        kind: call_contract
        severity: error
        targets: ["httpx:get", "httpx:post", "httpx:put", "httpx:delete", "httpx:request"]
        require_kwargs: ["timeout"]
        message: "Pass an explicit team timeout= on every httpx request."
        suggest: "Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers."
        tests:
          pass:
            - name: explicit_timeout_through_reexport_and_alias
              files:
                app/__init__.py: ""
                app/http/__init__.py: |
                  from httpx import get as http_get
                  __all__ = ["http_get"]
                app/orders.py: |
                  from app.http import http_get as fetch_json

                  def load_order(order_id: str):
                      return fetch_json(f"https://api.example.com/orders/{order_id}", timeout=5.0)
          fail:
            - name: missing_timeout_through_reexport_and_alias
              files:
                app/__init__.py: ""
                app/http/__init__.py: |
                  from httpx import get as http_get
                  __all__ = ["http_get"]
                app/orders.py: |
                  from app.http import http_get as fetch_json

                  def load_order(order_id: str):
                      return fetch_json(f"https://api.example.com/orders/{order_id}")
              expect:
                - rule: httpx-require-timeout
                  file: app/orders.py
                  line: 4
    ```

Run the example from a fresh checkout:

```bash
git clone --depth 1 https://github.com/th2zz/pyward.git
cd pyward/examples/quickstart
uvx --from pyward-rs==0.3.0 pyward test-rules
uvx --from pyward-rs==0.3.0 pyward check .
```

`pyward check .` traces `fetch_json` -> `app.http:http_get` -> `httpx:get`—catching the missing `timeout=` even though `httpx` never appears in `app/orders.py`:

```text
error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/orders.py:5:12 (app.orders:load_order)
  witness path:
    1. [call] app.orders -> httpx (app/orders.py:5:12) | return fetch_json(f"https://api.example.com/orders/{order_id}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

Found 1 violation(s).
```

Adding `timeout=5.0` fixes the violation (`pyward: 0 violations found.`). Add `pyward check . --diff origin/main` in CI so legacy code stays quiet while new human or agent PRs are gated automatically.

---

## Beyond one rule: what `pyward` enforces

`pyward` gives teams and coding-agent workflows a single deterministic verification engine across six rule kinds plus read-only SQLite SQL:

- **Layer & dependency boundaries:** Block transitive import paths (`forbid_import_path`) with exact witness hops, and confine SDKs like `sqlalchemy` or `httpx` to approved layers (`restrict_import` with `allow_symbols`).
- **Call & runtime safety contracts:** Require keywords (`timeout=`), forbid `shell=True`, ban f-string/concatenated SQL, block sync I/O inside `async` or loops (`call_contract`), and forbid direct `os.getenv`/`os.environ`/`BaseSettings` access outside config (`forbid_usage`).
- **Behavioral & structural invariants:** Enforce auth dependencies on mutating FastAPI routes, require `@dataclass(kw_only=True)`, and enforce typed signatures or line budgets (`require_contract`).
- **Entry-point-aware dead code:** Catch orphaned symbols introduced by refactors on PR diffs while factoring in FastAPI/pytest/Pydantic/CLI roots and `dynamic_escapes` confidence (`dead_symbols`).
- **Anti-cheating & agent feedback:** Inline `# pyward: ignore[...]` comments are rejected by default (`allow_inline_ignore: false`), and diagnostics emit structured JSON (`--format json`) and SARIF 2.1.0 (`--format sarif`) for CI and coding agents.

=== "Layer boundary (`forbid_import_path`)"

    ```yaml
    rules:
      - id: no-routers-from-controllers
        kind: forbid_import_path
        from: ["src.controllers.**"]
        to: ["src.routers.**"]
        message: "Controllers must not import routers, even through helpers."
    ```

=== "Auth contract (`require_contract`)"

    ```yaml
    rules:
      - id: mutating-routes-require-auth
        kind: require_contract
        where:
          decorated_with: ["router.post", "router.put", "router.delete"]
        require_any:
          has_parameter_annotation: ["app.auth:CurrentUser"]
          calls: ["app.auth:require_permission"]
        message: "Mutating route must declare CurrentUser or call require_permission()."
    ```

---

## Where `pyward` fits

`pyward` complements single-file linters, type checkers, and module-only import linters:

| | Built-in checks | Custom cross-file rules |
| :--- | :--- | :--- |
| **Single-file / syntactic** | **Ruff** (style, bugs, single-file imports) | **ast-grep**, **Semgrep** (AST patterns) |
| **Cross-file / semantic / architectural** | **ty / pyright** (types), **tach / import-linter** (module edges) | **`pyward`** (6 YAML rule kinds + read-only SQL over shared facts) |

---

## Next steps

- **[Quickstart](quickstart.md)** — Run the example, install `pyward-rs`, and add `.pyward/rules/` to your own repo.
- **[Rules and examples](rule-capabilities.md)** — Reference for all 6 YAML rule kinds, inline suppression controls, `*_test.yaml`, and Tier 2 SQL `query:`.
- **[CI and pre-commit](ci-and-pre-commit.md)** — Adopt rules gradually with `--diff`, configure GitHub Actions, pre-commit hooks, and agent verification loops.
- **[CLI reference](cli-reference.md)** — Commands, flags, `pyproject.toml` config, and exit codes.
- **[How it works](how-it-works.md)** — Architecture pipeline, shared fact model, tested resolution limits, and reproducible benchmarks.
