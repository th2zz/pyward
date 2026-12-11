# CI and Pre-Commit

Enforce deterministic guardrails across human pull requests, pre-commit hooks, and coding-agent loops without breaking on pre-existing technical debt.

---

## 1. Gradual adoption with `--diff`

Most existing Python services already have violations when you introduce a new rule. Instead of cleaning up every historical caller upfront, run `pyward` in **ratchet mode** (`--diff <base_ref>`): existing violations stay silent on unrelated PRs, while any **new** violation fails CI.

### Example: one existing violation, one new PR violation

Suppose `main` already has `.pyward/rules/httpx_timeout.yaml` and a legacy file `app/legacy.py` calling `fetch_json(...)` without `timeout=`:

```python
# app/legacy.py (already on main)
from app.http import http_get as fetch_json


def load_legacy_inventory(sku: str):
    return fetch_json(f"https://legacy.example.com/inventory/{sku}")
```

A PR branch (`feat/orders-endpoint`) adds a new file `app/orders.py` that makes the same mistake:

```python
# app/orders.py (new in the PR)
from app.http import http_get as fetch_json


def load_order(order_id: str):
    return fetch_json(f"https://api.example.com/orders/{order_id}")
```

A full scan (`pyward check .`) reports **both** files (`app/legacy.py` and `app/orders.py`):

```bash
uvx --from pyward-rs==0.3.0 pyward check .
```

```text
error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/legacy.py:5:12 (app.legacy:load_legacy_inventory)
  witness path:
    1. [call] app.legacy -> httpx (app/legacy.py:5:12) | return fetch_json(f"https://legacy.example.com/inventory/{sku}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/orders.py:5:12 (app.orders:load_order)
  witness path:
    1. [call] app.orders -> httpx (app/orders.py:5:12) | return fetch_json(f"https://api.example.com/orders/{order_id}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

Found 2 violation(s).
```

Running with `--diff main` reports **only** the newly introduced violation in `app/orders.py`:

```bash
uvx --from pyward-rs==0.3.0 pyward check . --diff main
```

```text
error[httpx-require-timeout] (confidence=high): Pass an explicit team timeout= on every httpx request. (missing required kwarg 'timeout=')
  --> app/orders.py:5:12 (app.orders:load_order)
  witness path:
    1. [call] app.orders -> httpx (app/orders.py:5:12) | return fetch_json(f"https://api.example.com/orders/{order_id}")
  help: Add timeout=5.0 (or your service's shared HTTP_TIMEOUT) so slow upstreams cannot stall workers.

Found 1 violation(s).
```

Once the PR author passes `timeout=5.0` in `app/orders.py`, `--diff main` passes with exit code `0` (`pyward: 0 violations found.`), while `app/legacy.py` remains tracked for separate cleanup.

---

## 2. When a rule change needs `test-rules` and a full scan

Understand how `--diff <base_ref>` computes its baseline:

`pyward` snapshots `<base_ref>` with `git archive` and evaluates your **current** `.pyward/rules/` against **both** `<base_ref>` and `HEAD`, then subtracts violations whose fingerprint already existed at `<base_ref>`.

Because the **new** rule is evaluated against the **old** code as well:

1. **Always run `pyward test-rules`** whenever a PR adds or edits `.pyward/rules/**` so the rule's own `pass`/`fail` fixtures are verified.
2. **Run a full scan (`pyward check .`) rather than `--diff` when enforcing a rule repo-wide** (or review the full scan output intentionally if adopting a new rule in ratchet mode). Using `--diff` alone on a rule-edit PR hides pre-existing violations of that rule on `main`.

---

## 3. GitHub Actions workflow

This complete `.github/workflows/pyward.yml` pins **`pyward-rs==0.3.0`**, fetches full git history (`fetch-depth: 0`) so comparison refs exist, tests rules, and runs `--diff` on code PRs vs. a full scan when rules change or on `main`:

```yaml
name: pyward

on:
  pull_request:
  push:
    branches: [main]

jobs:
  guardrails:
    name: Pyward Architectural & Semantic Checks
    runs-on: ubuntu-latest
    steps:
      - name: Checkout repository with comparison history
        uses: actions/checkout@v7
        with:
          fetch-depth: 0

      - name: Set up uv
        uses: astral-sh/setup-uv@v7
        with:
          enable-cache: true

      - name: Verify pyward rule fixtures
        run: uvx --from pyward-rs==0.3.0 pyward test-rules

      - name: Run pyward guardrails
        run: |
          if [ "${{ github.event_name }}" != "pull_request" ]; then
            uvx --from pyward-rs==0.3.0 pyward check .
          elif git diff --name-only "origin/${{ github.base_ref }}...HEAD" -- '.pyward/rules/' | grep -q .; then
            uvx --from pyward-rs==0.3.0 pyward check .
          else
            uvx --from pyward-rs==0.3.0 pyward check . --diff "origin/${{ github.base_ref }}"
          fi
```

