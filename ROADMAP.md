# pyward Roadmap

`pyward` is built in three deliberate stages: validate the **fact schema and rule ergonomics** rapidly in Python first, then port the validated engine to **Rust** for sub-second speed at scale, and finally ship the **OSS & agent ecosystem** integrations.

---

## Stage 1 — Python Prototype (Validate Fact Schema & Rule Ergonomics) *(Complete — v0.1.0 / v0.1.1; retired at v0.2.0)*

**Stack:** Python 3.11+, `uv`, stdlib `ast`, SQLite (with recursive CTEs), `pyyaml`.  
**Goal:** Prove the 10-table fact schema (Schema v2) and two-tier rule model on real repositories before committing to Rust data structures.

### M1 — Fact Extractor & SQLite Store *(Complete)*
- Discover Python source files respecting `.gitignore` and project excludes.
- Parse modules using stdlib `ast`, preserving support for Python 3.14 deferred annotations (PEP 749) and 3.15 lazy imports (PEP 810) at the syntax/metadata level.
- Resolve relative and absolute imports, `__init__.py` re-exports (`reexports`), lexical aliases, class inheritance (`inherits`), decorators (`decorators`), parameter annotations & default calls (`parameters`), resolved symbol references (`refs`), and dynamic escape hatches (`dynamic_escapes`).
- Implement content-hash per-file caching in `.pyward/cache.sqlite` so unchanged files are not re-parsed on warm runs.
- Expose `pyward facts <path>` to inspect extracted tables and resolution stats.

### M2 — Two-Tier Rule Engine & Witness Paths *(Complete)*
- **Tier 1 (High-level YAML presets):** Implement declarative presets covering ~80–95% of common rules and compiling down to SQLite queries / recursive CTEs (later expanded in M2.5 and M5 to the 6 core rule kinds):
  - `forbid_import_path` (with `ignore_type_checking` and `ignore_lazy` options)
  - `restrict_import` (dependency encapsulation with allow-lists and optional direct vs. transitive mode)
  - `forbid_usage` / `forbid_call` (alias- and re-export-aware)
  - `call_contract` (scoped argument/kwarg/keyword-only checks)
  - `require_contract` (structural invariants and hygiene clauses)
  - `dead_symbols` (entry-point reachability)
- **Tier 2 (Raw SQL escape hatch):** Allow power users and coding agents to author arbitrary read-only SQL/CTE queries directly against the 10 fact tables + `entrypoints`.
- **Shortest-path witness reconstruction:** Automatically reconstruct ordered hop-by-hop witness paths (`controller.py:4 -> helper.py:2 -> router.py:1`) with exact `file:line:col` spans for transitive violations.
- **Agent-ready output:** Support `text`, `json`, and `sarif` output formats via `pyward check`.

### M3 — First-Class Rule Test Runner (`pyward test-rules`) *(Complete)*
- Allow every rule YAML file to embed inline multi-file `tests.pass` and `tests.fail` virtual project fixtures.
- Implement `pyward test-rules` to spin up isolated in-memory/temp workspaces per fixture, run the extractor + rule evaluator, and assert exact diagnostic matches (rule ID, target symbol/file, and expected witness path hops).
- Enable a fast TDD loop where coding agents draft a rule + fixtures and iterate until `pyward test-rules` passes.

### M4 — Framework Entry-Point Packs & Diff Mode (`--diff`) *(Complete)*
- Populated `entrypoints(symbol_id, reason, pack)` for `fastapi`, `pytest`, `pydantic`, `cli-main` (`if __name__ == "__main__":` + CLI decorators), and `pyproject-scripts` (`pyproject.toml` scripts/entry-points).
- Confidence scoring using `dynamic_escapes` (`getattr`, `importlib.import_module`, `globals()`, dynamic `__all__`, `*` imports).
- Implemented `pyward check --diff <base_ref>` via `git archive` snapshots and line-shift-tolerant violation fingerprinting.

### M5 — Category C Call Contracts & Anti-Cheating Suppression Control *(Complete)*
- Upgraded to Schema v2 (`call_sites`, `modules.has_main_guard`, `symbols.is_async`, `symbols.return_annotation_expr`).
- Refined UX (`kind:`, `restrict_import`, `forbid_usage`, companion `*_test.yaml` files) and added **`call_contract`** + `require_contract` hygiene clauses (`decorator_kwarg_values`, `require_typed_params`, `require_return_annotation`, `max_lines`).
- Added per-rule inline suppression control (`allow_inline_ignore: false` by default, requiring `-- <reason>` when enabled).

### Stage 1 Exit Criteria
- Run `pyward` on a real company / medium-to-large Python repository.
- Validate **10+ real custom rules** (at least **5 drafted by a coding agent from plain-English prompts**).
- Confirm low false-positive rates on framework code and sub-second warm incremental runs.

---

## Stage 2 — Rust Core & Zero-Friction Python Distribution *(Complete — v0.2.0)*

