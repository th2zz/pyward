"""Tests for YAML rule loading and strict schema validation."""

from __future__ import annotations

from pathlib import Path

import pytest

from pyward.rules import RuleValidationError, load_rules, validate_rule_dict


def test_validate_flat_and_nested_config_equivalently() -> None:
    flat = validate_rule_dict(
        {
            "id": "r1",
            "severity": "error",
            "preset": "forbid_import_path",
            "message": "no import",
            "from_modules": "app.a.**",
            "to_modules": ["app.b.**"],
            "suggest": "refactor",
        }
    )
    nested = validate_rule_dict(
        {
            "id": "r1",
            "severity": "error",
            "preset": "forbid_import_path",
            "message": "no import",
            "config": {
                "from_modules": ["app.a.**"],
                "to_modules": "app.b.**",
                "suggest": "refactor",
            },
        }
    )
    assert flat.config == nested.config
    assert flat.suggest == nested.suggest == "refactor"


def test_reject_unknown_preset_and_unknown_keys() -> None:
    with pytest.raises(RuleValidationError, match="unknown preset"):
        validate_rule_dict(
            {
                "id": "bad",
                "message": "m",
                "preset": "magic_ai_check",
            }
        )

    with pytest.raises(RuleValidationError, match="unknown key 'from_modles'"):
        validate_rule_dict(
            {
                "id": "typo",
                "message": "m",
                "preset": "forbid_import_path",
                "from_modles": "a",
                "to_modules": "b",
            }
        )

    with pytest.raises(RuleValidationError, match="unknown keys in 'where'"):
        validate_rule_dict(
            {
                "id": "bad-where",
                "message": "m",
                "preset": "require_contract",
                "where": {"in_modles": "a"},
                "require_any": {"calls": "foo"},
            }
        )


def test_reject_mutually_exclusive_preset_and_query() -> None:
    with pytest.raises(RuleValidationError, match="mutually exclusive"):
        validate_rule_dict(
            {
                "id": "both",
                "message": "m",
                "preset": "forbid_call",
                "query": "SELECT 1;",
            }
        )


def test_reject_duplicate_rule_ids_in_directory(tmp_path: Path) -> None:
    rule_yaml = (
        "id: dup-rule\n"
        "message: test\n"
        "preset: forbid_call\n"
        "target_symbols: foo:bar\n"
    )
    (tmp_path / "a.yaml").write_text(rule_yaml, encoding="utf-8")
    (tmp_path / "b.yaml").write_text(rule_yaml, encoding="utf-8")

    with pytest.raises(RuleValidationError, match="Duplicate rule id 'dup-rule'"):
        load_rules(tmp_path)
