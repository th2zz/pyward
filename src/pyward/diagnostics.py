"""Diagnostic models and output formatters (text, JSON, SARIF)."""

from __future__ import annotations

import json
from collections.abc import Sequence
from dataclasses import asdict, dataclass, field

from pyward import __version__


@dataclass(slots=True)
class Location:
    file: str
    line: int
    col: int
    symbol: str | None = None


@dataclass(slots=True)
class WitnessHop:
    hop: int
    kind: str
    from_module: str
    to_module: str
    file: str
    line: int
    col: int
    snippet: str | None = None


@dataclass(slots=True)
class UncertaintyNote:
    kind: str
    file: str
    line: int
    col: int
    detail: str


@dataclass(slots=True)
class Diagnostic:
    rule_id: str
    severity: str
    confidence: str
    message: str
    primary_location: Location
    witness_path: list[WitnessHop] = field(default_factory=list)
    uncertainty: list[UncertaintyNote] = field(default_factory=list)
    suggested_fix: str | None = None


def format_text(diagnostics: Sequence[Diagnostic]) -> str:
    """Format diagnostics into a concise, human-readable text report."""
    if not diagnostics:
        return "pyward: 0 violations found."

    blocks: list[str] = []
    for diag in diagnostics:
        loc = diag.primary_location
        sym_suffix = f" ({loc.symbol})" if loc.symbol else ""
        lines = [
            f"{diag.severity}[{diag.rule_id}] (confidence={diag.confidence}): {diag.message}",
            f"  --> {loc.file}:{loc.line}:{loc.col}{sym_suffix}",
        ]
        if diag.witness_path:
            lines.append("  witness path:")
            for hop in diag.witness_path:
                snippet = f" | {hop.snippet}" if hop.snippet else ""
                lines.append(
                    f"    {hop.hop}. [{hop.kind}] {hop.from_module} -> {hop.to_module} "
                    f"({hop.file}:{hop.line}:{hop.col}){snippet}"
                )
        if diag.uncertainty:
            lines.append("  uncertainty:")
            for note in diag.uncertainty:
                lines.append(
                    f"    - [{note.kind}] {note.detail} ({note.file}:{note.line}:{note.col})"
                )
        if diag.suggested_fix:
            lines.append(f"  help: {diag.suggested_fix}")
        blocks.append("\n".join(lines))

    summary = f"\nFound {len(diagnostics)} violation(s)."
    return "\n\n".join(blocks) + "\n" + summary


def format_json(diagnostics: Sequence[Diagnostic], diff_base: str | None = None) -> str:
    """Format diagnostics using pyward's structured JSON schema (v1.0)."""
    payload = {
        "schema_version": "1.0",
        "tool": "pyward",
        "tool_version": __version__,
        "diff_base": diff_base,
        "diagnostics": [asdict(diag) for diag in diagnostics],
    }
    return json.dumps(payload, indent=2)


def _sarif_level(severity: str) -> str:
    if severity == "error":
        return "error"
    if severity == "warning":
        return "warning"
    return "note"


def format_sarif(diagnostics: Sequence[Diagnostic]) -> str:
    """Format diagnostics as a SARIF 2.1.0 JSON report."""
    rules_seen: dict[str, dict[str, object]] = {}
    results: list[dict[str, object]] = []

    for diag in diagnostics:
        if diag.rule_id not in rules_seen:
            rules_seen[diag.rule_id] = {
                "id": diag.rule_id,
                "shortDescription": {"text": diag.message},
            }

        loc = diag.primary_location
        result_obj: dict[str, object] = {
            "ruleId": diag.rule_id,
            "level": _sarif_level(diag.severity),
            "message": {"text": diag.message},
            "locations": [
                {
                    "physicalLocation": {
                        "artifactLocation": {"uri": loc.file},
                        "region": {"startLine": loc.line, "startColumn": loc.col},
                    }
                }
            ],
            "properties": {
                "confidence": diag.confidence,
                "symbol": loc.symbol,
                "suggested_fix": diag.suggested_fix,
            },
        }
        if diag.witness_path:
            result_obj["codeFlows"] = [
                {
                    "threadFlows": [
                        {
                            "locations": [
                                {
                                    "location": {
                                        "physicalLocation": {
                                            "artifactLocation": {"uri": hop.file},
                                            "region": {
                                                "startLine": hop.line,
                                                "startColumn": hop.col,
                                            },
                                        },
                                        "message": {
                                            "text": (
                                                f"[{hop.kind}] {hop.from_module} -> {hop.to_module}"
                                            )
                                        },
                                    }
                                }
                                for hop in diag.witness_path
                            ]
                        }
                    ]
                }
            ]
        results.append(result_obj)

    sarif = {
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [
            {
                "tool": {
                    "driver": {
                        "name": "pyward",
                        "version": __version__,
                        "rules": list(rules_seen.values()),
                    }
                },
                "results": results,
            }
        ],
    }
    return json.dumps(sarif, indent=2)
