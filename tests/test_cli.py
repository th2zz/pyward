"""Tests for the pyward CLI."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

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
    assert "facts" in captured.out


@pytest.mark.parametrize("subcommand", ["check", "test-rules", "facts"])
def test_subcommand_help(subcommand: str, capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as exc_info:
        main([subcommand, "--help"])
    assert exc_info.value.code == 0
    captured = capsys.readouterr()
    assert f"pyward {subcommand}" in captured.out


@pytest.mark.parametrize("subcommand", ["check", "test-rules"])
def test_subcommand_placeholder(subcommand: str, capsys: pytest.CaptureFixture[str]) -> None:
    exit_code = main([subcommand])
    assert exit_code == 0
    captured = capsys.readouterr()
    assert "not yet implemented" in captured.out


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
    assert main(
        [
            "facts",
            str(tmp_path),
            "--sql",
            "SELECT id FROM symbols WHERE id = 'pkg.mod:greet';",
            "--json",
        ]
    ) == 0
    sql_payload = json.loads(capsys.readouterr().out)
    assert sql_payload["rows"] == [{"id": "pkg.mod:greet"}]
