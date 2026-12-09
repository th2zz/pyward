# pyward Repository Conventions

## Artifact Persistence Policy

All design documents, milestone plans, Architecture Decision Records (ADRs), and development-related artifacts for `pyward` **must be persisted in this repository under `docs/`** rather than left only in chat history or external scratch directories:

- `docs/design-*.md` — Architecture and subsystem design specifications (e.g., `docs/design-facts-and-rules.md`)
- `docs/plans/` — Milestone implementation plans (e.g., `docs/plans/m1-fact-extractor.md`)
- `docs/adr/` — Architecture Decision Records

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
