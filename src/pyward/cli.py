"""Command-line interface for pyward."""

from __future__ import annotations

import argparse
import json
import sqlite3
import sys
from collections.abc import Sequence
from dataclasses import asdict
from pathlib import Path

from pyward import __version__
from pyward.diagnostics import format_json, format_sarif, format_text
from pyward.diffing import DiffError, filter_diff_diagnostics
from pyward.engine import evaluate_rules
from pyward.entrypoints import populate_entrypoints
from pyward.rule_tester import run_rule_tests
from pyward.rules import (
    CAPABILITY_BOUNDARIES,
    PRESET_CAPABILITIES,
    RuleSpec,
    RuleValidationError,
    load_rules,
)
from pyward.store import FactStore

_SEVERITY_RANK = {"info": 1, "warning": 2, "error": 3}


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="pyward",
        description="Cross-file semantic and architectural custom rule engine for Python.",
    )
    parser.add_argument(
        "--version",
        action="version",
        version=f"%(prog)s {__version__}",
    )

    subparsers = parser.add_subparsers(dest="command", metavar="COMMAND")

    check_parser = subparsers.add_parser(
        "check",
        help="Run configured rules against a Python codebase.",
    )
    check_parser.add_argument(
        "path",
        nargs="?",
        default=".",
        help="Root directory of the Python project to analyze (default: '.').",
    )
    check_parser.add_argument(
        "--rules",
        action="append",
        dest="rules_paths",
        default=None,
        help="Rule YAML file or directory (repeatable; default: <path>/.pyward/rules).",
    )
    check_parser.add_argument(
        "--db",
        default=None,
        help="Path to the SQLite database file (default: <path>/.pyward/cache.sqlite).",
    )
    check_parser.add_argument(
        "--source-root",
        action="append",
        dest="source_roots",
        default=None,
        help="Explicit source root directory relative to project root (repeatable).",
    )
    check_parser.add_argument(
        "--rebuild",
        action="store_true",
        help="Ignore cached file facts and perform a full re-parse and re-link.",
    )
    check_parser.add_argument(
        "--diff",
        metavar="BASE_REF",
        default=None,
        help="Only report violations newly introduced relative to BASE_REF (M4).",
    )
    check_parser.add_argument(
        "--format",
        choices=["text", "json", "sarif"],
        default="text",
        help="Output format (default: text).",
    )
    check_parser.add_argument(
        "--fail-on",
        choices=["error", "warning", "info"],
        default="error",
        help="Minimum severity that causes a non-zero exit code (default: error).",
    )

    test_parser = subparsers.add_parser(
        "test-rules",
        help="Run inline pass/fail fixture tests embedded in rule definitions.",
    )
    test_parser.add_argument(
        "rules_path",
        nargs="?",
        default=None,
        help="Path to a rule file or directory (default: .pyward/rules if present, else '.').",
    )
    test_parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="Emit structured JSON output.",
    )

    presets_parser = subparsers.add_parser(
        "presets",
        help="Show supported Tier 1 rule presets and static capability boundaries.",
    )
    presets_parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="Emit structured JSON output.",
    )

    facts_parser = subparsers.add_parser(
        "facts",
        help="Extract and inspect the relational fact database for a Python project.",
    )
    facts_parser.add_argument(
        "path",
        nargs="?",
        default=".",
        help="Root directory of the Python project to index (default: '.').",
    )
    facts_parser.add_argument(
        "--db",
        default=None,
        help="Path to the SQLite database file (default: <path>/.pyward/cache.sqlite).",
    )
    facts_parser.add_argument(
        "--source-root",
        action="append",
        dest="source_roots",
        default=None,
        help="Explicit source root directory relative to project root (repeatable).",
    )
    facts_parser.add_argument(
        "--rebuild",
        action="store_true",
        help="Ignore cached file facts and perform a full re-parse and re-link.",
    )
    facts_parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="Emit structured JSON output.",
    )
    facts_parser.add_argument(
        "--sql",
        default=None,
        help="Run a read-only SQL query against the indexed fact database.",
    )

    return parser


def _run_facts(args: argparse.Namespace) -> int:
    root = Path(args.path).resolve()
    if not root.is_dir():
        print(f"error: project path is not a directory: {root}", file=sys.stderr)
        return 2

    db_path: Path | str = root / ".pyward" / "cache.sqlite" if args.db is None else args.db
    source_roots = [Path(sr) for sr in args.source_roots] if args.source_roots else None

    with FactStore(db_path) as store:
        stats = store.index(root, source_roots=source_roots, force=args.rebuild)
        populate_entrypoints(store, root)
        stats.table_counts = store.get_table_counts()

        if args.sql is not None:
            try:
                columns, rows = store.query(args.sql)
            except sqlite3.Error as exc:
                print(f"sql error: {exc}", file=sys.stderr)
                return 2

            if args.as_json:
                records = [dict(zip(columns, row, strict=True)) for row in rows]
                print(json.dumps({"columns": columns, "rows": records}, indent=2))
            else:
                if columns:
                    print(" | ".join(columns))
                    print("-" * max(len(" | ".join(columns)), 3))
                for row in rows:
                    print(" | ".join("NULL" if v is None else str(v) for v in row))
                print(f"({len(rows)} rows)")
            return 0

        if args.as_json:
            print(json.dumps(asdict(stats), indent=2))
            return 0

        print(f"pyward facts indexed {stats.total_files} files in {stats.elapsed_ms:.2f} ms")
        print(
            f"cache: {stats.cache_hits} hits, {stats.cache_misses} misses, "
            f"{stats.deleted_files} deleted"
        )
        print(f"db: {stats.db_path}")
        print("tables:")
        for table, count in stats.table_counts.items():
            print(f"  {table}: {count}")
        print(
            "refs status: "
            + ", ".join(f"{k}={v}" for k, v in stats.ref_status_counts.items())
        )
        if stats.parse_errors:
            print(f"parse errors ({len(stats.parse_errors)}):", file=sys.stderr)
            for err in stats.parse_errors:
                print(f"  {err}", file=sys.stderr)
        return 0


