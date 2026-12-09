# Contributing to pyward

Thank you for your interest in contributing to `pyward`!

## Development Setup

`pyward` uses [`uv`](https://docs.astral.sh/uv/) and targets Python 3.12+.

```bash
git clone https://github.com/th2zz/pyward.git
cd pyward
uv sync --dev
```

## Verification Commands

Before opening a pull request, run the full verification suite:

```bash
uv run ruff check .
uv run pytest -v
uv run pyward test-rules .pyward/rules
uv run pyward test-rules examples/rules
uv run pyward check .
```

`pyward` dogfoods its own architectural layering rules via [.pyward/rules/architecture.yaml](./.pyward/rules/architecture.yaml) (`pyward check .`). Keep core modules free of `pyward.cli` imports and Pass 1 modules (`discovery`, `extractor`) free of Pass 2 / store / engine imports.

## Documentation & Design Artifacts

Per [AGENTS.md](./AGENTS.md), design specifications, milestone plans, and Architecture Decision Records live under `docs/`:
- `docs/design-*.md` — Architecture & schema specifications
- `docs/plans/` — Milestone implementation plans
- `docs/adr/` — Architecture Decision Records

## Pull Request Expectations

- Add or update unit/integration tests in `tests/` for behavioral changes.
- Keep YAML rule schemas strict and document any new capabilities in [docs/rule-capabilities.md](./docs/rule-capabilities.md).
- Ensure `ruff check .`, `pytest`, `pyward test-rules`, and `pyward check .` all pass with zero errors.
