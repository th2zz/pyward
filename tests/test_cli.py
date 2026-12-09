"""Tests for the pyward CLI."""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest
import yaml

from pyward import __version__
from pyward.cli import main


def test_version(capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as exc_info:
        main(["--version"])
    assert exc_info.value.code == 0
    captured = capsys.readouterr()
    assert captured.out.strip() == f"pyward {__version__}"


def test_no_args_prints_help(capsys: pytest.CaptureFixture[str]) -> None:
    exit_code = main([])
    assert exit_code == 0
    captured = capsys.readouterr()
    assert "usage: pyward" in captured.out
    assert "check" in captured.out
    assert "test-rules" in captured.out
    assert "presets" in captured.out
    assert "facts" in captured.out


@pytest.mark.parametrize("subcommand", ["check", "test-rules", "presets", "facts"])
def test_subcommand_help(subcommand: str, capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as exc_info:
        main([subcommand, "--help"])
    assert exc_info.value.code == 0
    captured = capsys.readouterr()
    assert f"pyward {subcommand}" in captured.out


def test_presets_cli(capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["presets"]) == 0
    out = capsys.readouterr().out
    assert "forbid_import_path" in out
    assert "forbid_call" in out
    assert "call_contract" in out
    assert "require_contract" in out
    assert "dead_symbols" in out
    assert "What pyward CANNOT Check" in out

    assert main(["presets", "--json"]) == 0
    payload = json.loads(capsys.readouterr().out)
    assert set(payload["presets"].keys()) == {
        "forbid_import_path",
        "restrict_import",
        "forbid_usage",
        "call_contract",
        "require_contract",
        "dead_symbols",
    }


def test_check_and_test_rules_cli(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (tmp_path / "app" / "controllers").mkdir(parents=True)
    (tmp_path / "app" / "routers").mkdir(parents=True)
    (tmp_path / "app" / "__init__.py").write_text("", encoding="utf-8")
    (tmp_path / "app" / "controllers" / "__init__.py").write_text("", encoding="utf-8")
    (tmp_path / "app" / "routers" / "__init__.py").write_text("", encoding="utf-8")
    (tmp_path / "app" / "routers" / "orders.py").write_text(
        "def helper(): ...\n", encoding="utf-8"
    )
    (tmp_path / "app" / "controllers" / "orders.py").write_text(
        "from app.routers.orders import helper\n", encoding="utf-8"
    )

    rules_file = tmp_path / "rules.yaml"
    rules_file.write_text(
        (
            "id: no-ctrl-to-router\n"
            "severity: error\n"
            "preset: forbid_import_path\n"
            "message: Controllers cannot import routers.\n"
            "from_modules: app.controllers.**\n"
            "to_modules: app.routers.**\n"
            "tests:\n"
            "  pass:\n"
            "    - name: clean\n"
            "      files:\n"
            '        app/controllers/x.py: "x = 1\\n"\n'
            "  fail:\n"
            "    - name: bad\n"
            "      files:\n"
            '        app/routers/r.py: "y = 1\\n"\n'
            '        app/controllers/c.py: "from app.routers.r import y\\n"\n'
        ),
        encoding="utf-8",
    )

    assert main(["test-rules", str(rules_file)]) == 0
    test_out = capsys.readouterr().out
    assert "2/2 fixture(s) passed" in test_out

    # Check failing project -> exit code 1
    assert main(["check", str(tmp_path), "--rules", str(rules_file), "--format", "json"]) == 1
    check_payload = json.loads(capsys.readouterr().out)
    assert len(check_payload["diagnostics"]) == 1
    assert check_payload["diagnostics"][0]["rule_id"] == "no-ctrl-to-router"

    # Check SARIF output
    assert main(["check", str(tmp_path), "--rules", str(rules_file), "--format", "sarif"]) == 1
    sarif_payload = json.loads(capsys.readouterr().out)
    assert sarif_payload["version"] == "2.1.0"

    # Check with --fail-on error when rule is warning? Test passing project -> exit code 0
    (tmp_path / "app" / "controllers" / "orders.py").write_text("x = 1\n", encoding="utf-8")
    assert main(["check", str(tmp_path), "--rules", str(rules_file)]) == 0
    assert "0 violations found" in capsys.readouterr().out


def test_test_rules_cli_companion_file(capsys: pytest.CaptureFixture[str]) -> None:
    repo_root = Path(__file__).resolve().parent.parent
    web_rules = repo_root / "examples" / "rules" / "web_architecture.yaml"
    assert main(["test-rules", str(web_rules)]) == 0
    out = capsys.readouterr().out
    assert "across 3 rule(s)." in out


def test_facts_cli_end_to_end(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (tmp_path / "pkg").mkdir()
    (tmp_path / "pkg" / "__init__.py").write_text("", encoding="utf-8")
    (tmp_path / "pkg" / "mod.py").write_text("def greet():\n    return 'hi'\n", encoding="utf-8")

    # Cold run (text output)
    assert main(["facts", str(tmp_path)]) == 0
    out1 = capsys.readouterr().out
    assert "indexed 2 files" in out1
    assert "0 hits, 2 misses" in out1
    assert "modules: 2" in out1

    # Warm run (--json output)
    assert main(["facts", str(tmp_path), "--json"]) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["total_files"] == 2
    assert payload["cache_hits"] == 2
    assert payload["cache_misses"] == 0

    # Rebuild (--rebuild)
    assert main(["facts", str(tmp_path), "--rebuild", "--json"]) == 0
    rebuilt = json.loads(capsys.readouterr().out)
    assert rebuilt["cache_hits"] == 0
    assert rebuilt["cache_misses"] == 2

    # Read-only SQL query
    assert (
        main(
            [
                "facts",
                str(tmp_path),
                "--sql",
                "SELECT id FROM symbols WHERE id = 'pkg.mod:greet';",
                "--json",
            ]
        )
        == 0
    )
    sql_payload = json.loads(capsys.readouterr().out)
    assert sql_payload["rows"] == [{"id": "pkg.mod:greet"}]


def test_pre_commit_hooks_trigger_on_python_and_rule_yaml() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    hooks_data = yaml.safe_load((repo_root / ".pre-commit-hooks.yaml").read_text(encoding="utf-8"))
    by_id = {entry["id"]: entry for entry in hooks_data}

    check_hook = by_id["pyward-check"]
    assert "types" not in check_hook
    check_pattern = re.compile(check_hook["files"])
    assert check_pattern.search("app/main.py")
    assert check_pattern.search("app/stubs.pyi")
    assert check_pattern.search(".pyward/rules/boundary.yaml")
    assert check_pattern.search("packages/svc/.pyward/rules/boundary.yml")
    assert not check_pattern.search("README.md")
    assert not check_pattern.search(".github/workflows/ci.yml")

    test_hook = by_id["pyward-test-rules"]
    test_pattern = re.compile(test_hook["files"])
    assert test_pattern.search(".pyward/rules/boundary.yaml")
    assert test_pattern.search("packages/svc/.pyward/rules/boundary.yml")
    assert not test_pattern.search("app/main.py")
