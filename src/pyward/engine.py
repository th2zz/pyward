"""Two-tier rule evaluation engine with shortest-path witness reconstruction."""

from __future__ import annotations

import fnmatch
import json
import re
from collections import deque
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from pyward.diagnostics import Diagnostic, Location, UncertaintyNote, WitnessHop
from pyward.entrypoints import BUILTIN_PACKS, populate_entrypoints
from pyward.globmatch import match_any, match_module, match_symbol
from pyward.rules import RuleSpec
from pyward.store import FactStore
from pyward.suppressions import apply_suppressions

_CONFIDENCE_RANK = {"low": 1, "medium": 2, "high": 3}


class _SnippetReader:
    def __init__(self, root: Path) -> None:
        self.root = root
        self._cache: dict[str, list[str]] = {}

    def line(self, rel_path: str, line_no: int) -> str | None:
        if line_no <= 0:
            return None
        lines = self._cache.get(rel_path)
        if lines is None:
            try:
                text = (self.root / rel_path).read_text(encoding="utf-8", errors="replace")
                lines = text.splitlines()
            except OSError:
                lines = []
            self._cache[rel_path] = lines
        if 1 <= line_no <= len(lines):
            return lines[line_no - 1].strip()
        return None


def _decorator_matches(
    decorator_expr: str,
    root_name: str,
    attr_name: str | None,
    resolved_symbol_id: str | None,
    patterns: Sequence[str],
) -> bool:
    candidates = [decorator_expr, decorator_expr.split("(", 1)[0].strip()]
    if attr_name:
        candidates.append(f"{root_name}.{attr_name}")
    else:
        candidates.append(root_name)

    for pat in patterns:
        if resolved_symbol_id and match_symbol(resolved_symbol_id, pat):
            return True
        if any(fnmatch.fnmatchcase(cand, pat) for cand in candidates):
            return True
    return False


def _eval_forbid_import_path(
    store: FactStore,
    snippets: _SnippetReader,
    rule: RuleSpec,
) -> list[Diagnostic]:
    cfg = rule.config
    from_patterns: list[str] = cfg["from_modules"]
    to_patterns: list[str] = cfg["to_modules"]
    ignore_tc: bool = cfg["ignore_type_checking"]
    ignore_lazy: bool = cfg["ignore_lazy"]

    _, mod_rows = store.query("SELECT id, file_path FROM modules ORDER BY id;")
    all_modules = [str(r[0]) for r in mod_rows]

    where_clauses = ["i.is_internal = 1"]
    if ignore_tc:
        where_clauses.append("i.is_type_checking = 0")
    if ignore_lazy:
        where_clauses.append("i.is_lazy = 0")

    _, edge_rows = store.query(
        f"""
        SELECT i.from_module_id, i.to_module_id, m.file_path, i.line, i.col
        FROM imports i
        JOIN modules m ON m.id = i.from_module_id
        WHERE {' AND '.join(where_clauses)}
        ORDER BY i.from_module_id, i.to_module_id, i.line, i.col;
        """
    )

    adj: dict[str, list[tuple[str, str, int, int]]] = {}
    for from_mod, to_mod, file_path, line, col in edge_rows:
        adj.setdefault(str(from_mod), []).append((str(to_mod), str(file_path), int(line), int(col)))

    diagnostics: list[Diagnostic] = []
    start_modules = [m for m in all_modules if match_any(m, from_patterns, match_module)]

    for start_mod in start_modules:
        visited: set[str] = {start_mod}
        queue: deque[tuple[str, list[tuple[str, str, str, int, int]]]] = deque([(start_mod, [])])
        reported_targets: set[str] = set()

        while queue:
            cur_mod, path = queue.popleft()
            for to_mod, file_path, line, col in adj.get(cur_mod, []):
                new_path = [*path, (cur_mod, to_mod, file_path, line, col)]
                if match_any(to_mod, to_patterns, match_module):
                    if to_mod not in reported_targets:
                        reported_targets.add(to_mod)
                        first = new_path[0]
                        hops = [
                            WitnessHop(
                                hop=idx,
                                kind="import",
                                from_module=hop_from,
                                to_module=hop_to,
                                file=hop_file,
                                line=hop_line,
                                col=hop_col,
                                snippet=snippets.line(hop_file, hop_line),
                            )
                            for idx, (hop_from, hop_to, hop_file, hop_line, hop_col) in enumerate(
                                new_path, start=1
                            )
                        ]
                        diagnostics.append(
                            Diagnostic(
                                rule_id=rule.id,
                                severity=rule.severity,
                                confidence="high",
                                message=rule.message,
                                primary_location=Location(
                                    file=first[2],
                                    line=first[3],
                                    col=first[4],
                                    symbol=start_mod,
                                ),
                                witness_path=hops,
                                suggested_fix=rule.suggest,
                            )
                        )
                    continue

                if to_mod not in visited:
                    visited.add(to_mod)
                    queue.append((to_mod, new_path))

    return diagnostics


def _import_matches_targets(
    to_mod: str,
    imported_name: str | None,
    target_sym: str | None,
    patterns: Sequence[str],
) -> bool:
    if match_any(to_mod, patterns, match_module):
        return True
    if imported_name and imported_name != "*":
        if match_any(f"{to_mod}.{imported_name}", patterns, match_module):
            return True
    if target_sym and match_any(target_sym, patterns, match_symbol):
        return True
    return False


