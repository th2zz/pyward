"""Anti-cheating inline suppression parsing and enforcement."""

from __future__ import annotations

import re
from collections.abc import Sequence
from pathlib import Path

from pyward.diagnostics import Diagnostic
from pyward.rules import RuleSpec

_IGNORE_RE = re.compile(r"#\s*pyward:\s*ignore\[([^\]]+)\](?:\s*--\s*(.+))?$")


def _parse_ignore_comment(line_text: str) -> tuple[set[str], str] | None:
    match = _IGNORE_RE.search(line_text)
    if match is None:
        return None
    rule_ids = {part.strip() for part in match.group(1).split(",") if part.strip()}
    if not rule_ids:
        return None
    reason = (match.group(2) or "").strip()
    return rule_ids, reason


def apply_suppressions(
    root: Path,
    rules: Sequence[RuleSpec],
    diagnostics: Sequence[Diagnostic],
) -> list[Diagnostic]:
    """Filter or annotate diagnostics based on per-rule inline-ignore policy."""
    if not diagnostics:
        return []

    rules_by_id = {rule.id: rule for rule in rules}
    lines_cache: dict[str, list[str]] = {}

    def _get_lines(rel_path: str) -> list[str]:
        cached = lines_cache.get(rel_path)
        if cached is not None:
            return cached
        try:
            loaded = (root / rel_path).read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            loaded = []
        lines_cache[rel_path] = loaded
        return loaded

    def _find_suppression(rel_path: str, line_no: int, rule_id: str) -> str | None:
        lines = _get_lines(rel_path)
        if 1 <= line_no <= len(lines):
            parsed = _parse_ignore_comment(lines[line_no - 1])
            if parsed is not None and rule_id in parsed[0]:
                return parsed[1]
        if 2 <= line_no <= len(lines):
            prev = lines[line_no - 2]
            if prev.lstrip().startswith("#"):
                parsed = _parse_ignore_comment(prev)
                if parsed is not None and rule_id in parsed[0]:
                    return parsed[1]
        return None

    kept: list[Diagnostic] = []
    for diag in diagnostics:
        reason = _find_suppression(
            diag.primary_location.file, diag.primary_location.line, diag.rule_id
        )
        if reason is None:
            kept.append(diag)
            continue

        rule = rules_by_id.get(diag.rule_id)
        if rule is None or not rule.allow_inline_ignore:
            note = f"Inline suppression is disabled for rule '{diag.rule_id}'."
            diag.suggested_fix = f"{diag.suggested_fix} ({note})" if diag.suggested_fix else note
            kept.append(diag)
            continue

        if rule.require_ignore_reason and not reason:
            note = (
                f"Inline suppression for '{diag.rule_id}' requires a reason "
                "(`# pyward: ignore[...] -- <reason>`)."
            )
            diag.suggested_fix = f"{diag.suggested_fix} ({note})" if diag.suggested_fix else note
            kept.append(diag)
            continue

        # Suppressed cleanly
        continue

    return kept
