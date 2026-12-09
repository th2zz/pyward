# pyward Repository Conventions

## Artifact Persistence Policy

All design documents, milestone plans, Architecture Decision Records (ADRs), and development-related artifacts for `pyward` **must be persisted in this repository under `docs/`** rather than left only in chat history or external scratch directories:

- `docs/design-*.md` — Architecture and subsystem design specifications (e.g., `docs/design-facts-and-rules.md`)
- `docs/plans/` — Milestone & Stage 2 implementation plans (e.g., `docs/plans/stage2-rust-core.md`)
- `docs/adr/` — Architecture Decision Records (`0001` rule model, `0002` Schema v2 invariants, `0003` Stage 2 Rust strategy)

## Documentation Sync Policy (Required Pre-Push Step)

As a **fixed final step before committing or pushing any shipped update** (feature, milestone, release, or CLI/schema change), reconcile all documentation drift across the repository so docs never lag behind code:

- Check and update `README.md`, `ROADMAP.md`, `CHANGELOG.md`, `AGENTS.md`, `docs/design-*.md`, `docs/rule-capabilities.md`, `docs/adr/*.md`, `docs/plans/*.md` (including `**Status:**` headers), and CLI help/preset copy (`src/pyward/cli.py`).
- Verify schema version and table counts, supported Tier 1 rule kinds and options, milestone completion markers, shipped integrations (e.g., pre-commit/CI/releases), and verification commands match the current codebase.

## Agent Onboarding Reading Order

1. `ROADMAP.md` — Project stages, completed M1–M5, and Stage 1 exit criteria before Stage 2.
2. `docs/adr/0001-*.md`, `0002-*.md`, `0003-*.md` — Settled decisions and non-negotiable semantic/schema invariants.
3. `docs/design-facts-and-rules.md` — SQLite Schema v2 DDL (`10` core tables + `entrypoints`) and diagnostic JSON schema.
4. `docs/rule-capabilities.md` — Complete 6-kind Tier 1 YAML spec, suppression policy, and Tier 2 `query:` contract.
5. `docs/plans/stage2-rust-core.md` — Stage 2 full Rust rewrite architecture and black-box parity contract.

## Architecture & Module Map (`src/pyward/`)

Pipeline order (`discovery` -> `extractor` -> `resolver` -> `store` -> `entrypoints` -> `engine` -> `cli`):

- **Pass 1 (Per-file AST extraction, SHA-256 cacheable):** `discovery.py` (gitignored + `src/` layout discovery), `extractor.py` (stdlib `ast` -> `RawModuleFacts`), `models.py` (`Raw*` and `Resolved*` dataclasses).
- **Pass 2 & Persistence:** `resolver.py` (whole-workspace linker: `reexports`, imports, inheritance, `refs`, `call_sites`), `schema.py` (`SCHEMA_VERSION = 2` DDL & migrations), `store.py` (`FactStore`, `.pyward/cache.sqlite`, `PRAGMA query_only = ON`).
- **Evaluation & Formatting:** `entrypoints.py` (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`), `rules.py` (YAML & `*_test.yaml` validation), `globmatch.py`, `engine.py` (6 Tier 1 evaluators + Tier 2 SQL), `suppressions.py`, `diffing.py` (`git archive` `--diff`), `rule_tester.py`, `diagnostics.py` (`text`/`json`/`sarif`), `cli.py`.
- **Dogfood Boundaries (`.pyward/rules/architecture.yaml`):**
  - Core modules must **never** import `pyward.cli`.
  - Pass 1 (`pyward.discovery`, `pyward.extractor`) must **never** import `pyward.resolver`, `pyward.store`, `pyward.engine`, or `pyward.rule_tester`.

## Repository Layout

- `src/pyward/` — Python package source code
- `tests/` — Pytest test suite
- `docs/` — Persisted design docs, milestone/Stage 2 plans, and ADRs
- `ROADMAP.md` — High-level 3-stage project roadmap (M1–M5 and Stage 2–3)

## Development & Verification Commands

Run inside the repository root:

```bash
uv sync --dev
uv run pytest
uv run ruff check .
uv run pyward test-rules .pyward/rules
uv run pyward test-rules examples/rules
uv run pyward check .
```