def _import_is_allowed_symbol(
    to_mod: str,
    imported_name: str | None,
    target_sym: str | None,
    allow_symbols: Sequence[str],
) -> bool:
    if not allow_symbols:
        return False
    sym_candidates: list[str] = []
    if target_sym:
        sym_candidates.append(target_sym)
    if imported_name and imported_name != "*":
        sym_candidates.append(f"{to_mod}:{imported_name}")
    if any(match_any(cand, allow_symbols, match_symbol) for cand in sym_candidates):
        return True

    mod_candidates = [to_mod]
    if imported_name and imported_name != "*":
        mod_candidates.append(f"{to_mod}.{imported_name}")
    return any(match_any(cand, allow_symbols, match_module) for cand in mod_candidates)


def _eval_restrict_import(
    store: FactStore,
    snippets: _SnippetReader,
    rule: RuleSpec,
) -> list[Diagnostic]:
    cfg = rule.config
    targets: list[str] = cfg["targets"]
    allow_in: list[str] = cfg["allow_in"]
    allow_symbols: list[str] = cfg["allow_symbols"]
    mode: str = cfg["mode"]
    ignore_tc: bool = cfg["ignore_type_checking"]
    ignore_lazy: bool = cfg["ignore_lazy"]

    where_clauses: list[str] = []
    if ignore_tc:
        where_clauses.append("i.is_type_checking = 0")
    if ignore_lazy:
        where_clauses.append("i.is_lazy = 0")
    where_sql = f"WHERE {' AND '.join(where_clauses)}" if where_clauses else ""

    _, edge_rows = store.query(
        f"""
        SELECT i.from_module_id, i.to_module_id, i.imported_name, i.target_symbol_id,
               i.is_internal, m.file_path, i.line, i.col
        FROM imports i
        JOIN modules m ON m.id = i.from_module_id
        {where_sql}
        ORDER BY m.file_path, i.line, i.col;
        """
    )

    diagnostics: list[Diagnostic] = []

    if mode == "direct":
        for from_mod, to_mod, imp_name, target_sym, _is_int, fpath, line, col in edge_rows:
            f_mod = str(from_mod)
            if match_any(f_mod, allow_in, match_module):
                continue
            t_mod = str(to_mod)
            i_name = str(imp_name) if imp_name is not None else None
            t_sym = str(target_sym) if target_sym is not None else None
            if not _import_matches_targets(t_mod, i_name, t_sym, targets):
                continue
            if _import_is_allowed_symbol(t_mod, i_name, t_sym, allow_symbols):
                continue

            f_path = str(fpath)
            line_no = int(line)
            col_no = int(col)
            diagnostics.append(
                Diagnostic(
                    rule_id=rule.id,
                    severity=rule.severity,
                    confidence="high",
                    message=rule.message,
                    primary_location=Location(
                        file=f_path,
                        line=line_no,
                        col=col_no,
                        symbol=f_mod,
                    ),
                    witness_path=[
                        WitnessHop(
                            hop=1,
                            kind="import",
                            from_module=f_mod,
                            to_module=t_mod,
                            file=f_path,
                            line=line_no,
                            col=col_no,
                            snippet=snippets.line(f_path, line_no),
                        )
                    ],
                    suggested_fix=rule.suggest,
                )
            )
        return diagnostics

    # Transitive mode: walk internal imports without crossing into `allow_in` modules.
    _, mod_rows = store.query("SELECT id FROM modules ORDER BY id;")
    all_modules = [str(r[0]) for r in mod_rows]

    adj: dict[str, list[tuple[str, str | None, str | None, bool, str, int, int]]] = {}
    for from_mod, to_mod, imp_name, target_sym, is_int, fpath, line, col in edge_rows:
        adj.setdefault(str(from_mod), []).append(
            (
                str(to_mod),
                str(imp_name) if imp_name is not None else None,
                str(target_sym) if target_sym is not None else None,
                bool(is_int),
                str(fpath),
                int(line),
                int(col),
            )
        )

    for start_mod in all_modules:
        if match_any(start_mod, allow_in, match_module):
            continue
        visited: set[str] = {start_mod}
        queue: deque[tuple[str, list[tuple[str, str, str, int, int]]]] = deque([(start_mod, [])])
        reported: set[tuple[str, str | None]] = set()

        while queue:
            cur_mod, path = queue.popleft()
            for to_mod, imp_name, target_sym, is_int, fpath, line, col in adj.get(cur_mod, []):
                new_path = [*path, (cur_mod, to_mod, fpath, line, col)]
                if _import_matches_targets(to_mod, imp_name, target_sym, targets):
                    if _import_is_allowed_symbol(to_mod, imp_name, target_sym, allow_symbols):
                        continue
                    key = (to_mod, imp_name)
                    if key not in reported:
                        reported.add(key)
                        first = new_path[0]
                        hops = [
                            WitnessHop(
                                hop=idx,
                                kind="import",
                                from_module=hf,
                                to_module=ht,
                                file=hfile,
                                line=hline,
                                col=hcol,
                                snippet=snippets.line(hfile, hline),
                            )
                            for idx, (hf, ht, hfile, hline, hcol) in enumerate(new_path, start=1)
                        ]
                        diagnostics.append(
                            Diagnostic(
                                rule_id=rule.id,
                                severity=rule.severity,
                                confidence="high",
                                message=rule.message,
                                primary_location=Location(
                                    file=first[2],
                                    line=first[3],
                                    col=first[4],
                                    symbol=start_mod,
                                ),
                                witness_path=hops,
                                suggested_fix=rule.suggest,
                            )
                        )
                    continue

                if (
                    is_int
                    and not match_any(to_mod, allow_in, match_module)
                    and to_mod not in visited
                ):
                    visited.add(to_mod)
                    queue.append((to_mod, new_path))

    return diagnostics


