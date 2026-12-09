# pyward

[![CI](https://github.com/th2zz/pyward/actions/workflows/ci.yml/badge.svg)](https://github.com/th2zz/pyward/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

**Cross-file semantic, architectural, and call-contract guardrails for Python — built for humans and software-factory coding agents.**

`pyward` fills the remaining gap in modern Python static analysis: letting teams (and their coding agents) define, test, and deterministically enforce **cross-file architecture boundaries, library encapsulation, call-site contracts, and PR-diff dead code** in pre-commit and CI.

---

## Installation & Quickstart

Requires **Python 3.11+**.

### Try immediately with `uvx` (zero install)
```bash
uvx --from git+https://github.com/th2zz/pyward@v0.1.1 pyward presets
uvx --from git+https://github.com/th2zz/pyward@v0.1.1 pyward facts /path/to/your/repo
```

### Install as a CLI tool
```bash
uv tool install git+https://github.com/th2zz/pyward@v0.1.1
# or with pip:
pip install git+https://github.com/th2zz/pyward@v0.1.1
```

### Add to `.pre-commit-config.yaml`
```yaml
repos:
  - repo: https://github.com/th2zz/pyward
    rev: v0.1.1
    hooks:
      - id: pyward-check
      - id: pyward-test-rules
```

### Add a GitHub Actions PR Gate (`--diff`)
```yaml
- name: Run pyward PR guardrails
  run: |
    uvx --from git+https://github.com/th2zz/pyward@v0.1.1 \
      pyward check . --diff "origin/${{ github.base_ref }}" --format sarif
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
- **CodeQL / Datalog engines** also model code relationally, but require heavy CI infrastructure and custom query languages (`QL`/Datalog); `pyward` pairs 6 lightweight YAML rule kinds with standard read-only SQLite SQL over a single 10-table fact graph so both engineers and coding agents can write and test rules in pre-commit (see [ADR 0001](./docs/adr/0001-declarative-six-kind-rule-model-and-sql-escape-hatch.md)).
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
4. **Gate PRs in pre-commit and CI** with `--diff` (catching only newly introduced violations), structured JSON/SARIF witness paths, and opt-in-only inline suppression control:
   ```bash
   pyward check . --diff origin/main --format json
   ```

---

## Project Status (`v0.1.1`)

**Stage 1 (Python Prototype) Complete (M1–M5):** All 6 Tier 1 YAML rule kinds, Tier 2 SQL escape hatch, incremental SQLite fact store (Schema v2), 5 framework entry-point packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`), `--diff` PR gating, and anti-cheating suppression control are implemented and ready for real-repo validation before Stage 2 (Rust core).

- See [ROADMAP.md](./ROADMAP.md) for the 3-stage plan (Stage 1 complete, Stage 2 Rust, Stage 3 OSS).
- See [docs/adr/](./docs/adr/) and [docs/plans/stage2-rust-core.md](./docs/plans/stage2-rust-core.md) for settled Architecture Decision Records and the Stage 2 Rust rewrite blueprint.
- See [docs/rule-capabilities.md](./docs/rule-capabilities.md) for the full 6-kind YAML reference and capability boundaries.
- See [docs/design-facts-and-rules.md](./docs/design-facts-and-rules.md) for the SQLite fact schema and structured diagnostic JSON schema.
- See [examples/rules/web_architecture.yaml](./examples/rules/web_architecture.yaml) and [examples/rules/agent_guardrails.yaml](./examples/rules/agent_guardrails.yaml) for real-world rule suites.
