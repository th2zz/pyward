"""Git-diff PR gating (``--diff <base_ref>``) via snapshot comparison."""

from __future__ import annotations

import subprocess
import tarfile
import tempfile
from collections import Counter
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from pyward.diagnostics import Diagnostic
from pyward.engine import evaluate_rules
from pyward.rules import RuleSpec
from pyward.store import FactStore


class DiffError(RuntimeError):
    """Raised when git snapshot export for ``--diff`` fails."""


def _diagnostic_fingerprint(diag: Diagnostic) -> tuple[Any, ...]:
    """Build a line-shift-tolerant fingerprint for matching violations across commits."""
    if diag.witness_path and all(h.kind == "import" for h in diag.witness_path):
        return (
            diag.rule_id,
            diag.primary_location.file,
            tuple(h.to_module for h in diag.witness_path),
        )
    return (
        diag.rule_id,
        diag.primary_location.file,
        diag.primary_location.symbol,
        tuple((h.kind, h.to_module, h.snippet) for h in diag.witness_path),
    )


def filter_diff_diagnostics(
    root: Path,
    base_ref: str,
    rules: Sequence[RuleSpec],
    current_diags: Sequence[Diagnostic],
    source_roots: Sequence[Path] | None = None,
) -> list[Diagnostic]:
    """Return only diagnostics newly introduced relative to ``base_ref``."""
    verify = subprocess.run(
        ["git", "-C", str(root), "rev-parse", "--verify", base_ref],
        capture_output=True,
        text=True,
        check=False,
    )
    if verify.returncode != 0:
        err = verify.stderr.strip() or f"invalid git ref '{base_ref}'"
        raise DiffError(f"Unable to resolve git base ref '{base_ref}': {err}")

    with tempfile.TemporaryDirectory(prefix="pyward-diff-") as tmp_dir:
        tmp_root = Path(tmp_dir)
        tar_path = tmp_root / "base.tar"
        snapshot_dir = tmp_root / "snapshot"
        snapshot_dir.mkdir(parents=True, exist_ok=True)

        archive = subprocess.run(
            ["git", "-C", str(root), "archive", "--format=tar", f"--output={tar_path}", base_ref],
            capture_output=True,
            text=True,
            check=False,
        )
        if archive.returncode != 0:
            err = archive.stderr.strip() or "git archive failed"
            raise DiffError(f"Failed to export snapshot for '{base_ref}': {err}")

        with tarfile.open(tar_path, mode="r:") as tf:
            if hasattr(tarfile, "data_filter"):
                tf.extractall(snapshot_dir, filter="data")
            else:
                tf.extractall(snapshot_dir)

        base_source_roots: list[Path] | None = None
        if source_roots:
            base_source_roots = []
            for sr in source_roots:
                try:
                    rel = sr.resolve().relative_to(root.resolve())
                    base_source_roots.append(snapshot_dir / rel)
                except ValueError:
                    base_source_roots.append(snapshot_dir / sr)

        with FactStore(":memory:") as base_store:
            base_store.index(snapshot_dir, source_roots=base_source_roots)
            base_diags = evaluate_rules(base_store, snapshot_dir, rules)

    base_counts = Counter(_diagnostic_fingerprint(d) for d in base_diags)
    newly_introduced: list[Diagnostic] = []
    for diag in current_diags:
        fp = _diagnostic_fingerprint(diag)
        if base_counts[fp] > 0:
            base_counts[fp] -= 1
            continue
        newly_introduced.append(diag)

    return newly_introduced