def _eval_forbid_usage(
    store: FactStore,
    snippets: _SnippetReader,
    rule: RuleSpec,
) -> list[Diagnostic]:
    cfg = rule.config
    target_patterns: list[str] = cfg["target_symbols"]
    allow_modules: list[str] = cfg["allow_in_modules"]
    forbid_modules: list[str] = cfg["forbid_in_modules"]
    kinds: list[str] = cfg.get("kinds", ["call"])

    diagnostics: list[Diagnostic] = []
    seen: set[tuple[str, int, int, str]] = set()

    if "inherits" in kinds:
        _, inh_rows = store.query(
            """
            SELECT s.module_id, inh.class_symbol_id, inh.base_symbol_id, inh.base_expr,
                   m.file_path, inh.line, inh.col
            FROM inherits inh
            JOIN symbols s ON s.id = inh.class_symbol_id
            JOIN modules m ON m.id = s.module_id
            ORDER BY m.file_path, inh.line, inh.col;
            """
        )
        for from_mod, cls_sym, base_sym, base_expr, file_path, line, col in inh_rows:
            mod_id = str(from_mod)
            if allow_modules and match_any(mod_id, allow_modules, match_module):
                continue
            if forbid_modules and not match_any(mod_id, forbid_modules, match_module):
                continue

            candidate = str(base_sym) if base_sym is not None else str(base_expr)
            matched = match_any(candidate, target_patterns, match_symbol) or (
                base_sym is None and match_any(str(base_expr), target_patterns, match_symbol)
            )
            if not matched:
                continue

            f_path = str(file_path)
            line_no = int(line)
            col_no = int(col)
            dedup_key = (f_path, line_no, col_no, candidate)
            if dedup_key in seen:
                continue
            seen.add(dedup_key)

            target_mod = candidate.split(":", 1)[0]
            diagnostics.append(
                Diagnostic(
                    rule_id=rule.id,
                    severity=rule.severity,
                    confidence="high",
                    message=rule.message,
                    primary_location=Location(
                        file=f_path,
                        line=line_no,
                        col=col_no,
                        symbol=str(cls_sym),
                    ),
                    witness_path=[
                        WitnessHop(
                            hop=1,
                            kind="inherits",
                            from_module=mod_id,
                            to_module=target_mod,
                            file=f_path,
                            line=line_no,
                            col=col_no,
                            snippet=snippets.line(f_path, line_no),
                        )
                    ],
                    suggested_fix=rule.suggest,
                )
            )

    ref_kinds = [k for k in kinds if k != "inherits"]
    if ref_kinds:
        placeholders = ", ".join(f"'{k}'" for k in ref_kinds)
        _, rows = store.query(
            f"""
            SELECT r.from_module_id, r.from_symbol_id, r.to_symbol_id, r.raw_expr,
                   r.ref_kind, m.file_path, r.line, r.col
            FROM refs r
            JOIN modules m ON m.id = r.from_module_id
            WHERE r.ref_kind IN ({placeholders})
            ORDER BY m.file_path, r.line, r.col;
            """
        )

        for from_mod, from_sym, to_sym, raw_expr, ref_kind, file_path, line, col in rows:
            mod_id = str(from_mod)
            if allow_modules and match_any(mod_id, allow_modules, match_module):
                continue
            if forbid_modules and not match_any(mod_id, forbid_modules, match_module):
                continue

            candidate = str(to_sym) if to_sym is not None else str(raw_expr)
            matched = match_any(candidate, target_patterns, match_symbol) or (
                to_sym is None and match_any(str(raw_expr), target_patterns, match_symbol)
            )
            if not matched:
                continue

            f_path = str(file_path)
            line_no = int(line)
            col_no = int(col)
            dedup_key = (f_path, line_no, col_no, candidate)
            if dedup_key in seen:
                continue
            seen.add(dedup_key)

            target_mod = candidate.split(":", 1)[0]
            diagnostics.append(
                Diagnostic(
                    rule_id=rule.id,
                    severity=rule.severity,
                    confidence="high",
                    message=rule.message,
                    primary_location=Location(
                        file=f_path,
                        line=line_no,
                        col=col_no,
                        symbol=str(from_sym),
                    ),
                    witness_path=[
                        WitnessHop(
                            hop=1,
                            kind=str(ref_kind),
                            from_module=mod_id,
                            to_module=target_mod,
                            file=f_path,
                            line=line_no,
                            col=col_no,
                            snippet=snippets.line(f_path, line_no),
                        )
                    ],
                    suggested_fix=rule.suggest,
                )
            )

    return diagnostics


