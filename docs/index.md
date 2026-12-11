# pyward

**Turn recurring Python code-review comments into CI checks.**

Write a rule in YAML, verify it against pass/fail fixtures, and block newly introduced violations in pull requests—even when calls cross `__init__.py` re-exports, local aliases, or module boundaries. On PyPI, **`pyward-rs`** is the package name and **`pyward`** is the CLI command.

[Try the example](quickstart.md){ .md-button .md-button--primary }
[View on GitHub](https://github.com/th2zz/pyward){ .md-button }

---

## One review comment, caught through re-exports and aliases

Say your team keeps commenting *"Pass an explicit `timeout=` on HTTPX calls"* on PRs. An author imports `fetch_json` from a helper package that re-exports `httpx.get`:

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

`pyward check .` resolves `fetch_json` -> `app.http:http_get` -> `httpx:get` and reports:

```text
error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/orders.py:5:12 (app.orders:load_order)
  witness path:
    1. [call] app.orders -> httpx (app/orders.py:5:12) | return fetch_json(f"https://api.example.com/orders/{order_id}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

Found 1 violation(s).
```

Adding `timeout=5.0` fixes the violation (`pyward: 0 violations found.`). Next, add `pyward check . --diff origin/main` in CI so legacy code stays quiet while new PRs are blocked.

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
- **[CI and pre-commit](ci-and-pre-commit.md)** — Adopt rules gradually with `--diff`, configure GitHub Actions, and add pre-commit hooks.
- **[CLI reference](cli-reference.md)** — Commands, flags, `pyproject.toml` config, and exit codes.
- **[How it works](how-it-works.md)** — Architecture pipeline, shared fact model, tested resolution limits, and reproducible benchmarks.
