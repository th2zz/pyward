# Quickstart

Follow this two-minute walkthrough from a clean checkout, then turn your own architectural conventions and behavioral specs into verifiable `.pyward/rules/` checks.

!!! info "Package name vs. CLI command"
    On PyPI, the package is **`pyward-rs`**; the executable it installs is **`pyward`**.

---

## 1. Run the quickstart example

Clone the repository and enter `examples/quickstart`:

```bash
git clone --depth 1 https://github.com/th2zz/pyward.git
cd pyward/examples/quickstart
```

Inspect the example files:

- `app/http/__init__.py` re-exports `httpx.get` as `http_get`.
- `app/orders.py` imports `http_get` as `fetch_json` and calls `fetch_json(...)` without `timeout=`.
- `.pyward/rules/httpx_timeout.yaml` enforces `require_kwargs: ["timeout"]` on `httpx:get` (and sibling `httpx` request methods) and includes `pass` and `fail` fixtures.

### Verify the rule fixtures first

```bash
uvx --from pyward-rs==0.3.0 pyward test-rules
```

```text
[PASS] httpx-require-timeout (pass: explicit_timeout_through_reexport_and_alias)
[PASS] httpx-require-timeout (fail: missing_timeout_through_reexport_and_alias)

2/2 fixture(s) passed across 1 rule(s).
```

### Run the check against `app/`

```bash
uvx --from pyward-rs==0.3.0 pyward check .
```

```text
error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/orders.py:5:12 (app.orders:load_order)
  witness path:
    1. [call] app.orders -> httpx (app/orders.py:5:12) | return fetch_json(f"https://api.example.com/orders/{order_id}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

Found 1 violation(s).
```

The command exits with code `1` because an `error`-severity violation was found.

### Fix the call and re-check

Update `app/orders.py` to pass `timeout=5.0`:

```python
from app.http import http_get as fetch_json


def load_order(order_id: str):
    return fetch_json(f"https://api.example.com/orders/{order_id}", timeout=5.0)
```

Re-run `check .`:

```bash
uvx --from pyward-rs==0.3.0 pyward check .
```

```text
pyward: 0 violations found.
```

---

## 2. Install `pyward-rs`

Choose any Python workflow; `pyward-rs` ships prebuilt Rust binaries with zero Python runtime dependencies:

=== "uvx (zero install)"

    ```bash
    uvx --from pyward-rs==0.3.0 pyward test-rules
    uvx --from pyward-rs==0.3.0 pyward check .
    ```

=== "uv tool (global CLI)"

    ```bash
    uv tool install pyward-rs==0.3.0
    uv tool upgrade pyward-rs
    ```

=== "Project dev dependency"

    ```bash
    uv add --dev pyward-rs==0.3.0
    uv lock --upgrade-package pyward-rs
    ```

=== "pip"

    ```bash
    pip install -U pyward-rs==0.3.0
    ```

??? note "Prebuilt platforms & source builds"
    [`pyproject.toml`](https://github.com/th2zz/pyward/blob/main/pyproject.toml) packages the `pyward` Rust binary via `maturin` (`bindings = "bin"`, Python 3.8+) with prebuilt wheels for Linux (`manylinux` and Alpine `musllinux_1_2` on `x86_64`/`aarch64`), macOS (`arm64`/`x86_64`), and Windows (`x64`), plus a source distribution (`sdist`) if building from Rust (`rustc >= 1.98`).

---

## 3. Add verifiable rules to your own Python repository

`pyward check .` expects rules in `.pyward/rules/` (or an explicit `--rules <PATH>` flag). Running `pyward check .` in a directory without `.pyward/rules/` exits with status `2`.

1. Inspect supported rule kinds and static boundaries (machine-readable for humans or coding agents):
   ```bash
   pyward presets --json
   ```
2. Create `.pyward/rules/` at your repository root and write a YAML rule paired with BDD-style `pass`/`fail` behavioral fixtures (`tests:` or a companion `*_test.yaml`).
3. Verify the rule spec itself before running it against your repo:
   ```bash
   pyward test-rules
   ```
4. Run your check against the codebase (or pass `--format json` in an agent verification loop, or inspect indexed facts with `pyward facts .`):
   ```bash
   pyward check .
   ```

### Configure discovery in `pyproject.toml`

By default, `pyward` respects `.gitignore`, skips dot-directories (`.git/`, `.venv/`, `.agents/`, etc.) and build caches, and auto-detects `src/` layouts, `[tool.uv.workspace]` members, and unique nested `pyproject.toml` packages. If no internal imports resolve, `pyward` prints an actionable `--source-root` hint on `stderr`.

You can also pin discovery settings in `pyproject.toml`:

```toml
[tool.pyward]
source_roots = ["backend"]
exclude = ["tests/**", "examples/**", "*_pb2.py"]
```

Next, read the [Rules and examples](rule-capabilities.md) reference or jump straight to [CI and pre-commit](ci-and-pre-commit.md) to enforce checks on pull requests with `--diff`.
