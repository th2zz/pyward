# pyward

[![CI](https://github.com/th2zz/pyward/actions/workflows/ci.yml/badge.svg)](https://github.com/th2zz/pyward/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/pyward-rs.svg)](https://pypi.org/project/pyward-rs/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/th2zz/pyward/blob/main/LICENSE)

**Cross-file semantic, architectural, and call-contract guardrails for Python — built for humans and software-factory coding agents.**

`pyward` fills the remaining gap in modern Python static analysis: letting teams (and their coding agents) define, test, and deterministically enforce **cross-file architecture boundaries, library encapsulation, call-site contracts, and PR-diff dead code** in pre-commit and CI.

---

## Installation & Quickstart

Packaged as [`pyward-rs`](https://pypi.org/project/pyward-rs/) on PyPI (installing the `pyward` CLI binary) via [`maturin`](https://www.maturin.rs/) (`bindings = "bin"`, zero Python runtime dependencies, **Python 3.8+** prebuilt wheels across `manylinux` x86_64/aarch64, Alpine `musllinux_1_2` x86_64/aarch64, macOS arm64/x86_64, and Windows x64, or build from source with Cargo).

### Try immediately with `uvx` (zero install)
```bash
uvx --from pyward-rs pyward presets
uvx --from pyward-rs pyward facts /path/to/your/repo

# Pin a specific version or force-refresh to the latest release:
uvx --from pyward-rs==0.3.0 pyward check .
uvx --from pyward-rs@latest pyward check .
```

### Install & upgrade with `uv` or `pip`
```bash
# Global CLI tool (installs the `pyward` command)
uv tool install pyward-rs
uv tool upgrade pyward-rs

# Or as a project dev dependency (easy bumps via uv.lock)
uv add --dev pyward-rs
uv lock --upgrade-package pyward-rs

# Or with pip
pip install -U pyward-rs
```

### Add to `.pre-commit-config.yaml`

Use a fast local `uvx` hook (no Rust toolchain required; uses prebuilt PyPI wheels):
```yaml
repos:
  - repo: local
    hooks:
      - id: pyward-check
        name: pyward architectural & semantic check
        entry: uvx --from pyward-rs pyward check .
        language: system
        pass_filenames: false
        files: (\.pyi?$|(?:^|/)\.pyward/rules/.*\.ya?ml$)
```

Or pin the upstream hook repository:
```yaml
repos:
  - repo: https://github.com/th2zz/pyward
    rev: v0.3.0
    hooks:
      - id: pyward-check
      - id: pyward-test-rules
```

### Add a GitHub Actions PR Gate (`--diff`)

`pyward check . --diff <base_ref>` runs in **ratchet mode**: it evaluates the **current** rule files against both `<base_ref>` and `HEAD`, then reports only violations newly introduced in the PR. This lets teams adopt new rules gradually without failing on legacy violations; **when a PR edits rule YAML (`.pyward/rules/**`), run a full scan (`pyward check .`) instead of `--diff`** so existing violations of the newly added rule are not skipped:

```yaml
- name: Run pyward PR guardrails
  run: |
    if git diff --name-only "origin/${{ github.base_ref }}...HEAD" -- '.pyward/rules/' | grep -q .; then
      uvx --from pyward-rs pyward test-rules
      uvx --from pyward-rs pyward check . --format sarif
    else
      uvx --from pyward-rs pyward check . --diff "origin/${{ github.base_ref }}" --format sarif
    fi
```

---

## Where `pyward` Fits

`pyward` complements — rather than replaces — Ruff, `ty`/`pyright`, `ast-grep`, and `tach`:

| | Built-in rules | User-defined custom rules |
| :--- | :--- | :--- |
| **Single-file / syntactic** | **Ruff** (style, bugs, single-file imports) | **ast-grep**, **Semgrep** (AST pattern matching) |
| **Cross-file / semantic / architectural** | **ty / pyright** (types), **tach** (module allowlists), **skylos / unref** (dead code) | **`pyward`** (6 declarative YAML rule kinds + Tier 2 SQL over one shared fact graph) |

### Why not just `ast-grep` or `import-linter`?

- **`ast-grep`** sees syntax (`foo.bar()`), not resolved symbols across files, aliases (`from httpx import get as http_get`), `__init__.py` re-exports, class inheritance, or transitive import paths.
- **`import-linter` / `tach`** check module import edges, not symbol-level library exemptions (`httpx:*Error`), `os.environ` / `BaseSettings` centralization, call-argument contracts (`timeout=`), or PR-diff dead code.
- **CodeQL / Datalog engines** also model code relationally, but require heavy CI infrastructure and custom query languages (`QL`/Datalog); `pyward` pairs 6 lightweight YAML rule kinds with standard read-only SQLite SQL over a single 10-table fact graph so both engineers and coding agents can write and test rules in pre-commit (see [ADR 0001](https://github.com/th2zz/pyward/blob/main/docs/adr/0001-declarative-six-kind-rule-model-and-sql-escape-hatch.md)).
- **Ruff** has no user-defined custom rule plugin API and runs per-file by design.

---

## Core Workflow

1. **Inspect supported rule kinds & boundaries:**
   ```bash
   pyward presets
   ```
2. **Author concise YAML rules** (`forbid_import_path`, `restrict_import`, `forbid_usage`, `call_contract`, `require_contract`, `dead_symbols`) + companion `*_test.yaml` fixtures.
3. **Verify the rules themselves** in milliseconds:
   ```bash
   pyward test-rules examples/rules
   ```
4. **Gate PRs in pre-commit and CI** with `--diff` (catching only newly introduced violations), `--exclude` / `[tool.pyward]` configuration, structured JSON/SARIF witness paths, and opt-in-only inline suppression control:
   ```bash
   pyward check . --diff origin/main --exclude "tests/**" --format json
   ```

### Discovery & `pyproject.toml` Configuration (`[tool.pyward]`)

By default, `pyward` respects `.gitignore`, skips dot-directories (`.git/`, `.venv/`, `.agents/`, etc.) and build caches, and auto-detects `src/` layouts, `[tool.uv.workspace]` members, and unique nested `pyproject.toml` packages (emitting an actionable `--source-root` hint if no internal imports resolve). You can also configure discovery persistently in `pyproject.toml`:

```toml
[tool.pyward]
source_roots = ["backend"]
exclude = ["tests/**", "examples/**", "*_pb2.py"]
```

---

## Project Status (`v0.3.0`)

**Stage 2 (Rust Core & CLI) Complete:** The core analyzer and CLI are rewritten in Rust (`crates/pyward-core`, `crates/pyward-cli`) using Astral's `ruff_python_parser` (`0.17.6`), `rayon` parallel extraction, and bundled SQLite (`rusqlite`) while preserving 100% Schema v2, 6 Tier 1 YAML rule kinds, Tier 2 SQL `query:`, 5 framework entry-point packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`), `--diff` PR gating, and JSON/SARIF compatibility (`3.5x–5.7x` faster on cold `facts`, `check --rebuild`, and `test-rules` benchmarks vs. Stage 1). Stage 1 Python source is retired and `crates/` is now the sole source of truth, packaged via `maturin` (`manylinux`, Alpine `musllinux_1_2`, macOS `arm64`/`x86_64`, and Windows `x64`).

- See [ROADMAP.md](https://github.com/th2zz/pyward/blob/main/ROADMAP.md) for the 3-stage plan (Stage 1 complete/retired, Stage 2 Rust complete, Stage 3 OSS).
- See [docs/adr/](https://github.com/th2zz/pyward/tree/main/docs/adr) and [docs/plans/stage2-rust-core.md](https://github.com/th2zz/pyward/blob/main/docs/plans/stage2-rust-core.md) for settled Architecture Decision Records and the Stage 2 Rust architecture blueprint.
- See [docs/rule-capabilities.md](https://github.com/th2zz/pyward/blob/main/docs/rule-capabilities.md) for the full 6-kind YAML reference and capability boundaries.
- See [docs/design-facts-and-rules.md](https://github.com/th2zz/pyward/blob/main/docs/design-facts-and-rules.md) for the SQLite fact schema and structured diagnostic JSON schema.
- See [examples/rules/web_architecture.yaml](https://github.com/th2zz/pyward/blob/main/examples/rules/web_architecture.yaml) and [examples/rules/agent_guardrails.yaml](https://github.com/th2zz/pyward/blob/main/examples/rules/agent_guardrails.yaml) for real-world rule suites.