def _run_check(args: argparse.Namespace) -> int:
    root = Path(args.path).resolve()
    if not root.is_dir():
        print(f"error: project path is not a directory: {root}", file=sys.stderr)
        return 2

    rule_paths: list[Path]
    if args.rules_paths:
        rule_paths = [
            (Path(p) if Path(p).is_absolute() else root / p).resolve()
            for p in args.rules_paths
        ]
    else:
        default_rules_dir = root / ".pyward" / "rules"
        if not default_rules_dir.exists():
            print(
                f"error: no rules path provided and default '{default_rules_dir}' does not exist.",
                file=sys.stderr,
            )
            return 2
        rule_paths = [default_rules_dir]

    loaded_rules: list[RuleSpec] = []
    seen_ids: set[str] = set()
    try:
        for rp in rule_paths:
            for rule in load_rules(rp):
                if rule.id in seen_ids:
                    raise RuleValidationError(f"Duplicate rule id '{rule.id}' found.")
                seen_ids.add(rule.id)
                loaded_rules.append(rule)
    except RuleValidationError as exc:
        print(f"rule error: {exc}", file=sys.stderr)
        return 2

    db_path: Path | str = root / ".pyward" / "cache.sqlite" if args.db is None else args.db
    source_roots = [Path(sr) for sr in args.source_roots] if args.source_roots else None

    with FactStore(db_path) as store:
        store.index(root, source_roots=source_roots, force=args.rebuild)
        try:
            diagnostics = evaluate_rules(store, root, loaded_rules)
        except sqlite3.Error as exc:
            print(f"sql error: {exc}", file=sys.stderr)
            return 2

    if args.diff is not None:
        try:
            diagnostics = filter_diff_diagnostics(
                root=root,
                base_ref=args.diff,
                rules=loaded_rules,
                current_diags=diagnostics,
                source_roots=source_roots,
            )
        except DiffError as exc:
            print(f"diff error: {exc}", file=sys.stderr)
            return 2

    if args.format == "json":
        print(format_json(diagnostics, diff_base=args.diff))
    elif args.format == "sarif":
        print(format_sarif(diagnostics))
    else:
        print(format_text(diagnostics))

    threshold = _SEVERITY_RANK[args.fail_on]
    has_failing = any(_SEVERITY_RANK.get(d.severity, 0) >= threshold for d in diagnostics)
    return 1 if has_failing else 0


def _run_test_rules(args: argparse.Namespace) -> int:
    if args.rules_path is not None:
        target = Path(args.rules_path).resolve()
    else:
        default_dir = Path(".pyward/rules").resolve()
        target = default_dir if default_dir.exists() else Path(".").resolve()

    try:
        rules = load_rules(target)
    except RuleValidationError as exc:
        print(f"rule error: {exc}", file=sys.stderr)
        return 2

    try:
        report = run_rule_tests(rules)
    except sqlite3.Error as exc:
        print(f"sql error: {exc}", file=sys.stderr)
        return 2

    if args.as_json:
        print(json.dumps(asdict(report), indent=2))
        return 1 if report.failed > 0 else 0

    for res in report.results:
        badge = "PASS" if res.passed else "FAIL"
        line = f"[{badge}] {res.rule_id} ({res.case_kind}: {res.case_name})"
        if res.detail:
            line += f" -- {res.detail}"
        print(line)

    print(
        f"\n{report.passed}/{report.total} fixture(s) passed "
        f"across {len(rules)} rule(s)."
    )
    return 1 if report.failed > 0 else 0


def _run_presets(args: argparse.Namespace) -> int:
    payload = {
        "presets": PRESET_CAPABILITIES,
        "tier2_escape_hatch": (
            "Use `query:` (read-only SQLite SQL over the 10 fact tables) when Tier 1 presets "
            "cannot express a custom multi-table join."
        ),
        "boundaries": CAPABILITY_BOUNDARIES,
    }
    if args.as_json:
        print(json.dumps(payload, indent=2))
        return 0

    print("pyward Tier 1 Rule Kinds (`kind:` / `preset:`):\n")
    for name, info in PRESET_CAPABILITIES.items():
        print(f"  * {name}: {info['summary']}")
        if info["required"]:
            print(f"      required: {', '.join(info['required'])}")
        if info["optional"]:
            print(f"      optional: {', '.join(info['optional'])}")
        if "where_keys" in info:
            print(f"      where keys: {', '.join(info['where_keys'])}")
        if "clause_keys" in info:
            print(f"      clause keys: {', '.join(info['clause_keys'])}")
    print("\n  (Legacy alias: `forbid_call` -> `forbid_usage` with `kinds: [call]`)")

    print("\nTier 2 Escape Hatch:")
    print(f"  * {payload['tier2_escape_hatch']}")

    print("\nWhat pyward CAN Check:")
    for item in CAPABILITY_BOUNDARIES["can_check"]:
        print(f"  + {item}")

    print("\nWhat pyward CANNOT Check (By Design):")
    for item in CAPABILITY_BOUNDARIES["cannot_check"]:
        print(f"  - {item}")
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point for the ``pyward`` CLI."""
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command is None:
        parser.print_help()
        return 0

    if args.command == "facts":
        return _run_facts(args)
    if args.command == "check":
        return _run_check(args)
    if args.command == "test-rules":
        return _run_test_rules(args)
    if args.command == "presets":
        return _run_presets(args)

    parser.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
