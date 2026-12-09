# Milestone 2 & 3 Plan: Two-Tier Rule Engine, Witness Paths & Inline Test Runner

**Status:** In Progress  
**Targets:** `pyward check`, `pyward test-rules`, `pyward presets`

---

## 1. Design Priorities (Rule UX & Capability Boundaries)

1. **Human-Readable Tier 1 Presets First:**
   Promoting semantic contracts (`require_contract`) into Tier 1 YAML alongside `forbid_import_path`, `forbid_call`, and `dead_symbols` ensures ~90% of real-world rules—including framework invariants like FastAPI route auth or `DomainService` inheritance boundaries—stay concise, self-documenting YAML rather than raw SQL.
2. **Explicit Static Capability Boundary:**
   Strict YAML schema validation rejects unknown keys immediately and `pyward presets` + `docs/rule-capabilities.md` spell out exactly what `pyward` **can** check vs. **cannot** check (by design).
3. **Shortest-Path Witness Reconstruction:**
   Transitive violations (`forbid_import_path`) reconstruct exact ordered hops (`controller -> helper -> router`) with `file:line:col` and source line snippets so humans and coding agents can act immediately.
4. **First-Class Inline Rule TDD (`pyward test-rules`):**
   Every rule embeds multi-file `tests.pass` / `tests.fail` fixtures evaluated in isolated in-memory workspaces, validating rule correctness before enforcement.

---

## 2. Module Breakdown & Layering

| Layer | Module | Responsibility |
| :--- | :--- | :--- |
| Leaf | `src/pyward/globmatch.py` | Dotted module (`**`, `*`) and canonical symbol glob matching |
| Leaf | `src/pyward/diagnostics.py` | `Diagnostic`, `Location`, `WitnessHop`, `UncertaintyNote`, `text`/`json`/`sarif` formatters |
| Leaf | `src/pyward/rules.py` | Strict YAML rule loader, Tier 1 preset schema validator, `PRESET_CAPABILITIES` metadata |
| Engine | `src/pyward/engine.py` | Evaluates all 4 Tier 1 presets + Tier 2 read-only SQL `query:` with witness reconstruction |
| Tester | `src/pyward/rule_tester.py` | Runs inline multi-file `pass`/`fail` fixtures per rule in isolated `FactStore(":memory:")` |
| CLI | `src/pyward/cli.py` | Wires `pyward check`, `pyward test-rules`, and `pyward presets` |

### Dogfood Architecture Boundaries (`.pyward/rules/architecture.yaml`)
1. `no-core-to-cli`: Core modules must never depend on `pyward.cli`.
2. `no-pass1-to-pass2-or-store`: Pass 1 (`discovery`, `extractor`) must never depend on Pass 2 (`resolver`), `store`, or `engine`.

---

## 3. Acceptance Criteria

1. All 4 Tier 1 presets (`forbid_import_path`, `forbid_call`, `require_contract`, `dead_symbols`) and Tier 2 SQL `query:` evaluate cleanly against `FactStore`.
2. `pyward test-rules` runs all inline `pass`/`fail` fixtures in `.pyward/rules` and `examples/rules` with 100% pass rate.
3. `pyward check .` dogfoods `.pyward/rules/architecture.yaml` on `pyward` itself and exits `0`.
4. `pyward check` emits `text`, `json` (`schema_version: "1.0"`), and `sarif` (`2.1.0`) outputs accurately.
5. `pyward presets` prints the exact preset vocabulary and capability boundaries.