def _eval_call_contract(
    store: FactStore,
    snippets: _SnippetReader,
    rule: RuleSpec,
) -> list[Diagnostic]:
    cfg = rule.config
    target_patterns: list[str] = cfg["target_symbols"]
    allow_modules: list[str] = cfg["allow_in_modules"]
    forbid_modules: list[str] = cfg["forbid_in_modules"]
    require_kwargs: list[str] = cfg["require_kwargs"]
    forbid_kwargs: list[str] = cfg["forbid_kwargs"]
    require_kwarg_values: dict[str, Any] = cfg["require_kwarg_values"]
    forbid_kwarg_values: dict[str, Any] = cfg["forbid_kwarg_values"]
    min_args: int | None = cfg["min_args"]
    max_args: int | None = cfg["max_args"]
    forbid_arg_kinds: set[str] = set(cfg["forbid_arg_kinds"])
    forbid_arg_regex: dict[str, str] = cfg["forbid_arg_regex"]
    forbid_in_async: bool = cfg["forbid_in_async"]
    forbid_in_loop: bool = cfg["forbid_in_loop"]

    _, rows = store.query(
        """
        SELECT c.from_module_id, c.from_symbol_id, c.to_symbol_id, c.raw_expr,
               c.arg_count, c.pos_args_json, c.kwargs_json, c.in_loop, c.in_async,
               m.file_path, c.line, c.col
        FROM call_sites c
        JOIN modules m ON m.id = c.from_module_id
        ORDER BY m.file_path, c.line, c.col;
        """
    )

    diagnostics: list[Diagnostic] = []
    for (
        from_mod,
        from_sym,
        to_sym,
        raw_expr,
        arg_count,
        pos_args_json,
        kwargs_json,
        in_loop,
        in_async,
        file_path,
        line,
        col,
    ) in rows:
        mod_id = str(from_mod)
        if allow_modules and match_any(mod_id, allow_modules, match_module):
            continue
        if forbid_modules and not match_any(mod_id, forbid_modules, match_module):
            continue

        cand = str(to_sym) if to_sym is not None else str(raw_expr)
        matched = match_any(cand, target_patterns, match_symbol) or any(
            fnmatch.fnmatchcase(str(raw_expr), pat) for pat in target_patterns
        )
        if not matched:
            continue

        try:
            pos_args: list[dict[str, Any]] = json.loads(str(pos_args_json))
        except json.JSONDecodeError:
            pos_args = []
        try:
            kwargs: dict[str, dict[str, Any]] = json.loads(str(kwargs_json))
        except json.JSONDecodeError:
            kwargs = {}

        reasons: list[str] = []
        if forbid_in_async and bool(in_async):
            reasons.append("forbidden inside async function")
        if forbid_in_loop and bool(in_loop):
            reasons.append("forbidden inside loop")
        if min_args is not None and int(arg_count) < min_args:
            reasons.append(f"expected >= {min_args} arg(s), got {int(arg_count)}")
        if max_args is not None and int(arg_count) > max_args:
            reasons.append(f"expected <= {max_args} arg(s), got {int(arg_count)}")

        for kw in require_kwargs:
            if kw not in kwargs:
                reasons.append(f"missing required kwarg '{kw}='")
        for kw in forbid_kwargs:
            if kw in kwargs:
                reasons.append(f"forbidden kwarg '{kw}='")
        for kw, expected_val in require_kwarg_values.items():
            entry = kwargs.get(kw)
            if (
                entry is None
                or entry.get("kind") != "literal"
                or entry.get("value") != expected_val
            ):
                reasons.append(f"expected {kw}={expected_val!r}")
        for kw, bad_val in forbid_kwarg_values.items():
            entry = kwargs.get(kw)
            if (
                entry is not None
                and entry.get("kind") == "literal"
                and entry.get("value") == bad_val
            ):
                reasons.append(f"forbidden {kw}={bad_val!r}")

        if forbid_arg_kinds:
            all_arg_entries = [*pos_args, *kwargs.values()]
            for entry in all_arg_entries:
                k = entry.get("kind")
                if k in forbid_arg_kinds:
                    reasons.append(f"forbidden argument kind '{k}'")
                    break

        for key, regex_pat in forbid_arg_regex.items():
            target_entry: dict[str, Any] | None = None
            if key.isdigit():
                idx = int(key)
                if 0 <= idx < len(pos_args):
                    target_entry = pos_args[idx]
            else:
                target_entry = kwargs.get(key)
            if target_entry is not None:
                text = (
                    str(target_entry.get("value"))
                    if (
                        target_entry.get("kind") == "literal"
                        and target_entry.get("value") is not None
                    )
                    else str(target_entry.get("expr", ""))
                )
                if re.search(regex_pat, text):
                    reasons.append(f"argument '{key}' matched /{regex_pat}/")

        if not reasons:
            continue

        f_path = str(file_path)
        line_no = int(line)
        col_no = int(col)
        target_mod = cand.split(":", 1)[0]
        diagnostics.append(
            Diagnostic(
                rule_id=rule.id,
                severity=rule.severity,
                confidence="high",
                message=f"{rule.message} ({'; '.join(reasons)})",
                primary_location=Location(
                    file=f_path,
                    line=line_no,
                    col=col_no,
                    symbol=str(from_sym),
                ),
                witness_path=[
                    WitnessHop(
                        hop=1,
                        kind="call",
                        from_module=mod_id,
                        to_module=target_mod,
                        file=f_path,
                        line=line_no,
                        col=col_no,
                        snippet=snippets.line(f_path, line_no),
                    )
                ],
                suggested_fix=rule.suggest,
            )
        )

    return diagnostics


