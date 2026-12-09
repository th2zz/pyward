# pyward

**Cross-file semantic, architectural, and call-contract guardrails for Python — built for humans and software-factory coding agents.**

`pyward` fills the remaining gap in modern Python static analysis: letting teams (and their coding agents) define, test, and deterministically enforce **cross-file architecture boundaries, library encapsulation, call-site contracts, and PR-diff dead code** in pre-commit and CI.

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

## Project Status

**Stage 1 (Python Prototype) Complete (M1–M5):** All 6 Tier 1 YAML rule kinds, Tier 2 SQL escape hatch, incremental SQLite fact store (Schema v2), 5 framework entry-point packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`), `--diff` PR gating, and anti-cheating suppression control are implemented and ready for real-repo validation before Stage 2 (Rust core).

- See [ROADMAP.md](./ROADMAP.md) for the 3-stage plan (Stage 1 complete, Stage 2 Rust, Stage 3 OSS).
- See [docs/rule-capabilities.md](./docs/rule-capabilities.md) for the full 6-kind YAML reference and capability boundaries.
- See [docs/design-facts-and-rules.md](./docs/design-facts-and-rules.md) for the SQLite fact schema and structured diagnostic JSON schema.
- See [examples/rules/web_architecture.yaml](./examples/rules/web_architecture.yaml) and [examples/rules/agent_guardrails.yaml](./examples/rules/agent_guardrails.yaml) for real-world rule suites.
