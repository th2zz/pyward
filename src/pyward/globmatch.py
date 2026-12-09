"""Dotted module and canonical symbol glob matching helpers."""

from __future__ import annotations

import fnmatch
from collections.abc import Callable, Sequence
from functools import lru_cache


@lru_cache(maxsize=4096)
def match_module(module_id: str, pattern: str) -> bool:
    """Match a dotted Python module ID against a glob pattern.

    Supports ``**`` matching zero or more dot-separated segments (so
    ``app.controllers.**`` matches both ``app.controllers`` and
    ``app.controllers.orders.v2``), as well as ``*`` and ``?`` within segments.
    """
    if pattern == "**":
        return True
    mod_parts = module_id.split(".") if module_id else []
    pat_parts = pattern.split(".") if pattern else []

    memo: dict[tuple[int, int], bool] = {}

    def _dp(i: int, j: int) -> bool:
        key = (i, j)
        if key in memo:
            return memo[key]

        if j == len(pat_parts):
            res = i == len(mod_parts)
            memo[key] = res
            return res

        pat = pat_parts[j]
        if pat == "**":
            # Match 0 segments or consume 1+ module segments
            res = _dp(i, j + 1) or (i < len(mod_parts) and _dp(i + 1, j))
            memo[key] = res
            return res

        if i < len(mod_parts) and fnmatch.fnmatchcase(mod_parts[i], pat):
            res = _dp(i + 1, j + 1)
            memo[key] = res
            return res

        memo[key] = False
        return False

    return _dp(0, 0)


def match_symbol(symbol_id: str, pattern: str) -> bool:
    """Match a canonical symbol ID (``module:QualName`` or ``module``) against ``pattern``."""
    if ":" in pattern:
        pat_mod, pat_sym = pattern.split(":", 1)
        if ":" in symbol_id:
            sym_mod, sym_name = symbol_id.split(":", 1)
            return match_module(sym_mod, pat_mod) and fnmatch.fnmatchcase(sym_name, pat_sym)
        return False

    if ":" in symbol_id:
        sym_mod, sym_name = symbol_id.split(":", 1)
        if "." in pattern or "**" in pattern:
            return match_module(sym_mod, pattern) or fnmatch.fnmatchcase(symbol_id, pattern)
        return fnmatch.fnmatchcase(sym_name, pattern) or match_module(sym_mod, pattern)

    return match_module(symbol_id, pattern)


def match_any(
    value: str,
    patterns: Sequence[str],
    matcher: Callable[[str, str], bool],
) -> bool:
    """Return True if ``value`` matches any pattern in ``patterns``."""
    return any(matcher(value, pat) for pat in patterns)