def _eval_require_contract(
    store: FactStore,
    snippets: _SnippetReader,
    rule: RuleSpec,
) -> list[Diagnostic]:
    cfg = rule.config
    where = cfg["where"]
    require_any: dict[str, Any] = cfg["require_any"]
    require_all: dict[str, Any] = cfg["require_all"]
    forbid: dict[str, Any] = cfg["forbid"]
    ignore_tc: bool = cfg["ignore_type_checking"]

    _, sym_rows = store.query(
        """
        SELECT s.id, s.module_id, s.parent_symbol_id, s.name, s.kind,
               m.file_path, s.line, s.col, s.end_line, s.return_annotation_expr
        FROM symbols s
        JOIN modules m ON m.id = s.module_id
        ORDER BY m.file_path, s.line, s.col;
        """
    )
    symbols_by_id: dict[str, tuple[str, str | None, str, str, str, int, int, int, str | None]] = {}
    class_children: dict[str, list[str]] = {}
    for sym_id, mod_id, parent_id, name, kind, file_path, line, col, end_line, ret_ann in sym_rows:
        sid = str(sym_id)
        pid = str(parent_id) if parent_id is not None else None
        symbols_by_id[sid] = (
            str(mod_id),
            pid,
            str(name),
            str(kind),
            str(file_path),
            int(line),
            int(col),
            int(end_line),
            str(ret_ann) if ret_ann is not None else None,
        )
        if pid is not None:
            class_children.setdefault(pid, []).append(sid)

    _, dec_rows = store.query(
        """
        SELECT target_symbol_id, decorator_expr, resolved_symbol_id,
               root_name, attr_name, arg_summary_json
        FROM decorators;
        """
    )
    decs_by_sym: dict[str, list[tuple[str, str | None, str, str | None, dict[str, Any]]]] = {}
    for target_id, expr, res_id, root_name, attr_name, arg_json in dec_rows:
        try:
            arg_summary = json.loads(str(arg_json))
        except json.JSONDecodeError:
            arg_summary = {}
        decs_by_sym.setdefault(str(target_id), []).append(
            (
                str(expr),
                str(res_id) if res_id is not None else None,
                str(root_name),
                str(attr_name) if attr_name is not None else None,
                arg_summary if isinstance(arg_summary, dict) else {},
            )
        )

    _, inh_rows = store.query(
        "SELECT class_symbol_id, base_expr, base_symbol_id FROM inherits;"
    )
    direct_bases: dict[str, list[tuple[str, str | None]]] = {}
    for cls_id, base_expr, base_sym in inh_rows:
        direct_bases.setdefault(str(cls_id), []).append(
            (str(base_expr), str(base_sym) if base_sym is not None else None)
        )

    def _all_bases(cls_id: str) -> list[tuple[str, str | None]]:
        visited: set[str] = {cls_id}
        queue: deque[str] = deque([cls_id])
        collected: list[tuple[str, str | None]] = []
        while queue:
            cur = queue.popleft()
            for base_expr, base_sym in direct_bases.get(cur, []):
                collected.append((base_expr, base_sym))
                if base_sym and base_sym not in visited:
                    visited.add(base_sym)
                    queue.append(base_sym)
        return collected

    _, param_rows = store.query(
        """
        SELECT symbol_id, name, annotation_expr, annotation_symbol_id,
               default_expr, default_call_symbol_id
        FROM parameters;
        """
    )
    params_by_sym: dict[
        str, list[tuple[str, str | None, str | None, str | None, str | None]]
    ] = {}
    for sym_id, p_name, ann_expr, ann_sym, def_expr, def_call in param_rows:
        params_by_sym.setdefault(str(sym_id), []).append(
            (
                str(p_name),
                str(ann_expr) if ann_expr is not None else None,
                str(ann_sym) if ann_sym is not None else None,
                str(def_expr) if def_expr is not None else None,
                str(def_call) if def_call is not None else None,
            )
        )

    _, call_rows = store.query(
        """
        SELECT r.from_symbol_id, r.to_symbol_id, r.raw_expr, m.file_path, r.line, r.col
        FROM refs r
        JOIN modules m ON m.id = r.from_module_id
        WHERE r.ref_kind = 'call';
        """
    )
    calls_by_sym: dict[str, list[tuple[str | None, str, str, int, int]]] = {}
    for from_sym, to_sym, raw_expr, file_path, line, col in call_rows:
        calls_by_sym.setdefault(str(from_sym), []).append(
            (
                str(to_sym) if to_sym is not None else None,
                str(raw_expr),
                str(file_path),
                int(line),
                int(col),
            )
        )

    tc_filter = "WHERE i.is_type_checking = 0" if ignore_tc else ""
    _, imp_rows = store.query(
        f"""
        SELECT i.from_module_id, i.to_module_id, i.is_internal, m.file_path, i.line, i.col
        FROM imports i
        JOIN modules m ON m.id = i.from_module_id
        {tc_filter};
        """
    )
    imports_by_mod: dict[str, list[tuple[str, bool, str, int, int]]] = {}
    for from_mod, to_mod, is_int, file_path, line, col in imp_rows:
        imports_by_mod.setdefault(str(from_mod), []).append(
            (str(to_mod), bool(is_int), str(file_path), int(line), int(col))
        )

    def _matches_where(sym_id: str) -> bool:
        mod_id, _, name, kind, _, _, _, _, _ = symbols_by_id[sym_id]
        if "in_modules" in where and not match_any(mod_id, where["in_modules"], match_module):
            return False
        if "exclude_modules" in where and match_any(
            mod_id, where["exclude_modules"], match_module
        ):
            return False
        if "symbol_kind" in where and kind not in where["symbol_kind"]:
            return False
        if "name_matches" in where and not any(
            fnmatch.fnmatchcase(name, pat) for pat in where["name_matches"]
        ):
            return False
        if "decorated_with" in where:
            decs = decs_by_sym.get(sym_id, [])
            if not any(
                _decorator_matches(expr, root, attr, res_id, where["decorated_with"])
                for expr, res_id, root, attr, _ in decs
            ):
                return False
        if "inherits_from" in where:
            if kind != "class":
                return False
            bases = _all_bases(sym_id)
            pats = where["inherits_from"]
            if not any(
                (base_sym and match_any(base_sym, pats, match_symbol))
                or any(fnmatch.fnmatchcase(base_expr, pat) for pat in pats)
                for base_expr, base_sym in bases
            ):
                return False
        return True

    def _check_clause(
        sym_id: str,
        mod_id: str,
        kind: str,
        line_no: int,
        end_line: int,
        ret_ann: str | None,
        clause: str,
        val: Any,
    ) -> tuple[bool, list[WitnessHop]]:
        if clause == "calls":
            patterns: list[str] = val
            search_syms = [sym_id]
            if kind == "class":
                search_syms.extend(class_children.get(sym_id, []))
            for s_id in search_syms:
                for to_sym, raw_expr, f_path, c_line, c_col in calls_by_sym.get(s_id, []):
                    cand = to_sym if to_sym is not None else raw_expr
                    if match_any(cand, patterns, match_symbol) or any(
                        fnmatch.fnmatchcase(raw_expr, pat) for pat in patterns
                    ):
                        hop = WitnessHop(
                            hop=1,
                            kind="call",
                            from_module=mod_id,
                            to_module=cand.split(":", 1)[0],
                            file=f_path,
                            line=c_line,
                            col=c_col,
                            snippet=snippets.line(f_path, c_line),
                        )
                        return True, [hop]
            return False, []

        if clause == "imports":
            patterns = val
            visited: set[str] = {mod_id}
            queue: deque[tuple[str, list[tuple[str, str, str, int, int]]]] = deque([(mod_id, [])])
            while queue:
                cur_mod, path = queue.popleft()
                for to_mod, is_int, f_path, i_line, i_col in imports_by_mod.get(cur_mod, []):
                    new_path = [*path, (cur_mod, to_mod, f_path, i_line, i_col)]
                    if match_any(to_mod, patterns, match_module):
                        hops = [
                            WitnessHop(
                                hop=idx,
                                kind="import",
                                from_module=hf,
                                to_module=ht,
                                file=hfile,
                                line=hline,
                                col=hcol,
                                snippet=snippets.line(hfile, hline),
                            )
                            for idx, (hf, ht, hfile, hline, hcol) in enumerate(new_path, start=1)
                        ]
                        return True, hops
                    if is_int and to_mod not in visited:
                        visited.add(to_mod)
                        queue.append((to_mod, new_path))
            return False, []

        if clause == "has_parameter_annotation":
            patterns = val
            for _p_name, ann_expr, ann_sym, _, _ in params_by_sym.get(sym_id, []):
                if ann_sym and match_any(ann_sym, patterns, match_symbol):
                    return True, []
                if ann_expr:
                    cleaned = ann_expr.strip("\"'")
                    if any(fnmatch.fnmatchcase(cleaned, pat) for pat in patterns) or match_any(
                        cleaned, patterns, match_symbol
                    ):
                        return True, []
            return False, []

        if clause == "has_parameter_default_call":
            patterns = val
            for _p_name, _, _, def_expr, def_call in params_by_sym.get(sym_id, []):
                if def_call and match_any(def_call, patterns, match_symbol):
                    return True, []
                if def_expr:
                    call_head = def_expr.split("(", 1)[0].strip()
                    if any(fnmatch.fnmatchcase(call_head, pat) for pat in patterns):
                        return True, []
            return False, []

        if clause == "has_decorator":
            patterns = val
            for expr, res_id, root, attr, _ in decs_by_sym.get(sym_id, []):
                if _decorator_matches(expr, root, attr, res_id, patterns):
                    return True, []
            return False, []

        if clause == "has_decorator_kwarg":
            patterns = val
            for _, _, _, _, arg_summary in decs_by_sym.get(sym_id, []):
                kw_map = arg_summary.get("kwargs", {})
                if isinstance(kw_map, dict) and any(
                    any(fnmatch.fnmatchcase(k, pat) for pat in patterns) for k in kw_map
                ):
                    return True, []
            return False, []

        if clause == "decorator_kwarg_values":
            expected_map: dict[str, Any] = val
            for _, _, _, _, arg_summary in decs_by_sym.get(sym_id, []):
                kw_map = arg_summary.get("kwargs", {})
                if isinstance(kw_map, dict) and all(
                    k in kw_map and kw_map[k] == expected_v
                    for k, expected_v in expected_map.items()
                ):
                    return True, []
            return False, []

        if clause == "require_typed_params":
            filtered = [
                (p_name, ann_expr)
                for p_name, ann_expr, _, _, _ in params_by_sym.get(sym_id, [])
                if not (kind == "method" and p_name in {"self", "cls"})
            ]
            all_typed = all(ann_expr is not None for _, ann_expr in filtered)
            return (all_typed if val else not all_typed), []

        if clause == "require_return_annotation":
            has_ret = ret_ann is not None
            return (has_ret if val else not has_ret), []

        if clause == "max_lines":
            return ((end_line - line_no + 1) <= int(val)), []

        return False, []

    diagnostics: list[Diagnostic] = []
    for sym_id, (mod_id, _, _, kind, file_path, line_no, col_no, end_line, ret_ann) in (
        symbols_by_id.items()
    ):
        if not _matches_where(sym_id):
            continue

        failed_reasons: list[str] = []
        witness: list[WitnessHop] = []

        if require_any:
            if not any(
                _check_clause(sym_id, mod_id, kind, line_no, end_line, ret_ann, clause, val)[0]
                for clause, val in require_any.items()
            ):
                failed_reasons.append(
                    "missing required any-of: "
                    + ", ".join(f"{k}={v}" for k, v in require_any.items())
                )

        if require_all:
            for clause, val in require_all.items():
                ok, _ = _check_clause(
                    sym_id, mod_id, kind, line_no, end_line, ret_ann, clause, val
                )
                if not ok:
                    failed_reasons.append(f"missing required {clause}={val}")

        if forbid:
            for clause, val in forbid.items():
                matched, hops = _check_clause(
                    sym_id, mod_id, kind, line_no, end_line, ret_ann, clause, val
                )
                if matched:
                    failed_reasons.append(f"violated forbidden {clause}={val}")
                    if not witness and hops:
                        witness = hops

        if failed_reasons:
            msg = f"{rule.message} ({'; '.join(failed_reasons)})"
            diagnostics.append(
                Diagnostic(
                    rule_id=rule.id,
                    severity=rule.severity,
                    confidence="high",
                    message=msg,
                    primary_location=Location(
                        file=file_path,
                        line=line_no,
                        col=col_no,
                        symbol=sym_id,
                    ),
                    witness_path=witness,
                    suggested_fix=rule.suggest,
                )
            )

    return diagnostics


