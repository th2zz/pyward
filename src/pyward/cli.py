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
from pyward.store import FactStore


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
        "--diff",
        metavar="BASE_REF",
        default=None,
        help="Only report violations newly introduced relative to BASE_REF (e.g. origin/main).",
    )
    check_parser.add_argument(
        "--format",
        choices=["text", "json", "sarif"],
        default="text",
        help="Output format (default: text).",
    )

    test_parser = subparsers.add_parser(
        "test-rules",
        help="Run inline pass/fail fixture tests embedded in rule definitions.",
    )
    test_parser.add_argument(
        "rules_path",
        nargs="?",
        default=".",
        help="Path to a rule file or directory containing rule files (default: '.').",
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


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point for the ``pyward`` CLI."""
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command is None:
        parser.print_help()
        return 0

    if args.command == "facts":
        return _run_facts(args)

    print(f"pyward {args.command}: not yet implemented (see ROADMAP.md M2-M4).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
