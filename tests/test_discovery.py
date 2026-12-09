"""Tests for workspace Python module discovery."""

from __future__ import annotations

from pathlib import Path

from pyward.discovery import discover_modules


def _write(path: Path, content: str = "") -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def test_discover_flat_layout(tmp_path: Path) -> None:
    _write(tmp_path / "app" / "__init__.py")
    _write(tmp_path / "app" / "main.py")
    _write(tmp_path / "app" / "helpers" / "__init__.py")
    _write(tmp_path / "app" / "helpers" / "util.py")

    mods = discover_modules(tmp_path)
    by_id = {m.module_id: m for m in mods}

    assert set(by_id.keys()) == {"app", "app.main", "app.helpers", "app.helpers.util"}
    assert by_id["app"].is_package is True
    assert by_id["app"].file_path == "app/__init__.py"
    assert by_id["app.main"].is_package is False
    assert by_id["app.helpers"].is_package is True


def test_discover_src_layout_without_double_indexing(tmp_path: Path) -> None:
    _write(tmp_path / "src" / "pkg" / "__init__.py")
    _write(tmp_path / "src" / "pkg" / "core.py")
    _write(tmp_path / "tests" / "test_core.py")

    mods = discover_modules(tmp_path)
    by_path = {m.file_path: m for m in mods}

    assert set(by_path.keys()) == {
        "src/pkg/__init__.py",
        "src/pkg/core.py",
        "tests/test_core.py",
    }
    assert by_path["src/pkg/__init__.py"].module_id == "pkg"
    assert by_path["src/pkg/core.py"].module_id == "pkg.core"
    assert by_path["tests/test_core.py"].module_id == "tests.test_core"


def test_discover_respects_default_excludes_and_gitignore(tmp_path: Path) -> None:
    _write(tmp_path / ".gitignore", "ignored_dir/\n*_gen.py\n")
    _write(tmp_path / "app" / "good.py")
    _write(tmp_path / "app" / "foo_gen.py")
    _write(tmp_path / "ignored_dir" / "secret.py")
    _write(tmp_path / ".venv" / "lib" / "site.py")
    _write(tmp_path / "__pycache__" / "cached.py")
    _write(tmp_path / "pkg.egg-info" / "meta.py")

    mods = discover_modules(tmp_path)
    assert [m.file_path for m in mods] == ["app/good.py"]
