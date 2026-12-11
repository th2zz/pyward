# pyward

[![CI](https://github.com/th2zz/pyward/actions/workflows/ci.yml/badge.svg)](https://github.com/th2zz/pyward/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/pyward-rs.svg)](https://pypi.org/project/pyward-rs/)
[![Docs](https://img.shields.io/badge/docs-th2zz.github.io%2Fpyward-blue)](https://th2zz.github.io/pyward/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/th2zz/pyward/blob/main/LICENSE)

**Turn recurring Python code-review comments into CI checks.**

`pyward` lets Python teams write a rule in YAML, verify it with built-in pass/fail fixtures, and block newly introduced violations in pull requests—even when calls pass through `__init__.py` re-exports and local aliases. On PyPI, **`pyward-rs`** is the package name and **`pyward`** is the CLI command it installs.

---

## Catch a real review comment in two minutes

Suppose your team keeps commenting *"Always pass an explicit `timeout=` on HTTPX calls"* on PRs. An author imports `fetch_json` from an internal helper module, unaware it re-exports `httpx.get`:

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

Codify that review comment in `.pyward/rules/httpx_timeout.yaml` alongside inline pass/fail fixtures:

```yaml
# examples/quickstart/.pyward/rules/httpx_timeout.yaml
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

Run the example from a fresh checkout using `uvx` (zero install; `pyward-rs` downloads a prebuilt binary wheel):

```bash
git clone --depth 1 https://github.com/th2zz/pyward.git
cd pyward/examples/quickstart
uvx --from pyward-rs==0.3.0 pyward test-rules
uvx --from pyward-rs==0.3.0 pyward check .
```

`test-rules` verifies your rule fixtures first, and `check .` catches `fetch_json(...)` through the re-export and alias:

```text
[PASS] httpx-require-timeout (pass: explicit_timeout_through_reexport_and_alias)
[PASS] httpx-require-timeout (fail: missing_timeout_through_reexport_and_alias)

2/2 fixture(s) passed across 1 rule(s).
```

```text
error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/orders.py:5:12 (app.orders:load_order)
  witness path:
    1. [call] app.orders -> httpx (app/orders.py:5:12) | return fetch_json(f"https://api.example.com/orders/{order_id}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

Found 1 violation(s).
```

Fix the call in `app/orders.py` and re-run `check .`:

```python
def load_order(order_id: str):
    return fetch_json(f"https://api.example.com/orders/{order_id}", timeout=5.0)
```

```text
pyward: 0 violations found.
```

---

## Block new violations in pull requests

Existing codebases rarely pass every new rule on day one. Run `pyward check . --diff origin/main` in CI to evaluate the current rules against both `origin/main` and `HEAD`, reporting **only violations newly introduced by the PR**:

```bash
uvx --from pyward-rs==0.3.0 pyward check . --diff origin/main
```

When a PR modifies `.pyward/rules/`, run `pyward test-rules` and a full `pyward check .` scan instead of `--diff` so legacy code is checked against the updated policy. See the [CI and pre-commit guide](https://th2zz.github.io/pyward/ci-and-pre-commit/) for a complete GitHub Actions workflow (`fetch-depth: 0`, pinned `pyward-rs==0.3.0`, SARIF upload, and pre-commit hooks).

---

## Install

`pyward-rs` on PyPI installs the standalone `pyward` binary (Rust core, no Python runtime dependencies):

```bash
# Run on demand without modifying project dependencies
uvx --from pyward-rs==0.3.0 pyward test-rules

# Or install the `pyward` command globally / in a project
uv tool install pyward-rs==0.3.0
pip install pyward-rs==0.3.0
```

See [Quickstart](https://th2zz.github.io/pyward/quickstart/) for `uv add --dev`, platform wheel coverage, and `[tool.pyward]` discovery configuration in `pyproject.toml`.

---

## Where `pyward` fits

`pyward` complements single-file linters, type checkers, and module-only boundary tools:

| | Built-in checks | Custom cross-file rules |
| :--- | :--- | :--- |
| **Single-file / syntactic** | **Ruff** (style, bugs, single-file imports) | **ast-grep**, **Semgrep** (AST patterns) |
| **Cross-file / semantic / architectural** | **ty / pyright** (types), **tach / import-linter** (module edges) | **`pyward`** (6 YAML rule kinds + read-only SQL over shared facts) |

---

## Documentation

- **Documentation site:** [th2zz.github.io/pyward](https://th2zz.github.io/pyward/)
  - [Quickstart](https://th2zz.github.io/pyward/quickstart/) — runnable example, install options, and `pyproject.toml` layout discovery
  - [Rules and examples](https://th2zz.github.io/pyward/rule-capabilities/) — all 6 YAML rule kinds, inline suppressions, `*_test.yaml`, and Tier 2 SQL `query:`
  - [CI and pre-commit](https://th2zz.github.io/pyward/ci-and-pre-commit/) — gradual adoption with `--diff`, GitHub Actions workflow, and pre-commit config
  - [CLI reference](https://th2zz.github.io/pyward/cli-reference/) — `check`, `test-rules`, `presets`, `facts`, flags, and exit codes
  - [How it works](https://th2zz.github.io/pyward/how-it-works/) — architecture diagram, shared fact tables, tested limits, and benchmarks
- **Repository references:** [Fact Schema & Diagnostic JSON Spec](https://github.com/th2zz/pyward/blob/main/docs/design-facts-and-rules.md) · [Roadmap](https://github.com/th2zz/pyward/blob/main/ROADMAP.md) · [Changelog](https://github.com/th2zz/pyward/blob/main/CHANGELOG.md) · [Packaging metadata](https://github.com/th2zz/pyward/blob/main/pyproject.toml)
