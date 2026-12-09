"""Workspace Python module discovery and module-ID mapping."""

from __future__ import annotations

import fnmatch
import os
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

DEFAULT_EXCLUDED_DIRS: frozenset[str] = frozenset(
    {
        ".git",
        ".hg",
        ".svn",
        ".venv",
        "venv",
        "env",
        "__pycache__",
        ".pyward",
        ".pytest_cache",
        ".ruff_cache",
        ".mypy_cache",
        "build",
        "dist",
        "node_modules",
        "target",
    }
)


@dataclass(frozen=True, slots=True)
class DiscoveredModule:
    module_id: str
    file_path: str
    abs_path: Path
    is_package: bool


def _load_gitignore_patterns(root: Path) -> list[str]:
    gitignore = root / ".gitignore"
    if not gitignore.is_file():
        return []
    patterns: list[str] = []
    for raw_line in gitignore.read_text(encoding="utf-8", errors="ignore").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#") or line.startswith("!"):
            continue
        patterns.append(line)
    return patterns


def _is_excluded_name(name: str) -> bool:
    return name in DEFAULT_EXCLUDED_DIRS or name.endswith(".egg-info")


def _matches_gitignore(rel_posix: str, is_dir: bool, patterns: Sequence[str]) -> bool:
    parts = rel_posix.split("/")
    for raw_pattern in patterns:
        dir_only = raw_pattern.endswith("/")
        pattern = raw_pattern.rstrip("/")
        if dir_only and not is_dir:
            # Also ignore anything inside an ignored directory
            if any(fnmatch.fnmatch(part, pattern.lstrip("/")) for part in parts[:-1]):
                return True
            continue

        anchored = pattern.startswith("/")
        clean = pattern.lstrip("/")
        if anchored or "/" in clean:
            if fnmatch.fnmatch(rel_posix, clean) or rel_posix.startswith(f"{clean}/"):
                return True
        else:
            if any(fnmatch.fnmatch(part, clean) for part in parts):
                return True
    return False


def _path_to_module_id(rel_to_source_root: Path) -> tuple[str, bool] | None:
    parts = list(rel_to_source_root.parts)
    if not parts:
        return None
    if parts[-1] == "__init__.py":
        mod_parts = parts[:-1]
        if not mod_parts:
            return None
        return ".".join(mod_parts), True

    stem = Path(parts[-1]).stem
    mod_parts = [*parts[:-1], stem]
    return ".".join(mod_parts), False


def discover_modules(
    root: Path,
    source_roots: Sequence[Path] | None = None,
) -> list[DiscoveredModule]:
    """Discover all Python files in ``root`` and map them to dotted module IDs."""
    resolved_root = root.resolve()
    gitignore_patterns = _load_gitignore_patterns(resolved_root)

    roots_to_scan: list[tuple[Path, frozenset[Path]]] = []
    if source_roots:
        resolved_sources = [
            (sr if sr.is_absolute() else resolved_root / sr).resolve() for sr in source_roots
        ]
        for sr in resolved_sources:
            if sr.is_dir():
                roots_to_scan.append((sr, frozenset()))
    else:
        src_dir = resolved_root / "src"
        if src_dir.is_dir() and not (src_dir / "__init__.py").is_file():
            roots_to_scan.append((src_dir, frozenset()))
            roots_to_scan.append((resolved_root, frozenset({src_dir})))
        else:
            roots_to_scan.append((resolved_root, frozenset()))

    seen_files: set[str] = set()
    discovered: list[DiscoveredModule] = []

    for scan_root, skip_dirs in roots_to_scan:
        for dirpath_str, dirnames, filenames in os.walk(scan_root, topdown=True):
            dirpath = Path(dirpath_str)

            kept_dirs: list[str] = []
            for dname in sorted(dirnames):
                if _is_excluded_name(dname):
                    continue
                candidate_dir = (dirpath / dname).resolve()
                if candidate_dir in skip_dirs:
                    continue
                try:
                    rel_dir_posix = candidate_dir.relative_to(resolved_root).as_posix()
                except ValueError:
                    rel_dir_posix = dname
                if _matches_gitignore(rel_dir_posix, is_dir=True, patterns=gitignore_patterns):
                    continue
                kept_dirs.append(dname)
            dirnames[:] = kept_dirs

            for fname in sorted(filenames):
                if not fname.endswith(".py"):
                    continue
                abs_file = (dirpath / fname).resolve()
                try:
                    rel_workspace = abs_file.relative_to(resolved_root).as_posix()
                except ValueError:
                    rel_workspace = abs_file.as_posix()

                if rel_workspace in seen_files:
                    continue
                if _matches_gitignore(rel_workspace, is_dir=False, patterns=gitignore_patterns):
                    continue

                rel_to_sr = abs_file.relative_to(scan_root)
                mapped = _path_to_module_id(rel_to_sr)
                if mapped is None:
                    continue
                module_id, is_package = mapped
                seen_files.add(rel_workspace)
                discovered.append(
                    DiscoveredModule(
                        module_id=module_id,
                        file_path=rel_workspace,
                        abs_path=abs_file,
                        is_package=is_package,
                    )
                )

    discovered.sort(key=lambda m: m.file_path)
    return discovered
