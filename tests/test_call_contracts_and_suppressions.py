"""Tests for Category C call_contract, require_contract upgrades, and suppressions."""

from __future__ import annotations

from pathlib import Path

from pyward.engine import evaluate_rules
from pyward.rules import RuleValidationError, validate_rule_dict
from pyward.store import FactStore


def _write_files(root: Path, files: dict[str, str]) -> None:
    for rel, content in files.items():
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")


def test_call_contract_arg_counts_regex_and_forbid_kwargs(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/client.py": (
                "import httpx\n"
                "def ok():\n"
                "    return httpx.get('https://api.internal/v1', timeout=5)\n"
                "def bad_url():\n"
                "    return httpx.get('http://insecure.local', timeout=5, verify=False)\n"
                "def bad_too_many():\n"
                "    return httpx.get('https://api.internal/v1', 'extra', timeout=5)\n"
            ),
        },
    )

    rule = validate_rule_dict(
        {
            "id": "strict-httpx",
            "kind": "call_contract",
            "targets": ["httpx:get"],
            "require_kwargs": ["timeout"],
            "forbid_kwargs": ["verify"],
            "max_args": 2,
            "forbid_arg_regex": {"0": r"^http://"},
            "message": "Invalid httpx call.",
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags = evaluate_rules(store, tmp_path, [rule])
        assert [d.primary_location.line for d in diags] == [5, 7]
        assert "forbidden kwarg 'verify='" in diags[0].message
        assert "matched /^http://" in diags[0].message
        assert "expected <= 2 arg(s)" in diags[1].message


def test_call_contract_validation_errors() -> None:
    import pytest

    with pytest.raises(RuleValidationError, match="requires at least one constraint"):
        validate_rule_dict(
            {
                "id": "empty-cc",
                "kind": "call_contract",
                "targets": ["httpx:get"],
                "message": "m",
            }
        )

    with pytest.raises(RuleValidationError, match="invalid regex"):
        validate_rule_dict(
            {
                "id": "bad-regex",
                "kind": "call_contract",
                "targets": ["httpx:get"],
                "forbid_arg_regex": {"0": "[unclosed"},
                "message": "m",
            }
        )


def test_require_contract_max_lines_and_decorator_kwarg(tmp_path: Path) -> None:
    body_lines = "\n".join(f"    x_{i} = {i}" for i in range(12))
    _write_files(
        tmp_path,
        {
            "src/__init__.py": "",
            "src/core/__init__.py": "",
            "src/core/handlers.py": (
                "def ok(x: int) -> int:\n"
                "    return x + 1\n\n"
                "def too_long(x: int) -> int:\n"
                f"{body_lines}\n"
                "    return x\n"
            ),
        },
    )
    rule = validate_rule_dict(
        {
            "id": "short-core-fns",
            "kind": "require_contract",
            "where": {"in_modules": "src.core.**", "symbol_kind": "function"},
            "require_all": {"max_lines": 8},
            "message": "Keep functions small.",
        }
    )
    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags = evaluate_rules(store, tmp_path, [rule])
        assert [d.primary_location.symbol for d in diags] == ["src.core.handlers:too_long"]


def test_anti_cheating_inline_suppression_policy(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app.py": (
                "import os\n"
                "def f1():\n"
                "    return os.getenv('A')  # pyward: ignore[no-env] -- legacy shim\n"
                "def f2():\n"
                "    # pyward: ignore[no-env]\n"
                "    return os.getenv('B')\n"
            ),
        },
    )

    locked_rule = validate_rule_dict(
        {
            "id": "no-env",
            "kind": "forbid_usage",
            "targets": ["os:getenv"],
            "message": "No os.getenv.",
            "allow_inline_ignore": False,
        }
    )
    opt_in_rule = validate_rule_dict(
        {
            "id": "no-env",
            "kind": "forbid_usage",
            "targets": ["os:getenv"],
            "message": "No os.getenv.",
            "allow_inline_ignore": True,
            "require_ignore_reason": True,
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        locked_diags = evaluate_rules(store, tmp_path, [locked_rule])
        assert len(locked_diags) == 2
        assert "Inline suppression is disabled" in (locked_diags[0].suggested_fix or "")

        opt_in_diags = evaluate_rules(store, tmp_path, [opt_in_rule])
        # f1 is suppressed (has reason); f2 is NOT suppressed (missing reason)
        assert [d.primary_location.line for d in opt_in_diags] == [6]
        assert "requires a reason" in (opt_in_diags[0].suggested_fix or "")
