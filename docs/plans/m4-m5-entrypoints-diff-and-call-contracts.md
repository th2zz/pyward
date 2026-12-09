# Milestone 4 & 5 Plan: Entry-Point Packs, `--diff` Gating, Category C Call Contracts & Suppression Control

**Status:** In Progress  
**Goal:** Complete Stage 1's 6-kind rule engine and PR-gating workflow for software-factory agent loops.

---

## 1. Schema v2 Upgrades (`SCHEMA_VERSION = 2`)

Auto-migrates existing v1 `.pyward/cache.sqlite` files cleanly via `init_db()`:

- `modules.has_main_guard INTEGER NOT NULL DEFAULT 0` — detects `if __name__ == "__main__":`.
- `symbols.is_async INTEGER NOT NULL DEFAULT 0` and `symbols.return_annotation_expr TEXT`.
- New table **`call_sites`**:
  - `from_module_id`, `from_symbol_id`, `to_symbol_id`, `raw_expr`
  - `arg_count`, `pos_args_json`, `kwargs_json` (argument kinds & static literal values)
  - `in_loop`, `in_async`, `line`, `col`

---

## 2. M4 — Framework Entry-Point Packs & `--diff` PR Gating

- **`src/pyward/entrypoints.py`:** Populates `entrypoints(symbol_id, reason, pack)` for:
  - `fastapi` (`@router.*`/`@app.*` routes & middleware/handlers, `FastAPI(lifespan=...)`, `Depends(...)`)
  - `pytest` (`test_*`, `Test*`, `@pytest.fixture`, `conftest.py` `pytest_*` hooks)
  - `pydantic` (direct/transitive `BaseModel` subclasses + `@field_validator`/`@model_validator`/`@computed_field`/`@*_serializer`)
  - `cli-main` (`has_main_guard`, Click/Typer `@*.command`/`@*.callback`/`@*.group`)
  - `pyproject-scripts` (`[project.scripts]`, `[project.gui-scripts]`, `[project.entry-points.*]` in `pyproject.toml`)
- **`src/pyward/diffing.py`:** Implements `pyward check --diff <base_ref>`:
  - Uses `git archive --format=tar <base_ref>` extracted to a temp dir, indexes `<base_ref>` in `:memory:`, evaluates rules, and filters out pre-existing violations via line-shift-tolerant multiset (`Counter`) fingerprints.

---

## 3. M5 — Category C (`call_contract`, `require_contract` Upgrades) & Suppression Control

- **`call_contract`** (6th Tier 1 kind):
  - `targets`, `allow_in`, `forbid_in`
  - Constraints: `require_kwargs`, `forbid_kwargs`, `require_kwarg_values`, `forbid_kwarg_values`, `min_args`, `max_args`, `forbid_arg_kinds` (`fstring`, `str_concat`, `str_format`, `literal`, `starred`), `forbid_arg_regex`, `forbid_in_async`, `forbid_in_loop`.
- **`require_contract` clause upgrades:**
  - `has_decorator_kwarg`, `decorator_kwarg_values`, `require_typed_params`, `require_return_annotation`, `max_lines`.
- **Anti-cheating suppression control (`src/pyward/suppressions.py`):**
  - Supports `# pyward: ignore[rule-id] -- <reason>`, **disabled by default** (`allow_inline_ignore: false` on every rule) so coding agents cannot silently suppress architectural or security guardrails.
