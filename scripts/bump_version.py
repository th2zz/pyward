#!/usr/bin/env python3
"""Bump the pyward workspace version across Cargo, docs, changelog, and lockfile.

Cargo.toml ([workspace.package].version) is the single source of truth;
pyproject.toml reads it dynamically via maturin (`dynamic = ["version"]`).
"""

from __future__ import annotations

import argparse
from datetime import date
from pathlib import Path
import re
import subprocess
import sys
import tomllib

SEMVER_RE = re.compile(
    r"^(?P<major>0|[1-9]\d*)\.(?P<minor>0|[1-9]\d*)\.(?P<patch>0|[1-9]\d*)"
    r"(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$"
)


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def read_workspace_version(cargo_toml: Path) -> str:
    data = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
    try:
        version = data["workspace"]["package"]["version"]
    except KeyError as exc:
        raise SystemExit(f"error: missing [workspace.package].version in {cargo_toml}") from exc
    if not isinstance(version, str) or not SEMVER_RE.match(version):
        raise SystemExit(f"error: invalid workspace version {version!r} in {cargo_toml}")
    return version


def compute_next_version(current: str, args: argparse.Namespace) -> str:
    if args.version is not None:
        candidate = args.version.removeprefix("v")
        if not SEMVER_RE.match(candidate):
            raise SystemExit(f"error: invalid SemVer version {args.version!r}")
        return candidate

    match = SEMVER_RE.match(current)
    assert match is not None
    major = int(match.group("major"))
    minor = int(match.group("minor"))
    patch = int(match.group("patch"))

    if args.major:
        return f"{major + 1}.0.0"
    if args.minor:
        return f"{major}.{minor + 1}.0"
    if args.patch:
        return f"{major}.{minor}.{patch + 1}"

    raise SystemExit("error: specify a version or one of --patch, --minor, --major")


def update_cargo_toml(content: str, old: str, new: str) -> tuple[str, int]:
    """Update version only inside the [workspace.package] section."""
    lines = content.splitlines(keepends=True)
    in_ws_pkg = False
    replaced = 0
    out: list[str] = []
    version_line_re = re.compile(rf'^(\s*version\s*=\s*"){re.escape(old)}(".*)$')

    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            in_ws_pkg = stripped == "[workspace.package]"
        elif in_ws_pkg:
            m = version_line_re.match(line.rstrip("\r\n"))
            if m is not None:
                ending = line[len(line.rstrip("\r\n")) :]
                line = f"{m.group(1)}{new}{m.group(2)}{ending}"
                replaced += 1
        out.append(line)

    if replaced != 1:
        raise SystemExit(
            f"error: expected 1 version line in [workspace.package] matching {old!r}, "
            f"found {replaced}"
        )
    return "".join(out), replaced


def update_readme(content: str, old: str, new: str) -> tuple[str, int]:
    count = 0
    patterns = [
        (re.compile(rf"(rev:\s*v){re.escape(old)}\b"), rf"\g<1>{new}"),
        (re.compile(rf"(## Project Status \(`v){re.escape(old)}(`\))"), rf"\g<1>{new}\g<2>"),
        (re.compile(rf"(pyward-rs==){re.escape(old)}\b"), rf"\g<1>{new}"),
    ]
    updated = content
    for pat, repl in patterns:
        updated, n = pat.subn(repl, updated)
        count += n
    return updated, count


def update_design_doc(content: str, old: str, new: str) -> tuple[str, int]:
    pat = re.compile(rf'("tool_version"\s*:\s*"){re.escape(old)}(")')
    return pat.subn(rf"\g<1>{new}\g<2>", content)


def update_changelog(content: str, new: str, today: str) -> tuple[str, int]:
    if re.search(rf"^## \[{re.escape(new)}\]", content, flags=re.MULTILINE):
        return content, 0

    unreleased_re = re.compile(r"^## \[Unreleased\][ \t]*$", flags=re.MULTILINE)
    if unreleased_re.search(content):
        updated, n = unreleased_re.subn(
            f"## [Unreleased]\n\n## [{new}] - {today}",
            content,
            count=1,
        )
        return updated, n

    first_release_re = re.compile(r"^## \[", flags=re.MULTILINE)
    m = first_release_re.search(content)
    section = f"## [{new}] - {today}\n\n### Changed\n- TBD\n\n"
    if m is None:
        sep = "" if content.endswith("\n") else "\n"
        return f"{content}{sep}\n{section}", 1
    idx = m.start()
    return f"{content[:idx]}{section}{content[idx:]}", 1


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Bump pyward version across Cargo.toml, README.md, docs, and CHANGELOG.md."
    )
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("version", nargs="?", help="Explicit SemVer target (e.g. 0.2.2 or v0.2.2)")
    target.add_argument("--patch", action="store_true", help="Increment patch version")
    target.add_argument("--minor", action="store_true", help="Increment minor version")
    target.add_argument("--major", action="store_true", help="Increment major version")
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Show planned changes without modifying files or Cargo.lock",
    )
    parser.add_argument(
        "--no-lock",
        action="store_true",
        help="Skip running `cargo update --workspace`",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    root = repo_root()
    cargo_toml = root / "Cargo.toml"
    readme = root / "README.md"
    design_doc = root / "docs" / "design-facts-and-rules.md"
    changelog = root / "CHANGELOG.md"

    old = read_workspace_version(cargo_toml)
    new = compute_next_version(old, args)
    if old == new:
        raise SystemExit(f"error: target version {new!r} equals current version {old!r}")

    today = date.today().isoformat()
    updates: list[tuple[Path, str, int]] = []

    cargo_next, n_cargo = update_cargo_toml(cargo_toml.read_text(encoding="utf-8"), old, new)
    updates.append((cargo_toml, cargo_next, n_cargo))

    if readme.exists():
        readme_next, n_readme = update_readme(readme.read_text(encoding="utf-8"), old, new)
        updates.append((readme, readme_next, n_readme))

    if design_doc.exists():
        design_next, n_design = update_design_doc(design_doc.read_text(encoding="utf-8"), old, new)
        updates.append((design_doc, design_next, n_design))

    if changelog.exists():
        changelog_next, n_changelog = update_changelog(
            changelog.read_text(encoding="utf-8"), new, today
        )
        updates.append((changelog, changelog_next, n_changelog))

    mode = "[dry-run] " if args.dry_run else ""
    print(f"{mode}Bumping pyward: {old} -> {new}")
    for path, content, count in updates:
        rel = path.relative_to(root)
        print(f"  {rel}: {count} update(s)")
        if not args.dry_run and count > 0:
            path.write_text(content, encoding="utf-8")

    if not args.no_lock:
        cmd = ["cargo", "update", "--workspace"]
        if args.dry_run:
            print(f"  [dry-run] would run: {' '.join(cmd)}")
        else:
            print(f"  Running: {' '.join(cmd)}")
            subprocess.run(cmd, cwd=root, check=True)

    print("\nNext steps:")
    print("  1. Edit CHANGELOG.md release notes for v" + new)
    print("  2. git diff")
    print("  3. prek run --all-files")
    print(f'  4. git commit -am "chore: release v{new}"')
    print(f"  5. git tag v{new}")
    print("  6. git push origin main --tags")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
