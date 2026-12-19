# CLI Reference

On PyPI, **`pyward-rs`** is the package name and **`pyward`** is the CLI binary (`pyward --version` prints the release version).

---

## Exit codes

| Code | Meaning |
| :---: | :--- |
| `0` | Success: `0` violations at or above `--fail-on` (for `check`), all fixtures passed (`test-rules`), or query/inspection succeeded (`presets`, `facts`). |
| `1` | Policy check failed: one or more diagnostics met `--fail-on`, or one or more rule fixtures failed in `test-rules`. |
| `2` | Usage, configuration, missing rules directory, git `--diff`, or SQLite error. |

---

## `pyward check`

Run configured rules against a Python codebase.

```text
pyward check [OPTIONS] [PATH]
```

| Argument / Flag | Default | Description |
| :--- | :--- | :--- |
| `[PATH]` | `.` | Root directory of the Python project to analyze. |
| `--rules <PATH>` | `<path>/.pyward/rules` | Rule YAML file or directory (repeatable). Exits `2` if neither `--rules` nor `.pyward/rules` exists. |
| `--db <DB>` | `<path>/.pyward/cache.sqlite` | Path to the SQLite fact/cache database file. |
| `--source-root <PATH>` | Auto-detected | Explicit source root directory relative to project root (repeatable). |
| `--exclude <GLOB>` | None | Glob pattern of relative files or directories to exclude (repeatable; merges with `[tool.pyward].exclude`). |
| `--rebuild` | `false` | Ignore cached file facts and perform a full re-parse and re-link. |
| `--diff <BASE_REF>` | None | Ratchet mode: evaluate current rules against both `BASE_REF` and `HEAD`, reporting only newly introduced violations. |
| `--format <FORMAT>` | `text` | Output format: `text`, `json` (schema v1.0), or `sarif` (SARIF 2.1.0). |
| `--fail-on <SEVERITY>` | `error` | Minimum severity that triggers exit code `1`: `error`, `warning`, or `info`. |

---

## `pyward test-rules`

Run inline `tests:` and companion `*_test.yaml` pass/fail fixture tests.

```text
pyward test-rules [OPTIONS] [RULES_PATH]
```

| Argument / Flag | Default | Description |
| :--- | :--- | :--- |
| `[RULES_PATH]` | `.pyward/rules` or nested `**/.pyward/rules` | Path to a rule file or directory. When omitted and `.pyward/rules` is absent at `.`, walks subdirectories for `**/.pyward/rules`. |
| `--json` | `false` | Emit structured JSON test results instead of `[PASS]`/`[FAIL]` text lines. |

---

## `pyward presets`

Print the supported Tier 1 YAML rule kinds (`kind:` / `preset:`), required/optional fields, Tier 2 SQL `query:` overview, and explicit capability boundaries.

```text
pyward presets [--json]
```

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--json` | `false` | Emit machine-readable JSON capability & boundary metadata (useful for coding agents). |

---

## `pyward facts`

Extract, inspect, or run ad-hoc read-only SQL queries against the indexed fact database.

```text
pyward facts [OPTIONS] [PATH]
```

| Argument / Flag | Default | Description |
| :--- | :--- | :--- |
| `[PATH]` | `.` | Root directory of the Python project to index. |
| `--db <DB>` | `<path>/.pyward/cache.sqlite` | Path to the SQLite database file. |
| `--source-root <PATH>` | Auto-detected | Explicit source root directory relative to project root (repeatable). |
| `--exclude <GLOB>` | None | Glob pattern of relative files or directories to exclude (repeatable). |
| `--rebuild` | `false` | Ignore cached file facts and perform a full re-parse and re-link. |
| `--json` | `false` | Emit index summary (or SQL query results) as JSON. |
| `--sql <SQL>` | None | Run a single read-only SQL query (`PRAGMA query_only = ON`) against the fact tables. |

---

## Project discovery & `pyproject.toml`

`pyward` respects `.gitignore` and always skips hidden dot-directories (`.git/`, `.venv/`, `.agents/`, etc.), `__pycache__/`, `.pytest_cache/`, `.ruff_cache/`, `.mypy_cache/`, `build/`, `dist/`, `node_modules/`, `target/`, and `*.egg-info`.

Without `--source-root`, `pyward` automatically detects:

- `src/` layouts
- `[tool.uv.workspace].members` in root `pyproject.toml`
- Unique nested `pyproject.toml` subpackages (for example `backend/` in monorepos)

Override or add persistent excludes and reusable custom `dead_symbols` entrypoint packs in root `pyproject.toml`:

```toml
[tool.pyward]
source_roots = ["backend"]
exclude = ["tests/**", "examples/**", "*_pb2.py"]

[tool.pyward.entrypoint_packs]
ai-tools = ["tool", "function_tool"]
dlt = ["dlt.resource", "dlt.source", "dlt.transformer"]
```

When `--source-root` is omitted and zero internal imports resolve, `pyward` emits a `--source-root` hint on `stderr`.

---

## Output schemas

- `--format text`: human-readable diagnostics with `file:line:col`, `witness path:` hops, `uncertainty:` notes, and `help:`.
- `--format json`: deterministic Schema v1.0 JSON (`schema_version`, `tool`, `tool_version`, `diff_base`, `diagnostics[]`).
- `--format sarif`: deterministic SARIF 2.1.0 with `codeFlows` mapped from `witness_path`.

See the full [Fact Schema & Diagnostic JSON Spec](https://github.com/th2zz/pyward/blob/main/docs/design-facts-and-rules.md) for SQLite table DDL and exact JSON field definitions.
