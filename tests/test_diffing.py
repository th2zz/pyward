"""Tests for git-diff PR gating (``pyward check --diff``)."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path

from pyward.cli import main


def _git(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True)


def _write(repo: Path, rel: str, content: str) -> None:
    target = repo / rel
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content, encoding="utf-8")


def test_diff_mode_reports_only_newly_introduced_violations(tmp_path: Path, capsys) -> None:
    _git(tmp_path, "init", "-b", "main")
    _git(tmp_path, "config", "user.name", "Test")
    _git(tmp_path, "config", "user.email", "test@example.com")

    _write(
        tmp_path,
        ".pyward/rules/rules.yaml",
        (
            "rules:\n"
            "  - id: no-ctrl-to-router\n"
            "    severity: error\n"
            "    kind: forbid_import_path\n"
            "    from: app.controllers.**\n"
            "    to: app.routers.**\n"
            "    message: Controllers must not import routers.\n"
            "  - id: no-dead\n"
            "    severity: error\n"
            "    kind: dead_symbols\n"
            "    entrypoint_packs: [fastapi]\n"
            "    message: Unused symbol.\n"
        ),
    )
    _write(tmp_path, "app/__init__.py", "")
    _write(tmp_path, "app/routers/__init__.py", "")
    _write(tmp_path, "app/routers/r.py", "@router.get('/ok')\ndef route_fn():\n    return 1\n")
    _write(tmp_path, "app/controllers/__init__.py", "")
    _write(tmp_path, "app/controllers/legacy.py", "from app.routers.r import route_fn\n")
    _write(tmp_path, "app/controllers/clean.py", "def used_helper():\n    return 1\n")
    _write(
        tmp_path,
        "app/routers/api.py",
        "from app.controllers.clean import used_helper\n"
        "@router.get('/api')\n"
        "def api_route():\n"
        "    return used_helper()\n",
    )
    _write(tmp_path, "app/legacy_dead.py", "def old_dead():\n    return 0\n")

    _git(tmp_path, "add", ".")
    _git(tmp_path, "commit", "-m", "base commit with legacy debt")

    # Baseline full check has 2 legacy violations
    assert main(["check", str(tmp_path), "--format", "json"]) == 1
    base_payload = json.loads(capsys.readouterr().out)
    assert len(base_payload["diagnostics"]) == 2

    # Shift lines in legacy files (must NOT cause diff false positives!)
    _write(
        tmp_path,
        "app/controllers/legacy.py",
        "\n\n# shifted comment\nfrom app.routers.r import route_fn\n",
    )
    _write(
        tmp_path,
        "app/legacy_dead.py",
        "\n# shifted\ndef old_dead():\n    return 0\n",
    )
    # Introduce 1 new dead symbol + 1 new forbidden import
    _write(
        tmp_path,
        "app/controllers/new_bad.py",
        "from app.routers.r import route_fn\n",
    )
    _write(
        tmp_path,
        "app/new_dead.py",
        "def newly_orphaned():\n    return 42\n",
    )

    assert main(["check", str(tmp_path), "--diff", "main", "--format", "json"]) == 1
    diff_payload = json.loads(capsys.readouterr().out)
    assert diff_payload["diff_base"] == "main"
    diags = diff_payload["diagnostics"]
    assert len(diags) == 2
    assert {(d["rule_id"], d["primary_location"]["file"]) for d in diags} == {
        ("no-ctrl-to-router", "app/controllers/new_bad.py"),
        ("no-dead", "app/new_dead.py"),
    }


def test_diff_mode_invalid_ref_returns_exit_2(tmp_path: Path, capsys) -> None:
    _git(tmp_path, "init", "-b", "main")
    _git(tmp_path, "config", "user.name", "Test")
    _git(tmp_path, "config", "user.email", "test@example.com")
    _write(
        tmp_path,
        ".pyward/rules/r.yaml",
        "id: r\nkind: forbid_usage\ntargets: x:y\nmessage: m\n",
    )
    _write(tmp_path, "a.py", "x = 1\n")
    _git(tmp_path, "add", ".")
    _git(tmp_path, "commit", "-m", "init")

    assert main(["check", str(tmp_path), "--diff", "nonexistent-branch"]) == 2
    err = capsys.readouterr().err
    assert "diff error:" in err
