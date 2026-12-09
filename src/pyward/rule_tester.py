"""Inline multi-file pass/fail fixture test runner for pyward rules."""

from __future__ import annotations

import tempfile
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path

from pyward.diagnostics import Diagnostic
from pyward.engine import evaluate_rule
from pyward.rules import RuleSpec, RuleTestExpect
from pyward.store import FactStore


@dataclass(slots=True)
class FixtureResult:
    rule_id: str
    case_name: str
    case_kind: str  # 'pass' | 'fail'
    passed: bool
    detail: str = ""


@dataclass(slots=True)
class RuleTestReport:
    total: int
    passed: int
    failed: int
    results: list[FixtureResult] = field(default_factory=list)


def _write_fixture_files(root: Path, files: dict[str, str]) -> None:
    for rel_path, content in files.items():
        target = root / rel_path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")


def _matches_expect(diag: Diagnostic, exp: RuleTestExpect) -> bool:
    if exp.rule is not None and diag.rule_id != exp.rule:
        return False
    if exp.file is not None and diag.primary_location.file != exp.file:
        return False
    if exp.line is not None and diag.primary_location.line != exp.line:
        return False
    if exp.confidence is not None and diag.confidence != exp.confidence:
        return False
    if exp.symbol is not None:
        sym = diag.primary_location.symbol or ""
        if sym != exp.symbol and not sym.endswith(f":{exp.symbol}"):
            return False
    if exp.witness_modules is not None:
        if not diag.witness_path:
            return False
        actual_mods = [diag.witness_path[0].from_module] + [
            hop.to_module for hop in diag.witness_path
        ]
        if actual_mods != exp.witness_modules:
            return False
    return True


def run_rule_tests(rules: Sequence[RuleSpec]) -> RuleTestReport:
    """Execute inline ``tests.pass`` and ``tests.fail`` fixtures for every rule."""
    results: list[FixtureResult] = []

    for rule in rules:
        for case in rule.tests.pass_cases:
            with tempfile.TemporaryDirectory(prefix="pyward-test-") as tmp_dir:
                tmp_root = Path(tmp_dir)
                _write_fixture_files(tmp_root, case.files)
                with FactStore(":memory:") as store:
                    stats = store.index(tmp_root)
                    if stats.parse_errors:
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="pass",
                                passed=False,
                                detail=f"Parse errors in fixture: {stats.parse_errors}",
                            )
                        )
                        continue
                    diags = evaluate_rule(store, tmp_root, rule)
                    if diags:
                        formatted = "; ".join(
                            f"{d.primary_location.file}:{d.primary_location.line} {d.message}"
                            for d in diags
                        )
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="pass",
                                passed=False,
                                detail=f"Expected 0 violations, got {len(diags)}: {formatted}",
                            )
                        )
                    else:
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="pass",
                                passed=True,
                            )
                        )

        for case in rule.tests.fail_cases:
            with tempfile.TemporaryDirectory(prefix="pyward-test-") as tmp_dir:
                tmp_root = Path(tmp_dir)
                _write_fixture_files(tmp_root, case.files)
                with FactStore(":memory:") as store:
                    stats = store.index(tmp_root)
                    if stats.parse_errors:
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="fail",
                                passed=False,
                                detail=f"Parse errors in fixture: {stats.parse_errors}",
                            )
                        )
                        continue
                    diags = evaluate_rule(store, tmp_root, rule)
                    if not diags:
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="fail",
                                passed=False,
                                detail="Expected violation(s), got 0.",
                            )
                        )
                        continue

                    unmatched = [
                        exp
                        for exp in case.expect
                        if not any(_matches_expect(d, exp) for d in diags)
                    ]
                    if unmatched:
                        actual_summary = []
                        for d in diags:
                            w_mods = (
                                [
                                    d.witness_path[0].from_module,
                                    *(h.to_module for h in d.witness_path),
                                ]
                                if d.witness_path
                                else []
                            )
                            actual_summary.append(
                                f"{d.rule_id}@{d.primary_location.file}:"
                                f"{d.primary_location.line} "
                                f"sym={d.primary_location.symbol} conf={d.confidence} "
                                f"witness={w_mods}"
                            )
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="fail",
                                passed=False,
                                detail=(
                                    f"Expectation mismatch: {unmatched}; actual: {actual_summary}"
                                ),
                            )
                        )
                    else:
                        results.append(
                            FixtureResult(
                                rule_id=rule.id,
                                case_name=case.name,
                                case_kind="fail",
                                passed=True,
                            )
                        )

    passed_count = sum(1 for r in results if r.passed)
    return RuleTestReport(
        total=len(results),
        passed=passed_count,
        failed=len(results) - passed_count,
        results=results,
    )