def _eval_dead_symbols(
    store: FactStore,
    root: Path,
    rule: RuleSpec,
) -> list[Diagnostic]:
    cfg = rule.config
    ep_cfg: dict[str, list[str]] = cfg["entrypoints"]
    ep_packs: list[str] = cfg["entrypoint_packs"]
    include_kinds: set[str] = set(cfg["include_kinds"])
    ignore_dunder: bool = cfg["ignore_dunder"]
    ignore_public_all: bool = cfg["ignore_public_all_exports"]
    downgrade_dynamic: bool = cfg["downgrade_on_dynamic_escapes"]
    min_conf_rank = _CONFIDENCE_RANK[cfg["min_confidence"]]

    if ep_packs:
        known_requested = [p for p in ep_packs if p in BUILTIN_PACKS]
        if known_requested:
            populate_entrypoints(store, root, packs=known_requested)

    _, mod_rows = store.query("SELECT id, file_path, has_explicit_all FROM modules;")
    mod_explicit_all: dict[str, bool] = {str(r[0]): bool(r[2]) for r in mod_rows}

    _, sym_rows = store.query(
        """
        SELECT s.id, s.module_id, s.parent_symbol_id, s.name, s.kind,
               s.is_exported, m.file_path, s.line, s.col
        FROM symbols s
        JOIN modules m ON m.id = s.module_id
        ORDER BY m.file_path, s.line, s.col;
        """
    )
    symbols: dict[str, tuple[str, str | None, str, str, bool, str, int, int]] = {}
    class_children: dict[str, list[str]] = {}
    for sid, mid, pid, name, kind, is_exp, fpath, line, col in sym_rows:
        s_id = str(sid)
        p_id = str(pid) if pid is not None else None
        symbols[s_id] = (
            str(mid),
            p_id,
            str(name),
            str(kind),
            bool(is_exp),
            str(fpath),
            int(line),
            int(col),
        )
        if p_id is not None:
            class_children.setdefault(p_id, []).append(s_id)

    _, dec_rows = store.query(
        """
        SELECT target_symbol_id, decorator_expr, resolved_symbol_id, root_name, attr_name
        FROM decorators;
        """
    )
    decs_by_sym: dict[str, list[tuple[str, str | None, str, str | None]]] = {}
    for target_id, expr, res_id, root_name, attr_name in dec_rows:
        decs_by_sym.setdefault(str(target_id), []).append(
            (
                str(expr),
                str(res_id) if res_id is not None else None,
                str(root_name),
                str(attr_name) if attr_name is not None else None,
            )
        )

    _, inh_rows = store.query("SELECT class_symbol_id, base_expr, base_symbol_id FROM inherits;")
    bases_by_class: dict[str, list[tuple[str, str | None]]] = {}
    for cls_id, base_expr, base_sym in inh_rows:
        bases_by_class.setdefault(str(cls_id), []).append(
            (str(base_expr), str(base_sym) if base_sym is not None else None)
        )

    _, param_rows = store.query(
        """
        SELECT symbol_id, annotation_symbol_id, default_call_symbol_id, default_expr
        FROM parameters;
        """
    )

    roots: set[str] = set()
    ep_pack_set = set(ep_packs)
    _, ep_rows = store.query("SELECT symbol_id, pack FROM entrypoints;")
    for ep_sym, ep_pack in ep_rows:
        pack_str = str(ep_pack)
        if not ep_pack_set or pack_str in ep_pack_set or pack_str not in BUILTIN_PACKS:
            roots.add(str(ep_sym))

    for sid, (mid, _, _name, _kind, is_exp, _, _, _) in symbols.items():
        if ep_cfg["modules"] and match_any(mid, ep_cfg["modules"], match_module):
            roots.add(sid)
        if ep_cfg["symbols"] and match_any(sid, ep_cfg["symbols"], match_symbol):
            roots.add(sid)
        if ep_cfg["decorators"]:
            if any(
                _decorator_matches(expr, root_name, attr_name, res_id, ep_cfg["decorators"])
                for expr, res_id, root_name, attr_name in decs_by_sym.get(sid, [])
            ):
                roots.add(sid)

        if ignore_public_all and mod_explicit_all.get(mid, False) and is_exp:
            roots.add(sid)

    # Build directed reachability graph
    adj: dict[str, set[str]] = {}

    def _add_edge(src: str | None, dst: str | None) -> None:
        if src and dst and dst in symbols:
            adj.setdefault(src, set()).add(dst)

    _, ref_rows = store.query("SELECT from_module_id, from_symbol_id, to_symbol_id FROM refs;")
    for fmod, fsym, tsym in ref_rows:
        if tsym is not None:
            _add_edge(str(fsym), str(tsym))
            _add_edge(str(fmod), str(tsym))

    for cls_id, bases in bases_by_class.items():
        for _, base_sym in bases:
            _add_edge(cls_id, base_sym)

    _, imp_rows = store.query(
        """
        SELECT from_module_id, in_symbol_id, target_symbol_id
        FROM imports
        WHERE target_symbol_id IS NOT NULL;
        """
    )
    for fmod, insym, tsym in imp_rows:
        _add_edge(str(insym) if insym else str(fmod), str(tsym))

    _, rx_rows = store.query("SELECT exporting_module_id, target_symbol_id FROM reexports;")
    for exp_mod, tsym in rx_rows:
        _add_edge(str(exp_mod), str(tsym))

    for target_id, decs in decs_by_sym.items():
        for _, res_id, _, _ in decs:
            _add_edge(target_id, res_id)

    for sid, ann_sym, def_call, _ in param_rows:
        _add_edge(str(sid), str(ann_sym) if ann_sym else None)
        _add_edge(str(sid), str(def_call) if def_call else None)

    # Class/method structural edges
    for sid, (_, pid, name, kind, _, _, _, _) in symbols.items():
        if kind == "method" and pid is not None:
            _add_edge(sid, pid)  # reachable method keeps class alive
            if name.startswith("__") and name.endswith("__"):
                _add_edge(pid, sid)  # reachable class keeps its dunder methods alive

    reachable: set[str] = set()
    queue: deque[str] = deque(roots)
    while queue:
        cur = queue.popleft()
        if cur in reachable:
            continue
        reachable.add(cur)
        for nxt in adj.get(cur, ()):
            if nxt not in reachable:
                queue.append(nxt)

    # Dynamic escape uncertainty lookup
    _, dyn_rows = store.query(
        """
        SELECT d.module_id, d.kind, d.target_hint, m.file_path, d.line, d.col
        FROM dynamic_escapes d
        JOIN modules m ON m.id = d.module_id;
        """
    )
    escapes_by_mod: dict[str, list[UncertaintyNote]] = {}
    for dmod, dkind, dhint, dfile, dline, dcol in dyn_rows:
        detail = f"Dynamic {dkind}" + (f" ({dhint})" if dhint else "")
        note = UncertaintyNote(
            kind=str(dkind),
            file=str(dfile),
            line=int(dline),
            col=int(dcol),
            detail=detail,
        )
        escapes_by_mod.setdefault(str(dmod), []).append(note)
        if str(dkind) == "wildcard_import" and dhint:
            escapes_by_mod.setdefault(str(dhint), []).append(note)

    diagnostics: list[Diagnostic] = []
    for sid, (mid, _, name, kind, _, fpath, line_no, col_no) in symbols.items():
        if kind not in include_kinds:
            continue
        if ignore_dunder and name.startswith("__") and name.endswith("__") and len(name) > 4:
            continue
        if "#" in sid and sid.split("#", 1)[0] in reachable:
            continue
        if sid in reachable:
            continue

        notes = escapes_by_mod.get(mid, []) if downgrade_dynamic else []
        confidence = "medium" if notes else "high"
        if _CONFIDENCE_RANK[confidence] < min_conf_rank:
            continue

        diagnostics.append(
            Diagnostic(
                rule_id=rule.id,
                severity=rule.severity,
                confidence=confidence,
                message=f"{rule.message} ({sid})",
                primary_location=Location(
                    file=fpath,
                    line=line_no,
                    col=col_no,
                    symbol=sid,
                ),
                uncertainty=notes,
                suggested_fix=rule.suggest,
            )
        )

    return diagnostics


