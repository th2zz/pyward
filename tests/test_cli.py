"""Smoke tests for the pyward CLI."""

from __future__ import annotations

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


@pytest.mark.parametrize("subcommand", ["check", "test-rules", "facts"])
def test_subcommand_placeholder(subcommand: str, capsys: pytest.CaptureFixture[str]) -> None:
    exit_code = main([subcommand])
    assert exit_code == 0
    captured = capsys.readouterr()
    assert "not yet implemented" in captured.out
