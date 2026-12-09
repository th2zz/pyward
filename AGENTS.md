# pyward Repository Conventions

## Artifact Persistence Policy

All design documents, milestone plans, Architecture Decision Records (ADRs), and development-related artifacts for `pyward` **must be persisted in this repository under `docs/`** rather than left only in chat history or external scratch directories:

- `docs/design-*.md` — Architecture and subsystem design specifications (e.g., `docs/design-facts-and-rules.md`)
- `docs/plans/` — Milestone implementation plans (e.g., `docs/plans/m1-fact-extractor.md`)
- `docs/adr/` — Architecture Decision Records

## Documentation Sync Policy (Required Pre-Push Step)

As a **fixed final step before committing or pushing any shipped update** (feature, milestone, release, or CLI/schema change), reconcile all documentation drift across the repository so docs never lag behind code:

- Check and update `README.md`, `ROADMAP.md`, `CHANGELOG.md`, `AGENTS.md`, `docs/design-*.md`, `docs/rule-capabilities.md`, `docs/plans/*.md` (including `**Status:**` headers), and CLI help/preset copy (`src/pyward/cli.py`).
- Verify schema version and table counts, supported Tier 1 rule kinds and options, milestone completion markers, shipped integrations (e.g., pre-commit/CI/releases), and verification commands match the current codebase.

## Repository Layout

- `src/pyward/` — Python package source code
- `tests/` — Pytest test suite
- `docs/` — Persisted design docs, milestone plans, ADRs, and dev notes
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