def _eval_sql_query(store: FactStore, rule: RuleSpec) -> list[Diagnostic]:
    assert rule.query is not None
    columns, rows = store.query(rule.query)
    col_idx = {c.lower(): idx for idx, c in enumerate(columns)}

    def _get(row: tuple[Any, ...], *names: str, default: Any = None) -> Any:
        for name in names:
            if name in col_idx:
                val = row[col_idx[name]]
                if val is not None:
                    return val
        return default

    diagnostics: list[Diagnostic] = []
    for row in rows:
        file_path = str(_get(row, "file_path", "file", default="<unknown>"))
        line_no = int(_get(row, "line", default=1))
        col_no = int(_get(row, "col", default=1))
        sym_val = _get(row, "primary_symbol_id", "symbol_id", "symbol")
        symbol = str(sym_val) if sym_val is not None else None
        msg = str(_get(row, "message", default=rule.message))
        hint_val = _get(row, "hint", "suggested_fix", default=rule.suggest)
        hint = str(hint_val) if hint_val is not None else None
        conf = str(_get(row, "confidence", default="high"))

        diagnostics.append(
            Diagnostic(
                rule_id=rule.id,
                severity=rule.severity,
                confidence=conf,
                message=msg,
                primary_location=Location(
                    file=file_path,
                    line=line_no,
                    col=col_no,
                    symbol=symbol,
                ),
                suggested_fix=hint,
            )
        )
    return diagnostics


