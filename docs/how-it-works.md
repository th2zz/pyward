# How It Works

`pyward` is a two-pass static analyzer written in Rust (`crates/pyward-core`, `crates/pyward-cli`): extract syntactic and lexical facts per file in parallel, link symbols across the workspace into one shared relational model, and evaluate either fast in-memory YAML rules or read-only SQLite queries over those same facts. By keeping analysis deterministic, plugin-free, and explicit about what is `resolved` vs. `dynamic`, it serves cleanly as an automated verification gate for both human PRs and coding-agent workflows.

---

## 1. Architecture pipeline

```mermaid
flowchart TD
    Files["Python workspace<br/>(discovery: .gitignore, pyproject.toml, --exclude)"] --> Pass1

    subgraph Pass1["Pass 1: Per-file AST extraction (SHA-256 cached)"]
        Parse["ruff_python_parser + rayon"] --> Cache["SQLite cache.sqlite<br/>(file_cache & parse_error_cache)"]
        Parse --> Raw["RawModuleFacts<br/>(modules, defs, imports, inherits, call_sites, escapes)"]
    end

    Raw --> Pass2
    Cache -->|cache hit| Pass2

    subgraph Pass2["Pass 2: Cross-file linker (resolver.rs)"]
        Link["Resolve aliases, __init__.py re-exports, classes, refs"] --> WS["ResolvedWorkspace<br/>(10 core relations, workspace_cache)"]
    end

    WS --> Tier1["Tier 1 YAML rules (6 kinds)<br/>+ in-memory entrypoint packs"]
    WS -->|lazy Schema v2 materialization| SQLite["Tier 2 read-only SQLite<br/>(10 fact tables + entrypoints, query_only = ON)"]
    SQLite --> Tier2["Tier 2 SQL query: rules<br/>& pyward facts --sql"]

    Tier1 --> Post["Witness path builder<br/>Suppression & confidence filter<br/>Optional --diff (git archive base ref)"]
    Tier2 --> Post
    Post --> Out["text / json (v1.0) / sarif (2.1.0)"]
```

1. **Pass 1 (`discovery.rs`, `extractor.rs`):** Walks `.py` files, parses each file independently with Astral's `ruff_python_parser` (`0.17.6`) across `rayon` threads, and caches `postcard_v2` blobs keyed by SHA-256 content hash in `.pyward/cache.sqlite` (`file_cache`). Files with syntax errors are cached in `parse_error_cache` so a single broken test fixture does not invalidate the whole-workspace warm cache on subsequent runs.
2. **Pass 2 (`resolver.rs`):** Links module definitions, relative/absolute imports, `__init__.py` re-exports (`reexports`), class inheritance (`inherits`), decorators, typed parameter annotations (`parameters`), symbol references (`refs`), call-site arguments/context (`call_sites`), and dynamic escapes (`dynamic_escapes`) into `ResolvedWorkspace` (`workspace_cache`).
3. **Rule evaluation (`engine.rs`, `entrypoints.rs`, `store.rs`):** Both rule tiers read from that exact same `ResolvedWorkspace` model. Tier 1 runs entirely in memory without populating the relational SQLite fact tables; only when a Tier 2 `query:` rule or `pyward facts` runs does `FactStore` materialize the Schema v2 SQLite tables under `PRAGMA query_only = ON`.
4. **Diagnostics & ratcheting (`diffing.rs`, `suppressions.rs`, `diagnostics.rs`):** Builds shortest-hop witness chains (`witness_path`), enforces `allow_inline_ignore` suppression policy, optionally compares against a `git archive` snapshot of `--diff <BASE_REF>`, and formats deterministic `text`, `json`, or `sarif` output.

---

## 2. Shared facts: Tier 1 YAML vs. Tier 2 SQLite

Both Tier 1 presets and Tier 2 SQL `query:` rules operate on the same 10 core fact relations plus derived `entrypoints`:

| Fact relation | Key semantic data captured | Primary Tier 1 consumers |
| :--- | :--- | :--- |
| `modules` | `id`, `file_path`, `is_package`, SHA-256 hash, `__all__` & `__main__` flags | `forbid_import_path`, `dead_symbols` |
| `symbols` | Canonical `module:QualName`, `kind`, `visibility`, `is_exported`, `is_async`, spans | `require_contract`, `dead_symbols` |
| `imports` | Resolved `from_module_id` -> `to_module_id`, `alias`, `is_internal`, `is_type_checking`, `is_lazy` | `forbid_import_path`, `restrict_import`, `require_contract` |
| `reexports` | Package/`__init__.py` forwarding edges back to canonical definition symbols | Cross-file `refs`, `call_sites`, `forbid_usage` |
| `inherits` | Class -> resolved `base_symbol_id`, `base_expr`, base position | `require_contract` (`inherits_from`), `forbid_usage`, class lookup |
| `decorators` | Target symbol, `root_name`, `attr_name`, `resolved_symbol_id`, `arg_summary_json` | `require_contract` (`decorated_with`, `decorator_kwarg_values`), `entrypoints` |
| `parameters` | Parameter `kind`, `annotation_expr` / `annotation_symbol_id`, `default_call_symbol_id` | `require_contract` (`has_parameter_annotation`, `require_typed_params`) |
| `refs` | Canonical `to_symbol_id`, `ref_kind` (`call`/`load`/`annotation`/`attribute`), `resolution_status` | `forbid_usage`, `require_contract` (`calls`), `dead_symbols` |
| `call_sites` | Resolved target, `arg_count`, `pos_args_json`, `kwargs_json`, `in_loop`, `in_async` | `call_contract` |
| `dynamic_escapes` | `getattr`, `importlib`, `globals_locals`, `exec_eval`, `wildcard_import`, `dynamic_all` | `dead_symbols` (`uncertainty` & confidence downgrade) |
| `entrypoints` *(derived)* | Roots from built-in packs (`fastapi`, `pytest`, `pydantic`, `cli-main`, `pyproject-scripts`) | `dead_symbols` |

