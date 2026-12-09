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


def test_kind_alias_short_keys_and_companion_rule_tests(tmp_path: Path) -> None:
    rules_yaml = (
        "rules:\n"
        "  - id: r-restrict\n"
        "    kind: restrict_import\n"
        "    targets: ['httpx.**']\n"
        "    allow_in: ['src.datasource.**']\n"
        "    allow_symbols: ['httpx:*Error']\n"
        "    message: restrict httpx\n"
        "  - id: r-usage\n"
        "    kind: forbid_usage\n"
        "    targets: ['os:environ']\n"
        "    allow_in: ['src.config.**']\n"
        "    message: no os.environ\n"
    )
    tests_yaml = (
        "rule_tests:\n"
        "  r-restrict:\n"
        "    pass:\n"
        "      - name: ok\n"
        "        files:\n"
        "          src/__init__.py: ''\n"
        "          src/datasource/h.py: 'import httpx\\n'\n"
    )
    rules_file = tmp_path / "arch.yaml"
    rules_file.write_text(rules_yaml, encoding="utf-8")
    (tmp_path / "arch_test.yaml").write_text(tests_yaml, encoding="utf-8")

    loaded = load_rules(rules_file)
    assert [r.id for r in loaded] == ["r-restrict", "r-usage"]
    assert loaded[0].preset == "restrict_import"
    assert len(loaded[0].tests.pass_cases) == 1

    with pytest.raises(RuleValidationError, match="specify either 'kind' or 'preset'"):
        validate_rule_dict(
            {
                "id": "conflict",
                "kind": "restrict_import",
                "preset": "restrict_import",
                "targets": "httpx",
                "allow_in": "src.ds",
                "message": "m",
            }
        )

    with pytest.raises(RuleValidationError, match="specify either 'from' or 'from_modules'"):
        validate_rule_dict(
            {
                "id": "alias-conflict",
                "kind": "forbid_import_path",
                "from": "a",
                "from_modules": "a",
                "to": "b",
                "message": "m",
            }
        )


def test_companion_tests_reject_unknown_rule_id(tmp_path: Path) -> None:
    (tmp_path / "r.yaml").write_text(
        "id: known\nkind: forbid_usage\ntargets: os:getenv\nmessage: m\n",
        encoding="utf-8",
    )
    (tmp_path / "r_test.yaml").write_text(
        "rule_tests:\n  ghost-rule:\n    pass: []\n",
        encoding="utf-8",
    )
    with pytest.raises(RuleValidationError, match="unknown rule id 'ghost-rule'"):
        load_rules(tmp_path)
