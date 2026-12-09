# pyward

**Cross-file semantic and architectural custom rule engine for Python — built for humans and coding agents.**

`pyward` fills the remaining gap in modern Python static analysis: letting teams (and their coding agents) define, test, and deterministically enforce **cross-file semantic, architectural, and entry-point-aware rules** in pre-commit and CI.

---

## Where `pyward` Fits

`pyward` complements — rather than replaces — Ruff, `ty`/`pyright`, `ast-grep`, and `tach`:

| | Built-in rules | User-defined custom rules |
| :--- | :--- | :--- |
| **Single-file / syntactic** | **Ruff** (style, bugs, single-file imports) | **ast-grep**, **Semgrep** (AST pattern matching) |
| **Cross-file / semantic / architectural** | **ty / pyright** (types), **tach** (module allowlists), **skylos / unref** (dead code) | **`pyward`** (custom cross-file semantic & architectural rules + dead code over one shared fact graph) |

### Why not just `ast-grep` or `import-linter`?

- **`ast-grep`** sees syntax (`foo.bar()`), not resolved symbols across files, aliases (`from legacy import bill as b`), `__init__.py` re-exports, class inheritance, or transitive import paths.
- **`import-linter` / `tach`** check module import edges, not semantic invariants like *"every `@router.post` handler must accept a `CurrentUser` parameter or call `auth.require_permission`."*
- **Ruff** has no user-defined custom rule plugin API and runs per-file by design.

---

## Core Workflow

`pyward` is designed around a tight, deterministic loop where coding agents help author rules and CI enforces them with zero LLM cost:

1. **Describe an invariant in English** (e.g., *"Controllers must never reach routers, even through a helper"* or *"Flag symbols that became unreachable in this PR"*).
2. **Draft a declarative rule + inline multi-file test fixtures** (`tests.pass` / `tests.fail`) in YAML (Tier 1 presets) or SQL over the fact schema (Tier 2 escape hatch).
3. **Verify the rule itself** in milliseconds:
   ```bash
   pyward test-rules
   ```
4. **Enforce in pre-commit and CI** with exact witness paths and optional PR-diff gating (`--diff`):
   ```bash
   pyward check . --diff origin/main --format json
   ```

Every violation emits exact source locations (`file:line:col`) and an ordered **witness path** (e.g., `controller.py:4 -> helper.py:2 -> router.py:1`) so humans and agents can fix root causes in one shot.

---

## Project Status

Currently in **Stage 1 (Python Prototype)** — validating the relational fact schema and rule ergonomics using Python's stdlib `ast` and SQLite before porting the hot path to Rust in Stage 2.

- See [ROADMAP.md](./ROADMAP.md) for the 3-stage plan and milestones (M1–M4).
- See [docs/design-facts-and-rules.md](./docs/design-facts-and-rules.md) for the 9 core fact tables, SQLite DDL, 4 concrete rule examples, and structured diagnostic JSON schema.