For exact SQLite column types, foreign keys, and indexes, see [`docs/design-facts-and-rules.md`](https://github.com/th2zz/pyward/blob/main/docs/design-facts-and-rules.md).

---

## 3. Tested limits & resolution boundaries

`pyward` favors deterministic, honest static boundaries over speculative heuristics:

1. **Dynamic dispatch & unannotated local receivers:**
   Type-annotated parameters (`client: httpx.Client`), annotated variables (`client: httpx.Client = ...`), and unambiguous constructor bindings (`sess = requests.Session()`, `with httpx.Client() as client:`) resolve receiver methods to their canonical class target (`httpx:Client.get`, `requests:Session.get`) for `call_contract`, `forbid_usage`, `require_contract`, and `dead_symbols`. When a receiver is unannotated or ambiguous (an unannotated parameter `client`, reassigned/conflicting locals, or `typing.Any`), `pyward` records the reference with `resolution_status = 'dynamic'` rather than guessing with full flow or Hindley-Milner type inference. Dynamic indirections such as `getattr(...)`, `importlib.import_module(...)`, `globals()`, and `exec`/`eval` are recorded in `dynamic_escapes` rather than evaluated statically.
2. **Multiple inheritance ordering (`C3 MRO` vs. current BFS):**
   `resolve_class_member` in [`crates/pyward-core/src/resolver.rs`](https://github.com/th2zz/pyward/blob/main/crates/pyward-core/src/resolver.rs) currently traverses base classes in **breadth-first order** rather than Python's [C3 Method Resolution Order](https://docs.python.org/3/howto/mro.html). In diamond or cooperative multiple-inheritance hierarchies where C3 linearization visits a deeper ancestor of the left base before the right base (`class D(B, C)` where `B(A)` overrides `C`'s sibling or `super()` chain differs from BFS), `pyward` can link `self.method()` to a different base class method than Python selects at runtime.
3. **Dead-code confidence & framework entry points:**
   - **Dynamic-escape confidence downgrade:** `dead_symbols` tracks `dynamic_escapes` per module (and propagates `wildcard_import` `from mod import *` uncertainty onto the wildcard target module). Affected symbols drop from `confidence = high` to `medium` with attached `uncertainty` notes; because `min_confidence` defaults to `high`, uncertain modules are suppressed rather than producing noisy false positives.
   - **Built-in vs. custom entry points:** Built-in packs cover `fastapi`, `pytest`, `pydantic`, `cli-main`, and `pyproject-scripts`. Frameworks outside those packs (for example Django models/admin/views, `unittest.TestCase`, Click/Typer/Cleo commands, or FastAPI `include_router(..., dependencies=...)` router mounts) require explicit `entrypoints:` config or `exclude_modules:` scoping today (tracked in [`#10`](https://github.com/th2zz/pyward/issues/10) and [`#11`](https://github.com/th2zz/pyward/issues/11)).

---

## 4. Reproducible coverage & performance evidence

### Coverage & detection quality (7-repository OSS benchmark)

Measured across **7 pinned real-world OSS Python repositories** (`43` to `2,943` `.py` files, `6,647` parsed modules total: `fastapi/full-stack-fastapi-template`, `huggingface/smolagents`, `python-poetry/poetry`, `Netflix/dispatch`, `openai/openai-agents-python`, `dlt-hub/dlt`, `django/django`):

- **Parser reliability:** `0` panics and `0` unexpected parse failures across `6,647` modules (`2` total parse errors, both intentional invalid-syntax test fixtures in `dlt` and `django`).
- **Import symbol resolution:** `95.0%–100.0%` internal import resolution on `6/7` repositories (`79.3%` on `smolagents`, where dynamic/optional sandbox imports account for the remainder); `25%–40%` of expression `refs` across repositories are explicitly labeled `dynamic` for unannotated receivers.
- **Fault-injection & diff precision:** `27/28` (`96.4%`) recall across 28 injected violations (`forbid_import_path`, `forbid_usage`, `call_contract`, `dead_symbols`), `7/7` exact multi-hop transitive witness paths (up to `8` hops on `poetry`), `6/7` zero-leak `--diff` dead-symbol runs (the `1` miss on `smolagents` was intentionally downgraded from `high` to `medium` due to `from .memory import *`), `3/3` anti-cheating suppression checks, and `100%` SHA-256 deterministic JSON and SARIF 2.1.0 outputs across repeat runs.

### Scaling & `v0.3.0` cache optimizations

Measured on Linux x86_64 with release binaries (baseline `v0.2.3`, plus `v0.3.0` P0 improvements on the large repos):

| Repository | `.py` files | Baseline cold T1 (`v0.2.3`) | Baseline warm T1 (`v0.2.3`) | Baseline `--diff HEAD~5` (`v0.2.3`) | Notable `v0.3.0` improvement |
| :--- | :---: | :---: | :---: | :---: | :--- |
| `fastapi-template` | `43` | `37 ms` | `23 ms` | `94 ms` | Auto-discovers `backend/` via `[tool.uv.workspace]` with zero flags (`100.0%` internal imports) |
| `smolagents` | `74` | `236 ms` | `139 ms` | `373 ms` | — |
| `poetry` | `452` | `577 ms` | `311 ms` | `1,035 ms` | — |
| `dispatch` | `717` | `1,000 ms` | `683 ms` | `1,798 ms` | — |
| `openai-agents` | `1,050` | `4,614 ms` | `2,824 ms` | `7,367 ms` | Dot-dir skip + `--exclude` on tests/examples -> **`1,378 ms`** cold / **`908 ms`** warm (`82.7 MB` RSS, `39.5 MB` DB) |
| `django` | `2,943` | `5,229 ms` | `4,436 ms`* | `10,967 ms` | `parse_error_cache` fixed warm Tier 1+2 SQL on syntax fixture: `11,181 ms` -> **`2,965 ms`** (`905 MB` -> **`363 MB`** RSS) |

*Baseline warm Tier 1 on `django` hit the pre-`v0.3.0` syntax-error cache-miss bug fixed by `parse_error_cache`.* Further `zstd` blob compression and selective `call_sites` loading are tracked in [`#9`](https://github.com/th2zz/pyward/issues/9).

### Reproduce these checks on any repository

Inspect extraction ratios, parse errors, and ref resolution status on your own codebase:

```bash
uvx --from pyward-rs==0.3.0 pyward facts .
```

Measure cold vs. warm rule evaluation and rule-fixture runtime:

```bash
uvx --from pyward-rs==0.3.0 pyward test-rules examples/rules
uvx --from pyward-rs==0.3.0 pyward check . --rebuild
uvx --from pyward-rs==0.3.0 pyward check .
```