def evaluate_rule(store: FactStore, root: Path, rule: RuleSpec) -> list[Diagnostic]:
    """Evaluate a single ``RuleSpec`` against an indexed ``FactStore``."""
    snippets = _SnippetReader(root)
    if rule.query is not None:
        diags = _eval_sql_query(store, rule)
    elif rule.preset == "forbid_import_path":
        diags = _eval_forbid_import_path(store, snippets, rule)
    elif rule.preset == "restrict_import":
        diags = _eval_restrict_import(store, snippets, rule)
    elif rule.preset in {"forbid_usage", "forbid_call"}:
        diags = _eval_forbid_usage(store, snippets, rule)
    elif rule.preset == "call_contract":
        diags = _eval_call_contract(store, snippets, rule)
    elif rule.preset == "require_contract":
        diags = _eval_require_contract(store, snippets, rule)
    elif rule.preset == "dead_symbols":
        diags = _eval_dead_symbols(store, root, rule)
    else:
        raise ValueError(f"Unsupported rule preset: {rule.preset}")
    return apply_suppressions(root, [rule], diags)


def evaluate_rules(
    store: FactStore,
    root: Path,
    rules: Sequence[RuleSpec],
) -> list[Diagnostic]:
    """Evaluate all ``rules`` and return deterministically sorted diagnostics."""
    all_diags: list[Diagnostic] = []
    for rule in rules:
        all_diags.extend(evaluate_rule(store, root, rule))
    all_diags.sort(
        key=lambda d: (
            d.primary_location.file,
            d.primary_location.line,
            d.primary_location.col,
            d.rule_id,
        )
    )
    return all_diags