!!! warning "Why `fetch-depth: 0` matters"
    `actions/checkout` defaults to `fetch-depth: 1`, which checks out only a shallow single commit without `origin/<base_ref>`. `pyward check . --diff "origin/${{ github.base_ref }}"` runs `git rev-parse --verify` and `git archive` against the comparison ref and exits with `2` if that ref was never fetched.

??? example "Optional: Upload SARIF results to GitHub Code Scanning"
    Use `--format sarif` and preserve the exit code so findings appear in the **Security → Code scanning** tab even when violations fail the job (`permissions: security-events: write` required):

    ```yaml
      - name: Run pyward and emit SARIF
        id: pyward
        run: |
          set +e
          if [ "${{ github.event_name }}" != "pull_request" ] || \
             git diff --name-only "origin/${{ github.base_ref }}...HEAD" -- '.pyward/rules/' | grep -q .; then
            uvx --from pyward-rs==0.3.0 pyward check . --format sarif > pyward.sarif
          else
            uvx --from pyward-rs==0.3.0 pyward check . --diff "origin/${{ github.base_ref }}" --format sarif > pyward.sarif
          fi
          echo "exit_code=$?" >> "$GITHUB_OUTPUT"

      - name: Upload SARIF to GitHub Code Scanning
        if: always() && hashFiles('pyward.sarif') != ''
        uses: github/codeql-action/upload-sarif@v3
        with:
          sarif_file: pyward.sarif
          category: pyward

      - name: Fail if pyward reported violations
        if: steps.pyward.outputs.exit_code != '0'
        run: exit "${{ steps.pyward.outputs.exit_code }}"
    ```

---

## 4. Pre-commit hooks

Run `pyward` locally before commits using either a `uvx` local hook (no Rust toolchain needed) or the upstream hook repository:

=== "Local `uvx` hook (pinned PyPI wheel)"

    ```yaml
    # .pre-commit-config.yaml
    repos:
      - repo: local
        hooks:
          - id: pyward-test-rules
            name: pyward rule fixture tests
            entry: uvx --from pyward-rs==0.3.0 pyward test-rules
            language: system
            pass_filenames: false
            files: (?:^|/)\.pyward/rules/.*\.ya?ml$
          - id: pyward-check
            name: pyward architectural & semantic check
            entry: uvx --from pyward-rs==0.3.0 pyward check .
            language: system
            pass_filenames: false
            files: (\.pyi?$|(?:^|/)\.pyward/rules/.*\.ya?ml$)
    ```

=== "Upstream `pre-commit` repository"

    ```yaml
    # .pre-commit-config.yaml
    repos:
      - repo: https://github.com/th2zz/pyward
        rev: v0.3.0
        hooks:
          - id: pyward-check
          - id: pyward-test-rules
    ```

---

## 5. Verification engineering & coding-agent loops

In a software-factory workflow, prose instructions (`AGENTS.md`, `CLAUDE.md`, PR templates) are advisory—coding agents still import libraries through shortcuts, forget timeouts, or duplicate checks when under context pressure. `pyward` turns those conventions into deterministic verification checks:

1. **Discover capabilities programmatically:** Run `pyward presets --json` so the agent sees the exact 6 YAML rule kinds, parameters, and static capability boundaries before authoring a policy.
2. **Author BDD-style behavioral specs:** Express each requirement alongside `tests.pass` and `tests.fail` scenarios (or companion `*_test.yaml` files) and verify them with `pyward test-rules --json` before scanning code.
3. **Verify edits with structured feedback:** Run `pyward check . --format json` (or `--diff origin/main --format json`) in the agent's verification loop. Each failure includes `primary_location`, ordered `witness_path` hops, confidence/uncertainty metadata, and `suggested_fix`.
4. **Prevent agent self-silencing:** Inline suppressions (`# pyward: ignore[rule-id] -- <reason>`) are **blocked by default** (`allow_inline_ignore: false`). An agent cannot bypass a guardrail unless a maintainer explicitly sets `allow_inline_ignore: true` on that rule and requires a written `-- <reason>`.

Add a short block like this to your repository's `AGENTS.md` or `CLAUDE.md` so agents treat `pyward` as a hard local gate:

```markdown
## Architectural & Semantic Guardrails (`pyward`)
Before finishing any Python or rule change:
1. Run `uvx --from pyward-rs==0.3.0 pyward test-rules` if `.pyward/rules/` changed.
2. Run `uvx --from pyward-rs==0.3.0 pyward check . --diff origin/main --format json`.
3. Fix every reported violation using its `witness_path` and `suggested_fix`. Never add `# pyward: ignore[...]` comments.
```