**Goal:** Achieve sub-second Rust speed across repositories while keeping exact rule and Schema v2 compatibility with Stage 1. *(See [docs/plans/stage2-rust-core.md](./docs/plans/stage2-rust-core.md) and [docs/adr/0003-stage2-full-rust-rewrite-strategy.md](./docs/adr/0003-stage2-full-rust-rewrite-strategy.md).)*

- **R0 Quality Gate & Style *(Complete)*:** Cargo workspace (`crates/pyward-core`, `crates/pyward-cli`), `prek` pre-commit quality gate (`.pre-commit-config.yaml` + CI), Google Rust Style enforcement (`rustfmt.toml`, `clippy.toml`, `[workspace.lints]`, `AGENTS.md`), and `proptest` + differential parity harness.
- **R1 Rust Fact Extractor, Store & `pyward facts` *(Complete)*:** Pass 1 AST extraction via exact-pinned `ruff_python_parser` (`0.17.6`), `rayon` parallel parsing, SHA-256 `file_cache` incremental caching, Schema v2 `rusqlite` store (`PRAGMA query_only = ON`), and `pyward facts` CLI subcommand.
- **R2–R4 Linker, Entry-Point Packs, Evaluator, `--diff` & Rule Tester *(Complete)*:** Native Pass 2 resolver, 5 framework entry-point packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`), native Tier 1 evaluation + BFS witness reconstruction, Tier 2 `rusqlite` SQL engine, `pyward check`/`test-rules`/`presets`, `git archive` `--diff`, and `text`/`json`/`sarif` formatters (`3.5x–5.7x` faster vs. Stage 1 on cold/rule benchmarks).
- **R5 Conformance Suites, `maturin` Wheels & Stage 1 Retirement *(Complete — v0.2.0)*:** Self-contained `conformance.rs` and `e2e_cli.rs` test suites, `maturin` (`bindings = "bin"`) binary wheel & sdist packaging (`uvx`/`pip`/`.pre-commit-hooks.yaml`), and full retirement of `src/pyward/` + Stage 1 Python artifacts so `crates/` is the sole source of truth.
- **Optional Lazy Type Bridge (Future Tier-2 Type Info):** If a rule explicitly queries inferred types of unannotated expressions, query `ty` or `pyright` lazily via CLI/LSP only for the affected spans — without coupling to unstable `ty_python_semantic` Rust internals.

---

## Stage 3 — OSS Launch & Agent Ecosystem

**Goal:** Make `pyward` effortless to adopt in any Python repo and coding-agent workflow.

- Official `pre-commit` hook repository (`.pre-commit-hooks.yaml`) *(shipped in v0.1.0)*.
- PyPI package (`pyward-rs`) & Trusted Publishing release pipeline (`uvx --from pyward-rs pyward`, `uv tool install pyward-rs`, cross-platform `maturin` wheels + sdist) *(shipped in v0.2.2)*.
- Real-world 7-repository OSS validation & P0 polish (`v0.3.0`): validated across `43` to `2,943` Python files (`fastapi/full-stack-fastapi-template`, `huggingface/smolagents`, `python-poetry/poetry`, `Netflix/dispatch`, `openai/openai-agents-python`, `dlt-hub/dlt`, `django/django`), adding `parse_error_cache` warm resilience, `--exclude` / `[tool.pyward]`, `uv` workspace & nested `pyproject.toml` auto-discovery, `dead_symbols` module scoping, and `require_contract` `ignore_lazy` *(shipped in v0.3.0)*.
- Tracked `v0.3.x+` follow-up enhancements on GitHub:
  - [`#9`](https://github.com/th2zz/pyward/issues/9) Compress `file_cache` / `workspace_cache` blobs with `zstd` and skip unused `call_sites` on Tier 1 runs.
  - [`#10`](https://github.com/th2zz/pyward/issues/10) Propagate FastAPI `include_router(..., dependencies=...)` router-mount dependencies for `require_contract`.
  - [`#11`](https://github.com/th2zz/pyward/issues/11) Add built-in entrypoint packs for Django, `unittest.TestCase`, CLI frameworks (Click/Typer/Cleo), and custom decorator packs.
  - [`#12`](https://github.com/th2zz/pyward/issues/12) Add `ignore_nested_functions` (`dead_symbols`) and `exclude_through` (`forbid_import_path`).
  - [`#13`](https://github.com/th2zz/pyward/issues/13) Optional type-annotated receiver method matching for `call_contract` and `forbid_usage` *(implemented)*.
- Official GitHub Action with PR diff gating (`--diff`) and SARIF upload for GitHub Code Scanning.
- Curated starter rule packs (layered architecture, clean FastAPI/Django boundaries, forbidden legacy migrations, PR dead-code gate).
- Coding-agent skill and prompt templates for turning plain-English team conventions into reviewed `pyward` rules and `test-rules` fixtures.
