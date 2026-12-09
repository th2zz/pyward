"""Tests for the inline pass/fail rule fixture test runner."""

from __future__ import annotations

from pathlib import Path

from pyward.rule_tester import run_rule_tests
from pyward.rules import load_rules, validate_rule_dict


def test_rule_tester_catches_pass_and_fail_mismatches() -> None:
    bad_pass_rule = validate_rule_dict(
        {
            "id": "r-bad-pass",
            "message": "forbidden",
            "preset": "forbid_import_path",
            "from_modules": "a",
            "to_modules": "b",
            "tests": {
                "pass": [
                    {
                        "name": "actually_violates",
                        "files": {
                            "a.py": "import b\n",
                            "b.py": "x = 1\n",
                        },
                    }
                ],
                "fail": [
                    {
                        "name": "does_not_violate",
                        "files": {
                            "a.py": "x = 1\n",
                            "b.py": "y = 2\n",
                        },
                    }
                ],
            },
        }
    )

    report = run_rule_tests([bad_pass_rule])
    assert report.total == 2
    assert report.passed == 0
    assert report.failed == 2


def test_dogfood_and_showcase_rule_fixtures_all_pass() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    dogfood_rules = load_rules(repo_root / ".pyward" / "rules")
    showcase_rules = load_rules(repo_root / "examples" / "rules")

    report = run_rule_tests([*dogfood_rules, *showcase_rules])
    failures = [r for r in report.results if not r.passed]
    assert report.total >= 26
    assert failures == []
    assert report.failed == 0
