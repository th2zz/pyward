"""Command-line interface for pyward."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence

from pyward import __version__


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

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point for the ``pyward`` CLI."""
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command is None:
        parser.print_help()
        return 0

    print(f"pyward {args.command}: not yet implemented (see ROADMAP.md M1-M4).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
